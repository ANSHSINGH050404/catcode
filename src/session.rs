use std::{
    collections::hash_map::DefaultHasher,
    env, fs,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tempfile::NamedTempFile;

const HISTORY: usize = 50;
const CONTEXT_BYTES: usize = 96 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Part {
    Text(String),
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

    // Tool output belongs to the active request. Do not put file contents or
    // unpaired tool calls into the next conversation.
    fn answer(&self) -> String {
        self.parts
            .iter()
            .filter_map(|part| match part {
                Part::Text(text) => Some(text.as_str()),
                Part::Tool { .. } => None,
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

#[derive(Default, Debug, Serialize, Deserialize)]
pub struct Session {
    pub turns: Vec<Turn>,
}

impl Session {
    pub fn messages(&self) -> Vec<Value> {
        let mut remaining = CONTEXT_BYTES;
        let mut pairs = Vec::new();
        for turn in self.turns.iter().rev() {
            let answer = turn.answer();
            let size = turn.prompt.len() + answer.len();
            if size > remaining {
                break;
            }
            remaining -= size;
            pairs.push([
                json!({"role": "user", "content": turn.prompt}),
                json!({"role": "assistant", "content": answer}),
            ]);
        }
        pairs.into_iter().rev().flatten().collect()
    }

    pub fn finish(&mut self, turn: Turn) {
        self.turns.push(turn);
        self.turns.drain(..self.turns.len().saturating_sub(HISTORY));
    }
}

pub struct Store {
    root: PathBuf,
    path: PathBuf,
}

impl Store {
    pub fn new(root: &Path) -> Result<Self> {
        let dir = env::var_os("CAT_DATA_DIR")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| ProjectDirs::from("", "", "cat").map(|p| p.data_local_dir().to_owned()))
            .context("No data directory. Set CAT_DATA_DIR or pass --no-save.")?;
        Ok(Self::at(root, &dir))
    }

    fn at(root: &Path, dir: &Path) -> Self {
        let mut hash = DefaultHasher::new();
        root.hash(&mut hash);
        let path = dir
            .join("sessions")
            .join(format!("{:016x}.json", hash.finish()));
        Self {
            root: root.to_owned(),
            path,
        }
    }

    pub fn load(&self) -> Result<Session> {
        let file = fs::File::open(&self.path).context("No saved session for this project")?;
        let (project, session): (PathBuf, Session) =
            serde_json::from_reader(file).context("Could not read the saved session")?;
        ensure!(project == self.root, "Session belongs to another project");
        Ok(session)
    }

    pub fn save(&self, session: &Session) -> Result<()> {
        let dir = self.path.parent().context("Invalid session directory")?;
        fs::create_dir_all(dir)?;
        let mut tmp = NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut tmp, &(&self.root, session))?;
        tmp.persist(&self.path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        first.save(&session)?;
        second.save(&Session::default())?;
        let loaded = first.load()?;
        assert_eq!(loaded.turns.len(), HISTORY);
        let messages = loaded.messages();
        assert_eq!(messages[0]["content"], "2");
        assert_eq!(messages[1]["content"], "aβ\n\ndone");
        assert_eq!(messages[98]["content"], "51");
        assert!(second.load()?.turns.is_empty());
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
