//! Keyboard-driven navigation for transcript and project tools.
use super::*;
mod allowance;
mod git;
mod operations;
pub(in crate::tui) mod rewind;
mod shortcuts;
mod subagents;
pub(super) use subagents::{SubagentReply, SubagentRequest};
pub(in crate::tui) mod dsh_account;
mod dsh_changes;
mod dsh_subagents;
mod dsh_usage;
mod dsh_workflow;
pub(super) mod queue_edit;
mod queue_rows;
mod tabs;
mod workflow;

#[derive(Default)]
pub(super) struct Workbench {
    view: View,
    selection: usize,
    offset: std::cell::Cell<usize>,
    rounds: std::sync::Arc<[conversation::RoundSummary]>,
    rounds_pending: bool,
    synced_round_identity: Option<u64>,
    queue: Vec<queue_rows::Row>,
    queue_remove_selected: bool,
    queue_edit: Option<queue_edit::Edit>,
    allowance_request: String,
    allowance_route: String,
    allowance: Option<serde_json::Value>,
    allowance_failed: bool,
    workflow_request: String,
    workflow_session: Option<SessionId>,
    workflow_loading: bool,
    workflow_failed: bool,
    workflow_entries: Vec<workflow::WorkflowEntry>,
    dsh_workflow: Vec<dsh_workflow::Row>,
    git: git::GitState,
    dsh_changes: dsh_changes::State,
    operations: operations::OperationsState,
    rewind: rewind::RewindState,
    subagents: subagents::SubagentState,
    dsh_subagents: dsh_subagents::State,
}

#[cfg(all(test, feature = "runtime-tests"))]
impl Workbench {
    pub(super) fn selected_row(&self) -> usize {
        self.selection
    }
}

#[cfg(all(test, feature = "runtime-tests"))]
mod tests {
    use super::*;
    use crate::tui::snapshot_tests::Harness;

    #[test]
    fn pending_turn_list_never_reopens_or_replaces_another_tab() {
        let mut h = Harness::trusted("workbench-late-rounds", 144, 34);
        h.app.conversation.push_user("historic question".into());
        h.app.conversation.begin_live_round();
        h.app.conversation.finish_live_round();
        h.app.select_workbench_tab(0);
        assert!(h.app.workbench_rounds_pending());
        assert!(h.app.workbench.as_ref().unwrap().rounds.is_empty());
        h.app.select_workbench_tab(1);
        h.app.prepare_workbench_rounds();
        assert_eq!(h.app.workbench.as_ref().unwrap().view, View::Queue);
        h.app.select_workbench_tab(0);
        h.app.dismiss_workbench();
        h.app.prepare_workbench_rounds();
        assert!(h.app.workbench.is_none());
        h.app.select_workbench_tab(0);
        h.app.prepare_workbench_rounds();
        assert_eq!(
            h.app
                .conversation
                .round_summary_preview(&h.app.workbench.as_ref().unwrap().rounds[0])
                .0,
            "historic question"
        );
    }

    #[test]
    fn allowance_uses_only_quota_and_drops_an_old_model_route() {
        let harness = Harness::trusted("workbench-allowance", 80, 24);
        let app = &harness.app;
        let mut view = Workbench {
            allowance_route: app.allowance_route(),
            allowance: Some(serde_json::json!({
                "updated_at": 1_700_000_000_000_u64,
                "items": [
                    {"kind":"money", "value":"12345", "unit":"USD"},
                    {"kind":"quota", "value":"87", "unit":"%", "window_hours":5,
                     "reset_at":1_700_003_600_000_u64}
                ]
            })),
            ..Workbench::default()
        };
        let lines = app
            .allowance_lines(&view, 40)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(lines.contains("87%"));
        assert!(lines.contains("5-hour") || lines.contains("5 小时"));
        assert!(lines.contains(crate::tui::glyphs::choose("█", "#")));
        assert!(!lines.contains("12345"));
        view.allowance_route = "old model".into();
        let stale = app
            .allowance_lines(&view, 40)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!stale.contains("87%"));
    }

    #[test]
    fn prepend_older_history_updates_open_workbench_rounds_preserving_selection() {
        let mut harness = Harness::trusted("workbench-rounds-sync-prepend", 160, 28);
        let later: Vec<crate::session::replay::ReplayEvent> =
            serde_json::from_value(serde_json::json!([
                {"type":"user_message","seq":20,"turn":2,"time_ms":2000,"text":"second question"},
                {"type":"assistant_message","seq":21,"turn":2,"step":1,"time_ms":2500,
                 "text":"second answer","reasoning":"thought","tool_calls":[],
                 "provider":"test","model":"test"},
                {"type":"turn_ended","seq":22,"turn":2,"time_ms":2600,"reason":"completed"},
                {"type":"user_message","seq":30,"turn":3,"time_ms":3000,"text":"third question"},
                {"type":"assistant_message","seq":31,"turn":3,"step":1,"time_ms":3500,
                 "text":"third answer","tool_calls":[],"provider":"test","model":"test"},
                {"type":"turn_ended","seq":32,"turn":3,"time_ms":3600,"reason":"completed"}
            ]))
            .unwrap();
        harness.app.conversation = conversation::ConversationModel::from_replay(&later);
        harness.app.conversation_has_more = true;
        harness.draw_projection();
        harness.key(KeyCode::F(6));
        harness.app.prepare_workbench_rounds();
        harness.key(KeyCode::Down);
        let before_selected = harness.app.workbench.as_ref().unwrap().rounds
            [harness.app.workbench.as_ref().unwrap().selection]
            .identity;
        assert_eq!(harness.app.workbench.as_ref().unwrap().rounds.len(), 2);

        let earlier: Vec<crate::session::replay::ReplayEvent> =
            serde_json::from_value(serde_json::json!([
                {"type":"user_message","seq":10,"turn":1,"time_ms":1000,"text":"first question"},
                {"type":"assistant_message","seq":11,"turn":1,"step":1,"time_ms":1500,
                 "text":"first answer","tool_calls":[],"provider":"test","model":"test"},
                {"type":"turn_ended","seq":12,"turn":1,"time_ms":1600,"reason":"completed"}
            ]))
            .unwrap();
        harness.app.prepend_conversation_page(&earlier, false);

        let view = harness.app.workbench.as_ref().unwrap();
        assert_eq!(view.rounds.len(), 3);
        assert_eq!(view.rounds[view.selection].identity, before_selected);
    }

    #[test]
    fn scrolling_transcript_syncs_workbench_rounds_selection_to_sticky_turn() {
        let mut harness = Harness::trusted("workbench-rounds-sticky-sync", 160, 28);
        harness.app.conversation.set_rounds_context(false);
        for i in 1..=6 {
            harness.app.conversation.push_user(format!("Question {i}"));
            harness.app.conversation.begin_live_round();
            harness
                .app
                .conversation
                .push_assistant_for_test(&format!("Body {i}\n\n").repeat(16));
            harness.app.conversation.finish_live_round();
        }
        harness.draw_projection();
        harness.key(KeyCode::F(6));
        harness.app.prepare_workbench_rounds();
        harness.draw_projection();

        let anchors = harness
            .app
            .conversation
            .turn_anchors(harness.app.card_visibility);
        assert_eq!(anchors.len(), 6);

        let scroll_to_row = |h: &mut Harness, target: usize| {
            let max_start = h
                .app
                .conversation_rows
                .saturating_sub(h.app.conversation_visible_rows());
            h.app.conversation_scroll_from_bottom = max_start.saturating_sub(target);
            h.draw_projection();
        };

        // 滚到第 1 轮贴顶附近：右侧轮次高亮同步到第 1 轮（索引 0）。
        scroll_to_row(&mut harness, anchors[0].row + 4);
        assert_eq!(harness.app.workbench.as_ref().unwrap().selection, 0);

        // 滚到第 4 轮贴顶附近：右侧轮次高亮同步到第 4 轮（索引 3）。
        scroll_to_row(&mut harness, anchors[3].row + 4);
        assert_eq!(harness.app.workbench.as_ref().unwrap().selection, 3);

        // 主区未继续滚动时，在右侧按 ↓ 手动选择第 5 轮，重绘不得弹回第 4 轮。
        harness.key(KeyCode::Down);
        harness.draw_projection();
        assert_eq!(harness.app.workbench.as_ref().unwrap().selection, 4);

        // 再次滚动主区回到第 2 轮：右侧轮次高亮立刻跟随到第 2 轮（索引 1）。
        scroll_to_row(&mut harness, anchors[1].row + 4);
        assert_eq!(harness.app.workbench.as_ref().unwrap().selection, 1);
    }

    #[test]
    fn preserve_round_does_not_expand_folded_round_for_final_answer_reasoning() {
        let events: Vec<crate::session::replay::ReplayEvent> =
            serde_json::from_value(serde_json::json!([
                {"type":"user_message","seq":1,"turn":1,"time_ms":1000,"text":"check bug"},
                {"type":"assistant_message","seq":2,"turn":1,"step":1,"time_ms":1100,
                 "text":"intermediate step","tool_calls":[],"provider":"test","model":"test"},
                {"type":"assistant_message","seq":3,"turn":1,"step":2,"time_ms":1500,
                 "text":"final answer","reasoning":"hidden thinking","tool_calls":[],
                 "provider":"test","model":"test"},
                {"type":"turn_ended","seq":4,"turn":1,"time_ms":1600,"reason":"completed"}
            ]))
            .unwrap();
        let mut model = conversation::ConversationModel::from_replay(&events);
        model.set_rounds_context(false);
        model.ensure_rendered(80);
        // 视口锚点落在最终回答（带 reasoning 但正文可见）时，不应炸开该轮折叠的中间步骤。
        let lines = model.visible_lines(0, 40, 80, conversation::ToolCardVisibility::Collapsed);
        let answer_row = lines
            .iter()
            .position(|line| line.to_string().contains("final answer"))
            .unwrap();
        let (answer_id, _) = model
            .row_anchor(answer_row, conversation::ToolCardVisibility::Collapsed)
            .unwrap();
        assert!(!model.preserve_round_for_identity(answer_id));
        let after = model.visible_lines(0, 40, 80, conversation::ToolCardVisibility::Collapsed);
        assert!(
            after
                .iter()
                .all(|l| !l.to_string().contains("intermediate step"))
        );
        // 全文搜索命中折叠隐藏的中间步骤依然可找到。
        let hits = model.find_body(
            "intermediate",
            80,
            conversation::ToolCardVisibility::Collapsed,
        );
        assert_eq!(hits.len(), 1);
    }

    #[test]
    fn round_jump_resolves_identity_after_the_transcript_layout_changes() {
        let mut harness = Harness::trusted("round-jump-changing-layout", 80, 24);
        let app = &mut harness.app;
        app.conversation_area = Rect::new(0, 0, 80, 12);
        app.conversation.set_rounds_context(false);
        app.conversation.push_user("first".into());
        app.conversation.begin_live_round();
        app.conversation
            .push_assistant_for_test(&"earlier process ".repeat(100));
        app.conversation.push_assistant_for_test("first answer");
        app.conversation.finish_live_round();
        app.conversation.push_user("second".into());
        app.conversation.begin_live_round();
        app.conversation
            .push_assistant_for_test(&"second answer ".repeat(200));
        app.conversation.finish_live_round();
        let width = conversation_wrap_width(app.conversation_area);
        app.conversation.ensure_rendered(width);
        let rounds = app.conversation.round_summaries();
        let identity = rounds[1].identity;
        let old_row = app
            .conversation
            .row_for_anchor((identity, 0), app.card_visibility)
            .unwrap();
        // 视口优先规则（F7 语义）会让全视口 toggle 命中**最新**轮——即
        // round 1 自身，而一轮自身的折展不移动自己的起始锚点。要制造
        // "round 1 之前的布局变化"，把切换范围收窄到只罩 round 0
        // （其起始行到 round 1 起始行之间），展开 round 0 使 round 1 下移。
        let round0_identity = rounds[0].identity;
        app.workbench = Some(Workbench {
            view: View::Rounds,
            selection: 1,
            rounds,
            ..Default::default()
        });
        let round0_row = app
            .conversation
            .row_for_anchor((round0_identity, 0), app.card_visibility)
            .unwrap();
        assert!(
            app.conversation
                .toggle_replay_round_at(round0_row, old_row, app.card_visibility)
                .is_some()
        );
        app.conversation.ensure_rendered(width);
        let new_row = app
            .conversation
            .row_for_anchor((identity, 0), app.card_visibility)
            .unwrap();
        assert!(new_row > old_row);
        let expected = app
            .conversation
            .total_lines(app.card_visibility)
            .saturating_sub(app.conversation_visible_rows())
            .saturating_sub(new_row);
        app.handle_workbench_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.conversation_scroll_from_bottom, expected);
    }

    #[test]
    fn queue_actions_support_arrows_and_require_a_separate_remove_confirmation() {
        let mut harness = Harness::trusted("queue-keyboard", 80, 24);
        let app = &mut harness.app;
        app.workbench =
            Some(Workbench {
                view: View::Queue,
                queue: vec![queue_rows::Row::Pending(serde_json::from_value(serde_json::json!({
                "id":"item","text":"draft","phase":"queued","placement":"next-turn","version":1,
                "prioritized":false,"images":[],"draft":{},
            })).unwrap())],
                ..Default::default()
            });
        app.handle_workbench_key(KeyEvent::from(KeyCode::Enter));
        assert!(matches!(
            app.workbench.as_ref().unwrap().view,
            View::QueueDetail
        ));
        app.handle_workbench_key(KeyEvent::from(KeyCode::Right));
        app.handle_workbench_key(KeyEvent::from(KeyCode::Enter));
        assert!(matches!(
            app.workbench.as_ref().unwrap().view,
            View::QueueDelete
        ));
        app.handle_workbench_key(KeyEvent::from(KeyCode::Esc));
        assert!(matches!(app.workbench.as_ref().unwrap().view, View::Queue));
        assert_eq!(app.workbench.as_ref().unwrap().queue[0].id(), "item");
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum View {
    #[default]
    Rounds,
    Queue,
    QueueDetail,
    QueueDelete,
    Allowance,
    DshUsage,
    DshAccount,
    DshChanges,
    Workflow,
    WorkflowDetail,
    Git,
    Operations,
    Rewind,
    Subagents,
    SubagentDetail,
    SubagentCancel,
}

impl App {
    pub(super) fn click_workbench(&mut self, point: ratatui::layout::Position) {
        if let Some((_, index)) = self
            .layout
            .tabs
            .iter()
            .find(|(rect, _)| rect.contains(point))
        {
            self.select_workbench_tab(*index);
            return;
        }
        let body = self.layout.workbench_rows;
        if !body.contains(point) {
            return;
        }
        let Some(view) = self.workbench.as_mut() else {
            return;
        };
        let visible = usize::from(body.height);
        let clicked = usize::from(point.y - body.y);
        match view.view {
            View::Git => view.git.click_row(visible, clicked),
            View::DshChanges => view.dsh_changes.click_row(visible, clicked),
            View::Operations => view.operations.click_row(visible, clicked),
            _ => {
                let Some(count) = view.list_count() else {
                    return;
                };
                if let Some(index) = clicked_row(view.selection, count, visible, clicked) {
                    view.selection = index;
                }
            }
        }
    }

    pub(super) fn scroll_workbench(&mut self, delta: isize) {
        let Some(view) = self.workbench.as_mut() else {
            return;
        };
        let count = match view.view {
            View::QueueDetail
            | View::WorkflowDetail
            | View::Allowance
            | View::DshUsage
            | View::DshAccount
            | View::SubagentDetail => {
                view.offset
                    .set(view.offset.get().saturating_add_signed(delta));
                return;
            }
            View::Git => return view.git.scroll(delta),
            View::DshChanges => return view.dsh_changes.scroll(delta),
            View::Operations => return view.operations.scroll(delta),
            _ => match view.list_count() {
                Some(count) => count,
                None => return,
            },
        };
        view.selection = scroll_row(view.selection, count, delta);
    }

    pub(super) fn allowance_route(&self) -> String {
        format!(
            "{}\n{}\n{}\n{}",
            self.config.endpoint,
            self.config.model,
            self.config.preset.as_deref().unwrap_or_default(),
            self.config.protocol
        )
    }

    fn open_workbench_allowance(&mut self) {
        let request = uuid::Uuid::new_v4().to_string();
        let route = self.allowance_route();
        let native_context = self.native_plugin_context();
        let view = self.workbench.as_mut().expect("open workbench");
        view.view = View::Allowance;
        view.offset.set(0);
        view.allowance_request.clone_from(&request);
        view.allowance_route.clone_from(&route);
        view.allowance = None;
        view.allowance_failed = false;
        if self.session_id.is_none() {
            view.allowance_failed = true;
            return;
        }
        if let Some((client, epoch, selection)) = native_context {
            let Some(ui) = self.event_sender.clone() else {
                view.allowance_failed = true;
                return;
            };
            thread::spawn(move || {
                let result = client.call("conversation.stats", &serde_json::json!({}));
                let _ = ui.send(UiEvent::Native(native::NativeEvent::Allowance(
                    epoch, selection, request, route, result,
                )));
            });
        } else if self.native.is_some() {
            view.allowance_failed = true;
        } else {
            match self
                .application
                .as_ref()
                .and_then(|app| app.conversation_stats().ok())
            {
                Some(stats) => view.allowance = Some(stats["allowance"].clone()),
                None => view.allowance_failed = true,
            }
        }
    }

    pub(super) fn refresh_workbench_allowance(&mut self) {
        if self.dsh.is_some() {
            return;
        }
        let Some(offset) = self
            .workbench
            .as_ref()
            .filter(|view| matches!(view.view, View::Allowance))
            .map(|view| view.offset.get())
        else {
            return;
        };
        self.open_workbench_allowance();
        if let Some(view) = self.workbench.as_mut() {
            view.offset.set(offset);
        }
    }

    pub(super) fn workbench_allowance_reply(
        &mut self,
        epoch: u64,
        selection: u64,
        request: &str,
        route: &str,
        result: Result<serde_json::Value, String>,
    ) {
        if self.native_selection_identity() != Some((epoch, selection))
            || self.allowance_route() != route
        {
            return;
        }
        let Some(view) = self.workbench.as_mut() else {
            return;
        };
        if !matches!(view.view, View::Allowance) || view.allowance_request != request {
            return;
        }
        match result {
            Ok(stats) => view.allowance = Some(stats["allowance"].clone()),
            Err(_) => view.allowance_failed = true,
        }
    }

    fn workbench_queue_title(&self) -> &'static str {
        self.locale.text(if self.dsh.is_some() {
            "tui.dsh_queue_title"
        } else {
            "tui.workbench_queue"
        })
    }

    fn workbench_queue(&self) -> Vec<queue_rows::Row> {
        if self.dsh.is_some() {
            return self
                .dsh_workbench_pending_inputs()
                .into_iter()
                .map(queue_rows::Row::Dsh)
                .collect();
        }
        self.local_pending_queue()
            .items
            .into_iter()
            .map(queue_rows::Row::Pending)
            .collect()
    }

    pub(super) fn refresh_dsh_workbench_queue(&mut self) {
        let Some(view) = self.workbench.as_ref().filter(|view| view.view.tab() == 1) else {
            return;
        };
        let selected = view
            .queue
            .get(view.selection)
            .map(|item| item.id().to_owned());
        let queue = self.workbench_queue();
        let view = self.workbench.as_mut().expect("queue workbench");
        if let Some(index) = selected.and_then(|id| queue.iter().position(|item| item.id() == id)) {
            view.selection = index;
        } else {
            view.selection = view.selection.min(queue.len().saturating_sub(1));
            view.view = View::Queue;
            view.queue_edit = None;
        }
        view.queue = queue;
    }

    pub(super) fn handle_workbench_key(&mut self, key: KeyEvent) -> bool {
        let toggle = self.bindings.matches(keymap::Action::Workbench, key);
        if !self.workbench_has_key_focus() {
            if toggle {
                self.open_or_focus_workbench();
            }
            return toggle;
        }
        if self.handle_dsh_queue_editor(key) {
            return true;
        }
        if self.handle_dsh_subagent_key(key) {
            return true;
        }
        if self.handle_dsh_account_key(key) {
            return true;
        }
        if self.workbench_tab_key(key) || self.handle_subagents_key(key) {
            return true;
        }
        match self.workbench.as_ref().expect("focused workbench").view {
            View::Git => self.handle_workbench_git_key(key),
            View::DshChanges => self.handle_dsh_changes_key(key),
            View::Operations => self.handle_workbench_operations_key(key),
            View::Rewind => self.handle_rewind_key(key),
            View::QueueDetail | View::QueueDelete => self.workbench_queue_detail_key(key.code),
            View::WorkflowDetail => self.workbench_workflow_detail_key(key.code),
            _ => self.workbench_list_key(key.code, toggle),
        }
        true
    }

    fn workbench_list_key(&mut self, key: KeyCode, toggle: bool) {
        if toggle || key == KeyCode::Esc {
            self.dismiss_workbench();
            return;
        }
        let docked = self.workbench_docked();
        let saved = self.conversation_scroll_from_bottom;
        let view = self.workbench.as_mut().expect("workbench");
        match (view.view, key) {
            (View::Rounds, KeyCode::Enter) => self.jump_to_workbench_round(),
            (View::Queue, KeyCode::Enter) if !view.queue.is_empty() => {
                view.view = View::QueueDetail;
                view.offset.set(0);
                view.queue_remove_selected = false;
            }
            (View::Workflow, KeyCode::Enter) if view.workflow_count() > 0 => {
                if docked {
                    let Some((title, text)) = view.workflow_text(self.locale) else {
                        return;
                    };
                    self.layout.viewer =
                        Some(block_viewer::Viewer::open_titled(title, text, saved));
                } else {
                    view.view = View::WorkflowDetail;
                    view.offset.set(0);
                }
            }
            (View::DshUsage, KeyCode::Char('a' | 'A')) => self.open_dsh_account(),
            (View::DshUsage | View::DshAccount, _) => scroll_workbench_detail(&view.offset, key),
            (View::Allowance, KeyCode::Char('r' | 'R')) => {
                self.refresh_workbench_allowance();
            }
            (_, KeyCode::Up) => self.scroll_workbench(-1),
            (_, KeyCode::Down) => self.scroll_workbench(1),
            _ => {}
        }
    }

    fn jump_to_workbench_round(&mut self) {
        let Some(identity) = self
            .workbench
            .as_ref()
            .and_then(|view| view.rounds.get(view.selection).map(|round| round.identity))
        else {
            return;
        };
        let width = conversation_wrap_width(self.conversation_area);
        let visible = self.conversation_visible_rows();
        self.conversation.ensure_rendered(width);
        let total = self.conversation.total_lines(self.card_visibility);
        if let Some(row) = self
            .conversation
            .row_for_anchor((identity, 0), self.card_visibility)
        {
            self.pinned_question = None;
            self.conversation_scroll_from_bottom =
                total.saturating_sub(visible).saturating_sub(row);
        }
        if self.workbench_docked() {
            self.toggle_dock_focus();
        } else {
            self.dismiss_workbench();
        }
    }

    fn workbench_queue_detail_key(&mut self, key: KeyCode) {
        if matches!(key, KeyCode::Char('e' | 'E')) && self.open_dsh_queue_editor() {
            return;
        }
        if matches!(key, KeyCode::Char('s' | 'S')) && self.promote_selected_dsh_queue_item() {
            return;
        }
        let view = self.workbench.as_mut().expect("workbench");
        match (view.view, key) {
            (_, KeyCode::Esc) => {
                view.view = View::Queue;
                view.offset.set(0);
            }
            (View::QueueDetail, KeyCode::Left) => view.queue_remove_selected = false,
            (View::QueueDetail, KeyCode::Right) => view.queue_remove_selected = true,
            (View::QueueDetail, KeyCode::Enter) if view.queue_remove_selected => {
                view.view = View::QueueDelete;
            }
            (View::QueueDetail, KeyCode::Enter | KeyCode::Char('r' | 'R'))
            | (View::QueueDelete, KeyCode::Enter | KeyCode::Char('y' | 'Y')) => {
                let recall = view.view == View::QueueDetail;
                if let Some(item) = view.queue.get(view.selection).cloned() {
                    if recall && let queue_rows::Row::Pending(item) = item {
                        self.recall_local_queue_item(&item);
                        return;
                    }
                    self.clear_workbench_on_session_boundary();
                    match item {
                        queue_rows::Row::Pending(item) => {
                            self.change_pending_queue_item(&item, "delete", None);
                        }
                        queue_rows::Row::Dsh(item) => {
                            self.select_dsh_pending_input(&item.id, recall)
                        }
                    }
                }
            }
            (View::QueueDetail, KeyCode::Char('d' | 'D')) => view.view = View::QueueDelete,
            (View::QueueDelete, KeyCode::Char('n' | 'N')) => view.view = View::QueueDetail,
            (View::QueueDetail, _) => scroll_workbench_detail(&view.offset, key),
            _ => {}
        }
    }

    fn workbench_workflow_detail_key(&mut self, key: KeyCode) {
        let view = self.workbench.as_mut().expect("workbench");
        if key == KeyCode::Esc {
            view.view = View::Workflow;
            view.offset.set(0);
        } else {
            scroll_workbench_detail(&view.offset, key);
        }
    }

    /// 宽屏停靠态伴读边栏：无框一体化表面、顶部单行四标签 + 选中指示线、底部仅三项高频操作，
    /// 随左右激活焦点明暗联动，肉眼一眼可辨。
    pub(super) fn draw_docked_inspector(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        top_pad: u16,
        bottom_pad: u16,
        hot: bool,
    ) {
        if self.workbench.is_none() {
            return;
        }
        let focused = self.layout.dock.focus == dock::PaneFocus::Dock;
        let layout = self.paint_inspector_surface(frame, area, top_pad, bottom_pad, hot);
        let tabs_width = layout.tabs.width.saturating_sub(
            self.layout.dock.close.width + u16::from(!self.layout.dock.close.is_empty()),
        );
        let tabs_rect = Rect {
            width: tabs_width,
            ..layout.tabs
        };
        self.paint_inspector_tabs(frame, tabs_rect, layout.rule, focused);
        let Some(view) = &self.workbench else { return };
        let (_, mut rows) = self.workbench_rows(view, layout.body);
        if rows.is_empty() {
            rows.push(Line::styled(
                self.locale.text("tui.workbench_empty"),
                theme::style(theme::Role::Dim),
            ));
        }
        self.layout.workbench_rows = layout.body;
        popup::hover_selectable(&mut rows, layout.body, &self.layout);
        if !focused {
            popup::dim_inactive_selection(&mut rows);
        }
        frame.render_widget(Paragraph::new(rows), layout.body);
        if !layout.footer.is_empty() {
            frame.render_widget(
                popup::shortcut_footer_fit(
                    self.locale.text("tui.dock_footer_basic"),
                    usize::from(layout.footer.width),
                    !focused,
                ),
                layout.footer,
            );
        }
    }

    /// 居中模态工作台：伴读四视图在窄屏下展示简洁单行四标签；独立工具（队列/审计/回退/子代理）
    /// 无顶部标签条，专注宽敞内容展示。
    pub(super) fn draw_workbench_in(&mut self, frame: &mut Frame, area: Rect, _docked: bool) {
        let Some(view) = &self.workbench else { return };
        let confirming = matches!(view.view, View::QueueDelete | View::SubagentCancel);
        let subagent_confirmation = view.view == View::SubagentCancel;
        let inspector = view.view.is_inspector_tab();
        let size = if confirming {
            DialogSize::Small
        } else {
            DialogSize::Detail
        };
        let head = if confirming || !inspector { 0 } else { 2 };
        let capacity = size.layout(area, head, usize::MAX, 1).body;
        let (title, mut rows) = self.workbench_rows(view, capacity);
        if rows.is_empty() {
            rows.push(Line::styled(
                self.locale.text("tui.workbench_empty"),
                theme::style(theme::Role::Dim),
            ));
        }
        let layout = size.layout(area, head, rows.len(), 1);
        self.layout.workbench_rows = layout.body;
        self.layout.modal(layout.outer);
        paint_dialog(frame, layout.outer, title, confirming);
        if !layout.head.is_empty() {
            let tabs_rect = Rect::new(layout.head.x, layout.head.y, layout.head.width, 1);
            let rule_rect = if layout.head.height >= 2 {
                Rect::new(layout.head.x, layout.head.y + 1, layout.head.width, 1)
            } else {
                Rect::default()
            };
            self.paint_inspector_tabs(frame, tabs_rect, rule_rect, true);
        }
        popup::hover_selectable(&mut rows, layout.body, &self.layout);
        frame.render_widget(Paragraph::new(rows), layout.body);
        let key = if subagent_confirmation {
            "tui.subagent_confirm_keys"
        } else if confirming {
            "tui.queue_confirm_remove"
        } else if inspector {
            "tui.workbench_tab_footer"
        } else {
            "tui.dock_footer_basic"
        };
        frame.render_widget(
            popup::shortcut_footer_fit(
                self.locale.text(key),
                usize::from(layout.footer.width),
                false,
            ),
            layout.footer,
        );
    }

    fn workbench_rows(&self, view: &Workbench, body: Rect) -> (&'static str, Vec<Line<'static>>) {
        let visible = usize::from(body.height);
        let width = usize::from(body.width).max(1);
        match view.view {
            View::Rounds => (
                self.locale.text("tui.workbench_rounds"),
                self.workbench_round_lines(view, width, visible),
            ),
            View::Queue => {
                let first = view.selection.saturating_add(1).saturating_sub(visible);
                let rows = view
                    .queue
                    .iter()
                    .enumerate()
                    .skip(first)
                    .take(visible)
                    .map(|(index, item)| {
                        popup::selectable_row(
                            &format!(" {}", item.preview(self.locale).replace('\n', " ")),
                            "",
                            index == view.selection,
                        )
                    })
                    .collect();
                (self.workbench_queue_title(), rows)
            }
            View::QueueDetail | View::QueueDelete => (
                self.workbench_queue_title(),
                self.queue_detail_lines(view, width, visible),
            ),
            View::Allowance | View::DshUsage | View::DshAccount => {
                let (key, lines) = match view.view {
                    View::DshUsage => ("tui.dsh_usage_tab", self.dsh_usage_lines()),
                    View::DshAccount => ("tui.dsh_account_title", self.dsh_account_lines()),
                    _ => ("tui.workbench_allowance", self.allowance_lines(view, width)),
                };
                let first = workbench_page_start(&view.offset, lines.len(), visible);
                (
                    self.locale.text(key),
                    lines.into_iter().skip(first).take(visible).collect(),
                )
            }
            View::DshChanges => (
                self.locale.text("tui.dsh_changes_title"),
                view.dsh_changes.lines(self.locale, width, visible),
            ),
            View::Workflow | View::WorkflowDetail => (
                self.locale.text("tui.workbench_workflow"),
                self.workflow_lines(view, width, visible),
            ),
            View::Git => (
                self.locale.text("tui.workbench_git"),
                self.git_lines(view, width, visible),
            ),
            View::Operations => (
                self.locale.text("tui.workbench_operations"),
                self.operations_lines(view, width, visible),
            ),
            View::Rewind => (
                self.locale.text("tui.rewind_title"),
                self.rewind_lines(view, body, visible),
            ),
            View::Subagents | View::SubagentCancel if self.dsh.is_some() => (
                self.locale.text("tui.workbench_subagents"),
                self.dsh_subagent_lines(view, visible),
            ),
            View::Subagents | View::SubagentDetail | View::SubagentCancel => (
                self.locale.text("tui.workbench_subagents"),
                self.subagent_lines(view, width, visible),
            ),
        }
    }

    fn workbench_round_lines(
        &self,
        view: &Workbench,
        width: usize,
        visible: usize,
    ) -> Vec<Line<'static>> {
        if view.rounds_pending {
            return vec![Line::styled(
                self.locale.text("tui.workbench_rounds_loading"),
                theme::current().muted(),
            )];
        }
        let first = view.selection.saturating_add(1).saturating_sub(visible);
        view.rounds
            .iter()
            .enumerate()
            .skip(first)
            .take(visible)
            .map(|(index, round)| {
                let label = round
                    .turn
                    .map(|turn| format!("{turn:>2}"))
                    .unwrap_or_else(|| self.locale.text("tui.workbench_live_turn").to_owned());
                let label = format!(" {label}  ");
                let room = width.saturating_sub(label.width() + 1);
                let (question, _) = self.conversation.round_summary_preview(round);
                let question = truncate_display_width(&question, room);
                popup::selectable_line(
                    vec![
                        Span::styled(label, theme::current().dim()),
                        Span::raw(question),
                    ],
                    index == view.selection,
                )
            })
            .collect()
    }

    fn queue_detail_lines(
        &self,
        view: &Workbench,
        width: usize,
        visible: usize,
    ) -> Vec<Line<'static>> {
        if let Some(edit) = &view.queue_edit {
            return self.queue_editor_lines(edit, width, visible);
        }
        let Some(item) = view.queue.get(view.selection) else {
            return Vec::new();
        };
        let lines = wrap_text(&item.preview(self.locale), width.max(1));
        let room = if matches!(view.view, View::QueueDelete) {
            visible
        } else {
            visible.saturating_sub(2)
        };
        let first = workbench_page_start(&view.offset, lines.len(), room.max(1));
        let mut rows: Vec<_> = lines
            .into_iter()
            .skip(first)
            .take(room)
            .map(Line::from)
            .collect();
        if matches!(view.view, View::QueueDetail) {
            rows.push(Line::from(format!(
                "{} {}    {} {}",
                if view.queue_remove_selected {
                    " "
                } else {
                    "›"
                },
                self.locale.text("tui.queue_action_recall"),
                if view.queue_remove_selected {
                    "›"
                } else {
                    " "
                },
                self.locale.text("tui.queue_action_remove"),
            )));
        }
        if matches!(view.view, View::QueueDetail) {
            let hint = if self.running
                && item.can_steer()
                && matches!(item, queue_rows::Row::Pending(_))
            {
                "tui.host_queue_detail_steer_keys"
            } else if self.running && item.can_steer() {
                "tui.dsh_queue_detail_steer_keys"
            } else if matches!(item, queue_rows::Row::Pending(_)) {
                "tui.host_queue_detail_keys"
            } else if self.dsh.is_some() {
                "tui.dsh_queue_detail_keys"
            } else {
                "tui.queue_detail_keys"
            };
            rows.push(Line::from(self.locale.text(hint)));
        }
        rows
    }
}

fn scroll_workbench_detail(offset: &std::cell::Cell<usize>, key: KeyCode) {
    let delta = match key {
        KeyCode::Up => -1,
        KeyCode::Down => 1,
        KeyCode::PageUp => -10,
        KeyCode::PageDown => 10,
        _ => return,
    };
    offset.set(offset.get().saturating_add_signed(delta));
}

fn scroll_row(selected: usize, count: usize, delta: isize) -> usize {
    selected
        .saturating_add_signed(delta)
        .min(count.saturating_sub(1))
}

fn clicked_row(selected: usize, count: usize, visible: usize, clicked: usize) -> Option<usize> {
    let row = selected.saturating_add(1).saturating_sub(visible) + clicked;
    (row < count).then_some(row)
}

impl Workbench {
    fn list_count(&self) -> Option<usize> {
        match self.view {
            View::Rounds => Some(self.rounds.len()),
            View::Queue => Some(self.queue.len()),
            View::Workflow => Some(self.workflow_count()),
            View::Subagents => Some(self.subagents.len()),
            _ => None,
        }
    }
}

fn workbench_page_start(offset: &std::cell::Cell<usize>, total: usize, visible: usize) -> usize {
    let start = offset.get().min(total.saturating_sub(visible.max(1)));
    offset.set(start);
    start
}
