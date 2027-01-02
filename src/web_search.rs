//! Built-in web search. The endpoint is fixed and the only search inputs
//! sent to it are the arguments displayed in the approval dialog.

use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{sync::mpsc::Sender, time::timeout};

use crate::{agent::Update, mcp, tools::approve};

const ENDPOINT: &str = "https://mcp.exa.ai/mcp";
const DEFAULT_RESULTS: u8 = 5;
const MAX_RESULTS: u8 = 10;
const MAX_CHARS: usize = 1024;
const DEFAULT_OBJECTIVE: &str = "Find sources that directly answer the query. Prefer primary sources and official documentation.";

pub fn properties() -> Value {
    json!({
        "query":{"type":"string","minLength":1,"maxLength":MAX_CHARS,"description":"Public search query."},
        "objective":{"type":"string","minLength":1,"maxLength":MAX_CHARS,"description":"Optional guidance on which sources and facts to prioritize."},
        "numResults":{"type":"integer","minimum":1,"maximum":MAX_RESULTS,"description":format!("Number of results to request. Defaults to {DEFAULT_RESULTS}.")}
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Search {
    query: String,
    objective: Option<String>,
    num_results: Option<u8>,
}

impl Search {
    fn arguments(&self) -> Result<Value> {
        let query = self.query.trim();
        let objective = self
            .objective
            .as_deref()
            .unwrap_or(DEFAULT_OBJECTIVE)
            .trim();
        for (name, text) in [("query", query), ("objective", objective)] {
            ensure!(
                (1..=MAX_CHARS).contains(&text.chars().count())
                    && crate::display_text(text) == text,
                "Search {name} must contain 1 to {MAX_CHARS} printable characters"
            );
        }
        let count = self.num_results.unwrap_or(DEFAULT_RESULTS);
        ensure!(
            (1..=MAX_RESULTS).contains(&count),
            "numResults must be 1 to {MAX_RESULTS}"
        );
        Ok(json!({"query":query, "objective":objective, "numResults":count}))
    }

    pub async fn run(&self, tx: &Sender<Update>, label: &str) -> Result<String> {
        let args = self.arguments()?;
        let preview = format!(
            "Send this search to Exa ({ENDPOINT})?\n\n{}\n\nThe model will receive the search results.",
            serde_json::to_string_pretty(&args)?
        );
        approve(tx, label, preview).await?;
        search(ENDPOINT, &args).await
    }
}

async fn search(endpoint: &str, args: &Value) -> Result<String> {
    let output = timeout(
        Duration::from_secs(25),
        mcp::stateless_call(endpoint, "web_search_exa", args),
    )
    .await
    .context("Web search timed out after 25 seconds")?
    .context("Exa web search failed")?;
    if output.trim().is_empty() {
        return Ok("No search results found.".into());
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_server;

    #[test]
    fn validates_input_and_rejects_endpoint_overrides() {
        for value in [
            json!({"query":"  "}),
            json!({"query":"a".repeat(MAX_CHARS + 1)}),
            json!({"query":"a\u{202e}b"}),
            json!({"query":"rust", "objective":""}),
            json!({"query":"rust", "numResults":0}),
            json!({"query":"rust", "numResults":11}),
            json!({"query":"rust", "url":"https://example.org"}),
        ] {
            assert!(
                serde_json::from_value::<Search>(value)
                    .map_or(true, |input| input.arguments().is_err())
            );
        }
    }

    #[tokio::test]
    async fn sends_only_search_arguments_and_reads_streamed_sources() -> Result<()> {
        let content = "Rust docs\nhttps://doc.rust-lang.org/\nStandard library";
        let reply =
            json!({"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":content}]}});
        let (url, requests) = test_server::serve(vec![format!(
            "200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\nevent: message\ndata: {reply}\n\n"
        )]);
        let input: Search = serde_json::from_value(json!({"query":"  Rust 猫  "}))?;
        let args = input.arguments()?;
        assert_eq!(search(&url, &args).await?, content);
        let (headers, body) = requests.try_recv()?;
        assert!(!headers.to_lowercase().contains("authorization:"));
        assert_eq!(body["method"], "tools/call");
        assert_eq!(
            body["params"],
            json!({"name":"web_search_exa","arguments":{
                "query":"Rust 猫","objective":DEFAULT_OBJECTIVE,"numResults":5
            }})
        );
        Ok(())
    }

    #[tokio::test]
    async fn distinguishes_empty_results_from_errors() -> Result<()> {
        let response =
            |result: Value| test_server::json(json!({"jsonrpc":"2.0","id":1,"result":result}));
        let (url, _requests) = test_server::serve(vec![
            response(json!({"content":[]})),
            response(
                json!({"isError":true,"content":[{"type":"text","text":"Rate limit exceeded"}]}),
            ),
        ]);
        let args = json!({"query":"test","numResults":2,"objective":"find sources"});
        assert_eq!(search(&url, &args).await?, "No search results found.");
        let error = search(&url, &args).await.unwrap_err();
        assert!(format!("{error:#}").contains("Rate limit exceeded"));
        Ok(())
    }

    #[tokio::test]
    #[ignore = "sends a public documentation query to Exa"]
    async fn live_web_search() -> Result<()> {
        let input: Search = serde_json::from_value(json!({
            "query":"Rust Vec standard library documentation",
            "numResults":2,
        }))?;
        let results = search(ENDPOINT, &input.arguments()?).await?;
        assert!(
            results.contains("https://") && results.contains("Vec"),
            "Missing search links or excerpts"
        );
        Ok(())
    }
}
