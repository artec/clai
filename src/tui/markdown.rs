//! Minimal markdown rendering for the conversation panel.
//!
//! Supports the subset models actually emit in coding conversations:
//! fenced code blocks, inline code, bold and italic, headings,
//! blockquotes, bullet and ordered lists, links, and horizontal rules.
//! Anything unrecognized degrades to plain text instead of breaking the
//! render. No external markdown crate: the dependency budget stays lean
//! and the output is tuned for ratatui styling.

use clat_core::client_ports::presentation::LocaleContext;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::tui::theme;

mod streaming;
mod table;

pub(crate) use table::{RenderedTableBar, TableCopyFormat, TableData};

/// 流式输出期 Markdown 渲染（TUI-OC-10）：暂扣尾行裸起手符并自愈未闭合行内标记，
/// 消除流式 token 生长时的符号闪烁与版式跳变；落定态仍直接调用 `render_markdown`。
pub(crate) fn render_markdown_streaming(text: &str, width: usize) -> Vec<Line<'static>> {
    let stabilized = streaming::stabilize_streaming_markdown(text);
    render_markdown(stabilized.as_ref(), width)
}

pub(crate) fn render_markdown(text: &str, width: usize) -> Vec<Line<'static>> {
    render_markdown_inner(text, width, None).0
}

/// 渲染会话内落定 Markdown，同时在每个 GFM 表格底边下方附带交互复制动作栏并返回按钮布局。
pub(crate) fn render_markdown_with_tables(
    text: &str,
    width: usize,
    locale: LocaleContext,
) -> (Vec<Line<'static>>, Vec<RenderedTableBar>) {
    render_markdown_inner(text, width, Some(locale))
}

fn render_markdown_inner(
    text: &str,
    width: usize,
    table_actions_locale: Option<LocaleContext>,
) -> (Vec<Line<'static>>, Vec<RenderedTableBar>) {
    let width = width.max(1);
    let normalized = text.replace("\r\n", "\n");
    let raw_lines: Vec<&str> = normalized.split('\n').collect();
    let mut lines = Vec::new();
    let mut table_bars = Vec::new();
    let mut start = 0usize;
    // 文档起始 YAML Frontmatter 转为紧凑暗灰元信息行，避免误判为水平线。
    if let Some((entries, next_index)) = parse_frontmatter(&raw_lines) {
        push_frontmatter(&mut lines, &entries, width);
        start = next_index;
    }

    let mut code_fence: Option<(char, usize, String)> = None;
    let mut code_lines: Vec<String> = Vec::new();
    let mut table_lines: Vec<String> = Vec::new();
    let mut quote_lines: Vec<String> = Vec::new();

    for raw in &raw_lines[start..] {
        if let Some((fence_ch, fence_len, _)) = &code_fence {
            if is_closing_fence(raw, *fence_ch, *fence_len) {
                let (_, _, lang) = code_fence.take().expect("checked");
                flush_code_block(&mut lines, &code_lines, &lang, width);
                code_lines.clear();
            } else {
                code_lines.push((*raw).to_owned());
            }
            continue;
        }
        if let Some((fence_ch, fence_len, lang)) = parse_opening_fence(raw) {
            flush_table(
                &mut lines,
                &mut table_bars,
                &std::mem::take(&mut table_lines),
                width,
                table_actions_locale,
            );
            flush_quote_block(&mut lines, &std::mem::take(&mut quote_lines), width);
            code_fence = Some((fence_ch, fence_len, lang));
            continue;
        }
        if raw.trim_start().starts_with('|') {
            flush_quote_block(&mut lines, &std::mem::take(&mut quote_lines), width);
            table_lines.push(raw.trim().to_owned());
            continue;
        }
        flush_table(
            &mut lines,
            &mut table_bars,
            &std::mem::take(&mut table_lines),
            width,
            table_actions_locale,
        );
        if raw.trim_start().starts_with('>') {
            quote_lines.push((*raw).to_owned());
            continue;
        }
        flush_quote_block(&mut lines, &std::mem::take(&mut quote_lines), width);
        render_block_line(raw, width, &mut lines);
    }
    flush_table(
        &mut lines,
        &mut table_bars,
        &table_lines,
        width,
        table_actions_locale,
    );
    flush_quote_block(&mut lines, &quote_lines, width);
    if let Some((_, _, lang)) = code_fence {
        flush_code_block(&mut lines, &code_lines, &lang, width);
    }
    (lines, table_bars)
}

fn parse_opening_fence(raw: &str) -> Option<(char, usize, String)> {
    let trimmed = raw.trim_start();
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&ch| ch == first).count();
    if count < 3 {
        return None;
    }
    let info = trimmed[count..].trim();
    // 反引号围栏的 info 字符串不能包含反引号（避免误伤行内代码段）。
    if first == '`' && info.contains('`') {
        return None;
    }
    let lang = info
        .split(|ch: char| ch.is_whitespace() || ch == ',')
        .next()
        .unwrap_or("")
        .to_owned();
    Some((first, count, lang))
}

fn is_closing_fence(raw: &str, fence_ch: char, min_len: usize) -> bool {
    let trimmed = raw.trim();
    trimmed.len() >= min_len && trimmed.chars().all(|ch| ch == fence_ch)
}

fn parse_frontmatter(raw_lines: &[&str]) -> Option<(Vec<(String, String)>, usize)> {
    if raw_lines.first().map(|s| s.trim()) != Some("---") {
        return None;
    }
    let mut entries: Vec<(String, String)> = Vec::new();
    for (idx, raw) in raw_lines.iter().enumerate().skip(1) {
        let trimmed = raw.trim();
        if trimmed == "---" {
            return (!entries.is_empty()).then_some((entries, idx + 1));
        }
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(item) = trimmed.strip_prefix("- ") {
            if let Some(last) = entries.last_mut() {
                if !last.1.is_empty() {
                    last.1.push_str(", ");
                }
                last.1.push_str(strip_yaml_quotes(item.trim()));
                continue;
            }
            return None;
        }
        let (key, value) = trimmed.split_once(':')?;
        let key = key.trim();
        if key.is_empty()
            || !key
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'))
        {
            return None;
        }
        entries.push((key.to_owned(), strip_yaml_quotes(value.trim()).to_owned()));
    }
    None
}

fn strip_yaml_quotes(value: &str) -> &str {
    if value.len() >= 2
        && ((value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('\'') && value.ends_with('\'')))
    {
        &value[1..value.len() - 1]
    } else {
        value
    }
}

fn push_frontmatter(lines: &mut Vec<Line<'static>>, entries: &[(String, String)], width: usize) {
    let style = theme::style(theme::Role::Frontmatter);
    for (key, value) in entries {
        let text = if value.is_empty() {
            format!("{key}:")
        } else {
            format!("{key}: {value}")
        };
        lines.extend(wrap_styled(vec![(text, style)], width));
    }
    lines.push(Line::from(Span::styled(
        "─".repeat(width),
        theme::style(theme::Role::Faint),
    )));
}

/// 表格块出口：结构合法（首行表头、次行分隔行）→ 网格渲染；否则逐行
/// 走普通块渲染（降级不丢内容）。
fn flush_table(
    lines: &mut Vec<Line<'static>>,
    table_bars: &mut Vec<RenderedTableBar>,
    rows: &[String],
    width: usize,
    action_locale: Option<LocaleContext>,
) {
    if rows.is_empty() {
        return;
    }
    let base_row = lines.len();
    let Some((rendered, bar)) = table::render_table(rows, width, action_locale, base_row) else {
        for row in rows {
            render_block_line(row, width, lines);
        }
        return;
    };
    lines.extend(rendered);
    if let Some(bar) = bar {
        table_bars.push(bar);
    }
}

/// Fit the code surface to its contents and keep the same background under
/// the language label, highlighted tokens, links, and padding.
fn flush_code_block(lines: &mut Vec<Line<'static>>, code: &[String], lang: &str, width: usize) {
    let content_width = code
        .iter()
        .map(|line| UnicodeWidthStr::width(line.as_str()))
        .fold(UnicodeWidthStr::width(lang), usize::max);
    let inset = if content_width.saturating_add(4) <= width {
        2
    } else {
        0
    };
    let panel_width = (content_width.saturating_add(2 * inset)).max(24).min(width);
    if !lang.is_empty() {
        let left = " ".repeat(inset);
        let right = " ".repeat(panel_width.saturating_sub(inset + UnicodeWidthStr::width(lang)));
        lines.push(Line::from(Span::styled(
            format!("{left}{lang}{right}"),
            theme::style(theme::Role::CodeHeader),
        )));
    }
    let style = theme::style(theme::Role::Code);
    let painted = super::syntax::paint_cached_fence(lang, code);
    for (line, mut spans) in code.iter().zip(painted) {
        let used = inset + UnicodeWidthStr::width(line.as_str());
        if spans.is_empty() {
            spans.push(Span::styled(line.clone(), style));
        }
        for span in &mut spans {
            span.style.bg = style.bg;
        }
        if inset > 0 {
            spans.insert(0, Span::styled(" ".repeat(inset), style));
        }
        spans.push(Span::styled(
            " ".repeat(panel_width.saturating_sub(used)),
            style,
        ));
        lines.push(Line::from(spans));
    }
}

fn render_block_line(raw: &str, width: usize, lines: &mut Vec<Line<'static>>) {
    let trimmed = raw.trim_end();
    if trimmed.trim().is_empty() {
        lines.push(Line::from(""));
        return;
    }
    let lead = trimmed.trim_start();
    if let Some((level, rest)) = parse_heading(lead) {
        push_heading(lines, rest, width, level);
        return;
    }
    if is_horizontal_rule(lead) {
        let rule = "─".repeat(width);
        lines.push(Line::from(Span::styled(
            rule,
            theme::style(theme::Role::Faint),
        )));
        return;
    }
    if let Some(item) = parse_list_item(trimmed) {
        push_list_item(lines, item, width);
        return;
    }
    let segments = parse_inline(trimmed);
    lines.extend(wrap_styled(segments, width));
}

fn is_horizontal_rule(lead: &str) -> bool {
    let compact: String = lead.chars().filter(|ch| !ch.is_whitespace()).collect();
    compact.len() >= 3
        && (compact.chars().all(|ch| ch == '-')
            || compact.chars().all(|ch| ch == '*')
            || compact.chars().all(|ch| ch == '_'))
}

fn parse_heading(lead: &str) -> Option<(u8, &str)> {
    let hashes = lead.chars().take_while(|&ch| ch == '#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = lead[hashes..].strip_prefix(' ')?;
    let cleaned = rest.trim_end_matches('#').trim_end();
    (!cleaned.is_empty()).then_some((hashes as u8, cleaned))
}

enum ListMarker<'a> {
    Bullet(usize),
    Ordered(&'a str),
    Task { done: bool },
}

struct ParsedListItem<'a> {
    indent_levels: usize,
    marker: ListMarker<'a>,
    body: &'a str,
}

fn parse_list_item(raw: &str) -> Option<ParsedListItem<'_>> {
    let leading_spaces = raw
        .chars()
        .take_while(|&ch| ch == ' ' || ch == '\t')
        .map(|ch| if ch == '\t' { 2 } else { 1 })
        .sum::<usize>();
    let indent_levels = (leading_spaces / 2).min(4);
    let trimmed = raw.trim_start();

    if let Some(rest) = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("+ "))
        .or_else(|| trimmed.strip_prefix("• "))
    {
        if let Some(task_body) = rest.strip_prefix("[ ] ") {
            return Some(ParsedListItem {
                indent_levels,
                marker: ListMarker::Task { done: false },
                body: task_body,
            });
        }
        if let Some(task_body) = rest
            .strip_prefix("[x] ")
            .or_else(|| rest.strip_prefix("[X] "))
        {
            return Some(ParsedListItem {
                indent_levels,
                marker: ListMarker::Task { done: true },
                body: task_body,
            });
        }
        return Some(ParsedListItem {
            indent_levels,
            marker: ListMarker::Bullet(indent_levels),
            body: rest,
        });
    }
    let (number, rest) = trimmed.split_once(". ")?;
    if !number.is_empty() && number.chars().all(|ch| ch.is_ascii_digit()) {
        return Some(ParsedListItem {
            indent_levels,
            marker: ListMarker::Ordered(number),
            body: rest,
        });
    }
    None
}

fn push_heading(lines: &mut Vec<Line<'static>>, text: &str, width: usize, level: u8) {
    let style = match level {
        1 => theme::style(theme::Role::HeadingPrimary),
        2 => theme::style(theme::Role::Heading),
        3 => theme::style(theme::Role::HeadingTertiary),
        4 => theme::style(theme::Role::HeadingSubtle),
        5 => theme::current()
            .muted()
            .add_modifier(ratatui::style::Modifier::BOLD),
        _ => theme::current().dim(),
    };
    let segments: Vec<(String, Style)> = parse_inline(text)
        .into_iter()
        .map(|(text, seg_style)| {
            let combined = if seg_style == Style::default() {
                style
            } else {
                style.patch(seg_style)
            };
            (text, combined)
        })
        .collect();
    lines.extend(wrap_styled(segments, width));
}

fn parse_alert_marker(line: &str) -> Option<(theme::Role, &'static str)> {
    match line.trim().to_ascii_uppercase().as_str() {
        "[!NOTE]" => Some((theme::Role::AlertInfo, "ℹ NOTE")),
        "[!TIP]" => Some((theme::Role::AlertTip, "✦ TIP")),
        "[!IMPORTANT]" => Some((theme::Role::AlertImportant, "★ IMPORTANT")),
        "[!WARNING]" => Some((theme::Role::AlertWarning, "▲ WARNING")),
        "[!CAUTION]" => Some((theme::Role::AlertCaution, "✖ CAUTION")),
        _ => None,
    }
}

fn strip_quote_depth(raw: &str) -> (usize, &str) {
    let mut rest = raw.trim_start();
    let mut depth = 0usize;
    while let Some(after) = rest.strip_prefix('>') {
        depth += 1;
        rest = after.strip_prefix(' ').unwrap_or(after).trim_start();
        if !rest.starts_with('>') {
            break;
        }
    }
    (depth.max(1), rest)
}

fn flush_quote_block(lines: &mut Vec<Line<'static>>, raw_quotes: &[String], width: usize) {
    if raw_quotes.is_empty() {
        return;
    }
    let first = strip_quote_depth(&raw_quotes[0]);
    if first.0 == 1
        && let Some((role, label)) = parse_alert_marker(first.1)
    {
        let alert_style = theme::style(role);
        let bar = Span::styled("▎ ", alert_style);
        lines.push(Line::from(vec![
            bar.clone(),
            Span::styled(label, alert_style),
        ]));
        for raw in &raw_quotes[1..] {
            let (_, body) = strip_quote_depth(raw);
            if body.is_empty() {
                lines.push(Line::from(vec![bar.clone()]));
                continue;
            }
            for line in wrap_styled(parse_inline(body), width.saturating_sub(2)) {
                let mut spans = vec![bar.clone()];
                spans.extend(line.spans);
                lines.push(Line::from(spans));
            }
        }
        return;
    }

    let quote_style = theme::style(theme::Role::QuoteText);
    let bar_style = theme::style(theme::Role::QuoteBar);
    for raw in raw_quotes {
        let (depth, body) = strip_quote_depth(raw);
        let prefix = "▎ ".repeat(depth);
        let prefix_width = depth * 2;
        if body.is_empty() {
            lines.push(Line::from(Span::styled(
                prefix.trim_end().to_owned(),
                bar_style,
            )));
            continue;
        }
        let segments: Vec<(String, Style)> = parse_inline(body)
            .into_iter()
            .map(|(text, seg_style)| {
                let combined = if seg_style == Style::default() {
                    quote_style
                } else {
                    quote_style.patch(seg_style)
                };
                (text, combined)
            })
            .collect();
        for line in wrap_styled(segments, width.saturating_sub(prefix_width)) {
            let mut spans = vec![Span::styled(prefix.clone(), bar_style)];
            spans.extend(line.spans);
            lines.push(Line::from(spans));
        }
    }
}

fn push_list_item(lines: &mut Vec<Line<'static>>, item: ParsedListItem<'_>, width: usize) {
    let base_indent = "  ".repeat(item.indent_levels);
    let (marker_text, marker_style, dim_body) = match item.marker {
        ListMarker::Bullet(0) => (
            "• ".to_owned(),
            theme::style(theme::Role::ListBullet),
            false,
        ),
        ListMarker::Bullet(1) => (
            "◦ ".to_owned(),
            theme::style(theme::Role::ListBullet),
            false,
        ),
        ListMarker::Bullet(_) => (
            "▪ ".to_owned(),
            theme::style(theme::Role::ListBullet),
            false,
        ),
        ListMarker::Ordered(num) => (
            format!("{num}. "),
            theme::style(theme::Role::ListBullet),
            false,
        ),
        ListMarker::Task { done: false } => {
            ("☐ ".to_owned(), theme::style(theme::Role::TaskTodo), false)
        }
        ListMarker::Task { done: true } => {
            ("☑ ".to_owned(), theme::style(theme::Role::TaskDone), true)
        }
    };
    let prefix_cols =
        UnicodeWidthStr::width(base_indent.as_str()) + UnicodeWidthStr::width(marker_text.as_str());
    let hang = " ".repeat(prefix_cols);
    let segments: Vec<(String, Style)> = if dim_body {
        let dim = theme::style(theme::Role::Dim);
        parse_inline(item.body)
            .into_iter()
            .map(|(text, seg_style)| (text, dim.patch(seg_style)))
            .collect()
    } else {
        parse_inline(item.body)
    };
    for (i, line) in wrap_styled(segments, width.saturating_sub(prefix_cols))
        .into_iter()
        .enumerate()
    {
        let mut spans = if i == 0 {
            let mut first = Vec::new();
            if !base_indent.is_empty() {
                first.push(Span::raw(base_indent.clone()));
            }
            first.push(Span::styled(marker_text.clone(), marker_style));
            first
        } else {
            vec![Span::raw(hang.clone())]
        };
        spans.extend(line.spans);
        lines.push(Line::from(spans));
    }
}

/// Splits a paragraph into styled segments: `` `code` ``, `` ``code`` ``,
/// `***bold italic***`, `**bold**`, `__bold__`, `*italic*`, `_italic_`,
/// `~~strike~~`, `[label](url)`, `![alt](url)`, backslash escapes, and plain
/// text. Unclosed or empty constructs fall back to plain text so a stray
/// delimiter never eats the rest of the message.
fn parse_inline(text: &str) -> Vec<(String, Style)> {
    let base = Style::default();
    let mut segments: Vec<(String, Style)> = Vec::new();
    let mut plain = String::new();
    let mut offset = 0usize;

    while offset < text.len() {
        let rest = &text[offset..];
        let prev_char = text[..offset].chars().next_back();
        if prev_char.is_none_or(|ch| !ch.is_ascii_alphanumeric() && !matches!(ch, '+' | '-' | '.'))
            && let Some(url) = super::osc8::bare_url(rest)
        {
            flush_plain(&mut plain, &mut segments, base);
            segments.push((
                url.to_owned(),
                super::osc8::link_style(url, theme::style(theme::Role::Link)),
            ));
            offset += url.len();
            continue;
        }
        if let Some((consumed, content, style)) = try_parse_inline_token(rest, prev_char) {
            flush_plain(&mut plain, &mut segments, base);
            segments.push((content, style));
            offset += consumed;
            continue;
        }
        let ch = rest.chars().next().expect("non-empty");
        if ch == '\\'
            && let Some(next_ch) = rest[1..].chars().next()
            && is_escapable_punctuation(next_ch)
        {
            plain.push(next_ch);
            offset += 1 + next_ch.len_utf8();
            continue;
        }
        plain.push(ch);
        offset += ch.len_utf8();
    }
    flush_plain(&mut plain, &mut segments, base);
    segments
}

fn is_escapable_punctuation(ch: char) -> bool {
    matches!(
        ch,
        '\\' | '*' | '_' | '`' | '~' | '[' | ']' | '(' | ')' | '!'
    )
}

fn try_parse_inline_token(rest: &str, prev_char: Option<char>) -> Option<(usize, String, Style)> {
    if rest.starts_with('`') {
        return try_parse_code_span(rest);
    }
    if rest.starts_with("***") {
        let style = theme::style(theme::Role::Bold).patch(theme::style(theme::Role::Italic));
        return try_parse_delimited(rest, "***", style, false, prev_char);
    }
    if rest.starts_with("**") {
        return try_parse_delimited(
            rest,
            "**",
            theme::style(theme::Role::Bold),
            false,
            prev_char,
        );
    }
    if rest.starts_with("__") {
        return try_parse_delimited(rest, "__", theme::style(theme::Role::Bold), true, prev_char);
    }
    if rest.starts_with("~~") {
        return try_parse_delimited(
            rest,
            "~~",
            theme::style(theme::Role::Strikethrough),
            false,
            prev_char,
        );
    }
    if rest.starts_with('*') {
        return try_parse_delimited(
            rest,
            "*",
            theme::style(theme::Role::Italic),
            false,
            prev_char,
        );
    }
    if rest.starts_with('_') {
        return try_parse_delimited(
            rest,
            "_",
            theme::style(theme::Role::Italic),
            true,
            prev_char,
        );
    }
    if rest.starts_with("![") {
        return try_parse_link(&rest[1..], true).map(|(n, label, style)| (n + 1, label, style));
    }
    if rest.starts_with('[') {
        return try_parse_link(rest, false);
    }
    None
}

fn try_parse_code_span(rest: &str) -> Option<(usize, String, Style)> {
    let ticks = rest.chars().take_while(|&ch| ch == '`').count();
    let delim = &rest[..ticks];
    let after = &rest[ticks..];
    let end = after.find(delim)?;
    let inner = &after[..end];
    if inner.is_empty() {
        return None;
    }
    let cleaned = if ticks > 1 && inner.starts_with(' ') && inner.ends_with(' ') && inner.len() >= 2
    {
        &inner[1..inner.len() - 1]
    } else {
        inner
    };
    let style = if let Some(target) = super::osc8::code_file_link_url(cleaned) {
        super::osc8::link_style(&target, theme::style(theme::Role::Link))
    } else {
        theme::style(theme::Role::Code)
    };
    Some((ticks + end + ticks, cleaned.to_owned(), style))
}

fn try_parse_delimited(
    rest: &str,
    delim: &str,
    style: Style,
    word_boundary: bool,
    prev_char: Option<char>,
) -> Option<(usize, String, Style)> {
    if word_boundary && prev_char.is_some_and(|ch| ch.is_ascii_alphanumeric()) {
        return None;
    }
    let after = rest.strip_prefix(delim)?;
    let mut search = 0usize;
    while let Some(rel) = after[search..].find(delim) {
        let end = search + rel;
        let inner = &after[..end];
        let next_after = after[end + delim.len()..].chars().next();
        let boundary_ok =
            !word_boundary || !next_after.is_some_and(|ch| ch.is_ascii_alphanumeric());
        if !inner.is_empty() && boundary_ok {
            return Some((delim.len() * 2 + end, inner.to_owned(), style));
        }
        search = end + delim.len();
    }
    None
}

fn try_parse_link(rest: &str, is_image: bool) -> Option<(usize, String, Style)> {
    let after_open = rest.strip_prefix('[')?;
    let label_end = after_open.find(']')?;
    let label = &after_open[..label_end];
    let after_label = &after_open[label_end + 1..];
    let after_paren = after_label.strip_prefix('(')?;
    let mut depth = 0;
    let url_end = after_paren
        .char_indices()
        .find_map(|(index, ch)| match ch {
            ')' if depth == 0 => Some(index),
            '(' => {
                depth += 1;
                None
            }
            ')' => {
                depth -= 1;
                None
            }
            _ => None,
        })?;
    let consumed = 1 + label_end + 2 + url_end + 1;
    if is_image {
        let shown = if label.is_empty() {
            "[image]".to_owned()
        } else {
            format!("[{label}]")
        };
        return Some((consumed, shown, theme::style(theme::Role::Faint)));
    }
    if label.is_empty() {
        return None;
    }
    let url = &after_paren[..url_end];
    let style = if super::osc8::link_url(url).is_some() {
        super::osc8::link_style(url, theme::style(theme::Role::Link))
    } else {
        Style::default()
    };
    Some((consumed, label.to_owned(), style))
}

fn flush_plain(plain: &mut String, segments: &mut Vec<(String, Style)>, style: Style) {
    if !plain.is_empty() {
        segments.push((std::mem::take(plain), style));
    }
}

/// Wraps styled segments to the target width, breaking at spaces when
/// possible and hard-breaking inside over-long words (or CJK runs).
/// Consecutive characters with the same style are merged into one span so
/// long messages stay cheap to render.
/// Characters that must never start a line (kinsoku 行首禁则): a break
/// never lands right before one of these — it stays glued to the preceding
/// character and moves down with it.
const FORBIDDEN_LINE_START: &[char] = &[
    '，', '。', '；', '：', '、', '！', '？', '）', '】', '」', '』', '》', '…', '·', '”', '’',
];

/// Characters that must never dangle at the end of a line (行尾禁则):
/// opening brackets/quotes stay glued to the character that follows them.
const FORBIDDEN_LINE_END: &[char] = &['（', '【', '「', '『', '《', '“', '‘'];

/// Break-opportunity test between two adjacent characters (a practical
/// subset of UAX #14): a break is allowed when either side is a full-width
/// character (CJK ideographs, kana, fullwidth punctuation). Between two
/// narrow characters there is no break — ASCII words, paths and URLs stay
/// atomic. Zero-width characters (combining marks, ZWJ, variation
/// selectors) never sit next to a break.
fn can_break_before(prev: char, ch: char) -> bool {
    let prev_width = UnicodeWidthChar::width(prev).unwrap_or(0);
    let ch_width = UnicodeWidthChar::width(ch).unwrap_or(0);
    if prev_width == 0 || ch_width == 0 {
        return false;
    }
    if FORBIDDEN_LINE_START.contains(&ch) || FORBIDDEN_LINE_END.contains(&prev) {
        return false;
    }
    prev_width > 1 || ch_width > 1
}

fn flush_word(
    width: usize,
    lines: &mut Vec<Line<'static>>,
    current: &mut Vec<Span<'static>>,
    current_width: &mut usize,
    word: &mut Vec<Span<'static>>,
    word_width: &mut usize,
) {
    if *word_width == 0 {
        return;
    }
    if *current_width > 0 && *current_width + *word_width > width {
        lines.push(Line::from(std::mem::take(current)));
        *current_width = 0;
    }
    current.append(word);
    merge_last_two(current);
    *current_width += *word_width;
    *word_width = 0;
}

fn wrap_styled(segments: Vec<(String, Style)>, width: usize) -> Vec<Line<'static>> {
    let mut linked = Line::from(
        segments
            .into_iter()
            .map(|(text, style)| Span::styled(text, style))
            .collect::<Vec<_>>(),
    );
    super::osc8::tag_plain_links(&mut linked);
    let width = width.max(1);
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut current: Vec<Span<'static>> = Vec::new();
    let mut current_width = 0usize;
    let mut word: Vec<Span<'static>> = Vec::new();
    let mut word_width = 0usize;
    let mut word_last: Option<char> = None;
    for span in &linked.spans {
        let style = &span.style;
        for ch in span.content.chars() {
            let ch_width = UnicodeWidthChar::width(ch).unwrap_or(0);
            if ch == ' ' {
                flush_word(
                    width,
                    &mut lines,
                    &mut current,
                    &mut current_width,
                    &mut word,
                    &mut word_width,
                );
                word_last = None;
                if current_width > 0 {
                    push_char(&mut current, ' ', *style);
                    current_width += 1;
                }
                continue;
            }
            // A break opportunity (CJK boundary) ends the word here; the
            // width check inside flush_word turns it into a line break only
            // when the line is actually full.
            if word_width > 0 && word_last.is_some_and(|prev| can_break_before(prev, ch)) {
                flush_word(
                    width,
                    &mut lines,
                    &mut current,
                    &mut current_width,
                    &mut word,
                    &mut word_width,
                );
            }
            if word_width > 0 && word_width + ch_width > width {
                // The word alone exceeds the line (long URL / path): break
                // inside the word rather than letting the line overflow.
                if current_width > 0 {
                    lines.push(Line::from(std::mem::take(&mut current)));
                }
                current.append(&mut word);
                merge_last_two(&mut current);
                current_width = word_width;
                word_width = 0;
            }
            push_char(&mut word, ch, *style);
            word_width += ch_width;
            word_last = Some(ch);
        }
    }
    flush_word(
        width,
        &mut lines,
        &mut current,
        &mut current_width,
        &mut word,
        &mut word_width,
    );
    if !current.is_empty() {
        lines.push(Line::from(current));
    }
    lines
}

/// Appends a character to the last span when its style matches, keeping
/// same-styled runs as a single span.
fn push_char(spans: &mut Vec<Span<'static>>, ch: char, style: Style) {
    if let Some(last) = spans.last_mut()
        && last.style == style
    {
        last.content.to_mut().push(ch);
        return;
    }
    spans.push(Span::styled(ch.to_string(), style));
}

/// Merges the last two spans when an append operation left two adjacent
/// spans with the same style.
fn merge_last_two(spans: &mut Vec<Span<'static>>) {
    let len = spans.len();
    if len >= 2 && spans[len - 2].style == spans[len - 1].style {
        let tail = spans.pop().expect("just checked");
        let head = spans.last_mut().expect("just checked");
        head.content.to_mut().push_str(&tail.content);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Modifier;

    fn code_bg() -> ratatui::style::Color {
        theme::style(theme::Role::Code).bg.unwrap_or_default()
    }

    fn styles_of(line: &Line<'static>) -> Vec<Style> {
        line.spans.iter().map(|span| span.style).collect()
    }

    #[test]
    fn highlighted_fence_keeps_a_single_surface_and_clickable_url() {
        let url = "https://example.test/install.sh";
        let command = format!("curl -fsSL {url} | sh");
        let source = format!("```bash\n{command}\n```");
        let (lines, links) = super::super::osc8::capture(|| render_markdown(&source, 100));
        assert_eq!(lines[1].to_string().trim(), command);
        assert!(!links.is_empty());
        assert!(
            lines
                .iter()
                .flat_map(|line| &line.spans)
                .all(|span| span.style.bg == Some(code_bg()))
        );
    }

    #[test]
    fn parses_bold_inline_code_and_links() {
        let source = "use **bold** and `code` and [docs](https://example.test)";
        let segments = parse_inline(source);
        assert!(
            segments
                .iter()
                .any(|(text, style)| text == "bold" && style.add_modifier == Modifier::BOLD)
        );
        assert!(
            segments
                .iter()
                .any(|(text, style)| text == "code" && style.bg == Some(code_bg()))
        );
        use crate::tui::osc8;
        let (lines, links) = osc8::capture(|| render_markdown(source, 80));
        let area = ratatui::layout::Rect::new(0, 0, 80, 1);
        let mut buffer = ratatui::buffer::Buffer::empty(area);
        buffer.set_line(0, 0, &lines[0], area.width);
        osc8::begin_frame();
        osc8::queue_item(&links, 0, 0, area, 0);
        let visible = osc8::visible_links(&buffer);
        osc8::begin_frame();
        assert!(visible.iter().any(|(rect, target)| {
            rect.width == 4 && target.as_ref() == "https://example.test"
        }));
    }

    #[test]
    fn unclosed_constructs_degrade_to_plain_text() {
        let segments = parse_inline("an unclosed **bold");
        assert_eq!(
            segments,
            vec![("an unclosed **bold".to_owned(), Style::default())]
        );
    }

    #[test]
    fn unclosed_constructs_with_cjk_never_panic() {
        // Multi-byte content must not be sliced at byte offsets that land
        // inside a character.
        let segments = parse_inline("测试*文字");
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].0, "测试*文字");

        let segments = parse_inline("测试**文字");
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].0, "测试**文字");

        let segments = parse_inline("测试`文字");
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].0, "测试`文字");

        let lines = render_markdown("**未闭合的加粗", 20);
        assert_eq!(lines.len(), 1);
    }

    #[test]
    fn closed_bold_with_cjk_parses_on_char_boundaries() {
        let segments = parse_inline("**测试**");
        assert!(
            segments
                .iter()
                .any(|(text, style)| text == "测试" && style.add_modifier.contains(Modifier::BOLD))
        );
    }

    #[test]
    fn wraps_styled_text_at_width() {
        let segments = vec![("aaaa bbbb".to_owned(), Style::default())];
        let lines = wrap_styled(segments, 5);
        assert_eq!(lines.len(), 2);
        assert_eq!(plain_text(&lines[0]), "aaaa ");
        assert_eq!(plain_text(&lines[1]), "bbbb");
    }

    #[test]
    fn hard_breaks_long_words_and_cjk() {
        let segments = vec![("你好世界".to_owned(), Style::default())];
        let lines = wrap_styled(segments, 4);
        assert_eq!(lines.len(), 2);
        assert_eq!(plain_text(&lines[0]), "你好");
        assert_eq!(plain_text(&lines[1]), "世界");
    }

    #[test]
    fn renders_headings_lists_and_blockquotes() {
        let text = "# Title\n\n- one\n- two\n\n> noted";
        let lines = render_markdown(text, 30);
        let joined: Vec<String> = lines.iter().map(plain_text).collect();
        assert!(joined.iter().any(|line| line == "Title"));
        assert!(joined.iter().any(|line| line == "• one"));
        assert!(joined.iter().any(|line| line == "▎ noted"));
        let title = lines
            .iter()
            .find(|line| plain_text(line) == "Title")
            .expect("title");
        assert!(styles_of(title)[0].add_modifier.contains(Modifier::BOLD));
    }

    fn plain_text(line: &Line<'static>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    #[test]
    fn renders_gfm_tables_with_bold_header_and_faint_separator() {
        // 全左对齐、无内联标记：精确断言 Grok 风格全框线与行间分隔线。
        let text = "| file | lines |\n| --- | --- |\n| a.rs | 12 |\n| b.rs | 345 |";
        let lines = render_markdown(text, 40);
        let plain: Vec<String> = lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.clone()).collect())
            .collect();
        let expected = if crate::tui::glyphs::legacy() {
            vec![
                "+------+-------+",
                "| file | lines |",
                "+------+-------+",
                "| a.rs | 12    |",
                "+------+-------+",
                "| b.rs | 345   |",
                "+------+-------+",
            ]
        } else {
            vec![
                "┌──────┬───────┐",
                "│ file │ lines │",
                "├──────┼───────┤",
                "│ a.rs │ 12    │",
                "├──────┼───────┤",
                "│ b.rs │ 345   │",
                "└──────┴───────┘",
            ]
        };
        assert_eq!(plain, expected);
        assert!(
            lines[1]
                .spans
                .iter()
                .any(|s| s.content == "file" && s.style.add_modifier.contains(Modifier::BOLD))
        );
        assert!(lines[2].spans.iter().any(|span| {
            span.content
                == if crate::tui::glyphs::legacy() {
                    "+------+-------+"
                } else {
                    "├──────┼───────┤"
                }
        }));
    }

    #[test]
    fn table_alignment_and_inline_markup_survive() {
        // 居中对齐 + 单元格 bold：对齐对称、宽度口径去标记测量。
        let text = "| name | status |\n| --- | :---: |\n| alpha | ok |\n| beta | **retrying** |";
        let lines = render_markdown(text, 60);
        let plain: Vec<String> = lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.clone()).collect())
            .collect();
        // 列宽 = max(name=4/alpha=5, status=6/retrying=8) = {5, 8}。
        let bar = if crate::tui::glyphs::legacy() {
            '|'
        } else {
            '│'
        };
        assert_eq!(plain[1], format!("{bar} name  {bar}  status  {bar}"));
        // 居中：ok 两侧留白。
        assert_eq!(plain[3], format!("{bar} alpha {bar}    ok    {bar}"));
        assert_eq!(plain[5], format!("{bar} beta  {bar} retrying {bar}"));
        // bold 分段仍在。
        assert!(
            lines[5]
                .spans
                .iter()
                .any(|s| s.content == "retrying" && s.style.add_modifier.contains(Modifier::BOLD))
        );
    }

    #[test]
    fn table_without_delimiter_row_degrades_to_paragraphs() {
        let text = "| not | a | table |\n| second | row | here |";
        let lines = render_markdown(text, 40);
        let joined: String = lines
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.clone()))
            .collect();
        assert!(joined.contains("| not | a | table |"));
        assert!(!joined.contains("---|"));
    }

    #[test]
    fn wide_tables_wrap_cells_proportionally_and_fit_width() {
        let text = "| 步骤 | 完成度 | 依据 |\n| --- | :---: | --- |\n| 1. 连接 | 65% | 版本检查与事件流已有隔离证据，长说明应当自动折行而不是截断丢失 |";
        let lines = render_markdown(text, 48);
        for line in &lines {
            let width: usize = line.spans.iter().map(UnicodeWidthStr::width).sum();
            assert!(width <= 48, "row must fit: {width}");
        }
        let joined: String = lines.iter().map(plain_text).collect::<Vec<_>>().join("\n");
        assert!(joined.contains("65%"), "{joined}");
        assert!(
            joined.contains("而不是截断丢失"),
            "长单元格不应被省略号截断: {joined}"
        );
        assert!(!joined.contains('…'), "{joined}");
    }

    #[test]
    fn table_action_bar_and_export_formats_preserve_cells() {
        let text = "| Col,A | Note |\n| --- | ---: |\n| **hi** | a < b & \"c\" |";
        let locale = clat_core::client_ports::presentation::LocaleContext::new(
            clat_core::client_ports::presentation::Locale::English,
        );
        let (lines, bars) = render_markdown_with_tables(text, 80, locale);
        assert_eq!(bars.len(), 1);
        let bar = &bars[0];
        let bar_text = plain_text(&lines[bar.row]);
        assert!(bar_text.contains("[Copy TSV]"), "{bar_text}");
        assert!(bar_text.contains("[Copy CSV]"), "{bar_text}");
        assert!(bar_text.contains("[Copy HTML]"), "{bar_text}");
        assert!(bar_text.contains("[Copy Markdown]"), "{bar_text}");
        assert_eq!(bar.buttons.len(), 4);

        assert_eq!(bar.data.to_tsv(), "Col,A\tNote\nhi\ta < b & \"c\"");
        assert_eq!(
            bar.data.to_csv(),
            "\"Col,A\",Note\nhi,\"a < b & \"\"c\"\"\""
        );
        assert!(
            bar.data
                .to_html()
                .contains("<td>a &lt; b &amp; &quot;c&quot;</td>")
        );
        assert_eq!(
            bar.data.to_markdown(),
            "| Col,A | Note |\n| --- | ---: |\n| **hi** | a < b & \"c\" |"
        );
    }

    #[test]
    fn markdown_table_renders_unicode_rules_and_keeps_cjk_alignment() {
        let input = "| 名称 | model |\n| --- | --- |\n| 超长中文列 | 模型 |";
        for width in [16, 26, 80] {
            let rows = render_markdown(input, width);
            let (junction, rule_mark, cell_edge) = if crate::tui::glyphs::legacy() {
                ('+', '-', '|')
            } else {
                ('┼', '─', '│')
            };
            let sep_idx = rows
                .iter()
                .position(|row| row.to_string().contains(junction))
                .expect("separator row");
            let rule = rows[sep_idx].to_string();
            assert!(rule.contains(rule_mark), "{rule}");
            // The ASCII junction is also the row's first character. Measure up to
            // the first junction after that leading border.
            let rule_joint = rule
                .char_indices()
                .skip(1)
                .find(|(_, ch)| *ch == junction)
                .map(|(index, _)| index)
                .expect("column junction");
            let body_row = rows[sep_idx + 1].to_string();
            let body_joint = body_row
                .char_indices()
                .skip(1)
                .find(|(_, ch)| *ch == cell_edge)
                .map(|(index, _)| index)
                .expect("cell edge");
            assert_eq!(
                UnicodeWidthStr::width(&rule[..rule_joint]),
                UnicodeWidthStr::width(&body_row[..body_joint])
            );
            let expected_width = rows[0].width();
            assert!(expected_width <= width);
            assert!(rows.iter().all(|r| r.width() == expected_width));
        }
    }

    #[test]
    fn cjk_runs_fill_each_line_instead_of_jumping_wholesale() {
        // A space-free CJK run is one "word" to a space-only wrapper: it
        // jumps wholesale to the next line and the first line breaks early
        // at the last space (the `~/.clat/sessions/ | 下；` wrap the user
        // hit on 2026-08-19). CJK boundaries must be break opportunities so
        // the first line fills up to the width.
        let segments = vec![("hi 一二三四".to_owned(), Style::default())];
        let lines = wrap_styled(segments, 10);
        let plain: Vec<String> = lines.iter().map(plain_text).collect();
        assert_eq!(plain, vec!["hi 一二三".to_owned(), "四".to_owned()]);
    }

    #[test]
    fn cjk_punctuation_never_starts_a_line() {
        // 行首禁则：，。；等不能出现在行首，断行时与前一字符粘连下移。
        let segments = vec![("一二三，四".to_owned(), Style::default())];
        let lines = wrap_styled(segments, 6);
        let plain: Vec<String> = lines.iter().map(plain_text).collect();
        assert_eq!(plain, vec!["一二".to_owned(), "三，四".to_owned()]);
    }

    #[test]
    fn opening_bracket_never_ends_a_line() {
        // 行尾禁则：（不能悬在行尾，断行时与后一字符粘连。
        let segments = vec![("一（二三".to_owned(), Style::default())];
        let lines = wrap_styled(segments, 4);
        let plain: Vec<String> = lines.iter().map(plain_text).collect();
        assert_eq!(
            plain,
            vec!["一".to_owned(), "（二".to_owned(), "三".to_owned()]
        );
    }

    #[test]
    fn mixed_cjk_and_ascii_keeps_ascii_words_atomic() {
        // 中英混排无空格（在path下）：CJK 与 ASCII 之间是断点，ASCII 词
        // 内部不拆。旧实现按超宽词强制断行，把 path 拆成了 在p/at/h下。
        let segments = vec![("在path下".to_owned(), Style::default())];
        let lines = wrap_styled(segments, 5);
        let plain: Vec<String> = lines.iter().map(plain_text).collect();
        assert_eq!(
            plain,
            vec!["在".to_owned(), "path".to_owned(), "下".to_owned()]
        );
    }

    #[test]
    fn every_wrapped_line_stays_within_width() {
        // 回归守卫：无论断点怎么落，产出行的显示宽度不得超过 width。
        let segments = vec![(
            "状态：正在恢复会话与投影检查点，确保重启后转录完整。".to_owned(),
            Style::default(),
        )];
        let lines = wrap_styled(segments, 10);
        assert!(lines.len() >= 2);
        for line in &lines {
            assert!(
                UnicodeWidthStr::width(plain_text(line).as_str()) <= 10,
                "line overflows: {}",
                plain_text(line)
            );
        }
    }

    #[test]
    fn wrapped_list_continuations_use_hanging_indent_not_bullets() {
        // CJK 折行修复后列表项会跨多行：续行必须是悬挂缩进，不能再带
        // `• `——否则一个列表项渲染成 N 个。
        let text = "- 会话是 DSH 兼容的 append-only 日志：每段对话一个 zstd 分帧 JSONL 文件，在 ~/.clat/sessions/ 下；先写后做（第一条用户消息在调模型之前已落盘），中途崩溃恢复到上一个完整批次";
        let lines = render_markdown(text, 78);
        let plain: Vec<String> = lines.iter().map(plain_text).collect();
        assert!(plain.len() >= 3, "should wrap: {plain:?}");
        assert!(plain[0].starts_with("• "));
        for line in &plain[1..] {
            assert!(
                line.starts_with("  ") && !line.trim_start().starts_with('•'),
                "continuation must hang-indent, not repeat the bullet: {line}"
            );
        }
    }

    #[test]
    fn renders_h1_through_h6_with_distinct_roles_and_inline_code() {
        let text = "# One\n## Two\n### Three `cmd`\n#### Four\n##### Five\n###### Six";
        let lines = render_markdown(text, 40);
        let plain: Vec<String> = lines.iter().map(plain_text).collect();
        assert_eq!(
            plain,
            vec!["One", "Two", "Three cmd", "Four", "Five", "Six"]
        );
        assert_eq!(
            styles_of(&lines[0])[0],
            theme::style(theme::Role::HeadingPrimary)
        );
        assert_eq!(styles_of(&lines[1])[0], theme::style(theme::Role::Heading));
        assert_eq!(
            styles_of(&lines[2])[0],
            theme::style(theme::Role::HeadingTertiary)
        );
        assert_eq!(
            styles_of(&lines[3])[0],
            theme::style(theme::Role::HeadingSubtle)
        );
        assert!(
            lines[2]
                .spans
                .iter()
                .any(|s| s.content == "cmd" && s.style.bg == Some(code_bg()))
        );
    }

    #[test]
    fn renders_nested_ordered_and_task_lists() {
        let text = "1. first\n2. second\n  - nested bullet\n    - deeper bullet\n- [ ] todo item\n- [x] done item";
        let lines = render_markdown(text, 40);
        let plain: Vec<String> = lines.iter().map(plain_text).collect();
        assert_eq!(
            plain,
            vec![
                "1. first",
                "2. second",
                "  ◦ nested bullet",
                "    ▪ deeper bullet",
                "☐ todo item",
                "☑ done item",
            ]
        );
        assert_eq!(styles_of(&lines[4])[0], theme::style(theme::Role::TaskTodo));
        assert_eq!(styles_of(&lines[5])[0], theme::style(theme::Role::TaskDone));
    }

    #[test]
    fn blank_lines_between_ordered_items_keep_the_written_numbers() {
        let text = "1. one\n\n2. two\n\n3. three";
        let lines = render_markdown(text, 40);
        let plain: Vec<String> = lines.iter().map(plain_text).collect();
        assert_eq!(plain, vec!["1. one", "", "2. two", "", "3. three"]);
    }

    #[test]
    fn renders_github_alerts_and_nested_quotes() {
        let text = "> [!WARNING]\n> Watch **this** carefully\n\n> outer\n> > inner";
        let lines = render_markdown(text, 40);
        let plain: Vec<String> = lines.iter().map(plain_text).collect();
        assert_eq!(plain[0], "▎ ▲ WARNING");
        assert_eq!(
            styles_of(&lines[0])[1],
            theme::style(theme::Role::AlertWarning)
        );
        assert_eq!(plain[1], "▎ Watch this carefully");
        assert!(
            lines[1]
                .spans
                .iter()
                .any(|s| s.content == "this" && s.style.add_modifier.contains(Modifier::BOLD))
        );
        assert!(plain.iter().any(|l| l == "▎ outer"));
        assert!(plain.iter().any(|l| l == "▎ ▎ inner"));
    }

    #[test]
    fn renders_fenced_code_language_header_and_tilde_fence() {
        let text = "```rust\nlet x = 1;\n```\n~~~sh\necho ok\n~~~";
        let lines = render_markdown(text, 20);
        assert_eq!(plain_text(&lines[0]).trim(), "rust");
        assert_eq!(
            styles_of(&lines[0])[0],
            theme::style(theme::Role::CodeHeader)
        );
        assert_eq!(plain_text(&lines[1]).trim(), "let x = 1;");
        assert_eq!(plain_text(&lines[2]).trim(), "sh");
        assert_eq!(plain_text(&lines[3]).trim(), "echo ok");
    }

    #[test]
    fn renders_frontmatter_and_inline_strikethrough_escapes_and_snake_case() {
        let text = "---\ntitle: \"Guide\"\ntags:\n  - rust\n  - tui\n---\nkeep snake_case_name and ~~old~~ and ``a `b` c`` and \\*raw\\*";
        let lines = render_markdown(text, 80);
        let plain: Vec<String> = lines.iter().map(plain_text).collect();
        assert_eq!(plain[0], "title: Guide");
        assert_eq!(plain[1], "tags: rust, tui");
        let body = lines.last().expect("body");
        let body_plain = plain_text(body);
        assert!(body_plain.contains("snake_case_name"));
        assert!(body_plain.contains("old"));
        assert!(body_plain.contains("a `b` c"));
        assert!(body_plain.contains("*raw*"));
        assert!(body.spans.iter().any(|s| s.content == "old" && s.style.add_modifier.contains(Modifier::CROSSED_OUT)));
        assert!(
            body.spans
                .iter()
                .any(|s| s.content == "a `b` c" && s.style.bg == Some(code_bg()))
        );
    }

    #[test]
    fn streaming_markdown_withholds_pending_block_prefixes_and_heals_inline_tails() {
        // 1. 尾行裸块起手符（标题/围栏/任务项/Alert 头/有序列表）在流式期暂扣，不闪裸符号。
        for raw in [
            "done\n###",
            "done\n```",
            "done\n---",
            "done\n- [",
            "done\n1.",
            "done\n> [!WARN",
        ] {
            let lines = render_markdown_streaming(raw, 80);
            assert_eq!(
                lines.len(),
                1,
                "pending block prefix must be withheld in streaming mode: {raw:?}"
            );
            assert_eq!(plain_text(&lines[0]), "done");
        }

        // 2. 活跃末行未闭合粗体/代码/链接/图片临时自愈，不闪原始标记或半截 URL。
        let bold = render_markdown_streaming("hello **world", 80);
        assert_eq!(plain_text(&bold[0]), "hello world");
        assert!(
            bold[0]
                .spans
                .iter()
                .any(|s| s.content == "world" && s.style.add_modifier.contains(Modifier::BOLD))
        );

        let dangling = render_markdown_streaming("hello **", 80);
        assert_eq!(plain_text(&dangling[0]), "hello");

        let code = render_markdown_streaming("run `cargo test", 80);
        assert_eq!(plain_text(&code[0]), "run cargo test");
        assert!(
            code[0]
                .spans
                .iter()
                .any(|s| s.content == "cargo test" && s.style.bg == Some(code_bg()))
        );

        let link = render_markdown_streaming("see [CLAT Docs](https://example.com/pa", 80);
        assert_eq!(plain_text(&link[0]), "see CLAT Docs");

        let img = render_markdown_streaming("look ![arch](https://example.com/a.pn", 80);
        assert_eq!(plain_text(&img[0]), "look");

        // 3. 词中下划线、普通乘法与未闭合代码围栏内部不被误改写。
        let snake = render_markdown_streaming("keep my_snake_case and 2 * 3", 80);
        assert_eq!(plain_text(&snake[0]), "keep my_snake_case and 2 * 3");

        let fenced = render_markdown_streaming("```rust\nlet s = \"**raw\n``", 80);
        let fenced_text: Vec<String> = fenced.iter().map(plain_text).collect();
        assert!(
            fenced_text.iter().any(|l| l.contains("**raw")),
            "inside open fence, emphasis syntax must stay literal: {fenced_text:?}"
        );
        assert!(
            !fenced_text.iter().any(|l| l.trim() == "``"),
            "partial closing fence tail must be withheld: {fenced_text:?}"
        );

        // 4. 落定态 render_markdown 仍按原契约将未闭合构造降级纯文本。
        let settled = render_markdown("hello **world", 80);
        assert_eq!(plain_text(&settled[0]), "hello **world");
    }
}
