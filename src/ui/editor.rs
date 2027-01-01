//! Prompt editing and history. The cursor is a UTF-8 byte offset for slicing
//! the string. Movement follows grapheme boundaries, and [Rows] reports the
//! cursor's screen position in terminal cells after wrapping.

use std::mem;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};
use unicode_width::UnicodeWidthStr;

use crate::display_text;

#[derive(Default)]
pub struct Editor {
    pub text: String,
    cursor: usize,
    history: Vec<String>,
    position: Option<usize>,
    draft: String,
}

pub struct Rows<'a> {
    pub lines: Vec<&'a str>,
    pub x: usize,
    pub y: usize,
}

fn editor_text(input: &str) -> String {
    display_text(&input.replace("\r\n", "\n").replace('\r', "\n")).replace('\t', "    ")
}

impl Editor {
    pub fn remember(&mut self, value: String) {
        let value = editor_text(&value);
        if self.history.last() != Some(&value) {
            self.history.push(value);
            if self.history.len() > 50 {
                self.history.remove(0);
            }
        }
    }

    pub fn take(&mut self) -> String {
        self.cursor = 0;
        self.position = None;
        self.draft.clear();
        mem::take(&mut self.text)
    }

    pub fn insert(&mut self, input: &str) {
        let text = editor_text(input);
        self.text.insert_str(self.cursor, &text);
        self.cursor += text.len();
        self.align_after_edit();
        self.position = None;
    }

    // Editing can join the characters on either side of the cursor into a
    // single grapheme. Keep navigation and the row renderer in agreement.
    fn align_after_edit(&mut self) {
        let mut cursor = GraphemeCursor::new(self.cursor, self.text.len(), true);
        if cursor.is_boundary(&self.text, 0) == Ok(false)
            && let Ok(Some(end)) = cursor.next_boundary(&self.text, 0)
        {
            self.cursor = end;
        }
    }

    fn previous(&self) -> usize {
        self.text[..self.cursor]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next(&self) -> usize {
        self.cursor
            + self.text[self.cursor..]
                .graphemes(true)
                .next()
                .map_or(0, str::len)
    }

    fn start(&self) -> usize {
        self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1)
    }

    fn end(&self) -> usize {
        self.text[self.cursor..]
            .find('\n')
            .map_or(self.text.len(), |i| i + self.cursor)
    }

    fn vertical(&mut self, up: bool) {
        let (start, end) = (self.start(), self.end());
        let target = if up && start > 0 {
            let previous = &self.text[..start - 1];
            Some(previous.rfind('\n').map_or(0, |i| i + 1))
        } else if !up && end < self.text.len() {
            Some(end + 1)
        } else {
            None
        };
        if let Some(target) = target {
            let column = self.text[start..self.cursor].graphemes(true).count();
            self.cursor = target
                + self.text[target..]
                    .graphemes(true)
                    .take_while(|s| *s != "\n")
                    .take(column)
                    .map(str::len)
                    .sum::<usize>();
            return;
        }
        // Up and Down enter history only at the edges of a multiline prompt.
        // Preserve the unsent draft so Down past the newest entry restores it.
        let index = self.position.unwrap_or(self.history.len());
        if up && index > 0 {
            if self.position.is_none() {
                self.draft = self.text.clone();
            }
            self.position = Some(index - 1);
            self.text = self.history[index - 1].clone();
        } else if !up && index < self.history.len() {
            self.position = (index + 1 < self.history.len()).then_some(index + 1);
            self.text = self
                .position
                .map_or_else(|| self.draft.clone(), |i| self.history[i].clone());
        } else {
            return;
        }
        self.cursor = self.text.len();
    }

    pub fn key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Left => self.cursor = self.previous(),
            KeyCode::Right => self.cursor = self.next(),
            KeyCode::Home => self.cursor = self.start(),
            KeyCode::End => self.cursor = self.end(),
            KeyCode::Up => self.vertical(true),
            KeyCode::Down => self.vertical(false),
            KeyCode::Backspace => {
                let previous = self.previous();
                self.text.drain(previous..self.cursor);
                self.cursor = previous;
                self.align_after_edit();
                self.position = None;
            }
            KeyCode::Delete => {
                self.text.drain(self.cursor..self.next());
                self.align_after_edit();
                self.position = None;
            }
            KeyCode::Char('a') if ctrl => self.cursor = self.start(),
            KeyCode::Char('e') if ctrl => self.cursor = self.end(),
            KeyCode::Char('u') if ctrl => {
                let start = self.start();
                if start != self.cursor {
                    self.text.drain(start..self.cursor);
                    self.cursor = start;
                    self.position = None;
                }
            }
            KeyCode::Char('k') if ctrl => {
                let end = self.end();
                if self.cursor != end {
                    self.text.drain(self.cursor..end);
                    self.position = None;
                }
            }
            KeyCode::Char('j') if ctrl => self.insert("\n"),
            KeyCode::Enter
                if key
                    .modifiers
                    .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT) =>
            {
                self.insert("\n")
            }
            KeyCode::Char(c) if !ctrl && !key.modifiers.contains(KeyModifiers::ALT) => {
                self.insert(&c.to_string())
            }
            _ => (),
        }
    }

    // Calculate the rows and the cursor from the same graphemes. A byte offset
    // or a count of scalar values would misplace it after CJK text and emoji.
    pub fn rows(&self, width: usize) -> Rows<'_> {
        let width = width.max(1);
        let mut lines = Vec::new();
        let (mut x, mut y, mut col, mut start) = (0, 0, 0, 0);
        for (index, grapheme) in self.text.grapheme_indices(true) {
            let cells = grapheme.width();
            let at_full_line_end = grapheme == "\n" && index == self.cursor && col >= width;
            if at_full_line_end || (grapheme != "\n" && col > 0 && col + cells > width) {
                lines.push(&self.text[start..index]);
                start = index;
                col = 0;
            }
            if index == self.cursor {
                x = col;
                y = lines.len();
            }
            if grapheme == "\n" {
                lines.push(&self.text[start..index]);
                start = index + 1;
                col = 0;
            } else {
                col += cells;
            }
        }
        lines.push(&self.text[start..]);
        if self.cursor == self.text.len() {
            if col >= width {
                lines.push("");
                col = 0;
            }
            x = col;
            y = lines.len() - 1;
        }
        Rows {
            lines,
            x: x.min(width - 1),
            y,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn inserting_a_joiner_and_removing_a_separator_realign_the_cursor() {
        let mut e = Editor::default();
        e.insert("abc👩💻");
        e.key(key(KeyCode::Left));
        e.insert("\u{200d}");
        assert_eq!(e.rows(40).x, 5);
        e.key(key(KeyCode::Backspace));
        assert_eq!(e.text, "abc");
        e.insert("a\n\u{301}");
        e.key(key(KeyCode::Left));
        e.key(key(KeyCode::Backspace));
        assert_eq!(e.text, "abca\u{301}");
        assert_eq!(e.cursor, e.text.len());
    }

    #[test]
    fn full_line_cursor_wraps_before_an_explicit_newline() {
        let mut e = Editor::default();
        e.insert("ab猫\nef");
        e.key(key(KeyCode::Up));
        e.key(key(KeyCode::End));
        let rows = e.rows(4);
        assert_eq!(rows.lines, ["ab猫", "", "ef"]);
        assert_eq!((rows.x, rows.y), (0, 1));
        e.key(key(KeyCode::Left));
        assert_eq!((e.rows(4).x, e.rows(4).y), (2, 0));
    }

    #[test]
    fn wraps_unicode_and_deletes_whole_graphemes() {
        let mut e = Editor::default();
        e.insert("猫e\u{301}🌈");
        let r = e.rows(4);
        assert_eq!(r.lines, ["猫e\u{301}", "🌈"]);
        assert_eq!((r.x, r.y), (2, 1));
        e.key(key(KeyCode::Left));
        e.key(key(KeyCode::Backspace));
        assert_eq!(e.text, "猫🌈");
        e.key(key(KeyCode::End));
        let r = e.rows(4);
        assert_eq!((r.x, r.y), (0, 1));
    }

    #[test]
    fn recalled_cli_prompts_use_the_same_line_boundaries_as_pastes() {
        let mut e = Editor::default();
        e.remember("first\r\nsecond\r\n".into());
        e.key(key(KeyCode::Up));
        assert_eq!(e.rows(40).lines, ["first", "second", ""]);
        e.key(key(KeyCode::Up));
        assert_eq!(e.rows(40).y, 1);
    }

    #[test]
    fn vertical_movement_stops_at_the_edges_without_history() {
        let mut e = Editor::default();
        e.insert("abc\ndef");
        e.key(key(KeyCode::Left));
        e.key(key(KeyCode::Down));
        assert_eq!(e.cursor, 6);
        e.key(key(KeyCode::Up));
        e.key(key(KeyCode::Up));
        assert_eq!(e.cursor, 2);
    }

    #[test]
    fn line_deletions_detach_recalled_prompts_from_history() {
        for (shortcut, expected) in [('k', "ab"), ('u', "c")] {
            let mut e = Editor::default();
            e.remember("abc".into());
            e.insert("draft");
            e.key(key(KeyCode::Up));
            e.key(key(KeyCode::Left));
            e.key(KeyEvent::new(
                KeyCode::Char(shortcut),
                KeyModifiers::CONTROL,
            ));
            e.key(key(KeyCode::Down));
            assert_eq!(e.text, expected);
        }
    }

    #[test]
    fn paste_normalizes_lines_and_history_restores_draft() {
        let mut e = Editor::default();
        e.remember("older".into());
        e.insert("a\r\nb\rc");
        e.key(key(KeyCode::Up));
        e.key(key(KeyCode::Up));
        assert_eq!(e.cursor, 1);
        e.key(key(KeyCode::Up));
        assert_eq!(e.text, "older");
        e.key(key(KeyCode::Down));
        assert_eq!(e.take(), "a\nb\nc");
    }
}
