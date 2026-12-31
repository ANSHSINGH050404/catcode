use std::{collections::BTreeMap, env, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use eventsource_stream::Eventsource;
use futures_util::StreamExt;
use reqwest::{Client, Url, redirect};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::mpsc::Sender;

use crate::agent::Update;

const OPENAI: &str = "https://api.openai.com/v1";
const MAX_RESPONSE: usize = 8 * 1024 * 1024;

#[derive(Clone)]
pub struct Provider {
    client: Client,
    endpoint: Url,
    key: Option<String>,
    pub model: String,
}

fn setting(name: &str) -> Option<String> {
    env::var(name)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

impl Provider {
    pub fn new(model: Option<String>) -> Result<Self> {
        let custom = setting("CAT_BASE_URL");
        // Never forward an ambient OpenAI key to a separate CAT_BASE_URL.
        let key = setting("CAT_API_KEY").or_else(|| {
            if custom.is_some() {
                None
            } else {
                setting("OPENAI_API_KEY")
            }
        });
        let base = custom
            .or_else(|| setting("OPENAI_BASE_URL"))
            .unwrap_or_else(|| OPENAI.into());
        let endpoint = Url::parse(&format!("{}/chat/completions", base.trim_end_matches('/')))
            .context("Expected a base URL such as http://localhost:11434/v1")?;
        ensure!(
            matches!(endpoint.scheme(), "http" | "https")
                && endpoint.has_host()
                && endpoint.username().is_empty()
                && endpoint.password().is_none()
                && endpoint.query().is_none()
                && endpoint.fragment().is_none(),
            "Use an HTTP(S) base URL without credentials, query or fragment"
        );
        let client = Client::builder()
            .redirect(redirect::Policy::none())
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(120))
            .timeout(Duration::from_secs(600))
            .user_agent(concat!("cat/", env!("CARGO_PKG_VERSION")))
            .build()?;
        let model = model
            .or_else(|| setting("CAT_MODEL"))
            .unwrap_or_else(|| "gpt-4o-mini".into());
        ensure!(!model.trim().is_empty(), "A model name is required");
        Ok(Self {
            client,
            endpoint,
            key,
            model,
        })
    }

    pub fn host(&self) -> &str {
        self.endpoint.host_str().unwrap_or_default()
    }

    pub fn ready(&self) -> bool {
        self.key.is_some() || self.host() != "api.openai.com"
    }

    fn checked(&self, packet: Value) -> Result<Value> {
        if let Some(error) = packet.get("error").filter(|e| !e.is_null()) {
            let message = error["message"]
                .as_str()
                .or_else(|| error.as_str())
                .unwrap_or("Check your model, credentials and base URL.");
            let message = match &self.key {
                Some(key) => message.replace(key, "[redacted]"),
                None => message.to_owned(),
            };
            bail!(
                "Model error: {}",
                message.chars().take(400).collect::<String>()
            );
        }
        Ok(packet)
    }

    pub async fn reply(
        &self,
        messages: &[Value],
        tools: &[Value],
        tx: &Sender<Update>,
    ) -> Result<Reply> {
        ensure!(
            self.ready(),
            "Set OPENAI_API_KEY, or set CAT_BASE_URL and CAT_MODEL for a local endpoint."
        );
        let mut body = json!({"model": self.model, "messages": messages, "stream": true});
        if !tools.is_empty() {
            body["tools"] = json!(tools);
        }
        let mut request = self.client.post(self.endpoint.clone()).json(&body);
        if let Some(key) = &self.key {
            request = request.bearer_auth(key);
        }
        let mut response = request
            .send()
            .await
            .context("Could not reach the model endpoint")?;
        let status = response.status();
        let is_json = response
            .headers()
            .get("content-type")
            .and_then(|s| s.to_str().ok())
            .is_some_and(|s| s.contains("application/json"));
        let mut reply = Reply::default();

        if !status.is_success() || is_json {
            // Some compatible servers return a single JSON message even when streaming is requested.
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await? {
                ensure!(
                    bytes.len() + chunk.len() <= MAX_RESPONSE,
                    "Provider response too large"
                );
                bytes.extend_from_slice(&chunk);
            }
            let value = serde_json::from_slice::<Value>(&bytes)
                .context("Invalid JSON from provider")
                .and_then(|v| self.checked(v));
            if !status.is_success() {
                let message = value
                    .err()
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "Check your model, credentials and base URL.".into());
                bail!("Provider returned {status} • {message}");
            }
            reply.push(value?, tx).await?;
        } else {
            let mut size = 0;
            let mut stream = response
                .bytes_stream()
                .map(|chunk| -> Result<_> {
                    let chunk = chunk?;
                    size += chunk.len();
                    ensure!(size <= MAX_RESPONSE, "Provider response too large");
                    Ok(chunk)
                })
                .eventsource();
            let mut done = false;
            while let Some(event) = stream.next().await {
                let event = event.map_err(|e| anyhow::anyhow!("Stream error: {e}"))?;
                let data = event.data.trim();
                if data == "[DONE]" {
                    done = true;
                    break;
                }
                if !data.is_empty() {
                    let packet =
                        serde_json::from_str(data).context("Invalid streaming response")?;
                    reply.push(self.checked(packet)?, tx).await?;
                }
            }
            ensure!(done || reply.finished, "Stream ended before completion");
        }
        reply.validate()?;
        Ok(reply)
    }
}

#[derive(Default, Debug, Serialize)]
pub struct Function {
    pub name: String,
    pub arguments: String,
}

#[derive(Default, Debug)]
pub struct Call {
    pub id: String,
    pub function: Function,
}

#[derive(Default, Debug)]
pub struct Reply {
    pub text: String,
    pub calls: BTreeMap<usize, Call>,
    finished: bool,
}

impl Reply {
    async fn push(&mut self, packet: Value, tx: &Sender<Update>) -> Result<()> {
        let Some(choice) = packet["choices"].get(0) else {
            // Usage-only packets have an empty choices array.
            return Ok(());
        };
        if let Some(reason) = choice["finish_reason"].as_str() {
            ensure!(
                matches!(reason, "stop" | "tool_calls"),
                "Incomplete answer ({reason})"
            );
            self.finished = true;
        }
        let data = choice.get("delta").unwrap_or(&choice["message"]);
        if let Some(text) = data["content"].as_str().filter(|t| !t.is_empty()) {
            self.text.push_str(text);
            tx.send(Update::Text(text.into()))
                .await
                .context("Request cancelled")?;
        }
        if let Some(calls) = data["tool_calls"].as_array() {
            for (i, item) in calls.iter().enumerate() {
                let index = item["index"].as_u64().map_or(i, |v| v as usize);
                ensure!(index < 16, "Too many tools in a single reply");
                let call = self.calls.entry(index).or_default();
                if let Some(id) = item["id"].as_str().filter(|s| !s.is_empty()) {
                    ensure!(
                        call.id.is_empty() || call.id == id,
                        "Conflicting tool call IDs"
                    );
                    call.id = id.to_owned();
                }
                let function = &item["function"];
                if let Some(name) = function["name"].as_str() {
                    call.function.name.push_str(name);
                }
                if let Some(args) = function.get("arguments") {
                    match args {
                        Value::String(s) => call.function.arguments.push_str(s),
                        Value::Object(_) => call.function.arguments.push_str(&args.to_string()),
                        Value::Null => (),
                        _ => bail!("Invalid tool arguments"),
                    }
                }
            }
        }
        Ok(())
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            !self.text.trim().is_empty() || !self.calls.is_empty(),
            "Model returned an empty response"
        );
        let mut ids = std::collections::HashSet::new();
        for call in self.calls.values() {
            ensure!(
                !call.id.is_empty() && !call.function.name.is_empty(),
                "Incomplete tool call"
            );
            ensure!(ids.insert(&call.id), "Duplicate tool call ID");
        }
        Ok(())
    }

    pub fn message(&self) -> Value {
        let calls: Vec<_> = self
            .calls
            .values()
            .map(|call| json!({"id":call.id, "type":"function", "function":call.function}))
            .collect();
        json!({"role":"assistant","content":self.text,"tool_calls":calls})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reassembles_interleaved_calls_by_index_and_streams_text() -> Result<()> {
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        let mut reply = Reply::default();
        for delta in [
            json!({"content":"猫", "tool_calls":[
                {"index":1,"id":"b","function":{"name":"glob","arguments":"{"}},
                {"index":0,"id":"a","function":{"name":"read","arguments":"{\"filePath\":"}}
            ]}),
            json!({"tool_calls":[
                {"index":0,"function":{"arguments":"\"lib.rs\"}"}},
                {"index":1,"function":{"arguments":"\"pattern\":\"*.rs\"}"}}
            ]}),
        ] {
            reply
                .push(json!({"choices":[{"delta":delta}]}), &tx)
                .await?;
        }
        reply.validate()?;
        assert!(matches!(rx.recv().await, Some(Update::Text(s)) if s == "猫"));
        assert_eq!(reply.message()["tool_calls"][0]["id"], "a");
        assert_eq!(
            reply.calls[&0].function.arguments,
            r#"{"filePath":"lib.rs"}"#
        );
        assert_eq!(reply.calls[&1].function.arguments, r#"{"pattern":"*.rs"}"#);
        Ok(())
    }

    #[tokio::test]
    async fn rejects_truncated_or_duplicate_calls() {
        let (tx, _rx) = tokio::sync::mpsc::channel(2);
        let mut reply = Reply::default();
        assert!(
            reply
                .push(json!({"choices":[{"finish_reason":"length"}]}), &tx)
                .await
                .is_err()
        );
        for i in 0..2 {
            let call = Call {
                id: "same".into(),
                function: Function {
                    name: "write".into(),
                    ..Default::default()
                },
            };
            reply.calls.insert(i, call);
        }
        assert!(reply.validate().is_err());
    }
}
