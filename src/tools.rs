use serde_json::{Value, json};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;

use crate::agent::AgentUpdate;

pub struct ToolOutput {
    pub ok: bool,
    pub summary: String,
    pub body: String,
    pub feed_detail: Option<String>,
}

impl ToolOutput {
    fn simple(ok: bool, summary: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            ok,
            summary: summary.into(),
            body: body.into(),
            feed_detail: None,
        }
    }
}

const IGNORE_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    ".venv",
    "venv",
    "__pycache__",
    ".next",
    "dist",
    "build",
    ".cache",
];

/// Load simple ignore patterns from workspace `.gitignore` if present.
pub fn load_gitignore_patterns(workspace: &Path) -> Vec<String> {
    let path = workspace.join(".gitignore");
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    raw.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with('!'))
        .map(|l| l.trim_start_matches('/').to_string())
        .collect()
}

pub fn is_gitignored(rel: &str, name: &str, patterns: &[String]) -> bool {
    for pat in patterns {
        let clean = pat.trim_end_matches('/');
        if clean.is_empty() {
            continue;
        }
        if name == clean || rel == clean {
            return true;
        }
        if let Some(ext) = clean.strip_prefix("*.") {
            if name.ends_with(&format!(".{ext}")) {
                return true;
            }
        }
        if clean.contains('/') || clean.contains('*') {
            if glob_matches(clean, rel) {
                return true;
            }
        }
    }
    false
}

/// Auto-load `CLAUDE.md` and `AGENT.md` from the workspace root if present.
pub fn load_workspace_instructions(workspace: &Path) -> Vec<(String, String)> {
    let mut loaded = Vec::new();
    for filename in ["CLAUDE.md", "AGENT.md"] {
        let path = workspace.join(filename);
        if path.is_file() {
            if let Ok(raw) = std::fs::read_to_string(&path) {
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    let clipped: String = trimmed.chars().take(12_000).collect();
                    loaded.push((filename.to_string(), clipped));
                }
            }
        }
    }
    loaded
}

/// Detect the current git branch for the workspace if inside a git repository.
pub fn detect_git_branch(workspace: &Path) -> Option<String> {
    let out = std::process::Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(workspace)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let branch = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if branch.is_empty() {
        None
    } else {
        Some(branch)
    }
}

/// JSON schemas for CODEBOX's focused coding tools (Ollama / OpenAI tool-calling format).
pub fn tool_definitions() -> Value {
    tool_definitions_filtered(true)
}

/// Tool definitions with optional inclusion of `spawn_subagent` (excluded inside subagents to prevent recursion).
pub fn tool_definitions_filtered(include_subagent: bool) -> Value {
    let mut list = json!([
        {
            "type": "function",
            "function": {
                "name": "list_dir",
                "description": "List files and subdirectories inside a workspace directory (read-only). Ignores .git, target, node_modules, and .gitignore entries.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {
                            "type": "string",
                            "description": "Relative directory path inside the workspace (default '.')."
                        },
                        "max_depth": {
                            "type": "integer",
                            "description": "Maximum recursion depth (1 to 4, default 2)."
                        }
                    },
                    "required": []
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Read a file inside the workspace with line numbers and optional 1-indexed inclusive line range.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {
                            "type": "string",
                            "description": "Relative path inside the workspace."
                        },
                        "start_line": {
                            "type": "integer",
                            "description": "Optional 1-indexed start line (inclusive)."
                        },
                        "end_line": {
                            "type": "integer",
                            "description": "Optional 1-indexed end line (inclusive)."
                        }
                    },
                    "required": ["path"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "grep",
                "description": "Search for a text pattern across files in the workspace (or a specific relative path). Respects .gitignore and returns file:line: content matches.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "pattern": {
                            "type": "string",
                            "description": "Text pattern to search for."
                        },
                        "path": {
                            "type": "string",
                            "description": "Optional relative file or directory path to search within (default '.')."
                        },
                        "case_insensitive": {
                            "type": "boolean",
                            "description": "Case-insensitive search (default false)."
                        },
                        "max_results": {
                            "type": "integer",
                            "description": "Maximum number of matching lines to return (default 50, max 200)."
                        }
                    },
                    "required": ["pattern"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "glob",
                "description": "Find files matching a glob pattern (e.g. '**/*.rs', 'src/*.ts', '*.toml') inside the workspace, respecting .gitignore.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "pattern": {
                            "type": "string",
                            "description": "Glob pattern supporting '*', '**', and '?'."
                        },
                        "path": {
                            "type": "string",
                            "description": "Optional relative directory to search from (default '.')."
                        }
                    },
                    "required": ["pattern"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "write_file",
                "description": "Create or overwrite a file inside the workspace (creates parent directories automatically).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {
                            "type": "string",
                            "description": "Relative file path inside the workspace."
                        },
                        "content": {
                            "type": "string",
                            "description": "Full file content to write."
                        }
                    },
                    "required": ["path", "content"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "edit_file",
                "description": "Edit an existing file using exact search/replace. `old_string` must match uniquely unless `replace_all` is true; returns a diff preview.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {
                            "type": "string",
                            "description": "Relative file path inside the workspace."
                        },
                        "old_string": {
                            "type": "string",
                            "description": "Exact existing text to replace."
                        },
                        "new_string": {
                            "type": "string",
                            "description": "Replacement text."
                        },
                        "replace_all": {
                            "type": "boolean",
                            "description": "Replace all occurrences of old_string instead of requiring a unique match (default false)."
                        }
                    },
                    "required": ["path", "old_string", "new_string"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "run_command",
                "description": "Run a shell command inside the workspace (tests, builds, linters, git, etc.) with live output streaming.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "command": {
                            "type": "string",
                            "description": "Shell command to execute via bash -c."
                        },
                        "timeout_secs": {
                            "type": "integer",
                            "description": "Optional timeout in seconds (default 60, max 300)."
                        }
                    },
                    "required": ["command"]
                }
            }
        }
    ]);

    if include_subagent {
        if let Some(arr) = list.as_array_mut() {
            arr.push(json!({
                "type": "function",
                "function": {
                    "name": "spawn_subagent",
                    "description": "Delegate a focused coding, debugging, or codebase-research task to an isolated subagent (up to 3 run concurrently) and receive its concise report.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "role": {
                                "type": "string",
                                "description": "Short role label (e.g. 'researcher', 'test-runner', 'refactorer')."
                            },
                            "task": {
                                "type": "string",
                                "description": "Clear, self-contained task description and expected report format."
                            },
                            "subdir": {
                                "type": "string",
                                "description": "Optional relative subdirectory inside the workspace to scope the subagent to."
                            },
                            "read_only": {
                                "type": "boolean",
                                "description": "If true, restrict subagent to read-only tools (list_dir, read_file, grep, glob)."
                            }
                        },
                        "required": ["role", "task"]
                    }
                }
            }));
            arr.push(json!({
                "type": "function",
                "function": {
                    "name": "improve_harness",
                    "description": "Self-improve CODEBOX's own Rust harness in an isolated git branch, gated by `cargo test` (unit tests + harness_evals). Rolls back automatically if tests fail.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "goal": {
                                "type": "string",
                                "description": "Specific improvement, bug fix, or feature to implement in CODEBOX's harness."
                            },
                            "apply": {
                                "type": "boolean",
                                "description": "If true (requires confirmation), merge the verified branch into main and rebuild release binary. Default false (verify on branch and return diff)."
                            }
                        },
                        "required": ["goal"]
                    }
                }
            }));
        }
    }

    list
}

#[allow(dead_code)]
pub async fn execute_tool(workspace: &Path, name: &str, args: &Value) -> ToolOutput {
    execute_tool_with_tx(workspace, name, args, None).await
}

pub async fn execute_tool_with_tx(
    workspace: &Path,
    name: &str,
    args: &Value,
    status_tx: Option<(&mpsc::UnboundedSender<AgentUpdate>, f64)>,
) -> ToolOutput {
    match name {
        "list_dir" => {
            let rel = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
            let max_depth = args
                .get("max_depth")
                .and_then(|v| v.as_u64())
                .unwrap_or(2)
                .clamp(1, 4) as usize;
            tool_list_dir(workspace, rel, max_depth)
        }
        "read_file" => {
            let rel = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let start_line = args
                .get("start_line")
                .and_then(|v| v.as_u64())
                .map(|v| v as usize);
            let end_line = args
                .get("end_line")
                .and_then(|v| v.as_u64())
                .map(|v| v as usize);
            tool_read_file(workspace, rel, start_line, end_line)
        }
        "grep" => {
            let pattern = args.get("pattern").and_then(|v| v.as_str()).unwrap_or("");
            let rel = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
            let case_insensitive = args
                .get("case_insensitive")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let max_results = args
                .get("max_results")
                .and_then(|v| v.as_u64())
                .unwrap_or(50)
                .clamp(1, 200) as usize;
            tool_grep(workspace, pattern, rel, case_insensitive, max_results)
        }
        "glob" => {
            let pattern = args.get("pattern").and_then(|v| v.as_str()).unwrap_or("");
            let rel = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
            tool_glob(workspace, pattern, rel)
        }
        "write_file" => {
            let rel = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let content = args.get("content").and_then(|v| v.as_str()).unwrap_or("");
            tool_write_file(workspace, rel, content)
        }
        "edit_file" => {
            let rel = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let old_string = args
                .get("old_string")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let new_string = args
                .get("new_string")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let replace_all = args
                .get("replace_all")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            tool_edit_file(workspace, rel, old_string, new_string, replace_all)
        }
        "run_command" => {
            let command = args.get("command").and_then(|v| v.as_str()).unwrap_or("");
            let timeout_secs = args
                .get("timeout_secs")
                .and_then(|v| v.as_u64())
                .unwrap_or(60)
                .clamp(1, 300);
            tool_run_command(workspace, command, timeout_secs, status_tx).await
        }
        _ => ToolOutput::simple(
            false,
            format!("Unknown tool: {name}"),
            format!("Tool '{name}' is not supported."),
        ),
    }
}

/// Locate CODEBOX's own git repository root for self-improvement.
pub fn locate_harness_repo() -> Result<PathBuf, String> {
    if let Ok(env_dir) = std::env::var("CODEBOX_REPO_DIR") {
        let p = PathBuf::from(env_dir.trim());
        if p.join(".git").is_dir() && p.join("Cargo.toml").is_file() {
            return Ok(p);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(root) = exe
            .parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.parent())
            .filter(|p| p.join(".git").is_dir() && p.join("Cargo.toml").is_file())
        {
            return Ok(root.to_path_buf());
        }
    }
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if manifest_dir.join(".git").is_dir() && manifest_dir.join("Cargo.toml").is_file() {
        return Ok(manifest_dir);
    }
    Err("Could not locate CODEBOX git repository root (set CODEBOX_REPO_DIR).".to_string())
}

pub fn resolve_safe_subdir(workspace: &Path, rel: &str) -> Result<PathBuf, String> {
    let p = resolve_safe_path(workspace, rel)?;
    if !p.is_dir() {
        return Err(format!("Subdirectory does not exist: {}", p.display()));
    }
    Ok(p)
}

pub fn resolve_safe_path(workspace: &Path, rel: &str) -> Result<PathBuf, String> {
    let trimmed = rel.trim();
    if trimmed.is_empty() || trimmed == "." {
        return Ok(workspace.to_path_buf());
    }
    let p = Path::new(trimmed);
    if p.is_absolute() {
        return Err("Absolute paths are not allowed; use a relative path.".to_string());
    }
    for comp in p.components() {
        if matches!(comp, Component::ParentDir) {
            return Err("Parent directory traversal ('..') is not allowed.".to_string());
        }
    }
    Ok(workspace.join(p))
}

fn tool_list_dir(workspace: &Path, rel: &str, max_depth: usize) -> ToolOutput {
    let target = match resolve_safe_path(workspace, rel) {
        Ok(p) => p,
        Err(e) => return ToolOutput::simple(false, format!("Blocked list_dir({rel})"), e),
    };
    if !target.is_dir() {
        return ToolOutput::simple(
            false,
            format!("Not a directory: {rel}"),
            format!("Directory does not exist: {}", target.display()),
        );
    }

    let gitignore = load_gitignore_patterns(workspace);
    let mut entries = Vec::new();
    collect_dir_tree(
        workspace,
        &target,
        "",
        0,
        max_depth,
        250,
        &gitignore,
        &mut entries,
    );

    let summary = format!("Listed {rel} ({} items)", entries.len());
    let body = if entries.is_empty() {
        format!("Directory '{rel}' is empty.")
    } else {
        entries.join("\n")
    };
    ToolOutput::simple(true, summary, body)
}

#[allow(clippy::too_many_arguments)]
fn collect_dir_tree(
    workspace: &Path,
    dir: &Path,
    indent: &str,
    depth: usize,
    max_depth: usize,
    limit: usize,
    gitignore: &[String],
    out: &mut Vec<String>,
) {
    if out.len() >= limit {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut items: Vec<_> = rd.flatten().collect();
    items.sort_by_key(|e| {
        let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
        (!is_dir, e.file_name())
    });

    for entry in items {
        if out.len() >= limit {
            break;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if IGNORE_DIRS.contains(&name.as_str()) {
            continue;
        }
        let path = entry.path();
        let rel = path
            .strip_prefix(workspace)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        if is_gitignored(&rel, &name, gitignore) {
            continue;
        }
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if is_dir {
            out.push(format!("{indent}{name}/"));
            if depth + 1 < max_depth {
                collect_dir_tree(
                    workspace,
                    &path,
                    &format!("{indent}  "),
                    depth + 1,
                    max_depth,
                    limit,
                    gitignore,
                    out,
                );
            }
        } else {
            out.push(format!("{indent}{name}"));
        }
    }
}

fn tool_read_file(
    workspace: &Path,
    rel: &str,
    start_line: Option<usize>,
    end_line: Option<usize>,
) -> ToolOutput {
    let path = match resolve_safe_path(workspace, rel) {
        Ok(p) => p,
        Err(e) => return ToolOutput::simple(false, format!("Blocked read_file({rel})"), e),
    };

    let raw = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            return ToolOutput::simple(
                false,
                format!("Missing/unreadable {rel}"),
                format!("Failed to read '{rel}': {e}"),
            );
        }
    };

    let all_lines: Vec<&str> = raw.lines().collect();
    let total = all_lines.len();
    if total == 0 {
        return ToolOutput::simple(true, format!("Read {rel} (empty file)"), String::new());
    }

    let start = start_line.unwrap_or(1).max(1);
    let end = end_line.unwrap_or(total.min(start + 399)).min(total);
    if start > total {
        return ToolOutput::simple(
            false,
            format!("Line range out of bounds ({rel})"),
            format!("start_line {start} exceeds total lines ({total}) in '{rel}'."),
        );
    }
    let effective_end = end.max(start);

    let mut formatted = String::new();
    let mut chars_used = 0usize;
    const MAX_CHARS: usize = 16_000;
    let mut shown_end = start - 1;

    for idx in (start - 1)..effective_end {
        let line_no = idx + 1;
        let line_str = format!("{line_no:>4} | {}\n", all_lines[idx]);
        if chars_used + line_str.len() > MAX_CHARS && shown_end >= start {
            formatted.push_str(&format!(
                "... (truncated at {MAX_CHARS} chars; read further lines with start_line={line_no})\n"
            ));
            break;
        }
        formatted.push_str(&line_str);
        chars_used += line_str.len();
        shown_end = line_no;
    }

    ToolOutput::simple(
        true,
        format!("Read {rel} (L{start}..{shown_end}/{total})"),
        formatted,
    )
}

fn tool_grep(
    workspace: &Path,
    pattern: &str,
    rel: &str,
    case_insensitive: bool,
    max_results: usize,
) -> ToolOutput {
    if pattern.is_empty() {
        return ToolOutput::simple(false, "grep: empty pattern", "Pattern must not be empty.");
    }

    let target = match resolve_safe_path(workspace, rel) {
        Ok(p) => p,
        Err(e) => return ToolOutput::simple(false, format!("Blocked grep({rel})"), e),
    };
    if !target.exists() {
        return ToolOutput::simple(
            false,
            format!("Path not found: {rel}"),
            format!("Path does not exist: {rel}"),
        );
    }

    let needle = if case_insensitive {
        pattern.to_lowercase()
    } else {
        pattern.to_string()
    };

    let gitignore = load_gitignore_patterns(workspace);
    let mut files = Vec::new();
    if target.is_file() {
        files.push(target);
    } else {
        collect_all_files(workspace, &target, 2000, &gitignore, &mut files);
    }

    let mut matches = Vec::new();
    for file in files {
        if matches.len() >= max_results {
            break;
        }
        let Ok(bytes) = std::fs::read(&file) else {
            continue;
        };
        if bytes.iter().take(1024).any(|&b| b == 0) {
            continue;
        }
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        let rel_path = file
            .strip_prefix(workspace)
            .unwrap_or(&file)
            .to_string_lossy()
            .to_string();

        for (idx, line) in text.lines().enumerate() {
            let found = if case_insensitive {
                line.to_lowercase().contains(&needle)
            } else {
                line.contains(&needle)
            };
            if found {
                let clipped: String = line.chars().take(240).collect();
                matches.push(format!("{rel_path}:{}: {}", idx + 1, clipped));
                if matches.len() >= max_results {
                    break;
                }
            }
        }
    }

    let count = matches.len();
    let summary = format!("grep '{pattern}' -> {count} match(es)");
    let body = if matches.is_empty() {
        format!("No matches for '{pattern}' in '{rel}'.")
    } else {
        matches.join("\n")
    };
    ToolOutput::simple(true, summary, body)
}

fn tool_glob(workspace: &Path, pattern: &str, rel: &str) -> ToolOutput {
    if pattern.trim().is_empty() {
        return ToolOutput::simple(false, "glob: empty pattern", "Pattern must not be empty.");
    }

    let target = match resolve_safe_path(workspace, rel) {
        Ok(p) => p,
        Err(e) => return ToolOutput::simple(false, format!("Blocked glob({rel})"), e),
    };
    if !target.is_dir() {
        return ToolOutput::simple(
            false,
            format!("Not a directory: {rel}"),
            format!("Directory does not exist: {rel}"),
        );
    }

    let gitignore = load_gitignore_patterns(workspace);
    let mut files = Vec::new();
    collect_all_files(workspace, &target, 3000, &gitignore, &mut files);

    let mut matched = Vec::new();
    for file in files {
        let rel_to_target = file
            .strip_prefix(&target)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        if glob_matches(pattern.trim(), &rel_to_target) {
            let rel_to_ws = file
                .strip_prefix(workspace)
                .unwrap_or(&file)
                .to_string_lossy()
                .replace('\\', "/");
            matched.push(rel_to_ws);
            if matched.len() >= 200 {
                break;
            }
        }
    }
    matched.sort();

    let summary = format!("glob '{pattern}' -> {} file(s)", matched.len());
    let body = if matched.is_empty() {
        format!("No files matching '{pattern}' in '{rel}'.")
    } else {
        matched.join("\n")
    };
    ToolOutput::simple(true, summary, body)
}

fn collect_all_files(
    workspace: &Path,
    dir: &Path,
    limit: usize,
    gitignore: &[String],
    out: &mut Vec<PathBuf>,
) {
    if out.len() >= limit {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        if out.len() >= limit {
            break;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if IGNORE_DIRS.contains(&name.as_str()) {
            continue;
        }
        let path = entry.path();
        let rel = path
            .strip_prefix(workspace)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        if is_gitignored(&rel, &name, gitignore) {
            continue;
        }
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if is_dir {
            collect_all_files(workspace, &path, limit, gitignore, out);
        } else {
            out.push(path);
        }
    }
}

/// Glob matcher supporting `*` (single segment), `**` (any path segments), and `?`.
pub fn glob_matches(pattern: &str, path: &str) -> bool {
    let pat_segs: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
    let path_segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    glob_match_segments(&pat_segs, &path_segs)
}

fn glob_match_segments(pat: &[&str], path: &[&str]) -> bool {
    if pat.is_empty() {
        return path.is_empty();
    }
    if pat[0] == "**" {
        if glob_match_segments(&pat[1..], path) {
            return true;
        }
        if !path.is_empty() && glob_match_segments(pat, &path[1..]) {
            return true;
        }
        return false;
    }
    if path.is_empty() {
        return false;
    }
    wildcard_match(pat[0], path[0]) && glob_match_segments(&pat[1..], &path[1..])
}

fn wildcard_match(pat: &str, text: &str) -> bool {
    let p: Vec<char> = pat.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn tool_write_file(workspace: &Path, rel: &str, content: &str) -> ToolOutput {
    if rel.trim().is_empty() {
        return ToolOutput::simple(
            false,
            "write_file: missing path",
            "Path must not be empty.",
        );
    }

    let path = match resolve_safe_path(workspace, rel) {
        Ok(p) => p,
        Err(e) => return ToolOutput::simple(false, format!("Blocked write_file({rel})"), e),
    };

    if let Some(parent) = path.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            return ToolOutput::simple(
                false,
                format!("Failed to create parent dir for {rel}"),
                format!("Error: {e}"),
            );
        }
    }

    let existed = path.exists();
    match std::fs::write(&path, content) {
        Ok(_) => {
            let lines = content.lines().count();
            let action = if existed { "Updated" } else { "Created" };
            ToolOutput::simple(
                true,
                format!("{action} {rel} ({lines} lines)"),
                format!("{action} '{rel}' ({} bytes, {lines} lines).", content.len()),
            )
        }
        Err(e) => ToolOutput::simple(
            false,
            format!("Failed writing {rel}"),
            format!("Error writing '{rel}': {e}"),
        ),
    }
}

pub fn format_diff_preview(old_string: &str, new_string: &str) -> String {
    let mut diff = String::new();
    for line in old_string.lines().take(12) {
        diff.push_str(&format!("- {line}\n"));
    }
    if old_string.lines().count() > 12 {
        diff.push_str("- ... (truncated)\n");
    }
    for line in new_string.lines().take(12) {
        diff.push_str(&format!("+ {line}\n"));
    }
    if new_string.lines().count() > 12 {
        diff.push_str("+ ... (truncated)\n");
    }
    diff.trim_end().to_string()
}

fn find_match_lines(haystack: &str, needle: &str) -> Vec<usize> {
    haystack
        .match_indices(needle)
        .map(|(byte_idx, _)| haystack[..byte_idx].bytes().filter(|&b| b == b'\n').count() + 1)
        .collect()
}

fn tool_edit_file(
    workspace: &Path,
    rel: &str,
    old_string: &str,
    new_string: &str,
    replace_all: bool,
) -> ToolOutput {
    if rel.trim().is_empty() || old_string.is_empty() {
        return ToolOutput::simple(
            false,
            "edit_file: missing path or old_string",
            "Both 'path' and non-empty 'old_string' are required.",
        );
    }

    let path = match resolve_safe_path(workspace, rel) {
        Ok(p) => p,
        Err(e) => return ToolOutput::simple(false, format!("Blocked edit_file({rel})"), e),
    };

    let raw = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            return ToolOutput::simple(
                false,
                format!("Failed reading {rel}"),
                format!("Error reading '{rel}': {e}"),
            );
        }
    };

    let match_lines = find_match_lines(&raw, old_string);
    let match_count = match_lines.len();
    if match_count == 0 {
        return ToolOutput::simple(
            false,
            format!("old_string not found in {rel}"),
            format!(
                "`old_string` was not found in '{rel}'. Read the file first to get the exact text."
            ),
        );
    }
    if match_count > 1 && !replace_all {
        let lines_str: Vec<String> = match_lines.iter().take(10).map(|l| l.to_string()).collect();
        return ToolOutput::simple(
            false,
            format!("old_string matched {match_count}x in {rel}"),
            format!(
                "`old_string` matched {match_count} times in '{rel}' (at lines {}). Include more surrounding context or pass `replace_all: true`.",
                lines_str.join(", ")
            ),
        );
    }

    let updated = if replace_all {
        raw.replace(old_string, new_string)
    } else {
        raw.replacen(old_string, new_string, 1)
    };
    if let Err(e) = std::fs::write(&path, &updated) {
        return ToolOutput::simple(
            false,
            format!("Failed writing {rel}"),
            format!("Error writing '{rel}': {e}"),
        );
    }

    let old_lines = old_string.lines().count();
    let new_lines = new_string.lines().count();
    let diff = format_diff_preview(old_string, new_string);
    let count_note = if replace_all && match_count > 1 {
        format!(" ({match_count} occurrences)")
    } else {
        String::new()
    };

    ToolOutput {
        ok: true,
        summary: format!("Edited {rel} (-{old_lines}/+{new_lines} lines){count_note}"),
        body: format!("Edited '{rel}' successfully{count_note}.\n\nDiff preview:\n```diff\n{diff}\n```"),
        feed_detail: if diff.is_empty() {
            None
        } else {
            Some(format!("```diff\n{diff}\n```"))
        },
    }
}

async fn tool_run_command(
    workspace: &Path,
    command: &str,
    timeout_secs: u64,
    status_tx: Option<(&mpsc::UnboundedSender<AgentUpdate>, f64)>,
) -> ToolOutput {
    if command.trim().is_empty() {
        return ToolOutput::simple(
            false,
            "run_command: empty command",
            "Command must not be empty.",
        );
    }

    let single_line = command.split_whitespace().collect::<Vec<_>>().join(" ");
    let preview = if single_line.chars().count() > 48 {
        let s: String = single_line.chars().take(47).collect();
        format!("{s}…")
    } else {
        single_line
    };

    let mut child = match Command::new("bash")
        .arg("-c")
        .arg(command)
        .current_dir(workspace)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            return ToolOutput::simple(
                false,
                format!("Failed to spawn command: {e}"),
                format!("Failed to execute '{command}': {e}"),
            );
        }
    };

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let (line_tx, mut line_rx) = mpsc::unbounded_channel::<(bool, String)>();

    let out_task = tokio::spawn({
        let tx = line_tx.clone();
        async move {
            let mut acc = String::new();
            if let Some(pipe) = stdout_pipe {
                let mut reader = BufReader::new(pipe).lines();
                while let Ok(Some(line)) = reader.next_line().await {
                    if acc.chars().count() < 8_500 {
                        acc.push_str(&line);
                        acc.push('\n');
                    }
                    let _ = tx.send((false, line));
                }
            }
            acc
        }
    });

    let err_task = tokio::spawn({
        let tx = line_tx;
        async move {
            let mut acc = String::new();
            if let Some(pipe) = stderr_pipe {
                let mut reader = BufReader::new(pipe).lines();
                while let Ok(Some(line)) = reader.next_line().await {
                    if acc.chars().count() < 4_500 {
                        acc.push_str(&line);
                        acc.push('\n');
                    }
                    let _ = tx.send((true, line));
                }
            }
            acc
        }
    });

    let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
    let mut timed_out = false;
    let mut rx_open = true;
    let status_res = loop {
        tokio::select! {
            res = child.wait() => {
                break res;
            }
            maybe_line = line_rx.recv(), if rx_open => {
                match maybe_line {
                    Some((_is_err, line)) => {
                        if let Some((tx, pct)) = status_tx {
                            let trimmed = line.trim();
                            if !trimmed.is_empty() {
                                let clipped: String = trimmed.chars().take(48).collect();
                                let _ = tx.send(AgentUpdate::Status(
                                    format!("run_command: {clipped}"),
                                    pct,
                                ));
                            }
                        }
                    }
                    None => {
                        rx_open = false;
                    }
                }
            }
            _ = tokio::time::sleep_until(deadline) => {
                timed_out = true;
                let _ = child.kill().await;
                break child.wait().await;
            }
        }
    };

    let stdout = out_task.await.unwrap_or_default();
    let stderr = err_task.await.unwrap_or_default();

    if timed_out {
        return ToolOutput::simple(
            false,
            format!("{preview} (timed out after {timeout_secs}s)"),
            format!("Command timed out after {timeout_secs}s: {command}\n\n{stdout}\n{stderr}"),
        );
    }

    match status_res {
        Err(e) => ToolOutput::simple(
            false,
            format!("Command wait failed: {e}"),
            format!("Failed waiting for '{command}': {e}"),
        ),
        Ok(status) => {
            let code = status.code().unwrap_or(-1);
            let mut body = format!("Exit code: {code}\n");
            if !stdout.trim().is_empty() {
                let clipped: String = stdout.chars().take(8000).collect();
                body.push_str(&format!("\n--- stdout ---\n{clipped}"));
                if stdout.chars().count() > 8000 {
                    body.push_str("\n... (stdout truncated)");
                }
            }
            if !stderr.trim().is_empty() {
                let clipped: String = stderr.chars().take(4000).collect();
                body.push_str(&format!("\n--- stderr ---\n{clipped}"));
                if stderr.chars().count() > 4000 {
                    body.push_str("\n... (stderr truncated)");
                }
            }
            ToolOutput::simple(status.success(), format!("{preview} (exit {code})"), body)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_matches_recursive_and_single() {
        assert!(glob_matches("**/*.rs", "src/main.rs"));
        assert!(glob_matches("**/*.rs", "main.rs"));
        assert!(glob_matches("src/*.rs", "src/tools.rs"));
        assert!(!glob_matches("src/*.rs", "src/nested/tools.rs"));
        assert!(glob_matches("*.toml", "Cargo.toml"));
    }

    #[test]
    fn gitignore_filtering_works() {
        let patterns = load_gitignore_patterns_from_str("*.log\ncoverage/\nsecret.txt\n");
        assert!(is_gitignored("app.log", "app.log", &patterns));
        assert!(is_gitignored("coverage", "coverage", &patterns));
        assert!(is_gitignored("secret.txt", "secret.txt", &patterns));
        assert!(!is_gitignored("src/main.rs", "main.rs", &patterns));
    }

    fn load_gitignore_patterns_from_str(raw: &str) -> Vec<String> {
        raw.lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with('!'))
            .map(|l| l.trim_start_matches('/').to_string())
            .collect()
    }

    #[test]
    fn read_write_edit_and_replace_all_roundtrip() {
        let dir = std::env::temp_dir().join(format!(
            "codebox_test_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let w = tool_write_file(&dir, "hello.txt", "foo\nline2\nfoo\n");
        assert!(w.ok);

        // Non-unique match without replace_all reports line numbers
        let dup = tool_edit_file(&dir, "hello.txt", "foo", "bar", false);
        assert!(!dup.ok);
        assert!(dup.body.contains("lines 1, 3"));

        // replace_all updates both occurrences and provides feed_detail diff
        let all = tool_edit_file(&dir, "hello.txt", "foo", "bar", true);
        assert!(all.ok);
        assert!(all.summary.contains("2 occurrences"));
        assert!(all.feed_detail.as_deref().unwrap_or("").contains("```diff"));

        let r = tool_read_file(&dir, "hello.txt", Some(1), Some(2));
        assert!(r.ok);
        assert!(r.body.contains("   1 | bar"));
        assert!(r.body.contains("   2 | line2"));

        let g = tool_grep(&dir, "bar", ".", false, 10);
        assert!(g.ok);
        assert!(g.body.contains("hello.txt:1: bar"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn run_command_streams_and_captures_output() {
        let dir = std::env::temp_dir();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let out = tool_run_command(&dir, "echo line_one; echo line_two", 10, Some((&tx, 0.5))).await;
        assert!(out.ok);
        assert!(out.summary.contains("(exit 0)"));
        assert!(out.body.contains("line_one"));
        assert!(out.body.contains("line_two"));
        let mut saw_status = false;
        while let Ok(upd) = rx.try_recv() {
            if matches!(upd, AgentUpdate::Status(s, _) if s.contains("line_")) {
                saw_status = true;
            }
        }
        assert!(saw_status);
    }
}
