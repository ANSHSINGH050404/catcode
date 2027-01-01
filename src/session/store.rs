//! SQLite persistence for completed turns. Connections are short-lived so a
//! terminal never holds a database transaction while waiting for the model.

use std::{
    collections::hash_map::DefaultHasher,
    fs,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use super::{HISTORY, Saved, Session, Turn, id};

const NO_SESSIONS: &str = "No saved sessions for this project.";
const SCHEMA_VERSION: i64 = 2;

#[cfg(test)]
mod tests;

pub struct Store {
    root: PathBuf,
    db: PathBuf,
    legacy: PathBuf,
}

fn preview(prompt: &str) -> String {
    prompt
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(80)
        .collect()
}

impl Store {
    pub fn new(root: &Path) -> Result<Self> {
        let dir =
            crate::data_dir().context("No data directory. Set CAT_DATA_DIR or pass --no-save.")?;
        Ok(Self::at(root, &dir))
    }

    pub(crate) fn at(root: &Path, dir: &Path) -> Self {
        let mut hash = DefaultHasher::new();
        root.hash(&mut hash);
        Self {
            root: root.to_owned(),
            db: dir.join("sessions.sqlite3"),
            legacy: dir
                .join("sessions")
                .join(format!("{:016x}.json", hash.finish())),
        }
    }

    fn project(&self) -> Result<&str> {
        self.root
            .to_str()
            .context("Session storage requires a UTF-8 project path")
    }

    fn open(&self) -> Result<Connection> {
        let dir = self.db.parent().context("Invalid database path")?;
        fs::create_dir_all(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            // Preserve the owner-only permissions of the old transcript files.
            fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .open(&self.db)?;
        }
        let mut db = Connection::open(&self.db)
            .with_context(|| format!("Cannot open {}", self.db.display()))?;
        db.busy_timeout(Duration::from_secs(2))?;
        db.pragma_update(None, "foreign_keys", true)?;
        let version =
            |db: &Connection| db.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0));
        if version(&db)? < SCHEMA_VERSION {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            // Another process may have initialized the file while we waited.
            match version(&tx)? {
                0 => tx.execute_batch(include_str!("schema.sql"))?,
                1 => migrate_session_ids(&tx)?,
                SCHEMA_VERSION => (),
                _ => anyhow::bail!("Unsupported session database version"),
            }
            tx.commit()?;
        }
        ensure!(
            version(&db)? == SCHEMA_VERSION,
            "Unsupported session database version"
        );
        self.import_legacy(&mut db)?;
        Ok(db)
    }

    /// Import only the current project's old file. Recheck under the write
    /// lock so two terminals opening the same project cannot import it twice.
    fn import_legacy(&self, db: &mut Connection) -> Result<()> {
        let project = self.project()?;
        let exists = |db: &Connection| {
            db.query_row(
                "SELECT EXISTS (SELECT 1 FROM sessions WHERE project = ?1)",
                [project],
                |row| row.get::<_, bool>(0),
            )
        };
        if exists(db)? || !self.legacy.try_exists()? {
            return Ok(());
        }
        let file = fs::File::open(&self.legacy)?;
        let (root, session): (PathBuf, Session) = serde_json::from_reader(file)
            .with_context(|| format!("Cannot import {}", self.legacy.display()))?;
        ensure!(
            root == self.root,
            "Legacy session belongs to another project"
        );
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !exists(&tx)? && !session.turns.is_empty() {
            self.append(&tx, &session)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn load(&self, id: Option<&str>) -> Result<Session> {
        let mut db = self
            .existing()?
            .context("No saved session for this project")?;
        let tx = db.transaction()?;
        let saved = tx
            .query_row(
                "SELECT id, last_turn_id FROM sessions
             WHERE project = ?1 AND (?2 IS NULL OR id = ?2)
             ORDER BY last_turn_id DESC LIMIT 1",
                params![self.project()?, id],
                |row| {
                    Ok(Saved {
                        id: row.get(0)?,
                        last_turn: row.get(1)?,
                    })
                },
            )
            .optional()?
            .context("No saved session for this project")?;

        let mut statement =
            tx.prepare("SELECT prompt, parts FROM turns WHERE session_id = ?1 ORDER BY id")?;
        let mut rows = statement.query([&saved.id])?;
        let mut turns = Vec::new();
        while let Some(row) = rows.next()? {
            turns.push(Turn {
                prompt: row.get(0)?,
                parts: serde_json::from_str(&row.get::<_, String>(1)?)
                    .context("Invalid transcript in session database")?,
            });
        }
        Ok(Session {
            turns,
            saved: Some(saved),
            ..Session::default()
        })
    }

    fn existing(&self) -> Result<Option<Connection>> {
        if !self.db.try_exists()? && !self.legacy.try_exists()? {
            return Ok(None);
        }
        self.open().map(Some)
    }

    /// Keep the full ID ready to copy into --session. A multiline prompt
    /// occupies one row even when the first message came from piped input.
    pub fn list_names(&self) -> Result<String> {
        let Some(db) = self.existing()? else {
            return Ok(NO_SESSIONS.into());
        };
        let mut statement = db.prepare(
            "SELECT s.id, s.title,
                    CASE WHEN (SELECT count(*) FROM turns WHERE session_id = s.id) < ?2
                         THEN (SELECT prompt FROM turns WHERE session_id = s.id ORDER BY id LIMIT 1)
                    END
             FROM sessions AS s WHERE s.project = ?1 ORDER BY s.last_turn_id DESC",
        )?;
        let mut rows = statement.query(params![self.project()?, HISTORY as i64])?;
        let mut output = String::new();
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let title: String = row.get(1)?;
            let first: Option<String> = row.get(2)?;
            // Older databases saved a preview. Recover the first prompt when
            // the history is short enough to know it hasn't rolled over.
            let prompt = first.filter(|text| preview(text) == title).unwrap_or(title);
            let name = prompt
                .replace("\r\n", " ")
                .replace(['\r', '\n', '\t', '\u{2028}', '\u{2029}'], " ");
            if output.is_empty() {
                output.push_str(&format!(
                    "{:<width$}  name",
                    "session_id",
                    width = id::WIDTH
                ));
            }
            output.push_str(&format!("\n{id}  {name}"));
        }
        if output.is_empty() {
            output.push_str(NO_SESSIONS);
        }
        Ok(output)
    }

    /// List short previews without deserializing every transcript. Use the
    /// same plain text for the one-shot CLI and the TUI's sessions panel.
    pub fn list(&self) -> Result<String> {
        let Some(db) = self.existing()? else {
            return Ok(NO_SESSIONS.into());
        };
        let mut statement = db.prepare(
            "SELECT id, datetime(updated_at, 'unixepoch'), substr(title, 1, 80)
             FROM sessions WHERE project = ?1 ORDER BY last_turn_id DESC",
        )?;
        let mut rows = statement.query([self.project()?])?;
        let mut lines = Vec::new();
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let updated: String = row.get(1)?;
            let title: String = row.get(2)?;
            lines.push(format!("{id}  {updated} UTC  ·  {}", preview(&title)));
        }
        Ok(if lines.is_empty() {
            NO_SESSIONS.into()
        } else {
            lines.join("\n")
        })
    }

    pub fn save(&self, session: &mut Session) -> Result<()> {
        if session.pending == 0 {
            return Ok(());
        }
        let mut db = self.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let saved = self.append(&tx, session)?;
        tx.commit()?;
        // Only advance the in-memory cursor after commit. A failed write
        // leaves the pending turns available for the next save attempt.
        session.saved = Some(saved);
        session.pending = 0;
        session.original_prompt = None;
        Ok(())
    }

    fn append(&self, tx: &Transaction<'_>, session: &Session) -> Result<Saved> {
        let project = self.project()?;
        let (id, count) = if let Some(saved) = &session.saved {
            // Two clients may resume the same conversation. Reject a stale
            // continuation rather than silently mixing divergent histories.
            let current = tx
                .query_row(
                    "SELECT last_turn_id FROM sessions WHERE id = ?1 AND project = ?2",
                    params![saved.id, project],
                    |row| row.get::<_, i64>(0),
                )
                .optional()?;
            ensure!(
                current == Some(saved.last_turn),
                "Session {} changed elsewhere. Resume it again before continuing.",
                saved.id
            );
            (saved.id.clone(), session.pending)
        } else {
            let first = session
                .turns
                .first()
                .context("Cannot save an empty session")?;
            // Preserve the first prompt independently of the rolling turn window.
            let id = id::generate()?;
            tx.execute(
                "INSERT INTO sessions(id, project, title) VALUES (?1, ?2, ?3)",
                params![
                    id,
                    project,
                    session.original_prompt.as_ref().unwrap_or(&first.prompt)
                ],
            )?;
            (id, session.turns.len().min(HISTORY))
        };

        let mut insert =
            tx.prepare("INSERT INTO turns(session_id, prompt, parts) VALUES (?1, ?2, ?3)")?;
        for turn in &session.turns[session.turns.len() - count..] {
            insert.execute(params![
                id,
                turn.prompt,
                serde_json::to_string(&turn.parts)?
            ])?;
        }
        let last_turn = tx.last_insert_rowid();
        tx.execute(
            "UPDATE sessions SET last_turn_id = ?1, updated_at = unixepoch() WHERE id = ?2",
            params![last_turn, id],
        )?;
        tx.execute(
            "DELETE FROM turns WHERE session_id = ?1 AND id IN
             (SELECT id FROM turns WHERE session_id = ?1 ORDER BY id DESC LIMIT -1 OFFSET ?2)",
            params![id, HISTORY as i64],
        )?;
        Ok(Saved { id, last_turn })
    }
}

/// Change both sides of the foreign key in one transaction. Keep turn IDs
/// intact because they determine recency and detect concurrent saves.
fn migrate_session_ids(tx: &Transaction<'_>) -> Result<()> {
    tx.execute_batch(
        "CREATE TEMP TABLE session_ids (old_id INTEGER PRIMARY KEY, new_id TEXT NOT NULL UNIQUE);",
    )?;
    {
        let mut sessions =
            tx.prepare("SELECT id, created_at FROM sessions ORDER BY created_at, id")?;
        let mut mapping = tx.prepare("INSERT INTO session_ids VALUES (?1, ?2)")?;
        let mut rows = sessions.query([])?;
        while let Some(row) = rows.next()? {
            let old_id: i64 = row.get(0)?;
            let seconds: i64 = row.get(1)?;
            let millis = u64::try_from(seconds)?
                .checked_mul(1000)
                .context("Invalid session creation time")?;
            mapping.execute(params![old_id, id::generate_at(millis)?])?;
        }
    }
    tx.execute_batch(
        "ALTER TABLE sessions RENAME TO sessions_v1;
         ALTER TABLE turns RENAME TO turns_v1;
         DROP INDEX sessions_by_project;
         DROP INDEX turns_by_session;",
    )?;
    tx.execute_batch(include_str!("schema.sql"))?;
    // A missing mapping yields NULL and aborts the migration rather than
    // silently discarding a turn whose parent is missing.
    tx.execute_batch(
        "INSERT INTO sessions (id, project, title, created_at, updated_at, last_turn_id)
         SELECT (SELECT new_id FROM session_ids WHERE old_id = s.id),
                project, title, created_at, updated_at, last_turn_id FROM sessions_v1 AS s;
         INSERT INTO turns (id, session_id, prompt, parts)
         SELECT id, (SELECT new_id FROM session_ids WHERE old_id = t.session_id),
                prompt, parts FROM turns_v1 AS t;
         DROP TABLE turns_v1;
         DROP TABLE sessions_v1;
         DROP TABLE session_ids;",
    )?;
    Ok(())
}
