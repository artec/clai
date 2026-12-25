//! 全屏块查看器。关闭时把打开前的对话滚动偏移交还调用方。
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::tui::popup;
use crate::tui::theme;

#[derive(Clone, Debug)]
pub(super) struct Viewer {
    title: Option<String>,
    diff_path: Option<String>,
    locale: clat_core::client_ports::presentation::LocaleContext,
    text: String,
    scroll: usize,
    raw: bool,
    markdown: bool,
    cache: std::cell::RefCell<Option<ViewerRows>>,
    numbers: bool,
    saved: usize,
    viewport: std::cell::Cell<(u16, u16)>,
}

#[derive(Clone, Debug)]
struct ViewerRows {
    key: (u16, bool, bool, theme::ThemeMode, theme::ColorLevel),
    rows: Vec<Line<'static>>,
    links: Vec<super::osc8::LinkRun>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum ViewerEvent {
    Ignored,
    Copied(String),
    Closed(usize),
}

impl Viewer {
    pub(super) fn open(text: impl Into<String>, saved: usize) -> Self {
        Self {
            title: None,
            diff_path: None,
            locale: Default::default(),
            text: text.into(),
            scroll: 0,
            raw: false,
            markdown: true,
            cache: Default::default(),
            numbers: false,
            saved,
            viewport: std::cell::Cell::new((0, 0)),
        }
    }

    /// 以全屏查看器精读 Unified Diff：保留语法着色与双行号槽，按 `r` 可切原始补丁。
    pub(super) fn open_diff(
        path: impl Into<String>,
        patch: impl Into<String>,
        locale: clat_core::client_ports::presentation::LocaleContext,
        saved: usize,
    ) -> Self {
        let path = path.into();
        Self {
            title: Some(path.clone()),
            diff_path: Some(path),
            locale,
            text: patch.into(),
            scroll: 0,
            raw: false,
            markdown: false,
            cache: Default::default(),
            numbers: false,
            saved,
            viewport: std::cell::Cell::new((0, 0)),
        }
    }

    /// 带标题打开长文档（如工作区计划详情全屏阅读）。
    pub(super) fn open_titled(
        title: impl Into<String>,
        text: impl Into<String>,
        saved: usize,
    ) -> Self {
        let mut viewer = Self::open(text, saved);
        viewer.title = Some(title.into());
        viewer
    }

    pub(super) fn set_markdown(&mut self, markdown: bool) {
        self.markdown = markdown;
        self.cache.replace(None);
    }

    pub(super) fn note_viewport(&self, width: u16, height: u16) {
        self.viewport.set((width, height));
    }

    #[cfg(test)]
    pub(super) fn scroll_offset(&self) -> usize {
        self.scroll
    }

    pub(super) fn scroll_by(&mut self, delta: isize) {
        let limit = self.max_scroll();
        self.scroll = self.scroll.min(limit);
        if delta < 0 {
            self.scroll = self.scroll.saturating_sub(delta.unsigned_abs());
        } else {
            self.scroll = self.scroll.saturating_add(delta as usize).min(limit);
        }
    }

    fn max_scroll(&self) -> usize {
        self.rows()
            .len()
            .saturating_sub(usize::from(self.viewport.get().1).max(1))
    }

    pub(super) fn on_key(&mut self, code: KeyCode) -> ViewerEvent {
        match code {
            KeyCode::Esc => ViewerEvent::Closed(self.saved),
            KeyCode::Char('r') => {
                self.raw = !self.raw;
                ViewerEvent::Ignored
            }
            KeyCode::Char('n') => {
                self.numbers = !self.numbers;
                ViewerEvent::Ignored
            }
            KeyCode::Char('c') => ViewerEvent::Copied(self.text.clone()),
            KeyCode::Down | KeyCode::Char('j') => {
                self.scroll_by(1);
                ViewerEvent::Ignored
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.scroll_by(-1);
                ViewerEvent::Ignored
            }
            KeyCode::PageDown => {
                self.scroll_by(self.viewport.get().1.max(1) as isize);
                ViewerEvent::Ignored
            }
            KeyCode::PageUp => {
                self.scroll_by(-(self.viewport.get().1.max(1) as isize));
                ViewerEvent::Ignored
            }
            KeyCode::Home => {
                self.scroll = 0;
                ViewerEvent::Ignored
            }
            KeyCode::End => {
                self.scroll = self.max_scroll();
                ViewerEvent::Ignored
            }
            _ => ViewerEvent::Ignored,
        }
    }

    #[cfg(test)]
    fn visible_lines(&self) -> Vec<String> {
        self.page().iter().map(ToString::to_string).collect()
    }

    fn page(&self) -> Vec<Line<'static>> {
        let rows = self.rows();
        let height = usize::from(self.viewport.get().1).max(1);
        let start = self.scroll.min(rows.len().saturating_sub(height));
        rows[start..rows.len().min(start + height)].to_vec()
    }

    fn rows(&self) -> std::cell::Ref<'_, Vec<Line<'static>>> {
        let key = (
            self.viewport.get().0,
            self.raw,
            self.numbers,
            theme::current_mode(),
            theme::level(),
        );
        if self
            .cache
            .borrow()
            .as_ref()
            .is_none_or(|cached| cached.key != key)
        {
            let width = usize::from(if key.0 == 0 { 80 } else { key.0 });
            let (rows, links) = super::osc8::capture(|| self.render_rows(width));
            self.cache.replace(Some(ViewerRows { key, rows, links }));
        }
        std::cell::Ref::map(self.cache.borrow(), |slot| &slot.as_ref().unwrap().rows)
    }

    fn render_rows(&self, width: usize) -> Vec<Line<'static>> {
        if let Some(path) = self.diff_path.as_deref()
            && !self.raw
        {
            return super::diff::render_unified_diff(&self.text, width, self.locale, path);
        }
        let source = if self.raw || !self.markdown {
            self.text
                .split('\n')
                .map(|line| Line::from(line.to_owned()))
                .collect()
        } else {
            super::markdown::render_markdown(&self.text, width)
        };
        let mut rows = Vec::new();
        for (index, mut line) in source.into_iter().enumerate() {
            if self.numbers {
                line.spans.insert(
                    0,
                    Span::styled(format!("{:>4} ", index + 1), theme::style(theme::Role::Dim)),
                );
            }
            super::osc8::tag_plain_links(&mut line);
            rows.extend(popup::wrap_dialog_line(line, width));
        }
        rows
    }

    fn queue_links(&self, area: Rect) {
        if let Some(cache) = self.cache.borrow().as_ref() {
            let start = self.scroll.min(
                cache
                    .rows
                    .len()
                    .saturating_sub(usize::from(area.height).max(1)),
            );
            super::osc8::queue_item(&cache.links, 0, start, area, 0);
        }
    }
}

impl super::App {
    pub(super) fn handle_block_chrome_key(&mut self, key: KeyEvent) -> bool {
        self.block_focus_key(key)
    }

    pub(super) fn viewer_active(&self) -> bool {
        self.layout.viewer.is_some()
            && !self.discovery_modal_open()
            && self.language_picker.is_none()
            && !self.trust_prompt
    }

    pub(super) fn viewer_key(&mut self, key: KeyEvent) -> bool {
        let Some(viewer) = self.layout.viewer.as_mut() else {
            return false;
        };
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return true;
        }
        match viewer.on_key(key.code) {
            ViewerEvent::Closed(saved) => {
                self.layout.viewer = None;
                self.conversation_scroll_from_bottom = saved;
                true
            }
            ViewerEvent::Copied(text) => {
                self.copy_block_text(&text);
                true
            }
            ViewerEvent::Ignored => true,
        }
    }

    fn block_focus_key(&mut self, key: KeyEvent) -> bool {
        let alt = key.modifiers == KeyModifiers::ALT;
        let focused = self.layout.block_focus.is_some();
        if focused && self.focused_plain_key(key) {
            return true;
        }
        match key.code {
            KeyCode::Down | KeyCode::Char('j') if alt => self.nudge_block(1),
            KeyCode::Up
                if key.modifiers == KeyModifiers::CONTROL && self.input.text().is_empty() =>
            {
                self.nudge_block(-1)
            }
            KeyCode::Up | KeyCode::Char('k') if alt => self.nudge_block(-1),
            KeyCode::Char('j') | KeyCode::Char('k') if focused && key.modifiers.is_empty() => {
                self.nudge_block(if key.code == KeyCode::Char('j') {
                    1
                } else {
                    -1
                });
                true
            }
            KeyCode::Enter | KeyCode::Char(' ') if focused && key.modifiers.is_empty() => {
                if !self.toggle_focused_fold() {
                    self.open_focused_block();
                }
                true
            }
            KeyCode::Char('v') if focused && alt => {
                self.open_focused_block();
                true
            }
            KeyCode::Char('c') if focused && key.modifiers.is_empty() => {
                self.copy_focused_block();
                true
            }
            KeyCode::Esc if focused => {
                self.layout.block_focus = None;
                true
            }
            KeyCode::Char(_) if focused && key.modifiers.is_empty() => {
                self.layout.block_focus = None;
                false
            }
            _ => false,
        }
    }

    fn focused_plain_key(&mut self, key: KeyEvent) -> bool {
        let shift = key.modifiers == KeyModifiers::SHIFT || key.modifiers.is_empty();
        match key.code {
            KeyCode::Char('g') if key.modifiers.is_empty() => {
                self.scroll_up(usize::MAX);
                true
            }
            KeyCode::Char('G') if shift => {
                self.jump_to_latest();
                true
            }
            KeyCode::Char('e') if key.modifiers.is_empty() => {
                if !self.toggle_tool_or_group_at_viewport() {
                    let _ = self.toggle_round_at_viewport();
                }
                true
            }
            KeyCode::Char('E') if shift => self.fold_all_tool_cards(),
            KeyCode::Char('o' | 'O') if shift => {
                let backward =
                    key.code == KeyCode::Char('O') || key.modifiers.contains(KeyModifiers::SHIFT);
                self.cycle_focused_link(backward);
                true
            }
            _ => false,
        }
    }

    fn fold_all_tool_cards(&mut self) -> bool {
        use crate::tui::conversation::ToolCardVisibility;
        self.card_visibility = if self.card_visibility == ToolCardVisibility::Hidden {
            ToolCardVisibility::Collapsed
        } else {
            ToolCardVisibility::Hidden
        };
        self.flash_message(self.card_visibility.presentation());
        true
    }

    fn nudge_block(&mut self, delta: isize) -> bool {
        let width = super::selection::conversation_wrap_width(self.conversation_area).max(1);
        let spans = self.conversation.block_spans(width, self.card_visibility);
        let current = self
            .layout
            .block_focus
            .and_then(|key| spans.iter().position(|s| s.key == key));
        let next = if spans.is_empty() {
            None
        } else {
            let pos = current.map_or(if delta < 0 { spans.len() - 1 } else { 0 }, |i| {
                i.saturating_add_signed(delta).min(spans.len() - 1)
            });
            Some(spans[pos].key)
        };
        self.layout.block_focus = next;
        if let Some(index) = next
            && let Some(span) = spans.iter().find(|span| span.key == index)
        {
            self.reveal_block(span);
        }
        next.is_some()
    }

    fn reveal_block(&mut self, span: &super::scrollback::BlockSpan) {
        let visible = self.conversation_visible_rows().max(1);
        let total = self
            .conversation_rows
            .max(self.conversation.total_lines(self.card_visibility));
        let max_start = total.saturating_sub(visible);
        let view = max_start.saturating_sub(self.conversation_scroll_from_bottom.min(max_start));
        let start = super::scrollback::reveal_start(span.start, span.end, view, visible);
        self.pinned_question = None;
        self.conversation_scroll_from_bottom = max_start.saturating_sub(start);
    }

    fn focused_text(&mut self, key: u64) -> Option<String> {
        let width = super::selection::conversation_wrap_width(self.conversation_area);
        self.conversation
            .block_spans(width, self.card_visibility)
            .iter()
            .find(|s| s.key == key)
            .map(|s| self.conversation.span_plain(s))
    }

    fn toggle_focused_fold(&mut self) -> bool {
        let Some(key) = self.layout.block_focus else {
            return false;
        };
        let width = super::selection::conversation_wrap_width(self.conversation_area);
        self.conversation
            .set_rounds_context(self.conversation_has_more);
        self.conversation.ensure_rendered(width);
        let Some(anchor_row) = self
            .conversation
            .toggle_focused_fold_by_key(key, self.card_visibility)
        else {
            return false;
        };
        self.reanchor_conversation_after_toggle(anchor_row);
        true
    }

    pub(super) fn open_focused_block(&mut self) {
        let Some(index) = self.layout.block_focus else {
            return;
        };
        let saved = self.conversation_scroll_from_bottom;
        let Some(text) = self.focused_text(index) else {
            return;
        };
        let mut viewer = Viewer::open(text, saved);
        viewer.markdown = self.conversation.is_markdown_block(index);
        self.layout.viewer = Some(viewer);
    }

    fn cycle_focused_link(&mut self, backward: bool) {
        let Some(key) = self.layout.block_focus else {
            return;
        };
        let hit = self
            .layout
            .block_hits
            .iter()
            .find(|(candidate, _)| *candidate == key)
            .map(|(_, rect)| *rect);
        let links: Vec<_> = self
            .layout
            .links
            .iter()
            .filter(|(rect, _)| hit.is_none_or(|hit| rect.intersects(hit)))
            .cloned()
            .collect();
        if links.is_empty() {
            self.flash_message(clat_core::client_ports::presentation::UiMessage::new(
                "tui.no_block_link",
            ));
            return;
        }
        let count = links.len();
        let next = if backward {
            self.layout.focused_link.saturating_add(count - 1)
        } else {
            self.layout.focused_link.saturating_add(1)
        } % count;
        self.layout.focused_link = next;
        let (anchor, url) = links[next].clone();
        self.open_link_popover(anchor, url);
    }

    pub(super) fn copy_focused_block(&mut self) {
        let Some(index) = self.layout.block_focus else {
            return;
        };
        let Some(text) = self.focused_text(index) else {
            return;
        };
        self.copy_block_text(&text);
    }

    pub(super) fn copy_block_text(&mut self, text: &str) {
        let count = text.chars().count();
        if self.copy_text_to_clipboard(text) {
            self.flash_message(
                clat_core::client_ports::presentation::UiMessage::new(
                    "tui.message_copied_value_chars",
                )
                .arg("count", count.to_string()),
            );
        }
    }

    pub(super) fn paint_block_viewer(&self, frame: &mut Frame, area: Rect) {
        let Some(viewer) = self.layout.viewer.as_ref() else {
            return;
        };
        let size = popup::DialogSize::Review;
        let width = size.inner_width(area).saturating_sub(1) as u16;
        viewer.note_viewport(width, 0);
        let total = viewer.rows().len();
        let layout = size.layout(area, 0, total, 1);
        self.layout.modal(layout.outer);
        super::draw_pipeline::reset_cursor();
        let title = viewer
            .title
            .as_deref()
            .unwrap_or_else(|| self.locale.text("tui.block_viewer_title"));
        popup::paint_panel(frame, layout.outer, title);
        fill_viewer_surface(frame, layout.body);
        viewer.note_viewport(width, layout.body.height);
        let text = Rect::new(layout.body.x, layout.body.y, width, layout.body.height);
        frame.render_widget(Paragraph::new(viewer.page()), text);
        viewer.queue_links(text);
        super::subcell_scrollbar::paint(
            frame.buffer_mut(),
            layout.body,
            total,
            usize::from(layout.body.height),
            viewer.scroll.min(viewer.max_scroll()),
            false,
        );
        frame.render_widget(
            popup::shortcut_footer_fit(
                self.locale.text("tui.block_viewer_hint"),
                usize::from(layout.footer.width),
                false,
            ),
            layout.footer,
        );
    }
}

fn fill_viewer_surface(frame: &mut Frame, area: Rect) {
    let block = super::scrollback::BlockOutput {
        lines: Vec::new(),
        accent: None,
        background: super::scrollback::BlockBackground::Sunken,
        vpad_top: false,
        vpad_bottom: false,
        foldable: false,
        enlargeable: false,
    };
    super::scrollback::paint_block(frame.buffer_mut(), area, &block, 1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_viewer_scrolls_toggles_raw_and_restores_transcript_position() {
        let mut viewer = Viewer::open("alpha\nbeta\ngamma\ndelta", 12);
        assert_eq!(viewer.saved, 12);
        assert!(viewer.on_key(KeyCode::Char('r')) == ViewerEvent::Ignored);
        assert!(viewer.raw);
        assert_eq!(viewer.on_key(KeyCode::Down), ViewerEvent::Ignored);
        assert_eq!(viewer.scroll_offset(), 1);
        assert_eq!(viewer.on_key(KeyCode::PageDown), ViewerEvent::Ignored);
        assert_eq!(viewer.scroll, 2);
        let fresh = Viewer::open("alpha\nbeta\ngamma\ndelta", 12);
        fresh.note_viewport(20, 2);
        assert!(fresh.visible_lines().join("\n").contains("alpha"));
        viewer.on_key(KeyCode::Char('n'));
        let mut markdown = Viewer::open("# Title\n\talpha\nbeta", 0);
        markdown.note_viewport(40, 6);
        let rendered = markdown.visible_lines().join("\n");
        assert!(rendered.contains("Title"), "{rendered}");
        assert!(!rendered.contains("# Title"), "{rendered}");
        markdown.on_key(KeyCode::Char('r'));
        let raw = markdown.visible_lines().join("\n");
        assert!(raw.contains("# Title"), "{raw}");
        assert!(raw.contains('\t'), "{raw}");
        let mut long = Viewer::open(format!("{}\nTAIL", "x".repeat(40)), 0);
        long.note_viewport(10, 2);
        long.on_key(KeyCode::End);
        let tail = long.visible_lines();
        assert!(
            tail.last().is_some_and(|row| row.contains("TAIL")),
            "{tail:?}"
        );
        long.on_key(KeyCode::Up);
        assert_ne!(long.visible_lines(), tail);
        match viewer.on_key(KeyCode::Char('c')) {
            ViewerEvent::Copied(text) => assert_eq!(text, "alpha\nbeta\ngamma\ndelta"),
            other => panic!("expected copy, got {other:?}"),
        }
        match viewer.on_key(KeyCode::Esc) {
            ViewerEvent::Closed(saved) => assert_eq!(saved, 12),
            other => panic!("expected close, got {other:?}"),
        }
    }
}
