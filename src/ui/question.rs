//! Keyboard handling for one ask_user call. Each page keeps its own selection
//! so visiting another question never confirms an answer on the user's behalf.

mod view;

use super::{Editor, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crate::question::{Answer, Prompt, Question};
use tokio::sync::oneshot;

struct Page {
    question: Question,
    focus: usize,
    checked: Vec<bool>,
    custom: Option<String>,
    editor: Option<Editor>,
    confirmed: bool,
}

impl Page {
    fn new(question: Question) -> Self {
        Self {
            checked: vec![false; question.options.len()],
            question,
            focus: 0,
            custom: None,
            editor: None,
            confirmed: false,
        }
    }

    fn count(&self) -> usize {
        self.checked.iter().filter(|v| **v).count() + usize::from(self.custom.is_some())
    }

    fn answer(self) -> Answer {
        let selected = self
            .question
            .options
            .into_iter()
            .zip(self.checked)
            .filter_map(|(option, checked)| checked.then_some(option.label))
            .chain(self.custom)
            .collect();
        Answer {
            question: self.question.question,
            selected,
        }
    }
}

pub(super) enum Action {
    Stay,
    Submit,
    Cancel,
}

pub(super) struct Dialog {
    pages: Vec<Page>,
    current: usize,
    reply: oneshot::Sender<Vec<Answer>>,
    warning: Option<&'static str>,
    offset: usize,
    window: usize,
    follow: bool,
    pub visible: bool,
}

impl Dialog {
    pub fn new(prompt: Prompt) -> Self {
        Self {
            pages: prompt.questions.into_iter().map(Page::new).collect(),
            current: 0,
            reply: prompt.reply,
            warning: None,
            offset: 0,
            window: 0,
            follow: false,
            visible: false,
        }
    }

    pub fn submit(self) {
        let _ = self
            .reply
            .send(self.pages.into_iter().map(Page::answer).collect());
    }

    pub fn paste(&mut self, text: &str) {
        if self.visible
            && let Some(editor) = &mut self.pages[self.current].editor
        {
            editor.insert(text);
            self.warning = None;
        }
    }

    fn show(&mut self, index: usize) {
        self.current = index;
        self.visible = false;
        self.offset = 0;
        self.follow = false;
    }

    pub fn key(&mut self, key: KeyEvent) -> Action {
        let press = key.kind == KeyEventKind::Press;
        if press && key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL)
        {
            return Action::Cancel;
        }
        // Don't apply an Enter queued before the first frame or repeated from
        // the previous question. Typing and cursor movement can still repeat.
        if !self.visible {
            return Action::Stay;
        }
        self.warning = None;
        let total = self.pages.len();
        let page = &mut self.pages[self.current];
        let n = page.question.options.len();
        let multiple = page.question.multiple;
        if let Some(editor) = &mut page.editor {
            match key.code {
                KeyCode::Esc if press => {
                    page.editor = None;
                    self.visible = false;
                    self.follow = true;
                    return Action::Stay;
                }
                KeyCode::Enter if press && key.modifiers.is_empty() => {
                    let text = editor.text.trim();
                    if text.is_empty() || text.len() > 8192 {
                        self.warning = Some(if text.is_empty() {
                            "Type an answer"
                        } else {
                            "Limit is 8192 bytes"
                        });
                        return Action::Stay;
                    }
                    if !multiple {
                        page.checked.fill(false);
                    }
                    page.custom = Some(text.to_owned());
                    page.editor = None;
                }
                _ => {
                    editor.key(key);
                    return Action::Stay;
                }
            }
        } else {
            match key.code {
                KeyCode::Esc if press => return Action::Cancel,
                KeyCode::Tab | KeyCode::BackTab if press && total > 1 => {
                    let back =
                        key.code == KeyCode::BackTab || key.modifiers.contains(KeyModifiers::SHIFT);
                    self.show((self.current + if back { total - 1 } else { 1 }) % total);
                    return Action::Stay;
                }
                KeyCode::Up | KeyCode::Down => {
                    page.focus =
                        (page.focus + if key.code == KeyCode::Up { n } else { 1 }) % (n + 1);
                    self.follow = true;
                    return Action::Stay;
                }
                KeyCode::PageUp | KeyCode::PageDown => {
                    self.follow = false;
                    let step = self.window.saturating_sub(1).max(1);
                    self.offset = if key.code == KeyCode::PageUp {
                        self.offset.saturating_sub(step)
                    } else {
                        self.offset.saturating_add(step)
                    };
                    return Action::Stay;
                }
                _ if !press || !key.modifiers.is_empty() => return Action::Stay,
                KeyCode::Char(c @ '1'..='9') if (c as usize - '1' as usize) < n => {
                    page.focus = c as usize - '1' as usize;
                }
                KeyCode::Char(' ') if multiple => (),
                KeyCode::Enter => (),
                _ => return Action::Stay,
            }
            self.follow = true;
            if page.focus == n {
                if key.code == KeyCode::Char(' ') && page.custom.is_some() {
                    page.custom = None;
                    page.confirmed = false;
                } else {
                    let mut editor = Editor::default();
                    editor.insert(page.custom.as_deref().unwrap_or_default());
                    page.editor = Some(editor);
                    self.visible = false;
                }
                return Action::Stay;
            }
            if !multiple {
                page.checked.fill(false);
                page.checked[page.focus] = true;
                page.custom = None;
            } else if key.code != KeyCode::Enter {
                page.checked[page.focus] ^= true;
                page.confirmed = false;
                return Action::Stay;
            } else if page.count() == 0 {
                self.warning = Some("Select at least one option");
                return Action::Stay;
            }
        }

        page.confirmed = true;
        for step in 1..total {
            let next = (self.current + step) % total;
            if !self.pages[next].confirmed {
                self.show(next);
                return Action::Stay;
            }
        }
        Action::Submit
    }
}
