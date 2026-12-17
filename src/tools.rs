use serde_json::{Value, json};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

pub struct ToolOutput {
    pub ok: bool,
    pub summary: String,
    pub body: String,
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
                "description": "List files and subdirectories inside a workspace directory (read-only). Ignores .git, target, node_modules, etc.",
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
                "description": "Search for a text pattern across files in the workspace (or a specific relative path). Returns file:line: content matches.",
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
                "description": "Find files matching a glob pattern (e.g. '**/*.rs', 'src/*.ts', '*.toml') inside the workspace.",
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
                "description": "Edit an existing file using exact search/replace. `old_string` must match uniquely in the file; returns a diff preview.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {
                            "type": "string",
                            "description": "Relative file path inside the workspace."
                        },
                        "old_string": {
                            "type": "string",
                            "description": "Exact existing text to replace (must occur once in the file)."
                        },
                        "new_string": {
                            "type": "string",
                            "description": "Replacement text."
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
                "description": "Run a shell command inside the workspace (tests, builds, linters, git, etc.).",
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
        }
    }

    list
}

pub async fn execute_tool(workspace: &Path, name: &str, args: &Value) -> ToolOutput {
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
            tool_edit_file(workspace, rel, old_string, new_string)
        }
        "run_command" => {
            let command = args.get("command").and_then(|v| v.as_str()).unwrap_or("");
            let timeout_secs = args
                .get("timeout_secs")
                .and_then(|v| v.as_u64())
                .unwrap_or(60)
                .clamp(1, 300);
            tool_run_command(workspace, command, timeout_secs).await
        }
        _ => ToolOutput {
            ok: false,
            summary: format!("Unknown tool: {name}"),
            body: format!("Tool '{name}' is not supported."),
        },
    }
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
        Err(e) => {
            return ToolOutput {
                ok: false,
                summary: format!("Blocked list_dir({rel})"),
                body: e,
            };
        }
    };
    if !target.is_dir() {
        return ToolOutput {
            ok: false,
            summary: format!("Not a directory: {rel}"),
            body: format!("Directory does not exist: {}", target.display()),
        };
    }

    let mut entries = Vec::new();
    collect_dir_tree(&target, "", 0, max_depth, 250, &mut entries);

    let summary = format!("Listed {rel} ({} items)", entries.len());
    let body = if entries.is_empty() {
        format!("Directory '{rel}' is empty.")
    } else {
        entries.join("\n")
    };
    ToolOutput {
        ok: true,
        summary,
        body,
    }
}

fn collect_dir_tree(
    dir: &Path,
    indent: &str,
    depth: usize,
    max_depth: usize,
    limit: usize,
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
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if is_dir {
            out.push(format!("{indent}{name}/"));
            if depth + 1 < max_depth {
                collect_dir_tree(
                    &entry.path(),
                    &format!("{indent}  "),
                    depth + 1,
                    max_depth,
                    limit,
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
        Err(e) => {
            return ToolOutput {
                ok: false,
                summary: format!("Blocked read_file({rel})"),
                body: e,
            };
        }
    };

    let raw = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            return ToolOutput {
                ok: false,
                summary: format!("Missing/unreadable {rel}"),
                body: format!("Failed to read '{rel}': {e}"),
            };
        }
    };

    let all_lines: Vec<&str> = raw.lines().collect();
    let total = all_lines.len();
    if total == 0 {
        return ToolOutput {
            ok: true,
            summary: format!("Read {rel} (empty file)"),
            body: String::new(),
        };
    }

    let start = start_line.unwrap_or(1).max(1);
    let end = end_line.unwrap_or(total.min(start + 399)).min(total);
    if start > total {
        return ToolOutput {
            ok: false,
            summary: format!("Line range out of bounds ({rel})"),
            body: format!("start_line {start} exceeds total lines ({total}) in '{rel}'."),
        };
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

    ToolOutput {
        ok: true,
        summary: format!("Read {rel} (L{start}..{shown_end}/{total})"),
        body: formatted,
    }
}

fn tool_grep(
    workspace: &Path,
    pattern: &str,
    rel: &str,
    case_insensitive: bool,
    max_results: usize,
) -> ToolOutput {
    if pattern.is_empty() {
        return ToolOutput {
            ok: false,
            summary: "grep: empty pattern".to_string(),
            body: "Pattern must not be empty.".to_string(),
        };
    }

    let target = match resolve_safe_path(workspace, rel) {
        Ok(p) => p,
        Err(e) => {
            return ToolOutput {
                ok: false,
                summary: format!("Blocked grep({rel})"),
                body: e,
            };
        }
    };
    if !target.exists() {
        return ToolOutput {
            ok: false,
            summary: format!("Path not found: {rel}"),
            body: format!("Path does not exist: {rel}"),
        };
    }

    let needle = if case_insensitive {
        pattern.to_lowercase()
    } else {
        pattern.to_string()
    };

    let mut files = Vec::new();
    if target.is_file() {
        files.push(target);
    } else {
        collect_all_files(&target, 2000, &mut files);
    }

    let mut matches = Vec::new();
    for file in files {
        if matches.len() >= max_results {
            break;
        }
        let Ok(bytes) = std::fs::read(&file) else {
            continue;
        };
        // Skip binary files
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
    ToolOutput {
        ok: true,
        summary,
        body,
    }
}

fn tool_glob(workspace: &Path, pattern: &str, rel: &str) -> ToolOutput {
    if pattern.trim().is_empty() {
        return ToolOutput {
            ok: false,
            summary: "glob: empty pattern".to_string(),
            body: "Pattern must not be empty.".to_string(),
        };
    }

    let target = match resolve_safe_path(workspace, rel) {
        Ok(p) => p,
        Err(e) => {
            return ToolOutput {
                ok: false,
                summary: format!("Blocked glob({rel})"),
                body: e,
            };
        }
    };
    if !target.is_dir() {
        return ToolOutput {
            ok: false,
            summary: format!("Not a directory: {rel}"),
            body: format!("Directory does not exist: {rel}"),
        };
    }

    let mut files = Vec::new();
    collect_all_files(&target, 3000, &mut files);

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
    ToolOutput {
        ok: true,
        summary,
        body,
    }
}

fn collect_all_files(dir: &Path, limit: usize, out: &mut Vec<PathBuf>) {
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
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if is_dir {
            collect_all_files(&path, limit, out);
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
        return ToolOutput {
            ok: false,
            summary: "write_file: missing path".to_string(),
            body: "Path must not be empty.".to_string(),
        };
    }

    let path = match resolve_safe_path(workspace, rel) {
        Ok(p) => p,
        Err(e) => {
            return ToolOutput {
                ok: false,
                summary: format!("Blocked write_file({rel})"),
                body: e,
            };
        }
    };

    if let Some(parent) = path.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            return ToolOutput {
                ok: false,
                summary: format!("Failed to create parent dir for {rel}"),
                body: format!("Error: {e}"),
            };
        }
    }

    let existed = path.exists();
    match std::fs::write(&path, content) {
        Ok(_) => {
            let lines = content.lines().count();
            let action = if existed { "Updated" } else { "Created" };
            ToolOutput {
                ok: true,
                summary: format!("{action} {rel} ({lines} lines)"),
                body: format!("{action} '{rel}' ({} bytes, {lines} lines).", content.len()),
            }
        }
        Err(e) => ToolOutput {
            ok: false,
            summary: format!("Failed writing {rel}"),
            body: format!("Error writing '{rel}': {e}"),
        },
    }
}

pub fn format_diff_preview(old_string: &str, new_string: &str) -> String {
    let mut diff = String::new();
    for line in old_string.lines().take(20) {
        diff.push_str(&format!("- {line}\n"));
    }
    if old_string.lines().count() > 20 {
        diff.push_str("- ... (truncated)\n");
    }
    for line in new_string.lines().take(20) {
        diff.push_str(&format!("+ {line}\n"));
    }
    if new_string.lines().count() > 20 {
        diff.push_str("+ ... (truncated)\n");
    }
    diff.trim_end().to_string()
}

fn tool_edit_file(workspace: &Path, rel: &str, old_string: &str, new_string: &str) -> ToolOutput {
    if rel.trim().is_empty() || old_string.is_empty() {
        return ToolOutput {
            ok: false,
            summary: "edit_file: missing path or old_string".to_string(),
            body: "Both 'path' and non-empty 'old_string' are required.".to_string(),
        };
    }

    let path = match resolve_safe_path(workspace, rel) {
        Ok(p) => p,
        Err(e) => {
            return ToolOutput {
                ok: false,
                summary: format!("Blocked edit_file({rel})"),
                body: e,
            };
        }
    };

    let raw = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            return ToolOutput {
                ok: false,
                summary: format!("Failed reading {rel}"),
                body: format!("Error reading '{rel}': {e}"),
            };
        }
    };

    let match_count = raw.matches(old_string).count();
    if match_count == 0 {
        return ToolOutput {
            ok: false,
            summary: format!("old_string not found in {rel}"),
            body: format!(
                "`old_string` was not found in '{rel}'. Read the file first to get the exact text."
            ),
        };
    }
    if match_count > 1 {
        return ToolOutput {
            ok: false,
            summary: format!("old_string matched {match_count}x in {rel}"),
            body: format!(
                "`old_string` matched {match_count} times in '{rel}'. Include more surrounding context so it matches uniquely."
            ),
        };
    }

    let updated = raw.replacen(old_string, new_string, 1);
    if let Err(e) = std::fs::write(&path, &updated) {
        return ToolOutput {
            ok: false,
            summary: format!("Failed writing {rel}"),
            body: format!("Error writing '{rel}': {e}"),
        };
    }

    let old_lines = old_string.lines().count();
    let new_lines = new_string.lines().count();
    let diff = format_diff_preview(old_string, new_string);

    ToolOutput {
        ok: true,
        summary: format!("Edited {rel} (-{old_lines}/+{new_lines} lines)"),
        body: format!("Edited '{rel}' successfully.\n\nDiff preview:\n```diff\n{diff}\n```"),
    }
}

async fn tool_run_command(workspace: &Path, command: &str, timeout_secs: u64) -> ToolOutput {
    if command.trim().is_empty() {
        return ToolOutput {
            ok: false,
            summary: "run_command: empty command".to_string(),
            body: "Command must not be empty.".to_string(),
        };
    }

    let mut cmd = Command::new("bash");
    cmd.arg("-c")
        .arg(command)
        .current_dir(workspace)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let res = tokio::time::timeout(Duration::from_secs(timeout_secs), cmd.output()).await;
    match res {
        Err(_) => ToolOutput {
            ok: false,
            summary: format!("Timed out after {timeout_secs}s"),
            body: format!("Command timed out after {timeout_secs}s: {command}"),
        },
        Ok(Err(e)) => ToolOutput {
            ok: false,
            summary: format!("Failed to spawn command: {e}"),
            body: format!("Failed to execute '{command}': {e}"),
        },
        Ok(Ok(out)) => {
            let code = out.status.code().unwrap_or(-1);
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);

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

            let ok = out.status.success();
            let single_line = command.split_whitespace().collect::<Vec<_>>().join(" ");
            let preview = if single_line.chars().count() > 48 {
                let s: String = single_line.chars().take(47).collect();
                format!("{s}…")
            } else {
                single_line
            };
            ToolOutput {
                ok,
                summary: format!("{preview} (exit {code})"),
                body,
            }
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
    fn read_write_edit_roundtrip() {
        let dir = std::env::temp_dir().join(format!(
            "codebox_test_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let w = tool_write_file(&dir, "hello.txt", "line1\nline2\nline3\n");
        assert!(w.ok);

        let r = tool_read_file(&dir, "hello.txt", Some(2), Some(3));
        assert!(r.ok);
        assert!(r.body.contains("   2 | line2"));
        assert!(r.body.contains("   3 | line3"));
        assert!(!r.body.contains("line1"));

        let e = tool_edit_file(&dir, "hello.txt", "line2", "LINE_TWO");
        assert!(e.ok);
        assert!(e.body.contains("- line2"));
        assert!(e.body.contains("+ LINE_TWO"));

        let g = tool_grep(&dir, "LINE_TWO", ".", false, 10);
        assert!(g.ok);
        assert!(g.body.contains("hello.txt:2: LINE_TWO"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
