//! Trusted configuration selected with `--config`. Loading validates the file
//! and fills in missing subagent profiles. The agent decides when Build mode
//! may start configured programs.

use std::{collections::BTreeMap, fs, io::Read, path::Path};

use anyhow::{Context, Result, ensure};
use globset::{Glob, GlobMatcher};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::{agent::Mode, mcp::Server, shell};

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Extensions {
    pub mcp_servers: BTreeMap<String, Server>,
    pub hooks: Hooks,
    agents: BTreeMap<String, Profile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub description: String,
    pub prompt: String,
    #[serde(default)]
    pub writable: bool,
}

impl Extensions {
    /// With no explicit path, use the built-in profiles alone. Looking for a
    /// config in the project would let a checkout supply executable commands.
    pub fn load(path: Option<&Path>) -> Result<Self> {
        let mut config = if let Some(path) = path {
            let mut raw = String::new();
            fs::File::open(path)
                .with_context(|| format!("Cannot open config {}", path.display()))?
                .take(256 * 1024 + 1)
                .read_to_string(&mut raw)?;
            ensure!(raw.len() <= 256 * 1024, "Config exceeds 256 KiB");
            serde_json::from_str::<Self>(raw.trim_start_matches('\u{feff}'))
                .with_context(|| format!("Invalid config {}", path.display()))?
        } else {
            Self::default()
        };
        for (name, description, prompt, writable) in [
            (
                "explore",
                "Map code and trace behavior",
                "Find the relevant paths, symbols and dependencies. Cite specific files and lines.",
                false,
            ),
            (
                "review",
                "Check changes for regressions and missing tests",
                "Identify concrete bugs, impact, evidence and test gaps. Order findings by severity.",
                false,
            ),
            (
                "build",
                "Implement a focused change with user review",
                "Implement the requested change and verify it. Report edits, test results and remaining risks.",
                true,
            ),
        ] {
            config.agents.entry(name.into()).or_insert_with(|| Profile {
                description: description.into(),
                prompt: prompt.into(),
                writable,
            });
        }
        ensure!(
            config.agents.len() <= 32 && config.mcp_servers.len() <= 16,
            "Too many agents or MCP servers"
        );
        for (name, profile) in &config.agents {
            validate_name(name)?;
            ensure!(
                !profile.prompt.trim().is_empty() && !profile.description.trim().is_empty(),
                "Missing description or prompt for {name}"
            );
        }
        for (name, server) in &config.mcp_servers {
            validate_name(name)?;
            server
                .validate()
                .with_context(|| format!("Invalid MCP server {name}"))?;
        }
        config.hooks.validate()?;
        Ok(config)
    }

    pub fn profile(&self, name: &str) -> Result<&Profile> {
        self.agents
            .get(name)
            .context("Unknown subagent. See /agents for profiles.")
    }

    pub fn profiles(&self) -> String {
        self.agents
            .iter()
            .map(|(name, p)| {
                let mode = if p.writable { Mode::Build } else { Mode::Plan };
                format!("{name} ({})  ·  {}", mode.name(), p.description)
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn names(&self) -> Vec<&str> {
        self.agents.keys().map(String::as_str).collect()
    }
}

fn validate_name(name: &str) -> Result<()> {
    ensure!(
        (1..=32).contains(&name.len())
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
        "Agent and MCP names must use 1–32 letters, digits, underscores or hyphens"
    );
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Deserialize)]
pub enum Event {
    UserPromptSubmit,
    PreToolUse,
    PostToolUse,
    Stop,
}

#[derive(Default, Deserialize)]
#[serde(transparent)]
pub struct Hooks(BTreeMap<Event, Vec<Hook>>);

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Hook {
    command: String,
    #[serde(default, deserialize_with = "matcher")]
    matcher: Option<GlobMatcher>,
    timeout_seconds: Option<u64>,
}

fn matcher<'de, D: Deserializer<'de>>(d: D) -> Result<Option<GlobMatcher>, D::Error> {
    let glob = Glob::new(&String::deserialize(d)?).map_err(serde::de::Error::custom)?;
    Ok(Some(glob.compile_matcher()))
}

impl Hooks {
    fn validate(&self) -> Result<()> {
        for (event, hooks) in &self.0 {
            for hook in hooks {
                ensure!(!hook.command.trim().is_empty(), "Empty {event:?} command");
                ensure!(
                    (1..=120).contains(&hook.timeout_seconds.unwrap_or(10)),
                    "Hook timeout must be 1–120 seconds"
                );
                ensure!(
                    hook.matcher.is_none()
                        || matches!(event, Event::PreToolUse | Event::PostToolUse),
                    "Only tool hooks accept a matcher"
                );
            }
        }
        Ok(())
    }

    pub fn summary(&self) -> String {
        self.0
            .iter()
            .flat_map(|(event, hooks)| {
                hooks.iter().map(move |hook| {
                    let matcher = hook.matcher.as_ref().map_or("*", |m| m.glob().glob());
                    format!(
                        "{event:?}  ·  {matcher}  ·  {}s",
                        hook.timeout_seconds.unwrap_or(10)
                    )
                })
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Run matching hooks in file order until one fails. The caller uses
    /// failures before an action to veto it and reports later failures as
    /// warnings because the action may already have changed the project.
    pub async fn fire(&self, root: &Path, event: Event, mut payload: Value) -> Result<()> {
        let Some(hooks) = self.0.get(&event) else {
            return Ok(());
        };
        payload["hook_event_name"] = format!("{event:?}").into();
        payload["cwd"] = root.to_string_lossy().into_owned().into();
        // Keep prompts and tool arguments as data on stdin. Interpolating
        // them into the configured command would give them shell syntax.
        let mut bytes = serde_json::to_vec(&payload)?;
        bytes.push(b'\n');
        for hook in hooks {
            if let Some(matcher) = &hook.matcher
                && !matcher.is_match(payload["tool_name"].as_str().unwrap_or_default())
            {
                continue;
            }
            shell::hook(
                root,
                &hook.command,
                &bytes,
                hook.timeout_seconds.unwrap_or(10),
            )
            .await
            .with_context(|| format!("{event:?} hook failed"))?;
        }
        Ok(())
    }
}
