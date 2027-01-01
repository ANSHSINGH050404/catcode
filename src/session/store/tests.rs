use super::*;
use crate::session::Part;

fn conversation(prompt: &str) -> Session {
    let mut session = Session::default();
    let mut turn = Turn::new(prompt.to_owned());
    turn.push_text("Before");
    turn.parts.push(Part::Tool {
        label: "Read résumé.rs".into(),
        success: false,
    });
    turn.push_text("After 🐈");
    session.finish(turn);
    session
}

// Keep this fixture independent of schema.sql so it exercises upgrades from
// the original integer keys, including conversations from another project.
const V1: &str = r#"
    CREATE TABLE sessions (
        id INTEGER PRIMARY KEY, project TEXT NOT NULL, title TEXT NOT NULL,
        created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, last_turn_id INTEGER NOT NULL
    ) STRICT;
    CREATE INDEX sessions_by_project ON sessions(project, last_turn_id DESC);
    CREATE TABLE turns (
        id INTEGER PRIMARY KEY,
        session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
        prompt TEXT NOT NULL, parts TEXT NOT NULL
    ) STRICT;
    CREATE INDEX turns_by_session ON turns(session_id, id);
    INSERT INTO sessions VALUES
        (1, 'a', 'first', 1700000000, 1700000002, 3),
        (2, 'b', 'other', 1700000000, 1700000001, 2);
    INSERT INTO turns VALUES
        (1, 1, 'first', '[{"Text":"reply"}]'),
        (2, 2, 'other', '[]'),
        (3, 1, 'again', '[]');
    PRAGMA user_version = 1;
"#;

#[test]
fn migrates_numeric_ids_once_and_preserves_history_across_projects() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::at(Path::new("a"), dir.path());
    let other = Store::at(Path::new("b"), dir.path());
    Connection::open(&store.db)?.execute_batch(V1)?;

    let mut chat = store.load(None)?;
    let id = id::parse_id(chat.id().unwrap()).unwrap();
    assert_eq!(chat.turns.len(), 2);
    assert_eq!(chat.turns[0].prompt, "first");
    assert_eq!(chat.messages()[1]["content"], "reply");
    assert_eq!(chat.turns[1].prompt, "again");
    assert!(store.list_names()?.ends_with(&format!("{id}  first")));
    let second = other.load(None)?;
    assert_ne!(chat.id(), second.id());
    assert_eq!(second.turns[0].prompt, "other");
    assert!(other.load(Some(&id)).is_err());

    chat.finish(Turn::new("continued".into()));
    store.save(&mut chat)?;
    let resumed = store.load(Some(&id))?;
    assert_eq!(resumed.turns[2].prompt, "continued");
    assert_eq!(resumed.id(), Some(id.as_str()));
    let db = store.open()?;
    assert_eq!(
        db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?,
        2
    );
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    Ok(())
}

#[test]
fn failed_id_upgrade_leaves_the_original_database_intact() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::at(Path::new("a"), dir.path());
    let db = Connection::open(&store.db)?;
    db.execute_batch(V1)?;
    db.pragma_update(None, "foreign_keys", false)?;
    db.execute("INSERT INTO turns VALUES (4, 999, 'orphan', '[]')", [])?;

    assert!(store.load(None).is_err());
    assert_eq!(
        db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?,
        1
    );
    let original: i64 = db.query_row("SELECT session_id FROM turns WHERE id = 4", [], |r| {
        r.get(0)
    })?;
    assert_eq!(original, 999);
    db.execute("DELETE FROM turns WHERE id = 4", [])?;
    assert_eq!(store.load(None)?.turns.len(), 2);
    Ok(())
}

#[test]
fn imports_legacy_once_even_if_a_new_chat_is_saved_first() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::at(Path::new("my project"), dir.path());
    let original = conversation("legacy");
    let bytes = serde_json::to_vec(&(&store.root, &original))?;
    fs::create_dir_all(store.legacy.parent().unwrap())?;
    fs::write(&store.legacy, &bytes)?;

    let mut new = conversation("new");
    store.save(&mut new)?;
    assert_eq!(store.load(None)?.id(), new.id());
    let names = store.list_names()?;
    let old_id = names
        .lines()
        .find(|row| row.ends_with("  legacy"))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap();
    let legacy = store.load(Some(old_id))?;
    assert_eq!(
        serde_json::to_value(legacy)?,
        serde_json::to_value(original)?
    );
    assert_eq!(store.list()?.lines().count(), 2);
    assert_eq!(fs::read(&store.legacy)?, bytes);
    assert_eq!(&fs::read(&store.db)?[..16], b"SQLite format 3\0");
    Ok(())
}

#[test]
fn rejects_mismatched_and_broken_legacy_files_without_consuming_them() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::at(Path::new("current"), dir.path());
    fs::create_dir_all(store.legacy.parent().unwrap())?;
    for bytes in [
        serde_json::to_vec(&("foreign", conversation("secret")))?,
        b"bad json".to_vec(),
    ] {
        fs::write(&store.legacy, &bytes)?;
        assert!(store.load(None).is_err());
        assert_eq!(fs::read(&store.legacy)?, bytes);
    }
    fs::write(
        &store.legacy,
        serde_json::to_vec(&("current", conversation("restored")))?,
    )?;
    assert_eq!(store.load(None)?.turns[0].prompt, "restored");
    Ok(())
}

#[test]
fn saves_only_completed_new_turns_and_trims_each_conversation_separately() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::at(Path::new("a"), dir.path());
    let mut session = Session::default();
    store.save(&mut session)?;
    assert!(!store.db.exists());
    let mut other = conversation("unrelated");
    store.save(&mut other)?;
    for n in 0..HISTORY {
        session.finish(Turn::new(n.to_string()));
    }
    store.save(&mut session)?;
    session.finish(Turn::new("next".into()));
    session.finish(Turn::new("last".into()));
    store.save(&mut session)?;
    store.save(&mut session)?;
    let loaded = store.load(None)?;
    assert_eq!(loaded.id(), session.id());
    assert_eq!(loaded.turns.len(), HISTORY);
    assert_eq!(loaded.turns[0].prompt, "2");
    assert_eq!(loaded.turns[HISTORY - 2].prompt, "next");
    assert_eq!(loaded.turns[HISTORY - 1].prompt, "last");
    assert_eq!(store.load(other.id())?.turns.len(), 1);
    assert_eq!(store.list()?.lines().count(), 2);
    Ok(())
}

#[test]
fn names_survive_turn_eviction_and_are_scoped_to_the_project() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::at(Path::new("a"), dir.path());
    let other = Store::at(Path::new("b"), dir.path());
    other.save(&mut conversation("different project"))?;
    for save_first in [true, false] {
        let mut session = conversation("first prompt\nsecond line");
        if save_first {
            store.save(&mut session)?;
        }
        for n in 0..HISTORY {
            session.finish(Turn::new(format!("follow up {n}")));
        }
        store.save(&mut session)?;
    }
    let names = store.list_names()?;
    assert_eq!(names.matches("first prompt second line").count(), 2);
    assert!(!names.contains("different project") && !names.contains("follow up"));
    Ok(())
}

#[test]
fn list_expands_old_sqlite_previews_when_the_first_turn_is_available() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::at(Path::new("a"), dir.path());
    store.save(&mut conversation("first\nsecond"))?;
    store
        .open()?
        .execute("UPDATE sessions SET title = 'first'", [])?;
    assert!(store.list_names()?.ends_with("first second"));
    Ok(())
}

#[test]
fn concurrent_writers_cannot_merge_two_different_continuations() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::at(Path::new("a"), dir.path());
    let mut first = conversation("start");
    store.save(&mut first)?;
    let mut stale = store.load(None)?;
    first.finish(Turn::new("accepted".into()));
    stale.finish(Turn::new("stale".into()));
    store.save(&mut first)?;
    assert!(
        store
            .save(&mut stale)
            .unwrap_err()
            .to_string()
            .contains("changed elsewhere")
    );
    let loaded = store.load(None)?;
    assert_eq!(loaded.turns.len(), 2);
    assert_eq!(loaded.turns[1].prompt, "accepted");
    Ok(())
}

#[test]
fn failed_transaction_rolls_back_and_can_be_retried_without_duplicates() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::at(Path::new("a"), dir.path());
    let db = store.open()?;
    db.execute_batch(
        "CREATE TRIGGER fail_save BEFORE UPDATE ON sessions
        BEGIN SELECT RAISE(ABORT, 'test failure'); END;",
    )?;
    let mut session = conversation("recoverable");
    assert!(store.save(&mut session).is_err());
    assert!(session.id().is_none());
    for table in ["sessions", "turns"] {
        let count: i64 = db.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
            row.get(0)
        })?;
        assert_eq!(count, 0);
    }
    db.execute_batch("DROP TRIGGER fail_save")?;
    session.finish(Turn::new("follow up".into()));
    store.save(&mut session)?;
    assert_eq!(store.load(None)?.turns.len(), 2);
    Ok(())
}

#[test]
fn refuses_newer_schema_without_rewriting_it() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::at(Path::new("project"), dir.path());
    Connection::open(&store.db)?.pragma_update(None, "user_version", 999)?;
    let original = fs::read(&store.db)?;
    assert!(store.save(&mut conversation("test")).is_err());
    assert_eq!(fs::read(&store.db)?, original);
    Ok(())
}
