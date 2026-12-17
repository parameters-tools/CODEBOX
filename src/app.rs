use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;
use std::time::Instant;
use tokio::sync::{mpsc, oneshot};

use crate::agent::{
    AgentConfig, AgentUpdate, TokenUsage, list_ollama_models, run_agent_task, run_compact_task,
};
use crate::commands::matching_commands;
use crate::config::{ALL_PRESETS, ProviderPreset, SavedConfig, save_config};
use crate::sessions::{SessionData, list_sessions, new_session_id, now_epoch_secs, save_session};
use crate::tools::{detect_git_branch, load_workspace_instructions};

pub const SPINNER_FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionMode {
    Auto,
    Ask,
    Plan,
}

impl PermissionMode {
    pub fn next(self) -> Self {
        match self {
            PermissionMode::Auto => PermissionMode::Ask,
            PermissionMode::Ask => PermissionMode::Plan,
            PermissionMode::Plan => PermissionMode::Auto,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            PermissionMode::Auto => "Auto",
            PermissionMode::Ask => "Ask",
            PermissionMode::Plan => "Plan (Read-Only)",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum StepStatus {
    Running,
    Success,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolStep {
    pub name: String,
    pub status: StepStatus,
    pub detail: String,
    #[serde(default)]
    pub duration_secs: Option<f64>,
    #[serde(default)]
    pub feed_detail: Option<String>,
    #[serde(skip)]
    pub started_at: Option<Instant>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum FeedKind {
    UserPrompt,
    Info,
    StepTree,
    Success,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeedEntry {
    pub kind: FeedKind,
    pub title: String,
    pub detail: Option<String>,
    #[serde(default)]
    pub steps: Vec<ToolStep>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupStep {
    PickProvider,
    EnterKey,
    EnterModel,
    EnterBaseUrl,
}

#[derive(Debug, Clone)]
pub struct SetupWizardState {
    pub step: SetupStep,
    pub preset_idx: usize,
    pub api_key: String,
    pub model: String,
    pub base_url: String,
}

impl SetupWizardState {
    pub fn new() -> Self {
        Self {
            step: SetupStep::PickProvider,
            preset_idx: 0,
            api_key: String::new(),
            model: ALL_PRESETS[0].default_model().to_string(),
            base_url: ALL_PRESETS[0].default_base_url().to_string(),
        }
    }

    pub fn preset(&self) -> ProviderPreset {
        ALL_PRESETS[self.preset_idx.min(ALL_PRESETS.len() - 1)]
    }
}

pub struct ConfirmPrompt {
    pub title: String,
    pub detail: String,
    pub selected_yes: bool,
    pub reply: oneshot::Sender<bool>,
}

#[derive(Debug, Clone)]
pub struct ResumePickerState {
    pub query: String,
    pub selected: usize,
    pub sessions: Vec<SessionData>,
}

impl ResumePickerState {
    pub fn filtered(&self) -> Vec<&SessionData> {
        let q = self.query.trim().to_lowercase();
        if q.is_empty() {
            return self.sessions.iter().collect();
        }
        self.sessions
            .iter()
            .filter(|s| {
                s.title.to_lowercase().contains(&q)
                    || s.id.to_lowercase().contains(&q)
                    || s.workspace.display().to_string().to_lowercase().contains(&q)
            })
            .collect()
    }
}

pub struct App {
    pub input: String,
    pub cursor: usize,
    pub input_history: Vec<String>,
    pub history_idx: Option<usize>,

    pub feed: Vec<FeedEntry>,
    pub scroll_from_bottom: u16,

    pub workspace: PathBuf,
    pub git_branch: Option<String>,
    pub loaded_instructions: Vec<String>,
    pub agent_config: AgentConfig,
    pub permission_mode: PermissionMode,

    pub session_id: String,
    pub session_title: String,
    pub chat_history: Vec<Value>,
    pub last_usage: Option<TokenUsage>,
    pub total_usage: TokenUsage,
    pub cached_context_stats: ContextStats,
    pub cached_files: Vec<String>,
    pub cached_files_at: Option<Instant>,
    pub resume_picker: Option<ResumePickerState>,
    pub pending_confirm: Option<ConfirmPrompt>,
    pub show_context_modal: bool,
    pub setup_wizard: Option<SetupWizardState>,

    pub is_busy: bool,
    pub is_streaming_reply: bool,
    pub status_label: String,
    pub progress: f64,
    pub task_started_at: Option<Instant>,
    pub step_started_at: Option<Instant>,
    pub spinner_tick: usize,
    pub cancel_tx: Option<oneshot::Sender<()>>,

    pub autocomplete_idx: usize,
    pub should_quit: bool,
    pub event_tx: mpsc::UnboundedSender<AgentUpdate>,
}

impl App {
    pub fn new(event_tx: mpsc::UnboundedSender<AgentUpdate>, initial_dir: Option<PathBuf>) -> Self {
        let workspace = initial_dir
            .and_then(|p| std::fs::canonicalize(&p).ok())
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        let git_branch = detect_git_branch(&workspace);
        let loaded_instructions: Vec<String> = load_workspace_instructions(&workspace)
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        let agent_config = AgentConfig::detect();

        let branch_part = git_branch
            .as_deref()
            .map(|b| format!(" • Git: {b}"))
            .unwrap_or_default();
        let instr_part = if loaded_instructions.is_empty() {
            String::new()
        } else {
            format!(" • Loaded: {}", loaded_instructions.join(", "))
        };

        let feed = vec![FeedEntry {
            kind: FeedKind::Info,
            title: format!(
                "CODEBOX ready • Workspace: {}{}{}",
                workspace.display(),
                branch_part,
                instr_part
            ),
            detail: Some(
                "Describe a coding task (e.g. \"Fix failing tests in src/\" or \"Add a new endpoint\"), use @file to reference files, or type / for commands."
                    .to_string(),
            ),
            steps: Vec::new(),
        }];

        let initial_ctx_limit = agent_config.context_limit();
        Self {
            input: String::new(),
            cursor: 0,
            input_history: Vec::new(),
            history_idx: None,
            feed,
            scroll_from_bottom: 0,
            workspace,
            git_branch,
            loaded_instructions,
            agent_config,
            permission_mode: PermissionMode::Auto,
            session_id: new_session_id(),
            session_title: String::new(),
            chat_history: Vec::new(),
            last_usage: None,
            total_usage: TokenUsage::default(),
            cached_context_stats: compute_context_stats(&[], None, initial_ctx_limit),
            cached_files: Vec::new(),
            cached_files_at: None,
            resume_picker: None,
            pending_confirm: None,
            show_context_modal: false,
            setup_wizard: None,
            is_busy: false,
            is_streaming_reply: false,
            status_label: String::new(),
            progress: 0.0,
            task_started_at: None,
            step_started_at: None,
            spinner_tick: 0,
            cancel_tx: None,
            autocomplete_idx: 0,
            should_quit: false,
            event_tx,
        }
    }

    pub fn refresh_workspace_meta(&mut self) {
        self.git_branch = detect_git_branch(&self.workspace);
        self.loaded_instructions = load_workspace_instructions(&self.workspace)
            .into_iter()
            .map(|(name, _)| name)
            .collect();
    }

    pub fn push_feed(&mut self, kind: FeedKind, title: impl Into<String>, detail: Option<String>) {
        self.feed.push(FeedEntry {
            kind,
            title: title.into(),
            detail,
            steps: Vec::new(),
        });
        self.scroll_from_bottom = 0;
    }

    pub fn current_spinner(&self) -> &'static str {
        SPINNER_FRAMES[self.spinner_tick % SPINNER_FRAMES.len()]
    }

    pub fn elapsed_secs(&self) -> f64 {
        self.task_started_at
            .map(|t| t.elapsed().as_secs_f64())
            .unwrap_or(0.0)
    }

    pub fn insert_char(&mut self, c: char) {
        self.input.insert(self.cursor, c);
        self.cursor += c.len_utf8();
        self.autocomplete_idx = 0;
    }

    pub fn insert_str(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        self.input.insert_str(self.cursor, s);
        self.cursor += s.len();
        self.autocomplete_idx = 0;
    }

    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let prev = self.input[..self.cursor]
            .char_indices()
            .next_back()
            .map(|(idx, _)| idx)
            .unwrap_or(0);
        self.input.drain(prev..self.cursor);
        self.cursor = prev;
        self.autocomplete_idx = 0;
    }

    pub fn delete(&mut self) {
        if self.cursor >= self.input.len() {
            return;
        }
        let next = self.input[self.cursor..]
            .char_indices()
            .nth(1)
            .map(|(idx, _)| self.cursor + idx)
            .unwrap_or(self.input.len());
        self.input.drain(self.cursor..next);
        self.autocomplete_idx = 0;
    }

    pub fn move_left(&mut self) {
        if self.cursor == 0 {
            return;
        }
        self.cursor = self.input[..self.cursor]
            .char_indices()
            .next_back()
            .map(|(idx, _)| idx)
            .unwrap_or(0);
    }

    pub fn move_right(&mut self) {
        if self.cursor >= self.input.len() {
            return;
        }
        self.cursor = self.input[self.cursor..]
            .char_indices()
            .nth(1)
            .map(|(idx, _)| self.cursor + idx)
            .unwrap_or(self.input.len());
    }

    pub fn move_home(&mut self) {
        self.cursor = 0;
    }

    pub fn move_end(&mut self) {
        self.cursor = self.input.len();
    }

    pub fn clear_input(&mut self) {
        self.input.clear();
        self.cursor = 0;
        self.autocomplete_idx = 0;
        self.history_idx = None;
    }

    pub fn history_prev(&mut self) {
        if self.input_history.is_empty() {
            return;
        }
        let next_idx = match self.history_idx {
            None => self.input_history.len() - 1,
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.history_idx = Some(next_idx);
        self.input = self.input_history[next_idx].clone();
        self.cursor = self.input.len();
    }

    pub fn history_next(&mut self) {
        let Some(idx) = self.history_idx else {
            return;
        };
        if idx + 1 >= self.input_history.len() {
            self.clear_input();
        } else {
            let next_idx = idx + 1;
            self.history_idx = Some(next_idx);
            self.input = self.input_history[next_idx].clone();
            self.cursor = self.input.len();
        }
    }

    pub fn apply_autocomplete(&mut self) -> bool {
        let matches = matching_commands(&self.input);
        if matches.is_empty() {
            return false;
        }
        let idx = self.autocomplete_idx.min(matches.len() - 1);
        let chosen = matches[idx].name;
        self.input = format!("{chosen} ");
        self.cursor = self.input.len();
        self.autocomplete_idx = 0;
        true
    }

    pub fn refresh_context_stats(&mut self) {
        self.cached_context_stats = compute_context_stats(
            &self.chat_history,
            self.last_usage.as_ref(),
            self.agent_config.context_limit(),
        );
    }

    pub fn invalidate_file_cache(&mut self) {
        self.cached_files.clear();
        self.cached_files_at = None;
    }

    /// Return `(prefix_start_byte, matching_relative_paths)` when typing `@...` before cursor.
    pub fn matching_at_files(&mut self) -> Option<(usize, Vec<String>)> {
        let before = &self.input[..self.cursor];
        let at_idx = before.rfind('@')?;
        if at_idx > 0 && !before[..at_idx].chars().last()?.is_whitespace() {
            return None;
        }
        let query = &before[at_idx + 1..];
        if query.chars().any(char::is_whitespace) {
            return None;
        }
        let q = query.to_lowercase();
        let stale = self
            .cached_files_at
            .map(|t| t.elapsed() > std::time::Duration::from_secs(3))
            .unwrap_or(true);
        if stale {
            self.cached_files = list_workspace_files(&self.workspace, 3, 200);
            self.cached_files_at = Some(Instant::now());
        }
        let filtered: Vec<String> = self
            .cached_files
            .iter()
            .filter(|f| q.is_empty() || f.to_lowercase().contains(&q))
            .cloned()
            .collect();
        if filtered.is_empty() {
            None
        } else {
            Some((at_idx, filtered))
        }
    }

    pub fn apply_at_autocomplete(&mut self) -> bool {
        let Some((at_idx, matches)) = self.matching_at_files() else {
            return false;
        };
        let chosen = &matches[self.autocomplete_idx.min(matches.len() - 1)];
        let replacement = format!("@{chosen} ");
        self.input.replace_range(at_idx..self.cursor, &replacement);
        self.cursor = at_idx + replacement.len();
        self.autocomplete_idx = 0;
        true
    }

    pub fn cancel_task(&mut self) {
        if let Some(tx) = self.cancel_tx.take() {
            let _ = tx.send(());
        }
    }

    pub fn submit(&mut self) {
        let raw = self.input.trim().to_string();
        if raw.is_empty() {
            return;
        }
        self.input_history.push(raw.clone());
        self.clear_input();

        if raw.starts_with('/') {
            self.handle_command(&raw);
        } else {
            self.start_agent(raw);
        }
    }

    fn handle_command(&mut self, raw: &str) {
        let mut parts = raw.splitn(2, char::is_whitespace);
        let cmd = parts.next().unwrap_or("").to_lowercase();
        let arg = parts.next().unwrap_or("").trim();

        match cmd.as_str() {
            "/dir" => {
                if arg.is_empty() {
                    self.push_feed(
                        FeedKind::Info,
                        format!("Workspace: {}", self.workspace.display()),
                        Some("Usage: /dir <path>".to_string()),
                    );
                    return;
                }
                let expanded = if let Some(rest) = arg.strip_prefix("~/") {
                    if let Some(home) = std::env::var_os("HOME") {
                        PathBuf::from(home).join(rest)
                    } else {
                        PathBuf::from(arg)
                    }
                } else {
                    PathBuf::from(arg)
                };
                let resolved = if expanded.is_absolute() {
                    expanded
                } else {
                    self.workspace.join(expanded)
                };
                match std::fs::canonicalize(&resolved) {
                    Ok(p) if p.is_dir() => {
                        self.workspace = p.clone();
                        self.invalidate_file_cache();
                        self.refresh_workspace_meta();
                        let instr = if self.loaded_instructions.is_empty() {
                            None
                        } else {
                            Some(format!("Loaded: {}", self.loaded_instructions.join(", ")))
                        };
                        self.push_feed(
                            FeedKind::Success,
                            format!("Switched workspace to {}", p.display()),
                            instr,
                        );
                    }
                    _ => {
                        self.push_feed(
                            FeedKind::Error,
                            format!("Directory not found: {}", resolved.display()),
                            None,
                        );
                    }
                }
            }
            "/model" => {
                if arg.is_empty() {
                    let available = list_ollama_models(&self.agent_config.base_url);
                    let list = if available.is_empty() {
                        "No local Ollama models detected.".to_string()
                    } else {
                        format!("Available: {}", available.join(", "))
                    };
                    self.push_feed(
                        FeedKind::Info,
                        format!(
                            "Active model: {} ({})",
                            self.agent_config.model,
                            self.agent_config.provider.label()
                        ),
                        Some(list),
                    );
                } else {
                    self.agent_config.model = arg.to_string();
                    self.refresh_context_stats();
                    self.push_feed(
                        FeedKind::Success,
                        format!("Switched model to {arg}"),
                        None,
                    );
                }
            }
            "/setup" => {
                self.setup_wizard = Some(SetupWizardState::new());
            }
            "/update" => {
                if self.is_busy {
                    self.cancel_task();
                }
                self.is_busy = true;
                self.status_label = "Updating CODEBOX…".to_string();
                self.task_started_at = Some(Instant::now());
                let tx = self.event_tx.clone();
                tokio::spawn(async move {
                    match run_self_update().await {
                        Ok(msg) => {
                            let _ = tx.send(AgentUpdate::ToolDone {
                                name: "update".to_string(),
                                ok: true,
                                summary: msg,
                                feed_detail: None,
                            });
                        }
                        Err(err) => {
                            let _ = tx.send(AgentUpdate::Error(format!("Update failed: {err}")));
                        }
                    }
                    let _ = tx.send(AgentUpdate::Finished);
                });
            }
            "/mode" => {
                if arg.is_empty() {
                    self.permission_mode = self.permission_mode.next();
                    self.push_feed(
                        FeedKind::Success,
                        format!("Switched permission mode to {}", self.permission_mode.label()),
                        None,
                    );
                } else {
                    let target = match arg.to_lowercase().as_str() {
                        "auto" => Some(PermissionMode::Auto),
                        "ask" => Some(PermissionMode::Ask),
                        "plan" | "readonly" | "read-only" => Some(PermissionMode::Plan),
                        _ => None,
                    };
                    if let Some(m) = target {
                        self.permission_mode = m;
                        self.push_feed(
                            FeedKind::Success,
                            format!("Switched permission mode to {}", m.label()),
                            None,
                        );
                    } else {
                        self.push_feed(
                            FeedKind::Error,
                            "Usage: /mode <auto|ask|plan>",
                            None,
                        );
                    }
                }
            }
            "/status" => {
                self.refresh_workspace_meta();
                let branch = self.git_branch.as_deref().unwrap_or("none");
                let instr = if self.loaded_instructions.is_empty() {
                    "none".to_string()
                } else {
                    self.loaded_instructions.join(", ")
                };
                self.push_feed(
                    FeedKind::Info,
                    "Current CODEBOX configuration",
                    Some(format!(
                        "Workspace: {}  •  Git: {}  •  Instructions: {}  •  Mode: {}  •  LLM: {} ({})",
                        self.workspace.display(),
                        branch,
                        instr,
                        self.permission_mode.label(),
                        self.agent_config.model,
                        self.agent_config.provider.label()
                    )),
                );
            }
            "/context" => {
                self.show_context_modal = true;
            }
            "/copy" => {
                self.copy_last_response();
            }
            "/compact" => {
                if self.chat_history.len() <= 3 {
                    self.push_feed(
                        FeedKind::Info,
                        "Conversation is already compact",
                        Some("Nothing older to summarize yet.".to_string()),
                    );
                    return;
                }
                if self.is_busy {
                    self.cancel_task();
                }
                let (cancel_tx, cancel_rx) = oneshot::channel();
                self.cancel_tx = Some(cancel_tx);
                self.is_busy = true;
                self.status_label = "Compacting context…".to_string();
                self.task_started_at = Some(Instant::now());

                let config = self.agent_config.clone();
                let ws = self.workspace.clone();
                let history = self.chat_history.clone();
                let focus = arg.to_string();
                let tx = self.event_tx.clone();
                tokio::spawn(async move {
                    run_compact_task(config, ws, history, focus, tx, cancel_rx).await;
                });
            }
            "/new" => {
                self.save_current_session();
                self.session_id = new_session_id();
                self.session_title.clear();
                self.chat_history.clear();
                self.last_usage = None;
                self.total_usage = TokenUsage::default();
                self.refresh_context_stats();
                self.feed.clear();
                self.scroll_from_bottom = 0;
                self.push_feed(
                    FeedKind::Info,
                    format!("Started new conversation ({})", self.session_id),
                    None,
                );
            }
            "/resume" => {
                let sessions = list_sessions();
                if sessions.is_empty() {
                    self.push_feed(
                        FeedKind::Info,
                        "No saved conversations yet",
                        Some("Send a prompt first; conversations auto-save after each turn.".to_string()),
                    );
                    return;
                }
                if arg.is_empty() {
                    self.resume_picker = Some(ResumePickerState {
                        query: String::new(),
                        selected: 0,
                        sessions,
                    });
                } else {
                    let q = arg.to_lowercase();
                    if let Some(found) = sessions
                        .into_iter()
                        .find(|s| s.id.to_lowercase().contains(&q) || s.title.to_lowercase().contains(&q))
                    {
                        self.load_session(found);
                    } else {
                        self.push_feed(
                            FeedKind::Error,
                            format!("No saved conversation matching \"{arg}\""),
                            None,
                        );
                    }
                }
            }
            "/clear" => {
                self.chat_history.clear();
                self.last_usage = None;
                self.total_usage = TokenUsage::default();
                self.refresh_context_stats();
                self.session_title.clear();
                self.feed.clear();
                self.scroll_from_bottom = 0;
                self.push_feed(FeedKind::Info, "Transcript & memory cleared", None);
            }
            "/help" => {
                self.push_feed(
                    FeedKind::Info,
                    "CODEBOX Coding Agent Commands",
                    Some(
                        "/dir <path>      Switch target project directory\n\
                         /model [name]    Show or switch LLM model\n\
                         /setup           Configure LLM provider, API key, and model\n\
                         /mode [mode]     Switch permission mode (auto | ask | plan)\n\
                         /context         Show context window & token usage\n\
                         /compact [focus] Summarize older turns to free context\n\
                         /copy            Copy latest CODEBOX response (Ctrl+Y)\n\
                         /new             Start a new conversation\n\
                         /resume [query]  Resume a previous conversation\n\
                         /status          Show workspace, git branch, instructions, and LLM status\n\
                         /clear           Clear transcript & memory\n\
                         /exit            Exit CODEBOX\n\
                         Tools: list_dir • read_file • grep • glob • write_file • edit_file • run_command • spawn_subagent"
                            .to_string(),
                    ),
                );
            }
            "/quit" | "/exit" => {
                self.cancel_task();
                self.should_quit = true;
            }
            _ => {
                self.push_feed(
                    FeedKind::Error,
                    format!("Unknown command: {cmd}"),
                    Some("Type /help to see available commands.".to_string()),
                );
            }
        }
    }

    pub fn save_current_session(&self) {
        let title = if self.session_title.is_empty() {
            "Untitled session".to_string()
        } else {
            self.session_title.clone()
        };
        save_session(&SessionData {
            id: self.session_id.clone(),
            title,
            workspace: self.workspace.clone(),
            updated_at: now_epoch_secs(),
            messages: self.chat_history.clone(),
            feed: self.feed.clone(),
        });
    }

    pub fn load_session(&mut self, data: SessionData) {
        self.save_current_session();
        self.session_id = data.id;
        self.session_title = data.title.clone();
        if data.workspace.is_dir() {
            self.workspace = data.workspace;
            self.invalidate_file_cache();
            self.refresh_workspace_meta();
        }
        self.chat_history = data.messages;
        self.last_usage = None;
        self.refresh_context_stats();
        self.feed = data.feed;
        self.scroll_from_bottom = 0;
        self.push_feed(
            FeedKind::Success,
            format!("Resumed conversation: {}", data.title),
            Some(format!("Workspace: {}", self.workspace.display())),
        );
    }

    pub fn copy_last_response(&mut self) {
        let content = self
            .feed
            .iter()
            .rev()
            .find_map(|e| match e.kind {
                FeedKind::Info if e.title == "CODEBOX" => e.detail.clone(),
                _ => None,
            })
            .or_else(|| {
                self.feed
                    .iter()
                    .rev()
                    .find_map(|e| e.detail.clone())
            });

        let Some(text) = content.filter(|s| !s.trim().is_empty()) else {
            self.push_feed(FeedKind::Info, "Nothing to copy yet", None);
            return;
        };

        match copy_to_clipboard(&text) {
            Ok(tool) => {
                let lines = text.lines().count();
                self.push_feed(
                    FeedKind::Success,
                    format!("Copied {lines} line(s) to clipboard via {tool}"),
                    None,
                );
            }
            Err(e) => {
                self.push_feed(FeedKind::Error, "Clipboard copy failed", Some(e));
            }
        }
    }

    pub fn apply_setup(&mut self, wizard: SetupWizardState) {
        let preset = wizard.preset();
        let saved = SavedConfig {
            provider: preset.id().to_string(),
            base_url: wizard.base_url.trim().to_string(),
            model: wizard.model.trim().to_string(),
            api_key: if preset.needs_key() && !wizard.api_key.trim().is_empty() {
                Some(wizard.api_key.trim().to_string())
            } else {
                None
            },
        };

        match save_config(&saved) {
            Ok(path) => {
                self.agent_config = AgentConfig::from_saved(&saved);
                self.refresh_context_stats();
                self.push_feed(
                    FeedKind::Success,
                    format!(
                        "Configured {} ({})",
                        preset.display_name(),
                        self.agent_config.model
                    ),
                    Some(format!("Saved to {}", path.display())),
                );
            }
            Err(e) => {
                self.push_feed(FeedKind::Error, "Failed to save config", Some(e));
            }
        }
    }

    fn start_agent(&mut self, goal: String) {
        if self.is_busy {
            self.cancel_task();
        }
        if self.session_title.is_empty() {
            self.session_title = if goal.chars().count() > 52 {
                let s: String = goal.chars().take(49).collect();
                format!("{s}...")
            } else {
                goal.clone()
            };
        }
        self.push_feed(FeedKind::UserPrompt, goal.clone(), None);

        let (cancel_tx, cancel_rx) = oneshot::channel();
        self.cancel_tx = Some(cancel_tx);
        self.is_busy = true;
        self.status_label = "Starting coding agent…".to_string();
        self.progress = 0.05;
        self.task_started_at = Some(Instant::now());

        let config = self.agent_config.clone();
        let ws = self.workspace.clone();
        let prior = self.chat_history.clone();
        let mode = self.permission_mode;
        let tx = self.event_tx.clone();

        tokio::spawn(async move {
            run_agent_task(config, ws, prior, goal, mode, tx, cancel_rx).await;
        });
    }

    pub fn handle_update(&mut self, upd: AgentUpdate) {
        match upd {
            AgentUpdate::Status(label, pct) => {
                self.status_label = label;
                self.progress = pct;
            }
            AgentUpdate::ToolStart { name, detail } => {
                self.is_streaming_reply = false;
                let now = Instant::now();
                self.step_started_at = Some(now);
                let step = ToolStep {
                    name,
                    status: StepStatus::Running,
                    detail,
                    duration_secs: None,
                    feed_detail: None,
                    started_at: Some(now),
                };
                if let Some(last) = self
                    .feed
                    .last_mut()
                    .filter(|e| matches!(e.kind, FeedKind::StepTree))
                {
                    last.steps.push(step);
                    self.scroll_from_bottom = 0;
                } else {
                    self.feed.push(FeedEntry {
                        kind: FeedKind::StepTree,
                        title: "Steps".to_string(),
                        detail: None,
                        steps: vec![step],
                    });
                    self.scroll_from_bottom = 0;
                }
            }
            AgentUpdate::ToolDone {
                name,
                ok,
                summary,
                feed_detail,
            } => {
                self.is_streaming_reply = false;
                let fallback_elapsed = self.step_started_at.take().map(|t| t.elapsed().as_secs_f64());
                let new_status = if ok {
                    StepStatus::Success
                } else {
                    StepStatus::Failed
                };
                if let Some(last) = self
                    .feed
                    .last_mut()
                    .filter(|e| matches!(e.kind, FeedKind::StepTree))
                {
                    if let Some(step) = last
                        .steps
                        .iter_mut()
                        .rev()
                        .find(|s| s.name == name && s.status == StepStatus::Running)
                    {
                        step.status = new_status;
                        step.detail = summary;
                        step.feed_detail = feed_detail;
                        step.duration_secs = step
                            .started_at
                            .take()
                            .map(|t| t.elapsed().as_secs_f64())
                            .or(fallback_elapsed);
                    } else {
                        last.steps.push(ToolStep {
                            name,
                            status: new_status,
                            detail: summary,
                            duration_secs: fallback_elapsed,
                            feed_detail,
                            started_at: None,
                        });
                    }
                    self.scroll_from_bottom = 0;
                } else {
                    let kind = if ok {
                        FeedKind::Success
                    } else {
                        FeedKind::Error
                    };
                    self.push_feed(kind, format!("{name}: {summary}"), feed_detail);
                }
            }
            AgentUpdate::StreamDelta(delta) => {
                if self.is_streaming_reply {
                    if let Some(last) = self.feed.last_mut() {
                        let d = last.detail.get_or_insert_with(String::new);
                        d.push_str(&delta);
                    }
                    self.scroll_from_bottom = 0;
                } else {
                    self.is_streaming_reply = true;
                    self.push_feed(FeedKind::Info, "CODEBOX", Some(delta));
                }
            }
            AgentUpdate::Confirm {
                title,
                detail,
                reply,
            } => {
                self.is_streaming_reply = false;
                self.pending_confirm = Some(ConfirmPrompt {
                    title,
                    detail,
                    selected_yes: false, // Safe default: No
                    reply,
                });
            }
            AgentUpdate::HistoryUpdated(hist) => {
                self.chat_history = hist;
                self.refresh_context_stats();
            }
            AgentUpdate::Compacted {
                new_history,
                summary,
                before_msgs,
                after_msgs,
            } => {
                self.chat_history = new_history;
                self.last_usage = None;
                self.refresh_context_stats();
                self.push_feed(
                    FeedKind::Success,
                    format!("Compacted context ({before_msgs} → {after_msgs} messages)"),
                    Some(summary),
                );
                self.save_current_session();
            }
            AgentUpdate::Usage(u) => {
                self.total_usage.prompt_tokens += u.prompt_tokens;
                self.total_usage.completion_tokens += u.completion_tokens;
                self.total_usage.total_tokens += u.total_tokens;
                self.last_usage = Some(u);
                self.refresh_context_stats();
            }
            AgentUpdate::AssistantReply(text) => {
                if self.is_streaming_reply {
                    if let Some(last) = self.feed.last_mut() {
                        last.detail = Some(text);
                    }
                    self.is_streaming_reply = false;
                } else {
                    self.push_feed(FeedKind::Info, "CODEBOX", Some(text));
                }
                self.save_current_session();
            }
            AgentUpdate::Error(err) => {
                self.is_streaming_reply = false;
                self.push_feed(FeedKind::Error, "Agent error", Some(err));
            }
            AgentUpdate::Cancelled => {
                self.is_streaming_reply = false;
                self.pending_confirm = None;
                self.step_started_at = None;
                self.push_feed(FeedKind::Info, "Cancelled by user", None);
            }
            AgentUpdate::Finished => {
                self.is_busy = false;
                self.is_streaming_reply = false;
                self.task_started_at = None;
                self.step_started_at = None;
                self.cancel_tx = None;
                self.pending_confirm = None;
                self.progress = 0.0;
            }
        }
    }
}

pub struct ContextStats {
    pub user_msgs: usize,
    pub assistant_msgs: usize,
    pub tool_msgs: usize,
    pub system_tools_tokens: u64,
    pub convo_tokens: u64,
    pub tool_output_tokens: u64,
    pub free_tokens: u64,
    pub est_history_tokens: u64,
    pub active_tokens: u64,
    pub ctx_limit: u64,
    pub pct: f64,
}

fn estimate_json_char_len(val: &Value) -> usize {
    match val {
        Value::Null => 4,
        Value::Bool(b) => {
            if *b {
                4
            } else {
                5
            }
        }
        Value::Number(_) => 6,
        Value::String(s) => s.len() + 2,
        Value::Array(arr) => arr.iter().map(estimate_json_char_len).sum::<usize>() + 2,
        Value::Object(map) => map
            .iter()
            .map(|(k, v)| k.len() + 4 + estimate_json_char_len(v))
            .sum::<usize>()
            + 2,
    }
}

pub fn compute_context_stats(
    history: &[Value],
    last: Option<&TokenUsage>,
    ctx_limit: u64,
) -> ContextStats {
    let ctx_limit = ctx_limit.max(1);
    const BASE_TOOLS_TOKENS: u64 = 1_400; // 8 coding tool schemas + system prompt baseline

    let mut user_msgs = 0usize;
    let mut assistant_msgs = 0usize;
    let mut tool_msgs = 0usize;
    let mut sys_chars = 0usize;
    let mut convo_chars = 0usize;
    let mut tool_chars = 0usize;

    for m in history {
        let len = estimate_json_char_len(m);
        match m.get("role").and_then(|r| r.as_str()).unwrap_or("") {
            "system" => sys_chars += len,
            "user" => {
                user_msgs += 1;
                convo_chars += len;
            }
            "assistant" => {
                assistant_msgs += 1;
                convo_chars += len;
            }
            "tool" => {
                tool_msgs += 1;
                tool_chars += len;
            }
            _ => {}
        }
    }

    let mut system_tools_tokens = ((sys_chars / 4) as u64).max(BASE_TOOLS_TOKENS);
    let convo_tokens = (convo_chars / 4) as u64;
    let tool_output_tokens = (tool_chars / 4) as u64;
    let est_history_tokens = system_tools_tokens + convo_tokens + tool_output_tokens;
    let active_tokens = last.map(|u| u.total_tokens).unwrap_or(est_history_tokens);

    if let Some(u) = last {
        let accounted = convo_tokens + tool_output_tokens;
        if u.total_tokens > accounted {
            system_tools_tokens = u.total_tokens - accounted;
        }
    }

    let free_tokens = ctx_limit.saturating_sub(active_tokens);
    let pct = ((active_tokens as f64 / ctx_limit as f64) * 100.0).clamp(0.0, 100.0);

    ContextStats {
        user_msgs,
        assistant_msgs,
        tool_msgs,
        system_tools_tokens,
        convo_tokens,
        tool_output_tokens,
        free_tokens,
        est_history_tokens,
        active_tokens,
        ctx_limit,
        pct,
    }
}

async fn run_self_update() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| format!("Cannot locate current binary: {e}"))?;

    if let Some(repo_root) = exe
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .filter(|p| p.join(".git").is_dir() && p.join("Cargo.toml").is_file())
    {
        let pull = tokio::process::Command::new("git")
            .args(["pull", "--ff-only"])
            .current_dir(repo_root)
            .output()
            .await
            .map_err(|e| format!("git pull failed: {e}"))?;

        if !pull.status.success() {
            return Err(String::from_utf8_lossy(&pull.stderr).trim().to_string());
        }

        let build = tokio::process::Command::new("cargo")
            .args(["build", "--release"])
            .current_dir(repo_root)
            .output()
            .await
            .map_err(|e| format!("cargo build failed: {e}"))?;

        if !build.status.success() {
            return Err(String::from_utf8_lossy(&build.stderr).trim().to_string());
        }

        return Ok(format!(
            "Updated & rebuilt {} — restart codebox to use the new build",
            repo_root.display()
        ));
    }

    Err("Self-update requires running from a local git checkout.".to_string())
}

fn copy_to_clipboard(text: &str) -> Result<&'static str, String> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let candidates: &[(&str, &[&str])] = &[
        ("wl-copy", &[]),
        ("xclip", &["-selection", "clipboard"]),
        ("xsel", &["--clipboard", "--input"]),
    ];

    for (bin, args) in candidates {
        if let Ok(mut child) = Command::new(bin)
            .args(*args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            if child.wait().map(|s| s.success()).unwrap_or(false) {
                return Ok(*bin);
            }
        }
    }

    Err("No clipboard tool succeeded (install wl-copy, xclip, or xsel)".to_string())
}

fn list_workspace_files(root: &PathBuf, max_depth: usize, limit: usize) -> Vec<String> {
    let ignore = [
        ".git",
        "target",
        "node_modules",
        ".venv",
        "venv",
        "__pycache__",
        ".next",
        "dist",
        "build",
    ];
    let mut out = Vec::new();
    let mut stack = vec![(root.clone(), String::new(), 0usize)];

    while let Some((dir, prefix, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            if out.len() >= limit {
                break;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if ignore.contains(&name.as_str()) {
                continue;
            }
            let rel = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
            if is_dir {
                if depth < max_depth {
                    stack.push((entry.path(), rel, depth + 1));
                }
            } else {
                out.push(rel);
            }
        }
    }
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn computes_context_stats_with_usage() {
        let history = vec![
            json!({"role": "system", "content": "sys"}),
            json!({"role": "user", "content": "hello"}),
            json!({"role": "assistant", "content": "hi"}),
        ];
        let last = TokenUsage {
            prompt_tokens: 1200,
            completion_tokens: 300,
            total_tokens: 1500,
        };
        let stats = compute_context_stats(&history, Some(&last), 128_000);
        assert_eq!(stats.active_tokens, 1500);
        assert_eq!(stats.user_msgs, 1);
        assert_eq!(stats.assistant_msgs, 1);
        assert_eq!(stats.tool_msgs, 0);
    }
}
