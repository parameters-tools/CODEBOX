```text
  ██████╗ ██████╗ ██████╗ ███████╗██████╗  ██████╗ ██╗  ██╗
 ██╔════╝██╔═══██╗██╔══██╗██╔════╝██╔══██╗██╔═══██╗╚██╗██╔╝
 ██║     ██║   ██║██║  ██║█████╗  ██████╔╝██║   ██║ ╚███╔╝ 
 ██║     ██║   ██║██║  ██║██╔══╝  ██╔══██╗██║   ██║ ██╔██╗ 
 ╚██████╗╚██████╔╝██████╔╝███████╗██████╔╝╚██████╔╝██╔╝ ██╗
  ╚═════╝ ╚═════╝ ╚═════╝ ╚══════╝╚═════╝  ╚═════╝ ╚═╝  ╚═╝
 Coding & Refactoring Agent • Read • Edit • Search • Test
```

**CODEBOX** is a Claude Code-style terminal coding agent written in Rust for exploring, editing, building, and testing codebases directly from your terminal.

---

## Key Features

- **Claude Code-Style TUI (`ratatui` + `crossterm`)**
  - Warm sunset-gradient `CODEBOX` ASCII banner (`#DA7756` Terracotta Orange palette) with live workspace path, Git branch, auto-loaded `CLAUDE.md`/`AGENT.md` status, active LLM provider/model, and permission mode.
  - Real-time **token streaming** (Sarvam AI / OpenAI-compatible SSE & Ollama NDJSON) and shimmering active status indicator.
  - **Tree-structured `Steps (N)` view** with live `⠋` spinners, `✓` / `✗` badges, and per-step elapsed duration (`(1.4s)`).
  - Rich **Markdown renderer**: headings, **bold**, `*italic*`, nested `` `code` ``, bullet lists, blockquotes (`▎`), horizontal rules, syntax-highlighted code blocks (`diff`, `rust`, `python`, `js`/`ts`, `go`), and Unicode box-drawn tables.
  - **Multi-line copy & paste**: bracketed paste (`EnableBracketedPaste`) for multi-line prompts + `/copy` (`Ctrl+Y`) to copy the latest response to clipboard.
  - Scrollable **slash-command (`/`)** and **`@file`** autocomplete popups.
- **Focused Coding Tools**
  - **Read-only**: `list_dir`, `read_file` (with 1-indexed `start_line`/`end_line` range), `grep`, `glob`.
  - **Mutating**: `write_file`, `edit_file` (unique exact search/replace + diff preview), `run_command` (tests, builds, linters, git).
  - **Delegation & Self-Improvement**:
    - `spawn_subagent`: runs up to **3 subagents in parallel** via `tokio::sync::Semaphore` + `join_all`, with an 8-step cap and depth-1 safety.
    - `improve_harness`: lets CODEBOX inspect and improve its own Rust harness on an isolated `evolve-<ts>` git branch, gated by `cargo test` (auto-rolls back on failure, and prompts `[y/N]` before applying to `main`).
- **Workspace Instructions (`CLAUDE.md` / `AGENT.md`)**
  - Automatically loads `CLAUDE.md` and `AGENT.md` from the workspace root into the system prompt on startup, `/dir` switch, and `/compact`.
- **Permission Modes (`Shift+Tab` or `/mode`) & Safety Gate**
  - **`Auto`**: Runs read-only, file write/edit, and normal command tools automatically; prompts `[y/N]` before destructive shell commands (`rm -rf`, `git reset --hard`, `git push --force`, etc.).
  - **`Ask`**: Prompts `[y/N]` before *any* mutating or command execution tool (with diff preview for `edit_file`).
  - **`Plan (Read-Only)`**: Blocks all mutating/execution tools; only `list_dir`, `read_file`, `grep`, and `glob` are permitted.
- **Memory, Compaction & Sessions**
  - Persistent multi-turn sessions saved to `~/.local/share/codebox/sessions/<id>.json` (`/new`, `/resume`).
  - `/compact [focus]` summarizes older turns to free context window space.
  - `/context` 40-block segmented color grid (`Esc` to close) + live `ctx: X.X%` pill in the status bar.

---

## Build & Quick Start

```bash
git clone https://github.com/parameters-tools/CODEBOX.git
cd CODEBOX
cargo build --release
```

Run CODEBOX pointing to any project directory (or the current directory if omitted):

```bash
./target/release/codebox /path/to/your-project
```

Run the unit test suite & offline mock-LLM harness evals:

```bash
cargo test
```

Run the live LLM eval suite against your configured provider:

```bash
cargo run --release --bin codebox-eval
```

---

## LLM Backend Configuration

### Interactive Setup (`/setup`)

Run **`/setup`** inside CODEBOX to pick a provider preset (**Sarvam AI**, **OpenAI**, **Groq**, **OpenRouter**, **Ollama**, or **Custom**), enter your API key, and save it to `~/.config/codebox/config.json` (`0600` permissions).

### Environment Variables Fallback

If `~/.config/codebox/config.json` is not present, CODEBOX checks environment variables in this order:

| Priority | Provider | Environment Variables | Defaults |
| :--- | :--- | :--- | :--- |
| 1 | **Sarvam AI** | `SARVAM_API_KEY`, `SARVAM_BASE_URL`, `SARVAM_MODEL` / `CODEBOX_MODEL` | `https://api.sarvam.ai/v2`, `deepseekv4.1-flash-1017` |
| 2 | **OpenAI-Compatible** | `CODEBOX_API_KEY` or `OPENAI_API_KEY`, `CODEBOX_BASE_URL`, `CODEBOX_MODEL` | `https://api.openai.com/v1/chat/completions`, `gpt-4o-mini` |
| 3 | **Ollama (Local)** | `OLLAMA_HOST`, `CODEBOX_MODEL` | `http://127.0.0.1:11434`, auto-detected via `ollama list` |

---

## Slash Commands & Shortcuts

### Slash Commands

| Command | Description |
| :--- | :--- |
| `/dir <path>` | Switch target workspace directory (supports `~/...`) |
| `/model [name]` | Show active model & list Ollama models, or switch model |
| `/setup` | Interactive wizard to configure provider, API key, and model |
| `/update` | Pull and rebuild CODEBOX from the local git checkout |
| `/mode [auto\|ask\|plan]` | Cycle or set permission mode |
| `/status` | Display workspace, git branch, loaded instructions, mode, and LLM config |
| `/context` | Open the context window & token usage modal (`Esc` to close) |
| `/compact [focus]` | Summarize older turns to free context window space |
| `/copy` | Copy the latest CODEBOX response to clipboard |
| `/new` | Save current session and start a new conversation |
| `/resume [query]` | Open the saved-sessions picker (or jump to a matching session) |
| `/clear` | Clear the current transcript and conversation memory |
| `/help` | Show commands and tool summary |
| `/exit` | Save session and exit CODEBOX (`/quit` also supported) |

### Keyboard Shortcuts

| Shortcut | Action |
| :--- | :--- |
| `Enter` | Send prompt / run command / accept autocomplete |
| `Tab` | Apply `/` command or `@file` autocomplete |
| `Shift+Tab` | Cycle permission mode (`Auto` → `Ask` → `Plan`) |
| `Ctrl+J` / `Shift+Enter` | Insert newline in prompt |
| `Ctrl+Y` | Copy latest CODEBOX response to clipboard |
| `Ctrl+U` | Clear input box |
| `PgUp` / `PgDn` / Mouse Wheel | Scroll transcript feed |
| `Esc` | Cancel active task / clear input / close modal |
| `Ctrl+C` | Save session and quit |
