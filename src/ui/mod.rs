mod editor;
mod markdown;
mod picker;
#[cfg(test)]
mod tests;
mod view;

use std::{
    collections::{HashMap, HashSet},
    future::pending,
    io,
    time::Duration,
};

use anyhow::{Context, Result};
use crossterm::{
    event::{
        DisableBracketedPaste, EnableBracketedPaste, Event, EventStream, KeyCode, KeyEvent,
        KeyEventKind, KeyModifiers,
    },
    execute,
};
use futures_util::StreamExt;
use tokio::time::{Instant, interval};

use crate::{
    agent::{Agent, Job, Mode, Update},
    provider::{Model, Provider, Service, valid_model},
    session::{Session, Store, Turn},
    theme::{Theme, ThemeStore},
    tools::Review,
};

use editor::Editor;
use picker::{KeyInput, Menu, Picker};

const NOTICE_DURATION: Duration = Duration::from_secs(5);

struct Restore;

impl Drop for Restore {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), DisableBracketedPaste);
        ratatui::restore();
    }
}

pub async fn open(
    agent: Agent,
    session: Session,
    store: Option<Store>,
    prompt: Option<String>,
    theme: Theme,
    theme_store: Option<ThemeStore>,
) -> Result<()> {
    let _restore = Restore;
    let mut terminal = ratatui::try_init()?;
    execute!(io::stdout(), EnableBracketedPaste)?;
    let mut events = EventStream::new();
    let mut app = App::new(agent, session, store, theme, theme_store);
    if let Some(prompt) = prompt {
        app.editor.insert(&prompt);
        app.submit();
    }
    let mut tick = interval(Duration::from_millis(32));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut dirty = true;
    loop {
        tokio::select! {
            event = events.next() => {
                match event.context("Terminal disconnected")?? {
                    Event::Key(key) if key.kind != KeyEventKind::Release => {
                        if app.key(key) { break; }
                    }
                    Event::Paste(text) if app.job.is_none() && !app.help && app.review.is_none() => app.paste(&text),
                    Event::Resize(_,_) => app.review_visible = false,
                    _ => continue,
                }
                dirty = true;
            },
            update = async {
                match &mut app.job {
                    Some(job) => job.next().await,
                    None => pending().await,
                }
            } => {
                app.update(update);
                dirty = true;
            }
            result = App::model_list(&mut app.picker) => {
                app.listed_models(result);
                dirty = true;
            }
            _ = tick.tick(), if dirty || (app.job.is_some() && app.review.is_none()) || app.notice_until.is_some() => {
                if app.expire_notice() {
                    dirty = true;
                }
                let animating = app.job.is_some() && app.review.is_none();
                let frame = app.started.elapsed().as_millis() / 90;
                if dirty || (animating && frame != app.animation_frame) {
                    app.animation_frame = frame;
                    terminal.draw(|f| view::draw(f, &mut app))?;
                    dirty = false;
                }
            }
        }
    }
    Ok(())
}

struct App {
    agent: Agent,
    session: Session,
    store: Option<Store>,
    editor: Editor,
    picker: Option<Picker>,
    key_input: Option<KeyInput>,
    saved_providers: Vec<Provider>,
    model_cache: HashMap<Service, Vec<Model>>,
    decided_providers: HashSet<Service>,
    job: Option<Job>,
    interrupted: Option<Turn>,
    review: Option<Review>,
    review_visible: bool,
    help: bool,
    theme: Theme,
    theme_store: Option<ThemeStore>,
    notice: Option<String>,
    notice_error: bool,
    notice_until: Option<Instant>,
    scroll: usize,
    page: u16,
    started: Instant,
    animation_frame: u128,
}

fn prompt_history(session: &Session) -> Editor {
    let mut editor = Editor::default();
    for turn in &session.turns {
        editor.remember(turn.prompt.clone());
    }
    editor
}

impl App {
    fn new(
        agent: Agent,
        session: Session,
        store: Option<Store>,
        theme: Theme,
        theme_store: Option<ThemeStore>,
    ) -> Self {
        let editor = prompt_history(&session);
        Self {
            agent,
            session,
            store,
            editor,
            picker: None,
            key_input: None,
            saved_providers: Vec::new(),
            model_cache: HashMap::new(),
            decided_providers: HashSet::new(),
            job: None,
            interrupted: None,
            review: None,
            review_visible: false,
            help: false,
            theme,
            theme_store,
            notice: None,
            notice_error: false,
            notice_until: None,
            scroll: 0,
            page: 10,
            started: Instant::now(),
            animation_frame: 0,
        }
    }

    fn set_notice(&mut self, message: impl Into<String>, error: bool) {
        self.notice = Some(message.into());
        self.notice_error = error;
        self.notice_until = Some(Instant::now() + NOTICE_DURATION);
    }

    fn notify(&mut self, message: impl Into<String>) {
        self.set_notice(message, false);
    }

    fn notify_error(&mut self, message: impl Into<String>) {
        self.set_notice(message, true);
    }

    fn clear_notice(&mut self) {
        self.notice = None;
        self.notice_error = false;
        self.notice_until = None;
    }

    pub(super) fn expire_notice(&mut self) -> bool {
        if self.notice.is_none() {
            return false;
        }
        if self.picker.is_some() || self.key_input.is_some() || self.review.is_some() {
            // A dialog can cover the whole notification area. Start its
            // timeout when the user can actually see the notice.
            self.notice_until = None;
            return false;
        }
        let now = Instant::now();
        let until = self.notice_until.get_or_insert(now + NOTICE_DURATION);
        if now >= *until {
            self.clear_notice();
            true
        } else {
            false
        }
    }

    fn submit(&mut self) {
        self.picker = None;
        let input = self.editor.take();
        let prompt = input.trim();
        self.clear_notice();
        self.scroll = 0;
        if prompt.is_empty() {
            return;
        }
        if prompt.starts_with('/') {
            let (cmd, arg) = prompt
                .split_once(char::is_whitespace)
                .unwrap_or((prompt, ""));
            let arg = arg.trim();
            match cmd.to_ascii_lowercase().as_str() {
                "/help" => self.help = true,
                "/new" => {
                    self.session = Session::default();
                    self.interrupted = None;
                }
                "/resume" => {
                    match self
                        .store
                        .as_ref()
                        .context("Saving is disabled")
                        .and_then(Store::load)
                    {
                        Ok(session) => {
                            self.session = session;
                            self.interrupted = None;
                            self.editor = prompt_history(&self.session);
                        }
                        Err(e) => self.notify_error(e.to_string()),
                    }
                }
                "/provider" if arg.is_empty() => self.fill("/provider "),
                "/provider" => {
                    if let Err(error) = self.switch_provider(arg) {
                        self.notify_error(error.to_string());
                    }
                }
                "/connect" => {
                    if !arg.is_empty()
                        && let Err(error) = self.switch_provider(arg)
                    {
                        self.notify_error(error.to_string());
                        return;
                    }
                    self.picker = None;
                    self.key_input = Some(KeyInput::default());
                }
                "/model" if arg.is_empty() => self.open_model_picker(),
                "/model" if valid_model(arg) => {
                    self.agent.provider.model = arg.to_owned();
                    self.decided_providers.insert(self.agent.provider.service);
                }
                "/model" => self.notify_error("Enter a model ID without spaces."),
                "/theme" if arg.is_empty() => self.fill("/theme "),
                "/theme" => match Theme::parse(arg) {
                    Ok(theme) => self.apply_theme(theme),
                    Err(error) => self.notify_error(error.to_string()),
                },
                "/build" => self.agent.mode = Mode::Build,
                "/plan" => self.agent.mode = Mode::Plan,
                _ => self.notify_error("Unknown command. Type /help for commands."),
            }
            return;
        }
        self.editor.remember(prompt.to_owned());
        self.interrupted = None;
        self.started = Instant::now();
        self.job = Some(
            self.agent
                .start(&self.session, prompt.to_owned(), Vec::new()),
        );
    }

    fn apply_theme(&mut self, theme: Theme) {
        self.theme = theme;
        let saved = self
            .theme_store
            .as_ref()
            .context("No settings file location is available")
            .and_then(|store| store.save(theme));
        match saved {
            Ok(()) => self.notify(format!("Theme · {}", theme.name)),
            Err(error) => self.notify_error(format!(
                "{} theme set for this session · Could not save: {error:#}",
                theme.name
            )),
        }
    }

    fn interrupt(&mut self, turn: Turn, message: String, error: bool) {
        // An approved action might have completed before the stream failed.
        // Keep its trace visible, but never replay an unfinished turn.
        self.interrupted = (!turn.parts.is_empty()).then_some(turn);
        self.review = None;
        self.scroll = 0;
        if error {
            self.notify_error(message);
        } else {
            self.notify(message);
        }
    }

    fn update(&mut self, update: Update) {
        match update {
            Update::Notice(message) => self.notify(message),
            Update::Review(review) => {
                self.review = Some(review);
                self.review_visible = false;
                self.scroll = 0;
            }
            Update::Finished(result) => {
                self.review = None;
                let Some(job) = self.job.take() else {
                    return;
                };
                match result {
                    Ok(()) => {
                        self.session.finish(job.into_turn());
                        if let Some(store) = &self.store
                            && let Err(err) = store.save(&self.session)
                        {
                            self.notify_error(format!("Session not saved. {err}"));
                        }
                    }
                    Err(err) => {
                        if job.turn.parts.is_empty() {
                            self.editor.insert(&job.turn.prompt);
                        }
                        self.interrupt(job.into_turn(), format!("{err:#}"), true);
                    }
                }
            }
            _ => (), // Job::next already folded the event into the transcript.
        }
    }

    fn key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let interrupt = ctrl && key.code == KeyCode::Char('c');
        let press = key.kind == KeyEventKind::Press;
        let overlay = self.review.is_some() || self.help;
        if !overlay && self.job.is_none() {
            if self.key_input.is_some() {
                self.connection_key(key);
                return false;
            }
            if self
                .picker
                .as_ref()
                .is_some_and(|picker| picker.menu == Menu::Models)
            {
                self.model_picker_key(key);
                return false;
            }
            if let Some(picker) = &mut self.picker {
                if picker.navigate(key.code) {
                    return false;
                }
                if key.code == KeyCode::Esc || interrupt {
                    self.fill("");
                    return false;
                }
                if key.code == KeyCode::Tab {
                    if press {
                        self.complete();
                    }
                    return false;
                }
                if key.code == KeyCode::Enter && key.modifiers.is_empty() && press {
                    self.complete();
                }
            }
        }
        match key.code {
            KeyCode::PageUp | KeyCode::PageDown => {
                if (key.code == KeyCode::PageUp) ^ overlay {
                    self.scroll = self.scroll.saturating_add(self.page as usize);
                } else {
                    self.scroll = self.scroll.saturating_sub(self.page as usize);
                }
                return false;
            }
            KeyCode::Home | KeyCode::End if ctrl => {
                self.scroll = if (key.code == KeyCode::Home) ^ overlay {
                    usize::MAX
                } else {
                    0
                };
                return false;
            }
            _ => (),
        }
        if self.help {
            if interrupt || matches!(key.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q')) {
                self.help = false;
                self.scroll = 0;
            }
            return false;
        }
        if press
            && (interrupt || key.code == KeyCode::Esc)
            && let Some(job) = self.job.take()
        {
            self.interrupt(
                job.into_turn(),
                "Stopped. Press ↑ to recall the prompt.".into(),
                false,
            );
            return false;
        }
        if self.review.is_some() {
            if press
                && self.review_visible
                && key.modifiers.is_empty()
                && matches!(key.code, KeyCode::Char('y' | 'n') | KeyCode::Enter)
                && let Some(review) = self.review.take()
            {
                let _ = review.answer.send(key.code == KeyCode::Char('y'));
                self.scroll = 0;
            }
            return false;
        }
        if self.job.is_some() {
            return false;
        }
        if interrupt {
            if !press {
                return false;
            }
            if self.editor.text.is_empty() {
                return true;
            }
            self.editor.take();
            self.clear_notice();
        } else if key.code == KeyCode::Char('d') && ctrl && self.editor.text.is_empty() {
            return true;
        } else if key.code == KeyCode::Tab && press {
            self.agent.mode.toggle();
        } else if key.code == KeyCode::Enter && key.modifiers.is_empty() && press {
            if matches!(
                self.editor.text.trim().to_ascii_lowercase().as_str(),
                "/quit" | "/exit"
            ) {
                return true;
            }
            self.submit();
        } else if key.code == KeyCode::Esc {
            self.clear_notice();
            self.scroll = 0;
        } else {
            self.editor.key(key);
            self.refresh_picker();
        }
        false
    }
}
