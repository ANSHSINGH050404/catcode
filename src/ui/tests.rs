use super::*;
use crate::{provider::Provider, session::Part, workspace::Workspace};
use ratatui::{Terminal, backend::TestBackend, layout::Position};
use tokio::sync::oneshot;

fn app() -> Result<App> {
    let agent = Agent {
        interactive: true,
        provider: Provider::for_test(crate::provider::Service::OpenAI, "test-model"),
        workspace: Workspace::open(std::path::Path::new("."))?,
        mode: Mode::Build,
        extensions: crate::extensions::Extensions::load(None)?.into(),
        tasks: None,
    };
    Ok(App::new(
        agent,
        Session::default(),
        None,
        crate::theme::Theme::default(),
        None,
    ))
}

fn type_text(app: &mut App, text: &str) {
    for ch in text.chars() {
        app.key(press(KeyCode::Char(ch)));
    }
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

fn close_dialog(app: &mut App) {
    if app.key_input.is_some() || app.picker.is_some() {
        app.key(press(KeyCode::Esc));
    }
    assert!(app.key_input.is_none() && app.picker.is_none());
}

fn model(id: &str, tools: Option<bool>) -> crate::provider::Model {
    crate::provider::Model {
        id: id.to_owned(),
        name: None,
        tools,
    }
}

fn model_picker_requesting(app: &App) -> bool {
    app.picker
        .as_ref()
        .is_some_and(|picker| picker.menu == Menu::Models && picker.request.is_some())
}

fn model_picker_cached(app: &App) -> bool {
    app.picker
        .as_ref()
        .is_some_and(|picker| picker.menu == Menu::Models && picker.request.is_none())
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
fn markdown_responses_render_formatted_text_and_code() -> Result<()> {
    let mut app = app()?;
    let mut turn = crate::session::Turn::new("show formatting".into());
    turn.push_text(
        "# Guide\n\nSome **bold** and `code`.\n\n- first item\n- second item\n\n```rust\nfn main() {}\n```",
    );
    app.session.finish(turn);
    let (screen, _) = draw(&mut app, 120, 40)?;
    assert!(screen.contains("Guide"));
    assert!(screen.contains("Some bold and code."));
    assert!(screen.contains("• first item"));
    assert!(screen.contains("rust"));
    assert!(screen.contains("fn main() {}"));
    assert!(!screen.contains("```"));
    assert!(!screen.contains("**"));
    assert!(!screen.contains("# Guide"));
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
    app.interrupt(turn, "Stream closed".into(), true);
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

#[test]
fn slash_picker_filters_completes_and_applies_models() -> Result<()> {
    let mut app = app()?;
    type_text(&mut app, "/");
    let screen = draw(&mut app, 80, 24)?.0;
    assert!(
        screen.contains("Commands") && screen.contains("/model") && screen.contains("/provider")
    );
    type_text(&mut app, "mo");
    let screen = draw(&mut app, 80, 24)?.0;
    assert!(screen.contains("/model") && !screen.contains("/provider"));
    app.key(press(KeyCode::Tab));
    assert_eq!(app.editor.text, "/model ");
    assert!(app.picker.is_none());
    app.key(press(KeyCode::Enter));
    let screen = draw(&mut app, 80, 24)?.0;
    assert!(app.editor.text.is_empty());
    assert!(
        screen.contains("Models")
            && screen.contains("test-model")
            && screen.contains("gpt-4o-mini")
    );
    type_text(&mut app, "4o");
    app.key(press(KeyCode::Enter));
    assert_eq!(app.agent.provider.model, "gpt-4o-mini");
    assert!(app.picker.is_none());
    assert!(app.editor.text.is_empty());

    type_text(&mut app, "/");
    app.key(press(KeyCode::Esc));
    assert!(app.editor.text.is_empty());
    assert!(app.picker.is_none());

    type_text(&mut app, "/help");
    app.key(press(KeyCode::Enter));
    assert!(app.help);
    let help = draw(&mut app, 100, 30)?.0;
    assert!(help.contains("/connect") && help.contains("GEMINI_API_KEY"));
    assert!(help.contains("/theme"));
    app.key(press(KeyCode::Esc));
    assert!(!app.help);
    Ok(())
}

#[test]
fn theme_picker_filters_applies_and_persists() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut app = app()?;
    app.theme_store = Some(crate::theme::ThemeStore::at(tmp.path()));
    type_text(&mut app, "/the");
    assert!(draw(&mut app, 80, 24)?.0.contains("/theme"));
    type_text(&mut app, "me");
    app.key(press(KeyCode::Enter));
    assert_eq!(
        app.picker.as_ref().map(|picker| picker.menu),
        Some(Menu::Themes)
    );
    let screen = draw(&mut app, 80, 24)?.0;
    assert!(
        screen.contains("Themes")
            && screen.contains("opencode")
            && screen.contains("tokyo-night")
            && screen.contains("nord")
    );
    type_text(&mut app, "tokyo");
    assert!(draw(&mut app, 80, 24)?.0.contains("tokyo-night"));
    app.key(press(KeyCode::Enter));
    assert!(app.picker.is_none());
    assert!(app.editor.text.is_empty());
    assert_eq!(app.theme.name, "tokyo-night");
    assert_eq!(app.theme.bg, ratatui::style::Color::Rgb(26, 27, 38));
    let notice = app.notice.as_deref().unwrap_or_default();
    assert!(notice.contains("Theme") && notice.contains("tokyo-night"));
    let settings: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(tmp.path().join("settings.json"))?)?;
    assert_eq!(settings["theme"], "tokyo-night");

    app.fill("/theme missing");
    app.key(press(KeyCode::Enter));
    assert_eq!(app.theme.name, "tokyo-night");
    assert!(app.notice_error);
    assert!(app.notice.as_deref().unwrap().contains("Choose a theme"));
    Ok(())
}

#[test]
fn theme_picker_previews_highlighted_theme_and_restores_on_cancel() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut app = app()?;
    app.theme_store = Some(crate::theme::ThemeStore::at(tmp.path()));
    app.fill("/theme ");
    assert_eq!(app.theme.name, "opencode");
    let screen = draw(&mut app, 80, 24)?.0;
    assert!(
        screen.contains("Preview")
            && screen.contains("Current")
            && screen.contains("Build")
            && screen.contains("Plan")
            && screen.contains("error")
    );
    app.key(press(KeyCode::Down));
    assert_eq!(app.theme.name, "tokyo-night");
    let screen = draw(&mut app, 80, 24)?.0;
    assert!(screen.contains("Preview") && screen.contains("Enter to apply"));
    assert!(!tmp.path().join("settings.json").exists());
    let narrow = draw(&mut app, 64, 24)?.0;
    assert!(narrow.contains("tokyo-night") && narrow.contains("Themes"));
    app.key(press(KeyCode::Down));
    assert_eq!(app.theme.name, "catppuccin");
    app.key(press(KeyCode::Up));
    assert_eq!(app.theme.name, "tokyo-night");
    app.key(press(KeyCode::Esc));
    assert_eq!(app.theme.name, "opencode");
    assert!(app.picker.is_none());
    assert!(!tmp.path().join("settings.json").exists());

    app.fill("/theme dr");
    assert_eq!(app.theme.name, "dracula");
    type_text(&mut app, "zzz");
    assert_eq!(app.theme.name, "opencode");
    app.key(press(KeyCode::Esc));
    assert_eq!(app.theme.name, "opencode");

    app.fill("/theme ");
    app.key(press(KeyCode::Down));
    app.key(press(KeyCode::Enter));
    assert_eq!(app.theme.name, "tokyo-night");
    assert!(app.theme_before_preview.is_none());
    assert!(app.picker.is_none());
    let settings: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(tmp.path().join("settings.json"))?)?;
    assert_eq!(settings["theme"], "tokyo-night");

    // Opening the picker with `/theme` must not lose the saved theme while
    // the first row is being previewed.
    app.apply_theme(crate::theme::Theme::parse("nord")?);
    app.fill("/theme");
    app.key(press(KeyCode::Enter));
    assert_eq!(
        app.picker.as_ref().map(|picker| picker.menu),
        Some(Menu::Themes)
    );
    assert_eq!(app.theme.name, "opencode");
    app.key(press(KeyCode::Esc));
    assert_eq!(app.theme.name, "nord");
    Ok(())
}

#[test]
fn selected_theme_recolors_chrome_transcript_and_markdown() -> Result<()> {
    let mut app = app()?;
    app.theme = crate::theme::Theme::parse("dracula")?;
    let mut turn = Turn::new("question".into());
    turn.push_text("# Heading\n\n`code`");
    app.session.finish(turn);
    let mut terminal = Terminal::new(TestBackend::new(100, 30))?;
    terminal.draw(|f| view::draw(f, &mut app))?;
    let buffer = terminal.backend().buffer();
    assert_eq!(buffer.content[0].bg, app.theme.bg);
    let find = |symbol: &str| {
        buffer
            .content
            .iter()
            .find(|cell| cell.symbol() == symbol)
            .unwrap_or_else(|| panic!("missing {symbol:?} on screen"))
    };
    assert_eq!(find("H").fg, app.theme.accent);
    assert_eq!(find("Y").fg, app.theme.success);
    assert_eq!(find("─").fg, app.theme.border);
    Ok(())
}

#[test]
fn connect_masks_the_key_and_rejects_whitespace() -> Result<()> {
    let mut app = app()?;
    assert!(!app.agent.provider.ready());
    type_text(&mut app, "/connect");
    app.key(press(KeyCode::Enter));
    assert!(app.key_input.is_some());
    let screen = draw(&mut app, 80, 24)?.0;
    assert!(screen.contains("OpenAI key") && screen.contains("Paste or type key"));

    app.key(press(KeyCode::Char(' ')));
    assert!(app.key_input.as_ref().unwrap().invalid);
    app.key(press(KeyCode::Enter));
    assert!(app.key_input.is_some());
    assert!(!app.agent.provider.ready());
    assert!(draw(&mut app, 80, 24)?.0.contains("without spaces"));

    for ch in "sk-secret".chars() {
        app.key(press(KeyCode::Char(ch)));
    }
    let screen = draw(&mut app, 80, 24)?.0;
    assert!(!screen.contains("sk-secret"));
    assert!(screen.contains("•••••••••"));
    app.key(press(KeyCode::Enter));
    assert!(app.key_input.is_none());
    assert!(app.agent.provider.ready());
    assert!(app.notice.as_deref().unwrap().contains("OpenAI key set"));
    assert!(!app.editor.text.contains("secret"));
    assert!(
        !app.session
            .turns
            .iter()
            .any(|turn| turn.prompt.contains("secret"))
    );
    let picker = app.picker.as_ref().unwrap();
    assert_eq!(picker.menu, Menu::Models);
    assert!(picker.request.is_some());
    app.key(press(KeyCode::Esc));
    assert!(app.picker.is_none());
    assert!(
        app.decided_providers
            .contains(&crate::provider::Service::OpenAI)
    );

    type_text(&mut app, "/connect");
    app.key(press(KeyCode::Enter));
    app.key(press(KeyCode::Esc));
    assert!(app.key_input.is_none());
    Ok(())
}

#[test]
fn connect_saves_the_key_to_auth_json() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut app = app()?;
    app.agent.provider = Provider::for_test_with_auth(
        crate::provider::Service::OpenAI,
        "test-model",
        "https://api.openai.com/v1/",
        tmp.path(),
    );
    type_text(&mut app, "/connect");
    app.key(press(KeyCode::Enter));
    app.paste("sk-saved\n");
    app.key(press(KeyCode::Enter));
    assert!(app.key_input.is_none());
    assert!(app.agent.provider.ready());
    assert!(app.notice.as_deref().unwrap().contains("OpenAI key saved"));
    let picker = app.picker.as_ref().expect("model picker");
    assert_eq!(picker.menu, Menu::Models);
    assert!(picker.request.is_some());
    let raw: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(tmp.path().join("auth.json"))?)?;
    assert_eq!(raw["openai"]["type"], "api");
    assert_eq!(raw["openai"]["key"], "sk-saved");
    assert_eq!(raw["openai"]["base"], "https://api.openai.com/v1/");
    assert!(!raw.to_string().contains("test-model"));
    Ok(())
}

#[test]
fn provider_picker_switches_and_restores_saved_sessions() -> Result<()> {
    let mut app = app()?;
    app.fill("/provider ");
    let screen = draw(&mut app, 80, 24)?.0;
    assert!(screen.contains("Providers"));
    for service in ["Gemini", "OpenRouter", "OpenAI", "Custom"] {
        assert!(screen.contains(service), "{screen}");
    }
    app.key(press(KeyCode::Enter));
    assert_eq!(app.agent.provider.service, crate::provider::Service::Gemini);
    assert_eq!(app.agent.provider.model, "gemini-flash-latest");
    assert!(app.notice.as_deref().unwrap().contains("Gemini"));
    assert_eq!(app.saved_providers.len(), 1);
    close_dialog(&mut app);

    app.fill("/provider openai");
    app.key(press(KeyCode::Enter));
    assert_eq!(app.agent.provider.service, crate::provider::Service::OpenAI);
    assert_eq!(app.agent.provider.model, "test-model");
    assert_eq!(app.saved_providers.len(), 1);
    assert_eq!(
        app.saved_providers[0].service,
        crate::provider::Service::Gemini
    );
    close_dialog(&mut app);

    app.fill("/provider nope");
    app.key(press(KeyCode::Enter));
    assert!(app.notice.as_deref().unwrap().contains("Choose gemini"));
    assert_eq!(app.agent.provider.service, crate::provider::Service::OpenAI);
    Ok(())
}

#[test]
fn choosing_an_unconfigured_provider_opens_the_key_dialog() -> Result<()> {
    let mut app = app()?;
    app.fill("/provider openai");
    app.key(press(KeyCode::Enter));
    assert!(app.key_input.is_some());
    let screen = draw(&mut app, 80, 24)?.0;
    assert!(screen.contains("Connect") && screen.contains("OpenAI key"));
    assert!(screen.contains("Paste or type key") && screen.contains("OPENAI_API_KEY"));

    app.paste("sk-pasted-key\n");
    let screen = draw(&mut app, 80, 24)?.0;
    assert!(!screen.contains("sk-pasted-key"));
    assert!(screen.contains(&"•".repeat(13)));
    app.key(press(KeyCode::Enter));
    assert!(app.key_input.is_none());
    assert!(app.agent.provider.ready());
    assert!(app.notice.as_deref().unwrap().contains("OpenAI key set"));
    let picker = app.picker.as_ref().unwrap();
    assert_eq!(picker.menu, Menu::Models);
    assert!(picker.request.is_some());
    Ok(())
}

#[test]
fn model_picker_orders_all_models_filters_and_uses_exact_ids() -> Result<()> {
    let mut app = app()?;
    app.agent.provider.set_key("test-key")?;
    app.fill("/model");
    app.key(press(KeyCode::Enter));
    assert!(model_picker_requesting(&app));
    assert!(
        app.picker
            .as_ref()
            .unwrap()
            .items
            .iter()
            .any(|item| item.label == "test-model" && item.detail == "Current")
    );
    app.listed_models(Ok(vec![
        model("zeta", Some(false)),
        model("tool-b", Some(true)),
        model("NoTools", Some(false)),
        model("alpha", Some(false)),
        model("test-model", Some(false)),
        model("tool-a", None),
        model("beta", Some(true)),
        model("zeta", Some(false)),
    ]));
    let picker = app.picker.as_ref().unwrap();
    let labels: Vec<_> = picker.items.iter().map(|i| i.label.as_str()).collect();
    assert_eq!(
        labels,
        [
            "test-model",
            "beta",
            "tool-a",
            "tool-b",
            "alpha",
            "NoTools",
            "zeta"
        ]
    );
    assert_eq!(picker.items[0].detail, "Current · no tools");
    assert_eq!(picker.items[4].detail, "no tools");
    assert!(picker.items[1].detail.is_empty());
    assert!(
        app.model_cache
            .contains_key(&crate::provider::Service::OpenAI)
    );

    let screen = draw(&mut app, 80, 24)?.0;
    assert!(screen.contains("Models · 7") && screen.contains("test-model"));
    app.paste("TOOL");
    let picker = app.picker.as_ref().unwrap();
    let labels: Vec<_> = picker.items.iter().map(|i| i.label.as_str()).collect();
    assert_eq!(labels, ["tool-a", "tool-b", "NoTools", "TOOL"]);
    assert!(draw(&mut app, 80, 24)?.0.contains("Models · 3"));

    app.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    app.paste("vendor/custom-model");
    let picker = app.picker.as_ref().unwrap();
    assert_eq!(picker.items.len(), 1);
    assert_eq!(picker.items[0].label, "vendor/custom-model");
    assert_eq!(picker.items[0].detail, "Use exact ID");
    app.key(press(KeyCode::Enter));
    assert_eq!(app.agent.provider.model, "vendor/custom-model");
    assert!(app.picker.is_none());
    Ok(())
}

#[test]
fn model_picker_shows_failures_and_retries_on_next_open() -> Result<()> {
    let mut app = app()?;
    app.agent.provider.set_key("test-key")?;
    type_text(&mut app, "/model");
    app.key(press(KeyCode::Enter));
    assert!(model_picker_requesting(&app));
    app.listed_models(Err(anyhow::anyhow!("offline")));
    assert!(
        !app.model_cache
            .contains_key(&crate::provider::Service::OpenAI)
    );
    app.paste("vendor/custom-model");
    let screen = draw(&mut app, 80, 24)?.0;
    assert!(screen.contains("unavailable") && screen.contains("Could not list models"));
    assert!(screen.contains("vendor/custom-model") && screen.contains("Use exact ID"));
    app.key(press(KeyCode::Esc));
    assert!(app.picker.is_none());
    assert!(
        app.decided_providers
            .contains(&crate::provider::Service::OpenAI)
    );

    type_text(&mut app, "/model");
    app.key(press(KeyCode::Enter));
    let picker = app.picker.as_ref().unwrap();
    assert!(picker.request.is_some() && !picker.failed);
    assert!(
        picker
            .items
            .iter()
            .any(|item| item.label == "test-model" && item.detail == "Current")
    );
    Ok(())
}

#[test]
fn reconnect_clears_model_cache_and_model_picker_uses_cache() -> Result<()> {
    let mut app = app()?;
    app.agent.provider.set_key("old-key")?;
    app.model_cache.insert(
        crate::provider::Service::OpenAI,
        vec![model("cached", Some(true))],
    );
    type_text(&mut app, "/model");
    app.key(press(KeyCode::Enter));
    assert!(model_picker_cached(&app));
    assert!(
        app.picker
            .as_ref()
            .unwrap()
            .items
            .iter()
            .any(|item| item.label == "cached")
    );
    app.key(press(KeyCode::Esc));

    type_text(&mut app, "/connect");
    app.key(press(KeyCode::Enter));
    assert!(app.key_input.is_some());
    app.paste("new-key");
    app.key(press(KeyCode::Enter));
    assert!(app.key_input.is_none());
    assert!(app.picker.is_none());
    assert!(
        !app.model_cache
            .contains_key(&crate::provider::Service::OpenAI)
    );

    type_text(&mut app, "/model");
    app.key(press(KeyCode::Enter));
    assert!(model_picker_requesting(&app));
    app.listed_models(Ok(vec![model("fresh", Some(true))]));
    assert!(
        app.model_cache
            .contains_key(&crate::provider::Service::OpenAI)
    );
    Ok(())
}

#[test]
fn switching_providers_auto_opens_models_until_a_decision_is_made() -> Result<()> {
    use crate::provider::{Provider, Service};

    let mut app = app()?;
    app.agent.provider.set_key("openai-key")?;
    type_text(&mut app, "/model chosen");
    app.key(press(KeyCode::Enter));
    assert_eq!(app.agent.provider.model, "chosen");
    assert!(app.decided_providers.contains(&Service::OpenAI));

    let mut gemini = Provider::for_test(Service::Gemini, "gemini-flash-latest");
    gemini.set_key("gemini-key")?;
    app.saved_providers.push(gemini);
    type_text(&mut app, "/provider gemini");
    app.key(press(KeyCode::Enter));
    assert_eq!(app.agent.provider.service, Service::Gemini);
    assert_eq!(
        app.picker.as_ref().map(|picker| picker.menu),
        Some(Menu::Models)
    );
    assert!(app.picker.as_ref().unwrap().request.is_some());
    app.key(press(KeyCode::Esc));
    assert!(app.picker.is_none());
    assert!(app.decided_providers.contains(&Service::Gemini));

    type_text(&mut app, "/provider openai");
    app.key(press(KeyCode::Enter));
    assert_eq!(app.agent.provider.service, Service::OpenAI);
    assert_eq!(app.agent.provider.model, "chosen");
    assert!(app.picker.is_none());

    type_text(&mut app, "/provider gemini");
    app.key(press(KeyCode::Enter));
    assert_eq!(app.agent.provider.service, Service::Gemini);
    assert!(app.picker.is_none());

    type_text(&mut app, "/model");
    app.key(press(KeyCode::Enter));
    assert_eq!(
        app.picker.as_ref().map(|picker| picker.menu),
        Some(Menu::Models)
    );
    Ok(())
}

#[test]
fn errors_show_as_a_top_right_toast_for_five_seconds() -> Result<()> {
    let mut app = app()?;
    app.notify_error(
        "Provider returned 402 Payment Required • Model error: This request requires more credits, or fewer max_tokens. You requested up to 65536 tokens, but can only afford 16000. To increase, visit https://openrouter.ai/settings/credits",
    );
    let until = app.notice_until.expect("toast deadline");
    assert!(until > Instant::now() && until <= Instant::now() + NOTICE_DURATION);
    assert!(app.notice_error);
    let (screen, _) = draw(&mut app, 80, 24)?;
    let top = screen.lines().take(7).collect::<Vec<_>>().join("\n");
    assert!(top.contains("Error") && top.contains("Provider returned 402"));
    assert!(top.contains("https://openrouter.ai/settings/credits"));
    let border = screen.lines().nth(1).unwrap_or_default();
    assert!(
        border.chars().count() > 70,
        "toast should sit at the top right: {border:?}"
    );

    app.notice_until = Some(app.started);
    let (screen, _) = draw(&mut app, 80, 24)?;
    assert!(app.notice.is_none());
    assert!(!screen.contains("Provider returned 402"));

    app.notify("Saved");
    let (screen, _) = draw(&mut app, 80, 24)?;
    assert!(screen.contains("Notice") && screen.contains("Saved"));
    assert!(!app.notice_error);
    Ok(())
}

#[test]
fn review_end_reaches_the_last_addition_beyond_u16_rows() -> Result<()> {
    let mut app = app()?;
    let (answer, _rx) = oneshot::channel();
    app.update(Update::Review(Review {
        label: "Write data.txt".into(),
        preview: format!("+first\n{}+last", "+a\n".repeat(66_000)),
        answer,
    }));
    app.key(KeyEvent::new(KeyCode::End, KeyModifiers::CONTROL));
    assert!(draw(&mut app, 80, 24)?.0.contains("+last"));
    assert!(app.scroll > u16::MAX as usize);
    app.key(KeyEvent::new(KeyCode::Home, KeyModifiers::CONTROL));
    assert!(draw(&mut app, 80, 24)?.0.contains("+first"));
    Ok(())
}

#[test]
fn a_single_long_wrapped_review_line_can_reach_its_tail() -> Result<()> {
    let mut app = app()?;
    let (answer, _rx) = oneshot::channel();
    app.update(Update::Review(Review {
        label: "Write data.txt".into(),
        preview: format!("{} LAST", "x".repeat(1_900_000)),
        answer,
    }));
    app.key(KeyEvent::new(KeyCode::End, KeyModifiers::CONTROL));
    assert!(draw(&mut app, 32, 12)?.0.contains("LAST"));
    Ok(())
}

#[test]
fn model_paste_rejects_multiple_ids_and_accepts_trimmed_input() -> Result<()> {
    let mut app = app()?;
    app.open_model_picker();
    app.paste("first-id second-id");
    app.key(press(KeyCode::Enter));
    assert_eq!(app.agent.provider.model, "test-model");
    assert!(draw(&mut app, 80, 24)?.0.contains("one valid model ID"));
    app.paste("  first-id\r\n");
    app.key(press(KeyCode::Enter));
    assert_eq!(app.agent.provider.model, "first-id");
    Ok(())
}

#[test]
fn model_search_bounds_pasted_and_typed_input_in_bytes() -> Result<()> {
    let mut app = app()?;
    app.open_model_picker();
    app.paste(&"x".repeat(65_530));
    let (screen, pos) = draw(&mut app, 80, 24)?;
    assert!(pos.x < 80 && screen.contains("one valid model ID"));
    assert!(app.picker.as_ref().unwrap().query.is_empty());
    app.paste(&"x".repeat(511));
    type_text(&mut app, "猫");
    let picker = app.picker.as_ref().unwrap();
    assert_eq!(picker.query.len(), 511);
    assert!(picker.invalid_query);
    Ok(())
}

#[test]
fn short_terminals_keep_the_active_model_query_and_choice_visible() -> Result<()> {
    let mut app = app()?;
    app.open_model_picker();
    app.paste("uniqueID");
    for (w, h) in [(80, 12), (32, 10)] {
        let screen = draw(&mut app, w, h)?.0;
        assert!(screen.contains("Search: uniqueID"), "{screen}");
        assert_eq!(screen.matches("uniqueID").count(), 2);
    }
    app.listed_models(Err(anyhow::anyhow!("offline")));
    assert_eq!(draw(&mut app, 80, 10)?.0.matches("uniqueID").count(), 2);
    app.key(press(KeyCode::Enter));
    assert_eq!(app.agent.provider.model, "uniqueID");
    Ok(())
}

#[test]
fn smallest_transcript_opens_on_content_instead_of_the_spacer() -> Result<()> {
    let mut app = app()?;
    let mut turn = Turn::new("question".into());
    turn.push_text("the answer");
    app.session.finish(turn);
    for width in [32, 80] {
        assert!(draw(&mut app, width, 10)?.0.contains("the answer"));
    }
    Ok(())
}

#[test]
fn notices_wait_until_connection_and_model_dialogs_close() -> Result<()> {
    let mut app = app()?;
    app.switch_provider("openai")?;
    let screen = draw(&mut app, 80, 18)?.0;
    assert!(screen.contains("OpenAI key") && !screen.contains("Notice"));
    app.key(press(KeyCode::Esc));
    app.agent.provider.set_key("dummy")?;
    app.switch_provider("openai")?;
    app.listed_models(Ok((0..20)
        .map(|i| model(&format!("model{i}"), Some(true)))
        .collect()));
    app.paste("model");
    let screen = draw(&mut app, 80, 24)?.0;
    assert!(screen.contains("Search: model") && screen.contains("test-model"));
    assert!(app.notice_until.is_none());
    app.key(press(KeyCode::Esc));
    assert!(draw(&mut app, 80, 24)?.0.contains("Notice"));
    assert!(app.notice_until.unwrap() > Instant::now());
    Ok(())
}

#[test]
fn narrow_layout_keeps_complete_shortcuts_and_key_names() -> Result<()> {
    let mut app = app()?;
    for width in [56, 60, 64] {
        assert!(draw(&mut app, width, 24)?.0.contains("/help commands"));
    }
    app.agent.provider = Provider::for_test(Service::OpenRouter, "demo");
    app.fill("/connect");
    app.key(press(KeyCode::Enter));
    assert!(
        draw(&mut app, 44, 24)?
            .0
            .contains("OpenRouter key · OPENROUTER_API_KEY")
    );
    assert!(draw(&mut app, 32, 24)?.0.contains("OPENROUTER_API_KEY"));
    Ok(())
}

#[test]
fn sessions_panel_lists_chats_and_resume_by_id_restores_the_right_history() -> Result<()> {
    let mut app = app()?;
    app.fill("/sessions");
    app.key(press(KeyCode::Enter));
    assert!(app.notice_error && app.panel.is_none());
    let data = tempfile::tempdir()?;
    let store = Store::at(&app.agent.workspace.root, data.path());
    let mut ids = Vec::new();
    for prompt in ["initial project question", "second question"] {
        app.session.finish(Turn::new(prompt.into()));
        store.save(&mut app.session)?;
        ids.push(app.session.id().unwrap().to_owned());
        app.fill("/new");
        app.key(press(KeyCode::Enter));
    }
    app.store = Some(store);
    type_text(&mut app, "/sessions");
    app.key(press(KeyCode::Enter));
    let panel = draw(&mut app, 100, 24)?.0;
    assert!(
        panel.contains("initial project question") && panel.contains("second question"),
        "{panel}"
    );
    app.key(press(KeyCode::Esc));
    assert!(panel.contains(&ids[0]) && panel.contains(&ids[1]));
    app.fill(&format!("/resume {}", ids[0]));
    app.key(press(KeyCode::Enter));
    assert_eq!(app.session.id(), Some(ids[0].as_str()));
    assert!(draw(&mut app, 100, 24)?.0.contains(&ids[0]));
    assert!(draw(&mut app, 36, 24)?.0.contains("ses_…"));
    app.key(press(KeyCode::Up));
    assert_eq!(app.editor.text, "initial project question");
    app.fill("/resume 999");
    app.key(press(KeyCode::Enter));
    assert!(app.notice_error);
    assert_eq!(app.session.id(), Some(ids[0].as_str()));
    app.fill("/resume");
    app.key(press(KeyCode::Enter));
    assert_eq!(app.session.id(), Some(ids[1].as_str()));
    Ok(())
}

#[test]
fn resuming_twice_does_not_duplicate_prompt_history() -> Result<()> {
    let mut app = app()?;
    let data = tempfile::tempdir()?;
    let store = Store::at(&app.agent.workspace.root, data.path());
    for prompt in ["one", "two"] {
        app.session.finish(Turn::new(prompt.into()));
    }
    store.save(&mut app.session)?;
    app.store = Some(store);
    for _ in 0..2 {
        app.fill("/resume");
        app.key(press(KeyCode::Enter));
    }
    for prompt in ["two", "one", "one"] {
        app.key(press(KeyCode::Up));
        assert_eq!(app.editor.text, prompt);
    }
    Ok(())
}

#[test]
fn markdown_keeps_nested_examples_and_only_closes_matching_fences() -> Result<()> {
    let mut app = app()?;
    let mut turn = Turn::new("example".into());
    turn.push_text("~~~~markdown\n```rust\nfn main() {}\n```\n~~~\n~~~~text\n~~~~~  \n**after**");
    app.session.finish(turn);
    let screen = draw(&mut app, 80, 28)?.0;
    for literal in ["│ ```rust", "│ fn main() {}", "│ ~~~", "│ ~~~~text"] {
        assert!(screen.contains(literal), "{screen}");
    }
    assert!(screen.contains("after") && !screen.contains("**after**"));
    Ok(())
}

#[test]
fn model_reload_cannot_accept_a_replacement_before_rendering_it() -> Result<()> {
    let mut app = app()?;
    app.agent.provider.set_key("dummy")?;
    app.open_model_picker();
    app.paste("mini");
    assert!(draw(&mut app, 80, 24)?.0.contains("gpt-4.1-mini"));
    app.listed_models(Ok(vec![model("other-mini", Some(true))]));
    app.key(press(KeyCode::Enter));
    assert_eq!(app.agent.provider.model, "test-model");
    assert!(draw(&mut app, 80, 24)?.0.contains("other-mini"));
    app.key(press(KeyCode::Enter));
    assert_eq!(app.agent.provider.model, "other-mini");
    Ok(())
}

fn model_server(pages: Vec<(&'static str, serde_json::Value)>) -> Result<String> {
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
    };

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base = format!("http://{}/v1/", listener.local_addr()?);
    std::thread::spawn(move || {
        for (path, body) in pages {
            let (mut conn, _) = listener.accept().unwrap();
            let mut lines = BufReader::new(&conn).lines().map(|line| line.unwrap());
            assert_eq!(lines.next().unwrap(), format!("GET {path} HTTP/1.1"));
            let headers: Vec<_> = lines.take_while(|line| !line.is_empty()).collect();
            assert!(
                headers
                    .iter()
                    .any(|line| line.eq_ignore_ascii_case("authorization: bearer test-key"))
            );
            write!(conn, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.to_string().len()).unwrap();
        }
    });
    Ok(base)
}

#[tokio::test]
async fn connected_model_picker_lists_every_page_and_selects_by_display_name() -> Result<()> {
    use serde_json::json;

    let base = model_server(vec![
        (
            "/v1/models",
            json!({
                "data": [{"id":"alpha"}, {"id":"org/beta"}],
                "has_more":true, "last_id":"org/beta"
            }),
        ),
        (
            "/v1/models?after=org%2Fbeta",
            json!({
                "data":[{"id":"org/beta", "name":"Night Owl", "supported_parameters":[]}, {"id":"gamma"}],
                "has_more":false
            }),
        ),
        (
            "/v1/models",
            json!({"data":[{"id":"next","name":"Night Owl 2"}]}),
        ),
    ])?;
    let tmp = tempfile::tempdir()?;
    let mut app = app()?;
    app.agent.provider =
        Provider::for_test_with_auth(Service::OpenAI, "unlisted", &base, tmp.path());
    app.fill("/connect");
    app.key(press(KeyCode::Enter));
    app.paste("test-key");
    app.key(press(KeyCode::Enter));
    assert!(model_picker_requesting(&app));
    let models = App::model_list(&mut app.picker).await?;
    app.listed_models(Ok(models));
    let picker = app.picker.as_ref().unwrap();
    assert_eq!(
        picker
            .items
            .iter()
            .map(|i| i.label.as_str())
            .collect::<Vec<_>>(),
        ["alpha", "gamma", "org/beta"]
    );
    let screen = draw(&mut app, 80, 24)?.0;
    assert!(
        screen.contains("Models · 3") && screen.contains("no tools · Night Owl"),
        "{screen}"
    );
    app.paste("night OWL");
    assert_eq!(app.picker.as_ref().unwrap().items.len(), 1);
    app.key(press(KeyCode::Enter));
    assert_eq!(app.agent.provider.model, "org/beta");

    type_text(&mut app, "/model");
    app.key(press(KeyCode::Enter));
    assert!(model_picker_cached(&app));
    type_text(&mut app, "night owl");
    assert_eq!(app.picker.as_ref().unwrap().items[0].label, "org/beta");
    app.key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
    assert!(model_picker_requesting(&app));
    let models = App::model_list(&mut app.picker).await?;
    app.listed_models(Ok(models));
    let screen = draw(&mut app, 80, 24)?.0;
    assert!(
        screen.contains("Search: night owl") && screen.contains("Night Owl 2"),
        "{screen}"
    );
    app.key(press(KeyCode::Enter));
    assert_eq!(app.agent.provider.model, "next");
    Ok(())
}

#[tokio::test]
async fn openrouter_picker_searches_the_full_key_specific_catalog_while_loading() -> Result<()> {
    use serde_json::json;

    let data: Vec<_> = (0..150)
        .map(|i| {
            json!({
                "id": format!("org/model-{i}"),
                "name": format!("Test Model {i}"),
            })
        })
        .collect();
    let base = model_server(vec![(
        "/v1/models/user?output_modalities=all",
        json!({"data": data}),
    )])?;
    let tmp = tempfile::tempdir()?;
    let mut app = app()?;
    app.agent.provider =
        Provider::for_test_with_auth(Service::OpenRouter, "openrouter/free", &base, tmp.path());
    app.agent.provider.set_key("test-key")?;
    type_text(&mut app, "/model");
    app.key(press(KeyCode::Enter));
    app.paste("Model 149");
    let models = App::model_list(&mut app.picker).await?;
    app.listed_models(Ok(models));
    let screen = draw(&mut app, 80, 24)?.0;
    assert!(
        screen.contains("Models · 1 ") && screen.contains("org/model-149"),
        "{screen}"
    );
    app.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    assert_eq!(app.picker.as_ref().unwrap().items.len(), 150);
    app.key(press(KeyCode::Up));
    let screen = draw(&mut app, 80, 24)?.0;
    assert!(
        screen.contains("Models · 150") && screen.contains("Test Model 99"),
        "{screen}"
    );
    Ok(())
}

#[tokio::test]
async fn gemini_picker_follows_page_tokens_and_uses_the_model_id() -> Result<()> {
    use serde_json::json;

    let base = model_server(vec![
        (
            "/v1/models",
            json!({"models": [{"name":"models/a"}], "nextPageToken":"a+b&c"}),
        ),
        (
            "/v1/models?pageToken=a%2Bb%26c",
            json!({"models":[{"name":"models/b", "displayName":"Bright Sky"}]}),
        ),
    ])?;
    let tmp = tempfile::tempdir()?;
    let mut app = app()?;
    app.agent.provider = Provider::for_test_with_auth(Service::Gemini, "a", &base, tmp.path());
    app.agent.provider.set_key("test-key")?;
    app.open_model_picker();
    type_text(&mut app, "bright");
    let models = App::model_list(&mut app.picker).await?;
    assert_eq!(models.len(), 2);
    app.listed_models(Ok(models));
    assert!(draw(&mut app, 80, 24)?.0.contains("Bright Sky"));
    app.key(press(KeyCode::Enter));
    assert_eq!(app.agent.provider.model, "b");
    Ok(())
}

#[tokio::test]
async fn incomplete_model_list_never_replaces_a_working_catalog() -> Result<()> {
    use serde_json::json;

    let page = json!({"data":[{"id":"partial"}], "has_more":true,"last_id":"again"});
    let base = model_server(vec![
        ("/v1/models", page.clone()),
        ("/v1/models?after=again", page),
    ])?;
    let tmp = tempfile::tempdir()?;
    let mut app = app()?;
    app.agent.provider = Provider::for_test_with_auth(Service::Custom, "saved", &base, tmp.path());
    app.agent.provider.set_key("test-key")?;
    app.model_cache
        .insert(Service::Custom, vec![model("saved", None)]);
    app.open_model_picker();
    app.key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
    let result = App::model_list(&mut app.picker).await;
    assert!(
        result
            .as_ref()
            .unwrap_err()
            .to_string()
            .contains("Repeated model list cursor")
    );
    app.listed_models(result);
    let screen = draw(&mut app, 80, 24)?.0;
    assert!(screen.contains("Could not list models") && !screen.contains("partial"));
    assert_eq!(app.model_cache[&Service::Custom], [model("saved", None)]);
    Ok(())
}

#[test]
fn build_command_panels_and_plan_restrictions() -> Result<()> {
    let mut app = app()?;
    for (cmd, expected) in [
        ("/agents", "explore"),
        ("/mcp", "MCP servers"),
        ("/hooks", "Build hooks"),
        ("/tasks", "No background tasks"),
    ] {
        type_text(&mut app, cmd);
        app.key(press(KeyCode::Enter));
        let screen = draw(&mut app, 80, 24)?.0;
        assert!(screen.contains(expected), "{screen}");
        app.key(press(KeyCode::Esc));
        assert!(app.panel.is_none());
    }
    app.fill("/agent");
    app.key(press(KeyCode::Enter));
    assert_eq!(app.editor.text, "/agent ");
    app.agent.mode = Mode::Plan;
    for cmd in [
        "/agent build hello",
        "/bg echo denied",
        "/bg-agent review test",
    ] {
        app.fill(cmd);
        app.key(press(KeyCode::Enter));
        assert!(app.job.is_none());
        assert!(app.notice_error);
    }
    Ok(())
}

#[tokio::test]
async fn starts_a_reviewed_background_command_and_shows_output() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut app = app()?;
    app.agent.workspace = Workspace::open(dir.path())?;
    for allow in [false, true] {
        app.fill("/bg echo hello");
        app.key(press(KeyCode::Enter));
        while let Some(job) = &mut app.job {
            let update = job.next().await;
            app.update(update);
            if app.review.is_some() {
                let screen = draw(&mut app, 90, 24)?.0;
                assert!(screen.contains("echo hello"));
                assert_eq!(app.tasks.running(), 0);
                app.key(press(KeyCode::Char(if allow { 'y' } else { 'n' })));
            }
        }
        if !allow {
            assert!(app.tasks.output(1).is_err());
        }
    }
    let result = app.tasks.wait(1, 10).await?;
    assert!(
        result.contains("completed") && result.matches("hello").count() >= 2,
        "{result}"
    );
    app.refresh_tasks();
    app.fill("/tasks 1");
    app.key(press(KeyCode::Enter));
    assert!(draw(&mut app, 90, 24)?.0.contains("completed"));
    app.key(press(KeyCode::Esc));
    app.tasks.start("idle".into(), |_| std::future::pending())?;
    app.fill("/cancel 2");
    app.key(press(KeyCode::Enter));
    assert!(app.tasks.output(2)?.contains("cancelled"));
    app.fill("/new");
    app.key(press(KeyCode::Enter));
    assert!(app.tasks.output(1).is_err());
    Ok(())
}
