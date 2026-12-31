use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Style, Stylize},
    text::{Line, Span, Text},
    widgets::{Block, Borders, Paragraph, Wrap},
};
use unicode_width::UnicodeWidthStr;

use super::{App, Mode, editor::Rows};
use crate::{
    display_text,
    session::{Part, Turn},
};

const BG: Color = Color::Rgb(18, 19, 23);
const PANEL: Color = Color::Rgb(34, 36, 43);
const TEXT: Color = Color::Rgb(234, 234, 239);
const MUTED: Color = Color::Rgb(155, 159, 174);
const GOLD: Color = Color::Rgb(255, 184, 105);
const MINT: Color = Color::Rgb(119, 224, 194);
const RED: Color = Color::Rgb(255, 137, 137);
const CODE: Color = Color::Rgb(158, 199, 255);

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

fn accent(app: &App) -> Color {
    match app.agent.mode {
        Mode::Build => GOLD,
        Mode::Plan => MINT,
    }
}

fn keys(items: &[(&'static str, &'static str)]) -> Line<'static> {
    let mut spans = Vec::new();
    for (key, action) in items {
        if !spans.is_empty() {
            spans.push("   ".into());
        }
        spans.push((*key).fg(TEXT).bold());
        spans.push(format!(" {action}").fg(MUTED));
    }
    Line::from(spans)
}

fn logo(f: &mut Frame, rect: Rect) {
    let lines = [
        (" /\\_/\\ ", "█▀▀  ▄▀█  ▀█▀"),
        ("( •.• )", "█    █▄█   █ "),
        (" > ^ < ", "▀▀▀  ▀ ▀   ▀ "),
    ];
    for (i, (face, word)) in lines.into_iter().enumerate() {
        let line = Line::from(vec![face.fg(GOLD), "   ".into(), word.fg(TEXT).bold()]).centered();
        f.render_widget(line, row(rect, i as u16));
    }
}

fn location(f: &mut Frame, rect: Rect, app: &App, home: bool) {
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
    } else if app.store.is_none() {
        "in memory".to_owned()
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
        spans.push("cat".bold().fg(GOLD));
        spans.push("  /  ".fg(MUTED));
    }
    spans.push(display_text(path).fg(MUTED));
    f.render_widget(Line::from(spans), Rect { width, ..rect });
    f.render_widget(Line::from(label).right_aligned().fg(MUTED), rect);
}

fn composer(f: &mut Frame, rect: Rect, app: &App, input: Rows<'_>) {
    let color = accent(app);
    f.render_widget(
        Block::default()
            .bg(PANEL)
            .borders(Borders::LEFT)
            .border_style(color),
        rect,
    );
    let inner = Rect::new(rect.x + 3, rect.y + 1, rect.width - 5, rect.height - 3);
    let status = row(inner, inner.height + 1);
    let mut mode = vec![
        app.agent.mode.name().bold().fg(color),
        "   ".into(),
        display_text(&app.agent.provider.model).fg(TEXT),
    ];
    let host = app.agent.provider.host();
    if status.width as usize > app.agent.provider.model.width() + host.width() + 25 {
        mode.push("  ·  ".fg(MUTED));
        mode.push(host.fg(MUTED));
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
    } else {
        if app.editor.text.is_empty() {
            let hint = match app.agent.mode {
                Mode::Build => "Ask cat to build, fix, or explain…",
                Mode::Plan => "Explore this project in read-only mode…",
            };
            f.render_widget(Line::from(hint).fg(MUTED), row(inner, 0));
        }
        let skip = (input.y + 1).saturating_sub(inner.height as usize);
        for (i, line) in input
            .lines
            .iter()
            .skip(skip)
            .take(inner.height as usize)
            .enumerate()
        {
            f.render_widget(Line::from(*line).fg(TEXT), row(inner, i as u16));
        }
        f.set_cursor_position((inner.x + input.x as u16, inner.y + (input.y - skip) as u16));
    }
}

fn transcript<'a>(lines: &mut Vec<Line<'a>>, turn: &'a Turn) {
    lines.push(Line::from("You").bold().fg(MINT));
    for line in turn.prompt.lines() {
        lines.push(Line::from(display_text(line)).fg(TEXT));
    }
    lines.push(Line::default());
    lines.push(Line::from("cat").fg(GOLD).bold());
    for part in &turn.parts {
        match part {
            Part::Tool { label, success } => {
                let icon = if *success {
                    "✓ ".fg(MINT)
                } else {
                    "× ".fg(RED)
                };
                lines.push(Line::from(vec![icon, display_text(label).fg(MUTED)]));
            }
            Part::Text(s) => {
                let mut code = false;
                for line in s.lines() {
                    if line.trim_start().starts_with("~~~") || line.trim_start().starts_with("```")
                    {
                        code = !code;
                        let lang = line.trim_start()[3..].trim();
                        lines.push(Line::from(format!("  {}", display_text(lang))).fg(MUTED));
                    } else if code {
                        lines.push(
                            Line::from(format!("  {}", display_text(line).replace('\t', "    ")))
                                .fg(CODE),
                        );
                    } else if line.starts_with('#') && line.trim_start_matches('#').starts_with(' ')
                    {
                        lines.push(
                            Line::from(display_text(line.trim_start_matches('#').trim_start()))
                                .fg(TEXT)
                                .bold(),
                        );
                    } else {
                        let spans: Vec<_> = line
                            .split('`')
                            .enumerate()
                            .map(|(i, s)| {
                                Span::styled(
                                    display_text(s),
                                    Style::default().fg(if i % 2 == 0 { TEXT } else { CODE }),
                                )
                            })
                            .collect();
                        lines.push(Line::from(spans));
                    }
                }
            }
        }
    }
    lines.push(Line::default());
}

fn viewport(f: &mut Frame, rect: Rect, lines: Vec<Line<'_>>, scroll: &mut u16, bottom: bool) {
    let paragraph = Paragraph::new(Text::from(lines)).wrap(Wrap { trim: false });
    let total = paragraph.line_count(rect.width).min(u16::MAX as usize) as u16;
    let max = total.saturating_sub(rect.height);
    *scroll = (*scroll).min(max);
    let offset = if bottom { max - *scroll } else { *scroll };
    f.render_widget(paragraph.scroll((offset, 0)), rect);
}

fn overlay(f: &mut Frame, rect: Rect, app: &mut App) {
    let area = Rect::new(rect.x, rect.y + 2, rect.width, rect.height - 5);
    app.page = area.height.saturating_sub(1).max(1);
    let (title, lines, legend) = if let Some(review) = &app.review {
        let lines = review
            .preview
            .lines()
            .map(|s| {
                let color = if s.starts_with('+') {
                    MINT
                } else if s.starts_with('-') {
                    RED
                } else if s.starts_with("@@") {
                    CODE
                } else {
                    TEXT
                };
                Line::from(display_text(s).replace('\t', "    ")).fg(color)
            })
            .collect::<Vec<_>>();
        let title = format!("{}?", display_text(&review.label));
        (
            title,
            lines,
            keys(&[("y", "allow once"), ("n", "deny"), ("esc", "stop")]),
        )
    } else {
        let lines = vec![
            Line::from("Conversation").fg(MINT).bold(),
            keys(&[("/new", "start fresh"), ("/resume", "last saved chat")]),
            keys(&[("/model NAME", "change model"), ("/quit", "exit")]),
            keys(&[("tab", "Build / Plan"), ("esc", "cancel request")]),
            Line::default(),
            Line::from("Editing").fg(MINT).bold(),
            keys(&[("enter", "send"), ("ctrl+j", "newline"), ("↑ ↓", "history")]),
            keys(&[
                ("ctrl+a / e", "line start / end"),
                ("ctrl+u / k", "erase to start / end"),
            ]),
            keys(&[("pgup / pgdn", "scroll"), ("ctrl+home / end", "jump")]),
            keys(&[("ctrl+c", "clear input or exit")]),
            Line::default(),
            Line::from("Connection").fg(MINT).bold(),
            Line::from(
                "Set OPENAI_API_KEY before launch, or set CAT_BASE_URL and CAT_MODEL for a compatible server. Use CAT_API_KEY if it requires a key.",
            ),
            Line::default(),
            Line::from(
                "Plan only reads project files. Build asks before each change or command. Approved commands run with your account's access.",
            ),
        ];
        ("cat   /   Help".into(), lines, keys(&[("esc", "close")]))
    };
    f.render_widget(Line::from(title).bold().fg(GOLD), row(rect, 0));
    viewport(f, area, lines, &mut app.scroll, false);
    f.render_widget(
        keys(&[("pgup / pgdn", "scroll")]),
        row(rect, rect.height - 2),
    );
    f.render_widget(legend, row(rect, rect.height - 1));
    app.review_visible = app.review.is_some();
}

pub(super) fn draw(f: &mut Frame, app: &mut App) {
    let screen = f.area();
    f.render_widget(Block::default().fg(TEXT).bg(BG), screen);
    if screen.width < 32 || screen.height < 10 {
        app.review_visible = false;
        f.render_widget(
            Paragraph::new("cat · Enlarge terminal to 32 × 10").wrap(Wrap { trim: true }),
            screen,
        );
        return;
    }
    let main = Rect::new(
        screen.x + 2,
        screen.y + 1,
        screen.width - 4,
        screen.height - 2,
    );
    if app.help || app.review.is_some() {
        return overlay(f, centered(main, 104), app);
    }
    let home = app.session.turns.is_empty() && app.job.is_none() && app.interrupted.is_none();
    let area = centered(main, if home { 76 } else { 104 });
    let input = app.editor.rows((area.width - 5) as usize);
    let note = app.notice.as_deref().or_else(|| {
        (home && !app.agent.provider.ready())
            .then_some("Set OPENAI_API_KEY or configure a local model with /help")
    });
    let notice = note.map(|s| {
        Paragraph::new(display_text(s))
            .fg(GOLD)
            .wrap(Wrap { trim: true })
    });
    let note_height = notice
        .as_ref()
        .map_or(0, |p| p.line_count(area.width).min(3) as u16)
        .min(area.height.saturating_sub(9));
    let max_input = area.height.saturating_sub(9 + note_height).clamp(1, 6);
    let height = 3 + input.lines.len().min(max_input as usize) as u16;
    let y = if home {
        app.scroll = 0;
        let show_logo = height + 8 + note_height <= area.height;
        let top = if show_logo { 5 } else { 0 };
        let start = area.y + area.height.saturating_sub(top + height + 2 + note_height) / 2;
        if show_logo {
            logo(f, Rect { y: start, ..area });
        }
        location(f, row(main, main.height - 1), app, true);
        start + top
    } else {
        let y = area.bottom() - height - 1 - note_height;
        let body = Rect::new(area.x, area.y + 2, area.width, y.saturating_sub(area.y + 2));
        let mut lines = Vec::new();
        for turn in &app.session.turns {
            transcript(&mut lines, turn);
        }
        if let Some(job) = &app.job {
            transcript(&mut lines, &job.turn);
        }
        if let Some(turn) = &app.interrupted {
            transcript(&mut lines, turn);
            lines.push(Line::from("Interrupted · not saved").fg(MUTED));
        }
        app.page = body.height.saturating_sub(1).max(1);
        viewport(f, body, lines, &mut app.scroll, true);
        location(f, row(area, 0), app, false);
        y
    };
    let prompt = Rect { y, height, ..area };
    composer(f, prompt, app, input);
    let hints = if app.job.is_some() {
        keys(&[("esc", "stop"), ("pgup", "scroll")])
    } else if area.width < 52 {
        keys(&[("enter", "send"), ("tab", "mode"), ("/help", "")])
    } else {
        keys(&[
            ("enter", "send"),
            ("ctrl+j", "newline"),
            ("tab", "mode"),
            ("/help", "commands"),
        ])
    };
    f.render_widget(hints, row(prompt, height));
    if let Some(p) = notice {
        f.render_widget(
            p,
            Rect {
                y: y + height + 1,
                height: note_height,
                ..area
            },
        );
    }
}
