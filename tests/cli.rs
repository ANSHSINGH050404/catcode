use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::Path,
    process::{Command, Output, Stdio},
    thread,
    time::Duration,
};

use serde_json::{Value, json};

fn cat(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cat"));
    command
        .current_dir(root)
        .stdin(Stdio::null())
        .env_remove("CAT_API_KEY")
        .env_remove("CAT_BASE_URL")
        .env_remove("CAT_PROVIDER")
        .env_remove("CAT_THEME")
        .env_remove("GEMINI_API_KEY")
        .env_remove("GOOGLE_API_KEY")
        .env_remove("OPENROUTER_API_KEY")
        .env_remove("OPENAI_BASE_URL")
        .env_remove("OPENAI_API_KEY")
        .env("CAT_DATA_DIR", root.join("data"))
        .env("CAT_MODEL", "test-model");
    command
}

fn ok(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn json_response(body: Value) -> String {
    format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}")
}

#[test]
fn config_is_explicit_and_rejects_invalid_rules_before_contacting_a_provider() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let config = root.join("cat.json");
    for invalid in [
        json!({"hooks":{"PreToolUse":[{"command":"echo test","matcher":"["}]}}),
        json!({"hooks":{"Stop":[{"command":"echo test","timeoutSeconds":0}]}}),
        json!({"mcpServers":{"bad":{"url":"http://example.com/mcp"}}}),
        json!({"mcpServers":{"bad":{"url":"https://example.com","command":"echo"}}}),
        json!({"agents":{"bad name":{"prompt":"test","description":"test"}}}),
        json!({"typo":true}),
    ] {
        fs::write(&config, invalid.to_string()).unwrap();
        let out = cat(root)
            .args(["run", "--config", "cat.json", "hello"])
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("Set OPENAI_API_KEY"));
    }
    let (base, server) = mock(vec![json_response(
        json!({"choices":[{"message":{"content":"ok"}}]}),
    )]);
    let out = cat(root)
        .env("CAT_BASE_URL", base)
        .args(["run", "hello"])
        .output()
        .unwrap();
    assert_eq!(ok(out).trim(), "ok");
    assert_eq!(server.join().unwrap().len(), 1);
}

fn stream(data: &str) -> String {
    format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{data}")
}

// Exercise real HTTP framing, CLI parsing, tools and session persistence without
// reaching any provider. Every HTTP request gets a fresh loopback connection.
fn mock(responses: Vec<String>) -> (String, thread::JoinHandle<Vec<(String, Value)>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let handle = thread::spawn(move || {
        responses
            .into_iter()
            .map(|response| {
                let (mut conn, _) = listener.accept().unwrap();
                conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut reader = BufReader::new(&conn);
                let mut headers = String::new();
                let mut length = None;
                loop {
                    let mut line = String::new();
                    assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = Some(value.trim().parse::<usize>().unwrap());
                    }
                    headers.push_str(&line);
                }
                let mut body = vec![0; length.unwrap()];
                reader.read_exact(&mut body).unwrap();
                assert!(headers.starts_with("POST /v1/chat/completions HTTP/1.1"));
                if let Some(split) = response.find('猫') {
                    let (a, b) = response.as_bytes().split_at(split + 1);
                    conn.write_all(a).unwrap();
                    thread::sleep(Duration::from_millis(10));
                    conn.write_all(b).unwrap();
                } else {
                    conn.write_all(response.as_bytes()).unwrap();
                }
                (headers, serde_json::from_slice(&body).unwrap())
            })
            .collect()
    });
    (base, handle)
}

#[test]
fn streams_reads_and_resumes_without_saving_tool_contents_or_credentials() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(root.join("AGENTS.md"), "Use the project style.").unwrap();
    fs::write(root.join("sample.rs"), "source body\n").unwrap();
    fs::write(root.join("context.txt"), "additional context").unwrap();
    let tool = json!({"choices":[{"delta":{"tool_calls":[
        {"index":0,"id":"a","function":{"name":"read","arguments":"{\"filePath\":\"sample.rs\"}"}},
        {"index":1,"id":"b","function":{"name":"write","arguments":"{\"filePath\":\"bad.txt\",\"content\":\"bad\"}"}}
    ]}, "finish_reason":"tool_calls"}]});
    let (base, server) = mock(vec![
        stream(&format!("data: {tool}\n\ndata: [DONE]\n\n")),
        stream(concat!(
            ": ping\r\n\r\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hello \"}}]}\r\n\r\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"猫\"},\"finish_reason\":\"stop\"}]}\r\n\r\n",
            "data: [DONE]\r\n\r\n"
        )),
        json_response(json!({"choices":[{"message":{"content":"Resumed!"}}]})),
    ]);

    let mut child = cat(root)
        .env("CAT_BASE_URL", &base)
        .env("OPENAI_API_KEY", "must-not-leak")
        .args(["run", "-m", "override", "-f", "context.txt", "Explain this"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"piped text")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(String::from_utf8_lossy(&out.stderr).contains("Plan mode is read-only"));
    assert_eq!(ok(out).trim(), "Hello 猫");
    assert!(!root.join("bad.txt").exists());

    let next = cat(root)
        .env("CAT_BASE_URL", &base)
        .env("CAT_API_KEY", "test-secret")
        .args(["run", "--continue", "follow up"])
        .output()
        .unwrap();
    assert_eq!(ok(next).trim(), "Resumed!");
    let requests = server.join().unwrap();
    let first = &requests[0].1;
    assert!(
        !requests[0]
            .0
            .to_ascii_lowercase()
            .contains("authorization:")
    );
    assert_eq!(first["model"], "override");
    assert_eq!(first["stream"], true);
    assert_eq!(first["tools"].as_array().unwrap().len(), 3);
    assert!(
        first["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("Use the project style.")
    );
    let prompt = first["messages"][1]["content"].as_str().unwrap();
    assert!(prompt.starts_with("Explain this\npiped text"));
    assert!(prompt.contains("additional context"));
    let second = &requests[1].1["messages"];
    assert_eq!(second[2]["role"], "assistant");
    assert_eq!(second[3]["tool_call_id"], "a");
    assert!(
        second[3]["content"]
            .as_str()
            .unwrap()
            .contains("00001| source body")
    );
    assert_eq!(second[4]["tool_call_id"], "b");
    assert!(second[4]["content"].as_str().unwrap().contains("read-only"));
    assert!(requests[2].0.contains("Bearer test-secret"));
    assert_eq!(requests[2].1["model"], "test-model");
    let resumed = &requests[2].1["messages"];
    assert_eq!(resumed[1]["content"], "Explain this\npiped text");
    assert_eq!(resumed[2]["content"], "Hello 猫");
    assert_eq!(resumed[3]["content"], "follow up");
    let path = root.join("data/sessions.sqlite3");
    assert!(path.is_file());
    let db = rusqlite::Connection::open(&path).unwrap();
    let count: (i64, i64) = db
        .query_row(
            "SELECT count(DISTINCT session_id), count(*) FROM turns",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(count, (1, 2));
    let bytes = fs::read(path).unwrap();
    let saved = String::from_utf8_lossy(&bytes);
    assert!(saved.contains("Read sample.rs") && saved.contains("Hello 猫"));
    for sensitive in [
        "test-secret",
        "must-not-leak",
        "source body",
        "additional context",
    ] {
        assert!(!saved.contains(sensitive));
    }
}

#[test]
fn provider_errors_are_redacted_and_partial_responses_are_not_saved() {
    let tmp = tempfile::tempdir().unwrap();
    let (base, server) = mock(vec![
        "HTTP/1.1 401 Unauthorized\r\nConnection: close\r\n\r\n{\"error\":{\"message\":\"invalid secret-key\"}}".into(),
        stream("data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n"),
        stream("data: {\"error\":{\"message\":\"invalid secret-key\"}}\n\n"),
    ]);
    for expected in [
        "401 Unauthorized",
        "Stream ended before completion",
        "invalid [redacted]",
    ] {
        let output = cat(tmp.path())
            .env("CAT_BASE_URL", &base)
            .env("CAT_API_KEY", "secret-key")
            .args(["run", "prompt"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains(expected), "{error}");
        assert!(!error.contains("secret-key"));
        assert!(!tmp.path().join("data").exists());
    }
    server.join().unwrap();
}

#[test]
fn cli_usage_and_local_failures_need_no_provider() {
    let tmp = tempfile::tempdir().unwrap();
    let help = ok(cat(tmp.path()).arg("--help").output().unwrap());
    assert!(help.contains("cat run") && help.contains("--theme"));
    for (args, expected) in [
        (vec!["run"], "Provide a message"),
        (vec!["run", "test"], "OPENAI_API_KEY"),
        (
            vec!["run", "--provider", "gemini", "test"],
            "GEMINI_API_KEY",
        ),
        (vec!["run", "-c", "test"], "No saved session"),
        (vec!["run", "-f", "../other", "test"], "project-relative"),
        (vec!["run", "-f", ".env", "test"], "Protected"),
    ] {
        let output = cat(tmp.path()).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains(expected), "{error}");
    }
    let output = cat(tmp.path())
        .args(["run", "--provider", "bogus", "test"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("invalid value"), "{error}");
    let output = cat(tmp.path())
        .env("CAT_PROVIDER", "unknown")
        .args(["run", "test"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("Invalid CAT_PROVIDER"), "{error}");
    let output = cat(tmp.path())
        .args(["run", "--theme", "unknown", "test"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(
        error.contains("Invalid --theme") && error.contains("Choose a theme"),
        "{error}"
    );
    let output = cat(tmp.path())
        .env("CAT_THEME", "unknown")
        .args(["run", "test"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("Invalid CAT_THEME"), "{error}");
}

#[test]
fn explicit_provider_uses_its_own_key_and_base_url() {
    let tmp = tempfile::tempdir().unwrap();
    let (base, server) = mock(vec![json_response(json!({
        "choices": [{"message": {"content": "OpenAI reply"}}]
    }))]);
    let output = cat(tmp.path())
        .env("CAT_PROVIDER", "gemini")
        .env("OPENAI_BASE_URL", &base)
        .env("OPENAI_API_KEY", "openai-secret")
        .args(["run", "--provider", "openai", "hello"])
        .output()
        .unwrap();
    assert_eq!(ok(output).trim(), "OpenAI reply");
    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].0.contains("Bearer openai-secret"));
    assert_eq!(requests[0].1["model"], "test-model");
}

#[test]
fn missing_tool_calls_do_not_replace_the_last_session() {
    let tmp = tempfile::tempdir().unwrap();
    let (base, server) = mock(vec![
        json_response(json!({"choices":[{"message":{"content":"original"}}]})),
        stream(
            "data: {\"choices\":[{\"delta\":{\"content\":\"I will read it\"},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n",
        ),
        json_response(json!({"choices":[{"message":{"content":"continued"}}]})),
    ]);
    let run = |args: &[&str]| {
        cat(tmp.path())
            .env("CAT_BASE_URL", &base)
            .args(args)
            .output()
            .unwrap()
    };
    ok(run(&["run", "first"]));
    let incomplete = run(&["run", "second"]);
    ok(run(&["run", "-c", "next"]));
    let requests = server.join().unwrap();
    assert!(!incomplete.status.success());
    assert!(String::from_utf8_lossy(&incomplete.stderr).contains("Missing tool calls"));
    assert_eq!(requests[2].1["messages"][2]["content"], "original");
}

#[test]
fn streamed_windows_newlines_can_cross_deltas() {
    let tmp = tempfile::tempdir().unwrap();
    let (base, server) = mock(vec![stream(concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"a\\r\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"\\nb\\r\\nc\\r\"}}]}\n\n",
        "data: [DONE]\n\n"
    ))]);
    let output = cat(tmp.path())
        .env("CAT_BASE_URL", base)
        .args(["run", "test"])
        .output()
        .unwrap();
    assert_eq!(ok(output), "a\nb\nc�\n");
    server.join().unwrap();
}

#[test]
fn accepts_mixed_case_json_content_type_with_parameters() {
    let tmp = tempfile::tempdir().unwrap();
    let response = json_response(json!({"choices":[{"message":{"content":"hello"}}]}))
        .replace("application/json", "Application/JSON; charset=utf-8");
    let (base, server) = mock(vec![response]);
    let output = cat(tmp.path())
        .env("CAT_BASE_URL", base)
        .args(["run", "test"])
        .output()
        .unwrap();
    assert_eq!(ok(output), "hello\n");
    server.join().unwrap();
}

#[test]
fn reports_refusals_separately_from_empty_answers() {
    let tmp = tempfile::tempdir().unwrap();
    let (base, server) = mock(vec![
        json_response(
            json!({"choices":[{"message":{"content":null,"refusal":"Cannot do that."},"finish_reason":"stop"}]}),
        ),
        stream(concat!(
            "data: {\"choices\":[{\"delta\":{\"refusal\":\"Cannot \"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"refusal\":\"do that.\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n"
        )),
    ]);
    for _ in 0..2 {
        let out = cat(tmp.path())
            .env("CAT_BASE_URL", &base)
            .args(["run", "test"])
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("Model refused: Cannot do that."));
        assert!(!tmp.path().join("data/sessions.sqlite3").exists());
    }
    server.join().unwrap();
}

#[test]
fn update_help_and_flag_validation_do_not_open_a_chat() {
    let tmp = tempfile::tempdir().unwrap();
    let help = ok(cat(tmp.path()).args(["update", "--help"]).output().unwrap());
    assert!(help.contains("--check") && help.contains("--rollback"));
    for args in [
        ["update", "--check", "--rollback"],
        ["--continue", "update", "--check"],
        ["update", "--no-save", "--check"],
    ] {
        let result = cat(tmp.path()).args(args).output().unwrap();
        assert_eq!(result.status.code(), Some(2));
    }
    assert!(!tmp.path().join("data").exists());
}

const SAMPLE_ID: &str = "ses_4301a9784ffeBcGOubQ7O2HF77";

fn listed_sessions(output: &str) -> Vec<(&str, &str)> {
    let mut rows = output.lines();
    assert_eq!(rows.next().unwrap(), format!("{:<30}  name", "session_id"));
    let pattern = regex::Regex::new("^ses_[0-9a-f]{12}[0-9A-Za-z]{14}$").unwrap();
    rows.map(|row| {
        let (id, name) = row.split_once("  ").unwrap();
        assert!(pattern.is_match(id), "{id}");
        (id, name)
    })
    .collect()
}

#[test]
fn conflicting_session_flags_always_report_usage_errors() {
    let tmp = tempfile::tempdir().unwrap();
    for args in [
        ["run", "-c", "--no-save", "test"],
        ["-c", "run", "--no-save", "test"],
        ["--no-save", "run", "-c", "test"],
    ] {
        let output = cat(tmp.path()).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(
            err.contains("--no-save") && err.contains("--continue"),
            "{err}"
        );
    }
    for args in [
        ["--session", SAMPLE_ID, "run", "--no-save", "msg"],
        ["--continue", "run", "--session", SAMPLE_ID, "msg"],
        ["run", "--session", "1", "bad", "id"],
    ] {
        assert_eq!(
            cat(tmp.path()).args(args).output().unwrap().status.code(),
            Some(2)
        );
    }
}

#[test]
fn continuing_after_an_oversized_answer_warns_when_history_is_empty() {
    let tmp = tempfile::tempdir().unwrap();
    let (base, server) = mock(vec![
        json_response(json!({"choices":[{"message":{"content":"a".repeat(96 * 1024)}}]})),
        json_response(json!({"choices":[{"message":{"content":"next"}}]})),
    ]);
    let run = |args: &[&str]| {
        cat(tmp.path())
            .env("CAT_BASE_URL", &base)
            .args(args)
            .output()
            .unwrap()
    };
    ok(run(&["run", "large"]));
    let out = run(&["run", "-c", "continue"]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("No previous messages"));
    assert_eq!(ok(out), "next\n");
    let requests = server.join().unwrap();
    assert_eq!(requests[1].1["messages"].as_array().unwrap().len(), 2);
}

#[test]
fn lists_and_resumes_project_sessions_by_id_without_persisting_no_save_turns() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let database = root.join("data/sessions.sqlite3");
    let (base, server) = mock(
        [
            "transient",
            "first reply",
            "second reply",
            "back in first",
            "private",
            "latest",
        ]
        .into_iter()
        .map(|text| json_response(json!({"choices":[{"message":{"content":text}}]})))
        .collect(),
    );
    let run = |args: &[&str]| {
        ok(cat(root)
            .env("CAT_BASE_URL", &base)
            .args(args)
            .output()
            .unwrap())
    };
    assert!(run(&["sessions"]).contains("No saved sessions"));
    assert!(run(&["list"]).contains("No saved sessions"));
    run(&["run", "--no-save", "ignore me"]);
    assert!(!database.exists());
    run(&["run", "one"]);
    run(&["run", "two"]);
    let names = run(&["list"]);
    let rows = listed_sessions(&names);
    assert_eq!(rows.len(), 2);
    let (second, first) = (rows[0].0, rows[1].0);
    assert_ne!(first, second);
    assert_eq!(rows, [(second, "two"), (first, "one")]);
    let list = ok(cat(root).arg("sessions").output().unwrap());
    assert_eq!(list.lines().count(), 2);
    assert!(
        list.starts_with(second) && list.contains("one") && list.contains("two"),
        "{list}"
    );
    run(&["-s", first, "run", "go back"]);
    let snapshot = fs::read(&database).unwrap();
    run(&["run", "--no-save", "secret"]);
    assert_eq!(fs::read(&database).unwrap(), snapshot);
    run(&["run", "-c", "continue latest"]);
    let requests = server.join().unwrap();
    assert_eq!(requests[2].1["messages"].as_array().unwrap().len(), 2);
    assert_eq!(requests[3].1["messages"][1]["content"], "one");
    assert_eq!(requests[3].1["messages"][2]["content"], "first reply");
    assert_eq!(requests[5].1["messages"][4]["content"], "back in first");
    assert_eq!(
        listed_sessions(&run(&["list"])),
        [(first, "one"), (second, "two")]
    );
    let list = ok(cat(root).arg("sessions").output().unwrap());
    assert!(
        list.starts_with(first) && list.lines().count() == 2,
        "{list}"
    );
    assert!(!root.join("data/sessions").exists());
    for args in [
        &["-s", SAMPLE_ID][..],
        &["run", "--session", SAMPLE_ID, "missing"],
    ] {
        let missing = cat(root).args(args).output().unwrap();
        assert!(!missing.status.success());
        assert!(String::from_utf8_lossy(&missing.stderr).contains("No saved session"));
    }
}

#[test]
fn list_prints_the_whole_first_prompt_on_one_safe_line() {
    let tmp = tempfile::tempdir().unwrap();
    let (base, server) = mock(vec![json_response(json!({
        "choices":[{"message":{"content":"answer excluded from list"}}]
    }))]);
    let prefix = "猫".repeat(90);
    let prompt = format!("{prefix}\r\nsecond\tline\u{1b}[2J");
    ok(cat(tmp.path())
        .env("CAT_BASE_URL", base)
        .args(["run", &prompt])
        .output()
        .unwrap());
    server.join().unwrap();
    let list = ok(cat(tmp.path()).arg("list").output().unwrap());
    let rows = listed_sessions(&list);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].1, format!("{prefix} second line�[2J"));
    let preview = ok(cat(tmp.path()).arg("sessions").output().unwrap());
    assert!(preview.trim_end().ends_with(&"猫".repeat(80)));
    assert!(!preview.contains("second"));
}
