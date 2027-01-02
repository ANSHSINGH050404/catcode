use super::*;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::mpsc,
};

async fn reviewed(browser: &mut Browser, args: Value, yes: bool) -> (Result<String>, String) {
    let (tx, mut rx) = mpsc::channel(4);
    let (result, preview) = tokio::join!(browser.call(&args, &tx), async {
        assert!(matches!(rx.recv().await, Some(Update::Working(_))));
        let Some(Update::Review(review)) = rx.recv().await else {
            panic!("Missing browser review")
        };
        review.answer.send(yes).unwrap();
        review.preview
    });
    (
        result.with_context(|| format!("Browser request: {args}")),
        preview,
    )
}

#[tokio::test]
async fn invalid_requests_and_declines_never_launch_a_browser() {
    let mut browser = Browser::default();
    let (tx, mut rx) = mpsc::channel(4);
    for args in [
        json!({"action":"open","url":"file:///etc/passwd"}),
        json!({"action":"open","url":"javascript:alert(1)"}),
        json!({"action":"open","url":"https://user:secret@example.com/"}),
        json!({"action":"open","url":"https://example.com","script":"run()"}),
        json!({"action":"snapshot"}),
        json!({"action":"click","element":1}),
        json!({"action":"press","element":1,"key":"F12"}),
    ] {
        assert!(browser.call(&args, &tx).await.is_err());
    }
    assert!(rx.try_recv().is_err());
    let (result, preview) = reviewed(
        &mut browser,
        json!({"action":"open","url":"https://EXAMPLE.com"}),
        false,
    )
    .await;
    assert!(preview.contains("https://example.com/"));
    assert!(format!("{:#}", result.unwrap_err()).contains("declined"));
    assert!(browser.tab.is_none());
}

// Browsers can preconnect, close idle connections and request extra resources
// such as favicons. Respond by path, independently of connection order.
async fn local_app() -> Result<String> {
    const HOME: &str = r#"<title>Browser test</title>
            <input aria-label="Search" onkeydown="if(event.key==='Enter') result.innerText='Entered'">
            <input type=password value="never reveal"><input type=file>
            <a href="https://user:secret@example.com/">Private link</a>
            <a href="javascript:alert(1)">Script link</a>
            <button onclick="result.innerText=document.querySelector('input').value">Show</button>
            <a href="/more">Next</a><p id=result></p>
            <script>result.innerText='Rendered by JavaScript'</script>"#;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/", listener.local_addr()?);
    tokio::spawn(async move {
        while let Ok((conn, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut reader = BufReader::new(conn);
                let mut headers = String::new();
                while !headers.ends_with("\r\n\r\n") {
                    if reader.read_line(&mut headers).await? == 0 {
                        return Ok::<_, std::io::Error>(());
                    }
                }
                let body = match headers.split_whitespace().nth(1) {
                    Some("/") => HOME,
                    Some("/more") => {
                        tokio::time::sleep(Duration::from_millis(700)).await;
                        r#"<title>Second page</title><p>Navigation worked</p>
                        <button onclick="this.outerHTML='<button>New</button>'">Old</button>
                        <script>document.body.append("x".repeat(9000) + "The end")</script>"#
                    }
                    _ => "",
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nConnection: close\r\n\r\n<!doctype html>{body}"
                );
                reader.get_mut().write_all(response.as_bytes()).await
            });
        }
    });
    Ok(url)
}

#[tokio::test]
#[ignore = "requires a locally installed Chromium browser"]
async fn browse_local_app() -> Result<()> {
    let url = local_app().await?;
    let mut browser = Browser::default();
    let (result, _) = reviewed(&mut browser, json!({"action":"open","url":url}), true).await;
    let page = result?;
    assert!(page.contains("Rendered by JavaScript"), "{page}");
    assert!(
        page.contains("[1] text Search") && page.contains("[2] button Show"),
        "{page}"
    );
    assert!(
        !page.contains("never reveal") && !page.contains("secret") && !page.contains("alert(1)")
    );
    let text = "猫 ');location.reload();//";
    let (result, preview) = reviewed(
        &mut browser,
        json!({"action":"fill","element":1,"text":text}),
        true,
    )
    .await;
    assert!(preview.contains(&url) && preview.contains("Search") && preview.contains(text));
    result?;
    let (result, _) = reviewed(
        &mut browser,
        json!({"action":"press","element":1,"key":"Enter"}),
        true,
    )
    .await;
    assert!(result?.contains("Entered"));
    let (result, _) = reviewed(&mut browser, json!({"action":"click","element":2}), true).await;
    assert!(result?.contains(text));
    let (result, _) = reviewed(&mut browser, json!({"action":"snapshot"}), true).await;
    assert!(result?.contains("[3] a Next"));
    let (result, _) = reviewed(&mut browser, json!({"action":"click","element":3}), true).await;
    let page = result?;
    assert!(
        page.contains("Navigation worked") && page.contains("Second page"),
        "{page}"
    );
    assert!(page.contains(&format!("{url}more")));
    assert!(page.contains("snapshot page 2") && !page.contains("The end"));
    // Simulate the page replacing a button while the approval is pending.
    let click = json!({"action":"click","element":1});
    browser.tab.as_mut().unwrap().interact(&click).await?;
    let (result, preview) = reviewed(&mut browser, click, true).await;
    assert!(preview.contains("Old"));
    assert!(format!("{:#}", result.unwrap_err()).contains("control changed"));
    let (result, _) = reviewed(&mut browser, json!({"action":"snapshot","page":2}), true).await;
    assert!(result?.contains("The end"));
    browser.close().await;
    assert!(browser.tab.is_none());
    Ok(())
}
