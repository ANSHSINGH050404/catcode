//! Completed conversations, stored per project. The on-screen transcript
//! includes tool summaries. [Session::messages] rebuilds the shorter history
//! of prompts and answers that the model sees on a later turn.

mod id;
mod store;

pub use id::parse_id;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
pub use store::Store;

const HISTORY: usize = 50;
const CONTEXT_BYTES: usize = 96 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Part {
    Text(String),
    Question(crate::question::Answer),
    Tool { label: String, success: bool },
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Turn {
    pub prompt: String,
    pub parts: Vec<Part>,
}

impl Turn {
    pub fn new(prompt: String) -> Self {
        Self {
            prompt,
            parts: Vec::new(),
        }
    }

    pub fn push_text(&mut self, text: &str) {
        if let Some(Part::Text(last)) = self.parts.last_mut() {
            last.push_str(text);
        } else {
            self.parts.push(Part::Text(text.to_owned()));
        }
    }

    // Rebuild the conversation without replaying tool calls. A clarification
    // ends an assistant message and starts a new user message in the same turn.
    fn dialogue(&self) -> Vec<(String, String)> {
        let mut pairs = Vec::new();
        let mut user = self.prompt.clone();
        let mut assistant = Vec::new();
        for part in &self.parts {
            match part {
                Part::Text(text) => assistant.push(text.as_str()),
                Part::Tool { .. } => (),
                Part::Question(answer) => {
                    assistant.push(&answer.question);
                    pairs.push((user, assistant.join("\n\n")));
                    assistant.clear();
                    user = answer.selected.join("\n");
                }
            }
        }
        pairs.push((user, assistant.join("\n\n")));
        pairs
    }
}

#[derive(Debug)]
struct Saved {
    id: String,
    last_turn: i64,
}

#[derive(Default, Debug, Serialize, Deserialize)]
pub struct Session {
    pub turns: Vec<Turn>,
    // Legacy JSON only contains turns. A database identity is assigned
    // after a successful commit and never read from a transcript.
    #[serde(skip)]
    saved: Option<Saved>,
    #[serde(skip)]
    pending: usize,
    // A long run of failed saves can push the first turn out of memory
    // before the database has had a chance to record its name.
    #[serde(skip)]
    original_prompt: Option<String>,
}

impl Session {
    pub fn id(&self) -> Option<&str> {
        self.saved.as_ref().map(|saved| saved.id.as_str())
    }

    /// Fit the newest contiguous run of complete turns into the byte budget.
    /// If the latest turn alone is too large, returning no history lets the
    /// caller warn the user instead of quietly resuming an older conversation.
    pub fn messages(&self) -> Vec<Value> {
        let mut remaining = CONTEXT_BYTES;
        let mut groups = Vec::new();
        for turn in self.turns.iter().rev() {
            let dialogue = turn.dialogue();
            let size = dialogue
                .iter()
                .map(|(u, a)| u.len() + a.len())
                .sum::<usize>();
            if size > remaining {
                break;
            }
            remaining -= size;
            groups.push(dialogue);
        }
        groups
            .into_iter()
            .rev()
            .flatten()
            .flat_map(|(user, assistant)| {
                [
                    json!({"role": "user", "content": user}),
                    json!({"role": "assistant", "content": assistant}),
                ]
            })
            .collect()
    }

    pub fn finish(&mut self, turn: Turn) {
        if self.saved.is_none() && self.original_prompt.is_none() && self.turns.len() == HISTORY {
            self.original_prompt = Some(std::mem::take(&mut self.turns[0].prompt));
        }
        self.turns.push(turn);
        self.turns.drain(..self.turns.len().saturating_sub(HISTORY));
        // Once the window is full the length stays constant, even though
        // every new turn still needs to be appended to SQLite.
        self.pending = (self.pending + 1).min(self.turns.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Result;
    use std::path::Path;

    #[test]
    fn continues_latest_completed_conversation_for_each_project() -> Result<()> {
        let data = tempfile::tempdir()?;
        let first = Store::at(Path::new("a"), data.path());
        let second = Store::at(Path::new("b"), data.path());
        let mut session = Session::default();
        for i in 0..52 {
            let mut turn = Turn::new(i.to_string());
            turn.push_text("a");
            turn.push_text("β");
            turn.parts.push(Part::Tool {
                label: "read test".into(),
                success: true,
            });
            turn.push_text("done");
            session.finish(turn);
        }
        first.save(&mut session)?;
        let mut other = Session::default();
        other.finish(Turn::new("another project".into()));
        second.save(&mut other)?;
        let loaded = first.load(None)?;
        assert_eq!(loaded.turns.len(), HISTORY);
        let messages = loaded.messages();
        assert_eq!(messages[0]["content"], "2");
        assert_eq!(messages[1]["content"], "aβ\n\ndone");
        assert_eq!(messages[98]["content"], "51");
        assert_eq!(second.load(None)?.turns[0].prompt, "another project");
        assert!(second.load(loaded.id()).is_err());
        Ok(())
    }

    #[test]
    fn bounds_context_at_whole_turns() {
        let mut session = Session::default();
        session.finish(Turn::new("x".repeat(CONTEXT_BYTES)));
        let mut turn = Turn::new("current".into());
        turn.push_text("reply");
        session.finish(turn);
        let context = session.messages();
        assert_eq!(context.len(), 2);
        assert_eq!(context[0]["content"], "current");
        assert_eq!(context[1]["content"], "reply");
    }
}
