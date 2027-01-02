//! Model Context Protocol (MCP) tool discovery and dispatch. [Server] holds
//! configuration and the last discovery status for `/mcp`. [Mcp] owns the live
//! connections and tool names available during one Build turn.

#[cfg(test)]
mod tests;
mod transport;

use std::{
    collections::{BTreeMap, HashSet},
    path::Path,
    sync::Mutex,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{sync::mpsc::Sender, time::timeout};

use crate::{agent::Update, tools::approve, workspace::limited};
use transport::Transport;

const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const TOOL_LIMIT: usize = 100;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Server {
    command: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    url: Option<String>,
    bearer_env: Option<String>,
    #[serde(skip)]
    status: Mutex<String>,
}

impl Server {
    pub fn validate(&self) -> Result<()> {
        if let Some(raw) = &self.url {
            ensure!(
                self.command.is_none() && self.args.is_empty(),
                "Use either url or command with args"
            );
            let url = reqwest::Url::parse(raw)?;
            ensure!(
                url.username().is_empty() && url.password().is_none(),
                "Use bearerEnv for credentials"
            );
            ensure!(
                url.scheme() == "https"
                    || (url.scheme() == "http"
                        && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))),
                "Use HTTPS or loopback HTTP for MCP"
            );
        } else {
            ensure!(
                self.command.as_ref().is_some_and(|s| !s.trim().is_empty())
                    && self.bearer_env.is_none(),
                "Expected command or url"
            );
        }
        Ok(())
    }

    pub fn summary(&self, name: &str) -> String {
        let kind = if self.url.is_some() { "HTTP" } else { "stdio" };
        let status = self.status.lock().unwrap();
        let status = if status.is_empty() {
            "Not yet queried"
        } else {
            &status
        };
        format!("{name}  ·  {kind}\n{status}")
    }
}

struct Client {
    wire: Transport,
    id: u64,
}

impl Client {
    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        self.id += 1;
        timeout(
            Duration::from_secs(60),
            self.wire.send(json!({
                "jsonrpc":"2.0", "method":method, "id":self.id, "params":params
            })),
        )
        .await
        .with_context(|| format!("MCP {method} timed out"))?
    }

    /// Negotiate a protocol version and announce readiness before listing
    /// tools. A server may split its catalog across several cursor pages.
    async fn discover(&mut self) -> Result<Vec<Value>> {
        let init = self
            .request(
                "initialize",
                json!({
                    "protocolVersion":VERSIONS[0],"capabilities":{},
                    "clientInfo":{"name":"cat","version":env!("CARGO_PKG_VERSION")}
                }),
            )
            .await?;
        let version = init["protocolVersion"]
            .as_str()
            .context("Missing MCP protocol version")?;
        ensure!(VERSIONS.contains(&version), "Unsupported MCP version");
        self.wire.negotiated(version);
        self.wire
            .send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await?;
        ensure!(
            init["capabilities"]["tools"].is_object(),
            "Server does not advertise tools"
        );
        let mut params = json!({});
        let mut cursors = HashSet::new();
        let mut tools = Vec::new();
        loop {
            let page = self.request("tools/list", params).await?;
            tools.extend(
                page["tools"]
                    .as_array()
                    .context("Missing MCP tool list")?
                    .iter()
                    .cloned(),
            );
            ensure!(
                tools.len() <= TOOL_LIMIT,
                "MCP catalog exceeds {TOOL_LIMIT} tools"
            );
            let Some(cursor) = page["nextCursor"].as_str().filter(|s| !s.is_empty()) else {
                break;
            };
            ensure!(
                cursors.len() < 64 && cursors.insert(cursor.to_owned()),
                "Invalid MCP pagination"
            );
            params = json!({"cursor":cursor});
        }
        Ok(tools)
    }
}

#[derive(Default)]
pub struct Mcp {
    clients: BTreeMap<String, Client>,
    routes: BTreeMap<String, (String, String)>,
}

impl Mcp {
    pub async fn connect(
        &mut self,
        root: &Path,
        servers: &BTreeMap<String, Server>,
        schemas: &mut Vec<Value>,
        tx: &Sender<Update>,
    ) -> Result<()> {
        for (name, server) in servers {
            tx.send(Update::Working(format!("Discover MCP · {name}")))
                .await?;
            let result = self.add(root, name, server, schemas).await;
            let success = result.is_ok();
            let detail = match result {
                Ok(tools) => format!("{} tools · {}", tools.len(), tools.join(", ")),
                Err(e) => limited(format!("{e:#}")),
            };
            *server.status.lock().unwrap() = detail.clone();
            tx.send(Update::Tool {
                success,
                detail: detail.chars().take(180).collect(),
            })
            .await?;
        }
        Ok(())
    }

    async fn add(
        &mut self,
        root: &Path,
        name: &str,
        server: &Server,
        schemas: &mut Vec<Value>,
    ) -> Result<Vec<String>> {
        let mut client = Client {
            wire: Transport::open(root, server)?,
            id: 0,
        };
        let tools = timeout(Duration::from_secs(20), client.discover())
            .await
            .context("MCP discovery timed out")??;
        ensure!(
            self.routes.len() + tools.len() <= TOOL_LIMIT,
            "Combined MCP catalog exceeds {TOOL_LIMIT} tools"
        );
        // Stage the whole catalog locally. If any entry fails validation,
        // the model must never see a schema without a working route.
        let mut names = Vec::new();
        let mut routes = BTreeMap::new();
        let mut extra = Vec::new();
        let mut bytes = 0;
        for tool in tools {
            let original = tool["name"].as_str().context("Unnamed MCP tool")?;
            ensure!(
                !original.is_empty()
                    && original.len() <= 128
                    && original
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)),
                "Invalid MCP tool name"
            );
            ensure!(
                tool["inputSchema"]["type"] == "object",
                "Invalid schema for {original}"
            );
            // Provider function names have a narrower alphabet and length
            // limit. Keep the original server and tool names for the review
            // and wire request, since shortening an alias loses information.
            let mut alias = format!("mcp__{name}__{}", original.replace('.', "_"));
            alias.truncate(64);
            if self.routes.contains_key(&alias) || routes.contains_key(&alias) {
                alias.truncate(58);
                alias.push_str(&format!("__{}", self.routes.len() + routes.len()));
            }
            ensure!(
                !self.routes.contains_key(&alias) && !routes.contains_key(&alias),
                "Duplicate MCP alias"
            );
            routes.insert(alias.clone(), (name.to_owned(), original.to_owned()));
            names.push(alias.clone());
            let description = tool["description"].as_str().unwrap_or_default();
            let schema = json!({"type":"function","function":{
                "name":alias,"description":format!("MCP {name}/{original}. {description}"),
                "parameters":tool["inputSchema"]
            }});
            bytes += serde_json::to_vec(&schema)?.len();
            ensure!(bytes <= 256 * 1024, "MCP schemas exceed 256 KiB");
            extra.push(schema);
        }
        schemas.extend(extra);
        self.routes.extend(routes);
        self.clients.insert(name.into(), client);
        Ok(names)
    }

    pub async fn call(&mut self, alias: &str, args: &Value, tx: &Sender<Update>) -> Result<String> {
        let (server, tool) = self.routes.get(alias).context("Unknown MCP tool")?;
        ensure!(args.is_object(), "Expected an object for MCP arguments");
        let label = format!("MCP {server} / {tool}");
        tx.send(Update::Working(label.clone())).await?;
        approve(
            tx,
            &label,
            format!("{label}\n{}", serde_json::to_string_pretty(args)?),
        )
        .await?;
        let client = self
            .clients
            .get_mut(server)
            .context("MCP server unavailable")?;
        client.call(tool, args).await
    }

    pub async fn close(&mut self) {
        futures_util::future::join_all(self.clients.values_mut().map(|client| client.wire.close()))
            .await;
    }
}

/// Call a known tool on a stateless endpoint without loading a server catalog
/// or attaching credentials from the user's configured MCP servers.
pub async fn stateless_call(url: &str, tool: &str, args: &Value) -> Result<String> {
    let mut client = Client {
        wire: Transport::http(url, None)?,
        id: 0,
    };
    client.call(tool, args).await
}

impl Client {
    async fn call(&mut self, tool: &str, args: &Value) -> Result<String> {
        let result = self
            .request("tools/call", json!({"name":tool,"arguments":args}))
            .await?;
        let mut parts = vec![];
        if let Some(content) = result["content"].as_array() {
            for block in content {
                if let Some(text) = block["text"].as_str() {
                    parts.push(text.to_owned());
                } else if matches!(block["type"].as_str(), Some("image" | "audio")) {
                    parts.push("[Binary content omitted]".into());
                } else {
                    parts.push(block.to_string());
                }
            }
        }
        if let Some(data) = result.get("structuredContent") {
            parts.push(data.to_string());
        }
        ensure!(
            result["content"].is_array() || !parts.is_empty(),
            "Missing MCP tool content"
        );
        let output = limited(parts.join("\n"));
        ensure!(result["isError"] != true, "MCP tool failed: {output}");
        Ok(output)
    }
}
