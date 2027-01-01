use super::*;
use crate::test_server;
use tokio::sync::mpsc;

fn initialize() -> Value {
    json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"mock","version":"1"}}})
}

fn tool(name: &str) -> Value {
    json!({"name":name,"description":"Test tool","inputSchema":{"type":"object","properties":{"q":{"type":"string"}}}})
}

async fn reviewed(mcp: &mut Mcp, name: &str, yes: bool) -> Result<String> {
    let (tx, mut rx) = mpsc::channel(8);
    let args = json!({"q":"test input"});
    let (result, ()) = tokio::join!(mcp.call(name, &args, &tx), async {
        assert!(matches!(rx.recv().await, Some(Update::Working(_))));
        let Some(Update::Review(review)) = rx.recv().await else {
            panic!("Missing MCP review")
        };
        assert!(review.preview.contains("test input"));
        assert!(review.preview.contains("docs / find.text"));
        review.answer.send(yes).unwrap();
    });
    result
}

#[tokio::test]
async fn http_negotiates_pages_streams_and_closes_without_sending_declined_calls() -> Result<()> {
    let root = tempfile::tempdir()?;
    let first =
        json!({"jsonrpc":"2.0","id":2,"result":{"tools":[tool("find.text")],"nextCursor":"page2"}});
    let second = json!({"jsonrpc":"2.0","id":3,"result":{"tools":[tool("find_text")]}});
    let result = json!({"jsonrpc":"2.0","id":4,"result":{"content":[{"type":"text","text":"found it"}],"structuredContent":{"count":1}}});
    let (url, requests) = test_server::serve(vec![
        format!(
            "200 OK\r\nMcp-Session-Id: local-session\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{}",
            initialize()
        ),
        "202 Accepted\r\nConnection: close\r\n\r\n".into(),
        test_server::json(first),
        test_server::json(second),
        format!(
            "200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}}\n\ndata: {result}\n\n"
        ),
        "204 No Content\r\nConnection: close\r\n\r\n".into(),
    ]);
    let server: Server = serde_json::from_value(json!({"url":url}))?;
    server.validate()?;
    let mut mcp = Mcp::default();
    let mut schemas = vec![];
    let names = mcp.add(root.path(), "docs", &server, &mut schemas).await?;
    assert_eq!(names.len(), 2);
    assert_ne!(names[0], names[1]);
    assert_eq!(schemas[0]["function"]["name"], "mcp__docs__find_text");
    assert_eq!(
        schemas[0]["function"]["parameters"],
        tool("find.text")["inputSchema"]
    );
    assert!(reviewed(&mut mcp, &names[0], false).await.is_err());
    let output = reviewed(&mut mcp, &names[0], true).await?;
    assert!(output.contains("found it") && output.contains("count"));
    mcp.close().await;
    let requests: Vec<_> = requests.try_iter().collect();
    assert_eq!(requests.len(), 6);
    assert_eq!(requests[0].1["method"], "initialize");
    assert_eq!(requests[1].1["method"], "notifications/initialized");
    assert!(requests[1].1.get("id").is_none());
    for (headers, _) in &requests[1..] {
        let headers = headers.to_lowercase();
        assert!(headers.contains("mcp-session-id: local-session"));
        assert!(headers.contains("mcp-protocol-version: 2025-06-18"));
        assert!(!headers.contains("authorization:"));
    }
    assert_eq!(requests[3].1["params"]["cursor"], "page2");
    assert_eq!(requests[4].1["method"], "tools/call");
    assert_eq!(
        requests[4].1["params"],
        json!({"name":"find.text","arguments":{"q":"test input"}})
    );
    assert!(requests[5].0.starts_with("DELETE "));
    Ok(())
}

#[tokio::test]
async fn stdio_handles_ping_and_reports_tool_errors() -> Result<()> {
    let root = tempfile::tempdir()?;
    let init = initialize();
    let ping = json!({"jsonrpc":"2.0","method":"ping","id":"server-ping"});
    let list = json!({"jsonrpc":"2.0","id":2,"result":{"tools":[tool("find.text")]}});
    let result = json!({"jsonrpc":"2.0","id":3,"result":{"isError":true,"content":[{"type":"text","text":"no match"}]}});
    #[cfg(windows)]
    let server = json!({
        "command":"powershell.exe",
        "args":["-NoProfile","-NonInteractive","-Command",format!(
            "$null=[Console]::ReadLine(); '{init}'; $null=[Console]::ReadLine(); $null=[Console]::ReadLine(); '{ping}'; if ([Console]::ReadLine() -notmatch 'server-ping') {{exit 1}}; '{list}'; $null=[Console]::ReadLine(); '{result}'"
        )]
    });
    #[cfg(unix)]
    let server = json!({
        "command":"/bin/sh",
        "args":["-c",format!(
            "read -r line; echo '{init}'; read -r line; read -r line; echo '{ping}'; read -r line; case $line in *server-ping*) echo '{list}';; *) exit 1;; esac; read -r line; echo '{result}'"
        )]
    });
    let server: Server = serde_json::from_value(server)?;
    let mut mcp = Mcp::default();
    let names = mcp.add(root.path(), "docs", &server, &mut vec![]).await?;
    let error = reviewed(&mut mcp, &names[0], true).await.unwrap_err();
    assert!(error.to_string().contains("no match"), "{error}");
    mcp.close().await;
    Ok(())
}

#[tokio::test]
async fn invalid_catalog_is_discarded_without_disabling_builtins() -> Result<()> {
    let root = tempfile::tempdir()?;
    let page = json!({"jsonrpc":"2.0","id":2,"result":{"tools":[tool("ok"),tool("bad name")]}});
    let (url, _requests) = test_server::serve(vec![
        test_server::json(initialize()),
        "202 Accepted\r\nConnection: close\r\n\r\n".into(),
        test_server::json(page),
    ]);
    let servers = serde_json::from_value(json!({"bad":{"url":url}}))?;
    let mut mcp = Mcp::default();
    let mut schemas = vec![json!("builtin")];
    let (tx, mut rx) = mpsc::channel(2);
    mcp.connect(root.path(), &servers, &mut schemas, &tx)
        .await?;
    assert_eq!(schemas, vec![json!("builtin")]);
    assert!(mcp.routes.is_empty());
    assert!(matches!(rx.recv().await, Some(Update::Working(_))));
    assert!(matches!(
        rx.recv().await,
        Some(Update::Tool { success: false, .. })
    ));
    Ok(())
}
