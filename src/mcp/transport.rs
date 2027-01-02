//! Exchange JSON-RPC messages with one MCP server. Local processes use a
//! line per message. An HTTP request can return one JSON object or a stream
//! of server-sent events containing several messages.

use std::{path::Path, process::Stdio, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use eventsource_stream::Eventsource;
use futures_util::StreamExt;
use reqwest::{Client, RequestBuilder, Response, header, redirect};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    time::timeout,
};

use super::Server;
use crate::shell;

const MAX_BYTES: usize = 2 * 1024 * 1024;

pub enum Transport {
    Stdio {
        stdin: Option<ChildStdin>,
        stdout: BufReader<ChildStdout>,
        guard: shell::Running,
        child: Box<Child>,
    },
    Http(Http),
}

impl Transport {
    pub(super) fn http(url: &str, token: Option<String>) -> Result<Self> {
        let client = Client::builder()
            .redirect(redirect::Policy::none())
            .build()?;
        Ok(Self::Http(Http {
            client,
            url: url.to_owned(),
            token,
            session: None,
            version: None,
        }))
    }

    pub fn open(root: &Path, server: &Server) -> Result<Self> {
        if let Some(url) = &server.url {
            let token = server
                .bearer_env
                .as_ref()
                .map(|name| {
                    std::env::var(name)
                        .with_context(|| format!("Missing MCP token variable {name}"))
                })
                .transpose()?;
            return Self::http(url, token);
        }
        let mut command = Command::new(server.command.as_ref().context("Missing MCP command")?);
        shell::prepare(&mut command, root);
        let mut child = command
            .args(&server.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("Could not start MCP server")?;
        let stdin = child.stdin.take().context("Missing MCP stdin")?;
        let stdout = BufReader::new(child.stdout.take().context("Missing MCP stdout")?);
        Ok(Self::Stdio {
            stdin: Some(stdin),
            stdout,
            guard: shell::Running(child.id()),
            child: Box::new(child),
        })
    }

    pub fn negotiated(&mut self, version: &str) {
        if let Self::Http(http) = self {
            http.version = Some(version.to_owned());
        }
    }

    pub async fn send(&mut self, message: Value) -> Result<Value> {
        match self {
            Self::Http(http) => http.send(message).await,
            Self::Stdio { stdin, stdout, .. } => {
                let stdin = stdin.as_mut().context("MCP connection closed")?;
                write(stdin, &message).await?;
                let Some(id) = message.get("id") else {
                    return Ok(Value::Null);
                };
                let mut remaining = MAX_BYTES;
                loop {
                    let mut line = Vec::new();
                    let n = (&mut *stdout)
                        .take(remaining as u64 + 1)
                        .read_until(b'\n', &mut line)
                        .await?;
                    ensure!(n > 0, "MCP server closed stdout");
                    ensure!(n <= remaining, "MCP response exceeds 2 MiB");
                    remaining -= n;
                    let packet: Value =
                        serde_json::from_slice(&line).context("Invalid MCP JSON")?;
                    match incoming(packet, id)? {
                        Incoming::Response(result) => return Ok(result),
                        Incoming::Reply(reply) => write(stdin, &reply).await?,
                        Incoming::Notification => (),
                    }
                }
            }
        }
    }

    pub async fn close(&mut self) {
        // Give local servers an EOF before falling back to the process guard.
        match self {
            Self::Stdio {
                stdin,
                child,
                guard,
                ..
            } => {
                drop(stdin.take());
                if let Ok(Ok(_)) = timeout(Duration::from_millis(300), child.wait()).await {
                    guard.0 = None;
                }
            }
            Self::Http(http) if http.session.is_some() => {
                let _ = http
                    .headers(http.client.delete(&http.url))
                    .timeout(Duration::from_secs(2))
                    .send()
                    .await;
            }
            _ => (),
        }
    }
}

async fn write(stdin: &mut ChildStdin, message: &Value) -> Result<()> {
    let mut bytes = serde_json::to_vec(message)?;
    bytes.push(b'\n');
    stdin.write_all(&bytes).await?;
    stdin.flush().await?;
    Ok(())
}

// The server can send a notification or ping us while a tool call
// is pending. Only a response matching our request ID completes the call.
enum Incoming {
    Notification,
    Reply(Value),
    Response(Value),
}

fn incoming(mut packet: Value, id: &Value) -> Result<Incoming> {
    ensure!(packet["jsonrpc"] == "2.0", "Invalid JSON-RPC version");
    if let Some(method) = packet["method"].as_str() {
        let Some(request) = packet.get("id") else {
            return Ok(Incoming::Notification);
        };
        return Ok(Incoming::Reply(if method == "ping" {
            json!({"jsonrpc":"2.0","id":request,"result":{}})
        } else {
            json!({"jsonrpc":"2.0","id":request,"error":{"code":-32601,"message":"Method not found"}})
        }));
    }
    ensure!(packet.get("id") == Some(id), "Mismatched MCP response ID");
    if let Some(error) = packet.get("error") {
        bail!(
            "MCP error: {}",
            error["message"].as_str().unwrap_or("Request failed")
        );
    }
    ensure!(packet["result"].is_object(), "Missing MCP result");
    Ok(Incoming::Response(packet["result"].take()))
}

pub struct Http {
    client: Client,
    url: String,
    token: Option<String>,
    session: Option<header::HeaderValue>,
    version: Option<String>,
}

impl Http {
    fn headers(&self, mut req: RequestBuilder) -> RequestBuilder {
        if let Some(token) = &self.token {
            req = req.bearer_auth(token);
        }
        if let Some(session) = &self.session {
            req = req.header("Mcp-Session-Id", session);
        }
        if let Some(version) = &self.version {
            req = req.header("MCP-Protocol-Version", version);
        }
        req
    }

    async fn post(&self, packet: &Value) -> Result<Response> {
        let response = self
            .headers(self.client.post(&self.url))
            .header(header::ACCEPT, "application/json, text/event-stream")
            .json(packet)
            .send()
            .await
            .map_err(reqwest::Error::without_url)?;
        ensure!(
            response.status().is_success(),
            "MCP returned HTTP {}",
            response.status()
        );
        Ok(response)
    }

    async fn send(&mut self, message: Value) -> Result<Value> {
        let mut response = self.post(&message).await?;
        let Some(id) = message.get("id") else {
            return Ok(Value::Null);
        };
        // A stateful server issues its session ID on initialization. Send it
        // back on later requests, including the final DELETE.
        if message["method"] == "initialize" {
            self.session = response.headers().get("Mcp-Session-Id").cloned();
        }
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|s| s.to_str().ok())
            .unwrap_or("");
        if content_type
            .split(';')
            .next()
            .is_some_and(|s| s.trim().eq_ignore_ascii_case("text/event-stream"))
        {
            let mut size = 0;
            let mut events = response
                .bytes_stream()
                .map(|chunk| -> Result<_> {
                    let chunk = chunk.map_err(reqwest::Error::without_url)?;
                    size += chunk.len();
                    ensure!(size <= MAX_BYTES, "MCP stream exceeds 2 MiB");
                    Ok(chunk)
                })
                .eventsource();
            while let Some(event) = events.next().await {
                let data = event
                    .map_err(|e| anyhow::anyhow!("MCP stream error: {e}"))?
                    .data;
                if data.trim().is_empty() {
                    continue;
                }
                match incoming(serde_json::from_str(&data)?, id)? {
                    Incoming::Response(result) => return Ok(result),
                    Incoming::Reply(reply) => {
                        self.post(&reply).await?;
                    }
                    Incoming::Notification => (),
                }
            }
            bail!("Incomplete MCP stream");
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(reqwest::Error::without_url)?
        {
            ensure!(
                bytes.len() + chunk.len() <= MAX_BYTES,
                "MCP response exceeds 2 MiB"
            );
            bytes.extend_from_slice(&chunk);
        }
        let Incoming::Response(result) = incoming(serde_json::from_slice(&bytes)?, id)? else {
            bail!("Missing MCP response");
        };
        Ok(result)
    }
}
