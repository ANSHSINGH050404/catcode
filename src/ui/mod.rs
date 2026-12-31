mod editor;
#[cfg(test)]
mod tests;
mod view;

use std::{future::pending, io, time::Duration};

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
    session::{Session, Store, Turn},
    tools::Review,
};

use editor::Editor;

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
) -> Result<()> {
    let _restore = Restore;
    let mut terminal = ratatui::try_init()?;
    execute!(io::stdout(), EnableBracketedPaste)?;
    let mut events = EventStream::new();
    let mut app = App::new(agent, session, store);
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
                    Event::Paste(text) if app.job.is_none() && !app.help => app.editor.insert(&text),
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
            _ = tick.tick(), if dirty || (app.job.is_some() && app.review.is_none()) => {
                if dirty || app.started.elapsed().as_millis() / 90 != app.animation_frame {
                    app.animation_frame = app.started.elapsed().as_millis() / 90;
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
    job: Option<Job>,
    interrupted: Option<Turn>,
    review: Option<Review>,
    review_visible: bool,
    help: bool,
    notice: Option<String>,
    scroll: u16,
    page: u16,
    started: Instant,
    animation_frame: u128,
}

impl App {
    fn new(agent: Agent, session: Session, store: Option<Store>) -> Self {
        let mut editor = Editor::default();
        for turn in &session.turns {
            editor.remember(turn.prompt.clone());
        }
        Self {
            agent,
            session,
            store,
            editor,
            job: None,
            interrupted: None,
            review: None,
            review_visible: false,
            help: false,
            notice: None,
            scroll: 0,
            page: 10,
            started: Instant::now(),
            animation_frame: 0,
        }
    }

    fn submit(&mut self) {
        let input = self.editor.take();
        let prompt = input.trim();
        self.notice = None;
        self.scroll = 0;
        if prompt.is_empty() {
            return;
        }
        if prompt.starts_with('/') {
            let (cmd, arg) = prompt
                .split_once(char::is_whitespace)
                .unwrap_or((prompt, ""));
            let arg = arg.trim();
            match cmd {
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
                            for turn in &self.session.turns {
                                self.editor.remember(turn.prompt.clone());
                            }
                        }
                        Err(e) => self.notice = Some(e.to_string()),
                    }
                }
                "/model" if arg.is_empty() => {
                    self.notice = Some(format!(
                        "{} on {} · /model NAME to switch",
                        self.agent.provider.model,
                        self.agent.provider.host()
                    ))
                }
                "/model" if !arg.contains(char::is_whitespace) => {
                    self.agent.provider.model = arg.to_owned()
                }
                "/build" => self.agent.mode = Mode::Build,
                "/plan" => self.agent.mode = Mode::Plan,
                _ => self.notice = Some("Unknown command. Type /help for commands.".into()),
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

    fn interrupt(&mut self, turn: Turn, message: String) {
        // An approved action might have completed before the stream failed.
        // Keep its trace visible, but never replay an unfinished turn.
        self.interrupted = (!turn.parts.is_empty()).then_some(turn);
        self.review = None;
        self.scroll = 0;
        self.notice = Some(message);
    }

    fn update(&mut self, update: Update) {
        match update {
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
                            self.notice = Some(format!("Session not saved. {err}"));
                        }
                    }
                    Err(err) => {
                        if job.turn.parts.is_empty() {
                            self.editor.insert(&job.turn.prompt);
                        }
                        self.interrupt(job.into_turn(), format!("{err:#}"));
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
        match key.code {
            KeyCode::PageUp | KeyCode::PageDown => {
                if (key.code == KeyCode::PageUp) ^ overlay {
                    self.scroll = self.scroll.saturating_add(self.page);
                } else {
                    self.scroll = self.scroll.saturating_sub(self.page);
                }
                return false;
            }
            KeyCode::Home | KeyCode::End if ctrl => {
                self.scroll = if (key.code == KeyCode::Home) ^ overlay {
                    u16::MAX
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
            self.notice = None;
        } else if key.code == KeyCode::Char('d') && ctrl && self.editor.text.is_empty() {
            return true;
        } else if key.code == KeyCode::Tab && press {
            self.agent.mode.toggle();
        } else if key.code == KeyCode::Enter && key.modifiers.is_empty() && press {
            if matches!(self.editor.text.trim(), "/quit" | "/exit") {
                return true;
            }
            self.submit();
        } else if key.code == KeyCode::Esc {
            self.notice = None;
            self.scroll = 0;
        } else {
            self.editor.key(key);
        }
        false
    }
}
