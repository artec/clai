use super::*;

#[derive(Default)]
pub(in crate::tui) struct LayoutRects {
    pub body: Rect,
    pub stop: Rect,
    pub sticky: Rect,
    pub sticky_row: usize,
    pub timeline: Vec<(Rect, usize)>,
    pub close: std::cell::Cell<Rect>,
    pub earlier: std::cell::Cell<Rect>,
    pub later: std::cell::Cell<Rect>,
    pub context_usage: std::cell::Cell<Rect>,
    pub tabs: Vec<(Rect, usize)>,
    pub workbench_rows: Rect,
    pub(in crate::tui) dock: crate::tui::dock::DockState,
    pub hover_rows: std::cell::RefCell<Vec<Rect>>,
    pub pointer: Option<(u16, u16)>,
    pub header_gap: std::cell::Cell<Rect>,
    pub branch_project: Option<PathBuf>,
    pub branch: Option<String>,
    pub block_focus: Option<u64>,
    pub focused_link: usize,
    pub viewer: Option<super::super::block_viewer::Viewer>,
    pub copy_button: Option<Rect>,
    pub enlarge_button: Option<Rect>,
    pub scrollbar_drag: bool,
    pub block_hits: Vec<(u64, Rect)>,
    pub scroll_track: Option<ScrollTrack>,
    pub links: Vec<(Rect, std::sync::Arc<str>)>,
    pub table_actions: Vec<(
        Rect,
        super::super::markdown::TableCopyFormat,
        std::sync::Arc<super::super::markdown::TableData>,
    )>,
    pub followups: Vec<(Rect, u64, usize)>,
    pub folded_users: Vec<(Rect, u64)>,
    pub paste_click: Option<((u64, usize), Instant)>,
    pub pressed_content: Option<super::super::click::Press>,
    pub link_popover: Option<super::super::link_popover::LinkPopover>,
    pub smooth_scroll: super::super::scroll_smooth::SmoothScroll,
}

#[derive(Clone, Copy, Debug, Default)]
pub(in crate::tui) struct ScrollTrack {
    pub area: Rect,
    pub total: usize,
    pub visible: usize,
}
impl LayoutRects {
    pub(in crate::tui) fn hover_hit(&self, point: Option<(u16, u16)>) -> Option<Rect> {
        let p = point?.into();
        [
            self.close.get(),
            self.stop,
            self.sticky,
            self.context_usage.get(),
            self.dock.close,
            self.dock.resize,
        ]
        .into_iter()
        .chain(self.timeline.iter().map(|v| v.0))
        .chain(self.hover_rows.borrow().iter().copied())
        .chain(self.copy_button)
        .chain(self.enlarge_button)
        .chain(self.links.iter().map(|(rect, _)| *rect))
        .chain(self.table_actions.iter().map(|(rect, _, _)| *rect))
        .chain(
            self.link_popover
                .iter()
                .flat_map(|popover| popover.buttons.iter().map(|(rect, _)| *rect)),
        )
        .chain(self.followups.iter().map(|(rect, _, _)| *rect))
        .chain(self.folded_users.iter().map(|(rect, _)| *rect))
        .find(|r| r.contains(p))
    }
    pub(in crate::tui) fn modal(&self, rect: Rect) {
        self.close.set(if rect.width >= 8 && rect.height > 0 {
            Rect::new(rect.right() - 5, rect.y, 3, 1)
        } else {
            Rect::default()
        });
    }
    pub(in crate::tui) fn draw_close(&self, frame: &mut Frame) {
        self.draw_close_at(frame, self.close.get());
    }

    pub(in crate::tui) fn draw_close_at(&self, frame: &mut Frame, hit: Rect) {
        if !hit.is_empty() {
            let p = theme::current();
            let hover = self
                .pointer
                .is_some_and(|(x, y)| hit.contains((x, y).into()));
            frame.render_widget(
                Span::styled(
                    glyphs::choose("[✗]", "[x]"),
                    p.muted()
                        .bg(if hover { p.bg_hover } else { p.bg_base })
                        .add_modifier(if hover {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        })
                        .fg(if hover { p.text_primary } else { p.gray_bright }),
                ),
                hit,
            );
        }
    }
}
impl App {
    pub(in crate::tui) fn request_header_branch(&mut self) {
        use clat_core::client_ports::git_read::GitReadQuery;
        if self.trust_prompt || self.dsh_connect.is_some() {
            return;
        }
        if self.dsh.is_some() {
            self.request_dsh_header_branch();
            return;
        }
        let project = self.project.root();
        if self.layout.branch_project.as_deref() == Some(project) {
            return;
        }
        let Some(ui) = self.event_sender.clone() else {
            return;
        };
        let native = self.native_plugin_context();
        let local = self
            .application
            .as_ref()
            .and_then(|a| a.git_read_client().ok());
        if native.is_none() && local.is_none() {
            return;
        }
        let project = project.to_owned();
        self.layout.branch_project = Some(project.clone());
        self.layout.branch = None;
        std::thread::spawn(move || {
            let query = GitReadQuery::Repositories;
            let params = serde_json::json!({});
            let result = match (native, local) {
                (Some((client, _, _)), _) => client.call(query.rpc_method(), &params),
                (_, Some(client)) => client.query(query, params),
                _ => return,
            };
            let branch = result.ok().and_then(|value| {
                value["repositories"]
                    .as_array()?
                    .iter()
                    .find(|row| row["id"] == "project")?["branch"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            });
            let _ = ui.send(UiEvent::HeaderBranch(project, branch));
        });
    }

    /// `clat dsh` 的顶栏路径来自会话工作目录，分支也从那里读。
    fn request_dsh_header_branch(&mut self) {
        let Some(cwd) = self.dsh.as_ref().map(|dsh| dsh.cwd()) else {
            return;
        };
        let project = std::path::PathBuf::from(cwd.trim());
        if project.as_os_str().is_empty()
            || self.layout.branch_project.as_deref() == Some(project.as_path())
        {
            return;
        }
        let Some(ui) = self.event_sender.clone() else {
            return;
        };
        self.layout.branch_project = Some(project.clone());
        self.layout.branch = None;
        std::thread::spawn(move || {
            let branch = git_branch_name(&project);
            let _ = ui.send(UiEvent::HeaderBranch(project, branch));
        });
    }
}

fn git_branch_name(dir: &std::path::Path) -> Option<String> {
    let mut command = std::process::Command::new("git");
    command.arg("-C").arg(dir).args([
        "--no-optional-locks",
        "--literal-pathspecs",
        "-c",
        "core.pager=",
        "-c",
        "color.ui=false",
        "symbolic-ref",
        "--quiet",
        "--short",
        "HEAD",
    ]);
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    let output = command.env("GIT_TERMINAL_PROMPT", "0").output().ok()?;
    if !output.status.success() {
        return None;
    }
    let name = String::from_utf8(output.stdout).ok()?;
    let name = name.trim();
    (!name.is_empty() && !name.contains(['\n', '\r'])).then(|| name.to_owned())
}

impl App {
    pub(in crate::tui) fn draw_turn_status(&mut self, frame: &mut Frame, area: Rect, tick: u64) {
        self.layout.stop = Rect::default();
        if area.is_empty() {
            return;
        }
        let area = area.inner(Margin::new(1, 0));
        if area.is_empty() {
            return;
        }
        let text = format!("[{}]", self.locale.text("tui.turn_stop_btn"));
        let w = (text.width() as u16).min(area.width);
        let stop = Rect::new(area.right() - w, area.y, w, 1);
        self.layout.stop = stop;
        let p = theme::current();
        let hovering = self
            .layout
            .pointer
            .is_some_and(|(x, y)| stop.contains((x, y).into()));
        let mut line = if let Some(phase) = self.phases.phase {
            let label =
                self.phases
                    .resolve_label(Instant::now(), self.cancel_requested, self.locale);
            phase_line_with_label_localized(
                tick,
                phase,
                &label,
                self.phase_elapsed(),
                self.run_elapsed(),
                self.conversation.pending_steering_count(),
                self.cancel_requested,
                self.locale,
            )
        } else {
            let key = if self.pending_permission.is_some() {
                "tui.approval_wait"
            } else if self.pending_ask_user.is_some() {
                "tui.question_wait"
            } else {
                "tui.header_running"
            };
            Line::from(Span::styled(self.locale.text(key), p.muted()))
        };
        if let Some(summary) = self.next_turn_summary() {
            line.spans
                .push(Span::styled(format!(" · {summary}"), p.muted()));
        }
        let mut left = Rect::new(area.x, area.y, area.width - w, 1);
        if left.width >= 60 && self.run_usage_acc.output_tokens > 0 {
            let tokens = format!(
                " {}{} ",
                glyphs::choose("⇣", "↓"),
                format_tokens(self.run_usage_acc.output_tokens)
            );
            let width = tokens.width() as u16;
            frame.render_widget(
                Span::styled(tokens, theme::style(theme::Role::Dim)),
                Rect::new(stop.x - width, stop.y, width, 1),
            );
            left.width -= width;
        }
        frame.render_widget(line, left);
        frame.render_widget(
            Span::styled(
                text,
                p.muted()
                    .add_modifier(if hovering {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    })
                    .fg(if hovering {
                        p.accent_error
                    } else {
                        p.gray_bright
                    }),
            ),
            stop,
        );
    }
    pub(in crate::tui) fn draw_top_line(
        &self,
        frame: &mut Frame,
        area: Rect,
        mut left: Vec<Span<'static>>,
        path: String,
        header: &HeaderModel<'_>,
    ) {
        let p = theme::current();
        if let Some(brand) = left.first_mut() {
            brand.style = Style::default()
                .fg(p.accent_brand)
                .add_modifier(Modifier::BOLD)
        }
        let inner = area;
        let width = usize::from(inner.width);
        let brand = left;
        let mut left = Vec::new();
        let right_budget = width.saturating_sub(4);
        let mut right = brand;
        right.extend(self.header_status(header, width, right_budget));
        let right_w = right
            .iter()
            .map(Span::width)
            .sum::<usize>()
            .min(right_budget);
        let left_w = width.saturating_sub(right_w);
        if let Some(branch) = self.layout.branch.as_ref().filter(|_| left_w >= 24) {
            left.push(Span::styled(
                format!(" {} {branch}", glyphs::choose("⎇", "*")),
                Style::default().fg(p.text_secondary),
            ));
        }
        let used = left.iter().map(Span::width).sum::<usize>() + 3;
        // 传入的路径已经做过末两段保留。这里只处理仍然放不下的窄行。
        let short = std::path::Path::new(&path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&path);
        let path = if path.width() + used > left_w {
            short
        } else {
            &path
        };
        left.push(Span::styled(
            format!(" · {path}"),
            theme::style(theme::Role::Dim),
        ));
        let left_content = left.iter().map(Span::width).sum::<usize>();
        let right_content = right.iter().map(Span::width).sum::<usize>();
        frame.render_widget(
            Line::from(left),
            Rect::new(inner.x, inner.y, left_w as u16, 1.min(inner.height)),
        );
        frame.render_widget(
            Line::from(right).right_aligned(),
            Rect::new(
                inner.x + left_w as u16,
                inner.y,
                right_w as u16,
                1.min(inner.height),
            ),
        );
        let gap_x = inner
            .x
            .saturating_add(left_content as u16)
            .saturating_add(1);
        let gap_right = inner
            .right()
            .saturating_sub(right_content as u16)
            .saturating_sub(1);
        self.layout
            .header_gap
            .set(if gap_right > gap_x && inner.height > 0 {
                Rect::new(gap_x, inner.y, gap_right - gap_x, 1)
            } else {
                Rect::default()
            });
    }
    fn header_status(
        &self,
        _header: &HeaderModel<'_>,
        width: usize,
        right_budget: usize,
    ) -> Vec<Span<'static>> {
        let Some(version) = self.update_version.as_ref() else {
            return Vec::new();
        };
        let update = self
            .locale
            .render(&UiMessage::new("tui.update_available").arg("version", version.as_str()));
        if update.width() + 2 > right_budget.min(width / 2) {
            return Vec::new();
        }
        vec![
            Span::styled(" ", theme::current().dim()),
            Span::styled(update, theme::style(theme::Role::Success)),
        ]
    }
    pub(in crate::tui) fn composer_chrome(&self, mut block: Block<'static>) -> Block<'static> {
        let color = self.composer_border_color();
        let caption = theme::chrome_caption(self.composer_caption_focused());
        if let Some(title) = &self.session_title {
            let shown =
                truncate_display_width(title, self.input_area.width.saturating_sub(12) as usize);
            block = block.title_top(
                self.composer_edge_caption(Line::from(format!(" {shown} ")).style(caption)),
            );
        }
        block
            .padding(Padding::new(COMPOSER_PAD, COMPOSER_PAD, 0, 0))
            .border_type(glyphs::border_type())
            .border_style(Style::default().fg(color))
    }

    /// 右边框前留一列横线，使上下边框里的文字和 `❯` 的左边距一样，不贴角。
    pub(super) fn composer_edge_caption(&self, mut line: Line<'static>) -> Line<'static> {
        line.spans.push(Span::styled(
            "─",
            Style::default().fg(self.composer_border_color()),
        ));
        line.right_aligned()
    }

    fn composer_border_color(&self) -> ratatui::style::Color {
        let p = theme::current();
        // 主输入区失焦（模态弹窗或右工作区激活）时统一柔暗边框，确保左右激活态肉眼一眼可辨；
        // 右下角模式徽章文字仍保留语义色，不削弱安全提示。
        if self.discovery_modal_open() || self.workbench_has_key_focus() {
            return p.prompt_border;
        }
        let plan = self
            .application
            .as_ref()
            .is_some_and(|a| a.plan_mode_active())
            || self.native_plan_active()
            || self.dsh_plan_label_key().is_some();
        if plan {
            p.accent_plan
        } else if self.dsh_full_access_active()
            || self.current_permission_mode() == PermissionMode::FullAccess
        {
            p.accent_warning
        } else if self
            .application
            .as_ref()
            .and_then(|a| a.goal().ok().flatten())
            .is_some_and(|g| g.armed)
        {
            p.accent_success
        } else {
            p.prompt_border_active
        }
    }

    pub(super) fn composer_caption_focused(&self) -> bool {
        self.layout.block_focus.is_none()
            && self.layout.viewer.is_none()
            && !self.workbench_has_key_focus()
            && !self.discovery_modal_open()
    }
}

impl App {
    pub(in crate::tui) fn welcome_animating(&self) -> bool {
        !self.appearance.reduce_motion
            && self.conversation.is_empty()
            && self.layout.body.width >= 38
            && self.layout.body.height >= 14
            && !self.running
            && !self.trust_prompt
            && !self.discovery_modal_open()
            && self.discovery.picker.is_none()
            && !self.p1.file_picker.open
            && theme::level() != theme::ColorLevel::None
            && !self.workbench_is_modal()
            && self.language_picker.is_none()
    }
}

/// Context-meter color shared by the resting token text and the hover blocks.
/// Calm usage stays on ordinary text, then the user accent. Warning and error
/// arrive only once the window is tight (50 / 65 / 75 / 85 / 95, the grok
/// context bar). On a bandless terminal palette the calm stops stay on the
/// terminal foreground: blending those named colors painted an unreadable gray.
pub(in crate::tui) fn context_color(fraction: f64) -> ratatui::style::Color {
    let p = theme::current();
    let calm = if p.is_bandless() {
        p.text_primary
    } else {
        p.accent_user
    };
    let stops = [
        (0.0, p.text_primary),
        (0.50, calm),
        (0.65, calm),
        (0.75, p.accent_warning),
        (0.85, p.accent_warning),
        (0.95, p.accent_error),
    ];
    for pair in stops.windows(2) {
        let [(a, low), (b, high)] = [pair[0], pair[1]];
        if fraction <= b {
            return theme::blend(low, high, ((fraction - a) / (b - a)).clamp(0.0, 1.0));
        }
    }
    p.accent_error
}
const CONTEXT_GAUGE_MIN_WIDTH: usize = 4;
const GAUGE_BLOCKS: [&str; 9] = ["", "▏", "▎", "▍", "▌", "▋", "▊", "▉", "█"];
const GAUGE_SHADES: [&str; 9] = ["", "░", "░", "░", "▒", "▒", "▓", "▓", "█"];

/// 1/8 格精度上下文进度色块 + 百分比：色块宽度自适应占满原上下文槽位余量，
/// 保证悬停前后总宽一致且与左侧分隔符之间不留多余空隙。
fn context_gauge_spans(
    bar_width: usize,
    fraction: f64,
    fill_color: ratatui::style::Color,
) -> Vec<Span<'static>> {
    let clamped = fraction.clamp(0.0, 1.0);
    let total_eighths = (clamped * (bar_width * 8) as f64).round() as usize;
    let full = (total_eighths / 8).min(bar_width);
    let rem = total_eighths % 8;
    let table = if glyphs::legacy() {
        &GAUGE_SHADES
    } else {
        &GAUGE_BLOCKS
    };
    let palette = theme::current();
    let bandless = palette.is_bandless();
    let mut spans = Vec::with_capacity(bar_width + 1);
    for cell in 0..bar_width {
        let (symbol, filled) = if cell < full {
            (table[8], true)
        } else if cell == full && rem > 0 {
            (table[rem], true)
        } else if bandless {
            (glyphs::choose("░", "-"), false)
        } else {
            (" ", false)
        };
        let style = match (filled, bandless) {
            (true, true) => Style::default().fg(fill_color),
            (true, false) => Style::default().fg(fill_color).bg(palette.bg_highlight),
            (false, true) => Style::default().fg(palette.gray_dim),
            (false, false) => Style::default().bg(palette.bg_highlight),
        };
        spans.push(Span::styled(symbol, style));
    }
    spans.push(Span::styled(
        format!(" {:.1}%", clamped * 100.0),
        Style::default().fg(palette.text_primary),
    ));
    spans
}

impl App {
    pub(super) fn context_suffix(
        &self,
        segments: &[String],
        budget: usize,
        bar_area: Rect,
    ) -> Line<'static> {
        let numbers = if self.dsh.is_some() {
            self.dsh_context()
        } else {
            let window = if self.native.is_some() {
                self.native_window()
            } else {
                self.config.max_context_tokens.map(u64::from)
            };
            window.map(|w| {
                (
                    self.last_turn_usage
                        .as_ref()
                        .map_or(0, |u| u.input_tokens.saturating_add(u.output_tokens)),
                    w,
                )
            })
        };
        let Some(((used, total), (context, other))) = numbers.zip(segments.split_last()) else {
            self.layout.context_usage.set(Rect::default());
            let text = fit_status_suffix(segments, budget);
            return if text.is_empty() {
                Line::default()
            } else {
                Line::from(text)
            };
        };
        let context_w = context.width();
        if context_w > budget {
            self.layout.context_usage.set(Rect::default());
            return Line::default();
        }
        let fraction = (used as f64 / total.max(1) as f64).clamp(0.0, 1.0);
        let pct_text = format!(" {:.1}%", fraction * 100.0);
        let bar_w = context_w
            .saturating_sub(pct_text.width())
            .max(CONTEXT_GAUGE_MIN_WIDTH);
        let gauge_w = bar_w + pct_text.width();
        let hit_w = context_w.max(gauge_w).min(usize::from(bar_area.width)) as u16;
        let hit_rect = Rect::new(bar_area.right().saturating_sub(hit_w), bar_area.y, hit_w, 1);
        self.layout.context_usage.set(hit_rect);
        let hovered = gauge_w <= budget
            && self
                .layout
                .pointer
                .is_some_and(|point| hit_rect.contains(point.into()));

        let rendered_w = if hovered { gauge_w } else { context_w };
        let full_prefix = other.join(" · ");
        let prefix = if full_prefix.width() + rendered_w + 3 <= budget {
            full_prefix
        } else {
            String::new()
        };
        let mut spans = Vec::new();
        if !prefix.is_empty() {
            spans.push(Span::raw(prefix));
            spans.push(Span::styled(" · ", theme::style(theme::Role::Faint)));
        }
        let color = context_color(fraction);
        if hovered {
            spans.extend(context_gauge_spans(bar_w, fraction, color));
        } else {
            spans.push(Span::styled(context.clone(), Style::default().fg(color)));
        }
        Line::from(spans)
    }
}

#[cfg(all(test, feature = "runtime-tests"))]
mod tests {
    use super::*;
    use crate::tui::snapshot_tests::Harness;

    #[test]
    fn hovering_context_usage_switches_to_fractional_gauge_and_percentage() {
        let mut harness = Harness::trusted("context-hover-gauge", 140, 24);
        harness.app.config.max_context_tokens = Some(500_000);
        harness.app.last_turn_usage = Some(Usage {
            input_tokens: 349_000,
            output_tokens: 1_000,
            ..Default::default()
        });
        harness.draw_projection();

        let hit = harness.app.layout.context_usage.get();
        assert!(!hit.is_empty(), "context usage hitbox must be registered");
        let row_text = |h: &Harness| {
            let buf = h.terminal.backend().buffer();
            (0..buf.area.width)
                .map(|x| buf[(x, hit.y)].symbol())
                .collect::<String>()
        };
        let resting = row_text(&harness);
        assert!(
            resting.contains("350k/500k"),
            "resting shows numbers: {resting}"
        );
        assert!(!resting.contains("70.0%"), "{resting}");

        // 鼠标悬停到上下文占用区域 → 切换为色块进度条 + 百分比。
        harness.event(UiEvent::Terminal(Event::Mouse(MouseEvent {
            kind: MouseEventKind::Moved,
            column: hit.x,
            row: hit.y,
            modifiers: KeyModifiers::NONE,
        })));
        harness.draw_projection();
        let hovered = row_text(&harness);
        assert!(
            hovered.contains("70.0%"),
            "hovered shows percentage: {hovered}"
        );
        assert!(
            hovered.contains('█'),
            "hovered shows block gauge: {hovered}"
        );
        assert!(!hovered.contains("350k/500k"), "{hovered}");

        // 鼠标移出后恢复数字显示。
        harness.event(UiEvent::Terminal(Event::Mouse(MouseEvent {
            kind: MouseEventKind::Moved,
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        })));
        harness.draw_projection();
        let restored = row_text(&harness);
        assert!(
            restored.contains("350k/500k"),
            "restored to numbers: {restored}"
        );
    }

    #[test]
    fn chinese_docked_status_bar_matches_actual_buffer_cells_and_wakes_unchanged_hover() {
        let mut harness = Harness::trusted("context-hover-zh-dock", 180, 28);
        harness.app.locale =
            LocaleContext::new(clat_core::client_ports::presentation::Locale::Simplified);
        harness.app.balance = Some("99%".into());
        harness.app.config.max_context_tokens = Some(1_000_000);
        harness.app.last_turn_usage = Some(Usage {
            input_tokens: 30_000,
            output_tokens: 0,
            ..Default::default()
        });
        harness.key(KeyCode::F(6));
        harness.draw_projection();
        assert!(harness.app.workbench_docked());

        // 从实际渲染出的终端缓冲里反查 “上” 字和 “M” 的真实屏幕坐标，
        // 验证 context_usage 命中框与真实绘制位置逐列重合。
        let buf = harness.terminal.backend().buffer();
        let (ctx_x, ctx_y) = (0..buf.area.height)
            .find_map(|y| {
                (0..buf.area.width)
                    .find(|&x| buf[(x, y)].symbol() == "上" && buf[(x + 2, y)].symbol() == "下")
                    .map(|x| (x, y))
            })
            .expect("rendered 中文 上下文 label in status bar");

        let hit = harness.app.layout.context_usage.get();
        assert!(
            hit.contains((ctx_x, ctx_y).into()),
            "hit {hit:?} must cover rendered 上下文 at ({ctx_x}, {ctx_y})"
        );

        let move_in = UiEvent::Terminal(Event::Mouse(MouseEvent {
            kind: MouseEventKind::Moved,
            column: ctx_x,
            row: ctx_y,
            modifiers: KeyModifiers::NONE,
        }));
        assert!(
            !harness.app.unchanged_hover(&move_in, None),
            "entering context_usage must wake repaint loop"
        );
        harness.event(move_in);
        harness.draw_projection();

        assert!(harness.app.hover_uses_link_pointer());
        let row: String = (0..harness.terminal.backend().buffer().area.width)
            .map(|x| harness.terminal.backend().buffer()[(x, ctx_y)].symbol())
            .collect();
        assert!(row.contains("3.0%"), "hovered row must show 3.0%: {row}");
        assert!(!row.contains("30k/1M"), "resting label replaced: {row}");
        assert!(
            !row.contains("·  "),
            "gauge bar must sit flush after separator with no extra blank gap: {row}"
        );
        // 色块起始列必须紧贴原 “上” 字起点，前缀不发生任何位移。
        assert_eq!(
            harness.terminal.backend().buffer()[(ctx_x, ctx_y)].bg,
            theme::current().bg_highlight,
            "gauge track starts right at original context label column"
        );
    }
}
