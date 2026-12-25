//! Row geometry shared by the transcript renderer and its hit targets.

use super::{ConversationModel, ToolCardVisibility, TurnAnchor, grouping};
use crate::tui::scrollback::BlockSpan;
use ratatui::text::Line;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, OnceLock};

pub(super) struct TranscriptLayout {
    visibility: ToolCardVisibility,
    blocks: Vec<PositionedBlock>,
    user_rows: HashMap<u64, usize>,
    pub(super) end: usize,
    anchors: OnceLock<Arc<[TurnAnchor]>>,
}

pub(super) struct PositionedBlock {
    pub(super) slot: grouping::DisplaySlot,
    pub(super) span: BlockSpan,
}

#[derive(Clone, Copy)]
pub(in crate::tui) struct ReadingAnchor {
    row: (u64, usize),
    assistant_char: Option<usize>,
}

#[derive(Clone, Copy)]
pub(in crate::tui) struct ViewportReading {
    pub start: usize,
    pub anchor: Option<ReadingAnchor>,
}

impl TranscriptLayout {
    fn build(model: &ConversationModel, visibility: ToolCardVisibility) -> Self {
        let slots = grouping::build_display_slots(&model.items, visibility, &model.expanded_groups);
        let mut blocks = Vec::with_capacity(slots.len());
        let mut user_rows = HashMap::new();
        let mut row = 0;
        for slot in slots {
            let height =
                grouping::slot_row_count(&slot, &model.items, visibility, &model.expanded_cards);
            if height == 0 {
                continue;
            }
            let span = model.block_span(&slot, row, height);
            if let grouping::DisplaySlot::Item { index } = slot
                && matches!(model.items[index].0, super::ConversationItem::User { .. })
            {
                user_rows.insert(model.items[index].1.identity, row);
            }
            row = span.end + 1;
            blocks.push(PositionedBlock { slot, span });
        }
        Self {
            visibility,
            blocks,
            user_rows,
            end: row,
            anchors: OnceLock::new(),
        }
    }

    pub(super) fn window(&self, start: usize, end: usize) -> &[PositionedBlock] {
        if start >= end {
            return &[];
        }
        // Include the separator row immediately after a block.
        let first = self.blocks.partition_point(|block| block.span.end < start);
        let limit = first + self.blocks[first..].partition_point(|block| block.span.start < end);
        &self.blocks[first..limit]
    }

    pub(super) fn user_row(&self, identity: u64) -> Option<usize> {
        self.user_rows.get(&identity).copied()
    }

    pub(super) fn blocks(&self) -> &[PositionedBlock] {
        &self.blocks
    }
}

fn reading_chars(line: &Line<'_>) -> usize {
    line.spans
        .iter()
        .flat_map(|span| span.content.chars())
        .filter(|character| !character.is_whitespace())
        .count()
}

pub(super) fn append_window_lines(
    out: &mut Vec<Line<'static>>,
    lines: &[Line<'static>],
    row: usize,
    window: Range<usize>,
) {
    let first = window.start.saturating_sub(row).min(lines.len());
    let limit = window.end.saturating_sub(row).min(lines.len());
    out.extend_from_slice(&lines[first..limit]);
    if !lines.is_empty() && window.contains(&(row + lines.len())) {
        out.push(Line::from(""));
    }
}

impl ConversationModel {
    pub(in crate::tui) fn reading_anchor(
        &self,
        row: usize,
        visibility: ToolCardVisibility,
        rewrap: bool,
    ) -> Option<ReadingAnchor> {
        let anchor = self.row_anchor(row, visibility)?;
        let assistant_char = if rewrap {
            self.assistant_rows_at(row, visibility)
                .map(|lines| lines.iter().take(anchor.1).map(reading_chars).sum())
        } else {
            None
        };
        Some(ReadingAnchor {
            row: anchor,
            assistant_char,
        })
    }

    fn assistant_rows_at(
        &self,
        row: usize,
        visibility: ToolCardVisibility,
    ) -> Option<&[Line<'static>]> {
        let layout = self.transcript_layout(visibility);
        let block = layout
            .window(row, row.saturating_add(1))
            .iter()
            .find(|block| block.span.start <= row && row < block.span.end)?;
        let grouping::DisplaySlot::Item { index } = block.slot else {
            return None;
        };
        let (item, cache) = &self.items[index];
        matches!(item, super::ConversationItem::Assistant { .. }).then_some(&cache.rendered.lines)
    }

    pub(in crate::tui) fn row_for_reading_anchor(
        &self,
        anchor: ReadingAnchor,
        visibility: ToolCardVisibility,
    ) -> Option<usize> {
        let Some(mut remaining) = anchor.assistant_char else {
            return self.row_for_anchor(anchor.row, visibility);
        };
        let start = self.row_for_anchor((anchor.row.0, 0), visibility)?;
        let lines = self.assistant_rows_at(start, visibility)?;
        for (offset, line) in lines.iter().enumerate() {
            let count = reading_chars(line);
            if remaining < count {
                return Some(start + offset);
            }
            remaining = remaining.saturating_sub(count);
        }
        Some(start + lines.len().saturating_sub(1))
    }

    pub(in crate::tui) fn reflow_pending(&self) -> bool {
        self.reflow_cursor.is_some()
    }

    pub(in crate::tui) fn render_viewport(
        &mut self,
        width: usize,
        visible: usize,
        reading: Option<ViewportReading>,
        pinned: Option<u64>,
        visibility: ToolCardVisibility,
    ) -> usize {
        let now = jiff::Zoned::now();
        let Some((old_width, old_date)) = self.rendered_for else {
            self.ensure_rendered(width);
            return self.total_lines(visibility);
        };
        if old_date != now.date() {
            self.ensure_rendered(width);
            return self.total_lines(visibility);
        }
        if old_width == width && !self.reflow_pending() {
            self.refresh_pending_lines(width);
            let distant_stream = self.open_assistant_index().is_some()
                && reading.as_ref().is_some_and(|reading| {
                    let layout = self.transcript_layout(visibility);
                    layout.blocks.last().is_some_and(|tail| {
                        reading.start.saturating_add(visible * 2) < tail.span.start
                    })
                });
            if !distant_stream {
                self.refresh_stream_marker(width, &now);
            }
            return self.total_lines(visibility);
        }
        if old_width != width {
            self.reflow_cursor = Some(0);
            self.rendered_for = Some((width, now.date()));
        }
        self.refresh_pending_lines(width);
        self.refresh_reflow_tail(width, &now);
        // Refine the slider a bounded amount each frame. The viewport below
        // always gets exact rows, even if no background rows have been measured.
        self.reflow_background(width, &now);
        self.reflow_visible(
            width,
            visible,
            reading.and_then(|reading| reading.anchor),
            pinned,
            visibility,
            &now,
        );
        self.total_lines(visibility)
    }

    fn refresh_reflow_tail(&mut self, width: usize, now: &jiff::Zoned) {
        let Some(first) = self.reflow_tail_from.take() else {
            return;
        };
        self.refresh_replay_rounds();
        if let Some(cursor) = &mut self.reflow_cursor
            && let Some(index) = self
                .items
                .iter()
                .take((*cursor).min(first))
                .position(|(_, cache)| cache.dirty)
        {
            *cursor = index;
        }
        // Newly added items have no estimated height yet. Give the tail
        // actual rows so following the live output still lands at the end.
        for index in first..self.items.len() {
            self.measure_reflow_item(index, width, now);
        }
        self.transcript_layout.get_mut().take();
    }

    fn reflow_background(&mut self, width: usize, now: &jiff::Zoned) {
        let Some(mut cursor) = self.reflow_cursor else {
            return;
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(3);
        let mut changed = false;
        let limit = (cursor + 128).min(self.items.len());
        while cursor < limit && std::time::Instant::now() < deadline {
            changed |= self.measure_reflow_item(cursor, width, now);
            cursor += 1;
        }
        self.reflow_cursor = (cursor < self.items.len()).then_some(cursor);
        if changed {
            self.transcript_layout.get_mut().take();
        }
    }

    fn reflow_visible(
        &mut self,
        width: usize,
        visible: usize,
        anchor: Option<ReadingAnchor>,
        pinned: Option<u64>,
        visibility: ToolCardVisibility,
        now: &jiff::Zoned,
    ) {
        loop {
            let layout = self.transcript_layout(visibility);
            let tail = self.total_lines(visibility).saturating_sub(visible);
            let start = pinned
                .and_then(|id| layout.user_row(id))
                .or_else(|| {
                    anchor.and_then(|anchor| self.row_for_reading_anchor(anchor, visibility))
                })
                .unwrap_or(tail);
            let measured_start = start.min(tail).saturating_sub(4);
            let end = start.saturating_add(visible + 4);
            let mut changed = false;
            for block in layout.window(measured_start, end) {
                if let grouping::DisplaySlot::Item { index } = block.slot {
                    changed |= self.measure_reflow_item(index, width, now);
                }
            }
            if !changed {
                break;
            }
            self.transcript_layout.get_mut().take();
        }
    }

    fn measure_reflow_item(&mut self, index: usize, width: usize, now: &jiff::Zoned) -> bool {
        let marker = (Some(index) == self.open_assistant_index())
            .then_some(self.stream_marker)
            .flatten();
        let cache = &self.items[index].1;
        let old_height = cache.rendered.lines.len();
        self.refresh_item_cache(index, width, marker, now);
        old_height != self.items[index].1.rendered.lines.len()
    }

    pub(super) fn resize_stream_tail_in_layout(&mut self, index: usize, height: usize) {
        let cache = self.transcript_layout.get_mut();
        let tail = cache
            .as_mut()
            .and_then(Arc::get_mut)
            .filter(|layout| {
                layout.blocks.last().is_some_and(|block| {
                    matches!(block.slot, grouping::DisplaySlot::Item { index: item } if item == index)
                })
            });
        if let Some(layout) = tail.filter(|_| height > 0) {
            // Only the open assistant's last block changes height. All user
            // positions and the cached navigation anchors precede that block.
            let block = layout.blocks.last_mut().expect("checked tail block");
            block.span.end = block.span.start + height;
            layout.end = block.span.end + 1;
        } else {
            cache.take();
        }
    }

    pub(super) fn transcript_layout(
        &self,
        visibility: ToolCardVisibility,
    ) -> Arc<TranscriptLayout> {
        let mut cached = self.transcript_layout.borrow_mut();
        if let Some(layout) = cached
            .as_ref()
            .filter(|layout| layout.visibility == visibility)
        {
            return Arc::clone(layout);
        }
        let layout = Arc::new(TranscriptLayout::build(self, visibility));
        *cached = Some(Arc::clone(&layout));
        layout
    }

    pub(in crate::tui) fn turn_anchors(&self, visibility: ToolCardVisibility) -> Arc<[TurnAnchor]> {
        let layout = self.transcript_layout(visibility);
        layout
            .anchors
            .get_or_init(|| self.build_turn_anchors(&layout).into())
            .clone()
    }

    /// 返回当前聚焦块的外侧括号行跨度。
    /// 若聚焦项是已展开的轮次折叠行或探索组头，括号向下包住整个展开的过程区域。
    pub(in crate::tui) fn focused_outline_span(
        &self,
        key: u64,
        visibility: ToolCardVisibility,
    ) -> Option<BlockSpan> {
        let layout = self.transcript_layout(visibility);
        let pos = layout.blocks.iter().position(|b| b.span.key == key)?;
        let mut span = layout.blocks[pos].span;
        match &layout.blocks[pos].slot {
            grouping::DisplaySlot::ExpandedGroupHeader { indices, .. } => {
                for block in &layout.blocks[pos + 1..] {
                    match &block.slot {
                        grouping::DisplaySlot::Item { index } if indices.contains(index) => {
                            span.end = span.end.max(block.span.end);
                        }
                        _ => break,
                    }
                }
            }
            grouping::DisplaySlot::RoundFold { start } => {
                let header = self
                    .items
                    .get(*start)
                    .and_then(|(_, cache)| cache.round_header.as_ref())?;
                let (true, fold_end) = header.fold_control() else {
                    return Some(span);
                };
                span.end = self.expanded_round_end_row(
                    &layout.blocks[pos + 1..],
                    *start,
                    fold_end.min(self.items.len()),
                    span.end,
                    header.is_running(),
                );
            }
            _ => {}
        }
        Some(span)
    }

    fn expanded_round_end_row(
        &self,
        following: &[PositionedBlock],
        start: usize,
        fold_end: usize,
        initial_end: usize,
        running: bool,
    ) -> usize {
        let final_answer = (!running)
            .then(|| {
                (start + 1..fold_end).rev().find(|&index| {
                    matches!(
                        &self.items[index].0,
                        super::ConversationItem::Assistant { text, .. } if !text.trim().is_empty()
                    )
                })
            })
            .flatten();
        let range = start + 1..fold_end;
        let mut end = initial_end;
        for block in following {
            let member = match &block.slot {
                grouping::DisplaySlot::Item { index } => *index,
                grouping::DisplaySlot::CollapsedGroup { indices, .. }
                | grouping::DisplaySlot::ExpandedGroupHeader { indices, .. } => indices.start,
                grouping::DisplaySlot::RoundFold { .. } => break,
            };
            if !range.contains(&member) {
                break;
            }
            if Some(member) == final_answer {
                let rows = self.visible_reasoning_rows(member);
                if rows > 0 {
                    end = end.max((block.span.start + rows).min(block.span.end));
                }
                continue;
            }
            if matches!(
                self.items[member].0,
                super::ConversationItem::TurnEnd { .. }
            ) {
                continue;
            }
            end = end.max(block.span.end);
        }
        end
    }

    fn visible_reasoning_rows(&self, index: usize) -> usize {
        let Some((
            super::ConversationItem::Assistant {
                reasoning: Some(text),
                ..
            },
            cache,
        )) = self.items.get(index)
        else {
            return 0;
        };
        if text.trim().is_empty() || cache.round_hide_reasoning {
            return 0;
        }
        let thinking_style = crate::tui::theme::style(crate::tui::theme::Role::ThinkingGlyph);
        let mut rows = 0;
        for (offset, line) in cache.rendered.lines.iter().enumerate() {
            let is_reasoning = offset == 0
                || line
                    .spans
                    .first()
                    .is_some_and(|s| s.content.is_empty() && s.style == thinking_style);
            if !is_reasoning {
                break;
            }
            rows += 1;
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrolling_reuses_geometry_and_refreshes_it_after_reflow() {
        let mut model = ConversationModel::new();
        let visibility = ToolCardVisibility::Collapsed;
        model.set_rounds_context(false);
        model.push_user("first question".into());
        model.begin_live_round();
        model.push_assistant_for_test(&"a long answer with several words. ".repeat(4));
        model.finish_live_round();
        model.push_user("second question".into());
        model.begin_live_round();
        model.finish_live_round();
        let second = model.last_user_identity().unwrap();
        model.ensure_rendered(100);
        let wide = model.transcript_layout(visibility);
        let anchors = model.turn_anchors(visibility);
        let row = wide.user_row(second).unwrap();
        assert_eq!(anchors[1].row, row);

        for start in [0, row - 1, row] {
            model.ensure_rendered(100);
            assert_eq!(model.rendered_visible_lines(start, 1, visibility).len(), 1);
            assert!(Arc::ptr_eq(&wide, &model.transcript_layout(visibility)));
            assert!(Arc::ptr_eq(&anchors, &model.turn_anchors(visibility)));
        }
        assert!(model.viewport_spans(row - 1, 1, visibility).is_empty());
        assert_eq!(model.viewport_spans(row, 1, visibility)[0].start, row);

        model.ensure_rendered(22);
        let narrow = model.transcript_layout(visibility);
        assert!(!Arc::ptr_eq(&wide, &narrow));
        assert!(narrow.user_row(second).unwrap() > row);
        assert_eq!(
            model.turn_anchors(visibility)[1].row,
            narrow.user_row(second).unwrap()
        );
    }

    #[test]
    fn new_width_renders_visible_blocks_while_offscreen_rows_converge() {
        let mut model = ConversationModel::new();
        let visibility = ToolCardVisibility::Collapsed;
        for i in 0..2_000 {
            model.push_user(format!("{i}: {}", "words across the terminal ".repeat(8)));
        }
        model.ensure_rendered(120);
        let id = model.last_user_identity().unwrap();
        let anchor = ReadingAnchor {
            row: (id, 0),
            assistant_char: None,
        };
        let reading = Some(ViewportReading {
            start: model.user_row(id, visibility).unwrap(),
            anchor: Some(anchor),
        });
        let estimated = model.render_viewport(36, 28, reading, None, visibility);
        assert!(
            model.reflow_pending(),
            "first frame must leave offscreen work"
        );
        assert_eq!(model.items.last().unwrap().1.rendered.width, Some(36));
        let cursor = model.reflow_cursor.unwrap();
        assert!(cursor < model.items.len() - 100);
        assert_eq!(model.items[cursor + 30].1.rendered.width, Some(120));

        while model.reflow_pending() {
            model.render_viewport(36, 28, reading, None, visibility);
        }
        let final_height = model.total_lines(visibility);
        assert!(final_height > estimated);
        assert_eq!(
            model.row_anchor(model.user_row(id, visibility).unwrap(), visibility),
            Some((id, 0)),
        );
        assert!(
            model
                .items
                .iter()
                .all(|(_, cache)| cache.rendered.width == Some(36))
        );
    }

    #[test]
    fn rewrap_keeps_the_assistant_text_at_the_top_of_the_view() {
        let visibility = ToolCardVisibility::Collapsed;
        let mut model = ConversationModel::new();
        model.push_user("question".into());
        let text = (0..120)
            .map(|word| format!("term{word:03}"))
            .collect::<Vec<_>>()
            .join(" ");
        model.push_assistant_for_test(&text);
        model.ensure_rendered(52);
        let before = model.transcript_layout(visibility);
        let start = before.blocks().last().unwrap().span.start + 5;
        let original = model.rendered_visible_lines(start, 1, visibility)[0].to_string();
        let witness = original.split_whitespace().next().unwrap();
        let anchor = model.reading_anchor(start, visibility, true).unwrap();

        model.render_viewport(
            28,
            10,
            Some(ViewportReading {
                start,
                anchor: Some(anchor),
            }),
            None,
            visibility,
        );
        let row = model.row_for_reading_anchor(anchor, visibility).unwrap();
        assert!(
            model.rendered_visible_lines(row, 1, visibility)[0]
                .to_string()
                .contains(witness)
        );
        assert_ne!(row, start);
    }

    #[test]
    fn new_stream_keeps_an_in_progress_width_reflow() {
        let mut model = ConversationModel::new();
        let visibility = ToolCardVisibility::Collapsed;
        model.set_rounds_context(false);
        for index in 0..512 {
            model.push_user(format!("historical prompt {index}"));
            model.push_assistant_for_test("A previous answer.");
        }
        model.ensure_rendered(80);
        let anchor = model.reading_anchor(0, visibility, true).unwrap();
        let reading = Some(ViewportReading {
            start: 0,
            anchor: Some(anchor),
        });
        model.render_viewport(48, 10, reading, None, visibility);
        assert!(model.reflow_pending());

        model.push_user("new prompt".into());
        model.begin_live_round();
        model.set_live_host_started(jiff::Timestamp::now().as_millisecond() as u64);
        model.open_stream_assistant("provider", "model");
        model.append_stream_text("The new answer is still streaming.");
        model.render_viewport(48, 10, reading, None, visibility);

        assert!(
            model.reflow_pending(),
            "one appended turn must not rewrap the full history"
        );
        assert_eq!(model.items[800].1.rendered.width, Some(80));
        assert_eq!(model.row_for_reading_anchor(anchor, visibility), Some(0));
        let end = model.render_viewport(48, 10, None, None, visibility);
        assert!(
            model
                .rendered_visible_lines(end - 6, 6, visibility)
                .iter()
                .any(|line| line.to_string().contains("still streaming"))
        );
    }

    #[test]
    fn offscreen_stream_formats_on_return_to_the_latest_rows() {
        let visibility = ToolCardVisibility::Collapsed;
        let mut model = ConversationModel::new();
        model.push_user("question".into());
        model.push_assistant_for_test(&"older text\n\n".repeat(64));
        model.open_stream_assistant("provider", "model");
        model.append_stream_text("first");
        model.ensure_rendered(80);
        let previous = model.total_lines(visibility);
        model.append_stream_text("\n\nnewest text");
        let reading = Some(ViewportReading {
            start: 0,
            anchor: None,
        });
        assert_eq!(
            model.render_viewport(80, 10, reading, None, visibility),
            previous
        );
        let total = model.render_viewport(80, 10, None, None, visibility);
        assert!(total > previous);
        assert!(
            model
                .rendered_visible_lines(total - 4, 4, visibility)
                .iter()
                .any(|line| line.to_string().contains("newest text"))
        );
    }

    #[test]
    fn spinner_frames_keep_the_same_formatted_answer() {
        let mut model = ConversationModel::new();
        model.open_stream_assistant("provider", "model");
        model.append_stream_text("An answer with **formatted text**.");
        model.set_stream_marker(Some("◐"));
        model.ensure_rendered(80);
        let initial = model.items.last().unwrap().1.rendered.lines.as_ptr();

        model.set_stream_marker(Some("◓"));
        model.ensure_rendered(80);
        let lines = &model.items.last().unwrap().1.rendered.lines;
        assert_eq!(initial, lines.as_ptr());
        assert!(lines[0].to_string().contains("◓ An answer"));
    }

    #[test]
    fn same_height_stream_delta_preserves_history_index() {
        let mut model = ConversationModel::new();
        let visibility = ToolCardVisibility::Collapsed;
        model.set_rounds_context(false);
        model.push_user("historical prompt".into());
        model.open_stream_assistant("provider", "model");
        model.append_stream_text("initial");
        model.ensure_rendered(80);
        let layout = model.transcript_layout(visibility);
        model.append_stream_text(" suffix");
        model.ensure_rendered(80);
        assert!(Arc::ptr_eq(&layout, &model.transcript_layout(visibility)));
        assert!(
            model
                .rendered_visible_lines(0, 20, visibility)
                .iter()
                .any(|line| { line.to_string().contains("initial suffix") })
        );
    }

    #[test]
    fn streamed_text_and_pending_rows_keep_the_viewport_in_sync() {
        let mut model = ConversationModel::new();
        let visibility = ToolCardVisibility::Collapsed;
        model.open_stream_assistant("provider", "model");
        model.append_stream_text("first line");
        model.ensure_rendered(80);
        let initial = model.transcript_layout(visibility);
        model.append_stream_text("\nsecond line");
        model.ensure_rendered(80);
        let updated = model.transcript_layout(visibility);
        assert!(updated.end > initial.end);
        assert!(
            model.rendered_visible_lines(initial.end - 1, 1, visibility)[0]
                .to_string()
                .contains("second line")
        );

        model.push_pending_steering("queued question".into());
        model.ensure_rendered(80);
        assert!(Arc::ptr_eq(&updated, &model.transcript_layout(visibility)));
        assert!(model.total_lines(visibility) > updated.end);
        assert!(
            model
                .rendered_visible_lines(updated.end, 3, visibility)
                .iter()
                .any(|line| line.to_string().contains("queued question"))
        );
    }
}
