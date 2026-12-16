use super::*;
mod ask;
pub(super) mod chrome;

/// 边框左右各 1 列，再加上 [`COMPOSER_PAD`]，然后去掉行首 `❯ `。
fn composer_text_columns(width: u16) -> usize {
    width
        .saturating_sub(2 + COMPOSER_PAD * 2 + INPUT_MARKER_WIDTH as u16)
        .max(1) as usize
}

/// 计算输入框视口顶部滚动行，确保光标行始终可见且不越界。
pub(super) fn composer_viewport_scroll(
    total_rows: usize,
    body_rows: usize,
    cursor_row: usize,
    current_scroll: usize,
) -> usize {
    let body = body_rows.max(1);
    let max_scroll = total_rows.saturating_sub(body);
    let mut scroll = current_scroll.min(max_scroll);
    if cursor_row < scroll {
        scroll = cursor_row;
    } else if cursor_row >= scroll + body {
        scroll = cursor_row + 1 - body;
    }
    scroll.min(max_scroll)
}

/// 渲染 `ask_user` 自定义输入行：光标位于末尾时保留 `❯ text_` 样式（兼容既有快照），
/// 光标在中间时以反显高亮光标字符，长文本按可用宽度折行展示。
fn ask_custom_input_lines(buffer: &InputBuffer, inner_width: usize) -> Vec<Line<'static>> {
    let text = buffer.text();
    let cursor = buffer.cursor().min(text.len());
    let text_width = inner_width.saturating_sub(INPUT_MARKER_WIDTH).max(1);
    if cursor == text.len() && UnicodeWidthStr::width(text) < text_width && !text.contains('\n') {
        return vec![Line::from(vec![
            Span::styled(
                glyphs::prompt_arrow(),
                theme::style(theme::Role::UserMarker),
            ),
            Span::raw(text.to_owned()),
            Span::styled("_", theme::style(theme::Role::Faint)),
        ])];
    }
    let rows = buffer.visual_rows(text_width);
    let (cursor_row, cursor_col) = buffer.cursor_position(text_width);
    rows.into_iter()
        .enumerate()
        .map(|(index, row)| {
            let prefix = if index == 0 {
                Span::styled(
                    glyphs::prompt_arrow(),
                    theme::style(theme::Role::UserMarker),
                )
            } else {
                Span::raw("  ")
            };
            if index != cursor_row {
                return Line::from(vec![prefix, Span::raw(row)]);
            }
            let mut spans = vec![prefix];
            let (before, cur, after) = split_at_display_col(&row, cursor_col);
            if !before.is_empty() {
                spans.push(Span::raw(before));
            }
            if let Some(ch) = cur {
                spans.push(Span::styled(ch, theme::style(theme::Role::Selected)));
            } else {
                spans.push(Span::styled("_", theme::style(theme::Role::Faint)));
            }
            if !after.is_empty() {
                spans.push(Span::raw(after));
            }
            Line::from(spans)
        })
        .collect()
}

fn split_at_display_col(row: &str, target_col: usize) -> (String, Option<String>, String) {
    let mut col = 0usize;
    for (idx, ch) in row.char_indices() {
        if col >= target_col {
            let end = idx + ch.len_utf8();
            return (
                row[..idx].to_owned(),
                Some(row[idx..end].to_owned()),
                row[end..].to_owned(),
            );
        }
        col += UnicodeWidthChar::width(ch).unwrap_or(0);
    }
    (row.to_owned(), None, String::new())
}

impl App {
    pub(super) fn scroll_up(&mut self, amount: usize) {
        if self.pinned_question.is_some() {
            self.place_conversation_start(self.conversation_start.saturating_sub(amount));
        } else {
            self.conversation_scroll_from_bottom = self
                .conversation_scroll_from_bottom
                .saturating_add(amount)
                .min(self.max_conversation_scroll());
        }
        self.maybe_load_older_conversation();
    }

    pub(super) fn scroll_down(&mut self, amount: usize) {
        if self.pinned_question.is_some() {
            self.place_conversation_start(self.conversation_start.saturating_add(amount));
            return;
        }
        self.conversation_scroll_from_bottom = self
            .conversation_scroll_from_bottom
            .min(self.max_conversation_scroll())
            .saturating_sub(amount);
    }

    pub(super) fn jump_to_latest(&mut self) {
        self.pinned_question = None;
        self.conversation_scroll_from_bottom = 0;
    }

    /// Hold the latest user message at the top and leave the remainder blank.
    /// New-turn submits call this. A mid-turn steering message does not.
    pub(super) fn pin_latest_question(&mut self) {
        self.pinned_question = self.conversation.last_user_identity();
    }

    pub(super) fn place_conversation_start(&mut self, start: usize) {
        self.pinned_question = None;
        let max_start = self
            .conversation_rows
            .saturating_sub(self.conversation_visible_rows());
        let start = start.min(max_start);
        self.conversation_scroll_from_bottom = max_start.saturating_sub(start);
    }

    /// Land on the loaded top. That position is inside the page-load window,
    /// so one click both reveals the edge and requests the previous page.
    pub(super) fn jump_to_earlier(&mut self) {
        self.pinned_question = None;
        self.conversation_scroll_from_bottom = self.max_conversation_scroll();
        self.maybe_load_older_conversation();
    }

    fn max_conversation_scroll(&self) -> usize {
        self.conversation_rows
            .saturating_sub(self.conversation_visible_rows())
    }

    fn earlier_history_pending(&self) -> bool {
        self.conversation_has_more || self.conversation_history_loading
    }

    pub(super) fn conversation_visible_rows(&self) -> usize {
        self.conversation_area.height as usize
    }

    /// 距已加载窗口顶部 4 屏（至少 120 行）时即提前预取更早历史，减少滚到顶撞墙停顿。
    pub(super) fn maybe_load_older_conversation(&mut self) {
        if !self.conversation_has_more || self.conversation_history_loading {
            return;
        }
        let visible = self.conversation_visible_rows().max(1);
        let total = self.conversation_rows;
        let max_start = total.saturating_sub(visible);
        let start = max_start.saturating_sub(self.conversation_scroll_from_bottom.min(max_start));
        let prefetch = visible.saturating_mul(4).max(120);
        if start > prefetch {
            return;
        }

        self.load_older_conversation();
    }

    pub(super) fn load_older_conversation(&mut self) {
        if !self.conversation_has_more || self.conversation_history_loading {
            return;
        }
        if self.dsh.is_some() {
            self.dsh_load_older_history();
            return;
        }
        if self.native.is_some() {
            self.native_load_older_history();
            return;
        }
        let Some(before_seq) = self.conversation.first_replay_seq() else {
            self.conversation_has_more = false;
            return;
        };
        self.conversation_history_loading = true;
        let page = self
            .application
            .as_ref()
            .ok_or_else(|| {
                self.locale
                    .text("tui.project_application_is_unavailable")
                    .to_owned()
            })
            .and_then(|application| {
                application
                    .session_history(Some(before_seq), CONVERSATION_HISTORY_PAGE_MESSAGES * 2)
                    .map_err(|error| error.to_string())
            });
        match page {
            Ok(page) => self.prepend_conversation_page(&page.events, page.has_more),
            Err(error) => {
                self.conversation_history_loading = false;
                self.flash_message(
                    UiMessage::new("tui.message_history_load_failed_value")
                        .arg("error", (error).to_string()),
                );
            }
        }
    }

    /// Preserve item identities across a prefix insert and changes in folding.
    pub(super) fn prepend_conversation_page(
        &mut self,
        events: &[crate::session::replay::ReplayEvent],
        has_more: bool,
    ) {
        let width = conversation_wrap_width(self.conversation_area);
        self.conversation
            .set_rounds_context(self.conversation_has_more);
        self.conversation.ensure_rendered(width);
        let before = self.conversation.total_lines(self.card_visibility);
        let viewport_anchor = self
            .conversation
            .row_anchor(self.conversation_start, self.card_visibility);
        let selection_anchors = self
            .selection
            .as_ref()
            .filter(|selection| selection.kind == SelectionKind::Conversation)
            .map(|selection| {
                (
                    self.conversation
                        .row_anchor(selection.anchor.row, self.card_visibility),
                    self.conversation
                        .row_anchor(selection.head.row, self.card_visibility),
                )
            });
        self.conversation.prepend_replay(events);
        self.conversation.set_rounds_context(has_more);
        self.conversation.ensure_rendered(width);
        let mut preserved = false;
        for anchor in [
            viewport_anchor,
            selection_anchors.and_then(|v| v.0),
            selection_anchors.and_then(|v| v.1),
        ]
        .into_iter()
        .flatten()
        {
            preserved |= self.conversation.preserve_round_for_identity(anchor.0);
        }
        if preserved {
            self.conversation.ensure_rendered(width);
        }
        let after = self.conversation.total_lines(self.card_visibility);
        let inserted = after.saturating_sub(before);
        let start = viewport_anchor
            .and_then(|anchor| {
                self.conversation
                    .row_for_anchor(anchor, self.card_visibility)
            })
            .unwrap_or_else(|| self.conversation_start.saturating_add(inserted));
        self.conversation_start = start;
        self.conversation_scroll_from_bottom = after
            .saturating_sub(self.conversation_visible_rows())
            .saturating_sub(start);
        self.conversation_rows = after;
        let mapped_selection = selection_anchors.map(|(anchor, head)| {
            (
                anchor.and_then(|a| self.conversation.row_for_anchor(a, self.card_visibility)),
                head.and_then(|a| self.conversation.row_for_anchor(a, self.card_visibility)),
            )
        });
        if let Some(selection) = self
            .selection
            .as_mut()
            .filter(|selection| selection.kind == SelectionKind::Conversation)
        {
            selection.anchor.row = mapped_selection
                .and_then(|v| v.0)
                .unwrap_or_else(|| selection.anchor.row.saturating_add(inserted));
            selection.head.row = mapped_selection
                .and_then(|v| v.1)
                .unwrap_or_else(|| selection.head.row.saturating_add(inserted));
        }
        self.conversation_has_more = has_more;
        self.conversation_history_loading = false;
        self.conversation_history_windowed = true;
        self.sync_workbench_rounds();
    }

    pub(super) fn toggle_compaction_at_viewport(&mut self) -> bool {
        let width = conversation_wrap_width(self.conversation_area);
        self.conversation.ensure_rendered(width);
        let Some(anchor) = self.conversation.toggle_compaction_at(
            self.conversation_start,
            self.conversation_start + self.conversation_visible_rows(),
            self.card_visibility,
        ) else {
            return false;
        };
        self.conversation.ensure_rendered(width);
        let total = self.conversation.total_lines(self.card_visibility);
        let start = self.conversation_start.min(anchor);
        self.conversation_scroll_from_bottom = total
            .saturating_sub(self.conversation_visible_rows())
            .saturating_sub(start);
        self.conversation_rows = total;
        true
    }

    pub(super) fn toggle_round_at_viewport(&mut self) -> bool {
        let width = conversation_wrap_width(self.conversation_area);
        self.conversation
            .set_rounds_context(self.conversation_has_more);
        self.conversation.ensure_rendered(width);
        let Some(anchor) = self.conversation.toggle_replay_round_at(
            self.conversation_start,
            self.conversation_start + self.conversation_visible_rows(),
            self.card_visibility,
        ) else {
            return false;
        };
        let relative = anchor.saturating_sub(self.conversation_start);
        self.conversation.ensure_rendered(width);
        let total = self.conversation.total_lines(self.card_visibility);
        let start = anchor.saturating_sub(relative);
        self.conversation_scroll_from_bottom = total
            .saturating_sub(self.conversation_visible_rows())
            .saturating_sub(start);
        self.conversation_rows = total;
        true
    }

    /// 原地展开/折叠指定内容行处的只读探索分组或单张工具卡，并锚定视口行防止跳动（TUI-OC-06）。
    pub(super) fn toggle_tool_or_group_at_row(&mut self, content_row: usize) -> bool {
        let width = conversation_wrap_width(self.conversation_area);
        self.conversation.ensure_rendered(width);
        let Some(anchor_row) = self
            .conversation
            .toggle_tool_or_group_at_row(content_row, self.card_visibility)
        else {
            return false;
        };
        self.reanchor_conversation_after_toggle(anchor_row);
        true
    }

    /// `Alt+O`：切换视口内首个可见探索分组或工具卡并锚定视口行（TUI-OC-06）。
    pub(super) fn toggle_tool_or_group_at_viewport(&mut self) -> bool {
        let width = conversation_wrap_width(self.conversation_area);
        self.conversation.ensure_rendered(width);
        let Some(anchor_row) = self.conversation.toggle_tool_or_group_in_viewport(
            self.conversation_start,
            self.conversation_start + self.conversation_visible_rows(),
            self.card_visibility,
        ) else {
            return false;
        };
        self.reanchor_conversation_after_toggle(anchor_row);
        true
    }

    fn reanchor_conversation_after_toggle(&mut self, anchor_row: usize) {
        let relative = anchor_row.saturating_sub(self.conversation_start);
        let total = self.conversation.total_lines(self.card_visibility);
        let visible = self.conversation_visible_rows();
        let start = anchor_row.saturating_sub(relative);
        self.conversation_scroll_from_bottom = total.saturating_sub(visible).saturating_sub(start);
        self.conversation_rows = total;
    }

    /// 输入框文本的可用宽度：内容区宽减去行首前缀（`❯ ` / 两个空格）。
    /// 换行、光标定位与鼠标选区映射统一使用该宽度。
    pub(super) fn input_text_width(&self) -> usize {
        composer_text_columns(self.input_area.width)
    }

    fn screen_layout(&self, area: Rect) -> super::layout_v2::ScreenLayout {
        let compact = super::layout_v2::effective_compact(self.appearance.compact, area.height);
        let hpad = if compact { 1 } else { 2 };
        let inset = area.inner(Margin::new(hpad, 0));
        let composer_rows = if self.inline_dock_active() && self.shortcuts_help.is_none() {
            self.inline_dock_rows(inset)
        } else {
            self.composer_rows(inset)
        };
        let layout = super::layout_v2::ScreenLayout::compute(super::layout_v2::ScreenParams {
            area,
            user_compact: self.appearance.compact,
            composer_rows: composer_rows as u16,
            turn: self.running,
            suggestions: self.suggestion_rows() as u16,
        });
        debug_assert!(layout.admitted_suggestions <= layout.composer.height.saturating_add(1));
        layout
    }

    pub(super) fn draw(&mut self, frame: &mut Frame) {
        let area = frame.area();
        super::osc8::set_link_root(Some(self.link_root()));
        super::osc8::begin_frame();
        super::draw_pipeline::reset_cursor();
        super::layout_v2::note_frame_rows(area.height);
        let frame_compact =
            super::layout_v2::effective_compact(self.appearance.compact, area.height);
        popup::COMPACT.set(frame_compact);
        let _restore_compact = RestoreCompact(self.appearance.compact);
        self.prepare_frame(frame);
        if self.language_picker.is_some() || self.trust_prompt {
            self.draw_startup_dialog(frame, area);
        } else {
            self.paint_main(frame, area);
        }
        if self.shortcuts_help.is_some() {
            super::draw_pipeline::reset_cursor();
            self.draw_shortcuts_help(frame, area);
        } else if !self.discovery_modal_open() {
            self.paint_link_popover(frame);
        }
        if let Some(popover) = &self.layout.link_popover {
            let occluded = popover.area;
            self.layout
                .table_actions
                .retain(|(rect, _, _)| !occluded.intersects(*rect));
        }
        self.layout.links = super::osc8::visible_links(frame.buffer_mut());
        self.paint_content_hover(frame);
        self.paint_link_preview(frame);
        self.sync_hover_pointer();
    }

    pub(super) fn link_root(&self) -> std::path::PathBuf {
        self.dsh
            .as_ref()
            .map(|dsh| std::path::PathBuf::from(dsh.cwd()))
            .filter(|path| path.is_dir())
            .unwrap_or_else(|| self.project.root().to_path_buf())
    }

    fn draw_startup_dialog(&mut self, frame: &mut Frame, area: Rect) {
        let footer = self.screen_layout(area).shortcuts.intersection(area);
        let dialog_area = Rect::new(
            area.x,
            area.y,
            area.width,
            if footer.height > 0 {
                footer.y.saturating_sub(area.y)
            } else {
                area.height
            },
        );
        if self.language_picker.is_some() {
            self.draw_language(frame, dialog_area);
            self.layout.draw_close(frame);
        } else {
            frame.render_widget(Clear, area);
            self.trust_scroll_max = render_trust_dialog(
                frame,
                dialog_area,
                self.project.root(),
                self.locale,
                self.trust_scroll,
            );
            self.trust_scroll = self.trust_scroll.min(self.trust_scroll_max);
        }
        frame.render_widget(self.shortcut_line(usize::from(footer.width)), footer);
    }

    fn paint_main(&mut self, frame: &mut Frame, area: Rect) {
        self.conversation.set_locale(self.locale);
        self.request_header_branch();
        let tick = self.animation_tick();
        let streaming = self.running.then(|| marker_frame(tick));
        self.conversation.set_stream_marker(streaming);
        self.expire_status();
        let main = self.dock_frame(area);
        let screen = self.screen_layout(main);
        let dock_active = self.inline_dock_active() && self.shortcuts_help.is_none();
        let previous_scrollback = self.conversation_area;
        self.conversation_area = screen.scrollback;
        let paste_preview = self.reserve_paste_preview();
        self.prepare_transcript_layout();
        self.sync_transcript_preferences();
        self.assign_dock_or_input(screen, dock_active);
        if self.shortcuts_help.is_none() {
            self.sync_find_anchor();
        }
        self.draw_header(frame, screen.top);
        self.draw_earlier_cue(frame, screen.top);
        self.draw_conversation(frame, self.conversation_area, previous_scrollback);
        self.paint_paste_preview(frame, paste_preview);
        self.draw_later_cue(frame, screen.gap);
        self.draw_turn_status(frame, screen.turn, tick);
        if !dock_active {
            if self.shortcuts_help.is_none() {
                self.sync_input_scroll(self.input_area);
            }
            self.draw_input(frame, self.input_area);
        }
        self.paint_workbench_dock(frame, screen.top_pad.height, screen.bottom_pad.height);
        if self.shortcuts_help.is_some() {
            return;
        }
        if !dock_active {
            self.draw_command_picker(frame);
            self.draw_file_picker(frame);
        }
        self.draw_conversation_find(frame);
        self.draw_modal_layer(frame, area);
        // Dialog painting updates the current review window before its keys are advertised.
        self.draw_status_bar(frame, screen.shortcuts, tick);
        if !self.discovery_modal_open() {
            self.paint_block_viewer(frame, area);
        }
        self.layout.draw_close(frame);
    }

    fn assign_dock_or_input(&mut self, screen: super::layout_v2::ScreenLayout, dock_active: bool) {
        if dock_active {
            self.p1.dock_area = screen.composer;
            self.input_area = Rect::default();
        } else {
            self.p1.dock_area = Rect::default();
            self.input_area = screen.composer;
        }
    }

    fn prepare_frame(&mut self, frame: &mut Frame) {
        let area = frame.area();
        let palette = theme::current();
        if !palette.is_bandless() {
            frame.render_widget(
                Block::default().style(
                    Style::default()
                        .fg(palette.text_primary)
                        .bg(palette.bg_base),
                ),
                area,
            );
        }
        self.layout.close.set(Rect::default());
        self.layout.workbench_rows = Rect::default();
        self.layout.followups.clear();
        self.layout.folded_users.clear();
        self.layout.table_actions.clear();
        self.layout.earlier.set(Rect::default());
        self.layout.later.set(Rect::default());
        self.layout.context_usage.set(Rect::default());
        self.picker_rows_area = None;
        self.layout.tabs.clear();
        self.layout.hover_rows.borrow_mut().clear();
        if let Some(picker) = self.session_picker.as_mut() {
            picker.locale = self.locale;
        }
        if let Some(picker) = self.picker.as_mut() {
            picker.locale = self.locale;
        }
        if let Some(picker) = self.permission_picker.as_mut() {
            picker.locale = self.locale;
        }
        if let Some(editor) = self.editor.as_mut() {
            editor.locale = self.locale;
        }
    }
    pub(super) fn inline_permission_dock(&self) -> bool {
        self.pending_permission
            .as_ref()
            .is_some_and(|pending| !pending.fullscreen)
    }

    pub(super) fn inline_ask_dock(&self) -> bool {
        self.pending_ask_user
            .as_ref()
            .is_some_and(|pending| pending.plan_review.is_none() && !pending.fullscreen)
    }

    /// 命令面板仅在未被审批、提问或插件弹层遮挡时处于活动焦点，
    /// 保证视觉置顶与按键分派严格一致（P1 · OC-07/09）。
    pub(super) fn command_palette_active(&self) -> bool {
        self.p1.command_palette.is_some()
            && self.pending_permission.is_none()
            && self.pending_ask_user.is_none()
            && self.plugins.dialog.is_none()
    }

    pub(super) fn inline_dock_active(&self) -> bool {
        self.inline_permission_dock() || self.inline_ask_dock()
    }

    fn inline_dock_rows(&self, area: Rect) -> usize {
        let max_budget = (area.height as usize)
            .saturating_sub(10)
            .max(6)
            .min(((area.height as usize) * 45 / 100).max(14));
        let inner = usize::from(popup_block("").inner(area).width).max(1);
        if let Some(pending) = self
            .pending_permission
            .as_ref()
            .filter(|_| self.inline_permission_dock())
        {
            let width = inner.saturating_sub(2).max(1);
            let (arguments, reject) = permission_review_content(pending, width, self.locale);
            let headers = permission_dock_headers(&pending.request, self.locale).len();
            let chrome = permission_chrome_rows(false, arguments.len(), width, self.locale);
            return (headers + chrome + arguments.len() + reject).min(max_budget);
        }
        let Some(pending) = self.pending_ask_user.as_ref() else {
            return 1;
        };
        let (body, _) = build_ask_body_lines(pending, inner, self.locale);
        let footer = wrap_keeping_phrases(
            ask_controls(pending, self.locale, self.dsh_question_can_hide()),
            inner,
        );
        (body.len() + footer.len() + 3 + usize::from(modal_v_pad())).min(max_budget.min(12))
    }

    pub(super) fn composer_rail_rows(&self) -> usize {
        self.session_share_rail().len()
            + if self.attachments.is_empty() {
                0
            } else {
                self.attachments.len() + 1
            }
    }

    pub(super) fn composer_body_rows(&self, area: Rect) -> usize {
        area.height
            .saturating_sub(2)
            .saturating_sub(self.suggestion_rows() as u16)
            .saturating_sub(self.composer_rail_rows() as u16)
            .max(1) as usize
    }

    fn sync_input_scroll(&mut self, area: Rect) {
        let width = composer_text_columns(area.width);
        let total = self.input.line_count(width);
        let body = self.composer_body_rows(area);
        let (cursor_row, _) = self.input.cursor_position(width);
        self.input_scroll = composer_viewport_scroll(total, body, cursor_row, self.input_scroll);
    }

    fn composer_rows(&self, area: Rect) -> usize {
        // The input box grows with the number of wrapped lines, up to
        // eight content rows, Claude Code style. 行首箭头前缀占 2 列，
        // 换行宽度随之收窄。
        let input_width = composer_text_columns(area.width);
        (self.input.line_count(input_width)
            + 2
            + self.composer_rail_rows()
            + self.suggestion_rows())
        .clamp(3, 14)
    }

    fn draw_modal_layer(&mut self, frame: &mut Frame, area: Rect) {
        // 统一模态压暗层（弹窗规范 2026-08-19）：所有弹窗——异步的
        // 权限/ask 与同步的选择器/编辑器——绘制前全屏叠加 DIM，只降
        // 亮度、不清内容；弹窗保持全亮。起因是真实事故：权限框与背景
        // 同亮度被当成背景忽略。不支持 faint 的终端优雅退化为仅剩
        // 边框色对比。压暗必须先于下方弹窗链绘制。
        // 仅居中模态弹窗铺全屏压暗层；底部 Inline Dock 保持上方对话清晰可读可滚动（TUI-OC-07）。
        self.dim_modal_background(frame);

        if let Some(picker) = &self.session_picker {
            let layout = picker.dialog_layout(area);
            self.layout.modal(layout.outer);
            self.picker_rows_area = Some(layout.body);
            picker.draw(frame, layout.outer, &self.layout);
        } else if let Some(picker) = &self.picker {
            let layout = DialogSize::List.layout(area, 0, picker.row_count().max(1), 1);
            self.layout.modal(layout.outer);
            self.picker_rows_area = Some(layout.body);
            picker.draw(frame, layout.outer);
        } else if let Some(editor) = &self.editor {
            let rect = editor.dialog_rect(area);
            self.layout.modal(editor.edit_rect(area).unwrap_or(rect));
            self.picker_rows_area = Some(editor.body_rect(rect));
            editor.draw(frame, rect);
        } else {
            // 运行中也显示光标：输入框此时是 steering 编辑器；加载中
            // 输入被禁用，不显示光标（不暗示可输入）。
            if !self.workbench_has_key_focus()
                && self.input_area.width > 2
                && self.input_area.height > 2
                && self.loading.is_none()
                && self.theme_picker.is_none()
            {
                let (row, column) = self.input.cursor_position(self.input_text_width());
                let body_rows = self.composer_body_rows(self.input_area);
                let visible_row = row
                    .saturating_sub(self.input_scroll)
                    .min(body_rows.saturating_sub(1));
                let attachment_offset = self.composer_rail_rows();
                let cursor_x = self.input_area.x
                    + 1
                    + COMPOSER_PAD
                    + INPUT_MARKER_WIDTH as u16
                    + column as u16;
                let cursor_y = self.input_area.y + 1 + (visible_row + attachment_offset) as u16;
                frame.set_cursor_position((cursor_x, cursor_y));
                super::draw_pipeline::note_cursor(cursor_x, cursor_y);
            }
        }

        if self.workbench_is_modal() {
            self.draw_workbench_in(frame, area, false);
        }
        self.draw_worktree_panel(frame, area);
        self.draw_settings(frame, area);
        self.draw_dsh_settings(frame, area);
        self.draw_dsh_mcp(frame, area);
        self.draw_dsh_jobs(frame, area);
        self.draw_dsh_schedule(frame, area);
        self.draw_dsh_plugin_manager(frame, area);
        self.draw_runtime_dialogs(frame, area);
    }

    fn dim_modal_background(&self, frame: &mut Frame) {
        let has_centered_ask = self
            .pending_ask_user
            .as_ref()
            .is_some_and(|pending| pending.plan_review.is_some() || pending.fullscreen);
        let has_centered_perm = self
            .pending_permission
            .as_ref()
            .is_some_and(|pending| pending.fullscreen);
        if has_centered_ask
            || has_centered_perm
            || self.session_picker.is_some()
            || self.picker.is_some()
            || self.editor.is_some()
            || self.info_dialog.is_some()
            || self.permission_picker.is_some()
            || self.rename_dialog.is_some()
            || self.plugins.dialog.is_some()
            || self.workbench_is_modal()
            || self.theme_picker.is_some()
            || self.command_palette_active()
            || self.worktree_panel.is_some()
            || ((self.settings.is_some()
                || self.dsh_settings_open()
                || self.dsh_mcp_open()
                || self.dsh_jobs_open()
                || self.dsh_schedule_open()
                || self.dsh_plugin_manager_open())
                && self.pending_permission.is_none()
                && self.pending_ask_user.is_none())
        {
            frame.render_widget(
                Block::default().style(Style::default().add_modifier(Modifier::DIM)),
                frame.area(),
            );
        }
    }
    fn draw_runtime_dialogs(&mut self, frame: &mut Frame, area: Rect) {
        self.draw_info_dialog(frame);
        self.draw_theme_picker(frame, area);
        self.draw_plugin_dialog(frame);
        if self.command_palette_active() {
            self.draw_command_palette(frame, area);
        }
        let current = self.current_permission_mode();
        if let Some(picker) = &mut self.permission_picker {
            self.layout.modal(picker.draw(frame, area, current));
        }
        if self.rename_dialog.is_some() {
            self.draw_rename_dialog(frame);
        }
        // 异步提问与审批始终位于最顶层绘制，与 handle_modal_key 的输入优先级严格一致。
        if self.pending_ask_user.is_some() {
            self.draw_ask_dialog(frame);
        }
        if self.dsh_approval_open() {
            self.draw_dsh_approval(frame, area);
        } else if self.pending_permission.is_some() {
            self.draw_permission_dialog(frame);
        }
        if !self.discovery_modal_open() {
            self.find_cursor(frame);
        }
    }

    pub(super) fn discovery_modal_open(&self) -> bool {
        self.pending_approval_or_question() || self.discovery_centered_modal_open()
    }

    fn pending_approval_or_question(&self) -> bool {
        self.dsh_approval_open()
            || self.pending_permission.is_some()
            || self.pending_ask_user.is_some()
    }

    pub(super) fn discovery_centered_modal_open(&self) -> bool {
        (self.pending_approval_or_question() && !self.inline_dock_active())
            || self.worktree_panel.is_some()
            || self.settings.is_some()
            || self.dsh_settings_open()
            || self.dsh_mcp_open()
            || self.dsh_jobs_open()
            || self.dsh_schedule_open()
            || self.dsh_plugin_manager_open()
            || self.theme_picker.is_some()
            || self.session_picker.is_some()
            || self.picker.is_some()
            || self.editor.is_some()
            || self.info_dialog.is_some()
            || self.permission_picker.is_some()
            || self.rename_dialog.is_some()
            || self.plugins.dialog.is_some()
            || self.p1.command_palette.is_some()
    }

    /// /mcp 弹窗内 `r` 刷新：从 Application 重取 MCP 状态并复位滚动
    /// （内容行数可能变化，旧滚动位不再有意义）。Application 缺席
    /// （未确权/已关闭）时保留原视图。
    pub(super) fn refresh_mcp_view(&mut self) {
        if self.native.is_some() {
            self.refresh_native_info();
            return;
        }
        let refreshed = self
            .application
            .as_ref()
            .map(|application| application.mcp_status());
        if let Some(refreshed) = refreshed {
            self.mcp_view = Some(refreshed);
        }
        if let Some(dialog) = self.info_dialog.as_mut() {
            dialog.offset = 0;
        }
    }

    pub(super) fn draw_help_dialog(&mut self, frame: &mut Frame) {
        let lines = help_dialog_lines(
            DialogSize::Detail.inner_width(frame.area()),
            &self.discovery.help_commands,
            self.locale,
            self.dsh.is_some(),
            &self.bindings,
        );
        self.draw_readonly_dialog(frame, "/help", lines, false);
    }

    pub(super) fn draw_mcp_dialog(&mut self, frame: &mut Frame) {
        let view = self.mcp_view.clone().unwrap_or_default();
        let lines = mcp_dialog_lines(
            &view,
            DialogSize::Detail.inner_width(frame.area()),
            self.locale,
        );
        self.draw_readonly_dialog(frame, "/mcp", lines, true);
    }

    pub(super) fn draw_context_dialog(&mut self, frame: &mut Frame) {
        let Some(view) = &self.context_view else {
            return;
        };
        let width = DialogSize::Detail.inner_width(frame.area());
        let lines = context_dialog_lines(view, width, self.locale);
        self.draw_readonly_dialog(frame, "/context", lines, false);
    }

    /// /skill 列表弹窗（SC-2）：每技能一行（名称 · 来源层 · 约束 — 描述）
    /// + 发现诊断节。一次性快照（无 `r` 刷新），骨架同 /help 与 /context。
    pub(super) fn draw_skills_dialog(&mut self, frame: &mut Frame) {
        let area = frame.area();
        let inner_width = DialogSize::Detail.inner_width(area);
        let Some(view) = self.skills_view.as_ref() else {
            return;
        };
        let lines = skills_dialog_lines(view, inner_width, self.locale);
        self.draw_readonly_dialog(frame, "/skill", lines, false);
    }

    pub(super) fn draw_content_dialog(&mut self, frame: &mut Frame) {
        let Some(view) = self.content_view.as_ref() else {
            return;
        };
        if matches!(view, ContentView::Notices) {
            self.draw_notice_dialog(frame);
            return;
        }
        let lines = view.lines(DialogSize::Detail.inner_width(frame.area()), self.locale);
        self.draw_readonly_dialog(frame, view.title(), lines, self.native_info_refreshable());
    }

    fn draw_notice_dialog(&mut self, frame: &mut Frame) {
        let area = frame.area();
        let width = DialogSize::Detail.inner_width(area);
        let total = super::notices::page(width, 0, 1).total;
        let layout = DialogSize::Detail.layout(area, 0, total, 1);
        let (offset, visible) = self.info_viewport(total, layout.body);
        let page = super::notices::page(width, offset, visible);
        let lines = page.lines.into_iter().map(Line::from).collect();
        self.paint_readonly_dialog(frame, "/licenses", layout, lines, offset, false);
    }

    fn draw_info_dialog(&mut self, frame: &mut Frame) {
        let Some(dialog) = &self.info_dialog else {
            return;
        };
        match dialog.kind {
            InfoDialogKind::Help => self.draw_help_dialog(frame),
            InfoDialogKind::Mcp => self.draw_mcp_dialog(frame),
            InfoDialogKind::Context => self.draw_context_dialog(frame),
            InfoDialogKind::Skills => self.draw_skills_dialog(frame),
            InfoDialogKind::Memory
            | InfoDialogKind::Goal
            | InfoDialogKind::SubagentStatus
            | InfoDialogKind::Remote => self.draw_content_dialog(frame),
        }
    }

    fn draw_readonly_dialog(
        &mut self,
        frame: &mut Frame,
        title: &str,
        lines: Vec<Line<'static>>,
        refresh: bool,
    ) {
        let size = DialogSize::Detail;
        let width = size.inner_width(frame.area());
        let lines: Vec<_> = lines
            .into_iter()
            .flat_map(|line| wrap_dialog_line(line, width))
            .collect();
        let layout = size.layout(frame.area(), 0, lines.len(), 1);
        let (offset, visible) = self.info_viewport(lines.len(), layout.body);
        let lines = lines.into_iter().skip(offset).take(visible).collect();
        self.paint_readonly_dialog(frame, title, layout, lines, offset, refresh);
    }

    fn info_viewport(&mut self, len: usize, body: Rect) -> (usize, usize) {
        let visible = usize::from(body.height);
        self.info_page = visible.max(1);
        self.info_scroll_max = len.saturating_sub(self.info_page);
        let offset = self.info_dialog.as_mut().map_or(0, |dialog| {
            dialog.offset = dialog.offset.min(self.info_scroll_max);
            dialog.offset
        });
        (offset, visible)
    }

    fn paint_readonly_dialog(
        &self,
        frame: &mut Frame,
        title: &str,
        layout: DialogSections,
        lines: Vec<Line<'static>>,
        offset: usize,
        refresh: bool,
    ) {
        let key = match (
            self.info_scroll_max > 0,
            offset < self.info_scroll_max,
            refresh,
        ) {
            (true, true, true) => "tui.pgup_pgdn_scroll_more_below_r_refresh_esc_close",
            (true, false, true) => "tui.pgup_pgdn_scroll_end_r_refresh_esc_close",
            (true, true, false) => "tui.pgup_pgdn_scroll_more_below_esc_close",
            (true, false, false) => "tui.pgup_pgdn_scroll_end_esc_close",
            (false, _, true) => "tui.r_refresh_esc_close",
            (false, _, false) => "tui.esc_close",
        };
        self.layout.modal(layout.outer);
        paint_dialog(frame, layout.outer, title, false);
        frame.render_widget(Paragraph::new(lines), layout.body);
        frame.render_widget(
            popup::shortcut_footer(self.locale.text(key).trim()),
            layout.footer,
        );
    }

    /// ask-user 对话框：问题原文 + 选项列表（视口自动跟随当前高亮项）+ 钉底脚注。
    /// 超出高度时支持 PgUp/PgDn 翻阅长题干，或 Ctrl+F 切换居中大框。
    pub(super) fn draw_ask_dialog(&mut self, frame: &mut Frame) {
        if self
            .pending_ask_user
            .as_ref()
            .is_some_and(|pending| pending.plan_review.is_some() && pending.custom.is_none())
        {
            self.draw_plan_review(frame);
            return;
        }
        let dock_area = self.p1.dock_area;
        let locale = self.locale;
        let can_hide = self.dsh_question_can_hide();
        let Some(pending) = self.pending_ask_user.as_mut() else {
            return;
        };
        let area = frame.area();
        let docked = !pending.fullscreen && dock_area.width > 0 && dock_area.height > 0;
        let size = if pending.fullscreen {
            DialogSize::Review
        } else {
            DialogSize::Small
        };
        let inner_width = if docked {
            usize::from(popup_block("").inner(dock_area).width)
        } else {
            size.inner_width(area)
        };
        let (body_lines, focus_range) = build_ask_body_lines(pending, inner_width, locale);
        pending.selected_line = focus_range.map(|(start, _)| start);
        let footer =
            wrap_keeping_phrases(ask_controls(pending, locale, can_hide), inner_width.max(1));
        let layout = if docked {
            dialog_sections(dock_area, 0, body_lines.len(), footer.len())
        } else {
            size.layout(area, 0, body_lines.len(), footer.len())
        };
        let body_visible = usize::from(layout.body.height);
        let max_scroll = body_lines.len().saturating_sub(body_visible);
        pending.max_scroll = max_scroll;
        pending.page_size = body_visible.max(1);
        if pending.follow_selection
            && let Some((sel_start, sel_end)) = focus_range
        {
            pending.scroll = keep_range_in_view(pending.scroll, body_visible, sel_start, sel_end);
        }
        pending.scroll = pending.scroll.min(max_scroll);
        let spans: Vec<_> = body_lines
            .into_iter()
            .skip(pending.scroll)
            .take(body_visible)
            .collect();
        self.layout.modal(layout.outer);
        let title = locale.text("tui.question");
        if docked {
            frame.render_widget(Clear, layout.outer);
            frame.render_widget(popup_block(title), layout.outer);
        } else {
            paint_dialog(frame, layout.outer, title, false);
        }
        frame.render_widget(Paragraph::new(spans), layout.body);
        let footer: Vec<_> = footer
            .iter()
            .map(|line| popup::shortcut_footer(line))
            .collect();
        frame.render_widget(Paragraph::new(footer), layout.footer);
    }

    pub(super) fn draw_permission_dialog(&mut self, frame: &mut Frame) {
        let queue_total = self.permission_queue_len();
        let dock_area = self.p1.dock_area;
        let locale = self.locale;
        let Some(pending) = self.pending_permission.as_mut() else {
            return;
        };
        let area = frame.area();
        let docked = !pending.fullscreen && dock_area.width > 0 && dock_area.height > 0;
        let (argument_width, max_dialog_height) =
            permission_review_dimensions(docked, dock_area, area);
        let title = permission_dialog_title(queue_total, locale);
        let mut lines = if docked {
            permission_dock_headers(&pending.request, locale)
        } else {
            permission_headers(&pending.request, locale)
        };
        let (argument_lines, reject_rows) =
            permission_review_content(pending, argument_width, locale);
        let available = (max_dialog_height as usize).saturating_sub(
            lines.len()
                + permission_chrome_rows(
                    pending.fullscreen,
                    argument_lines.len(),
                    argument_width,
                    locale,
                )
                + reject_rows,
        );
        if available == 0 || argument_width < 8 {
            seal_unreadable_permission(pending, argument_lines.len());
            self.layout.close.set(Rect::default());
            render_compact_permission_warning(frame, area, dock_area, docked, &title, locale);
            return;
        }
        page_permission_arguments(
            pending,
            &mut lines,
            argument_lines,
            argument_width,
            available,
            locale,
        );

        let dialog = if docked {
            dock_area
        } else {
            let height = modal_outer_height(lines.len() as u16, max_dialog_height);
            DialogSize::Review.rect(area, height)
        };
        self.layout.modal(dialog);
        if !docked {
            clear_popup_with_guards(frame, dialog);
        } else {
            frame.render_widget(Clear, dialog);
        }
        let warning = matches!(pending.request.effect, crate::ToolEffect::Destructive);
        frame.render_widget(
            Paragraph::new(lines).block(popup::modal_block(&title, warning)),
            dialog,
        );
    }

    /// /rename 弹框：预填的 InputBuffer + 真实光标（与主输入框同一套
    /// 换行/光标算法，坐标天然一致）。行由 `visual_rows` 预折——不用
    /// Paragraph 的 wrap，保证光标列与显示列可换算。
    pub(super) fn draw_rename_dialog(&self, frame: &mut Frame) {
        let Some(dialog) = &self.rename_dialog else {
            return;
        };
        let area = frame.area();
        let width = DialogSize::Small.inner_width(area).max(1);
        let rows = dialog.buffer.visual_rows(width);
        let footer = wrap_keeping_phrases(self.locale.text("tui.enter_rename_esc_cancel"), width);
        let layout = DialogSize::Small.layout(area, 0, rows.len(), footer.len());
        let visible = usize::from(layout.body.height);
        let (row, column) = dialog.buffer.cursor_position(width);
        let offset = selected_window_start(row, rows.len(), visible);
        self.layout.modal(layout.outer);
        paint_dialog(frame, layout.outer, "/rename", false);
        let lines: Vec<_> = rows
            .into_iter()
            .skip(offset)
            .take(visible)
            .map(Line::from)
            .collect();
        frame.render_widget(Paragraph::new(lines), layout.body);
        let footer: Vec<_> = footer
            .iter()
            .map(|line| popup::shortcut_footer(line))
            .collect();
        frame.render_widget(Paragraph::new(footer), layout.footer);
        if !layout.body.is_empty() {
            let x = layout.body.x + (column as u16).min(layout.body.width - 1);
            let y = layout.body.y + ((row - offset) as u16).min(layout.body.height - 1);
            frame.set_cursor_position((x, y));
            super::draw_pipeline::note_cursor(x, y);
        }
    }

    pub(super) fn draw_header(&self, frame: &mut Frame, area: Rect) {
        // 数据源参数化（§2.1）：standalone 走 config 且保持裸 CLAT；
        // native/dsh 复用绿实心在线、红空心离线的唯一视觉语法。
        let connecting = self.dsh.is_none() && self.dsh_connect.is_some();
        let (prefix, second_line, model, level): (
            Vec<Span<'static>>,
            String,
            String,
            Option<String>,
        ) = if let Some(dsh) = self.dsh.as_ref() {
            let prefix = dsh_header_prefix(dsh);
            (
                prefix,
                display_project_path(std::path::Path::new(dsh.cwd().as_str())),
                dsh.model_label.clone(),
                // 档位段（档位接入 2026-08-23）：宿主 adapter 自有词汇的
                // 展示名（efforts 表解析；无档位 → None 隐藏段）。
                dsh.effort_display(),
            )
        } else if connecting {
            (
                vec![
                    Span::styled("CLAT", theme::style(theme::Role::Bold)),
                    Span::styled(" ○ dsh", theme::style(theme::Role::Error)),
                ],
                display_project_path(self.project.root()),
                "dsh web".to_owned(),
                None,
            )
        } else {
            let (model, level) = if self.model_ready() {
                let name = match self.config.preset.as_deref().and_then(preset_by_id) {
                    // 预设模型的 name 与 model id 重复（仅大小写不同），只展示名称。
                    Some(preset) => preset.name.to_owned(),
                    None => format!("{} · {}", self.config.protocol, self.config.model),
                };
                (name, self.display_thinking_level().map(str::to_owned))
            } else {
                (
                    self.locale.text("tui.not_configured_model").to_owned(),
                    None,
                )
            };
            let prefix = match self.native_online() {
                Some(online) => vec![
                    Span::styled("CLAT", theme::style(theme::Role::Bold)),
                    Span::styled(
                        if online { " ● host" } else { " ○ host" },
                        theme::style(if online {
                            theme::Role::Success
                        } else {
                            theme::Role::Error
                        }),
                    ),
                ],
                None => vec![Span::styled("CLAT", theme::style(theme::Role::Bold))],
            };
            (
                prefix,
                display_project_path(self.project.root()),
                model,
                level,
            )
        };
        let header = HeaderModel {
            model: model.as_str(),
            level: level.as_deref(),
            image_input: self.dsh.is_none()
                && !connecting
                && self.config.capabilities.accepts_image_input(),
        };
        self.draw_top_line(frame, area, prefix, second_line, &header);
    }

    fn draw_conversation(&mut self, frame: &mut Frame, area: Rect, previous: Rect) {
        self.conversation
            .set_rounds_context(self.conversation_has_more);
        self.draw_conversation_body(frame, area, previous);
    }

    fn draw_conversation_body(&mut self, frame: &mut Frame, area: Rect, previous: Rect) {
        let content_area = area;
        // 空会话：LOGO 欢迎页接管会话区（启动 / `/new` / `/clear` 后的
        // 起步画面）。0 行内容与画面一致——无滚动、无选区映射。
        if self.conversation.is_empty() {
            self.conversation_start = 0;
            self.conversation_rows = 0;
            self.conversation_scroll_from_bottom = 0;
            self.pinned_question = None;
            self.layout.block_hits.clear();
            self.layout.scroll_track = None;
            self.layout.copy_button = None;
            self.layout.enlarge_button = None;
            self.layout.body = content_area;
            self.draw_welcome(frame, content_area);
            self.draw_dsh_banner(frame, area);
            return;
        }
        let inner_width = conversation_wrap_width(area);
        let total = self.layout_conversation_for_reading(inner_width, area, previous);
        let visible = content_area.height as usize;
        let (start, track_total) = self.conversation_window(visible, total);
        // 记录视口信息，供鼠标事件把屏幕坐标映射回内容行。
        self.conversation_start = start;
        self.conversation_rows = total;
        // 每帧只克隆视口行（G3：O(viewport) 取代 O(历史) 全量 clone）。
        let mut visible_lines =
            self.conversation
                .rendered_visible_lines(start, visible, self.card_visibility);
        self.decorate_transcript(start, &mut visible_lines);
        self.layout.body = content_area;
        let spans = self
            .conversation
            .viewport_spans(start, visible, self.card_visibility);
        self.paint_viewport(frame, content_area, start, &visible_lines, &spans);
        self.paint_rails(frame, content_area, start);
        if !self.viewer_active() {
            self.paint_scrollbar(frame, content_area, track_total, start);
        } else {
            self.layout.scroll_track = None;
            self.layout.scrollbar_drag = false;
        }
        let pinned = self.draw_navigation(frame, content_area, start);
        self.sync_workbench_active_round(start);
        self.paint_block_chrome(frame, content_area, start, pinned, &spans);
        if !self.discovery_modal_open()
            && !self.workbench_is_modal()
            && self.layout.viewer.is_none()
            && self.discovery.picker.is_none()
            && !self.p1.file_picker.open
            && self.shortcuts_help.is_none()
        {
            self.queue_transcript_links(
                &spans,
                content_area,
                start,
                &visible_lines,
                usize::from(pinned),
            );
        }
        self.layout.body.y += pinned;
        self.layout.body.height -= pinned;
        self.draw_dsh_banner(frame, area);
    }

    fn layout_conversation_for_reading(
        &mut self,
        width: usize,
        area: Rect,
        previous: Rect,
    ) -> usize {
        let reading = self.conversation_scroll_from_bottom > 0
            && self.pinned_question.is_none()
            && self.discovery.find.is_none();
        let old_start = self
            .conversation_rows
            .saturating_sub(usize::from(previous.height))
            .saturating_sub(self.conversation_scroll_from_bottom);
        let width_changed = previous.width != area.width;
        let reflow = width_changed || self.conversation.reflow_pending();
        let anchor = (reading && reflow)
            .then(|| {
                self.conversation
                    .reading_anchor(old_start, self.card_visibility, width_changed)
            })
            .flatten();
        let total = self.conversation.render_viewport(
            width,
            usize::from(area.height),
            reading.then_some(conversation::ViewportReading {
                start: old_start,
                anchor,
            }),
            self.pinned_question,
            self.card_visibility,
        );
        if reading {
            let start = anchor
                .and_then(|anchor| {
                    self.conversation
                        .row_for_reading_anchor(anchor, self.card_visibility)
                })
                .unwrap_or(old_start);
            self.conversation_scroll_from_bottom = total
                .saturating_sub(usize::from(area.height))
                .saturating_sub(start);
        }
        total
    }

    fn queue_transcript_links(
        &mut self,
        spans: &[super::scrollback::BlockSpan],
        area: Rect,
        start: usize,
        lines: &[Line<'static>],
        skip: usize,
    ) {
        let width = conversation_wrap_width(area);
        for span in spans.iter().filter(|span| {
            span.end > start && span.start < start + lines.len() && span.key & 1 == 0
        }) {
            self.conversation
                .queue_block_links(span, start, area, skip, lines);
            self.conversation.collect_table_actions(
                span,
                start,
                area,
                skip,
                &mut self.layout.table_actions,
            );
            if let Some(row) = self.conversation.folded_user_row(span.index)
                && let Some(visible) = (span.start + row)
                    .checked_sub(start)
                    .filter(|&row| row >= skip)
                && let Some(line) = lines.get(visible)
            {
                let rect = Rect::new(
                    area.x,
                    area.y + visible as u16,
                    line.width().min(usize::from(area.width)) as u16,
                    1,
                );
                self.layout.folded_users.push((rect, span.key));
            }
            for (offset, choice) in self
                .conversation
                .followup_row_choices(span.index, width)
                .enumerate()
            {
                let Some(row) = (span.start + 1 + offset)
                    .checked_sub(start)
                    .filter(|&row| row >= skip)
                else {
                    continue;
                };
                if let Some(line) = lines.get(row) {
                    let rect = Rect::new(
                        area.x,
                        area.y + row as u16,
                        line.width().min(usize::from(area.width)) as u16,
                        1,
                    );
                    self.layout.followups.push((rect, span.key, choice));
                }
            }
            if let Some(row) = span.start.checked_sub(start).filter(|r| *r >= skip)
                && let Some(path) = self.conversation.file_target(span.index)
            {
                super::osc8::queue_path(area, row, &lines[row], &self.project.root().join(path));
            }
        }
    }

    fn conversation_window(&mut self, visible: usize, total: usize) -> (usize, usize) {
        let question = self
            .pinned_question
            .and_then(|identity| self.conversation.user_row(identity, self.card_visibility));
        let Some(question) = question else {
            self.pinned_question = None;
            let max_start = total.saturating_sub(visible);
            self.conversation_scroll_from_bottom =
                self.conversation_scroll_from_bottom.min(max_start);
            return (max_start - self.conversation_scroll_from_bottom, total);
        };
        let pad = question.saturating_add(visible).saturating_sub(total);
        let extent = total.saturating_add(pad);
        let max_start = extent.saturating_sub(visible);
        let start = question.min(max_start);
        self.conversation_scroll_from_bottom = max_start - start;
        (start, extent)
    }

    fn paint_viewport(
        &self,
        frame: &mut Frame,
        area: Rect,
        start: usize,
        lines: &[Line<'static>],
        spans: &[super::scrollback::BlockSpan],
    ) {
        let mut offset = 0;
        let mut entries = spans.iter().skip_while(|s| s.end <= start).peekable();
        while offset < lines.len() {
            let row = start + offset;
            let span = entries.peek().copied().filter(|s| s.start <= row);
            let next = span.map_or_else(
                || entries.peek().map_or(start + lines.len(), |s| s.start),
                |s| s.end,
            );
            let end = (next - start).min(lines.len());
            let block = self.conversation.viewport_block(span, &lines[offset..end]);
            let left = area.x.min(2);
            let rect = Rect::new(
                area.x - left,
                area.y + offset as u16,
                area.width + left,
                (end - offset) as u16,
            );
            super::scrollback::paint_block(frame.buffer_mut(), rect, &block, 1);
            if span.is_some() {
                entries.next();
            }
            offset = end;
        }
    }

    fn paint_scrollbar(&mut self, frame: &mut Frame, content: Rect, total: usize, start: usize) {
        let main = self.layout.dock.main_area();
        let area = Rect {
            x: main.right().saturating_sub(1),
            width: u16::from(main.width > 0),
            ..content
        };
        let visible = usize::from(area.height);
        self.layout.scroll_track = Some(chrome::ScrollTrack {
            area,
            total,
            visible,
        });
        let max_start = total.saturating_sub(visible);
        super::subcell_scrollbar::paint_transcript(
            frame.buffer_mut(),
            area,
            total,
            visible,
            start,
            start == max_start,
        );
    }

    fn paint_block_chrome(
        &mut self,
        frame: &mut Frame,
        content: Rect,
        start: usize,
        pinned: u16,
        spans: &[super::scrollback::BlockSpan],
    ) {
        self.layout.block_hits.clear();
        self.layout.copy_button = None;
        self.layout.enlarge_button = None;
        // 避开顶部 Sticky 区域，避免被遮挡块的首行按钮和热区抢占 Sticky 点击。
        let Some((visible, visible_start)) = visible_chrome_window(content, start, pinned) else {
            return;
        };
        for span in spans {
            let Some(clipped) = super::scrollback::clip_block(span, visible, visible_start) else {
                continue;
            };
            let mut hit = clipped.rect;
            let gutter = hit.x.min(2);
            hit.x -= gutter;
            hit.width += gutter;
            self.layout.block_hits.push((span.key, hit));
        }
        let Some(focus_key) = self.layout.block_focus else {
            return;
        };
        let Some(outline_span) = self
            .conversation
            .focused_outline_span(focus_key, self.card_visibility)
        else {
            return;
        };
        let Some(clipped) = super::scrollback::clip_block(&outline_span, visible, visible_start)
        else {
            return;
        };
        let mut hit = clipped.rect;
        let gutter = hit.x.min(2);
        hit.x -= gutter;
        hit.width += gutter;
        // 括号外框始终落在主区边界内并避让最右滚动条列，不压正文也不盖工作区分割线。
        let mut bounds = self.layout.dock.main_area().intersection(frame.area());
        if self.layout.scroll_track.is_some() && bounds.width > 1 {
            bounds.width -= 1;
        }
        let outer = super::scrollback::HorizontalLayout::new(hit, 1)
            .selection_area()
            .intersection(bounds);
        self.paint_focused_block(
            frame,
            &super::scrollback::ClippedBlock {
                rect: outer,
                ..clipped
            },
        );
    }

    fn paint_focused_block(
        &mut self,
        frame: &mut Frame,
        clipped: &super::scrollback::ClippedBlock,
    ) {
        let chrome = super::scrollback::paint(
            frame.buffer_mut(),
            clipped.rect,
            true,
            clipped.crop_top,
            clipped.crop_bottom,
            self.layout.pointer,
        );
        if clipped.crop_top {
            return;
        }
        self.layout.copy_button = Some(chrome.copy);
        self.layout.enlarge_button = chrome.enlarge;
    }

    fn paint_rails(&mut self, frame: &mut Frame, content_area: Rect, start: usize) {
        let visible = content_area.height as usize;
        for (dy, span) in self.conversation.accent_rails(
            start,
            visible,
            self.card_visibility,
            self.animation_tick(),
        ) {
            frame.render_widget(
                span,
                Rect::new(
                    content_area.x.saturating_sub(2),
                    content_area.y + dy as u16,
                    2,
                    1,
                ),
            );
        }
    }

    fn decorate_transcript(&mut self, start: usize, visible_lines: &mut [Line<'static>]) {
        self.highlight_find_match(visible_lines, start);
        // 会话选区按内容行号高亮，滚动后依然正确。
        if let Some((from, to)) = self
            .selection
            .filter(|selection| {
                selection.kind == SelectionKind::Conversation && !selection.is_empty()
            })
            .map(|selection| selection.ordered())
        {
            for (offset, line) in visible_lines.iter_mut().enumerate() {
                let row = start + offset;
                if row < from.row || row > to.row {
                    continue;
                }
                let highlight_from = if row == from.row { from.col } else { 0 };
                let highlight_to = if row == to.row { to.col } else { usize::MAX };
                *line = highlight_line(line, highlight_from, highlight_to);
            }
        }
    }
    /// The blank row under the title. It is not part of the transcript, so the
    /// pinned question can sit on the first content row.
    fn draw_earlier_cue(&self, frame: &mut Frame, header: Rect) {
        if header.height < 2 || !self.earlier_history_pending() {
            return;
        }
        let row = Rect {
            y: header.y + 1,
            height: 1,
            ..header
        };
        self.layout.earlier.set(paint_scroll_cue(
            frame,
            row,
            glyphs::scroll_up_arrow(),
            &self.layout,
        ));
    }

    fn draw_later_cue(&self, frame: &mut Frame, gap: Rect) {
        if self.conversation_scroll_from_bottom == 0 || self.conversation.is_empty() {
            return;
        }
        self.layout.later.set(paint_scroll_cue(
            frame,
            gap,
            glyphs::scroll_down_arrow(),
            &self.layout,
        ));
    }

    /// dsh 断线/重连中/流错误通知条（§2.2）：会话区顶部第一内行，
    /// Error 角色同族样式——渲染层叠加而非会话 item（零新组件红线），
    /// 空会话（欢迎页）路径同样可见。
    fn draw_dsh_banner(&self, frame: &mut Frame, area: Rect) {
        if let Some(banner) = self.dsh.as_ref().and_then(|dsh| dsh.banner.as_ref()) {
            let row = Rect {
                x: area.x + 1,
                y: area.y + 1,
                width: area.width.saturating_sub(2),
                height: 1,
            };
            frame.render_widget(
                Paragraph::new(Span::styled(
                    format!(" ⚠ {} ", banner.render(self.locale)),
                    theme::style(theme::Role::Error),
                )),
                row,
            );
        }
    }

    /// 内容总行数（含分隔空行）；模型内建逐 item 渲染缓存（G3）。
    pub(super) fn conversation_total_lines(&mut self, width: usize) -> usize {
        self.conversation.ensure_rendered(width);
        self.conversation.total_lines(self.card_visibility)
    }

    fn input_block(&self) -> Block<'static> {
        let title = self.suggestion_input_title(self.input_notice());
        let mut block = Block::default().borders(Borders::ALL);
        if !title.spans.is_empty() {
            block = block.title_top(title);
        }
        let metadata = self.input_metadata();
        if self.input.text().contains('\n') && self.input_area.width >= 60 {
            let multiline = Line::from(format!(" {} ", self.locale.text("tui.composer_multiline")))
                .style(theme::chrome_caption(self.composer_caption_focused()));
            if multiline.width() + metadata.width() + 2 <= usize::from(self.input_area.width) {
                block = block.title_bottom(multiline);
            }
        }
        if !metadata.spans.is_empty() {
            block = block.title_bottom(self.composer_edge_caption(metadata));
        }
        self.composer_chrome(block)
    }

    fn input_notice(&self) -> &'static str {
        let local = self.application.as_ref().filter(|_| self.dsh.is_none());
        if local.is_some_and(|app| app.session_is_legacy_read_only()) {
            self.locale.text("tui.conversation_read_only_legacy_update")
        } else if local.is_some_and(|app| app.session_is_read_only()) {
            self.locale.text("tui.conversation_read_only_v4_new")
        } else {
            ""
        }
    }

    fn input_metadata(&self) -> Line<'static> {
        let model = self
            .dsh
            .as_ref()
            .map(|d| d.model_label.as_str())
            .unwrap_or(&self.config.model);
        let effort = if let Some(dsh) = &self.dsh {
            dsh.effort_display()
        } else {
            self.display_thinking_level().map(str::to_owned)
        };
        let mut badges = Vec::new();
        if !model.is_empty() {
            badges.push(Span::styled(
                format!(" {model} "),
                theme::style(theme::Role::ModelAccent),
            ));
        }
        if let Some(level) = effort {
            let prefix = if badges.is_empty() { " " } else { "· " };
            badges.push(Span::styled(
                format!("{prefix}{level} "),
                theme::style(theme::Role::Dim),
            ));
        }
        if let Some(permission) = self.input_permission_badge() {
            let style = permission.style;
            badges.extend(permission.spans.into_iter().map(|mut span| {
                span.style = style.patch(span.style);
                span
            }));
        }
        Line::from(badges)
    }
    fn dsh_full_access_active(&self) -> bool {
        use crate::dsh::commands::{PermissionConfirmation, permission_confirmation};
        matches!(
            self.dsh
                .as_ref()
                .and_then(|dsh| dsh.permission_preset())
                .and_then(permission_confirmation),
            Some(PermissionConfirmation::FullAccess)
        )
    }

    /// Host plan projection for the composer. Pending wins, because the switch
    /// has not reached the next step yet. An inactive settled projection draws nothing.
    pub(in crate::tui) fn dsh_plan_label_key(&self) -> Option<&'static str> {
        let plan = self.dsh_projection("plan")?;
        let pending = plan.get("pending").and_then(serde_json::Value::as_bool) == Some(true);
        let active = plan.get("active").and_then(serde_json::Value::as_bool) == Some(true);
        if pending {
            Some("tui.dsh_plan_pending")
        } else if active {
            Some("web.plan")
        } else {
            None
        }
    }

    fn dsh_composer_badge(&self) -> Option<Line<'static>> {
        let dsh = self.dsh.as_ref()?;
        let mut spans = Vec::new();
        if let Some(key) = self.dsh_plan_label_key() {
            spans.push(Span::styled(
                format!(" {} ", self.locale.text(key)),
                theme::style(theme::Role::PlanBadge),
            ));
        }
        if let Some(preset) = dsh.permission_preset() {
            if !spans.is_empty() {
                spans.push(Span::styled("· ", theme::style(theme::Role::Faint)));
            }
            let style = if self.dsh_full_access_active() {
                theme::style(theme::Role::Warning)
            } else {
                theme::style(theme::Role::Faint)
            };
            let label = dsh_preset_label_localized(preset, self.locale);
            spans.push(Span::styled(format!("{label} "), style));
        }
        (!spans.is_empty()).then(|| Line::from(spans))
    }

    pub(in crate::tui) fn input_permission_badge(&self) -> Option<Line<'static>> {
        if let Some(badge) = self.native_permission_badge() {
            Some(badge)
        } else if self.dsh.is_some() {
            self.dsh_composer_badge()
        } else if let Some(application) = self.application.as_ref() {
            let mode = application.permission_mode();
            let style = if mode == PermissionMode::FullAccess {
                theme::style(theme::Role::Warning)
            } else {
                theme::style(theme::Role::Faint)
            };
            let mut spans = vec![Span::styled(" ", style)];
            if application
                .goal()
                .ok()
                .flatten()
                .is_some_and(|goal| goal.armed)
            {
                spans.push(Span::styled(
                    self.locale.text("web.goal"),
                    theme::style(theme::Role::GoalBadge),
                ));
                spans.push(Span::styled(" · ", theme::style(theme::Role::Faint)));
            }
            if application.plan_mode_active() {
                spans.push(Span::styled(
                    self.locale
                        .text(if application.builtin_available("builtin.plan_mode") {
                            "web.plan"
                        } else {
                            "extension.retained_plan_label"
                        }),
                    theme::style(theme::Role::PlanBadge),
                ));
                spans.push(Span::styled(" · ", theme::style(theme::Role::Faint)));
            }
            let label = self.locale.text(match mode {
                PermissionMode::ReadOnly => "web.read_only",
                PermissionMode::ProjectWrite => "web.project_write",
                PermissionMode::FullAccess => "web.full_access",
            });
            spans.push(Span::styled(format!("{label} "), style));
            Some(Line::from(spans))
        } else {
            None
        }
    }

    pub(super) fn draw_input(&self, frame: &mut Frame, area: Rect) {
        let width = composer_text_columns(area.width);
        let mut lines = self.composer_lines(area, width);
        let preview = self.suggestion_lines(width);
        if !preview.is_empty() {
            let available = area.height.saturating_sub(2) as usize;
            let body = available.saturating_sub(preview.len());
            lines.truncate(body);
            lines.resize(body, Line::from(""));
            lines.extend(preview);
        }
        frame.render_widget(
            Paragraph::new(Text::from(lines)).block(self.input_block()),
            area,
        );
    }

    fn composer_lines(&self, area: Rect, width: usize) -> Vec<Line<'static>> {
        // 输入框与聊天记录的用户消息同款排版：首行 `❯ ` 前缀，续行
        // 两个空格保持等宽左缩进，超 14 行按 `input_scroll` 视口切片。
        let body_rows = self.composer_body_rows(area);
        let selection = self
            .selection
            .filter(|selection| selection.kind == SelectionKind::Input && !selection.is_empty())
            .map(|selection| selection.ordered());
        let text_lines: Vec<Line<'static>> = self
            .input
            .visual_rows(width)
            .into_iter()
            .enumerate()
            .skip(self.input_scroll)
            .take(body_rows)
            .map(|(global_row, row)| {
                let prefix = if global_row == 0 {
                    glyphs::prompt_arrow()
                } else {
                    "  "
                };
                let mut spans = vec![Span::styled(
                    prefix,
                    Style::default()
                        .fg(theme::current().accent_user)
                        .add_modifier(Modifier::BOLD),
                )];
                spans.extend(self.input.styled_row(width, global_row, &row));
                let line = Line::from(spans);
                match selection {
                    Some((from, to)) if global_row >= from.row && global_row <= to.row => {
                        let highlight_from = if global_row == from.row {
                            from.col + INPUT_MARKER_WIDTH
                        } else {
                            0
                        };
                        let highlight_to = if global_row == to.row {
                            to.col.saturating_add(INPUT_MARKER_WIDTH)
                        } else {
                            usize::MAX
                        };
                        highlight_line(&line, highlight_from, highlight_to)
                    }
                    _ => line,
                }
            })
            .collect();
        let mut lines = self.session_share_rail();
        lines.extend(self.attachment_rail());
        lines.extend(text_lines);
        lines
    }

    fn attachment_rail(&self) -> Vec<Line<'static>> {
        self.attachments
            .rail_lines(self.locale)
            .into_iter()
            .map(|row| Line::from(Span::styled(row, theme::style(theme::Role::Faint))))
            .collect()
    }

    fn draw_status_bar(&mut self, frame: &mut Frame, area: Rect, _tick: u64) {
        let segments = if self.dsh.is_some() {
            self.dsh_status_segments()
        } else if self.native.is_some() {
            self.native_status_segments()
        } else {
            status_suffix_segments_localized(
                &self.config,
                &self.balance,
                current_route_usage(&self.usage_routes, &self.config),
                self.last_turn_usage.as_ref(),
                self.locale,
            )
        };
        let left = self.status_left(area.width as usize);
        let budget = usize::from(area.width).saturating_sub(left.width() + 2);
        let suffix = self.context_suffix(&segments, budget, area);
        if suffix.spans.is_empty() {
            frame.render_widget(Paragraph::new(left), area);
            return;
        }
        let suffix_width = suffix.width() as u16;
        let status_width = area.width.saturating_sub(suffix_width + 2);
        let columns = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(status_width), Constraint::Min(0)])
            .split(area);
        frame.render_widget(Paragraph::new(left), columns[0]);
        frame.render_widget(Paragraph::new(suffix).right_aligned(), columns[1]);
    }

    fn status_left(&mut self, width: usize) -> Line<'static> {
        if self.pending_permission.is_none()
            && self.pending_ask_user.is_none()
            && (self.loading.is_some()
                || (self.status_until.is_some() && self.status != self.default_status))
        {
            return Line::from(self.status.clone());
        }
        self.shortcut_line(width)
    }

    pub(super) fn shortcut_context(&self) -> super::shortcuts_bar::ShortcutContext {
        if self.layout.block_focus.is_some() {
            super::shortcuts_bar::ShortcutContext::Block
        } else if self.running {
            super::shortcuts_bar::ShortcutContext::Running
        } else {
            super::shortcuts_bar::ShortcutContext::Composer
        }
    }
}

struct RestoreCompact(bool);

impl Drop for RestoreCompact {
    fn drop(&mut self) {
        popup::COMPACT.set(self.0);
    }
}

fn page_permission_arguments(
    pending: &mut PendingPermission,
    lines: &mut Vec<Line<'static>>,
    argument_lines: Vec<Line<'static>>,
    argument_width: usize,
    available: usize,
    locale: LocaleContext,
) {
    if pending
        .review_width
        .is_some_and(|prev| prev != argument_width)
    {
        pending.argument_scroll = 0;
        pending.reviewed_through = 0;
        pending.reviewed_to_end = false;
    }
    pending.review_width = Some(argument_width);
    pending.argument_page_size = available;
    pending.argument_line_count = argument_lines.len();
    let max_scroll = argument_lines.len().saturating_sub(available);
    pending.argument_scroll = pending.argument_scroll.min(max_scroll);
    let start = pending.argument_scroll;
    let shown = argument_lines.len().saturating_sub(start).min(available);
    lines.extend(argument_lines.into_iter().skip(start).take(shown));
    let end = start + shown;
    pending.reviewed_through = advance_reviewed_through(pending.reviewed_through, start, end);
    pending.reviewed_to_end = pending.reviewed_through >= pending.argument_line_count;
    append_permission_footer(lines, pending, start, end, argument_width, locale);
}

fn seal_unreadable_permission(pending: &mut PendingPermission, argument_count: usize) {
    pending.argument_page_size = 0;
    pending.argument_line_count = argument_count;
    pending.reviewed_through = 0;
    pending.reviewed_to_end = false;
    pending.review_width = None;
}

fn permission_chrome_rows(
    fullscreen: bool,
    argument_count: usize,
    argument_width: usize,
    locale: LocaleContext,
) -> usize {
    let width = permission_hint_width(argument_width);
    let hint_extra =
        permission_hint_rows(fullscreen, argument_count, argument_width, locale).saturating_sub(1);
    let action_extra = permission_action_rows(locale, width).saturating_sub(1);
    5 + hint_extra + action_extra + usize::from(modal_v_pad())
}

fn permission_hint_rows(
    fullscreen: bool,
    argument_count: usize,
    argument_width: usize,
    locale: LocaleContext,
) -> usize {
    let count = argument_count.max(1).to_string();
    let progress = locale.render(
        &UiMessage::new("tui.message_arguments_lines_value_value_of_value_pgup_pgdn_home_end")
            .arg("value1", count.clone())
            .arg("value2", count.clone())
            .arg("value3", count),
    );
    let mode = if fullscreen {
        locale.text("tui.permission_dock_hint")
    } else {
        locale.text("tui.permission_fullscreen_hint")
    };
    wrap_keeping_phrases(
        &format!("{progress} · {mode}"),
        permission_hint_width(argument_width),
    )
    .len()
    .max(1)
}

fn permission_action_rows(locale: LocaleContext, width: usize) -> usize {
    let allow = format!(
        "{} · {}",
        locale.text("tui.enter_y_allow_esc_n_deny"),
        locale.text("tui.permission_reject_reason_hint"),
    );
    let review = format!(
        "{} · {}",
        locale.text("tui.review_through_the_final_line_to_enable_allow_esc_n_deny"),
        locale.text("tui.permission_reject_reason_hint"),
    );
    wrap_keeping_phrases(&allow, width)
        .len()
        .max(wrap_keeping_phrases(&review, width).len())
        .max(1)
}

fn permission_hint_width(argument_width: usize) -> usize {
    argument_width.saturating_add(2).max(1)
}

/// 在 ` · ` 处折行，避免把 `Ctrl+F dock` 这类键位拆到两行。
pub(super) fn wrap_keeping_phrases(text: &str, width: usize) -> Vec<String> {
    if width == 0 || UnicodeWidthStr::width(text) <= width {
        return vec![text.to_owned()];
    }
    let mut rows = Vec::new();
    let mut current = String::new();
    for (index, phrase) in text.split(" · ").enumerate() {
        let piece = if index == 0 {
            phrase.to_owned()
        } else {
            format!(" · {phrase}")
        };
        let piece_width = UnicodeWidthStr::width(piece.as_str());
        if current.is_empty() {
            if piece_width <= width {
                current = piece;
            } else {
                rows.extend(wrap_text(&piece, width));
            }
            continue;
        }
        let joined = UnicodeWidthStr::width(current.as_str()) + piece_width;
        if joined <= width {
            current.push_str(&piece);
            continue;
        }
        rows.push(std::mem::take(&mut current));
        let bare = piece.trim_start_matches(" · ");
        if UnicodeWidthStr::width(bare) <= width {
            current = bare.to_owned();
        } else {
            rows.extend(wrap_text(bare, width));
        }
    }
    if !current.is_empty() {
        rows.push(current);
    }
    if rows.is_empty() {
        vec![text.to_owned()]
    } else {
        rows
    }
}

fn permission_review_dimensions(docked: bool, dock_area: Rect, area: Rect) -> (usize, u16) {
    let target_width = if docked {
        dock_area.width
    } else {
        DialogSize::Review.width(area)
    };
    let argument_width = target_width
        .saturating_sub(2 + 2 * modal_h_pad() + 2)
        .max(1) as usize;
    let max_dialog_height = if docked {
        dock_area.height
    } else {
        DialogSize::Review
            .height_cap(area)
            .min(area.height.saturating_sub(2))
    };
    (argument_width, max_dialog_height)
}

fn permission_review_content(
    pending: &PendingPermission,
    argument_width: usize,
    locale: LocaleContext,
) -> (Vec<Line<'static>>, usize) {
    let argument_lines = permission_argument_lines(&pending.request, argument_width, locale);
    let reject_rows = usize::from(pending.reject_input.is_some()) * 2;
    (argument_lines, reject_rows)
}

fn permission_headers(request: &PermissionRequest, locale: LocaleContext) -> Vec<Line<'static>> {
    let mut lines = vec![
        Line::from(Span::styled(
            locale.text("tui.permission_required"),
            theme::style(theme::Role::Bold),
        )),
        Line::from(""),
        Line::from(
            locale.render(&UiMessage::new("tui.message_tool_value").arg_message(
                "value1",
                clat_core::client_ports::presentation::tool_action(&request.tool),
            )),
        ),
        Line::from(
            locale.render(&UiMessage::new("tui.message_effect_value").arg_message(
                "value1",
                clat_core::client_ports::presentation::tool_effect(request.effect),
            )),
        ),
        Line::from(
            locale.render(
                &UiMessage::new("tui.message_reason_value").arg(
                    "value1",
                    request
                        .reason_presentation()
                        .map_or_else(|| request.reason.clone(), |reason| locale.render(&reason)),
                ),
            ),
        ),
    ];
    // 危险字段摘要：参数的顶层键全部列出，一眼可见隐藏在长
    // JSON 深处的 command/path/url 等目标——批准前不可错过。
    if let Some(keys) = top_level_argument_keys(&request.arguments, locale) {
        lines.push(Line::from(locale.render(
            &UiMessage::new("tui.message_fields_value").arg("keys", (keys).to_string()),
        )));
    }
    lines
}

fn ask_controls(pending: &PendingAskUser, locale: LocaleContext, can_hide: bool) -> &'static str {
    locale.text(
        if can_hide && (pending.custom.is_none() || pending.question.options.is_empty()) {
            if pending.checked.is_some() {
                "tui.dsh_question_hide_multi_controls"
            } else {
                "tui.dsh_question_hide_controls"
            }
        } else if pending.custom.is_some() {
            "tui.enter_send_esc_back_decline"
        } else if pending.checked.is_some() {
            "tui.ask_multi_select_controls"
        } else {
            "tui.select_enter_confirm_c_custom_esc_decline"
        },
    )
}

fn custom_question_option(selected: bool, locale: LocaleContext, width: usize) -> Line<'static> {
    let marker = if selected {
        glyphs::choose("▏ ", "│ ")
    } else {
        "  "
    };
    Line::from(vec![
        Span::styled(
            marker,
            theme::style(if selected {
                theme::Role::Selected
            } else {
                theme::Role::Faint
            }),
        ),
        Span::styled(
            popup::fit_display_width(
                locale.text("tui.type_a_custom_answer"),
                width.saturating_sub(2),
            ),
            theme::style(theme::Role::Italic),
        ),
    ])
    .style(if selected {
        theme::current().selection()
    } else {
        Style::default()
    })
}

fn dsh_header_prefix(dsh: &DshState) -> Vec<Span<'static>> {
    let marker = if dsh.connected {
        " ● dsh"
    } else {
        " ○ dsh"
    };
    let role = if dsh.connected {
        theme::Role::Success
    } else {
        theme::Role::Error
    };
    let mut prefix = vec![
        Span::styled("CLAT", theme::style(theme::Role::Bold)),
        Span::styled(marker, theme::style(role)),
    ];
    // 词汇违规徽标（§2.2，INV-D8 呈现）：标题栏追加 ` ⚠ N`
    //（Warning 角色，与状态栏 steering 徽标同族）。
    if dsh.unknown_events > 0 {
        prefix.push(Span::styled(
            format!(" ⚠ {}", dsh.unknown_events),
            theme::style(theme::Role::Warning),
        ));
    }
    prefix
}

fn permission_dialog_title(queue_total: usize, locale: LocaleContext) -> String {
    let base = locale.text("tui.permission");
    if queue_total > 1 {
        let badge = locale.render(
            &UiMessage::new("tui.permission_queue")
                .arg("current", "1")
                .arg("total", queue_total.to_string()),
        );
        format!("{base} · {badge}")
    } else {
        base.to_owned()
    }
}

/// 底部 Inline Dock 紧凑头部：边框已标明 `Permission`，省去重复标题与空行，
/// 把更多纵向空间留给参数/Diff 审阅区。
fn permission_dock_headers(
    request: &PermissionRequest,
    locale: LocaleContext,
) -> Vec<Line<'static>> {
    let tool = locale.render(&clat_core::client_ports::presentation::tool_action(
        &request.tool,
    ));
    let effect = locale.render(&clat_core::client_ports::presentation::tool_effect(
        request.effect,
    ));
    let mut lines = vec![Line::from(vec![
        Span::styled(tool, theme::style(theme::Role::Bold)),
        Span::styled(format!("  ·  {effect}"), theme::style(theme::Role::Dim)),
    ])];
    if !request.reason.trim().is_empty() {
        lines.push(Line::from(Span::styled(
            request.reason.clone(),
            theme::style(theme::Role::Dim),
        )));
    }
    lines
}

fn permission_argument_lines(
    request: &PermissionRequest,
    argument_width: usize,
    locale: LocaleContext,
) -> Vec<Line<'static>> {
    match tool_argument_lines_localized(&request.tool, &request.arguments, argument_width, locale) {
        Some(preview) => preview,
        None => {
            let pretty = serde_json::to_string_pretty(&request.arguments)
                .unwrap_or_else(|_| "<unavailable>".into());
            let mut json_lines = Vec::new();
            for source_line in pretty.split('\n') {
                for wrapped in wrap_text(source_line, argument_width) {
                    json_lines.push(Line::from(format!("  {wrapped}")));
                }
            }
            json_lines
        }
    }
}

fn render_compact_permission_warning(
    frame: &mut Frame,
    area: Rect,
    dock_area: Rect,
    docked: bool,
    title: &str,
    locale: LocaleContext,
) {
    let compact = vec![
        Line::from(Span::styled(
            locale.text("tui.permission_required"),
            theme::style(theme::Role::Bold),
        )),
        Line::from(locale.text("tui.terminal_is_too_small_to_review_arguments")),
        Line::from(locale.text("tui.maximize_to_continue_esc_n_deny")),
    ];
    let dialog = if docked {
        dock_area
    } else {
        let max_h = DialogSize::Review
            .height_cap(area)
            .min(area.height.saturating_sub(2));
        DialogSize::Review.rect(area, modal_outer_height(compact.len() as u16, max_h))
    };
    if !docked {
        clear_popup_with_guards(frame, dialog);
    } else {
        frame.render_widget(Clear, dialog);
    }
    frame.render_widget(Paragraph::new(compact).block(popup_block(title)), dialog);
}

fn append_permission_footer(
    lines: &mut Vec<Line<'static>>,
    pending: &PendingPermission,
    start: usize,
    end: usize,
    argument_width: usize,
    locale: LocaleContext,
) {
    let mode_hint = if pending.fullscreen {
        locale.text("tui.permission_dock_hint")
    } else {
        locale.text("tui.permission_fullscreen_hint")
    };
    let progress = locale.render(
        &UiMessage::new("tui.message_arguments_lines_value_value_of_value_pgup_pgdn_home_end")
            .arg(
                "value1",
                (start.saturating_add(1).min(pending.argument_line_count)).to_string(),
            )
            .arg("value2", end.to_string())
            .arg("value3", pending.argument_line_count.to_string()),
    );
    let hint = format!("{progress} · {mode_hint}");
    let style = theme::style(theme::Role::Bold);
    let width = permission_hint_width(argument_width);
    for row in wrap_keeping_phrases(&hint, width) {
        lines.push(Line::from(Span::styled(row, style)));
    }
    lines.push(Line::from(""));
    if let Some(buffer) = &pending.reject_input {
        lines.push(Line::from(Span::styled(
            locale.text("tui.permission_reject_reason_prompt"),
            theme::style(theme::Role::Warning),
        )));
        lines.extend(ask_custom_input_lines(buffer, argument_width));
        return;
    }
    let mut actions = if pending.reviewed_to_end {
        locale.text("tui.enter_y_allow_esc_n_deny").to_owned()
    } else {
        locale
            .text("tui.review_through_the_final_line_to_enable_allow_esc_n_deny")
            .to_owned()
    };
    if pending.allow_reject_reason {
        let reject_hint = locale.text("tui.permission_reject_reason_hint");
        actions = format!("{actions} · {reject_hint}");
    }
    let width = permission_hint_width(argument_width);
    for action in actions.split('\n') {
        for row in wrap_keeping_phrases(action, width) {
            lines.push(Line::from(Span::styled(
                row,
                theme::style(theme::Role::Bold),
            )));
        }
    }
}

fn build_ask_body_lines(
    pending: &PendingAskUser,
    inner_width: usize,
    locale: LocaleContext,
) -> (Vec<Line<'static>>, Option<(usize, usize)>) {
    let mut lines: Vec<Line<'static>> = Vec::new();
    for wrapped in wrap_text(&pending.question.question_text(locale), inner_width) {
        lines.push(Line::from(wrapped));
    }
    lines.push(Line::from(""));
    let focus_range = if let Some(buffer) = &pending.custom {
        let start = lines.len();
        lines.extend(ask_custom_input_lines(buffer, inner_width));
        Some((start, lines.len()))
    } else {
        let base = lines.len();
        let (opt_lines, opt_range) = ask::option_lines_with_selection_range(
            &pending.question,
            pending.selection,
            inner_width,
            locale,
            pending.checked.as_ref(),
        );
        lines.extend(opt_lines);
        let mut focus = opt_range.map(|(s, e)| (base + s, base + e));
        if pending.question.allow_custom {
            let custom_start = lines.len();
            let selected = pending.selection == pending.question.options.len();
            lines.push(custom_question_option(selected, locale, inner_width));
            if selected {
                focus = Some((custom_start, lines.len()));
            }
        }
        focus
    };
    (lines, focus_range)
}

fn keep_range_in_view(scroll: usize, visible: usize, start: usize, end: usize) -> usize {
    if start < scroll {
        start
    } else if end > scroll + visible {
        let height = end.saturating_sub(start);
        if height >= visible {
            start
        } else {
            end.saturating_sub(visible)
        }
    } else {
        scroll
    }
}

/// Center one scroll cue on `area`'s first row. The hit is three columns wide,
/// matching the glyph plus a cell of slop on each side, and is empty when the
/// row cannot hold it.
fn paint_scroll_cue(
    frame: &mut Frame,
    area: Rect,
    symbol: &str,
    layout: &chrome::LayoutRects,
) -> Rect {
    if area.width < 3 || area.height == 0 {
        return Rect::default();
    }
    let x = area.x + area.width / 2;
    let y = area.y;
    let hit = Rect::new(x.saturating_sub(1), y, 3, 1);
    let palette = theme::current();
    let hover = layout
        .pointer
        .is_some_and(|point| hit.contains(point.into()));
    frame.render_widget(
        Span::styled(
            symbol,
            Style::default().fg(if hover {
                palette.gray_bright
            } else {
                palette.gray
            }),
        ),
        Rect::new(x, y, 1, 1),
    );
    hit
}

/// 扣除顶部 Sticky 占用的行，返回允许绘制块边框、按钮与热区的可见窗口。
fn visible_chrome_window(content: Rect, start: usize, pinned: u16) -> Option<(Rect, usize)> {
    let height = content.height.saturating_sub(pinned);
    (height > 0).then(|| {
        (
            Rect {
                y: content.y.saturating_add(pinned),
                height,
                ..content
            },
            start.saturating_add(usize::from(pinned)),
        )
    })
}

#[cfg(test)]
mod chrome_sticky_tests {
    use super::*;
    use crate::tui::scrollback::{BlockSpan, clip_block};

    #[test]
    fn sticky_header_crops_covered_block_top_and_hides_completely_covered_block() {
        let content = Rect::new(2, 1, 60, 12);
        let (visible, visible_start) = visible_chrome_window(content, 10, 2).unwrap();
        assert_eq!(visible, Rect::new(2, 3, 60, 10));
        assert_eq!(visible_start, 12);

        // 首行落入 Sticky 区域（10..16）应标记 crop_top=true，从而隐藏并注销按钮热区。
        let partial = BlockSpan {
            index: 0,
            count: 1,
            key: 2,
            start: 10,
            end: 16,
        };
        let clipped = clip_block(&partial, visible, visible_start).unwrap();
        assert!(clipped.crop_top);
        assert_eq!(clipped.rect.y, 3);
        assert_eq!(clipped.rect.height, 4);

        // 完全被 Sticky 遮挡的块（10..12）应直接不可见。
        let hidden = BlockSpan {
            index: 1,
            count: 1,
            key: 4,
            start: 10,
            end: 12,
        };
        assert!(clip_block(&hidden, visible, visible_start).is_none());

        // 紧邻 Sticky 下方的块（12..16）不应被裁顶，按钮正常显示在 y=3。
        let below = BlockSpan {
            index: 2,
            count: 1,
            key: 6,
            start: 12,
            end: 16,
        };
        let shown = clip_block(&below, visible, visible_start).unwrap();
        assert!(!shown.crop_top);
        assert_eq!(shown.rect.y, 3);
    }
}
