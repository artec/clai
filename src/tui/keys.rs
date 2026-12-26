mod dialog_keys;
use super::*;

/// 粘贴的图片附件判定（M6，纯函数可测）：**整条**粘贴（trim 后）恰好
/// 是一个存在的图片文件**绝对路径**时返回它（`~` 展开；Windows 盘符
/// 路径同放行）。防误判优先：相对路径、含空白/换行、扩展名不认识、
/// 文件不存在、超过源图上限一律 None——宁可漏判当文本插入，不可把用户
/// 的文字吞成附件。相对路径被排除是刻意的：存在性检查相对进程 cwd
/// 解析，裸文件名（"logo.png"）碰巧同名就会被误判。
pub(super) fn pasted_image_path(text: &str) -> Option<std::path::PathBuf> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    if !trimmed.starts_with('/') && !trimmed.starts_with('~') && !trimmed.contains(":\\") {
        return None; // 只认绝对路径 / ~ 前缀 / Windows 盘符
    }
    let candidate = std::path::PathBuf::from(if let Some(rest) = trimmed.strip_prefix('~') {
        let home = std::env::var("HOME").ok()?;
        if rest.is_empty() {
            home
        } else {
            format!("{home}/{rest}")
        }
    } else {
        trimmed.to_owned()
    });
    crate::media::media_type_for_path(&candidate)?;
    let metadata = std::fs::metadata(&candidate).ok()?;
    if !metadata.is_file() {
        return None;
    }
    if metadata.len() > crate::media::MAX_ATTACHMENT_BYTES {
        return None;
    }
    Some(candidate)
}

/// 判断终端按键事件是否应进入 TUI 分发：
/// - `Press` 一律放行，`Release` 一律忽略；
/// - Kitty 键盘协议（`REPORT_EVENT_TYPES`）下长按发出的 `Repeat` 仅放行
///   导航、翻页与删除类编辑键，避免 `Enter`/`Space`/`Esc`/确认键长按误触发。
fn accepts_key_event(key: &KeyEvent) -> bool {
    match key.kind {
        KeyEventKind::Press => true,
        KeyEventKind::Repeat => matches!(
            key.code,
            KeyCode::Up
                | KeyCode::Down
                | KeyCode::Left
                | KeyCode::Right
                | KeyCode::PageUp
                | KeyCode::PageDown
                | KeyCode::Home
                | KeyCode::End
                | KeyCode::Backspace
                | KeyCode::Delete
        ),
        KeyEventKind::Release => false,
    }
}

/// 主输入框与 `ask_user` 共用的编辑按键分发（TUI-OC-04）：行首尾、词级移动/删除、
/// 行首/行尾删除及撤销/重做。返回 `true` 表示按键已消费。
pub(super) fn apply_buffer_edit_key(buffer: &mut InputBuffer, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    match key.code {
        KeyCode::Backspace if alt => buffer.delete_word_back(),
        KeyCode::Backspace if !ctrl => buffer.backspace(),
        KeyCode::Delete if !ctrl && !alt => buffer.delete(),
        KeyCode::Left if alt || ctrl => buffer.move_word_left(),
        KeyCode::Right if alt || ctrl => buffer.move_word_right(),
        KeyCode::Left => buffer.left(),
        KeyCode::Right => buffer.right(),
        KeyCode::Home if ctrl => buffer.home(),
        KeyCode::Home => buffer.line_start(),
        KeyCode::End if ctrl => buffer.end(),
        KeyCode::End => buffer.line_end(),
        KeyCode::Char('a' | 'A') if ctrl && !alt => buffer.line_start(),
        KeyCode::Char('e' | 'E') if ctrl && !alt => buffer.line_end(),
        KeyCode::Char('b' | 'B') if alt && !ctrl => buffer.move_word_left(),
        KeyCode::Char('f' | 'F') if alt && !ctrl => buffer.move_word_right(),
        KeyCode::Char('w' | 'W') if ctrl && !alt => buffer.delete_word_back(),
        KeyCode::Char('u' | 'U') if ctrl && !alt => buffer.delete_to_line_start(),
        KeyCode::Char('k' | 'K') if ctrl && !alt => buffer.delete_to_line_end(),
        KeyCode::Char('z' | 'Z') if (ctrl || alt) && shift => {
            buffer.redo();
        }
        KeyCode::Char('z' | 'Z') if ctrl && !alt && !shift => {
            buffer.undo();
        }
        _ => return false,
    }
    true
}

impl App {
    pub(super) fn handle_ui_event(&mut self, event: UiEvent) {
        let identity = (self.session_id.clone(), self.native_selection_identity());
        let was_running = self.running;
        match event {
            UiEvent::RewindCheck {
                request,
                session,
                identity,
                result,
            } => self.rewind_checked(&request, &session, identity, result),
            UiEvent::RewindSend {
                request,
                session,
                identity,
                result,
            } => self.rewind_sent(&request, &session, identity, result),
            UiEvent::OperationsRead {
                request,
                identity,
                session,
                project,
                result,
            } => self.workbench_operations_reply(&request, identity, session, &project, result),
            UiEvent::GitRead {
                request,
                identity,
                session,
                project,
                result,
            } => self.workbench_git_reply(&request, identity, session, &project, result),
            UiEvent::Worktree(token, result) => self.on_worktree_reply(token, result),
            UiEvent::Appearance(mode) => {
                theme::set_detected_mode(mode);
                if self.theme_picker.is_none()
                    && !self.settings_palette_preview()
                    && self.appearance.preference == theme::ThemePreference::Auto
                {
                    self.preview_mode(self.appearance.resolve(self.appearance.preference));
                }
            }
            UiEvent::Terminal(event) => self.handle_terminal_event(event),
            UiEvent::HeaderBranch(project, branch) => {
                // 会话工作目录可以不同于启动 clat 的项目根。只接受仍对应当前顶栏的结果。
                if self.layout.branch_project.as_ref() == Some(&project) {
                    self.layout.branch = branch;
                }
            }
            UiEvent::Worker(message) => self.handle_worker_message(message),
            UiEvent::Dsh(event) => self.handle_dsh_event(event),
            UiEvent::Application(event) => self.handle_application_event(event),
            UiEvent::Native(event) => self.handle_native_event(event),
            UiEvent::UpdateNotice(version) => self.update_version = version,
            UiEvent::FileSearchLoaded { seq, result } => {
                self.apply_file_search_results(seq, result)
            }
            UiEvent::Followups {
                epoch,
                session,
                native_identity,
                reply,
            } => self.accept_followups(epoch, session, native_identity, reply),
        }
        let changed = identity != (self.session_id.clone(), self.native_selection_identity());
        if changed {
            self.preserve_rewind_draft();
            self.clear_workbench_on_session_boundary();
        } else if was_running && !self.running {
            self.schedule_final_subagent_refresh();
        }
        if changed || self.running || self.should_quit {
            self.suggestions.invalidate();
            if self.running || self.should_quit || self.followup_owner != self.session_id {
                self.clear_followups();
            }
        }
        self.invalidate_edited_suggestion();
    }

    fn handle_application_event(&mut self, event: ApplicationEvent) {
        match event {
            ApplicationEvent::BackgroundJobChanged { job } => {
                if job.finished_at.is_some() {
                    self.flash_message(UiMessage::new("job.finished").arg("id", job.id));
                }
            }
            ApplicationEvent::ModelsUpdated => self.refresh_model_settings(),
            ApplicationEvent::MonitorUpdated(value) => {
                self.balance = value;
                self.refresh_workbench_allowance();
            }
            ApplicationEvent::CompactionRecorded {
                session,
                seq,
                summary,
                disclosure,
            } => {
                if self.session_id.as_ref() == Some(&session) {
                    self.conversation
                        .record_compaction(seq, summary, disclosure);
                }
            }
            ApplicationEvent::CompactionUpdated(status) => self.handle_compaction_status(status),
            // A4-1（W1-21）：MCP/WASM 启动失败一次性响亮提示（详情 /mcp）。
            ApplicationEvent::McpStartupNotice { failures } => {
                self.flash_message(
                    UiMessage::new("tui.mcp_registration_issues").arg("count", failures),
                );
            }
            ApplicationEvent::LanguageIntelligenceNotice { message } => {
                self.flash_status(message);
            }
            // N2：自动命名/改名落盘成功——右标题即时更新，无需重拉快照。
            ApplicationEvent::ConversationSummaryUpdated { .. } => {}
            ApplicationEvent::TitleUpdated { title } => {
                self.session_title = Some(title);
            }
            ApplicationEvent::ProcessFinished {
                session_id,
                exit_code,
                signal,
                timed_out,
                cancelled,
                terminated,
            } => self.handle_process_finished(
                session_id, exit_code, signal, timed_out, cancelled, terminated,
            ),
            // VP-1：custom 视觉探针判定——状态栏一行摘要（覆盖位已在
            // core 侧落盘，TUI 不触碰持久化）。
            ApplicationEvent::VisionProbeNotice { report } => {
                self.flash_message(report.status_presentation());
            }
            ApplicationEvent::SteerReception(event) => {
                if self
                    .session_id
                    .as_ref()
                    .is_some_and(|id| id.as_str() == event.session_id)
                {
                    self.conversation.apply_steer_reception(&event);
                }
            }
        }
    }

    fn handle_process_finished(
        &mut self,
        session_id: u64,
        exit_code: Option<i32>,
        signal: Option<String>,
        timed_out: bool,
        cancelled: bool,
        terminated: bool,
    ) {
        let state = if timed_out {
            UiMessage::new("web.timed_out")
        } else if cancelled {
            UiMessage::new("tui.process_cancelled")
        } else if terminated {
            UiMessage::new("tui.process_terminated")
        } else if let Some(signal) = signal {
            UiMessage::new("tui.process_signal").arg("signal", signal)
        } else {
            exit_code.map_or_else(
                || UiMessage::new("tui.process_finished"),
                |code| UiMessage::new("tui.process_exit").arg("code", code),
            )
        };
        self.flash_message(
            UiMessage::new("tui.process_finished_status")
                .arg("id", session_id)
                .arg_message("state", state),
        );
        self.notify_completion();
    }

    fn handle_compaction_status(&mut self, status: CompactionStatus) {
        match status {
            CompactionStatus::Started => {
                self.flash_message(UiMessage::new("tui.compacting_progress"))
            }
            CompactionStatus::Finished { note, succeeded } => {
                self.flash_status(note);
                if succeeded {
                    self.last_turn_usage = None;
                }
            }
        }
    }

    fn refresh_model_settings(&mut self) {
        if let Some(application) = &self.application
            && let Ok((config, credentials)) = application.model_state()
        {
            self.config = config;
            self.credentials = credentials;
        }
        if self.followup_owner.is_some()
            && self.application.as_ref().is_some_and(|app| {
                !matches!(app.followup_snapshot().status.as_str(), "ready" | "pending")
            })
        {
            self.clear_followups();
        }
        self.flash_message(UiMessage::new("tui.model_updated"));
    }

    /// 处理一条终端事件：按键/粘贴/鼠标。
    ///
    /// 项目确权门拦截**一切**终端事件：只有按键转给 handle_key（其
    /// 中的确权分支只认 Enter/y 与 Esc/n）。鼠标滚动、拖拽选区、粘贴
    /// 全部吞掉——否则确权框后面还能滚动会话、往输入框粘贴内容，
    /// 甚至选区高亮会盖住对话框边框，看起来像边框被切掉。
    fn handle_terminal_event(&mut self, event: Event) {
        if matches!(event, Event::FocusGained | Event::FocusLost) {
            self.update_terminal_focus(matches!(event, Event::FocusGained));
            return;
        }
        if self.shortcuts_help.is_some() {
            match event {
                Event::Key(key) if accepts_key_event(&key) => {
                    self.handle_shortcuts_help_key(key);
                }
                Event::Paste(text) => self.paste_shortcuts_help(&text),
                Event::Mouse(mouse) => self.handle_shortcuts_help_mouse(mouse),
                _ => {}
            }
            return;
        }
        if self.trust_prompt {
            if let Event::Key(key) = event
                && key.kind == KeyEventKind::Press
            {
                self.handle_key(key);
            }
            return;
        }
        // 会话加载门（2026-08-19）：后台挂载完成前禁止一切交互——无
        // 会话可提交、无可滚内容、无可粘贴目标；唯一出口是退出键。
        if self.loading.is_some() {
            if let Event::Key(key) = event
                && key.kind == KeyEventKind::Press
                && key.modifiers.contains(KeyModifiers::CONTROL)
                && matches!(key.code, KeyCode::Char('c' | 'C'))
            {
                self.should_quit = true;
            }
            return;
        }
        // Image admission owns the application on a bounded worker. Keep the
        // terminal responsive (draws continue) but do not let commands,
        // session switches, or a second submission observe the temporary
        // handoff. Ctrl+C defers exit only until the worker returns the sole
        // application owner, so normal close/join still runs.
        if self.run_start_pending {
            if let Event::Key(key) = event
                && key.kind == KeyEventKind::Press
                && key.modifiers.contains(KeyModifiers::CONTROL)
                && matches!(key.code, KeyCode::Char('c' | 'C'))
            {
                self.quit_after_run_start = true;
                self.flash_message(UiMessage::new("tui.finishing_attachment_admission"));
            }
            return;
        }
        self.dispatch_terminal_input(event);
    }

    fn update_terminal_focus(&mut self, focused: bool) {
        self.focused = Some(focused);
        if let Some(reporter) = self.native.as_ref().and_then(|n| n.focus_reporter.as_ref()) {
            reporter.set(focused);
        }
        if focused {
            self.refresh_shared_settings();
        } else {
            self.layout.pointer = None;
            self.layout.paste_click = None;
            self.layout.pressed_content = None;
            self.reset_dock_gesture();
        }
    }

    fn dispatch_terminal_input(&mut self, event: Event) {
        match event {
            Event::Key(key) if accepts_key_event(&key) => self.handle_key(key),
            Event::Mouse(_) | Event::Paste(_) if self.dsh_approval_open() => {}
            Event::Mouse(mouse) if self.dsh_jobs_mouse(mouse) => {}
            Event::Mouse(mouse) if self.dsh_schedule_mouse(mouse) => {}
            Event::Mouse(mouse) if self.dsh_plugin_manager_mouse(mouse) => {}
            Event::Mouse(mouse) if self.dsh_mcp_mouse(mouse) => {}
            Event::Mouse(mouse) if self.dsh_settings_mouse(mouse) => {}
            Event::Mouse(mouse) if self.settings_mouse(mouse) => {}
            Event::Mouse(mouse) if self.worktree_mouse(mouse) => {}
            Event::Mouse(mouse) if self.chrome_mouse(mouse) => {}
            Event::Paste(text)
                if self.dsh_plugin_manager_open()
                    && self.pending_permission.is_none()
                    && self.pending_ask_user.is_none() =>
            {
                self.paste_dsh_plugin_manager(&text);
            }
            Event::Paste(text)
                if self.dsh_schedule_open()
                    && self.pending_permission.is_none()
                    && self.pending_ask_user.is_none() =>
            {
                self.paste_dsh_schedule(&text);
            }
            Event::Paste(_)
                if self.dsh_jobs_open()
                    && self.pending_permission.is_none()
                    && self.pending_ask_user.is_none() => {}
            Event::Paste(text)
                if self.dsh_mcp_open()
                    && self.pending_permission.is_none()
                    && self.pending_ask_user.is_none() =>
            {
                self.paste_dsh_mcp(&text);
            }
            Event::Paste(text)
                if self.dsh_settings_open()
                    && self.pending_permission.is_none()
                    && self.pending_ask_user.is_none() =>
            {
                self.paste_dsh_settings(&text);
            }
            Event::Paste(text)
                if self.settings.is_some()
                    && self.pending_permission.is_none()
                    && self.pending_ask_user.is_none() =>
            {
                self.paste_settings(&text);
            }
            Event::Paste(text)
                if self.worktree_panel.is_some()
                    && self.pending_permission.is_none()
                    && self.pending_ask_user.is_none() =>
            {
                self.paste_worktree(&text);
            }
            Event::Paste(_) if self.theme_picker.is_some() || self.layout.viewer.is_some() => {}
            Event::Paste(text) => self.handle_paste(&text),
            // 帮助弹窗模态期间吞掉鼠标：后面无可选内容，避免选区高亮
            // 盖住对话框边框（同确权门的做法）。
            Event::Mouse(mouse)
                if self.info_dialog.is_none()
                    && self.plugins.dialog.is_none()
                    && (!self.workbench_is_modal() || self.viewer_active())
                    && !self.command_palette_active() =>
            {
                self.handle_mouse(mouse)
            }
            _ => {}
        }
    }

    /// 最近一次必须重绘的时刻：状态栏瞬时提示到期、思考动画换帧。
    /// None 表示可以无限挂起等待下一条消息。
    pub(super) fn next_repaint_deadline(&self) -> Option<Instant> {
        let now = Instant::now();
        // 到期后仍须唤醒一次，防止截止时刻落在绘制与等待之间。
        let workbench = self.workbench_rounds_pending().then_some(now);
        let reflow = self
            .conversation
            .reflow_pending()
            .then(|| now + Duration::from_millis(16));
        let mut deadline = [
            self.status_until,
            self.subagent_repaint_deadline(),
            self.layout.smooth_scroll.next_deadline(now),
            workbench,
            reflow,
        ]
        .into_iter()
        .flatten()
        .min();
        if let Some(at) = self.acp_deadline() {
            deadline = Some(deadline.map_or(at, |current| current.min(at)));
        }
        if let Some(at) = self.plugin_repaint_deadline() {
            deadline = Some(deadline.map_or(at, |current| current.min(at)));
        }
        if self.welcome_animating() {
            let at = now + Duration::from_millis(84);
            deadline = Some(deadline.map_or(at, |d| d.min(at)));
        }
        if !self.appearance.reduce_motion
            && (self.phases.phase.is_some() || self.running)
            && theme::level() != theme::ColorLevel::None
        {
            let frame = now + SPINNER_FRAME;
            deadline = Some(deadline.map_or(frame, |current| current.min(frame)));
        }
        if self.conversation.live_clock_running()
            || (self.appearance.reduce_motion && (self.running || self.phases.phase.is_some()))
        {
            let clock = now + Duration::from_secs(1);
            deadline = Some(deadline.map_or(clock, |current| current.min(clock)));
        }
        // 加载中每帧轮询后台挂载：没有这条 deadline，空闲时主循环会
        // 无限挂起在 recv 上，交接永远不被发现。
        if self.loading.is_some() {
            let poll = now + Duration::from_millis(50);
            deadline = Some(deadline.map_or(poll, |current| current.min(poll)));
        }
        if self.run_start_pending {
            let poll = now + Duration::from_millis(80);
            deadline = Some(deadline.map_or(poll, |current| current.min(poll)));
        }
        // dsh 断线自动重连（§0-2）：到点必须唤醒，否则无事件时主循环
        // 无限挂起、重连任务永不发出。
        if let Some(dsh) = &self.dsh
            && let Some(at) = dsh.reconnect_deadline()
        {
            deadline = Some(deadline.map_or(at, |current| current.min(at)));
        }
        deadline
    }

    pub(super) fn handle_terminal_escape(&mut self) {
        self.handle_key(KeyEvent::from(KeyCode::Esc));
    }

    fn handle_key(&mut self, key: KeyEvent) {
        self.finish_shortcut_help_intro();
        if self.handle_shortcuts_help_key(key) {
            return;
        }
        if self.language_key(key) {
            return;
        }
        if self.handle_link_popover_key(key) {
            return;
        }
        if self.viewer_active() && self.viewer_key(key) {
            return;
        }
        // Preserve priority: global presentation/copy-exit, trust, selection,
        // modal dialogs, then composer. Bracketed paste stays a separate event.
        if self.handle_global_key(key)
            || self.handle_trust_key(key)
            || self.handle_worktree_key(key)
            || self.handle_copy_cut_key(key)
            || self.handle_modal_key(key)
        {
            return;
        }
        if self.handle_dock_key(key)
            || (self.workbench_has_key_focus() && self.handle_workbench_key(key))
            || self.handle_conversation_find_key(key)
            || self.handle_command_picker_key(key)
            || self.handle_file_picker_key(key)
            || self.handle_workbench_key(key)
        {
            return;
        }
        if self.handle_followups_key(key) {
            return;
        }
        if self.handle_upgrade_key(key) {
            return;
        }
        if self.handle_block_chrome_key(key) {
            return;
        }
        if self.bindings.matches(keymap::Action::Round, key) && self.toggle_round_at_viewport() {
            return;
        }
        if self.bindings.matches(keymap::Action::Compaction, key)
            && self.toggle_compaction_at_viewport()
        {
            return;
        }
        let opens = key.code == KeyCode::Char('/')
            && self.input.text().is_empty()
            && !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        self.handle_composer_key(key);
        if opens {
            self.open_command_picker();
        }
        self.update_command_query();
        self.update_file_picker();
    }

    fn handle_global_key(&mut self, key: KeyEvent) -> bool {
        // Ctrl+O：工具卡三态循环（collapsed → expanded → hidden），任何
        // 时刻可用——纯呈现状态，不持久化（G5）。
        if self.bindings.matches(keymap::Action::ToolCards, key) {
            self.card_visibility = self.card_visibility.next();
            self.flash_message(self.card_visibility.presentation());
            return true;
        }
        // Alt+O：原地展开/折叠视口内首个只读探索分组或单张工具卡；
        // 当整个轮次已折叠隐藏内部工具时，回落切换当前可见轮次的展开/收起。
        if self.bindings.matches(keymap::Action::ToolAtViewport, key) {
            return self.toggle_tool_or_group_at_viewport() || self.toggle_round_at_viewport();
        }
        // Ctrl+P：打开/关闭全局模糊 Command Palette（仅在无其他模态弹窗阻塞时打开，TUI-OC-09）。
        if self.bindings.matches(keymap::Action::Palette, key) {
            if self.command_palette_active() {
                self.p1.command_palette = None;
                return true;
            }
            if !self.discovery_modal_open() && !self.workbench_is_modal() && self.loading.is_none()
            {
                self.discovery.picker = None;
                self.open_command_palette();
                return true;
            }
        }
        // Ctrl+C：**有选区时优先复制**。原因：Cmd+C 被终端自身截留
        //（鼠标上报模式又禁用了终端原生拖选，终端复制的是空选区），
        // 而多数终端把 Ctrl+Shift+C 编码成 ^C——Ctrl+C 是选区复制唯一
        // 可靠到达的键。无选区（或复制无内容可复制）才走退出。
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'))
        {
            if self
                .selection
                .as_ref()
                .is_some_and(|selection| !selection.is_empty())
                && self.copy_selection()
            {
                return true;
            }
            // Shift 组合（Ctrl+Shift+C）意图是复制而非退出：没选中任何
            // 内容时给出提示，不退出。
            if key.modifiers.contains(KeyModifiers::SHIFT) {
                self.flash_message(UiMessage::new("tui.no_copy"));
                return true;
            }
            self.should_quit = true;
            return true;
        }

        false
    }

    fn handle_trust_key(&mut self, key: KeyEvent) -> bool {
        // 项目确权门优先于一切按键交互：未信任的目录只认
        // Enter/y（信任并持久化）与 Esc/n（直接退出 CLAT）。
        // 信任成功后才初始化项目资源（会话/历史/MCP），失败保持阻断。
        if self.trust_prompt {
            self.trust_scroll = match key.code {
                KeyCode::Up => self.trust_scroll.saturating_sub(1),
                KeyCode::Down => self
                    .trust_scroll
                    .saturating_add(1)
                    .min(self.trust_scroll_max),
                KeyCode::PageUp => self.trust_scroll.saturating_sub(5),
                KeyCode::PageDown => self
                    .trust_scroll
                    .saturating_add(5)
                    .min(self.trust_scroll_max),
                KeyCode::Home => 0,
                KeyCode::End => self.trust_scroll_max,
                _ => self.trust_scroll,
            };
            let trust = matches!(
                key.code,
                KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y')
            );
            let leave = matches!(
                key.code,
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N')
            );
            if trust {
                // authorize_and_mount 消费 bootstrap（lease → preflight →
                // 控制面提交 → 挂载）；失败时重开 bootstrap 保持阻断。
                let bootstrap = self
                    .bootstrap
                    .take()
                    .ok_or_else(|| "bootstrap scope is unavailable".to_owned());
                let trusted = bootstrap.and_then(|bootstrap| {
                    bootstrap
                        .with_permission_modes()
                        .authorize_and_mount(ProjectAuthorization::grant())
                        .map_err(|error| error.to_string())
                });
                match trusted {
                    Ok(application) => {
                        self.application = Some(application);
                        // 订阅余额/压缩事件流：确权晚于 run() 启动期的
                        // wire_application_events，此处补挂（同时修复
                        // 确权路径从未订阅的历史缺口）。
                        self.wire_application_events();
                        if let Err(error) = self.adopt_snapshot() {
                            self.flash_message(
                                UiMessage::new("tui.message_failed_to_trust_project_value")
                                    .arg("error", error.to_string()),
                            );
                            return true;
                        }
                        self.trust_prompt = false;
                        self.flash_message(UiMessage::new("tui.trust_welcome"));
                    }
                    Err(error) => {
                        self.bootstrap =
                            BootstrapApplication::open_default(self.project.clone()).ok();
                        self.flash_message(
                            UiMessage::new("tui.message_failed_to_trust_project_value")
                                .arg("error", (error).to_string()),
                        );
                    }
                }
            } else if leave {
                self.should_quit = true;
            }
            return true;
        }

        false
    }

    fn handle_copy_cut_key(&mut self, key: KeyEvent) -> bool {
        // Alt+C（无 Control/Super）：有选区复制选区，无选区一键复制最近一条助手回答。
        if key.modifiers == KeyModifiers::ALT
            && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'))
            && self.editor.is_none()
            && self.picker.is_none()
            && self.pending_ask_user.is_none()
            && self.pending_permission.is_none()
        {
            if !self.copy_selection() {
                self.copy_latest_assistant();
            }
            return true;
        }
        // Cmd+C / Ctrl+Shift+C 复制选区，Cmd+X / Ctrl+Shift+X 剪切输入
        // 选区。没有选区时不拦截，按键走原有处理。Cmd+V / Ctrl+Shift+V
        // 的粘贴由终端通过 bracketed paste（Event::Paste）送达，这里
        // 仅拦截字符本身，避免把 'v' 插进输入。
        let copy_or_cut = key.modifiers.contains(KeyModifiers::SUPER)
            || (key.modifiers.contains(KeyModifiers::CONTROL)
                && key.modifiers.contains(KeyModifiers::SHIFT));
        if copy_or_cut && self.editor.is_none() && self.picker.is_none() {
            match key.code {
                KeyCode::Char('c') | KeyCode::Char('C') if self.copy_selection() => {
                    return true;
                }
                KeyCode::Char('x') | KeyCode::Char('X') if self.cut_selection() => {
                    return true;
                }
                KeyCode::Char('v') | KeyCode::Char('V') => return true,
                _ => {}
            }
        }

        false
    }

    fn handle_composer_key(&mut self, key: KeyEvent) {
        if self.expand_paste_chip_on_enter(key) {
            return;
        }
        if self.handle_running_enter(key) {
            return;
        }
        if self.handle_next_turn_key(key) {
            return;
        }
        if self.handle_suggestion_trigger_key(key) {
            return;
        }
        if self.handle_suggestion_key(key) {
            return;
        }
        if self.native.is_some()
            && key.code == KeyCode::Enter
            && !key
                .modifiers
                .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT)
        {
            let text = self.input.take().trim().to_owned();
            self.submit_native(text);
            return;
        }
        self.handle_local_composer_key(key);
    }

    fn handle_local_composer_key(&mut self, key: KeyEvent) {
        // CP-I1/CP-I3: only the explicit, unmodified Ctrl+V chord probes the
        // system clipboard, and only after every modal/editor gate has had
        // first ownership of the key. Terminal bracketed paste remains the
        // independent Event::Paste path below and performs zero such probes.
        if key.modifiers == KeyModifiers::CONTROL
            && matches!(key.code, KeyCode::Char('v') | KeyCode::Char('V'))
        {
            self.start_smart_clipboard_paste();
            return;
        }
        if self.session_chord(key) {
            return;
        }
        if self.focused_reading_chord(key) {
            return;
        }
        // 外部编辑器只走 /editor。Alt+E 和 Cmd+E 在 macOS 上都到不了程序。
        if self.bindings.matches(keymap::Action::Editor, key) {
            self.request_external_editor();
            return;
        }
        // Alt+X：光标位于粘贴折叠 Chip 上时原地展开为完整文本（支持 Ctrl+Z 撤销）。
        if key.modifiers == KeyModifiers::ALT
            && matches!(key.code, KeyCode::Char('x') | KeyCode::Char('X'))
            && self.input.expand_pasted_at_cursor()
        {
            self.flash_message(UiMessage::new("tui.pasted_chip_expanded"));
            return;
        }
        if apply_buffer_edit_key(&mut self.input, key) {
            return;
        }
        match key.code {
            KeyCode::Enter => self.handle_composer_enter(key),
            KeyCode::Char('j') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.input.insert_newline();
            }
            KeyCode::Up => self.handle_composer_up(),
            KeyCode::Down => self.handle_composer_down(),
            KeyCode::PageUp => {
                self.layout.smooth_scroll.cancel();
                self.scroll_up(PAGE_SCROLL_ROWS);
            }
            KeyCode::PageDown => {
                self.layout.smooth_scroll.cancel();
                self.scroll_down(PAGE_SCROLL_ROWS);
            }
            KeyCode::BackTab => {
                if self.dsh.is_some() {
                    self.cycle_dsh_effort();
                } else {
                    self.cycle_thinking_level();
                }
            }
            KeyCode::Esc => self.handle_composer_esc(),
            KeyCode::Char(ch)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.input.insert_char(ch);
            }
            _ => {}
        }
    }

    fn session_chord(&mut self, key: KeyEvent) -> bool {
        if self.dsh_modal_refresh_key(key) {
            return false;
        }
        if self.bindings.matches(keymap::Action::Resume, key) {
            self.run_slash("/resume");
        } else if self.bindings.matches(keymap::Action::NewSession, key) {
            self.run_slash("/new");
        } else if self.bindings.matches(keymap::Action::Stash, key) {
            self.stash_composer();
        } else {
            return false;
        }
        true
    }

    fn run_slash(&mut self, command: &str) {
        if self.dsh.is_some() {
            self.dispatch_dsh_command(command);
        } else if self.native.is_some() {
            self.submit_native(command.to_owned());
        } else {
            self.execute_standalone_slash_command(command);
        }
    }

    pub(super) fn stash_composer(&mut self) {
        let message = match self.input.stash_toggle() {
            Some(true) => "tui.stash_saved",
            Some(false) => "tui.stash_restored",
            None => "tui.stash_empty",
        };
        self.flash_message(UiMessage::new(message));
    }

    /// 对话块获得焦点时的阅读键。输入框里的 Ctrl+E / Ctrl+U 仍是行编辑。
    fn focused_reading_chord(&mut self, key: KeyEvent) -> bool {
        if self.layout.block_focus.is_none() {
            return false;
        }
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        if ctrl && self.bindings.matches(keymap::Action::Reasoning, key) {
            let expanded = self.conversation.toggle_reasoning();
            self.flash_status(if expanded {
                UiMessage::new("tui.reasoning_open")
            } else {
                UiMessage::new("tui.reasoning_closed")
            });
            return true;
        }
        let rows = (self.conversation_visible_rows() / 2).max(1);
        match key.code {
            KeyCode::Char('u' | 'U') if ctrl => self.scroll_up(rows),
            KeyCode::Char('d' | 'D') if ctrl => self.scroll_down(rows),
            _ => return false,
        }
        true
    }

    fn expand_paste_chip_on_enter(&mut self, key: KeyEvent) -> bool {
        if key.code != KeyCode::Enter || !key.modifiers.is_empty() {
            return false;
        }
        if !self.input.expand_pasted_at_cursor() {
            return false;
        }
        self.flash_message(UiMessage::new("tui.pasted_chip_expanded"));
        true
    }

    fn handle_composer_enter(&mut self, key: KeyEvent) {
        if key
            .modifiers
            .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT)
        {
            self.input.insert_newline();
        } else if self.running {
            self.steer_input();
        } else {
            self.submit_input();
        }
    }

    fn composer_nav_width(&self) -> usize {
        if self.input_area.width == 0 {
            usize::MAX
        } else {
            self.input_text_width()
        }
    }

    fn handle_composer_up(&mut self) {
        if !self.input.is_browsing_history() && self.input.move_up_visual(self.composer_nav_width())
        {
            return;
        }
        if self.input.history_is_empty() {
            self.scroll_up(WHEEL_SCROLL_ROWS);
        } else {
            self.input.history_previous();
        }
    }

    fn handle_composer_down(&mut self) {
        if !self.input.is_browsing_history()
            && self.input.move_down_visual(self.composer_nav_width())
        {
            return;
        }
        if self.input.history_is_empty() && !self.input.has_pending_history_draft() {
            self.scroll_down(WHEEL_SCROLL_ROWS);
        } else {
            self.input.history_next();
        }
    }

    pub(super) fn cancel_active_turn(&mut self) {
        if self.native.is_some() {
            self.cancel_native();
        } else if self.dsh.is_some() {
            self.cancel_dsh();
        } else if let Some(handle) = &self.run_handle {
            handle.cancel();
            self.cancel_requested = true;
            self.flash_message(UiMessage::new("tui.cancelling_progress"));
        }
    }

    fn handle_composer_esc(&mut self) {
        if self.running {
            self.cancel_active_turn();
        } else if let Some(handle) = self
            .compact_handle
            .as_ref()
            .filter(|handle| !handle.is_finished())
        {
            handle.cancel();
            self.flash_message(UiMessage::new("tui.cancel_compact"));
        } else {
            self.input.clear();
            self.input_scroll = 0;
            self.clear_attachment_draft();
        }
    }

    fn handle_paste(&mut self, text: &str) {
        if self.rewind_paste(text) {
            return;
        }
        if self.plugin_paste(text) {
            return;
        }
        if self.paste_permission_reject(text) {
            return;
        }
        if self.paste_ask_dialog(text) {
            return;
        }
        if self.command_palette_active()
            && let Some(palette) = self.p1.command_palette.as_mut()
        {
            palette.paste_filter(text);
            return;
        }
        self.discovery.picker = None;
        if let Some(picker) = self.session_picker.as_mut() {
            picker.paste_filter(text);
            return;
        }
        if !self.discovery_modal_open() && self.paste_conversation_find(text) {
            return;
        }
        if !self.discovery_modal_open() && self.workbench_has_key_focus() {
            return;
        }
        // 选择器、问答对话框、信息弹窗与权限选择器没有文本输入目标，
        // 忽略粘贴；/rename 弹框有自己的编辑目标。
        if self.picker.is_none()
            && self.pending_ask_user.is_none()
            && self.info_dialog.is_none()
            && self.permission_picker.is_none()
        {
            if let Some(dialog) = &mut self.rename_dialog {
                dialog.buffer.insert_str(text);
            } else if let Some(editor) = &mut self.editor {
                editor.handle_paste(text);
            } else if let Some(image) = pasted_image_path(text) {
                // 拖图进终端 = 粘贴绝对路径：识别为结构化附件而非文本。
                // 空闲消息与运行中 steering 共用同一份草稿。判定失败
                //（混合文本/不存在/超大）回落为普通文本插入。
                let root = self.project.root().to_path_buf();
                match self.attachments.add_paths(&root, [image]) {
                    Ok(_) => {
                        let count = self.attachments.len();
                        self.flash_message(UiMessage::new("tui.message_image_attached_value_enter_sends_it_with_your_message_esc_drops_it").arg("count",(count).to_string()));
                    }
                    Err(error) => self.flash_message(
                        UiMessage::new("tui.message_attach_failed_value")
                            .arg_message("error", error.message()),
                    ),
                }
            } else {
                // 普通文本粘贴：仅写入草稿。换行在此归一为 `\n`
                //（PASTE-1，见 `InputBuffer::insert_paste_localized`），不触发发送。
                self.input.insert_paste_localized(text, self.locale);
                if self.p1.file_picker.open {
                    self.update_file_picker();
                }
            }
        }
    }

    /// /perm 选择器的动作：应用 = 写共享 cell（下一次权限检查
    /// 生效，P3）+ flash；取消只关框。Application 缺席（未确权）不可达
    /// ——弹框只在 Some 时打开。
    fn apply_permission_picker_action(
        &mut self,
        action: crate::tui::permission_picker::PermissionPickerAction,
    ) {
        use crate::tui::permission_picker::PermissionPickerAction;
        match action {
            PermissionPickerAction::Continue => {}
            PermissionPickerAction::Cancel => {
                self.permission_picker = None;
                self.flash_message(UiMessage::new("tui.unchanged_permission"));
            }
            PermissionPickerAction::ApplyDsh(value) => {
                self.permission_picker = None;
                self.send_dsh_command(format!("/permission {value}"), None);
            }
            PermissionPickerAction::Apply(mode) => {
                self.permission_picker = None;
                if self.native.is_some() {
                    self.apply_native_permission(mode);
                    return;
                }
                if let Some(application) = &self.application {
                    // journal 写失败不回滚内存档位（本进程行为已生效），
                    // 只提示；同值切换零事件。
                    if let Err(error) = application.set_permission_mode(mode) {
                        self.flash_message(
                            UiMessage::new(
                                "tui.message_permission_mode_value_not_saved_to_this_session_value",
                            )
                            .arg("mode", (mode).to_string())
                            .arg("error", (error).to_string()),
                        );
                    } else {
                        self.flash_message(
                            UiMessage::new("tui.message_permission_mode_value")
                                .arg("mode", (mode).to_string()),
                        );
                    }
                }
            }
        }
    }

    /// /rename 弹框键位：完整单行编辑（InputBuffer），Enter 提交（空文
    /// 本 flash 拒绝、不关框）、Esc 取消。提交走
    /// `Application::rename_session`（Force + User 语义 + 清洗）。
    fn handle_rename_dialog_key(&mut self, key: KeyEvent) {
        enum Outcome {
            Pending,
            Commit(String),
            Close,
        }
        let mut outcome = Outcome::Pending;
        if let Some(dialog) = self.rename_dialog.as_mut() {
            let buffer = &mut dialog.buffer;
            match key.code {
                KeyCode::Enter => {
                    if key
                        .modifiers
                        .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT)
                    {
                        buffer.insert_newline();
                    } else {
                        let text = buffer.text().trim().to_owned();
                        if text.is_empty() {
                            self.flash_message(UiMessage::new("tui.empty_name"));
                        } else {
                            outcome = Outcome::Commit(text);
                        }
                    }
                }
                KeyCode::Char('j') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    buffer.insert_newline();
                }
                KeyCode::Esc => outcome = Outcome::Close,
                KeyCode::Backspace => buffer.backspace(),
                KeyCode::Delete => buffer.delete(),
                KeyCode::Left => buffer.left(),
                KeyCode::Right => buffer.right(),
                KeyCode::Home => buffer.home(),
                KeyCode::End => buffer.end(),
                KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    buffer.insert_char(ch);
                }
                _ => {}
            }
        }
        match outcome {
            Outcome::Pending => {}
            Outcome::Close => self.rename_dialog = None,
            Outcome::Commit(name) => {
                if self.dsh.is_some() {
                    self.commit_dsh_rename(name, true);
                } else if self.native.is_some() {
                    self.commit_native_rename(name);
                } else {
                    self.commit_local_rename(&name);
                }
            }
        }
    }

    fn commit_local_rename(&mut self, name: &str) {
        match self
            .application
            .as_mut()
            .map(|application| application.rename_session(name))
        {
            Some(Ok(RenameOutcome::Renamed { title })) => {
                self.session_title = Some(title);
                self.rename_dialog = None;
                self.flash_message(UiMessage::new("tui.rename_done"));
            }
            Some(Ok(RenameOutcome::Invalid)) => {
                self.flash_message(UiMessage::new("tui.empty_name"))
            }
            Some(Ok(RenameOutcome::NoSession)) => {
                self.rename_dialog = None;
                self.flash_message(UiMessage::new("tui.no_conversation"));
            }
            Some(Err(error)) => self.flash_message(
                UiMessage::new("tui.message_rename_failed_value").arg("error", (error).to_string()),
            ),
            None => self.flash_message(UiMessage::new("tui.project_application_is_unavailable")),
        }
    }

    /// ask-user 对话框键位。选项模式：↑↓ 移动（末行是"自定义输入"），
    /// Enter 选中，c 直接进输入，光标在自定义行时直接键入也进输入，Esc 拒绝。
    /// 输入模式由 `InputBuffer` 支撑（光标移动、词级编辑、撤销重做、粘贴）。
    fn handle_ask_dialog_key(&mut self, key: KeyEvent) {
        if self.bindings.matches(keymap::Action::QuestionLayout, key)
            && let Some(pending) = self.pending_ask_user.as_mut()
        {
            pending.fullscreen = !pending.fullscreen;
            pending.scroll = 0;
            pending.follow_selection = true;
            return;
        }
        let answer = self.pending_ask_user.as_mut().and_then(|pending| {
            if pending.custom.is_some() {
                handle_ask_custom_key(pending, key).map(|answer| match answer {
                    crate::interaction::AskAnswer::Custom(text) if pending.checked.is_some() => {
                        pending
                            .multiple_answer(Some(text))
                            .expect("multi-select mode")
                    }
                    answer => AskDialogAnswer::Single(answer),
                })
            } else {
                handle_ask_option_key(pending, key)
            }
        });
        if let Some(answer) = answer
            && let Some(pending) = self.pending_ask_user.take()
        {
            let note = match &answer {
                AskDialogAnswer::Single(
                    crate::interaction::AskAnswer::Selected(label)
                    | crate::interaction::AskAnswer::Custom(label),
                ) => self.locale.render(
                    &UiMessage::new("tui.message_answered_value").arg("label", (label).to_string()),
                ),
                AskDialogAnswer::Single(crate::interaction::AskAnswer::Declined) => {
                    self.locale.text("tui.answer_declined").to_owned()
                }
                AskDialogAnswer::Multiple { .. } => {
                    self.locale.text("tui.dsh_question_answered").to_owned()
                }
            };
            let _ = pending.answer_tx.send(answer);
            self.flash_status(note);
        }
    }

    /// `pending_permission` 处于拒绝理由输入态时接收 bracketed paste。
    fn paste_permission_reject(&mut self, text: &str) -> bool {
        let Some(buffer) = self
            .pending_permission
            .as_mut()
            .and_then(|pending| pending.reject_input.as_mut())
        else {
            return false;
        };
        let single_line = text
            .replace("\r\n", " ")
            .replace(['\r', '\n', '\u{2028}', '\u{2029}'], " ");
        buffer.insert_str(&single_line);
        true
    }

    /// `ask_user` 处于自定义输入态或光标停在自定义行时接收 bracketed paste。
    fn paste_ask_dialog(&mut self, text: &str) -> bool {
        let Some(pending) = self.pending_ask_user.as_mut() else {
            return false;
        };
        if pending.plan_review.is_some() {
            return false;
        }
        let on_custom_row =
            pending.question.allow_custom && pending.selection == pending.question.options.len();
        let buffer = match pending.custom.as_mut() {
            Some(buffer) => buffer,
            None if on_custom_row => pending.custom.insert(InputBuffer::default()),
            None => return false,
        };
        let single_line = text
            .replace("\r\n", " ")
            .replace(['\r', '\n', '\u{2028}', '\u{2029}'], " ");
        buffer.insert_str(&single_line);
        true
    }

    fn route_picker_mouse(&mut self, mouse: MouseEvent) -> bool {
        if let (Some(picker), Some(area)) = (self.session_picker.as_mut(), self.picker_rows_area) {
            let action = picker.handle_mouse(mouse, area);
            self.apply_resume_action(action);
            return true;
        }
        if let (Some(picker), Some(area)) = (self.picker.as_mut(), self.picker_rows_area) {
            let action = picker.handle_mouse(mouse, area);
            self.apply_picker_action(action);
            return true;
        }
        if let (Some(editor), Some(area)) = (&mut self.editor, self.picker_rows_area) {
            let action = editor.handle_mouse(mouse, area);
            self.apply_editor_action(action);
            return true;
        }
        false
    }

    fn handle_mouse(&mut self, mouse: MouseEvent) {
        if self.route_picker_mouse(mouse) {
            return;
        }
        if (self.discovery_modal_open() && !self.inline_dock_active())
            || self.language_picker.is_some()
        {
            return;
        }
        if self.handle_link_popover_mouse(&mouse) {
            return;
        }
        if !self.discovery_modal_open()
            && (!self.workbench_is_modal() || self.viewer_active())
            && self.route_block_mouse(&mouse)
        {
            return;
        }
        // The wheel always scrolls the conversation, wherever the pointer
        // is: terminals report wheel positions unreliably, and a scoped
        // check would swallow the event.
        match mouse.kind {
            MouseEventKind::ScrollUp => {
                if self.scroll_permission_dock_wheel(mouse.column, mouse.row, -1) {
                    return;
                }
                self.handle_wheel_scroll(super::scroll_smooth::ScrollTarget::Conversation, true);
            }
            MouseEventKind::ScrollDown => {
                if self.scroll_permission_dock_wheel(mouse.column, mouse.row, 1) {
                    return;
                }
                self.handle_wheel_scroll(super::scroll_smooth::ScrollTarget::Conversation, false);
            }
            MouseEventKind::Down(MouseButton::Left) => {
                // 在会话/输入框内按下：开始拖拽选区；点在其他位置清空。
                self.selection =
                    self.selection_target(mouse.column, mouse.row)
                        .map(|(kind, pos)| TextSelection {
                            kind,
                            anchor: pos,
                            head: pos,
                            active: true,
                        });
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some(kind) = self
                    .selection
                    .as_ref()
                    .filter(|selection| selection.active)
                    .map(|selection| selection.kind)
                {
                    let head = self.clamped_selection_pos(kind, mouse.column, mouse.row);
                    if let Some(selection) = self.selection.as_mut() {
                        selection.head = head;
                    }
                }
            }
            MouseEventKind::Up(MouseButton::Left)
                if self
                    .selection
                    .as_ref()
                    .is_some_and(|selection| selection.active) =>
            {
                self.finish_mouse_selection(mouse.column, mouse.row);
            }
            _ => {}
        }
    }

    fn route_block_mouse(&mut self, mouse: &MouseEvent) -> bool {
        if self.layout.viewer.is_some() {
            self.route_content_click(mouse);
            match mouse.kind {
                MouseEventKind::ScrollUp => {
                    self.handle_wheel_scroll(super::scroll_smooth::ScrollTarget::Viewer, true);
                }
                MouseEventKind::ScrollDown => {
                    self.handle_wheel_scroll(super::scroll_smooth::ScrollTarget::Viewer, false);
                }
                _ => {}
            }
            return true;
        }
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.layout.pressed_content = None;
                self.press_transcript_chrome(mouse.column, mouse.row)
                    || self.route_content_click(mouse)
            }
            MouseEventKind::Drag(MouseButton::Left) if self.layout.scrollbar_drag => {
                self.scroll_from_track_row(mouse.row);
                true
            }
            MouseEventKind::Up(MouseButton::Left) => {
                let dragging = self.layout.scrollbar_drag;
                self.layout.scrollbar_drag = false;
                dragging || self.route_content_click(mouse)
            }
            _ => self.route_content_click(mouse),
        }
    }

    fn scroll_viewer(&mut self, delta: isize) {
        if let Some(viewer) = self.layout.viewer.as_mut() {
            viewer.scroll_by(delta);
        }
    }

    pub(super) fn handle_wheel_scroll(
        &mut self,
        target: super::scroll_smooth::ScrollTarget,
        up: bool,
    ) {
        use super::scroll_smooth::{
            ScrollConfig, ScrollDirection, ScrollTarget, TerminalScrollProfile,
        };

        #[cfg(test)]
        if self.test_freeze_tick {
            let step = match target {
                ScrollTarget::Viewer => 3,
                ScrollTarget::Conversation | ScrollTarget::Workbench => {
                    self.appearance.wheel_rows as i32
                }
            };
            self.apply_smooth_scroll_delta(target, if up { -step } else { step });
            return;
        }

        let viewport = match target {
            ScrollTarget::Conversation => self.conversation_area.height,
            ScrollTarget::Viewer => self.conversation_area.height.max(24),
            ScrollTarget::Workbench => self.layout.workbench_rows.height,
        };
        let profile = TerminalScrollProfile::detect();
        let config = ScrollConfig::from_profile(profile, self.appearance.wheel_rows, viewport);
        let dir = if up {
            ScrollDirection::Up
        } else {
            ScrollDirection::Down
        };
        let delta = self.layout.smooth_scroll.on_event(target, dir, config);
        self.apply_smooth_scroll_delta(target, delta);
    }

    pub(super) fn tick_smooth_scroll(&mut self) {
        if let Some((target, delta)) = self.layout.smooth_scroll.tick() {
            self.apply_smooth_scroll_delta(target, delta);
        }
    }

    fn apply_smooth_scroll_delta(
        &mut self,
        target: super::scroll_smooth::ScrollTarget,
        delta: i32,
    ) {
        use super::scroll_smooth::ScrollTarget;
        if delta == 0 {
            return;
        }
        match target {
            ScrollTarget::Conversation => {
                if delta < 0 {
                    self.scroll_up(delta.unsigned_abs() as usize);
                } else {
                    self.scroll_down(delta as usize);
                }
            }
            ScrollTarget::Viewer => {
                if self.layout.viewer.is_some() {
                    self.scroll_viewer(delta as isize);
                } else {
                    self.layout.smooth_scroll.cancel();
                }
            }
            ScrollTarget::Workbench => {
                if self.workbench_docked() {
                    self.scroll_workbench(delta as isize);
                } else {
                    self.layout.smooth_scroll.cancel();
                }
            }
        }
    }

    fn press_transcript_chrome(&mut self, x: u16, y: u16) -> bool {
        if self.press_block_buttons(x, y) {
            return true;
        }
        if self.press_scrollbar(x, y) {
            return true;
        }
        let rail = self.press_block_body(x, y);
        rail && x < self.conversation_area.x
    }

    fn press_block_buttons(&mut self, x: u16, y: u16) -> bool {
        let Some(copy) = self.layout.copy_button else {
            return false;
        };
        let chrome = super::scrollback::SelectionChrome {
            copy,
            enlarge: self.layout.enlarge_button,
        };
        match super::scrollback::hit(chrome, x, y) {
            Some(super::scrollback::ChromeHit::Copy) => {
                self.copy_focused_block();
                true
            }
            Some(super::scrollback::ChromeHit::Enlarge) => {
                self.open_focused_block();
                true
            }
            None => false,
        }
    }

    fn press_scrollbar(&mut self, x: u16, y: u16) -> bool {
        let Some(track) = self.layout.scroll_track else {
            return false;
        };
        if !super::subcell_scrollbar::hit(track.area, x, y, track.total, track.visible) {
            return false;
        }
        self.layout.scrollbar_drag = true;
        self.scroll_from_track_row(y);
        true
    }

    fn press_block_body(&mut self, x: u16, y: u16) -> bool {
        let point = (x, y).into();
        let Some(index) = self
            .layout
            .block_hits
            .iter()
            .find(|(_, rect)| rect.contains(point) && (x < self.conversation_area.x || y == rect.y))
            .map(|(index, _)| *index)
        else {
            return false;
        };
        self.layout.block_focus = Some(index);
        true
    }

    fn scroll_from_track_row(&mut self, row: u16) {
        let Some(track) = self.layout.scroll_track else {
            return;
        };
        let offset =
            super::subcell_scrollbar::offset_from_row(track.area, row, track.total, track.visible);
        self.pinned_question = None;
        let content_max = self.conversation_rows.saturating_sub(track.visible);
        let start = offset.min(content_max);
        self.conversation_scroll_from_bottom = content_max.saturating_sub(start);
    }

    /// 鼠标指针落在底部审批 Inline Dock 内时，滚轮滚动审批参数；落在上方对话区则滚动对话。
    fn scroll_permission_dock_wheel(&mut self, x: u16, y: u16, delta: isize) -> bool {
        let dock = self.p1.dock_area;
        if !self.inline_permission_dock()
            || x < dock.x
            || x >= dock.x + dock.width
            || y < dock.y
            || y >= dock.y + dock.height
        {
            return false;
        }
        if let Some(pending) = self.pending_permission.as_mut() {
            let max_scroll = pending
                .argument_line_count
                .saturating_sub(pending.argument_page_size.max(1));
            if delta < 0 {
                pending.argument_scroll = pending.argument_scroll.saturating_sub(WHEEL_SCROLL_ROWS);
            } else {
                pending.argument_scroll = pending
                    .argument_scroll
                    .saturating_add(WHEEL_SCROLL_ROWS)
                    .min(max_scroll);
            }
            return true;
        }
        false
    }

    /// 按下位置落在哪个组件的内容区内，返回对应的选区类型和内容坐标。
    fn selection_target(&self, x: u16, y: u16) -> Option<(SelectionKind, SelectionPos)> {
        if let Some(pos) = selection::rect_pos(self.layout.body, x, y) {
            let row = (self.conversation_start + usize::from(self.layout.sticky.height) + pos.row)
                .min(self.conversation_rows.saturating_sub(1));
            Some((
                SelectionKind::Conversation,
                SelectionPos { row, col: pos.col },
            ))
        } else if let Some(raw_pos) = content_pos(self.input_area, x, y) {
            let rail = self.composer_rail_rows();
            if raw_pos.row < rail {
                return None;
            }
            let total_rows = self.input.visual_rows(self.input_text_width()).len();
            let row = (self.input_scroll + raw_pos.row - rail).min(total_rows.saturating_sub(1));
            Some((
                SelectionKind::Input,
                SelectionPos {
                    row,
                    col: raw_pos.col.saturating_sub(INPUT_MARKER_WIDTH),
                },
            ))
        } else {
            None
        }
    }

    /// 拖动出界时把 head 钳制在组件内容区内。
    fn clamped_selection_pos(&self, kind: SelectionKind, x: u16, y: u16) -> SelectionPos {
        match kind {
            SelectionKind::Conversation => {
                let area = self.layout.body;
                let pos = SelectionPos {
                    row: usize::from(y.saturating_sub(area.y))
                        .min(area.height.saturating_sub(1) as usize),
                    col: usize::from(x.saturating_sub(area.x)).min(area.width as usize),
                };
                let row =
                    (self.conversation_start + usize::from(self.layout.sticky.height) + pos.row)
                        .min(self.conversation_rows.saturating_sub(1));
                SelectionPos { row, col: pos.col }
            }
            SelectionKind::Input => {
                let total_rows = self.input.visual_rows(self.input_text_width()).len();
                let body_rows = self.composer_body_rows(self.input_area);
                let pos = clamped_pos(self.input_area, self.composer_rail_rows() + body_rows, x, y);
                let local_row = pos.row.saturating_sub(self.composer_rail_rows());
                let row = (self.input_scroll + local_row).min(total_rows.saturating_sub(1));
                SelectionPos {
                    row,
                    col: pos.col.saturating_sub(INPUT_MARKER_WIDTH),
                }
            }
        }
    }

    /// 松开鼠标：空选区时单击定位输入光标；非空选区保持高亮，等用户
    /// 显式复制（Cmd+C / Ctrl+Shift+C）。选中即复制会静默覆盖系统
    /// 剪贴板，且 OSC 52 在不支持的终端上假报成功，已移除。
    /// 松开鼠标：空选区时单击定位输入光标；非空选区保持高亮并**立即
    /// 复制到系统剪贴板**（OSC 52）。"选中即复制"于 2026-08-19 按用户
    /// 决策恢复——覆盖系统剪贴板正是预期行为；Ctrl+C 保留为显式重试
    /// 路径（复制失败或想重发时），Shift+拖选走终端原生选区。
    fn finish_mouse_selection(&mut self, x: u16, y: u16) {
        let Some(selection) = self.selection.as_mut() else {
            return;
        };
        selection.active = false;
        if selection.is_empty() {
            let kind = selection.kind;
            let (row, col) = (selection.head.row, selection.head.col);
            self.selection = None;
            if kind == SelectionKind::Input {
                let index = self.input.char_index_at(self.input_text_width(), row, col);
                self.click_paste_chip(index);
            } else if kind == SelectionKind::Conversation
                && let Some(raw_row) = self.unclamped_conversation_row(x, y)
            {
                self.toggle_tool_or_group_at_row(raw_row);
            }
            return;
        }
        if let Some(text) = self.selection_text().filter(|text| !text.is_empty()) {
            let count = text.chars().count();
            // FIX-5/CA-08 + TUI-OC-01：双通道经注入写出口（测试零真实终端/剪贴板副作用）。
            let copied = self.copy_text_to_clipboard(&text);
            if copied {
                self.flash_message(UiMessage::new("tui.message_copied_value_chars_shift_drag_uses_the_terminal_s_own_selection").arg("count",(count).to_string()));
            } else {
                self.flash_message(UiMessage::new("tui.copy_retry"));
            }
        }
    }

    /// 将屏幕坐标换算为未钳制的会话内容行号；落在内容区下方空白处或空会话时返回 `None`，
    /// 防止单击空白处误触最后一张工具卡展开/折叠。
    pub(super) fn unclamped_conversation_row(&self, x: u16, y: u16) -> Option<usize> {
        if self.conversation.is_empty() || self.conversation_rows == 0 {
            return None;
        }
        let pos = selection::rect_pos(self.layout.body, x, y)?;
        let raw_row = self.conversation_start + usize::from(self.layout.sticky.height) + pos.row;
        (raw_row < self.conversation_rows).then_some(raw_row)
    }

    /// 提取当前选区的文本。会话区按渲染行拼接（跨行以 \n 连接），
    /// 输入框按视觉行拼接。
    pub(super) fn selection_text(&mut self) -> Option<String> {
        let selection = self.selection?;
        if selection.is_empty() {
            return None;
        }
        let (from, to) = selection.ordered();
        let mut pieces = Vec::new();
        match selection.kind {
            SelectionKind::Conversation => {
                // 复制的折行宽度必须与渲染同源：长行在错误宽度下重取
                // 行文本，拷出的内容与显示错位。
                let width = conversation_wrap_width(self.conversation_area);
                let total = self.conversation_total_lines(width);
                let last = to.row.min(total.saturating_sub(1));
                for row in from.row..=last {
                    let start = if row == from.row { from.col } else { 0 };
                    let end = if row == to.row { to.col } else { usize::MAX };
                    pieces.push(self.conversation.row_selection_text(
                        row,
                        width,
                        self.card_visibility,
                        start,
                        end,
                    ));
                }
            }
            SelectionKind::Input => {
                let (start, end) = self.input_selection_range()?;
                return Some(self.input.expand_byte_range(start, end));
            }
        }
        Some(pieces.join("\n"))
    }

    /// 输入框选区对应的字节区间（剪切用），按源文本而不是视觉行计算。
    fn input_selection_range(&self) -> Option<(usize, usize)> {
        let selection = self
            .selection
            .filter(|selection| selection.kind == SelectionKind::Input)?;
        if selection.is_empty() {
            return None;
        }
        let width = self.input_text_width();
        let a = self
            .input
            .char_index_at(width, selection.anchor.row, selection.anchor.col);
        let b = self
            .input
            .char_index_at(width, selection.head.row, selection.head.col);
        Some(if a <= b { (a, b) } else { (b, a) })
    }

    /// Cmd+C / Ctrl+Shift+C：复制当前选区。返回是否拦截了按键。
    fn copy_selection(&mut self) -> bool {
        let Some(text) = self.selection_text().filter(|text| !text.is_empty()) else {
            return false;
        };
        let count = text.chars().count();
        // FIX-5/CA-08 + TUI-OC-01：双通道经注入写出口。
        let copied = self.copy_text_to_clipboard(&text);
        if copied {
            self.flash_message(
                UiMessage::new("tui.message_copied_value_chars").arg("count", (count).to_string()),
            );
        } else {
            self.flash_message(UiMessage::new("tui.copy_failed"));
        }
        true
    }

    /// Cmd+X / Ctrl+Shift+X：剪切输入框选区（复制并从输入中删除）。
    fn cut_selection(&mut self) -> bool {
        if self.running {
            return false;
        }
        let Some((start, end)) = self.input_selection_range() else {
            return false;
        };
        let text = self.input.remove_range(start, end);
        if text.is_empty() {
            return false;
        }
        let count = text.chars().count();
        // FIX-5/CA-08 + TUI-OC-01：双通道经注入写出口。
        let _ = self.copy_text_to_clipboard(&text);
        self.flash_message(
            UiMessage::new("tui.message_cut_value_chars").arg("count", (count).to_string()),
        );
        self.selection = None;
        true
    }
}

/// `ask_user` 自定义输入态键位：提交、返回/拒绝或交给 `InputBuffer` 编辑。
fn handle_ask_custom_key(
    pending: &mut PendingAskUser,
    key: KeyEvent,
) -> Option<crate::interaction::AskAnswer> {
    let has_options = !pending.question.options.is_empty();
    let buffer = pending.custom.as_mut()?;
    match key.code {
        KeyCode::Enter if !buffer.text().trim().is_empty() => {
            Some(crate::interaction::AskAnswer::Custom(buffer.take()))
        }
        KeyCode::Esc => {
            if has_options {
                pending.custom = None;
                None
            } else {
                Some(crate::interaction::AskAnswer::Declined)
            }
        }
        _ if apply_buffer_edit_key(buffer, key) => None,
        KeyCode::Char(ch)
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            buffer.insert_char(ch);
            None
        }
        _ => None,
    }
}

/// `ask_user` 选项浏览态键位：上下选择、回车确认、自定义行直打字或 `Esc` 拒绝。
fn handle_ask_option_key(pending: &mut PendingAskUser, key: KeyEvent) -> Option<AskDialogAnswer> {
    let custom_row = pending.question.allow_custom;
    let rows = pending.question.options.len() + usize::from(custom_row);
    let on_custom_row = custom_row && pending.selection == pending.question.options.len();
    let plain_char = !key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
    match key.code {
        KeyCode::Up => {
            pending.selection = pending.selection.saturating_sub(1);
            pending.follow_selection = true;
        }
        KeyCode::Down => {
            pending.selection = (pending.selection + 1).min(rows.saturating_sub(1));
            pending.follow_selection = true;
        }
        KeyCode::PageUp => {
            pending.scroll = pending.scroll.saturating_sub(pending.page_size.max(1));
            pending.follow_selection = false;
        }
        KeyCode::PageDown => {
            pending.scroll = pending
                .scroll
                .saturating_add(pending.page_size.max(1))
                .min(pending.max_scroll);
            pending.follow_selection = false;
        }
        KeyCode::Home => {
            pending.scroll = 0;
            pending.follow_selection = false;
        }
        KeyCode::End => {
            pending.scroll = pending.max_scroll;
            pending.follow_selection = false;
        }
        KeyCode::Char(' ') if plain_char && !on_custom_row && pending.checked.is_some() => {
            let checked = pending.checked.as_mut().expect("multi-select mode");
            if !checked.remove(&pending.selection) {
                checked.insert(pending.selection);
            }
            pending.follow_selection = true;
        }
        KeyCode::Char('c' | 'C') if custom_row && !on_custom_row && plain_char => {
            pending.custom = Some(InputBuffer::default());
            pending.follow_selection = true;
        }
        KeyCode::Char(ch) if on_custom_row && plain_char => {
            let mut buffer = InputBuffer::default();
            buffer.insert_char(ch);
            pending.custom = Some(buffer);
            pending.follow_selection = true;
        }
        KeyCode::Enter => return confirm_ask_option(pending, on_custom_row),
        KeyCode::Esc => {
            return Some(AskDialogAnswer::Single(
                crate::interaction::AskAnswer::Declined,
            ));
        }
        _ => {}
    }
    None
}

fn confirm_ask_option(
    pending: &mut PendingAskUser,
    on_custom_row: bool,
) -> Option<AskDialogAnswer> {
    if !pending.follow_selection
        && !pending.selected_line.is_some_and(|row| {
            (pending.scroll..pending.scroll.saturating_add(pending.page_size)).contains(&row)
        })
    {
        pending.follow_selection = true;
        return None;
    }
    if on_custom_row {
        pending.custom = Some(InputBuffer::default());
        pending.follow_selection = true;
        return None;
    }
    pending.multiple_answer(None).or_else(|| {
        pending
            .question
            .options
            .get(pending.selection)
            .map(|option| {
                AskDialogAnswer::Single(crate::interaction::AskAnswer::Selected(
                    option.label.clone(),
                ))
            })
    })
}
