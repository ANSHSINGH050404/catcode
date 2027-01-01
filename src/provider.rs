//! OpenAI-compatible model requests. [Provider] owns the connection settings
//! and fetches the model catalog. [Reply] assembles either a single JSON
//! response or streamed fragments into the same text and tool calls.

mod auth;
mod config;

use std::{
    collections::{BTreeMap, HashSet},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use eventsource_stream::Eventsource;
use futures_util::StreamExt;
use reqwest::{Client, RequestBuilder, Response, Url, redirect};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::mpsc::Sender;

use crate::agent::Update;

use auth::AuthStore;
use config::{Config, setting};
pub use config::{MAX_MODEL_BYTES, Service, valid_model};

const MAX_RESPONSE: usize = 8 * 1024 * 1024;

#[derive(Clone)]
pub struct Provider {
    client: Client,
    base: Url,
    key: Option<String>,
    auth: Option<AuthStore>,
    pub service: Service,
    pub model: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Model {
    pub id: String,
    pub name: Option<String>,
    /// `None` means the provider did not advertise tool support.
    pub tools: Option<bool>,
}

impl Model {
    fn from_value(value: &Value, service: Service) -> Option<Self> {
        let raw = value["id"]
            .as_str()
            .or_else(|| value["name"].as_str())
            .or_else(|| value.as_str())?;
        let id = if service == Service::Gemini {
            raw.strip_prefix("models/").unwrap_or(raw)
        } else {
            raw
        };
        if !valid_model(id) {
            return None;
        }

        let name = ["displayName", "display_name", "name"]
            .into_iter()
            .filter_map(|key| value[key].as_str().map(str::trim))
            .find(|&name| {
                !name.is_empty()
                    && name != raw
                    && name != id
                    && name.len() <= MAX_MODEL_BYTES
                    && !name.contains(char::is_control)
            })
            .map(str::to_owned);
        let tools = value["supported_parameters"]
            .as_array()
            .map(|supported| supported.iter().any(|p| p == "tools"));
        Some(Self {
            id: id.to_owned(),
            name,
            tools,
        })
    }
}

fn next_model_page(body: &Value) -> Result<Option<(&'static str, &str)>> {
    for (field, param) in [
        ("nextPageToken", "pageToken"),
        ("next_page_token", "page_token"),
        ("next_cursor", "cursor"),
    ] {
        if let Some(token) = body[field].as_str().filter(|s| !s.is_empty()) {
            return Ok(Some((param, token)));
        }
    }
    if body["has_more"] == true {
        let cursor = body["last_id"]
            .as_str()
            .or_else(|| body["data"].as_array()?.last()?["id"].as_str())
            .filter(|s| !s.is_empty())
            .context("Missing model list cursor")?;
        return Ok(Some(("after", cursor)));
    }
    Ok(None)
}

impl Provider {
    pub fn new(service: Option<Service>, model: Option<String>) -> Result<Self> {
        let auth = AuthStore::discover();
        let config = Config::load_with(service, model, setting, |service, base| {
            auth.as_ref().and_then(|auth| auth.get(service, base))
        })?;
        Self::from_config(config, auth)
    }

    fn from_config(config: Config, auth: Option<AuthStore>) -> Result<Self> {
        let client = Client::builder()
            .redirect(redirect::Policy::none())
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(120))
            .timeout(Duration::from_secs(600))
            .user_agent(concat!("cat/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self {
            client,
            base: config.base,
            key: config.key,
            auth,
            service: config.service,
            model: config.model,
        })
    }

    #[cfg(test)]
    pub(crate) fn for_test(service: Service, model: &str) -> Self {
        let base = match service {
            Service::Gemini => "https://generativelanguage.googleapis.com/v1beta/openai/",
            Service::OpenRouter => "https://openrouter.ai/api/v1/",
            _ => "https://api.openai.com/v1/",
        };
        Self {
            client: Client::new(),
            base: Url::parse(base).expect("valid test URL"),
            key: None,
            auth: None,
            service,
            model: model.to_owned(),
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test_with_auth(
        service: Service,
        model: &str,
        base: &str,
        dir: &std::path::Path,
    ) -> Self {
        let mut provider = Self::for_test(service, model);
        provider.base = Url::parse(base).expect("valid test URL");
        provider.auth = Some(AuthStore::at(dir));
        provider
    }

    pub fn host(&self) -> &str {
        self.base.host_str().unwrap_or_default()
    }

    pub fn ready(&self) -> bool {
        self.key.is_some()
            || match self.service {
                Service::Custom => true,
                Service::OpenAI => self.host() != "api.openai.com",
                Service::Gemini | Service::OpenRouter => false,
            }
    }

    pub fn set_key(&mut self, input: &str) -> Result<()> {
        let key = input.trim();
        ensure!(
            !key.is_empty() && key.bytes().all(|b| b.is_ascii_graphic()),
            "Enter a key without spaces"
        );
        self.key = Some(key.to_owned());
        Ok(())
    }

    pub fn save_key(&self) -> Result<()> {
        let key = self.key.as_deref().context("No API key to save")?;
        let auth = self
            .auth
            .as_ref()
            .context("No auth file location is available")?;
        auth.set(self.service, &self.base, key)
    }

    pub fn service_configured(&self, service: Service) -> bool {
        service.configured_with(setting, |service, base| {
            self.auth.as_ref()?.get(service, base)
        })
    }

    fn authenticated(&self, request: RequestBuilder) -> Result<RequestBuilder> {
        ensure!(
            self.ready(),
            "Set {} or use /connect in the TUI.",
            self.service.key_name()
        );
        Ok(match &self.key {
            Some(key) => request.bearer_auth(key),
            None => request,
        })
    }

    pub async fn models(&self) -> Result<Vec<Model>> {
        tokio::time::timeout(Duration::from_secs(60), self.list_model_pages())
            .await
            .context("Model listing timed out")?
    }

    async fn list_model_pages(&self) -> Result<Vec<Model>> {
        let endpoint = self.base.join(match self.service {
            Service::OpenRouter => "models/user?output_modalities=all",
            _ => "models",
        })?;
        let mut url = endpoint.clone();
        let mut seen = HashSet::new();
        let mut by_id: BTreeMap<String, Model> = BTreeMap::new();
        loop {
            let request = self.client.get(url).timeout(Duration::from_secs(15));
            let response = self.authenticated(request)?.send().await?;
            let body = self.json_response(response).await?;
            let data = body["data"]
                .as_array()
                .or_else(|| body["models"].as_array())
                .context("Missing model list")?;
            for model in data
                .iter()
                .filter_map(|value| Model::from_value(value, self.service))
            {
                by_id
                    .entry(model.id.clone())
                    .and_modify(|existing| {
                        existing.tools = merge_tools(existing.tools, model.tools);
                        if existing.name.is_none() {
                            existing.name.clone_from(&model.name);
                        }
                    })
                    .or_insert(model);
            }
            let Some((param, cursor)) = next_model_page(&body)? else {
                break;
            };
            ensure!(
                seen.insert((param, cursor.to_owned())),
                "Repeated model list cursor"
            );
            // Only send credentials to the configured endpoint, never to a URL from a page.
            url = endpoint.clone();
            url.query_pairs_mut().append_pair(param, cursor);
        }
        Ok(by_id.into_values().collect())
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

    async fn json_response(&self, mut response: Response) -> Result<Value> {
        let status = response.status();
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
        value
    }

    /// Send one round of the conversation. A foreground turn supplies `tx`
    /// for live text. Subagents collect the reply privately so their drafts
    /// stay out of the parent's transcript.
    pub async fn reply(
        &self,
        messages: &[Value],
        tools: &[Value],
        tx: Option<&Sender<Update>>,
    ) -> Result<Reply> {
        let mut body = json!({"model": self.model, "messages": messages, "stream": true});
        if !tools.is_empty() {
            body["tools"] = json!(tools);
        }
        let request = self
            .client
            .post(self.base.join("chat/completions")?)
            .json(&body);
        let response = self
            .authenticated(request)?
            .send()
            .await
            .context("Could not reach the model endpoint")?;
        let status = response.status();
        let is_json = response
            .headers()
            .get("content-type")
            .and_then(|s| s.to_str().ok())
            .and_then(|s| s.split(';').next())
            .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"));
        let mut reply = Reply::default();

        if !status.is_success() || is_json {
            // Some compatible servers return a single JSON message even when streaming is requested.
            reply.push(self.json_response(response).await?, tx).await?;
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
            ensure!(
                done || reply.finish_reason.is_some(),
                "Stream ended before completion"
            );
        }
        reply.validate()?;
        Ok(reply)
    }
}

fn merge_tools(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), _) | (_, Some(false)) => Some(false),
        (None, None) => None,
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
    extra_content: Value,
}

#[derive(Default, Debug)]
pub struct Reply {
    pub text: String,
    pub calls: BTreeMap<usize, Call>,
    // Opaque continuation data for the next tool round only. Keep it out of
    // the streamed transcript and saved session.
    extra_content: Value,
    reasoning_details: Vec<Value>,
    finish_reason: Option<String>,
    refusal: String,
}

impl Reply {
    // Multiple calls can arrive interleaved. Use the provider's index to
    // join each fragment to its own arguments across streaming packets.
    fn call_index(&self, item: &Value, position: usize) -> usize {
        if let Some(index) = item["index"].as_u64() {
            return usize::try_from(index).unwrap_or(usize::MAX);
        }
        // Gemini can send each call in its own delta with an ID but no index.
        if let Some(id) = item["id"].as_str().filter(|id| !id.is_empty()) {
            if let Some((index, _)) = self.calls.iter().find(|(_, c)| c.id == id) {
                return *index;
            }
            if self.calls.get(&position).is_some_and(|c| !c.id.is_empty()) {
                return self.calls.last_key_value().map_or(0, |(i, _)| i + 1);
            }
        }
        position
    }

    async fn push(&mut self, packet: Value, tx: Option<&Sender<Update>>) -> Result<()> {
        let Some(choice) = packet["choices"].get(0) else {
            // Usage-only packets have an empty choices array.
            return Ok(());
        };
        if let Some(reason) = choice["finish_reason"].as_str() {
            ensure!(
                matches!(reason, "stop" | "tool_calls"),
                "Incomplete answer ({reason})"
            );
            self.finish_reason = Some(reason.to_owned());
        }
        let data = choice.get("delta").unwrap_or(&choice["message"]);
        if let Some(reason) = data["refusal"].as_str() {
            self.refusal.push_str(reason);
        }
        if !data["extra_content"].is_null() {
            self.extra_content = data["extra_content"].clone();
        }
        if let Some(details) = data["reasoning_details"].as_array() {
            self.reasoning_details.extend_from_slice(details);
        }
        if let Some(text) = data["content"].as_str().filter(|t| !t.is_empty()) {
            self.text.push_str(text);
            if let Some(tx) = tx {
                tx.send(Update::Text(text.into()))
                    .await
                    .context("Request cancelled")?;
            }
        }
        if let Some(calls) = data["tool_calls"].as_array() {
            for (i, item) in calls.iter().enumerate() {
                let index = self.call_index(item, i);
                ensure!(index < 16, "Too many tools in a single reply");
                let call = self.calls.entry(index).or_default();
                if !item["extra_content"].is_null() {
                    call.extra_content = item["extra_content"].clone();
                }
                if let Some(id) = item["id"].as_str().filter(|s| !s.is_empty()) {
                    ensure!(
                        call.id.is_empty() || call.id == id,
                        "Conflicting tool call IDs"
                    );
                    call.id = id.to_owned();
                }
                let function = &item["function"];
                // Some compatible servers repeat the complete function name
                // on every argument fragment. Others stream the name in parts.
                if let Some(name) = function["name"].as_str()
                    && name != call.function.name
                {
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
        if !self.refusal.trim().is_empty() {
            bail!(
                "Model refused: {}",
                self.refusal.chars().take(400).collect::<String>()
            );
        }
        ensure!(
            self.finish_reason.as_deref() != Some("tool_calls") || !self.calls.is_empty(),
            "Missing tool calls in provider response"
        );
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

    /// Rebuild the assistant message for the next tool round. Some providers
    /// require their continuation metadata alongside the original calls.
    pub fn message(&self) -> Value {
        let calls: Vec<_> = self
            .calls
            .values()
            .map(|call| {
                let mut value = json!({"id":call.id, "type":"function", "function":call.function});
                if !call.extra_content.is_null() {
                    value["extra_content"] = call.extra_content.clone();
                }
                value
            })
            .collect();
        let mut message = json!({"role":"assistant","content":self.text,"tool_calls":calls});
        if !self.extra_content.is_null() {
            message["extra_content"] = self.extra_content.clone();
        }
        if !self.reasoning_details.is_empty() {
            message["reasoning_details"] = json!(self.reasoning_details);
        }
        message
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread,
    };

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
                .push(json!({"choices":[{"delta":delta}]}), Some(&tx))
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
    async fn accepts_fragmented_and_repeated_tool_names() -> Result<()> {
        let (tx, _rx) = tokio::sync::mpsc::channel(2);
        for names in [["read", "read"], ["re", "ad"]] {
            let mut reply = Reply::default();
            for (name, args) in names.into_iter().zip(["{\"filePath\":", "\"sample\"}"]) {
                let call = json!({"id":"a","index":0,"function":{"name":name,"arguments":args}});
                reply
                    .push(
                        json!({"choices":[{"delta":{"tool_calls":[call]}}]}),
                        Some(&tx),
                    )
                    .await?;
            }
            reply.validate()?;
            assert_eq!(reply.calls[&0].function.name, "read");
            assert_eq!(
                reply.calls[&0].function.arguments,
                r#"{"filePath":"sample"}"#
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn rejects_truncated_or_duplicate_calls() {
        let (tx, _rx) = tokio::sync::mpsc::channel(2);
        let mut reply = Reply::default();
        assert!(
            reply
                .push(json!({"choices":[{"finish_reason":"length"}]}), Some(&tx))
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
                ..Default::default()
            };
            reply.calls.insert(i, call);
        }
        assert!(reply.validate().is_err());
    }

    #[tokio::test]
    async fn keeps_gemini_continuation_data_and_unindexed_calls() -> Result<()> {
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        let mut reply = Reply::default();
        for delta in [
            json!({
                "reasoning_details": [{"type": "reasoning.text", "text": "first"}],
                "tool_calls": [{
                    "id": "a",
                    "extra_content": {"google": {"thought_signature": "sig-a"}},
                    "function": {"name": "read", "arguments": "{\"filePath\":"}
                }]
            }),
            json!({
                "reasoning_details": [{"type": "reasoning.text", "text": "second"}],
                "extra_content": {"trace": "top"},
                "tool_calls": [{
                    "id": "b",
                    "function": {"name": "glob", "arguments": "{\"pattern\":\"*.rs\"}"}
                }]
            }),
            json!({"tool_calls": [{"index": 0, "function": {"arguments": "\"lib.rs\"}"}}]}),
        ] {
            reply
                .push(json!({"choices": [{"delta": delta}]}), Some(&tx))
                .await?;
        }
        reply.validate()?;
        let message = reply.message();
        assert_eq!(message["tool_calls"][0]["id"], "a");
        assert_eq!(
            message["tool_calls"][0]["function"]["arguments"],
            r#"{"filePath":"lib.rs"}"#
        );
        assert_eq!(
            message["tool_calls"][0]["extra_content"]["google"]["thought_signature"],
            "sig-a"
        );
        assert_eq!(message["tool_calls"][1]["id"], "b");
        assert_eq!(message["extra_content"]["trace"], "top");
        assert_eq!(message["reasoning_details"].as_array().unwrap().len(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn lists_all_models_with_tool_metadata_and_strips_prefix() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        let server = thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut request = String::new();
            let mut bytes = [0; 1024];
            while !request.contains("\r\n\r\n") {
                let n = conn.read(&mut bytes).unwrap();
                assert_ne!(n, 0);
                request.push_str(&String::from_utf8_lossy(&bytes[..n]));
            }
            let body = json!({
                "data": [
                    {"id": "models/beta"},
                    {"id": "models/no-tools", "supported_parameters": ["temperature"]},
                    {"id": "models/tool", "supported_parameters": ["tools", "temperature"]},
                    {"id": "models/no-tools"},
                    {"id": "models/tool"},
                    {"id": "alpha"},
                    {"id": "with space"},
                    {"id": "models/beta"}
                ]
            });
            write!(
                conn,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.to_string().len()
            )
            .unwrap();
            request
        });
        let provider = Provider::from_config(
            Config {
                service: Service::Gemini,
                base: Url::parse(&format!("http://{address}/v1beta/openai/"))?,
                key: Some("secret".into()),
                model: "demo".into(),
            },
            None,
        )?;
        assert_eq!(
            provider.models().await?,
            [
                Model {
                    id: "alpha".into(),
                    name: None,
                    tools: None
                },
                Model {
                    id: "beta".into(),
                    name: None,
                    tools: None
                },
                Model {
                    id: "no-tools".into(),
                    name: None,
                    tools: Some(false)
                },
                Model {
                    id: "tool".into(),
                    name: None,
                    tools: Some(true)
                }
            ]
        );
        let request = server.join().unwrap();
        assert!(
            request.starts_with("GET /v1beta/openai/models HTTP/1.1"),
            "{request}"
        );
        assert!(
            request
                .to_ascii_lowercase()
                .contains("authorization: bearer secret"),
            "{request}"
        );
        Ok(())
    }

    #[test]
    fn auth_json_round_trip_matches_base_and_preserves_other_entries() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("auth.json");
        std::fs::write(&path, r#"{"other":{"type":"api","key":"keep"}}"#)?;
        let auth = AuthStore::at(tmp.path());
        let openai = Url::parse("https://api.openai.com/v1/")?;
        let custom = Url::parse("http://localhost:11434/v1/")?;
        auth.set(Service::OpenAI, &openai, "sk-file")?;
        auth.set(Service::Custom, &custom, "custom-file")?;
        assert_eq!(
            auth.get(Service::OpenAI, &openai).as_deref(),
            Some("sk-file")
        );
        assert_eq!(
            auth.get(Service::Custom, &custom).as_deref(),
            Some("custom-file")
        );
        assert_eq!(
            auth.get(Service::Custom, &Url::parse("http://localhost:9999/v1/")?),
            None
        );
        let saved = |service, base: &Url| auth.get(service, base);
        assert!(Service::OpenAI.configured_with(|_| None, saved));
        assert!(!Service::Custom.configured_with(|_| None, saved));
        let other_root =
            |name: &str| (name == "OPENAI_BASE_URL").then(|| "http://localhost:9999/v1".into());
        assert!(!Service::OpenAI.configured_with(other_root, saved));

        let value: Value = serde_json::from_str(&std::fs::read_to_string(&path)?)?;
        assert_eq!(value["other"]["key"], "keep");
        assert_eq!(value["openai"]["type"], "api");
        assert_eq!(value["openai"]["key"], "sk-file");
        assert_eq!(value["openai"]["base"], "https://api.openai.com/v1/");
        assert_eq!(value["custom"]["key"], "custom-file");
        assert_eq!(value["custom"]["base"], "http://localhost:11434/v1/");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path)?.permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        Ok(())
    }

    #[test]
    fn malformed_auth_json_is_ignored_on_read_and_not_overwritten() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("auth.json");
        std::fs::write(&path, "not json")?;
        let auth = AuthStore::at(tmp.path());
        let base = Url::parse("https://api.openai.com/v1/")?;
        assert_eq!(auth.get(Service::OpenAI, &base), None);
        assert!(
            !Service::OpenAI.configured_with(|_| None, |service, base| auth.get(service, base))
        );
        assert!(auth.set(Service::OpenAI, &base, "sk-new").is_err());
        assert_eq!(std::fs::read_to_string(&path)?, "not json");
        Ok(())
    }

    #[test]
    fn saved_keys_load_into_provider_config_without_environment() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut provider = Provider::for_test_with_auth(
            Service::OpenAI,
            "test-model",
            "https://api.openai.com/v1/",
            tmp.path(),
        );
        assert!(!provider.ready());
        provider.set_key("sk-saved")?;
        provider.save_key()?;

        let auth = AuthStore::at(tmp.path());
        let config = Config::load_with(
            None,
            None,
            |_| None,
            |service, base| auth.get(service, base),
        )?;
        assert_eq!(config.service, Service::OpenAI);
        assert_eq!(config.key.as_deref(), Some("sk-saved"));
        assert_eq!(config.base.as_str(), "https://api.openai.com/v1/");

        let raw: Value =
            serde_json::from_str(&std::fs::read_to_string(tmp.path().join("auth.json"))?)?;
        assert_eq!(raw["openai"]["key"], "sk-saved");
        Ok(())
    }
}
