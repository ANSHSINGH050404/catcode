//! Render the terminal from [App] state. [draw] chooses the visible screen
//! and records layout details the input handler needs, including the page
//! height and whether an approval prompt has actually been displayed.

use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style, Stylize},
    text::{Line, Span, Text},
    widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap},
};
use unicode_width::UnicodeWidthStr;

use super::{App, Mode, editor::Rows, markdown, picker::Menu};
use crate::{
    display_text,
    session::{Part, Turn},
    theme::Theme,
};

fn row(rect: Rect, n: u16) -> Rect {
    Rect::new(rect.x, rect.y + n, rect.width, 1)
}

fn centered(rect: Rect, width: u16) -> Rect {
    let width = rect.width.min(width);
    Rect::new(
        rect.x + (rect.width - width) / 2,
        rect.y,
        width,
        rect.height,
    )
}

fn pad_x(rect: Rect, width: u16) -> Rect {
    let width = width.min(rect.width / 2);
    Rect::new(rect.x + width, rect.y, rect.width - width * 2, rect.height)
}

fn accent(app: &App) -> Color {
    match app.agent.mode {
        Mode::Build => app.theme.accent,
        Mode::Plan => app.theme.success,
    }
}

pub(super) fn keys(theme: &Theme, items: &[(&'static str, &'static str)]) -> Line<'static> {
    let mut spans = Vec::new();
    for (key, action) in items {
        if !spans.is_empty() {
            spans.push("   ".into());
        }
        spans.push((*key).fg(theme.text).bold());
        spans.push(format!(" {action}").fg(theme.muted));
    }
    Line::from(spans)
}

fn logo(f: &mut Frame, rect: Rect, theme: &Theme) {
    let lines = [
        (" /\\_/\\ ", "█▀▀  ▄▀█  ▀█▀"),
        ("( •.• )", "█    █▄█   █ "),
        (" > ^ < ", "▀▀▀  ▀ ▀   ▀ "),
    ];
    for (i, (face, word)) in lines.into_iter().enumerate() {
        let line = Line::from(vec![
            face.fg(theme.accent),
            "   ".into(),
            word.fg(theme.text).bold(),
        ])
        .centered();
        f.render_widget(line, row(rect, i as u16));
    }
}

fn location(f: &mut Frame, rect: Rect, app: &App, home: bool) {
    let theme = app.theme;
    let path = app.agent.workspace.root.to_string_lossy();
    let path = path.strip_prefix(r"\\?\").unwrap_or(&path);
    let short = app
        .agent
        .workspace
        .root
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(path);
    let label = if app.scroll > 0 {
        format!("↑ {} lines", app.scroll)
    } else if app.running > 0 {
        format!("{} running · /tasks", app.running)
    } else if app.store.is_none() {
        "in memory".to_owned()
    } else if let Some(id) = app.session.id() {
        if rect.width >= 46 {
            id.to_owned()
        } else {
            // Show the last eight random characters. /sessions has the full ASCII ID.
            format!("ses_…{}", &id[id.len() - 8..])
        }
    } else {
        format!("v{}", env!("CARGO_PKG_VERSION"))
    };
    let width = rect.width.saturating_sub(label.width() as u16 + 2);
    let path = if home && path.width() <= width as usize {
        path
    } else {
        short
    };
    let mut spans = Vec::new();
    if !home {
        spans.push("cat".bold().fg(theme.accent));
        spans.push("  /  ".fg(theme.muted));
    }
    spans.push(display_text(path).fg(theme.muted));
    f.render_widget(Line::from(spans), Rect { width, ..rect });
    f.render_widget(Line::from(label).right_aligned().fg(theme.muted), rect);
}

fn composer(f: &mut Frame, rect: Rect, app: &App, input: Rows<'_>) {
    let theme = app.theme;
    let color = accent(app);
    f.render_widget(
        Block::default()
            .bg(theme.panel)
            .borders(Borders::LEFT)
            .border_style(color),
        rect,
    );
    let inner = Rect::new(rect.x + 3, rect.y + 1, rect.width - 5, rect.height - 3);
    let status = row(inner, inner.height + 1);
    let mut mode = vec![
        app.agent.mode.name().bold().fg(color),
        "   ".into(),
        display_text(&app.agent.provider.model).fg(theme.text),
    ];
    let host = app.agent.provider.host();
    if status.width as usize > app.agent.provider.model.width() + host.width() + 25 {
        mode.push("  ·  ".fg(theme.muted));
        mode.push(host.fg(theme.muted));
    }
    f.render_widget(Line::from(mode), status);
    if let Some(job) = &app.job {
        let elapsed = app.started.elapsed();
        let spinner =
            ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"][(app.animation_frame % 10) as usize];
        let action = job.working.as_deref().unwrap_or("Thinking");
        let label = format!(
            "{spinner}  {}  ·  {}s",
            display_text(action),
            elapsed.as_secs()
        );
        f.render_widget(Line::from(label).fg(color), row(inner, 0));
    } else if app.key_input.is_some() {
        f.render_widget(
            Line::from("API key dialog open above…").fg(theme.muted),
            row(inner, 0),
        );
    } else if app.picker.as_ref().is_some_and(|p| p.menu == Menu::Models) {
        f.render_widget(
            Line::from("Model picker open above…").fg(theme.muted),
            row(inner, 0),
        );
    } else {
        if app.editor.text.is_empty() {
            let hint = match app.agent.mode {
                Mode::Build => "Ask cat to build, fix, or explain…",
                Mode::Plan => "Explore this project in read-only mode…",
            };
            f.render_widget(Line::from(hint).fg(theme.muted), row(inner, 0));
        }
        let skip = (input.y + 1).saturating_sub(inner.height as usize);
        for (i, line) in input
            .lines
            .iter()
            .skip(skip)
            .take(inner.height as usize)
            .enumerate()
        {
            f.render_widget(Line::from(*line).fg(theme.text), row(inner, i as u16));
        }
        f.set_cursor_position((inner.x + input.x as u16, inner.y + (input.y - skip) as u16));
    }
}

fn transcript(lines: &mut Vec<Line<'static>>, turn: &Turn, theme: &Theme) {
    lines.push(Line::from("You").bold().fg(theme.success));
    for line in turn.prompt.lines() {
        lines.push(Line::from(format!("  {}", display_text(line))).fg(theme.text));
    }
    lines.push(Line::default());
    lines.push(Line::from("cat").fg(theme.accent).bold());
    for (index, part) in turn.parts.iter().enumerate() {
        match part {
            Part::Tool { label, success } => {
                let icon = if *success {
                    "\u{2713} ".fg(theme.success)
                } else {
                    "\u{00d7} ".fg(theme.danger)
                };
                lines.push(Line::from(vec![
                    "  ".into(),
                    icon,
                    display_text(label).fg(theme.muted),
                ]));
            }
            Part::Text(s) => markdown::render(lines, s, theme),
            Part::Question(answer) => {
                lines.push(
                    Line::from(format!("  {}", display_text(&answer.question))).fg(theme.text),
                );
                lines.push(Line::default());
                lines.push(Line::from("You").bold().fg(theme.success));
                for choice in &answer.selected {
                    for (i, text) in choice.lines().enumerate() {
                        let mark = if i == 0 { "  ✓ " } else { "    " };
                        lines.push(Line::from(vec![
                            mark.fg(theme.success),
                            display_text(text).fg(theme.text),
                        ]));
                    }
                }
                if index + 1 < turn.parts.len() {
                    lines.push(Line::default());
                    lines.push(Line::from("cat").fg(theme.accent).bold());
                }
            }
        }
    }
    lines.push(Line::default());
}

// Paragraph takes a u16 scroll offset. Keep logical scroll positions wide
// and give each widget only a bounded part of the document.
fn viewport(f: &mut Frame, rect: Rect, lines: Vec<Line<'_>>, scroll: &mut usize, bottom: bool) {
    let mut pages = Vec::new();
    let mut page = Vec::new();
    let mut size = 0;
    let mut total = 0;
    let mut finish = |rows| {
        let paragraph = Paragraph::new(Text::from(rows)).wrap(Wrap { trim: false });
        let height = paragraph.line_count(rect.width);
        total += height;
        pages.push((paragraph, height));
    };
    for line in lines {
        // Each wrapped row consumes at least one byte, or one empty line.
        let bytes = line
            .spans
            .iter()
            .map(|s| s.content.len())
            .sum::<usize>()
            .max(1);
        if size + bytes > u16::MAX as usize && !page.is_empty() {
            finish(std::mem::take(&mut page));
            size = 0;
        }
        if bytes <= u16::MAX as usize {
            page.push(line);
            size += bytes;
            continue;
        }

        // One unbroken line can itself exceed the widget's scroll range.
        // Split it at grapheme boundaries without losing styles or content.
        let mut part = Line::default();
        let mut count = 0;
        for g in line.styled_graphemes(Style::default()) {
            if count == u16::MAX {
                finish(vec![std::mem::take(&mut part)]);
                count = 0;
            }
            if let Some(last) = part.spans.last_mut().filter(|s| s.style == g.style) {
                last.content.to_mut().push_str(g.symbol);
            } else {
                part.spans.push(Span::styled(g.symbol.to_owned(), g.style));
            }
            count += 1;
        }
        finish(vec![part]);
    }
    if !page.is_empty() {
        finish(page);
    }
    let max = total.saturating_sub(rect.height as usize);
    *scroll = (*scroll).min(max);
    // Zero follows the newest message in the transcript. In reviews and
    // help it means the first row, so opening a dialog shows its beginning.
    let mut offset = if bottom { max - *scroll } else { *scroll };
    let mut area = rect;
    for (paragraph, height) in pages {
        if offset >= height {
            offset -= height;
            continue;
        }
        let visible = (height - offset).min(area.height as usize) as u16;
        f.render_widget(
            paragraph.scroll((offset as u16, 0)),
            Rect {
                height: visible,
                ..area
            },
        );
        area.y += visible;
        area.height -= visible;
        if area.height == 0 {
            break;
        }
        offset = 0;
    }
}

fn overlay(f: &mut Frame, rect: Rect, app: &mut App) {
    let theme = app.theme;
    let rect = pad_x(rect, 2);
    let area = Rect::new(rect.x, rect.y + 2, rect.width, rect.height - 5);
    app.page = area.height.saturating_sub(1).max(1);
    let (title, lines, legend) = if let Some(review) = &app.review {
        let lines = review
            .preview
            .lines()
            .map(|s| {
                let color = if s.starts_with('+') {
                    theme.success
                } else if s.starts_with('-') {
                    theme.danger
                } else if s.starts_with("@@") {
                    theme.code
                } else {
                    theme.text
                };
                Line::from(display_text(s).replace('\t', "    ")).fg(color)
            })
            .collect::<Vec<_>>();
        let title = format!("{}?", display_text(&review.label));
        (
            title,
            lines,
            keys(
                &theme,
                &[("y", "allow once"), ("n", "deny"), ("esc", "stop")],
            ),
        )
    } else if let Some(panel) = &app.panel {
        let (title, body) = app.panel_text(panel);
        let lines = body
            .lines()
            .map(|s| Line::from(display_text(s).replace('\t', "    ")).fg(theme.text))
            .collect();
        (title, lines, keys(&theme, &[("esc", "close")]))
    } else {
        let lines = vec![
            Line::from("Conversation").fg(theme.success).bold(),
            keys(
                &theme,
                &[
                    ("/new", "start fresh"),
                    ("/sessions", "list chats"),
                    ("/resume [ID]", "reopen chat"),
                ],
            ),
            keys(
                &theme,
                &[
                    ("/provider NAME", "switch service"),
                    ("/model NAME", "change model"),
                ],
            ),
            keys(
                &theme,
                &[
                    ("/connect [NAME]", "save an API key"),
                    ("/theme NAME", "change theme"),
                ],
            ),
            keys(
                &theme,
                &[
                    ("/quit", "exit"),
                    ("tab", "Build / Plan"),
                    ("esc", "cancel request"),
                ],
            ),
            Line::default(),
            Line::from("Editing").fg(theme.success).bold(),
            keys(
                &theme,
                &[("enter", "send"), ("ctrl+j", "newline"), ("↑ ↓", "history")],
            ),
            keys(
                &theme,
                &[
                    ("ctrl+a / e", "line start / end"),
                    ("ctrl+u / k", "erase to start / end"),
                ],
            ),
            keys(
                &theme,
                &[("pgup / pgdn", "scroll"), ("ctrl+home / end", "jump")],
            ),
            keys(&theme, &[("ctrl+c", "clear input or exit")]),
            keys(
                &theme,
                &[
                    ("↑ ↓", "picker"),
                    ("enter / tab", "complete"),
                    ("esc", "close picker"),
                ],
            ),
            Line::default(),
            Line::from("Connection").fg(theme.success).bold(),
            Line::from(
                "Use /provider gemini, openrouter, openai or custom. /connect saves a key in auth.json. Before launch set GEMINI_API_KEY, OPENROUTER_API_KEY, OPENAI_API_KEY, or CAT_BASE_URL.",
            ),
            Line::default(),
            Line::from(
                "Plan only reads project files. Build asks before each change, command, web search or browser action. Approved commands run with your account's access.",
            ),
            Line::default(),
            Line::from("Build tools").fg(theme.success).bold(),
            Line::from(
                "Ask cat to search the web with Exa, open a URL or test a form in a temporary browser.",
            ),
            keys(
                &theme,
                &[("/agents", "profiles"), ("/agent NAME PROMPT", "delegate")],
            ),
            keys(
                &theme,
                &[
                    ("/bg COMMAND", "run in background"),
                    ("/bg-agent NAME PROMPT", "delegate in background"),
                ],
            ),
            keys(
                &theme,
                &[
                    ("/tasks [ID]", "list or inspect"),
                    ("/cancel ID", "stop task"),
                ],
            ),
            keys(
                &theme,
                &[
                    ("/mcp", "servers and tools"),
                    ("/hooks", "configured hooks"),
                ],
            ),
        ];
        (
            "cat   /   Help".into(),
            lines,
            keys(&theme, &[("esc", "close")]),
        )
    };
    f.render_widget(Line::from(title).bold().fg(theme.accent), row(rect, 0));
    viewport(f, area, lines, &mut app.scroll, false);
    f.render_widget(
        keys(&theme, &[("pgup / pgdn", "scroll")]),
        row(rect, rect.height - 2),
    );
    f.render_widget(legend, row(rect, rect.height - 1));
    app.review_visible = app.review.is_some();
}

fn render_hints(f: &mut Frame, hints: Line<'_>, rect: Rect) {
    // Use the margins when the normal inset would cut off a shortcut.
    let width = rect.width.max(hints.width() as u16).min(f.area().width);
    let x = f.area().x + (f.area().width - width) / 2;
    f.render_widget(hints, Rect { x, width, ..rect });
}

fn key_dialog(f: &mut Frame, area: Rect, prompt_y: u16, app: &App) {
    let Some(keys) = &app.key_input else { return };
    if app.job.is_some() {
        return;
    }
    let theme = app.theme;
    let service = app.agent.provider.service;
    let label = format!("{} key · {}", service.name(), service.key_name());
    let width = area
        .width
        .max(label.width() as u16 + 4)
        .min(72)
        .min(f.area().width);
    let x = f.area().x + (f.area().width - width) / 2;
    let height = 5.min(area.height);
    let available = prompt_y.saturating_sub(area.y).saturating_sub(1);
    let y = if available >= height {
        prompt_y.saturating_sub(height + 1)
    } else {
        area.y + area.height.saturating_sub(height) / 2
    };
    let rect = Rect::new(x, y, width, height);
    let title = format!(" Connect · {} ", service.name());
    f.render_widget(Clear, rect);
    f.render_widget(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(theme.accent))
            .style(Style::default().bg(theme.panel))
            .title(title.fg(theme.accent)),
        rect,
    );
    let inner = pad_x(
        Rect::new(
            rect.x + 1,
            rect.y + 1,
            rect.width.saturating_sub(2),
            rect.height.saturating_sub(2),
        ),
        1,
    );
    if keys.invalid {
        f.render_widget(
            Line::from("Enter a key without spaces").fg(theme.danger),
            row(inner, 0),
        );
    } else {
        f.render_widget(
            Line::from(if label.width() <= inner.width as usize {
                label.as_str()
            } else {
                service.key_name()
            })
            .fg(theme.accent),
            row(inner, 0),
        );
    }
    let masked = "•".repeat(keys.len().min(inner.width.saturating_sub(1) as usize));
    if masked.is_empty() {
        f.render_widget(
            Line::from("Paste or type key").fg(theme.muted),
            row(inner, 1),
        );
    } else {
        f.render_widget(Line::from(masked.clone()).fg(theme.text), row(inner, 1));
    }
    if inner.height >= 3 {
        f.render_widget(
            Line::from("enter save · esc cancel · paste works").fg(theme.muted),
            row(inner, 2),
        );
    }
    let cursor_x = inner.x + masked.width() as u16;
    f.set_cursor_position((cursor_x.min(inner.right().saturating_sub(1)), inner.y + 1));
}

fn theme_chips(theme: &Theme) -> Vec<Span<'static>> {
    let colors = [
        theme.accent,
        theme.success,
        theme.danger,
        theme.code,
        theme.keyword,
    ];
    let mut spans = Vec::with_capacity(colors.len() * 2 - 1);
    for (index, color) in colors.into_iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw(" "));
        }
        spans.push(Span::styled("  ", Style::default().bg(color)));
    }
    spans
}

fn theme_preview(theme: &Theme) -> Vec<Line<'static>> {
    let bold = |color: Color| Style::default().fg(color).add_modifier(Modifier::BOLD);
    let bar = [
        theme.accent,
        theme.success,
        theme.danger,
        theme.code,
        theme.keyword,
    ]
    .into_iter()
    .map(|color| Span::styled("    ", Style::default().bg(color)))
    .collect::<Vec<_>>();
    vec![
        Line::from(vec![
            Span::styled(" You", bold(theme.success)),
            Span::styled("  cat", bold(theme.accent)),
            Span::styled("  muted", Style::default().fg(theme.muted)),
            Span::styled("  dim", Style::default().fg(theme.dim)),
        ]),
        Line::from(vec![
            Span::styled(
                " Build ",
                Style::default()
                    .fg(theme.bg)
                    .bg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
            Span::styled(
                " Plan ",
                Style::default()
                    .fg(theme.bg)
                    .bg(theme.success)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("  text", Style::default().fg(theme.text)),
        ]),
        Line::from(vec![
            Span::styled(" ✓ ok", Style::default().fg(theme.success)),
            Span::styled("  × error", Style::default().fg(theme.danger)),
            Span::styled("  +add", Style::default().fg(theme.success)),
            Span::styled("  -del", Style::default().fg(theme.danger)),
        ]),
        Line::from(vec![
            Span::styled(" fn", Style::default().fg(theme.keyword)),
            Span::styled(" main()", Style::default().fg(theme.code)),
            Span::styled(" 42", Style::default().fg(theme.accent)),
            Span::styled(" \"ok\"", Style::default().fg(theme.success)),
            Span::styled(" //", Style::default().fg(theme.dim)),
        ]),
        Line::from(bar),
    ]
}

fn picker_popup(f: &mut Frame, area: Rect, prompt_y: u16, app: &App) {
    let Some(picker) = &app.picker else { return };
    if app.job.is_some() || app.key_input.is_some() {
        return;
    }
    let theme = app.theme;
    let max_height = prompt_y.saturating_sub(area.y).saturating_sub(1);
    let modal = picker.menu == Menu::Models;
    let themes = picker.menu == Menu::Themes;
    let width = if modal {
        area.width
    } else if themes {
        area.width.min(76)
    } else {
        area.width.min(72)
    };
    let x = area.x + (area.width - width) / 2;
    let failed = modal && picker.failed;
    let search_rows = u16::from(modal);
    let desired = picker.items.len() + usize::from(modal) + usize::from(failed) + 2;
    let minimum = 3 + search_rows + u16::from(failed);
    let centered = max_height < minimum;
    let ceiling = if centered { area.height } else { max_height }.min(if themes { 14 } else { 12 });
    let height = desired.clamp(minimum as usize, ceiling as usize) as u16;
    let y = if centered {
        area.y + (area.height - height) / 2
    } else {
        prompt_y - height - 1
    };
    let rect = Rect::new(x, y, width, height);
    let title = match picker.menu {
        Menu::Commands => " Commands ".to_owned(),
        Menu::Providers => " Providers ".to_owned(),
        Menu::Themes => " Themes · ↑↓ preview ".to_owned(),
        Menu::Models => {
            let mut title = format!(" Models · {}", picker.matches);
            if !app.agent.provider.ready() {
                title.push_str(" · presets");
            }
            if picker.request.is_some() {
                title.push_str(" · loading…");
            }
            if picker.failed {
                title.push_str(" · unavailable");
            }
            title.push(' ');
            title
        }
    };
    f.render_widget(Clear, rect);
    f.render_widget(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(theme.muted))
            .style(Style::default().bg(theme.panel))
            .title(title.fg(theme.muted)),
        rect,
    );
    let inner = pad_x(
        Rect::new(
            rect.x + 1,
            rect.y + 1,
            rect.width.saturating_sub(2),
            rect.height.saturating_sub(2),
        ),
        1,
    );
    let list_height = inner.height.saturating_sub(search_rows + u16::from(failed)) as usize;
    let avail = inner.width as usize;
    let preview_theme = picker
        .items
        .get(picker.selected)
        .filter(|_| themes)
        .and_then(|item| Theme::parse(&item.label).ok());
    let side_preview = preview_theme.is_some() && inner.width >= 60;
    let list_width = if side_preview { 31 } else { avail };
    if modal {
        let line = if picker.invalid_query {
            Line::from(" Enter one valid model ID").fg(theme.danger)
        } else if picker.query.is_empty() {
            Line::from(" Search: model name or ID").fg(theme.muted)
        } else {
            Line::from(vec![
                Span::styled(" Search: ", Style::default().fg(theme.muted)),
                Span::styled(display_text(&picker.query), Style::default().fg(theme.text)),
            ])
        };
        f.render_widget(line, row(inner, 0));
        let offset =
            (9 + display_text(&picker.query).width()).min(inner.width.saturating_sub(1) as usize);
        let cursor_x = inner.x + offset as u16;
        f.set_cursor_position((cursor_x, inner.y));
    }
    if picker.items.is_empty() {
        if list_height > 0 {
            let message = if modal && picker.request.is_some() {
                " Loading models…"
            } else if modal && picker.query.is_empty() && !picker.failed {
                " No models returned"
            } else {
                " No matches"
            };
            f.render_widget(Line::from(message).fg(theme.muted), row(inner, search_rows));
        }
    } else if list_height > 0 {
        let start = picker
            .selected
            .saturating_sub(list_height.saturating_sub(1));
        let end = (start + list_height).min(picker.items.len());
        for (offset, item) in picker.items[start..end].iter().enumerate() {
            let selected = start + offset == picker.selected;
            let label = display_text(&item.label);
            let detail = display_text(&item.detail);
            let label_width = label.width();
            let used = 1 + label_width;
            let mut spans = vec![Span::styled(
                format!(" {label}"),
                if selected {
                    Style::default()
                } else {
                    Style::default().fg(theme.text)
                },
            )];
            if themes {
                if let Ok(option) = Theme::parse(&item.label) {
                    let chips = theme_chips(&option);
                    let chip_width = 14;
                    if used + 1 + chip_width <= list_width {
                        spans.push(Span::raw(" ".repeat(list_width - used - chip_width)));
                        spans.extend(chips);
                    } else if used < list_width {
                        spans.push(Span::raw(" ".repeat(list_width - used)));
                    }
                }
            } else if !detail.is_empty()
                && used + 2 < avail
                && (modal || used + detail.width() + 2 <= avail)
            {
                let gap = (avail - used - 1).saturating_sub(detail.width()).max(1);
                spans.push(Span::raw(" ".repeat(gap)));
                spans.push(Span::styled(
                    detail.to_owned(),
                    Style::default().fg(if selected { theme.bg } else { theme.muted }),
                ));
                spans.push(Span::raw(" "));
            } else if used < avail {
                spans.push(Span::raw(" ".repeat(avail - used)));
            }
            let style = if selected {
                Style::default().bg(theme.accent).fg(theme.bg).bold()
            } else {
                Style::default()
            };
            let mut line_rect = row(inner, search_rows + offset as u16);
            line_rect.width = line_rect.width.min(list_width as u16);
            f.render_widget(Line::from(spans).style(style), line_rect);
        }
    }
    if side_preview && list_height > 0 {
        let Some(highlighted) = preview_theme else {
            return;
        };
        let divider_x = inner.x + 32;
        for offset in 0..inner.height {
            f.render_widget(
                Line::from("│").fg(theme.border),
                Rect::new(divider_x, inner.y + offset, 1, 1),
            );
        }
        let card = Rect::new(
            inner.x + 34,
            inner.y,
            inner.width.saturating_sub(34),
            inner.height,
        );
        let saved = app.theme_before_preview.unwrap_or(theme);
        let mut header = vec![Span::styled(
            "Preview",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        )];
        if highlighted == saved {
            header.push(Span::styled(
                "  Current",
                Style::default().fg(theme.success),
            ));
        } else {
            header.push(Span::styled(
                "  Enter to apply",
                Style::default().fg(theme.muted),
            ));
        }
        f.render_widget(Line::from(header), row(card, 0));
        for (index, line) in theme_preview(&theme).into_iter().enumerate() {
            let line_y = (index + 1) as u16;
            if line_y >= card.height {
                break;
            }
            f.render_widget(line, row(card, line_y));
        }
    }
    if failed {
        f.render_widget(
            Line::from(" Could not list models · Ctrl+R to retry or type an ID").fg(theme.danger),
            row(inner, search_rows + list_height as u16),
        );
    }
}

fn toast(f: &mut Frame, area: Rect, app: &App) {
    if app.notice_until.is_none() {
        return;
    }
    let Some(message) = app.notice.as_deref() else {
        return;
    };
    if area.width < 28 || area.height < 5 {
        return;
    }
    let theme = app.theme;
    let width = area.width.min(64);
    let paragraph = Paragraph::new(display_text(message)).wrap(Wrap { trim: true });
    let text_height = paragraph.line_count(width.saturating_sub(4)) as u16;
    let height = text_height.clamp(1, area.height.saturating_sub(2)) + 2;
    let rect = Rect::new(area.x + area.width - width, area.y, width, height);
    let color = if app.notice_error {
        theme.danger
    } else {
        theme.accent
    };
    let title = if app.notice_error {
        " Error "
    } else {
        " Notice "
    };
    f.render_widget(Clear, rect);
    f.render_widget(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(color))
            .style(Style::default().bg(theme.panel))
            .title(title.fg(color).bold()),
        rect,
    );
    let inner = Rect::new(
        rect.x + 2,
        rect.y + 1,
        rect.width.saturating_sub(4),
        rect.height.saturating_sub(2),
    );
    f.render_widget(
        paragraph.style(Style::default().fg(theme.text).bg(theme.panel)),
        inner,
    );
}

pub(super) fn draw(f: &mut Frame, app: &mut App) {
    app.expire_notice();
    let theme = app.theme;
    let screen = f.area();
    f.render_widget(Block::default().fg(theme.text).bg(theme.bg), screen);
    if screen.width < 32 || screen.height < 10 {
        app.hide_decisions();
        f.render_widget(
            Paragraph::new("cat · Enlarge terminal to 32 × 10").wrap(Wrap { trim: true }),
            screen,
        );
        return;
    }
    let outer_x = if screen.width >= 40 { 4 } else { 2 };
    let main = Rect::new(
        screen.x + outer_x,
        screen.y + 1,
        screen.width - outer_x * 2,
        screen.height - 2,
    );
    if app.help || app.panel.is_some() || app.review.is_some() {
        overlay(f, centered(main, 104), app);
        toast(f, main, app);
        return;
    }
    let home = app.session.turns.is_empty()
        && app.job.is_none()
        && app.interrupted.is_none()
        && app.question.is_none();
    let area = centered(main, if home { 76 } else { 104 });
    let color = accent(app);
    let question_top = app
        .question
        .as_mut()
        .map(|dialog| dialog.draw(f, area, &theme, color));
    let input = app.editor.rows((area.width - 5) as usize);
    let note = (home && !app.agent.provider.ready()).then(|| {
        format!(
            "Use /connect or set {} for {}",
            app.agent.provider.service.key_name(),
            app.agent.provider.service.name()
        )
    });
    let notice = note.as_deref().map(|s| {
        Paragraph::new(display_text(s))
            .fg(theme.accent)
            .wrap(Wrap { trim: true })
    });
    let note_width = area.width.saturating_sub(6);
    let note_height = notice
        .as_ref()
        .map_or(0, |p| p.line_count(note_width).min(3) as u16)
        .min(area.height.saturating_sub(9));
    let max_input = area.height.saturating_sub(9 + note_height).clamp(1, 6);
    let height = 3 + input.lines.len().min(max_input as usize) as u16;
    let y = if home {
        app.scroll = 0;
        let show_logo = height + 8 + note_height <= area.height;
        let top = if show_logo { 5 } else { 0 };
        let start = area.y + area.height.saturating_sub(top + height + 2 + note_height) / 2;
        if show_logo {
            logo(f, Rect { y: start, ..area }, &theme);
        }
        location(f, pad_x(row(main, main.height - 1), 2), app, true);
        start + top
    } else {
        let y = question_top.unwrap_or(area.bottom() - height - 1 - note_height);
        if y < area.y + 2 {
            return;
        }
        let body = Rect::new(
            area.x + 2,
            area.y + 2,
            area.width.saturating_sub(4),
            y.saturating_sub(area.y + 2),
        );
        let mut lines = Vec::new();
        for turn in &app.session.turns {
            transcript(&mut lines, turn, &theme);
        }
        if let Some(job) = &app.job {
            transcript(&mut lines, &job.turn, &theme);
        }
        if let Some(turn) = &app.interrupted {
            transcript(&mut lines, turn, &theme);
            lines.push(Line::from("Interrupted · not saved").fg(theme.muted));
        }
        // Don't let the final turn's spacer occupy the only visible row.
        if body.height == 1 && lines.last().is_some_and(|line| line.spans.is_empty()) {
            lines.pop();
        }
        app.page = body.height.saturating_sub(1).max(1);
        viewport(f, body, lines, &mut app.scroll, true);
        location(f, pad_x(row(area, 0), 2), app, false);
        f.render_widget(
            Line::from("\u{2500}".repeat(area.width as usize)).fg(theme.border),
            row(area, 1),
        );
        y
    };
    if question_top.is_some() {
        return;
    }
    let prompt = Rect { y, height, ..area };
    composer(f, prompt, app, input);
    let hints = if app.job.is_some() {
        keys(&theme, &[("esc", "stop"), ("pgup", "scroll")])
    } else if app.key_input.is_some() {
        keys(&theme, &[("enter", "save"), ("esc", "cancel")])
    } else if app
        .picker
        .as_ref()
        .is_some_and(|picker| picker.menu == Menu::Models)
    {
        let mut shortcuts = vec![("↑↓", "scroll"), ("enter", "select")];
        if app.agent.provider.ready() {
            shortcuts.push(("ctrl+r", "refresh"));
        }
        shortcuts.push(("esc", "keep current"));
        keys(&theme, &shortcuts)
    } else if app.picker.is_some() {
        keys(
            &theme,
            &[("↑↓", "select"), ("enter", "complete"), ("esc", "close")],
        )
    } else if screen.width < 55 {
        keys(&theme, &[("enter", "send"), ("tab", "mode"), ("/help", "")])
    } else {
        keys(
            &theme,
            &[
                ("enter", "send"),
                ("ctrl+j", "newline"),
                ("tab", "mode"),
                ("/help", "commands"),
            ],
        )
    };
    let hint_rect = if area.width >= 52 {
        pad_x(row(prompt, height), 3)
    } else {
        row(prompt, height)
    };
    render_hints(f, hints, hint_rect);
    if let Some(p) = notice {
        f.render_widget(
            p,
            Rect {
                x: area.x + 3,
                y: y + height + 1,
                width: note_width,
                height: note_height,
            },
        );
    }
    picker_popup(f, area, y, app);
    if let Some(picker) = &mut app.picker {
        picker.selection_pending_draw = false;
    }
    key_dialog(f, area, y, app);
    toast(f, main, app);
}
