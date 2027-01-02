use super::*;
use crate::{provider::Service, test_server};
use std::{fs, path::Path, time::Duration};
use tokio::time::timeout;

fn setup(root: &Path, url: &str, config: Value) -> Result<Agent> {
    let file = root.join("config.json");
    fs::write(&file, config.to_string())?;
    Ok(Agent {
        interactive: true,
        provider: Provider::for_test_with_auth(Service::Custom, "mock", url, root),
        workspace: Workspace::open(root)?,
        mode: Mode::Build,
        extensions: Extensions::load(Some(&file))?.into(),
        tasks: Some(Tasks::default()),
    })
}

fn call(name: &str, args: Value) -> String {
    test_server::json(json!({"choices":[{"message":{"tool_calls":[{
        "id":"call_1","type":"function","function":{"name":name,"arguments":args.to_string()}
    }]},"finish_reason":"tool_calls"}]}))
}

fn answer(text: &str) -> String {
    test_server::json(json!({"choices":[{"message":{"content":text},"finish_reason":"stop"}]}))
}

async fn finish(mut job: Job, allow: bool) -> Result<(Turn, Vec<String>)> {
    timeout(Duration::from_secs(25), async {
        let mut reviews = vec![];
        loop {
            match job.next().await {
                Update::Review(review) => {
                    reviews.push(review.label);
                    review.answer.send(allow).unwrap();
                }
                Update::Finished(result) => {
                    result?;
                    return Ok((job.into_turn(), reviews));
                }
                _ => (),
            }
        }
    })
    .await?
}

#[tokio::test]
async fn delegates_with_isolated_history_and_returns_only_the_report() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fs::write(dir.path().join("sample.txt"), "private tool data")?;
    let (base, requests) = test_server::serve(vec![
        call(
            "subagent",
            json!({"agent":"explore","prompt":"Find sample"}),
        ),
        call("read", json!({"filePath":"sample.txt"})),
        call("write", json!({"filePath":"bad","content":"no"})),
        answer("child report"),
        answer("parent report"),
    ]);
    let agent = setup(dir.path(), &base, json!({}))?;
    let mut session = Session::default();
    let mut earlier = Turn::new("parent history".into());
    earlier.push_text("old answer");
    session.finish(earlier);
    let (turn, reviews) = finish(
        agent.start(&session, "parent question".into(), vec![]),
        false,
    )
    .await?;
    assert!(reviews.is_empty());
    let saved = serde_json::to_string(&turn)?;
    assert!(saved.contains("parent report") && !saved.contains("child report"));
    assert!(!dir.path().join("bad").exists());
    let req: Vec<_> = requests.try_iter().map(|(_, body)| body).collect();
    assert!(req[0]["tools"].to_string().contains("subagent"));
    assert_eq!(req[1]["tools"].as_array().unwrap().len(), 3);
    assert_eq!(req[1]["messages"].as_array().unwrap().len(), 2);
    assert_eq!(req[1]["messages"][1]["content"], "Find sample");
    assert!(req[2].to_string().contains("private tool data"));
    assert!(req[3].to_string().contains("Plan mode is read-only"));
    let parent = req[4].to_string();
    assert!(parent.contains("child report") && parent.contains("parent history"));
    assert!(!parent.contains("private tool data"));
    Ok(())
}

#[tokio::test]
async fn writable_subagent_needs_review_and_cannot_delegate() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (base, requests) = test_server::serve(vec![
        call("subagent", json!({"agent":"explore","prompt":"nested"})),
        call(
            "write",
            json!({"filePath":"output.txt","content":"approved"}),
        ),
        answer("done"),
    ]);
    let agent = setup(dir.path(), &base, json!({}))?;
    let job = agent.action(
        "build".into(),
        Function {
            name: "subagent".into(),
            arguments: json!({"agent":"build","prompt":"create output"}).to_string(),
        },
    );
    let (_, reviews) = finish(job, true).await?;
    assert_eq!(reviews.len(), 1);
    assert!(reviews[0].contains("build") && reviews[0].contains("output.txt"));
    assert_eq!(
        fs::read_to_string(dir.path().join("output.txt"))?,
        "approved"
    );
    let req: Vec<_> = requests.try_iter().map(|(_, body)| body).collect();
    assert_eq!(req[0]["tools"].as_array().unwrap().len(), 8);
    assert!(req[0]["tools"].to_string().contains("web_search"));
    assert!(req[0]["tools"].to_string().contains("browser"));
    assert!(req[1].to_string().contains("cannot delegate"));
    Ok(())
}

#[tokio::test]
async fn background_agent_survives_foreground_turn_and_reports_to_task_output() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (base, requests) = test_server::serve(vec![answer("tested report")]);
    let agent = setup(
        dir.path(),
        &base,
        json!({"agents":{"qa":{"description":"QA","prompt":"Assess coverage"}}}),
    )?;
    let action = |name| {
        agent.action(
            "run".into(),
            Function {
                name: "subagent".into(),
                arguments: json!({"agent":name,"prompt":"inspect","background":true}).to_string(),
            },
        )
    };
    assert!(finish(action("build"), false).await.is_err());
    let (turn, _) = finish(action("qa"), false).await?;
    assert!(serde_json::to_string(&turn)?.contains("Started task #1"));
    let tasks = agent.tasks.as_ref().unwrap();
    let report = tasks.wait(1, 10).await?;
    assert!(
        report.contains("completed") && report.contains("tested report"),
        "{report}"
    );
    assert!(
        requests
            .try_recv()?
            .1
            .to_string()
            .contains("Assess coverage")
    );
    Ok(())
}

#[tokio::test]
async fn plan_blocks_forged_extension_calls_and_never_launches_configured_commands() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (base, requests) = test_server::serve(vec![
        call("subagent", json!({"agent":"build","prompt":"do it"})),
        call("mcp__docs__find", json!({})),
        call("shell", json!({"command":"echo denied","background":true})),
        call("web_search", json!({"query":"Rust documentation"})),
        call(
            "browser",
            json!({"action":"open","url":"https://example.com"}),
        ),
        answer("done"),
    ]);
    let mut agent = setup(
        dir.path(),
        &base,
        json!({
            "mcpServers":{"docs":{"command":"missing"}},
            "hooks":{"UserPromptSubmit":[{"command":"echo bad > unsafe"}],"PreToolUse":[{"command":"echo bad > unsafe"}]}
        }),
    )?;
    agent.mode = Mode::Plan;
    let (turn, reviews) = finish(
        agent.start(&Session::default(), "test".into(), vec![]),
        true,
    )
    .await?;
    assert!(reviews.is_empty());
    assert!(!dir.path().join("unsafe").exists());
    assert!(!serde_json::to_string(&turn)?.contains("Discover MCP"));
    assert_eq!(agent.tasks.unwrap().running(), 0);
    for (index, (_, body)) in requests.try_iter().enumerate() {
        assert_eq!(body["tools"].as_array().unwrap().len(), 4);
        assert!(body["tools"].to_string().contains("ask_user"));
        assert_eq!(
            body.to_string().matches("Plan mode is read-only").count(),
            1 + index
        );
    }
    Ok(())
}

#[tokio::test]
async fn build_exposes_browser_and_returns_declines_to_the_provider() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (base, requests) = test_server::serve(vec![
        call(
            "browser",
            json!({"action":"open","url":"https://example.com"}),
        ),
        answer("stopped"),
    ]);
    let agent = setup(dir.path(), &base, json!({}))?;
    let (turn, reviews) = finish(
        agent.start(&Session::default(), "check the site".into(), vec![]),
        false,
    )
    .await?;
    assert_eq!(reviews, ["Open web page"]);
    let first = requests.try_recv()?.1;
    let schema = first["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["function"]["name"] == "browser")
        .context("Missing browser schema")?;
    assert_eq!(
        schema["function"]["parameters"]["required"],
        json!(["action"])
    );
    assert!(
        requests.try_recv()?.1["messages"]
            .to_string()
            .contains("User declined")
    );
    assert!(!serde_json::to_string(&turn)?.contains("example.com"));
    Ok(())
}

#[tokio::test]
async fn web_search_requires_review_and_keeps_queries_out_of_tool_summaries() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (base, requests) = test_server::serve(vec![
        call(
            "web_search",
            json!({"query":"Vec capacity", "numResults":3, "objective":"Prefer Rust docs"}),
        ),
        answer("stopped"),
    ]);
    let agent = setup(dir.path(), &base, json!({}))?;
    let mut job = agent.start(&Session::default(), "search".into(), vec![]);
    assert!(matches!(job.next().await, Update::Working(_)));
    let Update::Review(review) = job.next().await else {
        panic!("Missing web search approval");
    };
    for field in [
        "https://mcp.exa.ai/mcp",
        "Vec capacity",
        "Prefer Rust docs",
        "\"numResults\": 3",
    ] {
        assert!(review.preview.contains(field), "{}", review.preview);
    }
    review.answer.send(false).unwrap();
    let (turn, reviews) = finish(job, false).await?;
    assert!(reviews.is_empty());
    assert!(!serde_json::to_string(&turn)?.contains("Vec capacity"));
    let first = requests.try_recv()?.1;
    let tool = first["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["function"]["name"] == "web_search")
        .context("Missing search schema")?;
    assert_eq!(tool["function"]["parameters"]["required"], json!(["query"]));
    assert!(
        requests.try_recv()?.1["messages"]
            .to_string()
            .contains("User declined")
    );
    Ok(())
}

#[tokio::test]
async fn hooks_receive_json_and_can_veto_a_tool_before_review() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fs::write(dir.path().join("sample.txt"), "sample data")?;
    #[cfg(windows)]
    let record = "$data = [Console]::In.ReadToEnd(); [IO.File]::AppendAllText((Join-Path (Get-Location) 'events.txt'), $data)";
    #[cfg(unix)]
    let record = "/bin/cat >> events.txt";
    let (base, requests) = test_server::serve(vec![
        call("write", json!({"filePath":"denied","content":"no"})),
        call("read", json!({"filePath":"sample.txt"})),
        answer("summary"),
    ]);
    let agent = setup(
        dir.path(),
        &base,
        json!({"hooks":{
            "UserPromptSubmit":[{"command":record}],
            "PreToolUse":[{"matcher":"{write,edit}","command":"exit 7"}],
            "PostToolUse":[{"matcher":"read","command":record}],
            "Stop":[{"command":record}]
        }}),
    )?;
    let (_, reviews) = finish(
        agent.start(&Session::default(), "read it".into(), vec![]),
        true,
    )
    .await?;
    assert!(reviews.is_empty());
    assert!(!dir.path().join("denied").exists());
    let data = fs::read_to_string(dir.path().join("events.txt"))?;
    let events = data
        .lines()
        .map(serde_json::from_str)
        .collect::<serde_json::Result<Vec<Value>>>()?;
    assert_eq!(events.len(), 3);
    assert_eq!(events[0]["prompt"], "read it");
    assert_eq!(events[1]["hook_event_name"], "PostToolUse");
    assert_eq!(events[1]["tool_input"]["filePath"], "sample.txt");
    assert!(
        events[1]["tool_response"]
            .as_str()
            .unwrap()
            .contains("sample data")
    );
    assert_eq!(events[2]["answer"], "summary");
    assert!(
        requests
            .try_iter()
            .nth(1)
            .unwrap()
            .1
            .to_string()
            .contains("PreToolUse hook failed")
    );
    Ok(())
}

#[tokio::test]
async fn build_can_launch_and_retrieve_a_background_command_via_tool_calls() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (base, requests) = test_server::serve(vec![
        call(
            "shell",
            json!({"command":"echo launched","background":true}),
        ),
        call("task_list", json!({})),
        call("task_output", json!({"id":1,"waitSeconds":10})),
        answer("verified"),
    ]);
    let agent = setup(dir.path(), &base, json!({}))?;
    let (turn, reviews) = finish(
        agent.start(&Session::default(), "test".into(), vec![]),
        true,
    )
    .await?;
    assert_eq!(reviews.len(), 1);
    let requests: Vec<_> = requests.try_iter().map(|(_, body)| body).collect();
    let last = |index: usize| {
        requests[index]["messages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["content"]
            .as_str()
            .unwrap()
    };
    assert!(last(1).contains("Started task #1"));
    assert!(last(2).contains("echo launched"));
    assert!(last(3).contains("completed") && last(3).matches("launched").count() >= 2);
    assert!(!serde_json::to_string(&turn)?.contains("launched"));
    Ok(())
}

#[tokio::test]
async fn build_publishes_mcp_schema_and_relays_only_approved_results() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (url, server_requests) = test_server::serve(vec![
        test_server::json(
            json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}}}}),
        ),
        "202 Accepted\r\nConnection: close\r\n\r\n".into(),
        test_server::json(
            json!({"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"lookup","inputSchema":{"type":"object"}}]}}),
        ),
        test_server::json(
            json!({"jsonrpc":"2.0","id":3,"result":{"content":[{"type":"text","text":"useful fact"}]}}),
        ),
    ]);
    let (base, requests) = test_server::serve(vec![
        call("mcp__docs__lookup", json!({"q":"api"})),
        answer("verified"),
    ]);
    let agent = setup(
        dir.path(),
        &base,
        json!({"mcpServers":{"docs":{"url":url}}}),
    )?;
    let (turn, reviews) = finish(
        agent.start(&Session::default(), "test".into(), vec![]),
        true,
    )
    .await?;
    assert_eq!(reviews, ["MCP docs / lookup"]);
    assert_eq!(
        server_requests.try_iter().last().unwrap().1["params"]["arguments"]["q"],
        "api"
    );
    let request = requests.try_recv()?.1;
    assert!(request["tools"].to_string().contains("mcp__docs__lookup"));
    assert!(!request.to_string().contains(&url));
    assert!(
        requests.try_recv()?.1["messages"]
            .to_string()
            .contains("useful fact")
    );
    assert!(!serde_json::to_string(&turn)?.contains("useful fact"));
    Ok(())
}
