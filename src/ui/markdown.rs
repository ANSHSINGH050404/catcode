//! Render a subset of Markdown as styled terminal lines. [render] handles
//! block structure first, then formats inline spans in prose and highlights
//! recognized languages inside code fences.

use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};

use crate::{display_text, theme::Theme};

const INDENT: &str = "  ";

#[derive(Clone, Copy)]
struct Syntax {
    line_comments: &'static [&'static str],
    block_comments: bool,
    quotes: &'static str,
    keywords: &'static [&'static str],
}

const RUST: Syntax = Syntax {
    line_comments: &["//"],
    block_comments: true,
    quotes: "\"",
    keywords: &[
        "Self", "Some", "None", "Ok", "Err", "as", "async", "await", "break", "const", "continue",
        "crate", "dyn", "else", "enum", "extern", "false", "fn", "for", "if", "impl", "in", "let",
        "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self", "static", "struct",
        "super", "trait", "true", "type", "unsafe", "use", "where", "while",
    ],
};

const PYTHON: Syntax = Syntax {
    line_comments: &["#"],
    block_comments: false,
    quotes: "'\"",
    keywords: &[
        "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class",
        "continue", "def", "del", "elif", "else", "except", "finally", "for", "from", "global",
        "if", "import", "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return",
        "try", "while", "with", "yield",
    ],
};

const JS: Syntax = Syntax {
    line_comments: &["//"],
    block_comments: true,
    quotes: "'\"`",
    keywords: &[
        "async",
        "await",
        "break",
        "case",
        "catch",
        "class",
        "const",
        "continue",
        "default",
        "delete",
        "do",
        "else",
        "enum",
        "export",
        "extends",
        "false",
        "finally",
        "for",
        "from",
        "function",
        "if",
        "implements",
        "import",
        "in",
        "instanceof",
        "interface",
        "let",
        "new",
        "null",
        "of",
        "private",
        "protected",
        "public",
        "readonly",
        "return",
        "static",
        "super",
        "switch",
        "this",
        "throw",
        "true",
        "try",
        "type",
        "typeof",
        "undefined",
        "var",
        "void",
        "while",
        "yield",
    ],
};

const C_LIKE: Syntax = Syntax {
    line_comments: &["//"],
    block_comments: true,
    quotes: "'\"",
    keywords: &[
        "abstract",
        "as",
        "auto",
        "bool",
        "break",
        "case",
        "catch",
        "char",
        "class",
        "const",
        "continue",
        "default",
        "delete",
        "do",
        "double",
        "else",
        "enum",
        "extends",
        "false",
        "final",
        "finally",
        "float",
        "for",
        "fun",
        "function",
        "if",
        "implements",
        "import",
        "in",
        "int",
        "interface",
        "let",
        "long",
        "namespace",
        "new",
        "nil",
        "null",
        "nullptr",
        "override",
        "package",
        "private",
        "protected",
        "public",
        "return",
        "short",
        "signed",
        "static",
        "struct",
        "super",
        "switch",
        "template",
        "this",
        "throw",
        "true",
        "try",
        "typedef",
        "typename",
        "union",
        "unsigned",
        "using",
        "val",
        "var",
        "virtual",
        "void",
        "volatile",
        "while",
    ],
};

const GO: Syntax = Syntax {
    line_comments: &["//"],
    block_comments: true,
    quotes: "`\"",
    keywords: &[
        "break",
        "case",
        "chan",
        "const",
        "continue",
        "default",
        "defer",
        "else",
        "fallthrough",
        "false",
        "for",
        "func",
        "go",
        "goto",
        "if",
        "import",
        "interface",
        "map",
        "nil",
        "package",
        "range",
        "return",
        "select",
        "struct",
        "switch",
        "true",
        "type",
        "var",
    ],
};

const SHELL: Syntax = Syntax {
    line_comments: &["#"],
    block_comments: false,
    quotes: "'\"",
    keywords: &[
        "case", "cd", "do", "done", "elif", "else", "esac", "export", "fi", "for", "function",
        "if", "in", "local", "readonly", "return", "set", "source", "then", "unset", "while",
    ],
};

const JSON: Syntax = Syntax {
    line_comments: &[],
    block_comments: false,
    quotes: "\"",
    keywords: &["false", "null", "true"],
};

const CONFIG: Syntax = Syntax {
    line_comments: &["#"],
    block_comments: false,
    quotes: "'\"",
    keywords: &["false", "null", "true"],
};

const SQL: Syntax = Syntax {
    line_comments: &["--"],
    block_comments: true,
    quotes: "'\"",
    keywords: &[
        "AND", "AS", "BY", "CREATE", "DELETE", "FROM", "GROUP", "HAVING", "INSERT", "INTO", "JOIN",
        "LIMIT", "NOT", "NULL", "ON", "OR", "ORDER", "SELECT", "SET", "TABLE", "UPDATE", "VALUES",
        "WHERE", "and", "as", "by", "create", "delete", "from", "group", "having", "insert",
        "into", "join", "limit", "not", "null", "on", "or", "order", "select", "set", "table",
        "update", "values", "where",
    ],
};

struct CodeBlock {
    fence: String,
    syntax: Option<&'static Syntax>,
    block_comment: bool,
}

pub(super) fn render(lines: &mut Vec<Line<'static>>, text: &str, theme: &Theme) {
    let start = lines.len();
    let mut code: Option<CodeBlock> = None;
    let mut last_blank = false;
    for raw in text.lines() {
        if let Some(block) = code.as_mut() {
            // A longer opening fence can contain examples with shorter
            // fences. Only the same marker at least as long closes the block.
            let line = raw.replace('\t', "    ");
            if let Some((marker, "")) = fence(&line)
                && marker.starts_with(&block.fence)
            {
                lines.push(code_footer(theme));
                code = None;
            } else {
                lines.push(code_line(block, &line, theme));
            }
            last_blank = false;
            continue;
        }
        let expanded = raw.replace('\t', "    ");
        if is_rule(&expanded) {
            lines.push(Line::from(Span::styled(
                format!("{INDENT}{}", "\u{2500}".repeat(28)),
                Style::default().fg(theme.border),
            )));
            last_blank = false;
            continue;
        }
        if let Some((marker, lang)) = fence(&expanded) {
            lines.push(code_top(lang, theme));
            code = Some(CodeBlock {
                fence: marker.to_owned(),
                syntax: syntax_for(lang),
                block_comment: false,
            });
            last_blank = false;
            continue;
        }
        if expanded.trim().is_empty() {
            if !last_blank {
                lines.push(Line::default());
                last_blank = true;
            }
            continue;
        }
        last_blank = false;
        if let Some((level, content)) = heading(&expanded) {
            let style = match level {
                1 => Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
                2 => Style::default()
                    .fg(theme.success)
                    .add_modifier(Modifier::BOLD),
                _ => Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
            };
            let mut spans = vec![Span::raw(INDENT)];
            spans.extend(inline(content, style, theme));
            lines.push(Line::from(spans));
            continue;
        }
        let trimmed = expanded.trim_start();
        let indent_len = expanded.len() - trimmed.len();
        let indent = &expanded[..indent_len];
        if let Some((level, content)) = quote(trimmed) {
            let mut spans = vec![Span::raw(format!("{INDENT}{indent}"))];
            for _ in 0..level {
                spans.push(Span::styled("\u{2502} ", Style::default().fg(theme.dim)));
            }
            spans.extend(inline(
                content,
                Style::default()
                    .fg(theme.muted)
                    .add_modifier(Modifier::ITALIC),
                theme,
            ));
            lines.push(Line::from(spans));
            continue;
        }
        if let Some(content) = bullet(trimmed) {
            let mut spans = vec![
                Span::raw(format!("{INDENT}{indent}")),
                Span::styled("\u{2022} ", Style::default().fg(theme.accent)),
            ];
            spans.extend(inline(content, Style::default().fg(theme.text), theme));
            lines.push(Line::from(spans));
            continue;
        }
        if let Some((marker, content)) = numbered(trimmed) {
            let mut spans = vec![
                Span::raw(format!("{INDENT}{indent}")),
                Span::styled(format!("{marker} "), Style::default().fg(theme.accent)),
            ];
            spans.extend(inline(content, Style::default().fg(theme.text), theme));
            lines.push(Line::from(spans));
            continue;
        }
        let mut spans = vec![Span::raw(INDENT)];
        spans.extend(inline(&expanded, Style::default().fg(theme.text), theme));
        lines.push(Line::from(spans));
    }
    // A streamed reply can end mid-block. Draw a footer for this frame
    // without inserting a closing fence into the saved assistant text.
    if code.is_some() {
        lines.push(code_footer(theme));
    }
    while lines.len() > start && lines.last().is_some_and(|line| line.spans.is_empty()) {
        lines.pop();
    }
}

fn fence(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim_start();
    let marker = trimmed.as_bytes().first()?;
    if !matches!(marker, b'`' | b'~') {
        return None;
    }
    let len = trimmed.bytes().take_while(|b| b == marker).count();
    if len < 3 {
        return None;
    }
    let (run, rest) = trimmed.split_at(len);
    Some((run, rest.split_whitespace().next().unwrap_or("")))
}

fn is_rule(line: &str) -> bool {
    let compact: String = line.chars().filter(|ch| !ch.is_whitespace()).collect();
    compact.len() >= 3
        && (compact.chars().all(|ch| ch == '-')
            || compact.chars().all(|ch| ch == '*')
            || compact.chars().all(|ch| ch == '_'))
}

fn heading(line: &str) -> Option<(usize, &str)> {
    let trimmed = line.trim_start();
    let level = trimmed.bytes().take_while(|&byte| byte == b'#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let after = &trimmed[level..];
    if !after.is_empty() && !after.starts_with(' ') && !after.starts_with('\t') {
        return None;
    }
    let content = after.trim();
    (!content.is_empty()).then_some((level, content))
}

fn quote(line: &str) -> Option<(usize, &str)> {
    let mut rest = line;
    let mut level = 0;
    while let Some(next) = rest.strip_prefix('>') {
        level += 1;
        rest = next.strip_prefix(' ').unwrap_or(next);
    }
    (level > 0).then_some((level, rest))
}

fn bullet(line: &str) -> Option<&str> {
    ["- ", "* ", "+ "]
        .into_iter()
        .find_map(|marker| line.strip_prefix(marker))
}

fn numbered(line: &str) -> Option<(&str, &str)> {
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 || digits > 3 {
        return None;
    }
    let after = &line[digits..];
    let content = after
        .strip_prefix(". ")
        .or_else(|| after.strip_prefix(") "))?;
    Some((&line[..digits + 1], content))
}

fn code_top(lang: &str, theme: &Theme) -> Line<'static> {
    let label: String = if lang.is_empty() {
        "code".into()
    } else {
        lang.chars().take(24).collect()
    };
    Line::from(vec![
        Span::raw(INDENT),
        Span::styled("\u{256d}\u{2500} ", Style::default().fg(theme.dim)),
        Span::styled(
            display_text(&label),
            Style::default().fg(theme.code).add_modifier(Modifier::BOLD),
        ),
    ])
}

fn code_footer(theme: &Theme) -> Line<'static> {
    Line::from(vec![
        Span::raw(INDENT),
        Span::styled("\u{2570}\u{2500}", Style::default().fg(theme.dim)),
    ])
}

fn code_line(block: &mut CodeBlock, line: &str, theme: &Theme) -> Line<'static> {
    let mut spans = vec![Span::raw(INDENT)];
    if line.is_empty() {
        spans.push(Span::styled("\u{2502}", Style::default().fg(theme.dim)));
        return Line::from(spans);
    }
    spans.push(Span::styled("\u{2502} ", Style::default().fg(theme.dim)));
    if let Some(syntax) = block.syntax {
        highlight(&mut block.block_comment, syntax, line, &mut spans, theme);
    } else {
        spans.push(Span::styled(
            display_text(line),
            Style::default().fg(theme.code),
        ));
    }
    Line::from(spans)
}

fn syntax_for(lang: &str) -> Option<&'static Syntax> {
    Some(match lang.to_ascii_lowercase().as_str() {
        "rust" | "rs" => &RUST,
        "python" | "py" => &PYTHON,
        "javascript" | "js" | "jsx" | "typescript" | "ts" | "tsx" => &JS,
        "c" | "h" | "cc" | "cpp" | "c++" | "cxx" | "hpp" | "java" | "cs" | "csharp" | "kotlin"
        | "kt" | "swift" | "php" | "dart" => &C_LIKE,
        "go" | "golang" => &GO,
        "bash" | "sh" | "zsh" | "shell" | "console" => &SHELL,
        "json" => &JSON,
        "yaml" | "yml" | "toml" => &CONFIG,
        "sql" => &SQL,
        _ => return None,
    })
}

fn highlight(
    block_comment: &mut bool,
    syntax: &Syntax,
    line: &str,
    spans: &mut Vec<Span<'static>>,
    theme: &Theme,
) {
    let base = Style::default().fg(theme.text);
    let comment = Style::default()
        .fg(theme.muted)
        .add_modifier(Modifier::ITALIC);
    let string = Style::default().fg(theme.success);
    let number = Style::default().fg(theme.accent);
    let keyword = Style::default().fg(theme.keyword);
    let function = Style::default().fg(theme.code);
    let mut plain = String::new();
    let mut index = 0;
    while index < line.len() {
        let rest = &line[index..];
        if *block_comment {
            if let Some(end) = rest.find("*/") {
                let stop = index + end + 2;
                flush(&mut plain, base, spans);
                push(spans, &line[index..stop], comment);
                *block_comment = false;
                index = stop;
                continue;
            }
            flush(&mut plain, base, spans);
            push(spans, rest, comment);
            break;
        }
        if syntax.block_comments && rest.starts_with("/*") {
            flush(&mut plain, base, spans);
            if let Some(end) = rest[2..].find("*/") {
                let stop = index + 2 + end + 2;
                push(spans, &line[index..stop], comment);
                index = stop;
            } else {
                push(spans, rest, comment);
                *block_comment = true;
                break;
            }
            continue;
        }
        if syntax
            .line_comments
            .iter()
            .any(|marker| rest.starts_with(marker))
        {
            flush(&mut plain, base, spans);
            push(spans, rest, comment);
            break;
        }
        let ch = rest.chars().next().expect("non-empty remainder");
        if syntax.quotes.contains(ch) {
            flush(&mut plain, base, spans);
            let mut escaped = false;
            let mut stop = line.len();
            let mut chars = rest.char_indices();
            chars.next();
            for (offset, current) in chars {
                if escaped {
                    escaped = false;
                } else if current == '\\' {
                    escaped = true;
                } else if current == ch {
                    stop = index + offset + current.len_utf8();
                    break;
                }
            }
            push(spans, &line[index..stop], string);
            index = stop;
            continue;
        }
        if ch.is_ascii_digit() {
            flush(&mut plain, base, spans);
            let mut end = index;
            let bytes = line.as_bytes();
            while end < bytes.len() {
                let byte = bytes[end];
                if byte.is_ascii_alphanumeric()
                    || byte == b'_'
                    || (byte == b'.' && end + 1 < bytes.len() && bytes[end + 1].is_ascii_digit())
                {
                    end += 1;
                } else {
                    break;
                }
            }
            push(spans, &line[index..end], number);
            index = end;
            continue;
        }
        if ch.is_alphabetic() || ch == '_' {
            let mut end = index + ch.len_utf8();
            while end < line.len() {
                let current = line[end..].chars().next().expect("valid boundary");
                if current.is_alphanumeric() || current == '_' {
                    end += current.len_utf8();
                } else {
                    break;
                }
            }
            let identifier = &line[index..end];
            if syntax.keywords.contains(&identifier) {
                flush(&mut plain, base, spans);
                push(spans, identifier, keyword);
            } else if line[end..].trim_start().starts_with('(') {
                flush(&mut plain, base, spans);
                push(spans, identifier, function);
            } else {
                plain.push_str(identifier);
            }
            index = end;
            continue;
        }
        plain.push(ch);
        index += ch.len_utf8();
    }
    flush(&mut plain, base, spans);
}

fn push(spans: &mut Vec<Span<'static>>, text: &str, style: Style) {
    if !text.is_empty() {
        spans.push(Span::styled(display_text(text), style));
    }
}

fn flush(plain: &mut String, style: Style, spans: &mut Vec<Span<'static>>) {
    if !plain.is_empty() {
        spans.push(Span::styled(display_text(plain), style));
        plain.clear();
    }
}

#[derive(Clone, Copy)]
enum Emphasis {
    Bold,
    Italic,
    Strike,
}

fn inline(text: &str, base: Style, theme: &Theme) -> Vec<Span<'static>> {
    inline_at(text, base, 0, theme)
}

fn inline_at(text: &str, base: Style, depth: usize, theme: &Theme) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut plain = String::new();
    let mut index = 0;
    while index < text.len() {
        let rest = &text[index..];
        if let Some(after) = rest.strip_prefix('\\')
            && let Some(next) = after.chars().next()
            && matches!(
                next,
                '\\' | '*'
                    | '_'
                    | '`'
                    | '['
                    | ']'
                    | '('
                    | ')'
                    | '#'
                    | '+'
                    | '-'
                    | '.'
                    | '!'
                    | '~'
                    | '>'
            )
        {
            plain.push(next);
            index += 1 + next.len_utf8();
            continue;
        }
        if rest.starts_with('`')
            && let Some(end) = rest[1..].find('`')
        {
            let code = &rest[1..1 + end];
            if !code.is_empty() {
                flush(&mut plain, base, &mut spans);
                spans.push(Span::styled(
                    display_text(code),
                    Style::default().fg(theme.code).bg(theme.panel),
                ));
                index += end + 2;
                continue;
            }
        }
        // Link labels and emphasis can nest. Cap recursion so deeply nested
        // input falls back to literal text instead of exhausting the stack.
        if depth < 8
            && rest.starts_with('[')
            && let Some((label, url, consumed)) = link(rest)
        {
            flush(&mut plain, base, &mut spans);
            let label_style = base.fg(theme.code).add_modifier(Modifier::UNDERLINED);
            spans.extend(inline_at(label, label_style, depth + 1, theme));
            if !url.is_empty() && url != label {
                spans.push(Span::styled(
                    format!(" ({})", display_text(url)),
                    Style::default().fg(theme.muted),
                ));
            }
            index += consumed;
            continue;
        }
        if depth < 8 {
            let previous = text[..index].chars().next_back();
            if let Some((inner, consumed, style)) = emphasis(rest, base, previous, theme) {
                flush(&mut plain, base, &mut spans);
                spans.extend(inline_at(inner, style, depth + 1, theme));
                index += consumed;
                continue;
            }
        }
        let ch = rest.chars().next().expect("non-empty remainder");
        plain.push(ch);
        index += ch.len_utf8();
    }
    flush(&mut plain, base, &mut spans);
    spans
}

fn link(text: &str) -> Option<(&str, &str, usize)> {
    let label_end = text.find(']')?;
    let after = text[label_end + 1..].strip_prefix('(')?;
    let url_end = after.find(')')?;
    let url = after[..url_end].trim();
    Some((&text[1..label_end], url, label_end + url_end + 3))
}

fn emphasis<'a>(
    rest: &'a str,
    base: Style,
    previous: Option<char>,
    theme: &Theme,
) -> Option<(&'a str, usize, Style)> {
    for (marker, kind) in [
        ("**", Emphasis::Bold),
        ("__", Emphasis::Bold),
        ("~~", Emphasis::Strike),
        ("*", Emphasis::Italic),
        ("_", Emphasis::Italic),
    ] {
        let Some(after_open) = rest.strip_prefix(marker) else {
            continue;
        };
        if marker.starts_with('_') && previous.is_some_and(|ch| ch.is_alphanumeric()) {
            continue;
        }
        if matches!(kind, Emphasis::Italic) && after_open.starts_with(marker) {
            continue;
        }
        let Some(end) = after_open.find(marker) else {
            continue;
        };
        let inner = &after_open[..end];
        if inner.is_empty()
            || inner.chars().next().is_some_and(|ch| ch.is_whitespace())
            || inner
                .chars()
                .next_back()
                .is_some_and(|ch| ch.is_whitespace())
        {
            continue;
        }
        let style = match kind {
            Emphasis::Bold => base.add_modifier(Modifier::BOLD),
            Emphasis::Italic => base.add_modifier(Modifier::ITALIC),
            Emphasis::Strike => base.fg(theme.muted).add_modifier(Modifier::CROSSED_OUT),
        };
        return Some((inner, marker.len() + end + marker.len(), style));
    }
    None
}
