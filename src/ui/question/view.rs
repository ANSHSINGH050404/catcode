//! Render the question in the space normally occupied by the composer.
//! Measure wrapped rows before scrolling so a long description or a terminal
//! resize cannot push the focused label or the custom input cursor off screen.

use super::{Dialog, Page};
use crate::{theme::Theme, ui::view::keys};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Stylize},
    text::{Line, Span},
    widgets::{Block, BorderType, Paragraph, Wrap},
};

fn hints(page: &Page, grouped: bool, width: u16, theme: &Theme) -> Line<'static> {
    if page.editor.is_some() {
        return keys(theme, &[("enter", "confirm"), ("esc", "back")]);
    }
    let mut items = vec![("↑↓", "move")];
    if page.question.multiple {
        items.push(("space", "toggle"));
    }
    items.push(("enter", "confirm"));
    if grouped {
        items.push(("tab", "next"));
    }
    items.push(("esc", "cancel"));
    let line = keys(theme, &items);
    if line.width() <= width as usize {
        line
    } else if page.question.multiple {
        Line::from("↑↓  space toggle  ↵ OK  esc").fg(theme.muted)
    } else {
        Line::from("↑↓  enter choose  esc cancel").fg(theme.muted)
    }
}

impl Dialog {
    pub(in crate::ui) fn draw(
        &mut self,
        f: &mut Frame,
        area: Rect,
        theme: &Theme,
        color: Color,
    ) -> u16 {
        let page = &self.pages[self.current];
        let q = &page.question;
        let width = area.width - 4;
        let mut lines: Vec<Line<'static>> = Vec::new();
        let mut height = 0;
        let mut focus = 0..0;
        let mut cursor = None;
        let wrap = Wrap { trim: false };
        let mut add = |line: Line<'static>| {
            let start = height;
            height += Paragraph::new(line.clone()).wrap(wrap).line_count(width);
            lines.push(line);
            start..height
        };
        add(Line::from(q.question.clone()).bold().fg(theme.text));
        if area.height >= 12 {
            add(Line::default());
        }
        if let Some(editor) = &page.editor {
            add(Line::from("Type your own answer").fg(color).bold());
            let rows = editor.rows(width as usize);
            for (i, text) in rows.lines.into_iter().enumerate() {
                let range = add(Line::from(text.to_owned()).fg(theme.text));
                if i == rows.y {
                    cursor = Some(rows.x);
                    focus = range;
                }
            }
        } else {
            for i in 0..=q.options.len() {
                let focused = i == page.focus;
                let checked = page
                    .checked
                    .get(i)
                    .copied()
                    .unwrap_or(page.custom.is_some());
                let mut prefix = if focused { "❯ " } else { "  " }.to_owned();
                if q.multiple {
                    prefix.push_str(if checked { "[✓] " } else { "[ ] " });
                }
                let mut label = vec![Span::raw(prefix)];
                let mut description = None;
                if let Some(choice) = q.options.get(i) {
                    label.push(format!("{}. {}", i + 1, choice.label).into());
                    if choice.recommended {
                        let badge = "  Recommended".bold();
                        label.push(if focused {
                            badge
                        } else {
                            badge.fg(theme.success)
                        });
                    }
                    if !choice.description.is_empty() {
                        description = Some(choice.description.as_str());
                    }
                } else {
                    label.push("Type your own answer".italic());
                    description = page.custom.as_deref();
                }
                let line = Line::from(label);
                let mut range = add(if focused {
                    line.fg(theme.bg).bg(color).bold()
                } else if checked {
                    line.fg(theme.success).bold()
                } else {
                    line.fg(theme.text)
                });
                if let Some(text) = description {
                    for part in text.lines() {
                        range.end = add(Line::from(format!("    {part}")).fg(theme.muted)).end;
                    }
                }
                if focused {
                    focus = range;
                }
            }
        }

        // Allow manual paging through a long question. Moving the highlight
        // resumes automatic scrolling, preferring the label over its details.
        self.window = height.min(usize::from(area.height - 3));
        if self.follow || cursor.is_some() {
            let top = focus.end.saturating_sub(self.window).min(focus.start);
            self.offset = self.offset.clamp(top, focus.start);
        }
        let max = height - self.window;
        self.offset = self.offset.min(max);
        let panel = Rect {
            y: area.bottom() - self.window as u16 - 3,
            height: self.window as u16 + 2,
            ..area
        };
        let title = format!(" Question {} of {} ", self.current + 1, self.pages.len());
        let mut border = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(color)
            .bg(theme.panel)
            .title(title.bold());
        if q.multiple {
            let count = if area.width >= 34 {
                format!(" {} selected ", page.count())
            } else {
                format!(" ✓ {} ", page.count())
            };
            border = border.title(Line::from(count).fg(theme.success).right_aligned());
        }
        if max > 0 && cursor.is_none() {
            let scroll = match (self.offset > 0, self.offset < max) {
                (true, true) => " ↑ PgUp · PgDn ↓ ",
                (true, false) => " ↑ PgUp ",
                _ => " PgDn ↓ ",
            };
            border = border.title_bottom(Line::from(scroll).right_aligned());
        }
        f.render_widget(border, panel);
        let body = Rect::new(panel.x + 2, panel.y + 1, width, self.window as u16);
        f.render_widget(
            Paragraph::new(lines)
                .wrap(wrap)
                .scroll((self.offset as u16, 0)),
            body,
        );
        if let Some(x) = cursor {
            f.set_cursor_position((
                body.x + x as u16,
                body.y + (focus.start - self.offset) as u16,
            ));
        }
        let footer = self.warning.map_or_else(
            || hints(page, self.pages.len() > 1, area.width, theme),
            |warning| Line::from(warning).fg(theme.danger),
        );
        f.render_widget(footer, Rect::new(area.x, panel.bottom(), area.width, 1));
        self.visible = true;
        panel.y
    }
}
