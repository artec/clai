//! Stable TUI actions and their effective bindings. Rendering and input resolution use the same map.
use super::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::Value;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Chord(KeyCode, KeyModifiers);

impl Chord {
    const fn plain(code: KeyCode) -> Self {
        Self(code, KeyModifiers::NONE)
    }

    const fn ctrl(ch: char) -> Self {
        Self(KeyCode::Char(ch), KeyModifiers::CONTROL)
    }

    const fn function(number: u8) -> Self {
        Self(KeyCode::F(number), KeyModifiers::NONE)
    }

    const fn alt(ch: char) -> Self {
        Self(KeyCode::Char(ch), KeyModifiers::ALT)
    }

    fn event(event: KeyEvent) -> Self {
        let KeyEvent {
            mut code,
            mut modifiers,
            ..
        } = event;
        match code {
            // Legacy terminal byte 0x1c is Ctrl+\, decoded by Crossterm
            // as Ctrl+4. Enhanced keyboard reports can carry '\' directly.
            KeyCode::Char('4') if modifiers == KeyModifiers::CONTROL => {
                code = KeyCode::Char('\\');
            }
            KeyCode::BackTab => {
                code = KeyCode::Tab;
                modifiers.insert(KeyModifiers::SHIFT);
            }
            KeyCode::Char(ch)
                if modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                code = KeyCode::Char(ch.to_ascii_lowercase());
            }
            _ => {}
        }
        Self(code, modifiers)
    }

    fn parse(value: &str) -> Option<Self> {
        let (modifiers, name) = value.rsplit_once('+').unwrap_or(("", value));
        let mut flags = KeyModifiers::NONE;
        for modifier in modifiers.split('+').filter(|part| !part.is_empty()) {
            let flag = match modifier.to_ascii_lowercase().as_str() {
                "ctrl" => KeyModifiers::CONTROL,
                "alt" => KeyModifiers::ALT,
                "shift" => KeyModifiers::SHIFT,
                _ => return None,
            };
            if flags.contains(flag) {
                return None;
            }
            flags.insert(flag);
        }
        let name = name.to_ascii_lowercase();
        let code = match name.as_str() {
            "tab" => KeyCode::Tab,
            "esc" => KeyCode::Esc,
            "enter" => KeyCode::Enter,
            _ if name.len() == 1
                && (name.as_bytes()[0].is_ascii_alphanumeric() || name == "\\") =>
            {
                KeyCode::Char(name.as_bytes()[0] as char)
            }
            _ => {
                let number: u8 = name.strip_prefix('f')?.parse().ok()?;
                if !(1..=24).contains(&number) {
                    return None;
                }
                KeyCode::F(number)
            }
        };
        Some(Self(code, flags))
    }

    pub(super) fn label(self) -> String {
        let mut label = String::new();
        for (flag, text) in [
            (KeyModifiers::CONTROL, "Ctrl+"),
            (KeyModifiers::ALT, "Alt+"),
            (KeyModifiers::SHIFT, "Shift+"),
        ] {
            if self.1.contains(flag) {
                label.push_str(text);
            }
        }
        match self.0 {
            KeyCode::F(number) => label.push_str(&format!("F{number}")),
            KeyCode::Char(ch) if self.1.is_empty() => label.push(ch),
            KeyCode::Char(ch) => label.push(ch.to_ascii_uppercase()),
            KeyCode::Tab => label.push_str("Tab"),
            KeyCode::Esc => label.push_str("Esc"),
            KeyCode::Enter => label.push_str("Enter"),
            KeyCode::PageDown => label.push_str("PgDn"),
            _ => unreachable!("unregistered key chord"),
        }
        label
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Scope {
    Global,
    Conversation,
    Approval,
    ApprovalReason,
    Question,
}

struct Definition {
    action: Action,
    id: &'static str,
    label: &'static str,
    scope: Scope,
    keys: &'static [Chord],
    editable: bool,
}

// Keep the action type and its metadata in one list. Consumers refer to the action,
// so a replacement key reaches dispatch, the footer, and both help views.
macro_rules! actions {
    ($($action:ident, $id:literal, $label:literal, $scope:ident, $editable:literal => [$($key:expr),*];)+) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub(super) enum Action { $($action),+ }
        const DEFINITIONS: &[Definition] = &[$(Definition {
            action: Action::$action,
            id: $id,
            label: $label,
            scope: Scope::$scope,
            keys: &[$($key),*],
            editable: $editable,
        }),+];
    };
}

actions! {
    Help, "shortcuts.help", "tui.shortcuts_help", Global, false => [Chord::function(1)];
    Find, "conversation.find", "tui.shortcuts_find", Conversation, true => [Chord::ctrl('f')];
    Upgrade, "app.upgrade", "tui.shortcuts_upgrade", Conversation, false => [Chord::ctrl('u')];
    ApprovalLayout, "approval.layout", "tui.shortcuts_approval_layout", Approval, false => [Chord::ctrl('f')];
    ApprovalAllow, "approval.allow", "tui.shortcuts_allow", Approval, false => [Chord::plain(KeyCode::Enter), Chord::plain(KeyCode::Char('y'))];
    ApprovalReject, "approval.reject", "tui.shortcuts_reject", Approval, false => [Chord::plain(KeyCode::Esc), Chord::plain(KeyCode::Char('n'))];
    ApprovalReason, "approval.reason", "tui.shortcuts_reason", Approval, false => [Chord::plain(KeyCode::Char('r'))];
    ApprovalContinue, "approval.read", "tui.shortcuts_continue_reading", Approval, false => [Chord::plain(KeyCode::PageDown)];
    ApprovalSubmitReason, "approval.reason.submit", "tui.shortcuts_reject_submit", ApprovalReason, false => [Chord::plain(KeyCode::Enter)];
    ApprovalCloseReason, "approval.reason.back", "tui.shortcuts_back", ApprovalReason, false => [Chord::plain(KeyCode::Esc)];
    QuestionLayout, "question.layout", "tui.shortcuts_approval_layout", Question, false => [Chord::ctrl('f')];
    Palette, "palette.toggle", "tui.shortcut_palette", Global, true => [Chord::ctrl('p')];
    Workbench, "workbench.toggle", "tui.workbench", Conversation, true => [Chord::function(6)];
    DockToggle, "workbench.dock.toggle", "tui.dock_toggle", Conversation, true => [];
    DockFocus, "workbench.dock.focus", "tui.dock_focus", Conversation, true => [Chord::ctrl('\\')];
    Editor, "composer.editor", "tui.shortcut_editor", Conversation, true => [];
    Resume, "session.resume", "tui.shortcut_resume", Conversation, true => [Chord::ctrl('r')];
    NewSession, "session.new", "tui.shortcut_new", Conversation, true => [Chord::ctrl('n')];
    Stash, "composer.stash", "tui.shortcut_stash", Conversation, true => [Chord::ctrl('s')];
    Suggestion, "composer.suggest", "tui.shortcut_suggest", Conversation, true => [Chord::ctrl('g'), Chord::alt('s')];
    QueueAdd, "queue.add", "tui.shortcut_queue", Conversation, true => [Chord::ctrl('q')];
    QueueRecall, "queue.recall", "tui.shortcuts_recall", Conversation, true => [Chord::alt('q')];
    Round, "conversation.round", "tui.shortcuts_fold_round", Conversation, true => [Chord::function(7)];
    Followups, "conversation.followups", "tui.shortcuts_followups", Conversation, true => [Chord::function(8)];
    Compaction, "conversation.compaction", "tui.shortcuts_fold_compaction", Conversation, true => [Chord::function(9)];
    ToolCards, "conversation.tool_cards", "tui.key_cards", Global, true => [Chord::ctrl('o')];
    ToolAtViewport, "conversation.tool_at_viewport", "tui.shortcuts_fold_tool", Global, true => [Chord::alt('o')];
    Reasoning, "conversation.reasoning", "tui.key_details", Conversation, true => [Chord::ctrl('e')];
}

impl Action {
    fn definition(self) -> &'static Definition {
        DEFINITIONS
            .iter()
            .find(|definition| definition.action == self)
            .expect("registered TUI shortcut action")
    }

    pub(super) fn label(self) -> &'static str {
        self.definition().label
    }
}

#[derive(Default)]
pub(super) struct Bindings(Vec<(Action, Vec<Chord>)>);

impl Bindings {
    pub(super) fn with_overrides(value: Option<&Value>) -> Result<Self, String> {
        let Some(value) = value else {
            return Ok(Self::default());
        };
        let entries = value.as_object().ok_or_else(|| "keybindings".to_owned())?;
        let mut bindings = Self::default();
        for (id, value) in entries {
            let definition = DEFINITIONS
                .iter()
                .find(|definition| definition.id == id && definition.editable)
                .ok_or_else(|| id.clone())?;
            let keys = value.as_array().ok_or_else(|| id.clone())?;
            let mut parsed = Vec::new();
            for key in keys {
                let chord = key
                    .as_str()
                    .and_then(Chord::parse)
                    .ok_or_else(|| id.clone())?;
                if !definition.keys.contains(&chord) && !accepts_custom_chord(chord) {
                    return Err(format!("{id}: {}", chord.label()));
                }
                if !parsed.contains(&chord) {
                    parsed.push(chord);
                }
            }
            bindings.0.push((definition.action, parsed));
        }
        bindings.validate()?;
        Ok(bindings)
    }

    fn validate(&self) -> Result<(), String> {
        for (i, first) in DEFINITIONS.iter().enumerate() {
            for second in &DEFINITIONS[i + 1..] {
                if first.scope != second.scope
                    && first.scope != Scope::Global
                    && second.scope != Scope::Global
                {
                    continue;
                }
                if let Some(key) = self
                    .keys(first.action)
                    .iter()
                    .find(|key| self.keys(second.action).contains(key))
                {
                    return Err(format!("{} / {}: {}", first.id, second.id, key.label()));
                }
            }
        }
        Ok(())
    }

    pub(super) fn keys(&self, action: Action) -> &[Chord] {
        self.0
            .iter()
            .find(|(candidate, _)| *candidate == action)
            .map_or_else(|| action.definition().keys, |(_, keys)| keys.as_slice())
    }

    pub(super) fn matches(&self, action: Action, event: KeyEvent) -> bool {
        self.keys(action).contains(&Chord::event(event))
    }

    pub(super) fn matches_code(&self, action: Action, code: KeyCode) -> bool {
        let code = match code {
            KeyCode::Char(ch) => KeyCode::Char(ch.to_ascii_lowercase()),
            other => other,
        };
        self.keys(action).contains(&Chord::plain(code))
    }
}

// The remaining legacy handlers have first claim on their keys. Expand the editable range as
// those handlers move into the catalog. Function keys above F9 are free in the CLAT TUI.
fn accepts_custom_chord(chord: Chord) -> bool {
    matches!(chord.0, KeyCode::F(10..=24)) && chord.1.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keymap_rebind_keeps_the_other_scope_and_supports_removing_the_binding() {
        let ctrl_f = KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL);
        let f10 = KeyEvent::from(KeyCode::F(10));
        let bindings =
            Bindings::with_overrides(Some(&json!({"conversation.find": ["F10"]}))).unwrap();
        assert!(bindings.matches(Action::Find, f10));
        assert!(!bindings.matches(Action::Find, ctrl_f));
        assert!(bindings.matches(Action::ApprovalLayout, ctrl_f));
        assert_eq!(bindings.keys(Action::Find)[0].label(), "F10");
        let removed = Bindings::with_overrides(Some(&json!({"conversation.find": []}))).unwrap();
        assert!(removed.keys(Action::Find).is_empty());
        assert!(Bindings::default().matches(Action::Find, ctrl_f));
    }

    #[test]
    fn keymap_rejects_an_existing_legacy_binding() {
        let entries = json!({"conversation.find": ["F10", "F6"]});
        assert!(Bindings::with_overrides(Some(&entries)).is_err());
    }

    #[test]
    fn keymap_rejects_two_actions_that_claim_one_chord() {
        let entries = json!({"conversation.find": ["F10"], "palette.toggle": ["f10"]});
        let error = Bindings::with_overrides(Some(&entries)).err().unwrap();
        assert!(
            error.contains("conversation.find")
                && error.contains("palette.toggle")
                && error.contains("F10")
        );
    }
}
