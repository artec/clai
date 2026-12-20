//! Current conversation body search. Composer text and history are untouched.
use super::*;
use conversation::BodyMatch;

#[derive(Default)]
pub(super) struct ConversationFind {
    query: InputBuffer,
    active: Option<(u64, usize)>,
}

impl App {
    pub(super) fn find_shortcut_hints(&self) -> Vec<shortcuts_bar::Hint> {
        use shortcuts_bar::{hint, hints};
        let mut items = hints(&[("Esc", "tui.shortcuts_close")]);
        if self
            .discovery
            .find
            .as_ref()
            .is_some_and(|find| find.active.is_some())
        {
            items.splice(
                0..0,
                hints(&[
                    ("Enter", "tui.shortcuts_next"),
                    ("Shift+Enter", "tui.shortcuts_prev"),
                ]),
            );
        }
        if self.conversation_has_more && !self.conversation_history_loading {
            items.push(hint("Alt+L", "tui.shortcuts_older"));
        }
        items
    }

    pub(super) fn sync_find_anchor(&mut self) {
        if self.discovery.find.is_none() {
            return;
        }
        let matches = self.body_matches();
        let active = self.discovery.find.as_ref().and_then(|f| f.active);
        let hit = matches
            .iter()
            .find(|m| Some((m.identity, m.offset)) == active)
            .or(matches.first());
        if let Some(hit) = hit {
            let target = (hit.identity, hit.offset);
            let row = self.reveal_find_target(target).unwrap_or(hit.row);
            self.discovery.find.as_mut().unwrap().active = Some(target);
            let total = self.conversation.total_lines(self.card_visibility);
            self.conversation_scroll_from_bottom =
                total.saturating_sub(self.conversation_visible_rows() + row);
        }
    }

    pub(super) fn highlight_find_match(&mut self, lines: &mut [Line<'static>], start: usize) {
        let active = self.discovery.find.as_ref().and_then(|f| f.active);
        if active.is_none() {
            return;
        }
        if let Some(hit) = self
            .body_matches()
            .iter()
            .find(|m| Some((m.identity, m.offset)) == active)
            && let Some(line) = hit.row.checked_sub(start).and_then(|i| lines.get_mut(i))
        {
            *line = highlight_line(line, 0, usize::MAX);
        }
    }

    pub(super) fn find_cursor(&self, frame: &mut Frame) {
        if let Some(find) = &self.discovery.find {
            let layout = self.find_layout(frame.area());
            if layout.head.is_empty() {
                return;
            }
            let prefix = self
                .locale
                .text("tui.find_query")
                .split("{query}")
                .next()
                .unwrap_or("");
            let column = unicode_width::UnicodeWidthStr::width(prefix)
                + unicode_width::UnicodeWidthStr::width(&find.query.text()[..find.query.cursor()]);
            let x = layout.head.x + (column as u16).min(layout.head.width.saturating_sub(1));
            frame.set_cursor_position((x, layout.head.y));
            super::draw_pipeline::note_cursor(x, layout.head.y);
        }
    }

    pub(super) fn paste_conversation_find(&mut self, text: &str) -> bool {
        let Some(find) = &mut self.discovery.find else {
            return false;
        };
        find.query.insert_str(
            &text
                .chars()
                .filter(|c| !c.is_control())
                .take(256usize.saturating_sub(find.query.text().chars().count()))
                .collect::<String>(),
        );
        find.active = None;
        self.move_find_match(0);
        true
    }

    pub(super) fn handle_conversation_find_key(&mut self, key: KeyEvent) -> bool {
        if self.bindings.matches(keymap::Action::Find, key) {
            self.discovery.picker = None;
            self.discovery.find = Some(ConversationFind::default());
            return true;
        }
        let Some(find) = self.discovery.find.as_mut() else {
            return false;
        };
        match key.code {
            KeyCode::Esc => {
                self.discovery.find = None;
            }
            KeyCode::Enter => {
                self.move_find_match(if key.modifiers.contains(KeyModifiers::SHIFT) {
                    -1
                } else {
                    1
                })
            }
            KeyCode::Char('l') if key.modifiers.contains(KeyModifiers::ALT) => {
                // One bounded page. Esc cancels the search, not an already-started read.
                self.load_older_conversation();
            }
            KeyCode::Backspace => {
                find.query.backspace();
                find.active = None;
                self.move_find_match(0);
            }
            KeyCode::Char(ch)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                if find.query.text().chars().count() < 256 {
                    find.query.insert_char(ch);
                }
                find.active = None;
                self.move_find_match(0);
            }
            _ => {}
        }
        true
    }

    fn body_matches(&mut self) -> Vec<BodyMatch> {
        let query = self
            .discovery
            .find
            .as_ref()
            .map(|f| f.query.text())
            .unwrap_or("")
            .to_owned();
        let width = conversation_wrap_width(self.conversation_area);
        self.conversation
            .find_body(&query, width, self.card_visibility)
    }

    fn move_find_match(&mut self, direction: isize) {
        let matches = self.body_matches();
        if matches.is_empty() {
            return;
        }
        let active = self.discovery.find.as_ref().and_then(|f| f.active);
        let index = matches
            .iter()
            .position(|m| Some((m.identity, m.offset)) == active)
            .unwrap_or(0);
        let index = (index as isize + direction).rem_euclid(matches.len() as isize) as usize;
        let hit = &matches[index];
        let target = (hit.identity, hit.offset);
        let row = self.reveal_find_target(target).unwrap_or(hit.row);
        self.discovery.find.as_mut().unwrap().active = Some(target);
        let total = self.conversation.total_lines(self.card_visibility);
        self.pinned_question = None;
        self.conversation_scroll_from_bottom =
            total.saturating_sub(self.conversation_visible_rows() + row);
    }

    fn reveal_find_target(&mut self, target: (u64, usize)) -> Option<usize> {
        if !self.conversation.expand_round_for_identity(target.0) {
            return None;
        }
        self.body_matches()
            .iter()
            .find(|hit| (hit.identity, hit.offset) == target)
            .map(|hit| hit.row)
    }

    pub(super) fn draw_conversation_find(&mut self, frame: &mut Frame) {
        if self.discovery.find.is_none() {
            return;
        }
        let matches = self.body_matches();
        let find = self.discovery.find.as_ref().unwrap();
        let index = matches
            .iter()
            .position(|m| Some((m.identity, m.offset)) == find.active);
        let scope = if self.conversation_has_more {
            self.locale.text("tui.find_loaded_window")
        } else {
            self.locale.text("tui.find_all_loaded")
        };
        let preview = index
            .map(|i| matches[i].preview.as_str())
            .unwrap_or(self.locale.text("tui.find_body_only"));
        let layout = self.find_layout(frame.area());
        if layout.head.is_empty() {
            return;
        }
        popup::paint_panel(frame, layout.outer, self.locale.text("tui.find_title"));
        let query = self.locale.render(
            &UiMessage::new("tui.find_query")
                .arg("query", find.query.text())
                .arg("current", index.map_or(0, |i| i + 1))
                .arg("count", matches.len()),
        );
        frame.render_widget(Paragraph::new(query), layout.head);
        frame.render_widget(
            Paragraph::new(truncate_display_width(
                preview,
                usize::from(layout.body.width),
            )),
            layout.body,
        );
        let footer = self
            .locale
            .render(&UiMessage::new("tui.find_footer").arg("scope", scope));
        let mut footer = popup::shortcut_footer(&footer);
        // 居中会裁掉左侧的检索范围。范围在句首，左对齐后只裁右侧重复的快捷键。
        footer.alignment = None;
        frame.render_widget(footer, layout.footer);
    }

    fn find_layout(&self, bounds: Rect) -> DialogSections {
        let rect = above_composer(self.input_area, bounds, 7 + modal_v_pad());
        dialog_sections(rect, 1, 1, 1)
    }
}
