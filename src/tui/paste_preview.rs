use super::*;

const HEAD_ROWS: usize = 3;
const TAIL_ROWS: usize = 3;
const PREVIEW_ROWS: usize = HEAD_ROWS + 1 + TAIL_ROWS;

/// Collapse display rows only. Callers keep the original source for submit,
/// search and the full block viewer.
pub(super) fn fold_user_rows(
    rows: &mut Vec<Line<'static>>,
    width: usize,
    locale: LocaleContext,
    clickable: bool,
) -> Option<usize> {
    if rows.len() <= PREVIEW_ROWS {
        return None;
    }
    let hidden = rows.len() - HEAD_ROWS - TAIL_ROWS;
    let tail = rows.split_off(rows.len() - TAIL_ROWS);
    rows.truncate(HEAD_ROWS);
    let label = hidden_row(hidden, width.saturating_sub(2), locale, clickable);
    let style = theme::style(theme::Role::UserBlock);
    let padding = width.saturating_sub(2 + label.width());
    let mut spans = vec![Span::styled("  ", style)];
    spans.extend(label.spans);
    spans.push(Span::styled(" ".repeat(padding), style));
    rows.push(Line::from(spans).style(Style::default().bg(theme::current().bg_light)));
    rows.extend(tail);
    Some(HEAD_ROWS)
}

fn hidden_row(count: usize, width: usize, locale: LocaleContext, clickable: bool) -> Line<'static> {
    let key = if clickable {
        "tui.user_text_folded"
    } else {
        "tui.paste_preview_hidden"
    };
    let label = locale.render(&UiMessage::new(key).arg("count", count));
    let role = if clickable {
        theme::Role::Link
    } else {
        theme::Role::Faint
    };
    Line::styled(truncate_display_width(&label, width), theme::style(role))
}

pub(super) struct PastePreview {
    area: Rect,
    rows: Vec<Line<'static>>,
    on_chip: bool,
}

impl App {
    pub(super) fn reserve_paste_preview(&mut self) -> Option<PastePreview> {
        let area = self.conversation_area;
        if area.width < 24
            || area.height < 10
            || self.shortcuts_help.is_some()
            || self.inline_dock_active()
            || self.discovery_modal_open()
            || self.discovery.find.is_some()
            || self.discovery.picker.is_some()
            || self.p1.file_picker.open
            || self.workbench_has_key_focus()
            || self.viewer_active()
        {
            return None;
        }
        let (content, lines, on_chip) = self.input.pasted_preview()?;
        // Retain at least six rows for the conversation on short terminals.
        let max_height = area.height.saturating_sub(6).min((PREVIEW_ROWS + 2) as u16);
        let width = area.width.saturating_sub(4).min(94);
        if max_height < 4 || width < 24 {
            return None;
        }
        let inner_width = usize::from(width.saturating_sub(2));
        let body = usize::from(max_height.saturating_sub(2));
        let rows = draft_preview_rows(content, lines, inner_width, body, self.locale);
        let height = (rows.len() as u16 + 2).min(max_height);
        self.conversation_area.height -= height;
        Some(PastePreview {
            area: Rect::new(
                area.x + (area.width - width) / 2,
                area.bottom() - height,
                width,
                height,
            ),
            rows,
            on_chip,
        })
    }

    pub(super) fn paint_paste_preview(&self, frame: &mut Frame, preview: Option<PastePreview>) {
        let Some(preview) = preview else {
            return;
        };
        let block = preview_block();
        let inner = block.inner(preview.area);
        frame.render_widget(block, preview.area);
        frame.render_widget(Paragraph::new(preview.rows), inner);
        paint_paste_hint(
            frame,
            preview.area,
            paste_hint_line(self.locale, preview.on_chip),
        );
    }

    pub(super) fn click_paste_chip(&mut self, index: usize) {
        self.input.set_cursor(index);
        let target = self
            .input
            .pasted_chip_id_at(index)
            .map(|id| (self.input.generation(), id));
        let now = Instant::now();
        let previous = self.layout.paste_click.take();
        if let Some(target) = target {
            if previous.is_some_and(|(old, at)| {
                old == target && now.duration_since(at) <= Duration::from_millis(400)
            }) {
                if self.input.expand_pasted_at_cursor() {
                    self.flash_message(UiMessage::new("tui.pasted_chip_expanded"));
                }
            } else {
                self.layout.paste_click = Some((target, now));
            }
        }
    }
}

fn preview_block() -> Block<'static> {
    let palette = theme::current();
    Block::default()
        .borders(Borders::ALL)
        .border_type(glyphs::border_type())
        .border_style(Style::default().fg(palette.modal_border))
        .style(
            Style::default()
                .bg(palette.bg_base)
                .fg(palette.text_primary),
        )
}

fn paste_hint_line(locale: LocaleContext, on_chip: bool) -> Line<'static> {
    let palette = theme::current();
    let dim = Style::default().fg(palette.gray);
    let chord = Style::default()
        .fg(palette.fuzzy_accent)
        .add_modifier(ratatui::style::Modifier::BOLD);
    let action = if on_chip {
        "tui.paste_hint_enter"
    } else {
        "tui.paste_hint_again"
    };
    Line::from(vec![
        Span::styled(locale.text(action), chord),
        Span::styled(locale.text("tui.paste_hint_or"), dim),
        Span::styled(locale.text("tui.paste_hint_double"), chord),
        Span::styled(locale.text("tui.paste_hint_expand"), dim),
    ])
}

/// The hint sits on the bottom border, after the corner and one dash.
fn paint_paste_hint(frame: &mut Frame, area: Rect, hint: Line<'static>) {
    let width = usize::from(area.width.saturating_sub(6));
    if width < 8 || area.height == 0 {
        return;
    }
    let background = theme::current().bg_base;
    let fitted = fit_hint(hint, width, background);
    let hint_area = Rect::new(
        area.x + 2,
        area.bottom() - 1,
        area.width.saturating_sub(4),
        1,
    );
    frame.render_widget(fitted, hint_area);
}

fn fit_hint(line: Line<'static>, width: usize, background: ratatui::style::Color) -> Line<'static> {
    let mut used = 0usize;
    let mut spans = Vec::new();
    for span in line.spans {
        if used >= width {
            break;
        }
        let text = truncate_display_width(span.content.as_ref(), width - used);
        used += unicode_width::UnicodeWidthStr::width(text.as_str());
        spans.push(Span::styled(text, span.style.bg(background)));
    }
    Line::from(spans)
}

fn draft_preview_rows(
    text: &str,
    lines: usize,
    width: usize,
    body: usize,
    locale: LocaleContext,
) -> Vec<Line<'static>> {
    let background = Style::default().bg(theme::current().bg_base);
    let line = |text| Line::styled(truncate_display_width(text, width), background);
    if lines <= body || body <= 1 {
        return text.split('\n').take(body).map(line).collect();
    }
    let head = body / 2;
    let tail = body - head - 1;
    let mut rows: Vec<_> = text.split('\n').take(head).map(line).collect();
    rows.push(hidden_row(lines - head - tail, width, locale, false).style(background));
    let last: Vec<_> = text.rsplit('\n').take(tail).collect();
    rows.extend(last.into_iter().rev().map(line));
    rows
}
