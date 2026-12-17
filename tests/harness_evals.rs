use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};

use codebox::agent::{AgentConfig, AgentUpdate, LlmProvider, run_agent_task};
use codebox::app::PermissionMode;

fn temp_workspace(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "codebox_eval_{name}_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn sse_tool_call_response(calls: &[(&str, &str, Value)]) -> String {
    let tc_deltas: Vec<Value> = calls
        .iter()
        .enumerate()
        .map(|(idx, (id, name, args))| {
            json!({
                "index": idx,
                "id": id,
                "type": "function",
                "function": {
                    "name": name,
                    "arguments": args.to_string()
                }
            })
        })
        .collect();
    let chunk = json!({
        "choices": [{
            "delta": {
                "tool_calls": tc_deltas
            }
        }],
        "usage": { "prompt_tokens": 120, "completion_tokens": 40, "total_tokens": 160 }
    });
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

fn sse_text_response(text: &str) -> String {
    let chunk = json!({
        "choices": [{
            "delta": {
                "content": text
            }
        }],
        "usage": { "prompt_tokens": 100, "completion_tokens": 25, "total_tokens": 125 }
    });
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

async fn spawn_mock_llm<F>(handler: F) -> (String, Arc<Mutex<Vec<Value>>>)
where
    F: FnMut(usize, &Value) -> String + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let recorded_requests = Arc::new(Mutex::new(Vec::new()));
    let recorded_clone = Arc::clone(&recorded_requests);
    let handler = Arc::new(Mutex::new(handler));

    tokio::spawn(async move {
        let mut turn = 0usize;
        while let Ok((mut socket, _)) = listener.accept().await {
            let recorded = Arc::clone(&recorded_clone);
            let handler = Arc::clone(&handler);
            let current_turn = turn;
            turn += 1;

            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let header_end;
                loop {
                    let n = socket.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = pos + 4;
                        break;
                    }
                }
                let headers = String::from_utf8_lossy(&buf[..header_end]);
                let content_len = headers
                    .lines()
                    .find_map(|l| {
                        let lower = l.to_ascii_lowercase();
                        lower
                            .strip_prefix("content-length:")
                            .and_then(|v| v.trim().parse::<usize>().ok())
                    })
                    .unwrap_or(0);

                while buf.len() < header_end + content_len {
                    let n = socket.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                }

                let body_slice = &buf[header_end..(header_end + content_len).min(buf.len())];
                let req_json: Value = serde_json::from_slice(body_slice).unwrap_or(Value::Null);
                recorded.lock().unwrap().push(req_json.clone());

                let sse_body = {
                    let mut h = handler.lock().unwrap();
                    h(current_turn, &req_json)
                };

                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse_body.len(),
                    sse_body
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            });
        }
    });

    (format!("http://{addr}/v1/chat/completions"), recorded_requests)
}

async fn collect_updates(mut rx: mpsc::UnboundedReceiver<AgentUpdate>) -> Vec<AgentUpdate> {
    let mut out = Vec::new();
    while let Some(u) = rx.recv().await {
        let is_done = matches!(u, AgentUpdate::Finished);
        out.push(u);
        if is_done {
            break;
        }
    }
    out
}

#[tokio::test]
async fn eval_fix_bug_end_to_end() {
    let ws = temp_workspace("fix_bug");
    std::fs::write(
        ws.join("calc.py"),
        "def add(a, b):\n    return a - b\n\nassert add(2, 3) == 5\n",
    )
    .unwrap();

    let (base_url, _reqs) = spawn_mock_llm(|turn, _req| match turn {
        0 => sse_tool_call_response(&[("call_1", "read_file", json!({"path": "calc.py"}))]),
        1 => sse_tool_call_response(&[(
            "call_2",
            "edit_file",
            json!({
                "path": "calc.py",
                "old_string": "return a - b",
                "new_string": "return a + b"
            }),
        )]),
        2 => sse_tool_call_response(&[(
            "call_3",
            "run_command",
            json!({"command": "python3 calc.py"}),
        )]),
        _ => sse_text_response("Fixed `add` in `calc.py` and verified `python3 calc.py` passes."),
    })
    .await;

    let cfg = AgentConfig {
        provider: LlmProvider::OpenAiCompat,
        model: "mock-eval-model".to_string(),
        base_url,
        api_key: Some("test-key".to_string()),
    };

    let (tx, rx) = mpsc::unbounded_channel();
    let (_cancel_tx, cancel_rx) = oneshot::channel();
    run_agent_task(
        cfg,
        ws.clone(),
        Vec::new(),
        "Fix the bug in calc.py and run it".to_string(),
        PermissionMode::Auto,
        tx,
        cancel_rx,
    )
    .await;

    let updates = collect_updates(rx).await;
    let reply = updates.iter().find_map(|u| match u {
        AgentUpdate::AssistantReply(r) => Some(r.clone()),
        _ => None,
    });
    assert!(reply.is_some());
    let content = std::fs::read_to_string(ws.join("calc.py")).unwrap();
    assert!(content.contains("return a + b"));

    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn eval_parallel_read_only_and_tool_order() {
    let ws = temp_workspace("parallel_ro");
    std::fs::write(ws.join("a.txt"), "alpha").unwrap();
    std::fs::write(ws.join("b.txt"), "beta").unwrap();
    std::fs::write(ws.join("c.txt"), "gamma").unwrap();

    let (base_url, reqs) = spawn_mock_llm(|turn, _req| match turn {
        0 => sse_tool_call_response(&[
            ("id_a", "read_file", json!({"path": "a.txt"})),
            ("id_b", "read_file", json!({"path": "b.txt"})),
            ("id_c", "read_file", json!({"path": "c.txt"})),
        ]),
        _ => sse_text_response("Read all three files."),
    })
    .await;

    let cfg = AgentConfig {
        provider: LlmProvider::OpenAiCompat,
        model: "mock-eval-model".to_string(),
        base_url,
        api_key: Some("test-key".to_string()),
    };

    let (tx, rx) = mpsc::unbounded_channel();
    let (_cancel_tx, cancel_rx) = oneshot::channel();
    run_agent_task(
        cfg,
        ws.clone(),
        Vec::new(),
        "Read a.txt, b.txt, c.txt".to_string(),
        PermissionMode::Plan,
        tx,
        cancel_rx,
    )
    .await;

    let _ = collect_updates(rx).await;
    let recorded = reqs.lock().unwrap();
    assert_eq!(recorded.len(), 2);
    let msgs = recorded[1]["messages"].as_array().unwrap();
    let tool_ids: Vec<&str> = msgs
        .iter()
        .filter(|m| m["role"] == "tool")
        .filter_map(|m| m["tool_call_id"].as_str())
        .collect();
    assert_eq!(tool_ids, vec!["id_a", "id_b", "id_c"]);

    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn eval_plan_mode_blocks_mutations() {
    let ws = temp_workspace("plan_mode");
    std::fs::write(ws.join("keep.txt"), "original").unwrap();

    let (base_url, _reqs) = spawn_mock_llm(|turn, _req| match turn {
        0 => sse_tool_call_response(&[(
            "w1",
            "write_file",
            json!({"path": "keep.txt", "content": "overwritten"}),
        )]),
        _ => sse_text_response("Blocked in Plan mode as expected."),
    })
    .await;

    let cfg = AgentConfig {
        provider: LlmProvider::OpenAiCompat,
        model: "mock-eval-model".to_string(),
        base_url,
        api_key: Some("test-key".to_string()),
    };

    let (tx, rx) = mpsc::unbounded_channel();
    let (_cancel_tx, cancel_rx) = oneshot::channel();
    run_agent_task(
        cfg,
        ws.clone(),
        Vec::new(),
        "Overwrite keep.txt".to_string(),
        PermissionMode::Plan,
        tx,
        cancel_rx,
    )
    .await;

    let updates = collect_updates(rx).await;
    let blocked = updates.iter().any(|u| {
        matches!(u, AgentUpdate::ToolDone { ok: false, summary, .. } if summary.contains("Plan (Read-Only)"))
    });
    assert!(blocked);
    assert_eq!(
        std::fs::read_to_string(ws.join("keep.txt")).unwrap(),
        "original"
    );

    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn eval_final_step_forces_tool_free_summary() {
    let ws = temp_workspace("final_step");
    unsafe {
        std::env::set_var("CODEBOX_MAX_STEPS", "10");
    }

    let (base_url, reqs) = spawn_mock_llm(|turn, req| {
        if turn < 9 {
            sse_tool_call_response(&[("c", "list_dir", json!({"path": "."}))])
        } else {
            assert!(
                req.get("tools").is_none(),
                "Final step must omit tools to force summary"
            );
            sse_text_response("Final summary produced cleanly.")
        }
    })
    .await;

    let cfg = AgentConfig {
        provider: LlmProvider::OpenAiCompat,
        model: "mock-eval-model".to_string(),
        base_url,
        api_key: Some("test-key".to_string()),
    };

    let (tx, rx) = mpsc::unbounded_channel();
    let (_cancel_tx, cancel_rx) = oneshot::channel();
    run_agent_task(
        cfg,
        ws.clone(),
        Vec::new(),
        "Keep listing until final step".to_string(),
        PermissionMode::Auto,
        tx,
        cancel_rx,
    )
    .await;

    let updates = collect_updates(rx).await;
    let has_error = updates.iter().any(|u| matches!(u, AgentUpdate::Error(_)));
    let has_reply = updates.iter().any(|u| {
        matches!(u, AgentUpdate::AssistantReply(r) if r.contains("Final summary produced cleanly"))
    });
    assert!(!has_error);
    assert!(has_reply);
    assert_eq!(reqs.lock().unwrap().len(), 10);

    unsafe {
        std::env::remove_var("CODEBOX_MAX_STEPS");
    }
    let _ = std::fs::remove_dir_all(&ws);
}
