use super::*;
use crate::{provider::Provider, session::Part, workspace::Workspace};
use ratatui::{Terminal, backend::TestBackend, layout::Position};
use tokio::sync::oneshot;

fn app() -> Result<App> {
    let agent = Agent {
        provider: Provider::new(Some("test-model".into()))?,
        workspace: Workspace::open(std::path::Path::new("."))?,
        mode: Mode::Build,
    };
    Ok(App::new(agent, Session::default(), None))
}

fn draw(app: &mut App, w: u16, h: u16) -> Result<(String, Position)> {
    let mut terminal = Terminal::new(TestBackend::new(w, h))?;
    terminal.draw(|f| view::draw(f, app))?;
    let backend = terminal.backend();
    let lines = backend
        .buffer()
        .content
        .chunks(w as usize)
        .map(|row| {
            let line = row.iter().map(|cell| cell.symbol()).collect::<String>();
            line.trim_end().to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n");
    Ok((lines, backend.cursor_position()))
}

fn press(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

#[test]
fn home_modes_help_model_and_cursor() -> Result<()> {
    let mut app = app()?;
    let (home, cursor) = draw(&mut app, 80, 24)?;
    assert!(home.contains("Ask cat to build"));
    assert!(home.contains("Build   test-model"));
    assert!(home.contains("enter send"));
    app.editor.insert("猫e\u{301}");
    let (_, after) = draw(&mut app, 80, 24)?;
    assert_eq!(after.x, cursor.x + 3);
    app.editor.take();
    app.key(press(KeyCode::Tab));
    assert!(draw(&mut app, 80, 24)?.0.contains("Plan   test-model"));
    app.editor.insert("/model demo-2");
    app.key(press(KeyCode::Enter));
    assert_eq!(app.agent.provider.model, "demo-2");
    app.editor.insert("/help");
    app.key(press(KeyCode::Enter));
    assert!(draw(&mut app, 80, 24)?.0.contains("/resume"));
    app.key(press(KeyCode::Esc));
    assert!(!app.help);
    app.editor.insert("/quit");
    assert!(app.key(press(KeyCode::Enter)));
    Ok(())
}

#[test]
fn resizing_keeps_cursor_visible_and_wraps_multiline_input() -> Result<()> {
    let mut app = app()?;
    app.editor
        .insert(&"wrap 猫 around a long line\n".repeat(10));
    app.editor.insert("tail");
    for (w, h) in [(32, 10), (42, 12), (56, 17), (100, 28), (160, 55)] {
        let (screen, pos) = draw(&mut app, w, h)?;
        assert!(screen.contains("tail"), "{w}x{h}\n{screen}");
        assert!(pos.x < w && pos.y < h);
    }
    assert!(draw(&mut app, 21, 6)?.0.contains("Enlarge"));
    Ok(())
}

#[test]
fn history_scrolls_from_latest_to_oldest_and_new_resets_it() -> Result<()> {
    let mut app = app()?;
    for i in 1..=10 {
        let mut turn = Turn::new(format!("question {i}"));
        turn.parts.push(Part::Tool {
            label: "Read file".into(),
            success: true,
        });
        turn.push_text(&format!("answer {i}"));
        app.session.finish(turn);
    }
    let screen = draw(&mut app, 80, 20)?.0;
    assert!(screen.contains("answer 10") && screen.contains("✓ Read file"));
    assert!(!screen.contains("question 2"));
    app.key(KeyEvent::new(KeyCode::Home, KeyModifiers::CONTROL));
    let screen = draw(&mut app, 80, 20)?.0;
    assert!(screen.contains("question 1"));
    assert!(!screen.contains("answer 10"));
    app.editor.insert("/new");
    app.submit();
    assert!(app.session.turns.is_empty());
    assert_eq!(app.scroll, 0);
    Ok(())
}

#[test]
fn an_interrupted_turn_is_visible_but_never_replayed() -> Result<()> {
    let mut app = app()?;
    let mut turn = Turn::new("change this file".into());
    turn.parts.push(Part::Tool {
        label: "Edit hello.rs".into(),
        success: true,
    });
    turn.push_text("Partial text");
    app.interrupt(turn, "Stream closed".into());
    let screen = draw(&mut app, 80, 24)?.0;
    assert!(screen.contains("✓ Edit hello.rs") && screen.contains("Interrupted"));
    assert!(app.session.messages().is_empty());
    app.editor.insert("/new");
    app.submit();
    assert!(app.interrupted.is_none());
    Ok(())
}

#[test]
fn approvals_must_render_before_accepting_a_fresh_key() -> Result<()> {
    let mut app = app()?;
    let (answer, mut rx) = oneshot::channel();
    app.update(Update::Review(Review {
        label: "Write main.rs".into(),
        preview: format!("+first\n{}+last", "+line\n".repeat(30)),
        answer,
    }));
    app.key(press(KeyCode::Char('y')));
    assert!(rx.try_recv().is_err());
    draw(&mut app, 20, 6)?;
    app.key(press(KeyCode::Char('y')));
    assert!(rx.try_recv().is_err());
    let preview = draw(&mut app, 80, 24)?.0;
    assert!(preview.contains("Write main.rs?") && preview.contains("+first"));
    let mut repeat = press(KeyCode::Char('y'));
    repeat.kind = KeyEventKind::Repeat;
    app.key(repeat);
    assert!(rx.try_recv().is_err());
    app.key(press(KeyCode::PageDown));
    assert!(draw(&mut app, 80, 24)?.0.contains("+last"));
    app.key(press(KeyCode::Enter));
    assert!(!rx.try_recv()?);
    Ok(())
}
