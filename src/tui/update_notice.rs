//! Background release discovery and idle Ctrl+U upgrade handoff for the TUI.
use super::*;
use clat_core::client_ports::upgrade::discovery;

pub(super) fn start(sender: SyncSender<UiEvent>) -> mpsc::Sender<()> {
    let (stop, stopped) = mpsc::channel();
    thread::spawn(move || {
        let preferences = discovery::desktop_preferences_path();
        let mut delay = discovery::INITIAL_DELAY;
        let mut shown = None;
        while stopped.recv_timeout(delay) == Err(mpsc::RecvTimeoutError::Timeout) {
            delay = discovery::CHECK_INTERVAL;
            let latest = if preferences
                .as_deref()
                .is_none_or(discovery::automatic_checks_enabled)
            {
                let Ok(metadata) = discovery::fetch_release_metadata() else {
                    continue;
                };
                discovery::notify_observed_release(
                    preferences.as_deref(),
                    &metadata,
                    env!("CARGO_PKG_VERSION"),
                );
                let Ok(version) =
                    discovery::newer_formal_version(&metadata, env!("CARGO_PKG_VERSION"))
                else {
                    continue;
                };
                version.map(str::to_owned)
            } else {
                None
            };
            if latest != shown {
                shown = latest.clone();
                if sender.send(UiEvent::UpdateNotice(latest)).is_err() {
                    break;
                }
            }
        }
    });
    stop
}

impl App {
    pub(super) fn upgrade_available_in_composer(&self) -> bool {
        self.update_version.is_some()
            && !self.has_upgrade_draft()
            && !self.upgrade_blocked_by_active_work()
    }

    fn has_upgrade_draft(&self) -> bool {
        !self.input.text().is_empty()
            || !self.attachments.is_empty()
            || self.clipboard_image_pending
    }

    pub(super) fn handle_upgrade_key(&mut self, key: KeyEvent) -> bool {
        // 只在刚打开、发现新版本、输入框空着且没有选中对话时接管 Ctrl+U。
        // 有草稿时仍删到行首；选中对话时仍翻半页。
        if !self.bindings.matches(keymap::Action::Upgrade, key)
            || self.update_version.is_none()
            || self.has_upgrade_draft()
            || self.layout.block_focus.is_some()
        {
            return false;
        }
        self.start_signed_upgrade();
        true
    }

    pub(super) fn start_signed_upgrade(&mut self) {
        if self.update_version.is_none() {
            self.flash_message(UiMessage::new("tui.upgrade_none"));
            return;
        }
        if self.upgrade_blocked_by_active_work() {
            self.flash_message(UiMessage::new("tui.upgrade_busy"));
            return;
        }
        self.upgrade_on_exit = true;
        self.should_quit = true;
    }

    pub(super) fn exit_outcome(&self) -> TuiExit {
        if self.upgrade_on_exit {
            TuiExit::Upgrade(self.locale)
        } else {
            TuiExit::Done
        }
    }

    fn upgrade_blocked_by_active_work(&self) -> bool {
        self.running
            || self
                .compact_handle
                .as_ref()
                .is_some_and(|handle| !handle.is_finished())
    }
}

#[cfg(all(test, feature = "runtime-tests"))]
mod tests {
    use super::*;
    use crate::tui::snapshot_tests::Harness;
    use clat_core::client_ports::presentation::Locale;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn render_lines(app: &mut App, width: u16, height: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
        terminal.draw(|frame| app.draw(frame)).expect("draw frame");
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| {
                let mut line = String::new();
                let mut x = 0;
                while x < width {
                    let symbol = buffer[(x, y)].symbol();
                    line.push_str(symbol);
                    x += UnicodeWidthStr::width(symbol).max(1) as u16;
                }
                line
            })
            .collect()
    }

    #[test]
    fn ctrl_u_without_update_notice_is_noop_and_does_not_type_into_composer() {
        let mut harness = Harness::trusted("ctrl-u-no-update", 100, 24);
        let before = render_lines(&mut harness.app, 100, 24);
        assert!(
            before.iter().all(|line| !line.contains("Ctrl+U")),
            "composer must not show Ctrl+U hint before an update is discovered"
        );
        harness.key_with_modifiers(KeyCode::Char('u'), KeyModifiers::CONTROL);
        assert!(!harness.app.should_quit);
        assert!(matches!(harness.app.exit_outcome(), TuiExit::Done));
        assert_eq!(harness.app.input.text(), "");
    }

    #[test]
    fn update_notice_prioritizes_upgrade_in_the_idle_footer() {
        let mut harness = Harness::trusted("ctrl-u-footer-priority", 100, 24);
        harness.event(UiEvent::UpdateNotice(Some("9.9.9".into())));
        assert_eq!(
            harness.app.bottom_shortcut_hints().first().unwrap().caption,
            "tui.shortcuts_upgrade"
        );
    }

    #[test]
    fn update_notice_keeps_release_version_in_the_header_and_shortcut_in_the_footer() {
        let mut harness = Harness::trusted("ctrl-u-composer-hint", 100, 24);
        harness.event(UiEvent::UpdateNotice(Some("9.9.9".into())));

        for locale in [Locale::English, Locale::Simplified, Locale::Traditional] {
            harness.app.locale = LocaleContext::new(locale);
            let lines = render_lines(&mut harness.app, 100, 24);
            let header = lines[..3].join("\n");
            let composer_y = harness.app.input_area.y as usize;
            let upgrade = format!(
                "Ctrl+U {}",
                harness.app.locale.text("tui.shortcuts_upgrade")
            );
            let version = harness
                .app
                .locale
                .render(&UiMessage::new("tui.update_available").arg("version", "9.9.9"));
            assert!(header.contains(&version), "header keeps release notice");
            assert!(
                lines
                    .last_chunk::<3>()
                    .unwrap()
                    .iter()
                    .any(|line| line.trim_start().starts_with(&upgrade)),
                "the footer gives the available update priority"
            );
            assert!(!lines[composer_y].contains(&upgrade));
        }
    }

    #[test]
    fn ctrl_u_preserves_attachment_drafts_and_clipboard_paste_in_progress() {
        let mut harness = Harness::trusted("ctrl-u-attachment-draft", 100, 24);
        harness.event(UiEvent::UpdateNotice(Some("9.9.9".into())));
        harness.app.clipboard_image_pending = true;
        harness.key_with_modifiers(KeyCode::Char('u'), KeyModifiers::CONTROL);
        assert!(!harness.app.should_quit);
        harness.app.clipboard_image_pending = false;
        let path = harness.project_root.join("draft.png");
        harness.app.attachments.add_unchecked_for_test(path.clone());
        assert!(!harness.app.upgrade_available_in_composer());
        harness.key_with_modifiers(KeyCode::Char('u'), KeyModifiers::CONTROL);
        assert!(!harness.app.should_quit);
        assert_eq!(harness.app.attachments.paths(), vec![path]);
    }

    #[test]
    fn idle_ctrl_u_exits_with_upgrade_and_active_locale_while_ctrl_c_exits_normally() {
        let mut harness = Harness::trusted("ctrl-u-idle-upgrade", 100, 24);
        harness.event(UiEvent::UpdateNotice(Some("9.9.9".into())));
        let zh = LocaleContext::new(Locale::Simplified);
        harness.app.locale = zh;
        harness.key_with_modifiers(KeyCode::Char('u'), KeyModifiers::CONTROL);
        assert!(harness.app.should_quit);
        assert!(matches!(
            harness.app.exit_outcome(),
            TuiExit::Upgrade(active) if active.locale == Locale::Simplified
        ));

        // 即使检测到新版本，普通 Ctrl+C 仍走普通退出而不触发升级。
        let mut normal = Harness::trusted("ctrl-c-normal-with-update", 100, 24);
        normal.event(UiEvent::UpdateNotice(Some("9.9.9".into())));
        normal.key_with_modifiers(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert!(normal.app.should_quit);
        assert!(matches!(normal.app.exit_outcome(), TuiExit::Done));
    }

    #[test]
    fn ctrl_u_refuses_upgrade_while_running_and_yields_to_modal_dialogs() {
        let mut harness = Harness::trusted("ctrl-u-busy-and-modal", 100, 24);
        harness.event(UiEvent::UpdateNotice(Some("9.9.9".into())));
        harness.app.running = true;
        let lines = render_lines(&mut harness.app, 100, 24);
        let composer_top = &lines[harness.app.input_area.y as usize];
        assert!(
            !composer_top.contains("Ctrl+U"),
            "running composer keeps steering title without upgrade hint"
        );
        harness.key_with_modifiers(KeyCode::Char('u'), KeyModifiers::CONTROL);
        assert!(!harness.app.should_quit);
        assert!(
            harness.app.status.contains("Ctrl+U") || harness.app.status.contains("升级"),
            "status explains that an active task blocks Ctrl+U upgrade: {}",
            harness.app.status
        );

        harness.app.running = false;
        harness.app.info_dialog = Some(InfoDialog::new(InfoDialogKind::Help));
        harness.key_with_modifiers(KeyCode::Char('u'), KeyModifiers::CONTROL);
        assert!(!harness.app.should_quit);
        assert!(matches!(harness.app.exit_outcome(), TuiExit::Done));
    }

    #[test]
    fn ctrl_u_edits_non_empty_draft_and_upgrades_only_when_composer_is_empty() {
        let mut harness = Harness::trusted("ctrl-u-draft-vs-upgrade", 100, 24);
        harness.event(UiEvent::UpdateNotice(Some("9.9.9".into())));

        // 存在更新提示且输入框有草稿时：Ctrl+U 只删至行首，绝不退出升级。
        harness.app.input.insert_str("keep editing");
        harness.key_with_modifiers(KeyCode::Char('u'), KeyModifiers::CONTROL);
        assert!(
            !harness.app.should_quit,
            "Ctrl+U with a non-empty draft must not quit for upgrade"
        );
        assert!(matches!(harness.app.exit_outcome(), TuiExit::Done));
        assert_eq!(harness.app.input.text(), "");

        // 草稿删空后，空闲的 Ctrl+U 才进入升级退出。
        harness.key_with_modifiers(KeyCode::Char('u'), KeyModifiers::CONTROL);
        assert!(harness.app.should_quit);
        assert!(matches!(harness.app.exit_outcome(), TuiExit::Upgrade(_)));
    }
}
