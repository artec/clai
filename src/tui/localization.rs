use super::*;
use clat_core::client_ports::presentation::{
    LanguageAction, language_command, save_preference, terminal_preferences_path,
};
pub(super) fn workflow_tool_name(name: &str) -> UiMessage {
    clat_core::client_ports::presentation::tool_action(name)
}

const PREFERENCES: [LanguagePreference; 4] = [
    LanguagePreference::System,
    LanguagePreference::Fixed(clat_core::client_ports::presentation::Locale::English),
    LanguagePreference::Fixed(clat_core::client_ports::presentation::Locale::Simplified),
    LanguagePreference::Fixed(clat_core::client_ports::presentation::Locale::Traditional),
];
pub(super) fn with_locale(mut app: App, locale: LocaleContext) -> App {
    app.apply_language_context(locale);
    app
}
impl App {
    pub(super) fn open_language_picker(&mut self) {
        self.language_picker = Some(0);
    }

    pub(super) fn handle_language_command_text(&mut self, text: &str) -> bool {
        let Some(action) = language_command(text) else {
            return false;
        };
        match action {
            Ok(LanguageAction::Choose) => self.language_picker = Some(0),
            Ok(LanguageAction::Set(preference)) => self.change_language(preference),
            Err(message) => self.flash_message(message),
        }
        true
    }

    pub(super) fn handle_language_command(&mut self) -> bool {
        let Some(action) = language_command(self.input.text()) else {
            return false;
        };
        self.input.take();
        match action {
            Ok(LanguageAction::Choose) => self.language_picker = Some(0),
            Ok(LanguageAction::Set(preference)) => self.change_language(preference),
            Err(message) => self.flash_message(message),
        }
        true
    }

    /// 本地呈现命令（`/copy`、`/copy code`、`/theme [auto|dark|light]`），
    /// 在 standalone / attached / dsh 三种模式下均纯本地生效，不触碰 Core/Host。
    pub(super) fn handle_local_presentation_command(&mut self, raw: &str) -> bool {
        let trimmed = raw.trim();
        if trimmed == "/settings" {
            self.open_settings();
            return true;
        }
        if trimmed == "/worktree" {
            self.open_worktree_panel();
            return true;
        }
        if trimmed == "/editor" {
            self.request_external_editor();
            return true;
        }
        if trimmed == "/stash" {
            self.stash_composer();
            return true;
        }
        if trimmed == "/upgrade" {
            self.start_signed_upgrade();
            return true;
        }
        if trimmed == "/copy" || trimmed.starts_with("/copy ") {
            let arg = trimmed.strip_prefix("/copy").unwrap_or("").trim();
            match arg {
                "" => self.copy_latest_assistant(),
                "code" => self.copy_latest_code_block(),
                _ => self.flash_message(UiMessage::new("tui.copy_usage")),
            }
            return true;
        }
        if matches!(trimmed, "/compact-ui" | "/ui compact") {
            self.toggle_compact();
            return true;
        }
        if trimmed == "/theme" || trimmed.starts_with("/theme ") {
            let arg = trimmed.strip_prefix("/theme").unwrap_or("").trim();
            if arg.is_empty() {
                self.open_theme_picker()
            } else if let Some(pref) = theme::parse_theme_preference(arg) {
                self.apply_theme_preference(pref)
            } else {
                self.flash_message(UiMessage::new("tui.theme_usage"))
            }
            return true;
        }
        false
    }

    pub(super) fn copy_latest_assistant(&mut self) {
        let Some(text) = self.conversation.latest_assistant_text().map(str::to_owned) else {
            self.flash_message(UiMessage::new("tui.copy_no_assistant"));
            return;
        };
        let count = text.chars().count();
        if self.copy_text_to_clipboard(&text) {
            self.flash_message(
                UiMessage::new("tui.message_copied_value_chars").arg("count", count.to_string()),
            );
        } else {
            self.flash_message(UiMessage::new("tui.copy_failed"));
        }
    }

    pub(super) fn copy_latest_code_block(&mut self) {
        let Some(code) = self.conversation.latest_assistant_code_block() else {
            self.flash_message(UiMessage::new("tui.copy_no_code_block"));
            return;
        };
        let count = code.chars().count();
        if self.copy_text_to_clipboard(&code) {
            self.flash_message(
                UiMessage::new("tui.message_copied_value_chars").arg("count", count.to_string()),
            );
        } else {
            self.flash_message(UiMessage::new("tui.copy_failed"));
        }
    }
    pub(super) fn apply_language_context(&mut self, locale: LocaleContext) {
        self.locale = locale;
        if self.dsh_connect.is_some() {
            self.default_status = locale.text("tui.dsh_connecting").into();
            if self.status_presentation.is_none() && self.status_until.is_none() {
                self.status = self.default_status.clone();
            }
        } else if self.loading.is_some()
            && self.status_presentation.is_none()
            && self.status_until.is_none()
        {
            self.status_presentation = Some(Box::new(UiMessage::new("tui.loading_conversation")));
        }
        self.plugins.set_locale(locale);
        self.sync_dsh_pending_steering();
        self.input.relocalize_pasted_blocks(locale);
        if let Some(pending) = self.pending_permission.as_mut() {
            pending.argument_scroll = 0;
            pending.reviewed_through = 0;
            pending.reviewed_to_end = false;
        }
        if let Some(message) = &self.terminal_presentation {
            self.terminal_status = Some(self.locale.render(message));
        }
        if let Some(message) = &self.status_presentation {
            self.status = self.locale.render(message);
        }
    }
    fn change_language(&mut self, preference: LanguagePreference) {
        match terminal_preferences_path().and_then(|p| save_preference(&p, preference)) {
            Ok(()) => {
                self.apply_language_context(LocaleContext::system(preference));
                self.language_picker = None;
                self.flash_status(
                    UiMessage::new("common.language_saved").arg("language", preference.id()),
                );
            }
            Err(detail) => self.flash_message(UiMessage::new("common.error").arg("detail", detail)),
        }
    }
    pub(super) fn language_key(&mut self, key: KeyEvent) -> bool {
        if matches!(key.code, KeyCode::Char('l') | KeyCode::Char('L'))
            && key
                .modifiers
                .contains(KeyModifiers::CONTROL | KeyModifiers::SHIFT)
        {
            self.language_picker = Some(0);
            return true;
        }
        let Some(selected) = self.language_picker.as_mut() else {
            return false;
        };
        match key.code {
            KeyCode::Esc => self.language_picker = None,
            KeyCode::Up => *selected = (*selected + 3) % 4,
            KeyCode::Down => *selected = (*selected + 1) % 4,
            KeyCode::Enter => {
                let preference = PREFERENCES[*selected];
                self.change_language(preference);
            }
            _ => {}
        }
        true
    }
    pub(super) fn draw_language(&self, frame: &mut Frame, area: Rect) {
        let names = [
            self.locale.text("common.system"),
            "English",
            "简体中文",
            "繁體中文",
        ];
        let layout = DialogSize::Small.layout(area, 0, names.len(), 0);
        let visible = usize::from(layout.body.height);
        let first = selected_window_start(
            self.language_picker.unwrap_or_default(),
            names.len(),
            visible,
        );
        let mut rows: Vec<_> = names
            .iter()
            .enumerate()
            .skip(first)
            .take(visible)
            .map(|(index, name)| {
                popup::selectable_row(&format!(" {name}"), "", self.language_picker == Some(index))
            })
            .collect();
        popup::hover_selectable(&mut rows, layout.body, &self.layout);
        self.layout.modal(layout.outer);
        let title = self.locale.text("common.language");
        if self.trust_prompt {
            popup::paint_panel(frame, layout.outer, title);
        } else {
            paint_dialog(frame, layout.outer, title, false);
        }
        frame.render_widget(Paragraph::new(rows), layout.body);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn language_picker_preserves_the_conversation_only_after_trust() {
        let (root, _) = clat_core::test_support::roots("tui-language-overlay");
        std::fs::create_dir_all(&root).unwrap();
        let mut app =
            App::open_minimal(Project::new(root.clone()), Some(root.join("storage"))).unwrap();
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 32)).unwrap();
        app.input.insert_str("draft-witness");
        app.open_language_picker();
        for trust in [true, false] {
            app.trust_prompt = trust;
            let frame = terminal.draw(|frame| app.draw(frame)).unwrap();
            let text: String = frame
                .buffer
                .content()
                .iter()
                .map(|cell| cell.symbol())
                .collect();
            assert!(text.contains("English"));
            assert_eq!(text.contains("draft-witness"), !trust);
        }
        drop(app);
        clat_core::test_support::cleanup_tree(&root);
    }

    #[test]
    fn language_switch_keeps_input_and_runtime_state_and_rerenders_status() {
        let (root, _) = clat_core::test_support::roots("tui-language");
        std::fs::create_dir_all(&root).unwrap();
        let mut app =
            App::open_minimal(Project::new(root.clone()), Some(root.join("storage"))).unwrap();
        app.input.insert_str("草稿 {path}");
        app.running = true;
        app.flash_message(UiMessage::new("web.run_started"));
        app.apply_language_context(LocaleContext::new(
            clat_core::client_ports::presentation::Locale::Traditional,
        ));
        assert_eq!(app.input.text(), "草稿 {path}");
        assert!(app.running);
        assert_eq!(app.status, "任務已開始");
        app.apply_language_context(LocaleContext::default());
        assert_eq!(app.status, "Run started");
        drop(app);
        clat_core::test_support::cleanup_tree(&root);
    }
    #[test]
    fn retained_remote_content_renders_again_without_a_host_refresh() {
        let (root, _) = clat_core::test_support::roots("tui-language-info");
        std::fs::create_dir_all(&root).unwrap();
        let mut app =
            App::open_minimal(Project::new(root.clone()), Some(root.join("storage"))).unwrap();
        app.content_view = Some(ContentView::Remote {
            title: "/mcp",
            text: UiMessage::new("tui.host_offline").into(),
        });
        app.apply_language_context(LocaleContext::new(
            clat_core::client_ports::presentation::Locale::Traditional,
        ));
        let lines = app.content_view.as_ref().unwrap().lines(80, app.locale);
        let text = lines
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.as_ref()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains(app.locale.text("tui.host_offline")));
        app.content_view = Some(ContentView::Host {
            title: "/mcp",
            value: Box::new(
                serde_json::json!({"kind":"status","message":"original English", "presentation":[UiMessage::new("command.mcp_summary").arg("connected",1).arg("configured",2).arg("connecting",0)]}),
            ),
        });
        for locale in [
            clat_core::client_ports::presentation::Locale::Simplified,
            clat_core::client_ports::presentation::Locale::Traditional,
        ] {
            app.apply_language_context(LocaleContext::new(locale));
            let lines = app.content_view.as_ref().unwrap().lines(80, app.locale);
            assert!(!lines[0].to_string().contains("connected"));
        }
        assert!(app.event_sender.is_none());
        drop(app);
        clat_core::test_support::cleanup_tree(&root);
    }
    #[test]
    fn language_switch_preserves_pending_interactions_and_revokes_review_progress() {
        use crate::ToolEffect;
        use crate::interaction::AskQuestion;
        let (root, _) = clat_core::test_support::roots("tui-language-review");
        std::fs::create_dir_all(&root).unwrap();
        let mut app =
            App::open_minimal(Project::new(root.clone()), Some(root.join("storage"))).unwrap();
        let (decision_tx, decision_rx) = mpsc::channel();
        app.handle_worker_message(WorkerMessage::PermissionRequest {
            request: PermissionRequest {
                tool: "write_file".into(),
                effect: ToolEffect::Write,
                reason: "raw reason".into(),
                arguments: serde_json::json!({"path":"原始文件","content":"line\n".repeat(80)}),
                call_id: "original-call".into(),
            },
            decision_tx,
        });
        let (answer_tx, answer_rx) = mpsc::channel();
        app.handle_worker_message(WorkerMessage::AskUserRequest {
            question: AskQuestion {
                presentation: None,
                question: "原始问题".into(),
                options: vec![],
                allow_custom: true,
            },
            answer_tx,
        });
        let pending = app.pending_permission.as_mut().unwrap();
        pending.argument_scroll = 20;
        pending.reviewed_through = 80;
        pending.reviewed_to_end = true;
        app.apply_language_context(LocaleContext::new(
            clat_core::client_ports::presentation::Locale::Traditional,
        ));
        let pending = app.pending_permission.as_ref().unwrap();
        assert_eq!(pending.request.call_id, "original-call");
        assert_eq!(pending.request.arguments["path"], "原始文件");
        assert_eq!(
            (
                pending.argument_scroll,
                pending.reviewed_through,
                pending.reviewed_to_end
            ),
            (0, 0, false)
        );
        assert!(app.pending_ask_user.is_some());
        assert!(matches!(
            decision_rx.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        assert!(matches!(
            answer_rx.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        drop(app);
        clat_core::test_support::cleanup_tree(&root);
    }

    #[test]
    fn dual_clipboard_copy_commands_and_theme_switching_work_locally() {
        use std::sync::Mutex;
        static OSC_CAPTURED: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());
        static SYS_CAPTURED: Mutex<Vec<String>> = Mutex::new(Vec::new());
        fn record_osc(bytes: &[u8]) -> bool {
            OSC_CAPTURED.lock().unwrap().push(bytes.to_vec());
            true
        }
        fn record_sys(text: &str) -> bool {
            SYS_CAPTURED.lock().unwrap().push(text.to_owned());
            true
        }

        let (root, _) = clat_core::test_support::roots("tui-p0-copy-theme");
        std::fs::create_dir_all(&root).unwrap();
        let mut app =
            App::open_minimal(Project::new(root.clone()), Some(root.join("storage"))).unwrap();
        app.clipboard_writer = record_osc;
        app.system_clipboard_writer = record_sys;
        OSC_CAPTURED.lock().unwrap().clear();
        SYS_CAPTURED.lock().unwrap().clear();

        // 空对话时 `/copy` 给出提示，不写剪贴板。
        assert!(app.handle_local_presentation_command("/copy"));
        assert!(SYS_CAPTURED.lock().unwrap().is_empty());

        app.conversation.apply_run_event(&RunEvent::ModelRequested {
            provider: "p".into(),
            model: "m".into(),
            turn: 1,
        });
        app.conversation.apply_run_event(&RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::TextDelta {
                delta: "Answer:\n```rust\nfn main() {}\n```\nDone.".into(),
            },
        });

        assert!(app.handle_local_presentation_command("/copy code"));
        assert_eq!(
            SYS_CAPTURED.lock().unwrap().last().map(String::as_str),
            Some("fn main() {}")
        );
        assert!(
            !OSC_CAPTURED.lock().unwrap().is_empty(),
            "OSC 52 channel must fire alongside system clipboard"
        );

        assert!(app.handle_local_presentation_command("/copy"));
        assert_eq!(
            SYS_CAPTURED.lock().unwrap().last().map(String::as_str),
            Some("Answer:\n```rust\nfn main() {}\n```\nDone.")
        );

        // `/theme light` -> `/theme auto` 切换当前线程主题模式并标脏对话缓存。
        theme::set_detected_mode(theme::ThemeMode::Dark);
        assert!(app.handle_local_presentation_command("/theme light"));
        assert_eq!(theme::current_mode(), theme::ThemeMode::Light);
        assert!(app.handle_local_presentation_command("/theme auto"));
        assert_eq!(theme::current_mode(), theme::ThemeMode::Dark);

        drop(app);
        clat_core::test_support::cleanup_tree(&root);
    }

    #[test]
    fn tool_cards_show_human_readable_titles_and_keep_technical_id_in_details() {
        let mut conv = crate::tui::conversation::ConversationModel::new();
        conv.set_locale(LocaleContext::new(
            clat_core::client_ports::presentation::Locale::Simplified,
        ));
        conv.open_tool_card(
            "call-1".into(),
            "read_file".into(),
            serde_json::json!({"path": "src/main.rs"}),
        );
        let collapsed: Vec<String> = conv
            .visible_lines(0, 100, 80, ToolCardVisibility::Collapsed)
            .into_iter()
            .map(|l| l.to_string())
            .collect();
        let collapsed_joined = collapsed.join("\n");
        assert!(
            collapsed_joined.contains("读取文件"),
            "collapsed heading must be localized human label: {collapsed_joined}"
        );
        assert!(
            !collapsed_joined.contains("read_file"),
            "collapsed primary label must not expose raw snake_case identifier: {collapsed_joined}"
        );

        let expanded = conv
            .visible_lines(0, 100, 80, ToolCardVisibility::Expanded)
            .into_iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            expanded.contains("技术名称：read_file"),
            "expanded details must preserve raw technical identifier: {expanded}"
        );
    }

    #[test]
    fn copy_code_only_inspects_latest_assistant_reply_and_reports_dual_clipboard_failure() {
        use std::sync::Mutex;
        static SYS_LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());
        fn record_sys(text: &str) -> bool {
            SYS_LOG.lock().unwrap().push(text.to_owned());
            true
        }
        fn fail_osc(_: &[u8]) -> bool {
            false
        }
        fn fail_sys(_: &str) -> bool {
            false
        }

        let (root, _) = clat_core::test_support::roots("tui-p0-copy-latest-only");
        std::fs::create_dir_all(&root).unwrap();
        let mut app =
            App::open_minimal(Project::new(root.clone()), Some(root.join("storage"))).unwrap();
        app.clipboard_writer = fail_osc;
        app.system_clipboard_writer = record_sys;
        SYS_LOG.lock().unwrap().clear();

        // 第一条回复包含旧代码块，随后第二条（最新）回复用纯文本纠正。
        app.conversation.apply_run_event(&RunEvent::ModelRequested {
            provider: "p".into(),
            model: "m".into(),
            turn: 1,
        });
        app.conversation.apply_run_event(&RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::TextDelta {
                delta: "Try this:\n```bash\necho old_command\n```".into(),
            },
        });
        app.conversation
            .settle_streamed_output("Try this:\n```bash\necho old_command\n```");
        app.conversation.push_user("wait, is that safe?".into());
        app.conversation.apply_run_event(&RunEvent::ModelRequested {
            provider: "p".into(),
            model: "m".into(),
            turn: 2,
        });
        app.conversation.apply_run_event(&RunEvent::ModelStream {
            turn: 2,
            event: ModelEvent::TextDelta {
                delta: "Do not run that command; check manually.".into(),
            },
        });
        app.conversation
            .settle_streamed_output("Do not run that command; check manually.");

        // `/copy code` 必须拒绝回溯旧回复，提示无代码块且不改写剪贴板。
        assert!(app.handle_local_presentation_command("/copy code"));
        assert!(
            SYS_LOG.lock().unwrap().is_empty(),
            "/copy code must not copy code from an earlier assistant reply"
        );
        assert_eq!(app.status, app.locale.text("tui.copy_no_code_block"));

        // 当 OSC 52 与系统剪贴板双双失败时，`/copy` 必须如实报告复制失败。
        app.system_clipboard_writer = fail_sys;
        assert!(app.handle_local_presentation_command("/copy"));
        assert_eq!(app.status, app.locale.text("tui.copy_failed"));

        drop(app);
        clat_core::test_support::cleanup_tree(&root);
    }
}
