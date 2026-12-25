use super::help::{action_hints, base_hints};
use super::{Group, Hint, ShortcutContext, hint};
use crate::tui::{App, keymap::Action};

fn settings_hints() -> Vec<Hint> {
    hints(&[
        ("↑/↓", "tui.shortcuts_select"),
        ("/", "tui.settings_filter_action"),
        ("Space", "tui.settings_toggle_action"),
        ("Enter", "tui.settings_edit_action"),
        ("d", "tui.settings_reset_action"),
        ("Esc", "tui.shortcuts_back"),
    ])
}

#[derive(Clone, Copy)]
pub(in crate::tui) enum Surface {
    Language,
    LinkPopover,
    Viewer,
    Trust,
    Approval,
    Question,
    Theme,
    Plugin,
    Palette,
    Info,
    PermissionMode,
    Rename,
    Session,
    ModelPicker,
    ModelEditor,
    Find,
    Command,
    File,
    Workbench,
    Worktree,
    Settings,
    DshSettings,
    DshMcp,
    DshJobs,
    DshSchedule,
    DshPluginManager,
    Followups,
    Conversation(ShortcutContext),
}

impl App {
    pub(super) fn shortcut_reference(&self) -> Vec<Group> {
        let groups = [
            Surface::Conversation(ShortcutContext::Composer),
            Surface::Conversation(ShortcutContext::Running),
            Surface::Conversation(ShortcutContext::Block),
            Surface::Viewer,
            Surface::Find,
            Surface::Palette,
            Surface::Command,
            Surface::File,
            Surface::Followups,
            Surface::Approval,
            Surface::Question,
            Surface::Trust,
            Surface::Session,
            Surface::Worktree,
            Surface::Settings,
            Surface::ModelPicker,
            Surface::ModelEditor,
            Surface::PermissionMode,
            Surface::Language,
            Surface::Theme,
            Surface::Plugin,
            Surface::Rename,
            Surface::Info,
        ];
        groups
            .into_iter()
            .map(|surface| (surface.title(), self.reference_hints(surface)))
            .chain(self.workbench_shortcut_reference())
            .collect()
    }

    fn reference_hints(&self, surface: Surface) -> Vec<Hint> {
        match surface {
            Surface::Conversation(ShortcutContext::Composer) => self.composer_reference_hints(),
            Surface::Conversation(ShortcutContext::Running) => {
                let mut items = hints(&[
                    ("Enter", "tui.shortcut_queue"),
                    ("Enter", "tui.shortcuts_promote"),
                    ("Ctrl+Enter", "tui.shortcut_steer"),
                    ("Esc", "tui.shortcut_stop"),
                    ("Esc", "tui.shortcuts_recall_steer"),
                ]);
                items.extend(self.action_rows(&[
                    Action::Round,
                    Action::ToolAtViewport,
                    Action::QueueAdd,
                    Action::QueueRecall,
                ]));
                items
            }
            Surface::Conversation(context) => base_hints(context, &self.bindings),
            Surface::Approval => self
                .action_rows(&[
                    Action::ApprovalContinue,
                    Action::ApprovalAllow,
                    Action::ApprovalReject,
                    Action::ApprovalReason,
                    Action::ApprovalLayout,
                    Action::ApprovalSubmitReason,
                    Action::ApprovalCloseReason,
                ])
                .collect(),
            Surface::Question => {
                let mut items = hints(&[
                    ("Enter", "tui.shortcuts_submit"),
                    ("↑/↓", "tui.shortcuts_select"),
                    ("Esc", "tui.shortcuts_back"),
                    ("PgUp/PgDn", "tui.shortcuts_page"),
                    ("r", "tui.shortcuts_retry"),
                ]);
                items.extend(action_hints(&self.bindings, Action::QuestionLayout));
                items
            }
            Surface::Find => hints(&[
                ("Enter", "tui.shortcuts_next"),
                ("Shift+Enter", "tui.shortcuts_prev"),
                ("Esc", "tui.shortcuts_close"),
                ("Alt+L", "tui.shortcuts_older"),
            ]),
            Surface::Palette => hints(&[
                ("Enter", "tui.shortcuts_execute"),
                ("↑/↓", "tui.shortcuts_select"),
                ("Esc", "tui.shortcuts_close"),
                ("Tab", "tui.shortcuts_insert"),
                ("Ctrl+N", "tui.shortcuts_next"),
            ]),
            Surface::Command | Surface::File => hints(&[
                ("Enter/Tab", "tui.shortcuts_insert"),
                ("↑/↓", "tui.shortcuts_select"),
                ("Esc", "tui.shortcuts_close"),
            ]),
            Surface::Plugin => {
                let mut items = surface.dialog_reference_hints();
                items.extend(self.plugin_reference_hints());
                items
            }
            Surface::Worktree => hints(&[
                ("↑/↓", "tui.shortcuts_select"),
                ("Enter", "worktree.open_or_restore"),
                ("Alt+N", "worktree.new"),
                ("Alt+D", "tui.shortcuts_remove"),
                ("Alt+C", "worktree.carry"),
                ("Alt+B", "worktree.existing_branch"),
                ("Alt+F", "worktree.fork"),
                ("Alt+O", "worktree.open_checkout"),
                ("Esc", "tui.shortcuts_back"),
            ]),
            Surface::Settings => settings_hints(),
            surface => surface.dialog_reference_hints(),
        }
    }

    fn composer_reference_hints(&self) -> Vec<Hint> {
        let mut items = base_hints(ShortcutContext::Composer, &self.bindings);
        items.extend(action_hints(&self.bindings, Action::Find));
        items.extend(action_hints(&self.bindings, Action::Resume));
        items.extend(action_hints(&self.bindings, Action::NewSession));
        items.extend(action_hints(&self.bindings, Action::Stash));
        if self.dock_allowed_for_width() {
            items.extend(action_hints(&self.bindings, Action::DockToggle));
            items.extend(action_hints(&self.bindings, Action::DockFocus));
        }
        items.extend(hints(&[
            ("Enter", "tui.shortcuts_submit"),
            ("Shift+Enter", "tui.key_newline"),
            ("@", "tui.shortcuts_file_reference"),
            ("Ctrl+W", "tui.shortcuts_delete_word"),
            ("Ctrl+U", "tui.shortcuts_delete_start"),
        ]));
        items.extend(self.action_rows(&[
            Action::Suggestion,
            Action::Followups,
            Action::QueueRecall,
            Action::Round,
            Action::ToolCards,
            Action::ToolAtViewport,
            Action::Reasoning,
            Action::Compaction,
        ]));
        items
    }

    pub(super) fn current_shortcut_title(&self) -> &'static str {
        match self.shortcut_surface() {
            Surface::Workbench => self.workbench_shortcut_title(),
            surface => surface.title(),
        }
    }

    fn action_rows<'a>(&'a self, actions: &'a [Action]) -> impl Iterator<Item = Hint> + 'a {
        actions
            .iter()
            .flat_map(|&action| action_hints(&self.bindings, action))
    }

    pub(super) fn shortcut_surface(&self) -> Surface {
        if self.language_picker.is_some() {
            Surface::Language
        } else if self.layout.link_popover.is_some() {
            Surface::LinkPopover
        } else if self.viewer_active() {
            Surface::Viewer
        } else if self.trust_prompt {
            Surface::Trust
        } else if let Some(surface) = self.modal_shortcut_surface() {
            surface
        } else if self.discovery.find.is_some() {
            Surface::Find
        } else if self.discovery.picker.is_some() {
            Surface::Command
        } else if self.p1.file_picker.open {
            Surface::File
        } else if self.workbench_has_key_focus() {
            Surface::Workbench
        } else if self.conversation.followup_focus() == Some(true) {
            Surface::Followups
        } else {
            Surface::Conversation(self.shortcut_context())
        }
    }

    pub(in crate::tui) fn modal_shortcut_surface(&self) -> Option<Surface> {
        [
            (
                self.dsh_approval_open() || self.pending_permission.is_some(),
                Surface::Approval,
            ),
            (self.pending_ask_user.is_some(), Surface::Question),
            (self.worktree_panel.is_some(), Surface::Worktree),
            (self.settings.is_some(), Surface::Settings),
            (self.dsh_settings_open(), Surface::DshSettings),
            (self.dsh_mcp_open(), Surface::DshMcp),
            (self.dsh_jobs_open(), Surface::DshJobs),
            (self.dsh_schedule_open(), Surface::DshSchedule),
            (self.dsh_plugin_manager_open(), Surface::DshPluginManager),
            (self.theme_picker.is_some(), Surface::Theme),
            (self.plugins.dialog.is_some(), Surface::Plugin),
            (self.command_palette_active(), Surface::Palette),
            (self.info_dialog.is_some(), Surface::Info),
            (self.permission_picker.is_some(), Surface::PermissionMode),
            (self.rename_dialog.is_some(), Surface::Rename),
            (self.session_picker.is_some(), Surface::Session),
            (self.picker.is_some(), Surface::ModelPicker),
            (self.editor.is_some(), Surface::ModelEditor),
        ]
        .into_iter()
        .find_map(|(open, surface)| open.then_some(surface))
    }

    pub(in crate::tui) fn current_help_hints(&self) -> Vec<Hint> {
        match self.shortcut_surface() {
            Surface::Approval if self.dsh_approval_open() => self.dsh_approval_shortcut_hints(),
            Surface::Approval => self.approval_shortcut_hints(),
            Surface::Question => self.question_shortcut_hints(),
            Surface::Workbench => self.workbench_shortcuts(),
            Surface::Worktree => self.worktree_shortcut_hints(),
            Surface::Settings => match self.settings_editing() {
                None => settings_hints(),
                Some(reset) => {
                    let mut keys =
                        hints(&[("Enter", "common.confirm"), ("Esc", "tui.shortcuts_back")]);
                    if !reset {
                        keys.insert(0, hint("↑/↓", "tui.shortcuts_select"));
                    }
                    keys
                }
            },
            Surface::Plugin => self.plugin_shortcut_hints(),
            Surface::PermissionMode => self
                .permission_picker
                .as_ref()
                .map_or_else(Vec::new, |picker| picker.shortcut_hints()),
            Surface::Session => self
                .session_picker
                .as_ref()
                .map_or_else(Vec::new, |picker| picker.shortcut_hints()),
            Surface::File => self.file_shortcut_hints(),
            Surface::Command => self.command_shortcut_hints(),
            Surface::Palette => self.palette_shortcut_hints(),
            Surface::Find => self.find_shortcut_hints(),
            Surface::ModelPicker => self
                .picker
                .as_ref()
                .map_or_else(Vec::new, |picker| picker.shortcut_hints()),
            Surface::ModelEditor => self
                .editor
                .as_ref()
                .map_or_else(Vec::new, |editor| editor.shortcut_hints()),
            Surface::Info => self.information_shortcut_hints(),
            Surface::Conversation(context) => self.conversation_shortcut_hints(context),
            surface => surface.common_hints(),
        }
    }

    fn approval_shortcut_hints(&self) -> Vec<Hint> {
        let Some(permission) = &self.pending_permission else {
            return Vec::new();
        };
        if permission.reject_input.is_some() {
            return self
                .action_rows(&[Action::ApprovalSubmitReason, Action::ApprovalCloseReason])
                .collect();
        }
        let primary = if permission.can_allow() {
            Some(Action::ApprovalAllow)
        } else if permission.argument_page_size > 0 {
            Some(Action::ApprovalContinue)
        } else {
            None
        };
        let mut items = primary
            .into_iter()
            .chain([Action::ApprovalReject])
            .flat_map(|action| action_hints(&self.bindings, action))
            .collect::<Vec<_>>();
        if permission.allow_reject_reason {
            items.extend(action_hints(&self.bindings, Action::ApprovalReason));
        }
        items.extend(action_hints(&self.bindings, Action::ApprovalLayout));
        items
    }

    fn question_shortcut_hints(&self) -> Vec<Hint> {
        let Some(question) = &self.pending_ask_user else {
            return Vec::new();
        };
        let escape = if question.custom.is_some() && !question.question.options.is_empty() {
            "tui.shortcuts_back"
        } else if self.dsh_question_can_hide() {
            "tui.shortcuts_close"
        } else {
            "tui.shortcuts_reject"
        };
        if let Some(custom) = &question.custom {
            let mut items = vec![hint("Esc", escape)];
            if !custom.text().trim().is_empty() {
                items.insert(0, hint("Enter", "tui.shortcuts_submit"));
            }
            items.extend(action_hints(&self.bindings, Action::QuestionLayout));
            return items;
        }
        if let Some(plan) = &question.plan_review {
            if plan.busy {
                return Vec::new();
            }
            let mut items = hints(&[
                ("↑/↓", "tui.shortcuts_select"),
                ("PgUp/PgDn", "tui.shortcuts_page"),
                ("Esc", escape),
            ]);
            if plan.failed {
                items.insert(0, hint("r", "tui.shortcuts_retry"));
            } else if plan.can_submit() {
                items.insert(0, hint("Enter", "tui.shortcuts_submit"));
            }
            return items;
        }
        let mut items = hints(&[
            ("Enter", "tui.shortcuts_select"),
            ("↑/↓", "tui.shortcuts_select"),
            ("Esc", escape),
        ]);
        items.extend(action_hints(&self.bindings, Action::QuestionLayout));
        items
    }

    fn file_shortcut_hints(&self) -> Vec<Hint> {
        let picker = &self.p1.file_picker;
        if self.file_picker_selection().is_some() {
            return hints(&[
                ("Enter", "tui.shortcuts_insert"),
                ("↑/↓", "tui.shortcuts_select"),
                ("Esc", "tui.shortcuts_close"),
                ("Tab", "tui.shortcuts_insert"),
            ]);
        }
        let mut items = vec![hint("Esc", "tui.shortcuts_close")];
        if picker.candidates.len() > 1 {
            items.push(hint("↑/↓", "tui.shortcuts_select"));
        }
        items
    }

    fn information_shortcut_hints(&self) -> Vec<Hint> {
        let mut items = hints(&[("Esc", "tui.shortcuts_close")]);
        match self.history_picker_has_items() {
            Some(true) => {
                items.insert(0, hint("↑/↓", "tui.shortcuts_select"));
                items.insert(0, hint("Enter", "tui.shortcuts_open"));
            }
            Some(false) => {}
            None if self.info_scroll_max > 0 => items.push(hint("PgUp/PgDn", "tui.shortcuts_page")),
            None => {}
        }
        if self.info_dialog_refreshable() {
            items.push(hint("r", "tui.shortcuts_refresh"));
        }
        items
    }

    fn conversation_shortcut_hints(&self, context: ShortcutContext) -> Vec<Hint> {
        if context == ShortcutContext::Running {
            let mut items = self.running_shortcut_hints();
            self.add_selection_copy_hint(&mut items);
            return items;
        }
        let mut items = base_hints(context, &self.bindings);
        if context == ShortcutContext::Composer {
            if !self.input.text().trim().is_empty() || !self.attachments.is_empty() {
                items.insert(0, hint("Enter", "tui.shortcuts_submit"));
                items.insert(1, hint("Shift+Enter", "tui.key_newline"));
                items.extend(hints(&[
                    ("Ctrl+W", "tui.shortcuts_delete_word"),
                    ("Ctrl+U", "tui.shortcuts_delete_start"),
                ]));
            }
            if self.show_suggestion_shortcut() {
                let index = items.len().min(1);
                items.splice(
                    index..index,
                    action_hints(&self.bindings, Action::Suggestion),
                );
            }
            if self.has_current_suggestion() {
                items.splice(
                    0..0,
                    hints(&[
                        ("Ctrl+Y", "tui.shortcuts_adopt"),
                        ("Esc", "tui.shortcuts_discard"),
                    ]),
                );
            }
            if self.conversation.followup_focus() == Some(false) {
                let index = items.len().min(2);
                items.splice(
                    index..index,
                    action_hints(&self.bindings, Action::Followups),
                );
            }
            if self.dsh.is_none() {
                items.push(hint("@", "tui.shortcuts_file_reference"));
            }
        }
        let find = action_hints(&self.bindings, Action::Find);
        items.splice(items.len().min(3)..items.len().min(3), find);
        items.extend(self.action_rows(&[
            Action::Round,
            Action::ToolCards,
            Action::ToolAtViewport,
            Action::Reasoning,
            Action::Compaction,
        ]));
        if self.can_recall_next_turn() {
            items.extend(action_hints(&self.bindings, Action::QueueRecall));
        }
        self.add_selection_copy_hint(&mut items);
        if context == ShortcutContext::Composer && self.upgrade_available_in_composer() {
            items.splice(0..0, action_hints(&self.bindings, Action::Upgrade));
        }
        items
    }

    fn add_selection_copy_hint(&self, items: &mut Vec<Hint>) {
        if self
            .selection
            .as_ref()
            .is_some_and(|selection| !selection.is_empty())
        {
            items.insert(0, hint("Ctrl+C", "tui.shortcuts_copy_selection"));
        }
    }

    fn running_shortcut_hints(&self) -> Vec<Hint> {
        use crate::tui::next_turn::RunningEnter;
        let mut items = Vec::new();
        let recall = (self.native.is_none()
            && self.dsh.is_none()
            && self.conversation.pending_steering_count() > 0)
            || self.dsh_has_pending_steering();
        if !self.cancel_requested
            && self
                .native
                .as_ref()
                .is_none_or(|native| native.cancel_inflight.is_none())
        {
            items.push(hint(
                "Esc",
                if recall {
                    "tui.shortcuts_recall_steer"
                } else {
                    "tui.shortcut_stop"
                },
            ));
        }
        let enter = self.running_enter();
        match enter {
            RunningEnter::Enqueue => items.insert(0, hint("Enter", "tui.shortcut_queue")),
            RunningEnter::Promote => items.insert(0, hint("Enter", "tui.shortcuts_promote")),
            RunningEnter::Legacy if !self.input.text().trim().is_empty() => {
                items.insert(0, hint("Enter", "tui.shortcut_steer"))
            }
            RunningEnter::HoldAttachments if !self.clipboard_image_pending => {
                items.insert(0, hint("Ctrl+Enter", "tui.shortcut_steer"))
            }
            _ => {}
        }
        items.extend(action_hints(&self.bindings, Action::Find));
        items.extend(action_hints(&self.bindings, Action::Round));
        if matches!(enter, RunningEnter::Enqueue) {
            items.extend(action_hints(&self.bindings, Action::QueueAdd));
            items.push(hint("Ctrl+Enter", "tui.shortcut_steer"));
        }
        if self.can_recall_next_turn() {
            items.extend(action_hints(&self.bindings, Action::QueueRecall));
        }
        items
    }
}

impl Surface {
    fn dialog_reference_hints(self) -> Vec<Hint> {
        let mut items = self.common_hints();
        items.extend(hints(match self {
            Self::Session => &[
                ("/", "tui.shortcuts_query"),
                ("Enter", "tui.shortcuts_keep_filter"),
                ("Esc", "tui.shortcuts_clear_filter"),
                ("F2", "tui.shortcuts_archived"),
                ("p", "tui.shortcuts_pin"),
                ("p", "tui.shortcuts_unpin"),
                ("a", "tui.shortcuts_archive"),
                ("a", "tui.shortcuts_restore"),
                ("d", "tui.shortcuts_delete"),
                ("d", "tui.shortcuts_confirm_delete"),
            ],
            Self::ModelPicker => &[
                ("Enter", "tui.shortcuts_open"),
                ("Shift+Tab", "tui.key_think"),
                ("e", "tui.shortcuts_edit"),
                ("d", "tui.shortcuts_delete"),
                ("d", "tui.shortcuts_confirm_delete"),
            ],
            Self::ModelEditor => &[
                ("Enter", "tui.shortcuts_open"),
                ("Enter", "tui.shortcuts_save"),
            ],
            Self::PermissionMode => &[("Enter", "tui.shortcuts_confirm_full_access")],
            Self::Plugin => &[
                ("Tab", "tui.shortcuts_tab"),
                ("/", "tui.shortcuts_query"),
                ("↑/↓", "tui.shortcuts_select"),
                ("Enter", "tui.shortcuts_review"),
                ("PgUp/PgDn", "tui.shortcuts_page"),
                ("Space", "tui.shortcuts_allow"),
                ("Enter", "tui.shortcuts_execute"),
                ("Shift+Enter", "tui.key_newline"),
                ("r", "tui.shortcuts_refresh"),
                ("k", "tui.shortcuts_keep"),
                ("d", "tui.shortcuts_discard"),
                ("y", "tui.shortcuts_remove"),
            ],
            Self::Info => &[
                ("↑/↓", "tui.shortcuts_select"),
                ("Enter", "tui.shortcuts_open"),
                ("r", "tui.shortcuts_refresh"),
            ],
            Self::DshSettings => &[
                ("↑/↓", "tui.shortcuts_select"),
                ("Enter", "common.confirm"),
                ("Ctrl+R", "tui.shortcuts_refresh"),
            ],
            _ => &[],
        }));
        items
    }

    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Language => "tui.shortcuts_language",
            Self::LinkPopover => "tui.shortcuts_link_popover",
            Self::Viewer => "tui.shortcuts_viewer",
            Self::Trust => "tui.shortcuts_trust",
            Self::Approval => "tui.shortcuts_approval",
            Self::Question => "tui.shortcuts_question",
            Self::Theme => "tui.shortcuts_theme",
            Self::Plugin => "tui.shortcuts_plugins",
            Self::Palette => "tui.shortcut_palette",
            Self::Info => "tui.shortcuts_information",
            Self::PermissionMode => "tui.shortcuts_permissions",
            Self::Rename => "tui.shortcuts_rename",
            Self::Session => "tui.shortcuts_sessions",
            Self::ModelPicker => "tui.shortcuts_models",
            Self::ModelEditor => "tui.shortcuts_model_editor",
            Self::Find => "tui.shortcuts_find",
            Self::Command => "tui.shortcuts_commands",
            Self::File => "tui.shortcuts_file_reference",
            Self::Workbench => "tui.workbench",
            Self::Worktree => "worktree.title",
            Self::Settings => "tui.settings_title",
            Self::DshSettings => "tui.dsh_host_settings_title",
            Self::DshMcp => "tui.dsh_mcp_title",
            Self::DshJobs => "tui.dsh_jobs_title",
            Self::DshSchedule => "tui.dsh_schedule_title",
            Self::DshPluginManager => "tui.dsh_plugin_title",
            Self::Followups => "tui.shortcuts_followups",
            Self::Conversation(ShortcutContext::Composer) => "tui.shortcut_focus_input",
            Self::Conversation(ShortcutContext::Running) => "tui.header_running",
            Self::Conversation(ShortcutContext::Block) => "tui.shortcuts_block",
        }
    }

    fn common_hints(self) -> Vec<Hint> {
        match self {
            Self::Language
            | Self::Theme
            | Self::PermissionMode
            | Self::ModelPicker
            | Self::Session => hints(&[
                ("Enter", "tui.shortcuts_select"),
                ("↑/↓", "tui.shortcuts_select"),
                ("Esc", "tui.shortcuts_close"),
            ]),
            Self::LinkPopover => hints(&[
                ("←/→", "tui.shortcuts_move"),
                ("Enter", "tui.shortcuts_execute"),
                ("Esc", "tui.shortcuts_close"),
            ]),
            Self::Viewer => hints(&[
                ("Esc", "tui.shortcuts_back"),
                ("PgUp/PgDn", "tui.shortcuts_page"),
                ("c", "tui.shortcut_copy_block"),
                ("r", "tui.shortcuts_raw"),
                ("n", "tui.shortcuts_numbers"),
            ]),
            Self::Trust => hints(&[
                ("Enter", "tui.shortcuts_trust"),
                ("Esc", "tui.shortcuts_exit"),
            ]),
            Self::Rename => hints(&[
                ("Enter", "tui.shortcuts_save"),
                ("Esc", "tui.shortcuts_close"),
            ]),
            Self::ModelEditor => hints(&[
                ("Ctrl+S", "tui.shortcuts_save"),
                ("Tab", "tui.shortcuts_select"),
                ("Esc", "tui.shortcuts_back"),
            ]),
            Self::Info => hints(&[
                ("Esc", "tui.shortcuts_close"),
                ("PgUp/PgDn", "tui.shortcuts_page"),
            ]),
            Self::Followups => hints(&[
                ("Enter", "tui.shortcuts_insert"),
                ("↑/↓", "tui.shortcuts_select"),
                ("Esc", "tui.shortcuts_back"),
            ]),
            Self::Plugin => vec![hint("Esc", "tui.shortcuts_back")],
            _ => Vec::new(),
        }
    }
}

pub(in crate::tui) fn hints(items: &[(&str, &'static str)]) -> Vec<Hint> {
    items.iter().map(|&(key, label)| hint(key, label)).collect()
}
