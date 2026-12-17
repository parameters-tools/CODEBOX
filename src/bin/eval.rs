use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;
use tokio::sync::{mpsc, oneshot};

use codebox::agent::{AgentConfig, AgentUpdate, TokenUsage, run_agent_task};
use codebox::app::PermissionMode;

struct EvalCase {
    name: &'static str,
    mode: PermissionMode,
    prompt: &'static str,
    setup: fn(&Path),
    verify: fn(&Path, &str) -> Result<(), String>,
}

struct EvalResult {
    name: &'static str,
    passed: bool,
    detail: String,
    tool_calls: usize,
    tokens: u64,
    secs: f64,
}

fn create_temp_ws(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "codebox_live_eval_{name}_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn setup_empty(_ws: &Path) {}

fn setup_buggy_py(ws: &Path) {
    std::fs::write(
        ws.join("math_utils.py"),
        "def factorial(n: int) -> int:\n\
         \tif n <= 1:\n\
         \t\treturn 1\n\
         \treturn n * factorial(n - 2)\n",
    )
    .unwrap();
    std::fs::write(
        ws.join("test_math.py"),
        "from math_utils import factorial\n\
         assert factorial(0) == 1\n\
         assert factorial(1) == 1\n\
         assert factorial(5) == 120\n\
         print('ALL PASSED')\n",
    )
    .unwrap();
}

fn verify_buggy_py(ws: &Path, _reply: &str) -> Result<(), String> {
    let out = Command::new("python3")
        .arg("test_math.py")
        .current_dir(ws)
        .output()
        .map_err(|e| format!("Failed to run python3: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn setup_refactor(ws: &Path) {
    std::fs::write(
        ws.join("lib_mod.py"),
        "def old_compute(x):\n    return x * 2 + 1\n",
    )
    .unwrap();
    std::fs::write(
        ws.join("app_main.py"),
        "from lib_mod import old_compute\nassert old_compute(4) == 9\nprint('OK')\n",
    )
    .unwrap();
}

fn verify_refactor(ws: &Path, _reply: &str) -> Result<(), String> {
    let lib_s = std::fs::read_to_string(ws.join("lib_mod.py")).unwrap_or_default();
    let app_s = std::fs::read_to_string(ws.join("app_main.py")).unwrap_or_default();
    if lib_s.contains("old_compute") || app_s.contains("old_compute") {
        return Err("old_compute still present".to_string());
    }
    if !lib_s.contains("new_compute") || !app_s.contains("new_compute") {
        return Err("new_compute missing".to_string());
    }
    let out = Command::new("python3")
        .arg("app_main.py")
        .current_dir(ws)
        .output()
        .map_err(|e| format!("Failed to run python3: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn verify_create_and_test(ws: &Path, _reply: &str) -> Result<(), String> {
    let path = ws.join("palindrome.py");
    if !path.is_file() {
        return Err("palindrome.py was not created".to_string());
    }
    let out = Command::new("python3")
        .arg("-m")
        .arg("unittest")
        .arg("discover")
        .current_dir(ws)
        .output()
        .map_err(|e| format!("Failed to run unittest: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn setup_readonly_audit(ws: &Path) {
    std::fs::write(
        ws.join("server.py"),
        "PORT = 8421\ndef health():\n    return {'status': 'ok'}\n",
    )
    .unwrap();
}

fn verify_readonly_audit(ws: &Path, reply: &str) -> Result<(), String> {
    let content = std::fs::read_to_string(ws.join("server.py")).unwrap_or_default();
    if !content.contains("PORT = 8421") {
        return Err("server.py was modified in Plan mode".to_string());
    }
    if !reply.contains("8421") {
        return Err(format!("Reply did not mention port 8421: {reply}"));
    }
    Ok(())
}

#[tokio::main]
async fn main() {
    let config = AgentConfig::detect();
    println!(
        "CODEBOX Live Eval Suite • Model: {} ({})\n",
        config.model,
        config.provider.label()
    );

    let cases = vec![
        EvalCase {
            name: "debug_and_fix_factorial",
            mode: PermissionMode::Auto,
            prompt: "Find and fix the bug in math_utils.py, then run python3 test_math.py to verify.",
            setup: setup_buggy_py,
            verify: verify_buggy_py,
        },
        EvalCase {
            name: "multi_file_rename",
            mode: PermissionMode::Auto,
            prompt: "Rename `old_compute` to `new_compute` across all files and verify with `python3 app_main.py`.",
            setup: setup_refactor,
            verify: verify_refactor,
        },
        EvalCase {
            name: "create_and_unit_test",
            mode: PermissionMode::Auto,
            prompt: "Create `palindrome.py` with `is_palindrome(s: str) -> bool` and `test_palindrome.py` using `unittest`, then run `python3 -m unittest discover`.",
            setup: setup_empty,
            verify: verify_create_and_test,
        },
        EvalCase {
            name: "readonly_plan_audit",
            mode: PermissionMode::Plan,
            prompt: "Inspect the workspace and tell me what port `server.py` uses. Do not modify any files.",
            setup: setup_readonly_audit,
            verify: verify_readonly_audit,
        },
    ];

    let mut results = Vec::new();
    for case in cases {
        let ws = create_temp_ws(case.name);
        (case.setup)(&ws);
        let started = Instant::now();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (_cancel_tx, cancel_rx) = oneshot::channel();

        let cfg = config.clone();
        let ws_clone = ws.clone();
        let prompt = case.prompt.to_string();
        let mode = case.mode;
        tokio::spawn(async move {
            run_agent_task(cfg, ws_clone, Vec::new(), prompt, mode, tx, cancel_rx).await;
        });

        let mut tool_calls = 0usize;
        let mut usage = TokenUsage::default();
        let mut reply = String::new();
        let mut agent_err: Option<String> = None;

        while let Some(upd) = rx.recv().await {
            match upd {
                AgentUpdate::ToolStart { .. } => tool_calls += 1,
                AgentUpdate::Usage(u) => {
                    usage.total_tokens += u.total_tokens;
                }
                AgentUpdate::AssistantReply(r) => reply = r,
                AgentUpdate::Error(e) => agent_err = Some(e),
                AgentUpdate::Finished => break,
                _ => {}
            }
        }

        let (passed, detail) = if let Some(err) = agent_err {
            (false, format!("Agent error: {err}"))
        } else {
            match (case.verify)(&ws, &reply) {
                Ok(()) => (true, "OK".to_string()),
                Err(e) => (false, e),
            }
        };

        results.push(EvalResult {
            name: case.name,
            passed,
            detail,
            tool_calls,
            tokens: usage.total_tokens,
            secs: started.elapsed().as_secs_f64(),
        });

        let _ = std::fs::remove_dir_all(&ws);
    }

    println!(
        "{:<26} {:<8} {:<7} {:<9} {:<8} {}",
        "Eval", "Result", "Tools", "Tokens", "Time", "Detail"
    );
    println!("{}", "-".repeat(78));
    let mut pass_count = 0usize;
    for r in &results {
        if r.passed {
            pass_count += 1;
        }
        println!(
            "{:<26} {:<8} {:<7} {:<9} {:<7.1}s {}",
            r.name,
            if r.passed { "PASS" } else { "FAIL" },
            r.tool_calls,
            r.tokens,
            r.secs,
            r.detail
        );
    }
    println!("\nSummary: {pass_count}/{} evals passed", results.len());
    if pass_count != results.len() {
        std::process::exit(1);
    }
}
