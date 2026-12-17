use futures::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{Semaphore, mpsc, oneshot};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TokenUsage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
}

use crate::app::{PermissionMode, compute_context_stats};
use crate::config::{SavedConfig, load_saved_config};
use crate::tools::{
    ToolOutput, execute_tool_with_tx, format_diff_preview, load_workspace_instructions,
    locate_harness_repo, resolve_safe_subdir, tool_definitions, tool_definitions_filtered,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LlmProvider {
    SarvamAi,
    Ollama,
    OpenAiCompat,
}

impl LlmProvider {
    pub fn label(&self) -> &'static str {
        match self {
            LlmProvider::SarvamAi => "sarvam-ai",
            LlmProvider::Ollama => "ollama",
            LlmProvider::OpenAiCompat => "openai-api",
        }
    }
}

#[derive(Debug, Clone)]
pub struct AgentConfig {
    pub provider: LlmProvider,
    pub model: String,
    pub base_url: String,
    pub api_key: Option<String>,
}

impl AgentConfig {
    pub fn context_limit(&self) -> u64 {
        model_context_limit(&self.model, &self.provider)
    }

    pub fn from_saved(saved: &SavedConfig) -> Self {
        let provider = match saved.provider.as_str() {
            "sarvam-ai" => LlmProvider::SarvamAi,
            "ollama" => LlmProvider::Ollama,
            _ => LlmProvider::OpenAiCompat,
        };
        Self {
            provider,
            model: saved.model.clone(),
            base_url: saved.base_url.clone(),
            api_key: saved.api_key.clone(),
        }
    }

    pub fn detect() -> Self {
        if let Some(saved) = load_saved_config() {
            return Self::from_saved(&saved);
        }

        if let Ok(key) = std::env::var("SARVAM_API_KEY") {
            if !key.trim().is_empty() {
                let raw_base = std::env::var("SARVAM_BASE_URL")
                    .unwrap_or_else(|_| "https://api.sarvam.ai/v2".to_string());
                let base_url = if raw_base.trim_end_matches('/').ends_with("/chat/completions") {
                    raw_base
                } else {
                    format!("{}/chat/completions", raw_base.trim_end_matches('/'))
                };
                let model = std::env::var("CODEBOX_MODEL")
                    .or_else(|_| std::env::var("SARVAM_MODEL"))
                    .unwrap_or_else(|_| "deepseekv4.1-flash-1017".to_string());
                return Self {
                    provider: LlmProvider::SarvamAi,
                    model,
                    base_url,
                    api_key: Some(key),
                };
            }
        }

        if let Ok(key) =
            std::env::var("CODEBOX_API_KEY").or_else(|_| std::env::var("OPENAI_API_KEY"))
        {
            if !key.trim().is_empty() {
                let base_url = std::env::var("CODEBOX_BASE_URL")
                    .unwrap_or_else(|_| "https://api.openai.com/v1/chat/completions".to_string());
                let model =
                    std::env::var("CODEBOX_MODEL").unwrap_or_else(|_| "gpt-4o-mini".to_string());
                return Self {
                    provider: LlmProvider::OpenAiCompat,
                    model,
                    base_url,
                    api_key: Some(key),
                };
            }
        }

        let base_url = std::env::var("OLLAMA_HOST")
            .unwrap_or_else(|_| "http://127.0.0.1:11434".to_string());
        let model =
            std::env::var("CODEBOX_MODEL").unwrap_or_else(|_| detect_ollama_model(&base_url));
        Self {
            provider: LlmProvider::Ollama,
            model,
            base_url,
            api_key: None,
        }
    }
}

pub fn model_context_limit(model: &str, provider: &LlmProvider) -> u64 {
    if let Ok(raw) = std::env::var("CODEBOX_CTX_LIMIT") {
        if let Ok(val) = raw.trim().parse::<u64>() {
            if val >= 4_096 {
                return val;
            }
        }
    }
    let m = model.to_lowercase();
    if m.contains("claude") {
        return 200_000;
    }
    if m.contains("gemini") {
        return 1_000_000;
    }
    if m.contains("gpt-4.1") || m.contains("gpt-4o") || m.contains("o1") || m.contains("o3") {
        return 128_000;
    }
    if m.contains("deepseek") || m.contains("llama-3.3") || m.contains("llama-3.1") || m.contains("gemma4") {
        return 128_000;
    }
    if *provider == LlmProvider::Ollama {
        return 32_768;
    }
    128_000
}

pub fn list_ollama_models(_base_url: &str) -> Vec<String> {
    let Ok(out) = std::process::Command::new("ollama").arg("list").output() else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    stdout
        .lines()
        .skip(1)
        .filter_map(|line| line.split_whitespace().next().map(String::from))
        .filter(|name| !name.contains("embed"))
        .collect()
}

fn detect_ollama_model(base_url: &str) -> String {
    let models = list_ollama_models(base_url);
    for preferred in ["gemma4", "glm-5.3-flash", "qwen", "llama", "nemotron"] {
        if let Some(m) = models.iter().find(|m| m.contains(preferred)) {
            return m.clone();
        }
    }
    models
        .into_iter()
        .next()
        .unwrap_or_else(|| "gemma4:31b-cloud".to_string())
}

#[derive(Debug)]
pub enum AgentUpdate {
    Status(String, f64),
    ToolStart { name: String, detail: String },
    ToolDone {
        name: String,
        ok: bool,
        summary: String,
        feed_detail: Option<String>,
    },
    Confirm {
        title: String,
        detail: String,
        reply: oneshot::Sender<bool>,
    },
    StreamDelta(String),
    Usage(TokenUsage),
    AssistantReply(String),
    HistoryUpdated(Vec<Value>),
    Compacted {
        new_history: Vec<Value>,
        summary: String,
        before_msgs: usize,
        after_msgs: usize,
    },
    Error(String),
    Cancelled,
    Finished,
}

const BASE_SYSTEM_PROMPT: &str = "\
You are CODEBOX, a focused software engineering and coding agent.
Your job is to explore, understand, edit, build, and test code inside the active workspace.

You have 8 focused tools:
Read-only:
1. list_dir: list files and subdirectories inside the workspace.
2. read_file: read a file inside the workspace with line numbers and optional start_line/end_line range.
3. grep: search for a text pattern across files in the workspace.
4. glob: find files matching a glob pattern (e.g. '**/*.rs', 'src/*.ts').

Mutating:
5. write_file: create or overwrite a file inside the workspace.
6. edit_file: edit an existing file using exact search/replace (old_string -> new_string, optional replace_all) with diff preview.
7. run_command: run a shell command inside the workspace (tests, builds, linters, git).

Delegation & Self-Improvement:
8. spawn_subagent: delegate a focused research or coding subtask to an isolated subagent (up to 3 run concurrently).
9. improve_harness: self-improve CODEBOX's own Rust harness on an isolated git branch, gated by `cargo test` (auto-rolls back on failure).

Rules:
- Read before editing: always inspect relevant files with list_dir, glob, grep, and read_file before modifying code.
- Batch independent tool calls (e.g. multiple read_file or write_file calls) in a single turn when possible to minimize round-trips.
- Prefer edit_file over write_file for targeted changes to existing files.
- Strictly follow the user's request. If the user only asks to explain, review, or search, use read-only tools and do not modify files.
- After making code changes, run relevant tests or builds with run_command to verify correctness, then stop and summarize concisely once verification passes.
- Be concise, accurate, and cite exact file paths and symbol names you observed.";

pub fn build_system_prompt(workspace: &Path) -> String {
    let mut prompt = BASE_SYSTEM_PROMPT.to_string();
    let instructions = load_workspace_instructions(workspace);
    if !instructions.is_empty() {
        prompt.push_str("\n\n=== Workspace Instructions ===");
        for (filename, content) in instructions {
            prompt.push_str(&format!("\n\n--- {filename} ---\n{content}"));
        }
    }
    prompt
}

fn is_mutating_tool(name: &str) -> bool {
    matches!(
        name,
        "write_file" | "edit_file" | "run_command" | "improve_harness"
    )
}

fn is_read_only_tool(name: &str) -> bool {
    matches!(name, "list_dir" | "read_file" | "grep" | "glob")
}

fn is_destructive_command(cmd: &str) -> bool {
    let lower = cmd.to_lowercase();
    lower.contains("rm -rf")
        || lower.contains("rm -fr")
        || lower.contains("git reset --hard")
        || lower.contains("git push --force")
        || lower.contains("git push -f")
        || lower.contains("mkfs")
        || lower.contains("dd if=")
}

/// Prune bulky tool outputs older than the most recent `keep_tail` messages.
pub fn prune_stale_tool_outputs(messages: &mut [Value], keep_tail: usize) {
    let cutoff = messages.len().saturating_sub(keep_tail);
    for msg in messages.iter_mut().take(cutoff) {
        if msg.get("role").and_then(|r| r.as_str()) == Some("tool") {
            if let Some(content) = msg.get("content").and_then(|c| c.as_str()) {
                if content.len() > 1_200 {
                    let head: String = content.chars().take(180).collect();
                    let lines = content.lines().count();
                    msg["content"] = json!(format!(
                        "[pruned earlier tool output ({lines} lines): {head}…]"
                    ));
                }
            }
        }
    }
}

pub async fn run_agent_task(
    config: AgentConfig,
    workspace: PathBuf,
    prior_messages: Vec<Value>,
    user_goal: String,
    permission_mode: PermissionMode,
    tx: mpsc::UnboundedSender<AgentUpdate>,
    mut cancel_rx: oneshot::Receiver<()>,
) {
    let sys_prompt = build_system_prompt(&workspace);
    let mut messages = if prior_messages.is_empty() {
        vec![json!({ "role": "system", "content": sys_prompt })]
    } else {
        let mut hist = prior_messages;
        if hist.first().and_then(|m| m.get("role")).and_then(|r| r.as_str()) == Some("system") {
            hist[0] = json!({ "role": "system", "content": sys_prompt });
        }
        hist
    };
    messages.push(json!({ "role": "user", "content": user_goal }));

    let tools = tool_definitions();
    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            let _ = tx.send(AgentUpdate::Error(format!("HTTP client error: {e}")));
            let _ = tx.send(AgentUpdate::Finished);
            return;
        }
    };

    let ctx_limit = config.context_limit();
    let max_steps: usize = std::env::var("CODEBOX_MAX_STEPS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(60)
        .clamp(10, 150);
    let empty_tools = json!([]);
    let mut nudged = false;

    for step in 0..max_steps {
        let progress = ((step as f64 + 0.3) / max_steps as f64).clamp(0.08, 0.92);
        let is_final_step = step + 1 == max_steps;

        // Keep context lean across long multi-turn tool loops
        prune_stale_tool_outputs(&mut messages, 8);
        let stats = compute_context_stats(&messages, None, ctx_limit);
        if stats.pct >= 80.0 && messages.len() > 6 {
            let _ = tx.send(AgentUpdate::Status(
                "Auto-compacting context…".to_string(),
                progress,
            ));
            if let Ok((compacted, _summary)) =
                compact_history(&client, &config, &workspace, &messages, "").await
            {
                messages = compacted;
                let _ = tx.send(AgentUpdate::HistoryUpdated(messages.clone()));
            }
        }

        // Inject wrap-up nudge near step limit so the agent finishes cleanly
        if !nudged && step >= max_steps.saturating_sub(4) && !is_final_step {
            nudged = true;
            messages.push(json!({
                "role": "user",
                "content": "Note: Only a few steps remain in this turn. Stop further exploration, run any final verification needed, and provide a concise summary of what was completed and any remaining items."
            }));
        }

        if is_final_step {
            messages.push(json!({
                "role": "user",
                "content": "Final step: do not call any more tools. Provide a concise summary of what was completed, verified, and any remaining items."
            }));
        }

        let status_msg = if is_final_step {
            "Summarizing…".to_string()
        } else if step == 0 {
            "Thinking…".to_string()
        } else {
            format!("Thinking (step {})…", step + 1)
        };
        let _ = tx.send(AgentUpdate::Status(status_msg, progress));

        let step_tools = if is_final_step { &empty_tools } else { &tools };
        let llm_res = tokio::select! {
            res = call_llm(&client, &config, &messages, step_tools, &tx) => res,
            _ = &mut cancel_rx => {
                let _ = tx.send(AgentUpdate::Cancelled);
                let _ = tx.send(AgentUpdate::Finished);
                return;
            }
        };

        let assistant_msg = match llm_res {
            Ok(m) => m,
            Err(e) => {
                let _ = tx.send(AgentUpdate::Error(e));
                let _ = tx.send(AgentUpdate::Finished);
                return;
            }
        };

        let tool_calls = assistant_msg
            .get("tool_calls")
            .and_then(|tc| tc.as_array())
            .cloned()
            .unwrap_or_default();

        messages.push(assistant_msg.clone());

        if tool_calls.is_empty() {
            let content = extract_assistant_text(&assistant_msg);
            let _ = tx.send(AgentUpdate::HistoryUpdated(messages));
            let _ = tx.send(AgentUpdate::AssistantReply(content));
            let _ = tx.send(AgentUpdate::Finished);
            return;
        }

        // Partition turn tool_calls:
        // 1. `spawn_subagent` calls run concurrently (up to 3 at a time).
        // 2. Read-only tools (`list_dir`, `read_file`, `grep`, `glob`) run concurrently.
        // 3. Mutating tools (`write_file`, `edit_file`, `run_command`) run sequentially.
        let mut sub_batch: Vec<(usize, Value)> = Vec::new();
        let mut ro_batch: Vec<(usize, Value)> = Vec::new();
        let mut seq_calls: Vec<(usize, Value)> = Vec::new();
        for (idx, tc) in tool_calls.into_iter().enumerate() {
            let name = tc
                .pointer("/function/name")
                .and_then(|n| n.as_str())
                .unwrap_or("");
            if name == "spawn_subagent" {
                sub_batch.push((idx, tc));
            } else if is_read_only_tool(name) {
                ro_batch.push((idx, tc));
            } else {
                seq_calls.push((idx, tc));
            }
        }

        let mut indexed_results: Vec<(usize, Value)> = Vec::new();

        if !sub_batch.is_empty() {
            let sem = Arc::new(Semaphore::new(3));
            let _ = tx.send(AgentUpdate::Status(
                format!("Running {} subagent(s) in parallel…", sub_batch.len()),
                progress,
            ));

            let futs = sub_batch.into_iter().map(|(idx, tc)| {
                let sem = Arc::clone(&sem);
                let client = client.clone();
                let config = config.clone();
                let workspace = workspace.clone();
                let tx = tx.clone();

                async move {
                    let _permit = sem.acquire_owned().await;
                    let fn_obj = tc.get("function").unwrap_or(&Value::Null);
                    let raw_args = fn_obj.get("arguments").cloned().unwrap_or(json!({}));
                    let args = match raw_args {
                        Value::String(s) => serde_json::from_str::<Value>(&s).unwrap_or(json!({})),
                        other => other,
                    };

                    let role = args
                        .get("role")
                        .and_then(|v| v.as_str())
                        .unwrap_or("worker")
                        .trim()
                        .to_string();
                    let task = args
                        .get("task")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let read_only = args
                        .get("read_only")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);

                    let step_name = format!("subagent[{role}]");
                    let sub_ws = match args.get("subdir").and_then(|v| v.as_str()) {
                        Some(rel) if !rel.trim().is_empty() => {
                            match resolve_safe_subdir(&workspace, rel.trim()) {
                                Ok(p) => p,
                                Err(e) => {
                                    let _ = tx.send(AgentUpdate::ToolStart {
                                        name: step_name.clone(),
                                        detail: e.clone(),
                                    });
                                    let _ = tx.send(AgentUpdate::ToolDone {
                                        name: step_name,
                                        ok: false,
                                        summary: e.clone(),
                                        feed_detail: None,
                                    });
                                    let mut tool_msg = json!({ "role": "tool", "content": e });
                                    if let Some(id) = tc.get("id").and_then(|i| i.as_str()) {
                                        tool_msg["tool_call_id"] = json!(id);
                                    }
                                    if config.provider == LlmProvider::Ollama {
                                        tool_msg["name"] = json!("spawn_subagent");
                                    }
                                    return (idx, tool_msg);
                                }
                            }
                        }
                        _ => workspace.clone(),
                    };

                    let preview: String = task.chars().take(48).collect();
                    let _ = tx.send(AgentUpdate::ToolStart {
                        name: step_name.clone(),
                        detail: preview,
                    });

                    let sub_mode = if read_only || permission_mode == PermissionMode::Plan {
                        PermissionMode::Plan
                    } else {
                        PermissionMode::Auto
                    };

                    let (ok, summary, report) = match run_subagent_task(
                        &client,
                        &config,
                        sub_ws,
                        &role,
                        &task,
                        sub_mode,
                        Some(&tx),
                    )
                    .await
                    {
                        Ok(rep) => (true, format!("{role} completed"), rep),
                        Err(e) => (false, format!("{role} failed: {e}"), e),
                    };

                    let _ = tx.send(AgentUpdate::ToolDone {
                        name: step_name,
                        ok,
                        summary,
                        feed_detail: None,
                    });

                    let mut tool_msg = json!({
                        "role": "tool",
                        "content": report,
                    });
                    if let Some(id) = tc.get("id").and_then(|i| i.as_str()) {
                        tool_msg["tool_call_id"] = json!(id);
                    }
                    if config.provider == LlmProvider::Ollama {
                        tool_msg["name"] = json!("spawn_subagent");
                    }
                    (idx, tool_msg)
                }
            });

            let batch_res = tokio::select! {
                res = join_all(futs) => res,
                _ = &mut cancel_rx => {
                    let _ = tx.send(AgentUpdate::Cancelled);
                    let _ = tx.send(AgentUpdate::Finished);
                    return;
                }
            };
            indexed_results.extend(batch_res);
        }

        if !ro_batch.is_empty() {
            let ro_futs = ro_batch.into_iter().map(|(idx, tc)| {
                let workspace = workspace.clone();
                let tx = tx.clone();
                let provider = config.provider.clone();
                async move {
                    let fn_obj = tc.get("function").unwrap_or(&Value::Null);
                    let name = fn_obj
                        .get("name")
                        .and_then(|n| n.as_str())
                        .unwrap_or("unknown")
                        .to_string();
                    let raw_args = fn_obj.get("arguments").cloned().unwrap_or(json!({}));
                    let args = match raw_args {
                        Value::String(s) => serde_json::from_str::<Value>(&s).unwrap_or(json!({})),
                        other => other,
                    };
                    let detail = summarize_tool_args(&name, &args);
                    let _ = tx.send(AgentUpdate::ToolStart {
                        name: name.clone(),
                        detail,
                    });
                    let tool_out = execute_tool_with_tx(&workspace, &name, &args, None).await;
                    let _ = tx.send(AgentUpdate::ToolDone {
                        name: name.clone(),
                        ok: tool_out.ok,
                        summary: tool_out.summary.clone(),
                        feed_detail: tool_out.feed_detail.clone(),
                    });
                    let mut tool_msg = json!({
                        "role": "tool",
                        "content": tool_out.body,
                    });
                    if let Some(id) = tc.get("id").and_then(|i| i.as_str()) {
                        tool_msg["tool_call_id"] = json!(id);
                    }
                    if provider == LlmProvider::Ollama {
                        tool_msg["name"] = json!(name);
                    }
                    (idx, tool_msg)
                }
            });

            let ro_res = tokio::select! {
                res = join_all(ro_futs) => res,
                _ = &mut cancel_rx => {
                    let _ = tx.send(AgentUpdate::Cancelled);
                    let _ = tx.send(AgentUpdate::Finished);
                    return;
                }
            };
            indexed_results.extend(ro_res);
        }

        for (idx, tc) in seq_calls {
            let fn_obj = tc.get("function").unwrap_or(&Value::Null);
            let name = fn_obj
                .get("name")
                .and_then(|n| n.as_str())
                .unwrap_or("unknown")
                .to_string();

            let raw_args = fn_obj.get("arguments").cloned().unwrap_or(json!({}));
            let args = match raw_args {
                Value::String(s) => serde_json::from_str::<Value>(&s).unwrap_or(json!({})),
                other => other,
            };

            let detail = summarize_tool_args(&name, &args);
            let mutating = is_mutating_tool(&name);

            if permission_mode == PermissionMode::Plan && mutating {
                let msg = format!(
                    "Blocked `{name}` in Plan (Read-Only) mode — press Shift+Tab to switch to Ask or Auto."
                );
                let _ = tx.send(AgentUpdate::ToolDone {
                    name: name.clone(),
                    ok: false,
                    summary: msg.clone(),
                    feed_detail: None,
                });
                let mut tool_msg = json!({
                    "role": "tool",
                    "content": msg,
                });
                if let Some(id) = tc.get("id").and_then(|i| i.as_str()) {
                    tool_msg["tool_call_id"] = json!(id);
                }
                if config.provider == LlmProvider::Ollama {
                    tool_msg["name"] = json!(name);
                }
                indexed_results.push((idx, tool_msg));
                continue;
            }

            let destructive_cmd = name == "run_command"
                && args
                    .get("command")
                    .and_then(|v| v.as_str())
                    .is_some_and(is_destructive_command);

            let apply_harness = name == "improve_harness"
                && args
                    .get("apply")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);

            let needs_confirm = destructive_cmd
                || apply_harness
                || (permission_mode == PermissionMode::Ask && mutating);

            if needs_confirm {
                let (confirm_title, confirm_detail) = if name == "edit_file" {
                    let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
                    let old_s = args
                        .get("old_string")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let new_s = args
                        .get("new_string")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let preview = format_diff_preview(old_s, new_s);
                    let first_diff = preview.lines().take(3).collect::<Vec<_>>().join(" | ");
                    (
                        format!("Apply edit to `{path}`?"),
                        if first_diff.is_empty() {
                            path.to_string()
                        } else {
                            first_diff
                        },
                    )
                } else if name == "run_command" {
                    let cmd = args.get("command").and_then(|v| v.as_str()).unwrap_or("");
                    (
                        if destructive_cmd {
                            "Approve destructive command?".to_string()
                        } else {
                            "Approve `run_command`?".to_string()
                        },
                        cmd.chars().take(72).collect(),
                    )
                } else if name == "improve_harness" {
                    let goal = args.get("goal").and_then(|v| v.as_str()).unwrap_or("");
                    (
                        if apply_harness {
                            "Apply self-improvement to CODEBOX `main`?".to_string()
                        } else {
                            "Run `improve_harness` on isolated branch?".to_string()
                        },
                        goal.chars().take(72).collect(),
                    )
                } else {
                    (
                        format!("Approve `{name}`?"),
                        if detail.is_empty() {
                            "Mutating action in Ask mode".to_string()
                        } else {
                            detail.clone()
                        },
                    )
                };

                let _ = tx.send(AgentUpdate::Status(
                    format!("Waiting for confirmation ({name})..."),
                    progress,
                ));
                let (reply_tx, reply_rx) = oneshot::channel();
                let _ = tx.send(AgentUpdate::Confirm {
                    title: confirm_title,
                    detail: confirm_detail,
                    reply: reply_tx,
                });

                let approved = tokio::select! {
                    res = reply_rx => res.unwrap_or(false),
                    _ = &mut cancel_rx => {
                        let _ = tx.send(AgentUpdate::Cancelled);
                        let _ = tx.send(AgentUpdate::Finished);
                        return;
                    }
                };

                if !approved {
                    let msg = format!("Declined `{name}` (user answered No).");
                    let _ = tx.send(AgentUpdate::ToolDone {
                        name: name.clone(),
                        ok: false,
                        summary: msg.clone(),
                        feed_detail: None,
                    });
                    let mut tool_msg = json!({
                        "role": "tool",
                        "content": msg,
                    });
                    if let Some(id) = tc.get("id").and_then(|i| i.as_str()) {
                        tool_msg["tool_call_id"] = json!(id);
                    }
                    if config.provider == LlmProvider::Ollama {
                        tool_msg["name"] = json!(name);
                    }
                    indexed_results.push((idx, tool_msg));
                    continue;
                }
            }

            let _ = tx.send(AgentUpdate::ToolStart {
                name: name.clone(),
                detail,
            });
            let step_pct = ((step as f64 + 0.7) / max_steps as f64).clamp(0.12, 0.95);
            let _ = tx.send(AgentUpdate::Status(format!("Running {name}..."), step_pct));

            let tool_out = if name == "improve_harness" {
                tokio::select! {
                    res = execute_improve_harness(&client, &config, &args, &tx, step_pct) => res,
                    _ = &mut cancel_rx => {
                        let _ = tx.send(AgentUpdate::Cancelled);
                        let _ = tx.send(AgentUpdate::Finished);
                        return;
                    }
                }
            } else {
                tokio::select! {
                    res = execute_tool_with_tx(&workspace, &name, &args, Some((&tx, step_pct))) => res,
                    _ = &mut cancel_rx => {
                        let _ = tx.send(AgentUpdate::Cancelled);
                        let _ = tx.send(AgentUpdate::Finished);
                        return;
                    }
                }
            };

            let _ = tx.send(AgentUpdate::ToolDone {
                name: name.clone(),
                ok: tool_out.ok,
                summary: tool_out.summary.clone(),
                feed_detail: tool_out.feed_detail.clone(),
            });

            let mut tool_msg = json!({
                "role": "tool",
                "content": tool_out.body,
            });
            if let Some(id) = tc.get("id").and_then(|i| i.as_str()) {
                tool_msg["tool_call_id"] = json!(id);
            }
            if config.provider == LlmProvider::Ollama {
                tool_msg["name"] = json!(name);
            }
            indexed_results.push((idx, tool_msg));
        }

        indexed_results.sort_by_key(|(idx, _)| *idx);
        for (_, msg) in indexed_results {
            messages.push(msg);
        }
    }

    let _ = tx.send(AgentUpdate::Error(format!(
        "Reached maximum agent steps ({max_steps}) without finishing."
    )));
    let _ = tx.send(AgentUpdate::Finished);
}

/// Run an isolated subagent loop (no recursive `spawn_subagent`, max 8 steps).
pub async fn run_subagent_task(
    client: &reqwest::Client,
    config: &AgentConfig,
    workspace: PathBuf,
    role: &str,
    task: &str,
    mode: PermissionMode,
    parent_tx: Option<&mpsc::UnboundedSender<AgentUpdate>>,
) -> Result<String, String> {
    let sys = format!(
        "You are a focused CODEBOX subagent with role `{role}`. \
         Complete ONLY the assigned task inside `{}` and return a crisp, factual report for the Master Agent.{}",
        workspace.display(),
        if mode == PermissionMode::Plan {
            " You are in READ-ONLY mode: only use list_dir, read_file, grep, glob."
        } else {
            ""
        }
    );

    let mut messages = vec![
        json!({ "role": "system", "content": sys }),
        json!({ "role": "user", "content": task }),
    ];
    let tools = tool_definitions_filtered(false);
    let (quiet_tx, _quiet_rx) = mpsc::unbounded_channel();

    for step in 0..8 {
        if let Some(tx) = parent_tx {
            let _ = tx.send(AgentUpdate::Status(
                format!("subagent[{role}] thinking (step {})…", step + 1),
                0.5,
            ));
        }
        let assistant_msg = call_llm(client, config, &messages, &tools, &quiet_tx).await?;
        let tool_calls = assistant_msg
            .get("tool_calls")
            .and_then(|tc| tc.as_array())
            .cloned()
            .unwrap_or_default();
        messages.push(assistant_msg.clone());

        if tool_calls.is_empty() {
            return Ok(extract_assistant_text(&assistant_msg));
        }

        for tc in tool_calls {
            let fn_obj = tc.get("function").unwrap_or(&Value::Null);
            let name = fn_obj
                .get("name")
                .and_then(|n| n.as_str())
                .unwrap_or("unknown")
                .to_string();
            let raw_args = fn_obj.get("arguments").cloned().unwrap_or(json!({}));
            let args = match raw_args {
                Value::String(s) => serde_json::from_str::<Value>(&s).unwrap_or(json!({})),
                other => other,
            };

            if let Some(tx) = parent_tx {
                let _ = tx.send(AgentUpdate::Status(
                    format!("subagent[{role}] running {name}…"),
                    0.5,
                ));
            }

            let out_body = if mode == PermissionMode::Plan && is_mutating_tool(&name) {
                format!("Blocked `{name}` in read-only subagent.")
            } else {
                execute_tool_with_tx(&workspace, &name, &args, None)
                    .await
                    .body
            };

            let mut tool_msg = json!({
                "role": "tool",
                "content": out_body,
            });
            if let Some(id) = tc.get("id").and_then(|i| i.as_str()) {
                tool_msg["tool_call_id"] = json!(id);
            }
            if config.provider == LlmProvider::Ollama {
                tool_msg["name"] = json!(name);
            }
            messages.push(tool_msg);
        }
    }

    Err("Subagent reached max steps (8)".to_string())
}

async fn run_git_cmd(repo: &Path, args: &[&str]) -> Result<String, String> {
    let out = tokio::process::Command::new("git")
        .args(args)
        .current_dir(repo)
        .output()
        .await
        .map_err(|e| format!("git {} failed: {e}", args.join(" ")))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

async fn rollback_evolve_branch(repo: &Path, orig_branch: &str, evolve_branch: &str) {
    let _ = run_git_cmd(repo, &["reset", "--hard", "HEAD"]).await;
    let _ = run_git_cmd(repo, &["clean", "-fd"]).await;
    let _ = run_git_cmd(repo, &["checkout", orig_branch]).await;
    let _ = run_git_cmd(repo, &["branch", "-D", evolve_branch]).await;
}

async fn execute_improve_harness(
    client: &reqwest::Client,
    config: &AgentConfig,
    args: &Value,
    tx: &mpsc::UnboundedSender<AgentUpdate>,
    progress: f64,
) -> ToolOutput {
    let goal = args
        .get("goal")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if goal.is_empty() {
        return ToolOutput {
            ok: false,
            summary: "improve_harness: empty goal".to_string(),
            body: "A non-empty 'goal' is required.".to_string(),
            feed_detail: None,
        };
    }
    let apply = args.get("apply").and_then(|v| v.as_bool()).unwrap_or(false);

    let repo = match locate_harness_repo() {
        Ok(r) => r,
        Err(e) => {
            return ToolOutput {
                ok: false,
                summary: "Harness repo not found".to_string(),
                body: e,
                feed_detail: None,
            };
        }
    };

    let status = run_git_cmd(&repo, &["status", "--porcelain"])
        .await
        .unwrap_or_default();
    if !status.is_empty() {
        return ToolOutput {
            ok: false,
            summary: "Harness repo has uncommitted changes".to_string(),
            body: "Commit or stash uncommitted changes in the CODEBOX repo before running improve_harness.".to_string(),
            feed_detail: None,
        };
    }

    let orig_branch = run_git_cmd(&repo, &["rev-parse", "--abbrev-ref", "HEAD"])
        .await
        .unwrap_or_else(|_| "main".to_string());
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let evolve_branch = format!("evolve-{ts}");

    if let Err(e) = run_git_cmd(&repo, &["checkout", "-b", &evolve_branch]).await {
        return ToolOutput {
            ok: false,
            summary: "Failed to create evolve branch".to_string(),
            body: e,
            feed_detail: None,
        };
    }

    let _ = tx.send(AgentUpdate::Status(
        format!("improve_harness: editing on {evolve_branch}…"),
        progress,
    ));

    let sub_task = format!(
        "You are improving CODEBOX's own Rust harness in `{}` on branch `{evolve_branch}`.\n\
         Goal: {goal}\n\n\
         Inspect the relevant files (src/agent.rs, src/tools.rs, src/app.rs, src/ui.rs, tests/harness_evals.rs), \
         implement the improvement cleanly, add or update unit tests, and run `cargo test` to verify.",
        repo.display()
    );

    let sub_res = run_subagent_task(
        client,
        config,
        repo.clone(),
        "harness-evolver",
        &sub_task,
        PermissionMode::Auto,
        Some(tx),
    )
    .await;

    if let Err(e) = sub_res {
        rollback_evolve_branch(&repo, &orig_branch, &evolve_branch).await;
        return ToolOutput {
            ok: false,
            summary: "improve_harness subagent failed (rolled back)".to_string(),
            body: format!("Subagent failed and branch `{evolve_branch}` was rolled back: {e}"),
            feed_detail: None,
        };
    }

    let _ = tx.send(AgentUpdate::Status(
        "improve_harness: running `cargo test` gate…".to_string(),
        progress,
    ));

    let test_out = tokio::process::Command::new("cargo")
        .arg("test")
        .current_dir(&repo)
        .output()
        .await;

    let tests_ok = match &test_out {
        Ok(o) => o.status.success(),
        Err(_) => false,
    };

    if !tests_ok {
        let err_text = test_out
            .map(|o| {
                format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&o.stdout),
                    String::from_utf8_lossy(&o.stderr)
                )
            })
            .unwrap_or_else(|e| e.to_string());
        rollback_evolve_branch(&repo, &orig_branch, &evolve_branch).await;
        let clipped: String = err_text.chars().take(4000).collect();
        return ToolOutput {
            ok: false,
            summary: "cargo test gate failed (rolled back)".to_string(),
            body: format!(
                "Verification gate (`cargo test`) failed; rolled back `{evolve_branch}`.\n\n{clipped}"
            ),
            feed_detail: None,
        };
    }

    let working_dirty = !run_git_cmd(&repo, &["status", "--porcelain"])
        .await
        .unwrap_or_default()
        .is_empty();
    if working_dirty {
        let _ = run_git_cmd(&repo, &["add", "-A"]).await;
        let commit_msg = format!(
            "improve_harness: {}",
            goal.chars().take(60).collect::<String>()
        );
        let _ = run_git_cmd(&repo, &["commit", "-m", &commit_msg]).await;
    }

    let diff_range = format!("{orig_branch}..HEAD");
    let diff = run_git_cmd(&repo, &["diff", &diff_range])
        .await
        .unwrap_or_default();
    if diff.trim().is_empty() {
        let _ = run_git_cmd(&repo, &["checkout", &orig_branch]).await;
        let _ = run_git_cmd(&repo, &["branch", "-D", &evolve_branch]).await;
        return ToolOutput {
            ok: false,
            summary: "No changes produced by improve_harness".to_string(),
            body: "Subagent finished without modifying any tracked files.".to_string(),
            feed_detail: None,
        };
    }

    let diff_preview: String = diff.lines().take(24).collect::<Vec<_>>().join("\n");
    let feed_detail = Some(format!("```diff\n{diff_preview}\n```"));

    if apply {
        let _ = tx.send(AgentUpdate::Status(
            format!("improve_harness: merging {evolve_branch} & rebuilding…"),
            progress,
        ));
        if let Err(e) = run_git_cmd(&repo, &["checkout", &orig_branch]).await {
            return ToolOutput {
                ok: false,
                summary: "Failed switching back to base branch".to_string(),
                body: e,
                feed_detail,
            };
        }
        if let Err(e) = run_git_cmd(&repo, &["merge", "--ff-only", &evolve_branch]).await {
            return ToolOutput {
                ok: false,
                summary: "Fast-forward merge failed".to_string(),
                body: format!("Verified on `{evolve_branch}`, but merge failed: {e}"),
                feed_detail,
            };
        }
        let _ = run_git_cmd(&repo, &["branch", "-D", &evolve_branch]).await;
        let _ = tokio::process::Command::new("cargo")
            .args(["build", "--release"])
            .current_dir(&repo)
            .output()
            .await;

        ToolOutput {
            ok: true,
            summary: format!("Applied & verified on `{orig_branch}` (cargo test passed)"),
            body: format!(
                "Applied verified self-improvement to `{orig_branch}` and rebuilt release binary.\n\n```diff\n{}\n```",
                diff.chars().take(6000).collect::<String>()
            ),
            feed_detail,
        }
    } else {
        let _ = run_git_cmd(&repo, &["checkout", &orig_branch]).await;
        ToolOutput {
            ok: true,
            summary: format!("Verified on `{evolve_branch}` (cargo test passed)"),
            body: format!(
                "Verified self-improvement on branch `{evolve_branch}` (`cargo test` passed). \
                 Re-run with `apply: true` or `git merge {evolve_branch}` to apply to `{orig_branch}`.\n\n```diff\n{}\n```",
                diff.chars().take(6000).collect::<String>()
            ),
            feed_detail,
        }
    }
}

async fn compact_history(
    client: &reqwest::Client,
    config: &AgentConfig,
    workspace: &Path,
    history: &[Value],
    focus: &str,
) -> Result<(Vec<Value>, String), String> {
    let before_msgs = history.len();
    let mut split_at = history
        .iter()
        .rposition(|m| m.get("role").and_then(|r| r.as_str()) == Some("user"))
        .unwrap_or_else(|| before_msgs.saturating_sub(2));
    let single_turn_compact = split_at <= 1;
    if single_turn_compact {
        if before_msgs > 8 {
            // Single long tool-calling turn: keep system (0), user goal (1), and recent tail.
            split_at = before_msgs.saturating_sub(4);
        } else {
            return Err(
                "Conversation has only one turn — nothing older to compact yet.".to_string(),
            );
        }
    }
    while split_at < before_msgs
        && history[split_at]
            .get("role")
            .and_then(|r| r.as_str())
            == Some("tool")
    {
        split_at += 1;
    }

    let middle_start = if single_turn_compact { 2 } else { 1 };
    let middle = &history[middle_start..split_at];
    let mut transcript = String::new();
    for m in middle {
        let role = m.get("role").and_then(|r| r.as_str()).unwrap_or("unknown");
        let content = m
            .get("content")
            .and_then(|c| c.as_str())
            .unwrap_or("")
            .trim();
        if !content.is_empty() {
            let clipped: String = content.chars().take(600).collect();
            transcript.push_str(&format!("[{role}]: {clipped}\n"));
        } else if let Some(tcs) = m.get("tool_calls").and_then(|v| v.as_array()) {
            let names: Vec<&str> = tcs
                .iter()
                .filter_map(|tc| tc.pointer("/function/name").and_then(|n| n.as_str()))
                .collect();
            transcript.push_str(&format!("[assistant tool_calls]: {}\n", names.join(", ")));
        }
    }

    let focus_note = if focus.trim().is_empty() {
        String::new()
    } else {
        format!("\nFocus especially on: {}", focus.trim())
    };

    let compact_prompt = format!(
        "Summarize the following coding session concisely so the agent can continue seamlessly. \
         Preserve exact file paths, symbol names, edits made, test/build results, and any open bugs or next steps.{focus_note}\n\n\
         {transcript}"
    );

    let compact_messages = vec![
        json!({
            "role": "system",
            "content": "You produce crisp, factual technical summaries of software engineering sessions."
        }),
        json!({ "role": "user", "content": compact_prompt }),
    ];

    let empty_tools = json!([]);
    let (quiet_tx, _quiet_rx) = mpsc::unbounded_channel();
    let msg = call_llm(client, config, &compact_messages, &empty_tools, &quiet_tx).await?;
    let summary = extract_assistant_text(&msg);

    let sys_prompt = build_system_prompt(workspace);
    let mut new_history = vec![json!({ "role": "system", "content": sys_prompt })];
    if middle_start == 2 {
        new_history.push(history[1].clone());
    }
    new_history.push(json!({
        "role": "assistant",
        "content": format!("Compacted session summary:\n{summary}")
    }));
    new_history.extend(history[split_at..].iter().cloned());

    Ok((new_history, summary))
}

pub async fn run_compact_task(
    config: AgentConfig,
    workspace: PathBuf,
    history: Vec<Value>,
    focus: String,
    tx: mpsc::UnboundedSender<AgentUpdate>,
    mut cancel_rx: oneshot::Receiver<()>,
) {
    let before_msgs = history.len();
    if before_msgs <= 3 {
        let _ = tx.send(AgentUpdate::Error(
            "Conversation is already compact (nothing older to summarize).".to_string(),
        ));
        let _ = tx.send(AgentUpdate::Finished);
        return;
    }

    let _ = tx.send(AgentUpdate::Status(
        "Compacting conversation history…".to_string(),
        0.5,
    ));

    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(60))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            let _ = tx.send(AgentUpdate::Error(format!("HTTP client error: {e}")));
            let _ = tx.send(AgentUpdate::Finished);
            return;
        }
    };

    let res = tokio::select! {
        r = compact_history(&client, &config, &workspace, &history, &focus) => r,
        _ = &mut cancel_rx => {
            let _ = tx.send(AgentUpdate::Cancelled);
            let _ = tx.send(AgentUpdate::Finished);
            return;
        }
    };

    match res {
        Ok((new_history, summary)) => {
            let after_msgs = new_history.len();
            let _ = tx.send(AgentUpdate::Compacted {
                new_history,
                summary,
                before_msgs,
                after_msgs,
            });
        }
        Err(e) => {
            let _ = tx.send(AgentUpdate::Error(format!("Compact failed: {e}")));
        }
    }
    let _ = tx.send(AgentUpdate::Finished);
}

fn extract_assistant_text(msg: &Value) -> String {
    let raw = msg
        .get("content")
        .and_then(|c| c.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            msg.get("reasoning_content")
                .and_then(|c| c.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("Done.");

    if let Some(end_idx) = raw.find("</think>") {
        let after = raw[end_idx + "</think>".len()..].trim();
        if !after.is_empty() {
            return after.to_string();
        }
    }
    raw.to_string()
}

fn summarize_tool_args(name: &str, args: &Value) -> String {
    match name {
        "list_dir" => args
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or(".")
            .to_string(),
        "read_file" => {
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            match (
                args.get("start_line").and_then(|v| v.as_u64()),
                args.get("end_line").and_then(|v| v.as_u64()),
            ) {
                (Some(s), Some(e)) => format!("{path}:{s}-{e}"),
                (Some(s), None) => format!("{path}:{s}+"),
                _ => path.to_string(),
            }
        }
        "grep" => {
            let pat = args.get("pattern").and_then(|v| v.as_str()).unwrap_or("");
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
            format!("'{pat}' in {path}")
        }
        "glob" => args
            .get("pattern")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        "write_file" | "edit_file" => args
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        "run_command" => {
            let cmd = args
                .get("command")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            if cmd.chars().count() > 48 {
                let s: String = cmd.chars().take(47).collect();
                format!("{s}…")
            } else {
                cmd
            }
        }
        "improve_harness" => args
            .get("goal")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .chars()
            .take(48)
            .collect(),
        _ => String::new(),
    }
}

async fn call_llm(
    client: &reqwest::Client,
    config: &AgentConfig,
    messages: &[Value],
    tools: &Value,
    tx: &mpsc::UnboundedSender<AgentUpdate>,
) -> Result<Value, String> {
    match config.provider {
        LlmProvider::Ollama => {
            let url = format!("{}/api/chat", config.base_url.trim_end_matches('/'));
            let mut payload = json!({
                "model": config.model,
                "messages": messages,
                "stream": true
            });
            if !tools.as_array().is_some_and(|a| a.is_empty()) {
                payload["tools"] = tools.clone();
            }
            let mut resp = client
                .post(&url)
                .json(&payload)
                .send()
                .await
                .map_err(|e| format!("Ollama request failed ({url}): {e}"))?;

            let status = resp.status();
            if !status.is_success() {
                let text = resp.text().await.unwrap_or_default();
                return Err(format!("Ollama error ({status}): {text}"));
            }

            let mut content_acc = String::new();
            let mut tool_calls_acc: Vec<Value> = Vec::new();
            let mut buf = String::new();

            while let Some(bytes) = resp
                .chunk()
                .await
                .map_err(|e| format!("Ollama stream error: {e}"))?
            {
                buf.push_str(&String::from_utf8_lossy(&bytes));

                while let Some(nl) = buf.find('\n') {
                    let line = buf[..nl].trim().to_string();
                    buf.drain(..=nl);
                    if line.is_empty() {
                        continue;
                    }
                    if let Ok(val) = serde_json::from_str::<Value>(&line) {
                        if let Some(msg) = val.get("message") {
                            if let Some(c) = msg.get("content").and_then(|v| v.as_str()) {
                                if !c.is_empty() {
                                    content_acc.push_str(c);
                                    let _ = tx.send(AgentUpdate::StreamDelta(c.to_string()));
                                }
                            }
                            if let Some(tcs) = msg.get("tool_calls").and_then(|v| v.as_array()) {
                                tool_calls_acc.extend(tcs.iter().cloned());
                            }
                        }
                        if val.get("done").and_then(|v| v.as_bool()) == Some(true) {
                            let prompt = val
                                .get("prompt_eval_count")
                                .and_then(|v| v.as_u64())
                                .unwrap_or(0);
                            let completion = val
                                .get("eval_count")
                                .and_then(|v| v.as_u64())
                                .unwrap_or(0);
                            if prompt > 0 || completion > 0 {
                                let _ = tx.send(AgentUpdate::Usage(TokenUsage {
                                    prompt_tokens: prompt,
                                    completion_tokens: completion,
                                    total_tokens: prompt + completion,
                                }));
                            }
                        }
                    }
                }
            }

            let mut msg = json!({
                "role": "assistant",
                "content": content_acc,
            });
            if !tool_calls_acc.is_empty() {
                msg["tool_calls"] = Value::Array(tool_calls_acc);
            }
            Ok(msg)
        }
        LlmProvider::SarvamAi | LlmProvider::OpenAiCompat => {
            let mut payload = json!({
                "model": config.model,
                "messages": messages,
                "stream": true,
                "stream_options": { "include_usage": true }
            });
            if !tools.as_array().is_some_and(|a| a.is_empty()) {
                payload["tools"] = tools.clone();
            }
            let mut req = client.post(&config.base_url).json(&payload);
            if let Some(key) = &config.api_key {
                req = req.bearer_auth(key);
                if config.provider == LlmProvider::SarvamAi {
                    req = req.header("api-subscription-key", key);
                }
            }
            let mut resp = req
                .send()
                .await
                .map_err(|e| format!("API request failed: {e}"))?;

            let status = resp.status();
            if !status.is_success() {
                let text = resp.text().await.unwrap_or_default();
                return Err(format!("API error ({status}): {text}"));
            }

            let mut content_acc = String::new();
            let mut reasoning_acc = String::new();
            let mut tc_acc: Vec<(String, String, String)> = Vec::new();
            let mut buf = String::new();

            while let Some(bytes) = resp
                .chunk()
                .await
                .map_err(|e| format!("Stream read error: {e}"))?
            {
                buf.push_str(&String::from_utf8_lossy(&bytes));

                while let Some(nl) = buf.find('\n') {
                    let line = buf[..nl].trim().to_string();
                    buf.drain(..=nl);
                    if line.is_empty() || !line.starts_with("data:") {
                        continue;
                    }
                    let data = line.trim_start_matches("data:").trim();
                    if data == "[DONE]" {
                        continue;
                    }
                    let Ok(val) = serde_json::from_str::<Value>(data) else {
                        continue;
                    };
                    if let Some(u) = val.get("usage").and_then(|v| v.as_object()) {
                        let prompt = u.get("prompt_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
                        let completion = u
                            .get("completion_tokens")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        let total = u
                            .get("total_tokens")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(prompt + completion);
                        if total > 0 {
                            let _ = tx.send(AgentUpdate::Usage(TokenUsage {
                                prompt_tokens: prompt,
                                completion_tokens: completion,
                                total_tokens: total,
                            }));
                        }
                    }
                    let Some(delta) = val
                        .get("choices")
                        .and_then(|c| c.as_array())
                        .and_then(|a| a.first())
                        .and_then(|c| c.get("delta"))
                    else {
                        continue;
                    };

                    if let Some(c) = delta.get("content").and_then(|v| v.as_str()) {
                        if !c.is_empty() {
                            content_acc.push_str(c);
                            let _ = tx.send(AgentUpdate::StreamDelta(c.to_string()));
                        }
                    }
                    if let Some(r) = delta.get("reasoning_content").and_then(|v| v.as_str()) {
                        reasoning_acc.push_str(r);
                    }
                    if let Some(tcs) = delta.get("tool_calls").and_then(|v| v.as_array()) {
                        for tc in tcs {
                            let idx = tc.get("index").and_then(|i| i.as_u64()).unwrap_or(0) as usize;
                            while tc_acc.len() <= idx {
                                tc_acc.push((String::new(), String::new(), String::new()));
                            }
                            if let Some(id) = tc.get("id").and_then(|v| v.as_str()) {
                                tc_acc[idx].0.push_str(id);
                            }
                            if let Some(func) = tc.get("function") {
                                if let Some(name) = func.get("name").and_then(|v| v.as_str()) {
                                    tc_acc[idx].1.push_str(name);
                                }
                                if let Some(args) = func.get("arguments").and_then(|v| v.as_str()) {
                                    tc_acc[idx].2.push_str(args);
                                }
                            }
                        }
                    }
                }
            }

            let mut msg = json!({
                "role": "assistant",
                "content": if content_acc.is_empty() { Value::Null } else { json!(content_acc) },
            });
            if !reasoning_acc.is_empty() {
                msg["reasoning_content"] = json!(reasoning_acc);
            }
            if !tc_acc.is_empty() {
                let calls: Vec<Value> = tc_acc
                    .into_iter()
                    .map(|(id, name, arguments)| {
                        json!({
                            "id": id,
                            "type": "function",
                            "function": {
                                "name": name,
                                "arguments": arguments
                            }
                        })
                    })
                    .collect();
                msg["tool_calls"] = Value::Array(calls);
            }
            Ok(msg)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prunes_only_older_bulky_tool_outputs() {
        let big = "x".repeat(2000);
        let mut msgs = vec![
            json!({"role": "system", "content": "sys"}),
            json!({"role": "tool", "content": big}),
            json!({"role": "user", "content": "recent"}),
            json!({"role": "tool", "content": big}),
        ];
        prune_stale_tool_outputs(&mut msgs, 2);
        assert!(
            msgs[1]["content"]
                .as_str()
                .unwrap()
                .starts_with("[pruned earlier tool output")
        );
        assert_eq!(msgs[3]["content"].as_str().unwrap().len(), 2000);
    }

    #[test]
    fn model_context_limits_are_model_aware() {
        assert_eq!(
            model_context_limit("gemma2:9b", &LlmProvider::Ollama),
            32_768
        );
        assert_eq!(
            model_context_limit("claude-sonnet-4", &LlmProvider::OpenAiCompat),
            200_000
        );
        assert_eq!(
            model_context_limit("deepseekv4.1-flash-1017", &LlmProvider::SarvamAi),
            128_000
        );
    }

    #[test]
    fn improve_harness_is_mutating_and_master_only() {
        assert!(is_mutating_tool("improve_harness"));
        let master_tools = tool_definitions_filtered(true);
        let sub_tools = tool_definitions_filtered(false);
        let has_master = master_tools
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["function"]["name"] == "improve_harness");
        let has_sub = sub_tools
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["function"]["name"] == "improve_harness");
        assert!(has_master);
        assert!(!has_sub);
        assert!(locate_harness_repo().is_ok());
    }
}
