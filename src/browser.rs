//! A single headless tab per Build turn. Only approved actions reach the
//! browser. Keep the last snapshot so the review identifies the actual target.

mod cdp;
#[cfg(test)]
mod tests;

use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use reqwest::Url;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{sync::mpsc::Sender, time::timeout};

use crate::{agent::Update, tools::approve, workspace::limited};
use cdp::Tab;

const KEYS: [&str; 5] = ["Enter", "Tab", "Escape", "ArrowUp", "ArrowDown"];
const MAX_TEXT: usize = 4096;

pub fn schema() -> Value {
    json!({"type":"function","function":{
        "name":"browser",
        "description":"Use a private headless browser for this turn. Open an HTTP(S) URL first. Each action returns rendered text and numbered controls. Use the latest element number to click, fill a text field, or press a key on a control. Use snapshot to refresh or read the next page of results. Each call needs approval. Never enter secrets.",
        "parameters":{
            "type":"object","additionalProperties":false,"required":["action"],
            "properties":{
                "action":{"type":"string","enum":["open","snapshot","click","fill","press"]},
                "url":{"type":"string","description":"Required for open."},
                "element":{"type":"integer","minimum":1,"description":"Required for click, fill and press."},
                "text":{"type":"string","maxLength":MAX_TEXT,"description":"Required for fill. Replaces the field contents."},
                "key":{"type":"string","enum":KEYS,"description":"Required for press."},
                "page":{"type":"integer","minimum":1,"description":"Optional result page for snapshot, starting at 1."}
            }
        }
    }})
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Open { url: String },
    Snapshot { page: Option<u16> },
    Click { element: usize },
    Fill { element: usize, text: String },
    Press { element: usize, key: String },
}

fn web_url(raw: &str) -> Result<Url> {
    ensure!(
        raw.len() <= 8192 && !raw.chars().any(char::is_control),
        "Invalid or oversized browser URL"
    );
    let url = Url::parse(raw).context("Expected an absolute HTTP(S) URL")?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none(),
        "Only HTTP(S) URLs without embedded credentials are allowed"
    );
    Ok(url)
}

#[derive(Deserialize)]
struct Snapshot {
    url: String,
    title: String,
    controls: Vec<String>,
    text: String,
    more: bool,
}

impl Snapshot {
    fn render(&self, page: u16) -> String {
        let mut out = format!("URL: {}\nTitle: {}\n", self.url, self.title);
        if self.more {
            out.push_str(&format!(
                "More results: use snapshot page {}.\n",
                u32::from(page) + 1
            ));
        }
        for (i, label) in self.controls.iter().enumerate() {
            // Keep full link destinations for review, even on dense pages.
            let end = label.floor_char_boundary(240);
            let suffix = if end < label.len() { "…" } else { "" };
            out.push_str(&format!("[{}] {}{suffix}\n", i + 1, &label[..end]));
        }
        out.push('\n');
        out.push_str(&self.text);
        limited(out)
    }
}

#[derive(Default)]
pub struct Browser {
    tab: Option<Box<Tab>>,
    last: Option<Snapshot>,
}

impl Browser {
    pub async fn call(&mut self, args: &Value, tx: &Sender<Update>) -> Result<String> {
        let mut action: Action =
            serde_json::from_value(args.clone()).context("Invalid browser action")?;
        let (label, target) = match &mut action {
            Action::Open { url } => {
                *url = web_url(url)?.into();
                ("Open web page", None)
            }
            Action::Snapshot { page } => {
                ensure!(page != &Some(0), "Page numbers start at 1");
                ("Read web page", None)
            }
            Action::Click { element } => ("Click browser control", Some(*element)),
            Action::Fill { element, text } => {
                ensure!(text.chars().count() <= MAX_TEXT, "Browser text is too long");
                ("Fill browser field", Some(*element))
            }
            Action::Press { element, key } => {
                ensure!(KEYS.contains(&key.as_str()), "Unsupported browser key");
                ("Press browser key", Some(*element))
            }
        };
        let mut preview = String::new();
        if let Action::Open { url } = &action {
            preview.push_str(&format!("Open {url}"));
        } else {
            let last = self
                .last
                .as_ref()
                .context("Open a URL first in this turn")?;
            preview.push_str(&format!("Page: {}\n", last.url));
            if let Some(index) = target {
                let control = index
                    .checked_sub(1)
                    .and_then(|i| last.controls.get(i))
                    .context("Unknown browser element. Use the latest snapshot.")?;
                preview.push_str(&format!("Target: {control}\n"));
            }
            preview.push_str(&serde_json::to_string_pretty(args)?);
        }
        preview.push_str("\n\nThe page can run scripts and make network requests. Page text and controls go to the model.");
        tx.send(Update::Working(label.into())).await?;
        approve(tx, label, preview).await?;

        match timeout(Duration::from_secs(25), self.run(action, args)).await {
            Ok(result) => result,
            Err(_) => {
                self.tab = None;
                self.last = None;
                bail!("Browser action timed out after 25 seconds. The tab was closed.")
            }
        }
    }

    async fn run(&mut self, action: Action, args: &Value) -> Result<String> {
        if self.tab.is_none() {
            self.tab = Some(Box::new(Tab::launch().await?));
        }
        let tab = self.tab.as_mut().context("Browser unavailable")?;
        let mut page = 1;
        match action {
            Action::Open { url } => {
                self.last = None;
                tab.navigate(&url).await?;
            }
            Action::Snapshot { page: number } => page = number.unwrap_or(1),
            Action::Click { .. } | Action::Fill { .. } | Action::Press { .. } => {
                tab.interact(args).await?;
            }
        }
        let snapshot = tab.snapshot(page).await?;
        web_url(&snapshot.url)?;
        let output = snapshot.render(page);
        self.last = Some(snapshot);
        Ok(output)
    }

    pub async fn close(&mut self) {
        if let Some(mut tab) = self.tab.take() {
            let _ = timeout(Duration::from_secs(2), tab.close()).await;
        }
        self.last = None;
    }
}
