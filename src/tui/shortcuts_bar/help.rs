use super::{Group, HELP_INTRODUCED, HelpIntro, Hint, ShortcutContext, capsules, hint};
use crate::tui::keymap::{Action, Bindings};
use crate::tui::popup::{DialogSize, paint_dialog, truncate_display_width, wrap_text};
use crate::tui::{App, Frame, KeyCode, KeyEvent, KeyModifiers, Line, Paragraph, Rect, Span, theme};
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use unicode_width::UnicodeWidthStr;

pub(in crate::tui) struct Help {
    current: Vec<Hint>,
    group: &'static str,
    all: bool,
    query: String,
    offset: usize,
    page: usize,
    last_offset: usize,
    viewport: Rect,
}

impl App {
    pub(in crate::tui) fn load_shortcut_bindings(&mut self) {
        use clat_core::client_ports::presentation::{
            load_ui_preferences, terminal_preferences_path,
        };
        let path = self
            .appearance
            .path
            .clone()
            .map_or_else(terminal_preferences_path, Ok);
        let result = path
            .and_then(|path| load_ui_preferences(&path))
            .and_then(|preferences| {
                self.shortcut_help_intro = if preferences[HELP_INTRODUCED].as_bool() == Some(true) {
                    HelpIntro::Finished
                } else {
                    HelpIntro::Pending
                };
                Bindings::with_overrides(preferences.get("keybindings"))
            });
        match result {
            Ok(bindings) => self.bindings = bindings,
            Err(error) => {
                self.bindings = Bindings::default();
                self.flash_message(
                    crate::tui::UiMessage::new("tui.shortcuts_invalid").arg("error", error),
                );
            }
        }
    }

    pub(in crate::tui) fn handle_shortcuts_help_key(&mut self, key: KeyEvent) -> bool {
        if let Some(help) = self.shortcuts_help.as_mut() {
            match key.code {
                KeyCode::Esc => self.shortcuts_help = None,
                KeyCode::Tab | KeyCode::BackTab => {
                    help.all = !help.all;
                    help.offset = 0;
                }
                KeyCode::Up => help.offset = help.offset.saturating_sub(1),
                KeyCode::Down => help.offset = (help.offset + 1).min(help.last_offset),
                KeyCode::PageUp => help.offset = help.offset.saturating_sub(help.page),
                KeyCode::PageDown => help.offset = (help.offset + help.page).min(help.last_offset),
                KeyCode::Backspace => {
                    help.query.pop();
                    help.offset = 0;
                }
                KeyCode::Char(ch)
                    if !key.modifiers.intersects(
                        KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER,
                    ) =>
                {
                    help.push(&ch.to_string())
                }
                _ => {}
            }
            return true;
        }
        if !self.bindings.matches(Action::Help, key) {
            return false;
        }
        self.open_shortcuts_help();
        true
    }

    pub(in crate::tui) fn open_shortcuts_help(&mut self) {
        self.record_shortcut_help_intro();
        self.finish_shortcut_help_intro();
        self.shortcuts_help = Some(Help {
            current: self.current_help_hints(),
            group: self.current_shortcut_title(),
            all: false,
            query: String::new(),
            offset: 0,
            page: 1,
            last_offset: 0,
            viewport: Rect::default(),
        });
    }

    pub(in crate::tui) fn paste_shortcuts_help(&mut self, text: &str) {
        if let Some(help) = self.shortcuts_help.as_mut() {
            help.push(text);
        }
    }

    pub(in crate::tui) fn handle_shortcuts_help_mouse(&mut self, mouse: MouseEvent) {
        let Some(help) = self.shortcuts_help.as_mut() else {
            return;
        };
        let position = (mouse.column, mouse.row).into();
        self.layout.pointer = Some((mouse.column, mouse.row));
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left)
                if self.layout.close.get().contains(position) =>
            {
                self.shortcuts_help = None;
            }
            MouseEventKind::ScrollUp if help.viewport.contains(position) => {
                help.offset = help.offset.saturating_sub(3);
            }
            MouseEventKind::ScrollDown if help.viewport.contains(position) => {
                help.offset = help.offset.saturating_add(3).min(help.last_offset);
            }
            _ => {}
        }
    }

    pub(in crate::tui) fn draw_shortcuts_help(&mut self, frame: &mut Frame, area: Rect) {
        let pending = self.dsh_approval_open()
            || self.pending_permission.is_some()
            || self.pending_ask_user.is_some();
        let reference = self
            .shortcuts_help
            .as_ref()
            .and_then(|help| help.all.then(|| self.shortcut_reference()));
        let Some(help) = self.shortcuts_help.as_mut() else {
            return;
        };
        let size = if help.all {
            DialogSize::Reference
        } else {
            DialogSize::List
        };
        let width = size.inner_width(area);
        let current = [(help.group, help.current.clone())];
        let mut rows = help_rows(
            self.locale,
            reference.as_deref().unwrap_or(&current),
            &help.query,
            width,
        );
        if rows.is_empty() {
            rows.push(Line::from(self.locale.text("tui.shortcuts_no_matches")));
        }
        let layout = size.layout(area, 2, rows.len(), 1 + usize::from(pending));
        help.viewport = layout.body;
        help.page = usize::from(layout.body.height).max(1);
        help.last_offset = rows.len().saturating_sub(help.page);
        help.offset = help.offset.min(help.last_offset);

        self.layout.modal(layout.outer);
        paint_dialog(
            frame,
            layout.outer,
            self.locale.text("tui.shortcuts_title"),
            false,
        );
        frame.render_widget(Paragraph::new(help.header(self.locale, width)), layout.head);
        frame.render_widget(
            Paragraph::new(
                rows.into_iter()
                    .skip(help.offset)
                    .take(help.page)
                    .collect::<Vec<_>>(),
            ),
            layout.body,
        );
        frame.render_widget(
            Paragraph::new(help.footer(self.locale, pending, width, layout.footer.height)),
            layout.footer,
        );
        self.layout.draw_close(frame);
    }
}

fn help_rows(
    locale: crate::tui::LocaleContext,
    groups: &[Group],
    query: &str,
    width: usize,
) -> Vec<Line<'static>> {
    let query = query.to_lowercase();
    let key_width = groups
        .iter()
        .flat_map(|(_, entries)| entries)
        .map(|hint| hint.key.width())
        .max()
        .unwrap_or(0);
    let action_column = (key_width + 2).min(width);
    let mut rows = Vec::new();
    for (group, entries) in groups {
        let group = locale.text(group);
        let matches_group = group.to_lowercase().contains(&query);
        let first = rows.len();
        for Hint { key, caption, .. } in entries {
            let action = locale.text(caption);
            if matches_group
                || key.to_lowercase().contains(&query)
                || action.to_lowercase().contains(&query)
            {
                push_help_entry(&mut rows, key, action, width, action_column);
            }
        }
        if rows.len() > first {
            if first > 0 {
                rows.insert(first, Line::default());
            }
            rows.insert(
                first + usize::from(first > 0),
                Line::styled(group, theme::style(theme::Role::Dim)),
            );
        }
    }
    rows
}

fn push_help_entry(
    rows: &mut Vec<Line<'static>>,
    key: &str,
    action: &str,
    width: usize,
    action_column: usize,
) {
    let key_style = theme::style(theme::Role::Bold);
    let action_width = width.saturating_sub(action_column);
    if action_width < 10 {
        rows.extend(
            wrap_text(key, width.max(1))
                .into_iter()
                .map(|line| Line::styled(line, key_style)),
        );
        rows.extend(
            wrap_text(action, width.saturating_sub(2).max(1))
                .into_iter()
                .map(|line| Line::from(format!("  {line}"))),
        );
        return;
    }
    for (index, line) in wrap_text(action, action_width).into_iter().enumerate() {
        let label = if index == 0 { key } else { "" };
        let pad = " ".repeat(action_column.saturating_sub(label.width()));
        rows.push(Line::from(vec![
            Span::styled(label.to_owned(), key_style),
            Span::raw(pad),
            Span::raw(line),
        ]));
    }
}

impl Help {
    fn header(&self, locale: crate::tui::LocaleContext, width: usize) -> Vec<Line<'static>> {
        let tab = |key, active| {
            Span::styled(
                locale.text(key),
                theme::style(if active {
                    theme::Role::Bold
                } else {
                    theme::Role::Dim
                }),
            )
        };
        let prefix = locale.text("tui.shortcuts_query");
        let value = if self.query.is_empty() {
            locale.text("tui.shortcuts_filter_placeholder")
        } else {
            &self.query
        };
        vec![
            Line::from(vec![
                tab("tui.shortcuts_current", !self.all),
                Span::raw("  /  "),
                tab("tui.shortcuts_all", self.all),
            ]),
            Line::from(vec![
                Span::raw(format!("{prefix}  ")),
                Span::styled(
                    truncate_display_width(value, width.saturating_sub(prefix.width() + 2)),
                    theme::style(if self.query.is_empty() {
                        theme::Role::Dim
                    } else {
                        theme::Role::Bold
                    }),
                ),
            ]),
        ]
    }

    fn footer(
        &self,
        locale: crate::tui::LocaleContext,
        pending: bool,
        width: usize,
        height: u16,
    ) -> Vec<Line<'static>> {
        let decorated = |key| Line::styled(locale.text(key), theme::style(theme::Role::Dim));
        let controls = if self.last_offset > 0 {
            "tui.shortcuts_help_keys"
        } else {
            "tui.shortcuts_help_close"
        };
        let controls = if locale.text(controls).width() <= width {
            controls
        } else {
            "tui.esc_close"
        };
        match (pending, height) {
            (true, 0 | 1) => vec![decorated("tui.shortcuts_help_pending")],
            (true, _) => vec![
                decorated("tui.shortcuts_help_pending_short"),
                decorated(controls),
            ],
            (false, _) => vec![decorated(controls)],
        }
    }

    fn push(&mut self, text: &str) {
        let left = 128usize.saturating_sub(self.query.chars().count());
        self.query
            .extend(text.chars().filter(|ch| !ch.is_control()).take(left));
        self.offset = 0;
    }
}

pub(super) fn base_hints(context: ShortcutContext, bindings: &Bindings) -> Vec<Hint> {
    if context == ShortcutContext::Composer {
        // macOS Option+E is a dead key and does not arrive as Alt+E.
        // The draft editor remains available as /editor.
        let actions = [
            Action::Palette,
            Action::Workbench,
            Action::Resume,
            Action::NewSession,
            Action::Stash,
        ];
        return actions
            .into_iter()
            .flat_map(|action| action_hints(bindings, action))
            .collect();
    }
    capsules(context)
        .iter()
        .map(|capsule| hint(capsule.key, capsule.label))
        .collect()
}

pub(in crate::tui) fn action_hints(
    bindings: &Bindings,
    action: Action,
) -> impl Iterator<Item = Hint> + '_ {
    bindings
        .keys(action)
        .iter()
        .enumerate()
        .map(move |(index, chord)| Hint {
            key: chord.label(),
            caption: action.label(),
            alternate: index != 0,
            emphasized: action == Action::Upgrade,
        })
}

#[cfg(all(test, feature = "runtime-tests"))]
mod tests {
    use super::*;
    use crate::tui::snapshot_tests::Harness;
    use serde_json::json;

    #[test]
    fn shortcuts_help_is_a_content_sized_layer_and_mouse_close_stays_local() {
        let mut tui = Harness::trusted("shortcut-help-layout", 200, 50);
        tui.app.input.insert_str("visible draft behind help");
        tui.key(KeyCode::F(1));
        assert!(tui.draw_projection().contains("visible draft behind help"));
        let original = tui.app.shortcuts_help.as_ref().unwrap().viewport;
        assert!(!original.is_empty());
        tui.event(crate::tui::UiEvent::Terminal(
            crossterm::event::Event::Paste("zzzz-no-key-or-action".into()),
        ));
        tui.draw_projection();
        let help = tui.app.shortcuts_help.as_ref().unwrap();
        assert!(help.viewport.height < original.height);
        assert_eq!(help.last_offset, 0);
        let close = tui.app.layout.close.get();
        assert!(!close.is_empty());
        tui.event(crate::tui::UiEvent::Terminal(
            crossterm::event::Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: close.x,
                row: close.y,
                modifiers: KeyModifiers::NONE,
            }),
        ));
        assert!(tui.app.shortcuts_help.is_none());
        assert_eq!(tui.app.input.text(), "visible draft behind help");
    }

    #[test]
    fn shortcuts_help_last_page_stays_reachable_after_resize() {
        use ratatui::{Terminal, backend::TestBackend};
        let mut tui = Harness::trusted("shortcut-help-resize", 200, 50);
        tui.key(KeyCode::F(1));
        tui.key(KeyCode::Tab);
        for (width, height) in [(200, 50), (120, 32), (80, 24), (60, 16)] {
            tui.terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            tui.draw_projection();
            let help = tui.app.shortcuts_help.as_ref().unwrap();
            assert!(help.viewport.width > 0 && help.viewport.height > 0);
            let last = help.last_offset;
            for _ in 0..last.div_ceil(help.page) {
                tui.key(KeyCode::PageDown);
            }
            assert_eq!(tui.app.shortcuts_help.as_ref().unwrap().offset, last);
            tui.key(KeyCode::Up);
            assert_eq!(
                tui.app.shortcuts_help.as_ref().unwrap().offset,
                last.saturating_sub(1)
            );
        }
    }

    #[test]
    fn shortcuts_bar_full_footer_leaves_help_to_the_key_binding() {
        let mut tui = Harness::trusted("shortcut-full-footer", 160, 24);
        tui.app.input.insert_str("A draft");
        assert!(!tui.draw_projection().contains("F1 "));
        tui.key(KeyCode::F(1));
        assert!(tui.app.shortcuts_help.is_some());
    }

    #[test]
    fn shortcuts_bar_first_visit_introduces_help_once_and_preserves_preferences() {
        use clat_core::client_ports::presentation::{load_ui_preferences, save_ui_preferences};
        let mut first = Harness::trusted("shortcut-intro-first", 160, 24);
        let preferences = first.storage_root.join("ui/terminal.json");
        let keybindings = json!({"conversation.find": ["F10"]});
        save_ui_preferences(&preferences, &json!({"keybindings": keybindings})).unwrap();
        first.app.appearance.path = Some(preferences.clone());
        first.app.load_shortcut_bindings();
        assert!(first.draw_projection().contains("F1 "));

        first.key(KeyCode::Char('x'));
        assert_eq!(first.app.input.text(), "x");
        assert!(!first.draw_projection().contains("F1 "));
        assert_eq!(
            load_ui_preferences(&preferences).unwrap()["keybindings"],
            keybindings
        );

        let mut reopened = Harness::trusted("shortcut-intro-reopen", 160, 24);
        reopened.app.appearance.path = Some(preferences);
        reopened.app.load_shortcut_bindings();
        assert!(!reopened.draw_projection().contains("F1 "));
    }

    #[test]
    fn shortcuts_bar_offers_help_at_startup_without_accepting_trust() {
        let mut tui = crate::tui::snapshot_tests::harness("shortcut-early-help", 80, 24, false);
        assert!(tui.draw_projection().contains("F1"));
        tui.key(KeyCode::F(1));
        assert_eq!(
            tui.app.shortcuts_help.as_ref().unwrap().group,
            "tui.shortcuts_trust"
        );
        tui.key(KeyCode::Esc);
        assert!(tui.app.trust_prompt);
    }

    #[test]
    fn shortcuts_bar_file_picker_hides_insert_if_the_completion_is_stale() {
        let mut tui = Harness::trusted("shortcut-stale-completion", 100, 24);
        tui.app.input.insert_str("@new");
        let picker = &mut tui.app.p1.file_picker;
        picker.open = true;
        picker.token_end = 4;
        picker.query = "old".into();
        picker.candidates.push("old.txt".into());
        let has_insert = |app: &App| {
            app.current_help_hints()
                .iter()
                .any(|hint| hint.caption == "tui.shortcuts_insert")
        };
        assert!(!has_insert(&tui.app));
        tui.key(KeyCode::Enter);
        assert_eq!(tui.app.input.text(), "@new");
        assert!(!tui.app.running);
        tui.app.p1.file_picker.candidates = vec!["new.txt".into()];
        assert!(has_insert(&tui.app));
        tui.key(KeyCode::Enter);
        assert_eq!(tui.app.input.text(), "@new.txt ");
    }

    #[test]
    fn shortcuts_bar_focused_block_keeps_its_enter_and_escape_during_a_run() {
        let mut tui = Harness::trusted("shortcut-block-running", 100, 24);
        tui.app.running = true;
        tui.app.input.insert_str("queued draft");
        tui.app.layout.block_focus = Some(1);
        let items = tui.app.current_help_hints();
        assert!(
            items
                .iter()
                .any(|hint| hint.key == "Enter" && hint.caption == "tui.shortcut_enlarge")
        );
        assert!(
            items
                .iter()
                .any(|hint| hint.key == "Esc" && hint.caption == "tui.shortcut_focus_input")
        );
        tui.key(KeyCode::Esc);
        assert!(tui.app.layout.block_focus.is_none());
        assert_eq!(tui.app.input.text(), "queued draft");
    }

    #[test]
    fn shortcuts_bar_workbench_help_names_the_current_pane_and_lists_other_panes() {
        let mut tui = Harness::trusted("shortcut-workbench", 100, 24);
        tui.key(KeyCode::F(6));
        tui.key(KeyCode::Char('2'));
        tui.key(KeyCode::F(1));
        let help = tui.app.shortcuts_help.as_ref().unwrap();
        assert_eq!(help.group, "tui.workbench_workflow");
        assert!(
            help.current
                .iter()
                .all(|hint| hint.caption != "tui.shortcuts_open")
        );
        tui.key(KeyCode::Tab);
        let groups = tui.app.shortcut_reference();
        assert!(
            groups
                .iter()
                .any(|(title, _)| *title == "tui.workbench_operations")
        );
        assert!(groups.iter().any(|(title, _)| *title == "tui.rewind_title"));
        tui.key(KeyCode::Esc);
        assert_eq!(tui.app.workbench_shortcut_title(), "tui.workbench_workflow");
    }

    #[test]
    fn shortcuts_bar_all_scenes_include_actions_from_closed_dialogs() {
        let mut tui = Harness::trusted("shortcut-dialog-reference", 100, 24);
        tui.key(KeyCode::F(1));
        tui.key(KeyCode::Tab);
        let groups = tui.app.shortcut_reference();
        for (surface, key, caption) in [
            ("tui.shortcuts_sessions", "F2", "tui.shortcuts_archived"),
            ("tui.shortcuts_models", "Shift+Tab", "tui.key_think"),
            (
                "tui.shortcuts_permissions",
                "Enter",
                "tui.shortcuts_confirm_full_access",
            ),
        ] {
            assert!(groups.iter().any(|(title, rows)| {
                *title == surface
                    && rows
                        .iter()
                        .any(|row| row.key == key && row.caption == caption)
            }));
        }
    }

    #[test]
    fn shortcuts_bar_remap_reaches_search_and_help_without_mutating_the_draft() {
        let mut tui = Harness::trusted("shortcut-find", 100, 24);
        let preferences = tui.storage_root.join("ui/terminal.json");
        clat_core::client_ports::presentation::save_ui_preferences(
            &preferences,
            &json!({"keybindings": {"conversation.find": ["F10"]}}),
        )
        .unwrap();
        tui.app.appearance.path = Some(preferences);
        tui.app.load_shortcut_bindings();
        assert!(
            tui.app
                .bottom_shortcut_hints()
                .iter()
                .any(|hint| hint.key == "F10" && hint.caption == Action::Find.label())
        );
        tui.key(KeyCode::Char('x'));
        tui.key(KeyCode::Char('y'));
        tui.key(KeyCode::Left);
        let cursor = tui.app.input.cursor();
        tui.key(KeyCode::F(1));
        let help = tui.app.shortcuts_help.as_ref().unwrap();
        assert!(
            help.current
                .iter()
                .any(|hint| hint.key == "F10" && hint.caption == Action::Find.label())
        );
        assert!(
            !help
                .current
                .iter()
                .any(|hint| hint.key == "Ctrl+F" && hint.caption == Action::Find.label())
        );
        tui.key(KeyCode::Esc);
        assert_eq!(tui.app.input.text(), "xy");
        assert_eq!(tui.app.input.cursor(), cursor);
        tui.key_with_modifiers(KeyCode::Char('f'), KeyModifiers::CONTROL);
        assert!(tui.app.discovery.find.is_none());
        tui.key(KeyCode::F(10));
        assert!(tui.app.discovery.find.is_some());
        assert_eq!(tui.app.input.text(), "xy");
    }

    #[test]
    fn shortcuts_help_does_not_mark_the_hidden_permission_request_as_read() {
        let mut tui = Harness::trusted("shortcut-help-hidden-review", 120, 32);
        tui.key(KeyCode::F(1));
        let (decision_tx, decision_rx) = std::sync::mpsc::channel();
        tui.event(crate::tui::UiEvent::Worker(crate::tui::WorkerMessage::PermissionRequest {
            request: crate::PermissionRequest {
                tool: "write_file".to_owned(),
                effect: crate::ToolEffect::Write,
                reason: "fixture".to_owned(),
                arguments: json!({"path": "report.txt", "content": "visible after help closes"}),
                call_id: "hidden-review".to_owned(),
            },
            decision_tx,
        }));
        tui.draw_projection();
        let pending = tui.app.pending_permission.as_ref().unwrap();
        assert_eq!(pending.reviewed_through, 0);
        assert!(!pending.reviewed_to_end);
        let close = tui.app.layout.close.get();
        tui.event(crate::tui::UiEvent::Terminal(
            crossterm::event::Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: close.x,
                row: close.y,
                modifiers: KeyModifiers::NONE,
            }),
        ));
        assert!(tui.app.pending_permission.is_some());
        assert!(decision_rx.try_recv().is_err());
        assert!(tui.draw_projection().contains("visible after help closes"));
    }

    #[test]
    fn shortcuts_bar_close_help_does_not_pass_escape_to_a_new_question() {
        let mut tui = Harness::trusted("shortcut-modal", 100, 24);
        tui.key(KeyCode::F(1));
        let (answer_tx, answer_rx) = std::sync::mpsc::channel();
        tui.event(crate::tui::UiEvent::Worker(
            crate::tui::WorkerMessage::AskUserRequest {
                question: crate::interaction::AskQuestion {
                    presentation: None,
                    question: "Continue?".to_owned(),
                    options: Vec::new(),
                    allow_custom: true,
                },
                answer_tx,
            },
        ));
        tui.key(KeyCode::Esc);
        assert!(tui.app.shortcuts_help.is_none());
        assert!(tui.app.pending_ask_user.is_some());
        assert!(answer_rx.try_recv().is_err());
    }
}
