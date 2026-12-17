use super::*;
use crate::PermissionMode;
use serde_json::json;

mod performance;
mod subagents;

/// 测试用 dsh 态 App：不触网（通道握在测试手里），WS 标记已开。
fn dsh_app() -> (App, Receiver<DshTask>) {
    let mut app = App::open_dsh(3080).expect("dsh app opens");
    app.test_freeze_tick = true;
    app.clipboard_writer = discard_clipboard_sink;
    let (task_tx, task_rx) = mpsc::channel::<DshTask>();
    let (events_tx, _events_rx) = backend::event_channel();
    let mut state = DshState::new(3080, describe_fixture(), task_tx, events_tx);
    state.test_mark_ws_open();
    state.current_session = Some("session-test".into());
    app.dsh = Some(state);
    app.dsh_connect = None;
    app.dsh_connect_rx = None;
    // 记忆文件改道临时路径——测试不得触碰真实 ~/.clat。
    app.dsh_memory_path = std::env::temp_dir().join(format!(
        "clat-dsh-memo-test-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    (app, task_rx)
}

#[test]
fn dsh_header_branch_follows_the_session_directory() {
    let root = std::env::temp_dir().join(format!("clat-dsh-branch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let init = std::process::Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["init", "-b", "main"])
        .status()
        .unwrap();
    assert!(init.success());
    let (mut app, _requests) = dsh_app();
    app.dsh.as_mut().unwrap().workspace = Some(root.display().to_string());
    let (tx, rx) = mpsc::sync_channel(4);
    app.event_sender = Some(tx);
    app.request_header_branch();
    let event = rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("session branch");
    app.handle_ui_event(event);
    assert_eq!(app.layout.branch.as_deref(), Some("main"));
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn dsh_slash_menu_lists_the_local_editor_command() {
    let (app, _requests) = dsh_app();
    let commands = dsh_help_commands(app.locale);
    let editor = commands.iter().find(|command| command.name == "editor");
    assert!(editor.is_some());
}

#[test]
fn dsh_language_command_stays_on_this_terminal() {
    let (mut app, requests) = dsh_app();
    app.input.insert_str("/language");
    app.submit_input();
    assert!(app.language_picker.is_some());
    assert!(requests.try_recv().is_err());
}

#[test]
fn dsh_exit_closes_the_terminal_without_calling_the_host() {
    let (mut app, requests) = dsh_app();
    app.input.insert_str("/exit");
    app.submit_input();
    assert!(app.should_quit);
    assert!(requests.try_recv().is_err());
}

#[test]
fn dsh_schedule_refresh_takes_precedence_over_conversation_reasoning() {
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

    let (mut app, _requests) = dsh_app();
    app.dsh.as_mut().unwrap().client = DshClient::new(0);
    app.open_dsh_schedule();
    let dsh = app.dsh.as_ref().unwrap();
    let (generation, first_request) = (dsh.generation, dsh.schedule_request);
    app.dsh_schedule_reply(
        generation,
        first_request,
        Ok(crate::dsh::schedule::Reply::List(vec![])),
    );

    let refresh = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL);
    app.handle_ui_event(UiEvent::Terminal(Event::Key(refresh)));

    assert_eq!(
        app.dsh.as_ref().unwrap().schedule_request,
        first_request + 1
    );
    assert!(app.conversation.toggle_reasoning());
    assert!(!app.conversation.toggle_reasoning());
    app.handle_ui_event(UiEvent::Terminal(Event::Key(KeyEvent::from(KeyCode::Esc))));
    app.handle_ui_event(UiEvent::Terminal(Event::Key(refresh)));
    // 面板关掉之后 Ctrl+R 是恢复会话，不再展开思考。
    assert!(app.conversation.toggle_reasoning());
}

#[test]
fn dsh_composer_shows_plan_mode_without_opening_the_workbench() {
    use crate::dsh::projections::Change;

    let (mut app, _requests) = dsh_app();
    app.dsh_projection_baseline(
        "session-test",
        serde_json::from_value(json!({
            "asOfSeq": 1,
            "values": {
                "plan": {"active": false, "pending": false},
                "permissions": {"currentValue": "workspace-write"}
            }
        }))
        .unwrap(),
    );
    assert_eq!(app.dsh_plan_label_key(), None);
    let set_plan = |app: &mut App, seq, value| {
        app.dsh_projection_changes(
            "session-test",
            seq,
            vec![Change {
                key: "plan".into(),
                val: value,
            }],
        );
    };
    set_plan(&mut app, 2, json!({"active": false, "pending": true}));
    assert_eq!(app.dsh_plan_label_key(), Some("tui.dsh_plan_pending"));
    set_plan(&mut app, 3, json!({"active": true, "pending": false}));
    assert_eq!(app.dsh_plan_label_key(), Some("web.plan"));
    let badge = app
        .input_permission_badge()
        .expect("composer badge")
        .spans
        .into_iter()
        .map(|span| span.content.to_string())
        .collect::<String>();
    assert!(badge.contains(app.locale.text("web.plan")));
    assert!(badge.contains("·"));
    set_plan(&mut app, 4, json!({"active": false, "pending": false}));
    assert_eq!(app.dsh_plan_label_key(), None);
    assert!(!app.workbench_has_key_focus());
}

#[test]
fn bare_dsh_skills_survives_composer_refresh_and_enter_only_inserts() {
    use crate::dsh::commands::{Catalog, Skill};

    let (mut app, requests) = dsh_app();

    app.input.insert_str("/skills");
    let enter = || UiEvent::Terminal(Event::Key(KeyCode::Enter.into()));
    app.handle_ui_event(enter());
    finish_unmatched_command(&mut app, &requests, "/skills");

    let DshTask::Commands {
        session,
        generation,
        target: CommandCatalogTarget::Picker(picker),
    } = requests
        .try_recv()
        .expect("request the active session skill catalog")
    else {
        panic!("expected a native catalog request")
    };
    assert!(
        app.discovery.picker.is_some(),
        "the composer refresh must retain the skills picker"
    );
    app.handle_dsh_reply(TaskReply::Commands {
        session,
        generation,
        target: CommandCatalogTarget::Picker(picker),
        result: Ok(Catalog {
            commands: Vec::new(),
            skills: Ok(vec![Skill {
                name: "review-fixture".into(),
                description: "Review a fixture".into(),
                path: Some("SKILL.md".into()),
                model_invocable: Some(false),
            }]),
        }),
    });
    assert!(app.dsh_skill_preview_matches("review-fixture", picker));
    app.handle_ui_event(enter());
    assert_eq!(app.input.text(), "/review-fixture ");
    assert!(app.discovery.picker.is_none());
    assert!(
        requests.try_recv().is_err(),
        "insertion must not submit a model turn"
    );
}

/// FIX-5/CA-08：丢弃 sink——dsh 测试不写真实终端。
fn discard_clipboard_sink(_: &[u8]) -> bool {
    true
}

fn describe_fixture() -> Value {
    serde_json::json!({
        "version": "0.1.1-rc.2", "cwd": "/home/dev/dsh-project",
        "provider": "deepseek", "model": "test-model",
        "attachedSessions": 1, "home": "/home/dev"
    })
}

/// 绑一个临时端口再立刻释放 → 连接必拒（不写死端口，抗环境）。
fn scratch_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("scratch port");
    let port = listener.local_addr().expect("addr").port();
    drop(listener);
    port
}

fn event(app: &mut App, event: DshEvent) {
    app.handle_dsh_event(event);
}

/// 以 App 当前代际注入帧（代际不匹配的腿在测试里显式手写）。
fn frame(app: &mut App, frame: DshFrame) {
    let generation = app.dsh.as_ref().map(|dsh| dsh.generation).unwrap_or(0);
    event(app, DshEvent::Frame { generation, frame });
}

fn session_event(kind: &str, seq: u64, data: Value) -> SessionEvent {
    SessionEvent::new(kind, seq, 1_700_000_000_000 + seq as i64 * 1000, data)
}

/// 落盘级（surface）事件：转录装配只认带 items 的事件。
fn surface(kind: &str, seq: u64, data: Value) -> SessionEvent {
    session_event(kind, seq, data).append(Vec::new())
}

#[test]
fn dsh_fork_submits_once_until_the_current_host_replies() {
    let (mut app, tasks) = dsh_app();

    assert!(app.dispatch_dsh_client_command("/fork"));
    assert!(app.dispatch_dsh_client_command("/fork"));
    let DshTask::Fork {
        session,
        generation,
    } = tasks.try_recv().unwrap()
    else {
        panic!("expected one native fork");
    };
    assert!(tasks.try_recv().is_err());

    let reply = |generation| TaskReply::Forked {
        source: session.clone(),
        generation,
        result: Err(crate::dsh::client::DshApiError {
            code: "session/fork-unavailable".into(),
            message: "fixture rejection".into(),
        }),
    };
    app.handle_dsh_reply(reply(generation + 1));
    assert!(app.dispatch_dsh_client_command("/fork"));
    assert!(tasks.try_recv().is_err());

    app.handle_dsh_reply(reply(generation));
    assert!(app.dispatch_dsh_client_command("/fork"));
    assert!(matches!(tasks.try_recv(), Ok(DshTask::Fork { .. })));
}

#[test]
fn dsh_question_submits_checked_labels_with_custom_text() {
    let (mut app, tasks) = dsh_app();

    frame(
        &mut app,
        DshFrame::QuestionRequested {
            rpc_id: "multi-question".into(),
            session_id: "session-test".into(),
            wait: None,
            questions: json!([{
                "id": "q",
                "question": "Choose several",
                "multiSelect": true,
                "options": [{"label": "Alpha"}, {"label": "Beta"}, {"label": "Gamma"}]
            }]),
        },
    );
    let press = |app: &mut App, code: KeyCode| {
        app.handle_ui_event(UiEvent::Terminal(Event::Key(code.into())));
        app.poll_dsh();
    };
    for key in [
        KeyCode::Char(' '),
        KeyCode::Down,
        KeyCode::Char(' '),
        KeyCode::Char(' '),
        KeyCode::Down,
        KeyCode::Char(' '),
        KeyCode::Char('c'),
        KeyCode::Char('X'),
    ] {
        press(&mut app, key);
        assert!(tasks.try_recv().is_err());
    }
    press(&mut app, KeyCode::Enter);
    let Ok(DshTask::Respond { rpc_id, result }) = tasks.try_recv() else {
        panic!("expected one structured DSH question answer");
    };
    assert_eq!(rpc_id, "multi-question");
    assert_eq!(
        result["answer"]["answers"],
        json!([{
            "id": "q", "selected": ["Alpha", "Gamma"], "custom": "X"
        }])
    );
}

#[test]
fn dsh_timed_question_hides_then_reopens_through_the_current_host_state() {
    let (mut app, requests) = dsh_app();
    let questions = json!([{"id": "q", "question": "What next?"}]);
    frame(
        &mut app,
        DshFrame::QuestionRequested {
            rpc_id: "live".into(),
            session_id: "session-test".into(),
            questions: questions.clone(),
            wait: Some(crate::dsh::questions::Wait {
                call_id: "tool-call".into(),
                timed: true,
            }),
        },
    );
    assert!(app.pending_ask_user.is_some());
    app.handle_ui_event(UiEvent::Terminal(Event::Key(KeyCode::Esc.into())));
    app.poll_dsh();
    assert!(app.pending_ask_user.is_none());
    assert!(
        requests.try_recv().is_err(),
        "hiding does not answer the host"
    );
    app.open_dsh_continued_questions("");
    assert!(
        app.pending_ask_user.is_some(),
        "the live question can be reopened"
    );

    app.dsh_projection_changes("session-test", 10, vec![crate::dsh::projections::Change {
        key: "userQuestions".into(),
        val: json!({"active": [{"state": "continued", "callId": "tool-call", "questions": questions}]}),
    }]);
    assert!(
        app.pending_ask_user.is_none(),
        "the timed waterfall retires when the host continues"
    );
    app.open_dsh_continued_questions("");
    assert!(app.pending_ask_user.is_some());
    assert!(matches!(
        app.dsh.as_ref().unwrap().pending_question.as_ref().unwrap().channel,
        questions::Channel::Continued(ref call) if call == "tool-call"
    ));
}

#[test]
fn dsh_question_escape_only_declines_the_question() {
    let (mut app, tasks) = dsh_app();

    app.running = true;
    frame(
        &mut app,
        DshFrame::QuestionRequested {
            rpc_id: "question-response".into(),
            session_id: "session-test".into(),
            wait: None,
            questions: json!([{"id":"q", "question":"Choose one", "options":[{"label":"A"}]}]),
        },
    );
    assert!(app.pending_ask_user.is_some());
    app.handle_ui_event(UiEvent::Terminal(Event::Key(KeyCode::Esc.into())));
    app.poll_dsh();
    assert!(app.pending_ask_user.is_none());
    assert!(app.running && !app.cancel_requested);
    assert!(
        matches!(tasks.try_recv(), Ok(DshTask::Respond { rpc_id, result })
        if rpc_id == "question-response" && result == backend::question_cancelled_response())
    );
    assert!(tasks.try_recv().is_err());
}

#[test]
fn dsh_cancel_unconfirmed_allows_retry_and_acceptance_waits_for_turn_end() {
    let (mut app, tasks) = dsh_app();

    let generation = app.dsh.as_ref().unwrap().generation;
    let first = uuid::Uuid::new_v4();
    let retry = uuid::Uuid::new_v4();
    app.running = true;
    app.input.insert_str("keep this draft");
    let arm = |app: &mut App, id| {
        app.cancel_requested = true;
        app.dsh.as_mut().unwrap().stop_request = Some(cancel::Ticket::fixture(id));
    };
    let reply = |app: &mut App, generation, request, result| {
        app.handle_dsh_reply(TaskReply::Cancelled {
            session: "session-test".into(),
            generation,
            request,
            result,
        });
    };
    let timeout = || {
        Err(crate::dsh::client::DshApiError {
            code: "transport".into(),
            message: "timeout".into(),
        })
    };
    arm(&mut app, first);
    reply(&mut app, generation + 1, first, timeout());
    assert!(app.cancel_requested);
    reply(&mut app, generation, first, timeout());
    assert!(app.running);
    assert!(!app.cancel_requested);
    assert_eq!(app.input.text(), "keep this draft");
    assert!(tasks.try_recv().is_err());

    arm(&mut app, retry);
    reply(&mut app, generation, first, timeout());
    assert!(app.cancel_requested);
    reply(&mut app, generation, retry, Ok(()));
    assert!(app.running && app.cancel_requested);
    app.dsh_reduce_event_metadata(
        "session-test",
        &surface("turn/end", 1, json!({"reason": {"kind": "aborted"}})),
    );
    assert!(!app.running && !app.cancel_requested);
    assert_eq!(app.input.text(), "keep this draft");
}

#[test]
fn native_follow_backfills_before_applying_live_events_and_drops_duplicates() {
    let (mut app, tasks) = dsh_app();

    let make_message = |seq, text| {
        surface(
            "user/message",
            seq,
            json!({
                "content": [{"type": "text", "text": text}]
            }),
        )
    };
    let first = make_message(1, "prior message");
    let missed = make_message(2, "backfilled message");
    let live = make_message(3, "new live message");
    let send = |app: &mut App, event| {
        frame(
            app,
            DshFrame::SessionEvent {
                session_id: "session-test".into(),
                event,
            },
        )
    };

    send(&mut app, first.clone());
    send(&mut app, live.clone());
    assert!(
        matches!(tasks.try_recv(), Ok(DshTask::CatchUpHistory { session, after: 1, .. }) if session == "session-test")
    );
    assert!(!rendered_text(&mut app).contains("new live message"));
    app.dsh_load_history(
        "session-test".into(),
        vec![first, missed, live.clone()],
        Some(1),
        false,
    );
    send(&mut app, live);
    let rendered = rendered_text(&mut app);
    assert_eq!(rendered.matches("prior message").count(), 1, "{rendered}");
    assert_eq!(
        rendered.matches("new live message").count(),
        1,
        "{rendered}"
    );
    assert!(
        rendered.find("backfilled message").unwrap() < rendered.find("new live message").unwrap()
    );
}

/// 会话视图的纯文本投影（判内容用）。
fn rendered_text(app: &mut App) -> String {
    use crate::tui::conversation::ToolCardVisibility;
    app.conversation.ensure_rendered(80);
    let total = app.conversation.total_lines(ToolCardVisibility::Collapsed);
    (0..total)
        .map(|row| {
            app.conversation
                .row_plain_text(row, 80, ToolCardVisibility::Collapsed)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn dsh_live_round_clock_and_fold_share_replay_identity() {
    let (mut app, _) = dsh_app();
    app.dsh_reduce_session_event(
        "session-test",
        session_event("turn/start", 1, json!({"turn": 1})),
    );
    app.dsh_reduce_session_event(
        "session-test",
        surface(
            "user/message",
            2,
            json!({"content":[{"type":"text","text":"question"}]}),
        ),
    );
    assert!(app.conversation.live_clock_running());
    app.dsh_reduce_session_event(
        "session-test",
        surface(
            "assistant/message",
            3,
            json!({"turn":1,"step":1,"content":[{"type":"text","text":"answer"}]}),
        ),
    );
    app.dsh_reduce_session_event(
        "session-test",
        session_event(
            "turn/end",
            4,
            json!({"turn":1,"reason":{"kind":"completed"}}),
        ),
    );
    assert!(!app.conversation.live_clock_running());
    app.conversation.set_rounds_context(false);
    assert_eq!(app.conversation.round_summaries().len(), 1);
    app.conversation.ensure_rendered(80);
    assert!(
        app.conversation
            .toggle_replay_round_at(0, usize::MAX, ToolCardVisibility::Collapsed)
            .is_some()
    );
}

/// §0-2（断线自动重连拍板）：LinkDown → 断线态 + 重连排程；到点
/// poll 发 Reconnect 任务且单飞；任务在途不重发（判别：删掉排程
/// 或单飞守卫即红）。
#[test]
fn link_down_schedules_and_poll_fires_a_single_reconnect() {
    let (mut app, task_rx) = dsh_app();
    event(
        &mut app,
        DshEvent::LinkDown {
            generation: 0,
            reason: "connection closed".into(),
        },
    );
    let dsh = app.dsh.as_ref().expect("state");
    assert!(!dsh.connected);
    assert!(dsh.reconnect_deadline().is_some(), "a retry is scheduled");
    assert!(
        dsh.banner
            .as_deref()
            .is_some_and(|b| b.contains("reconnecting"))
    );
    // 未到点：不发包。
    app.poll_dsh();
    assert!(task_rx.try_recv().is_err(), "not due yet — no task");
    // 到点（测试钩子把排程拨到过去）→ 恰一个 Reconnect。
    app.dsh.as_mut().unwrap().test_due_reconnect_now();
    app.poll_dsh();
    assert!(matches!(task_rx.try_recv(), Ok(DshTask::Reconnect)));
    assert!(
        task_rx.try_recv().is_err(),
        "single flight — no second task"
    );
    assert!(app.dsh.as_ref().unwrap().reconnecting);
}

/// Gateway 错误处置必须真正到达前端：暂态重连，契约错误停住并
/// 保留错误码。删掉 `retryable` 分支时至少一腿会红。
#[test]
fn stream_fault_disposition_controls_reconnect_schedule() {
    for (retryable, code) in [
        (true, "gateway/service-unavailable"),
        (false, "gateway/invocation-unavailable"),
    ] {
        let (mut app, _task_rx) = dsh_app();
        frame(
            &mut app,
            DshFrame::StreamError {
                message: format!("follow {code}: fault"),
                retryable,
            },
        );
        let dsh = app.dsh.as_ref().expect("state");
        assert!(!dsh.connected);
        assert_eq!(dsh.reconnect_deadline().is_some(), retryable);
        assert!(
            dsh.banner
                .as_deref()
                .is_some_and(|text| text.contains(code))
        );
    }
}

/// §0-5 + INV-U7（usage 口径与诚实呈现）：DSH 三计数不相交 →
/// Cache = cacheRead/(input+cacheRead)；contextWindow 缺席整段
/// 隐藏、出席显示 input+cacheRead 分子（判别：用本地口径公式即红）。
#[test]
fn usage_projection_uses_the_dsh_disjoint_counts() {
    let (mut app, _task_rx) = dsh_app();
    frame(
        &mut app,
        DshFrame::SessionEvent {
            session_id: "session-test".into(),
            event: session_event(
                "assistant/message",
                1,
                json!({"usage": {"inputTokens": 300, "cacheReadTokens": 100}}),
            ),
        },
    );
    assert_eq!(app.dsh_status_segments(), vec!["Cache: 25.00%".to_owned()]);
    // contextWindow 到场 → Context 段出现（分子 = 300+100）。
    frame(
        &mut app,
        DshFrame::SessionEvent {
            session_id: "session-test".into(),
            event: session_event(
                "request/context",
                2,
                json!({"provider": "deepseek", "model": "test-model", "contextWindow": 65536}),
            ),
        },
    );
    let segments = app.dsh_status_segments();
    assert_eq!(segments.len(), 2, "{segments:?}");
    assert!(segments[1].starts_with("Context: 400/"), "{}", segments[1]);
}

/// DSH 0.2.2-rc.5：`session/create` 遇到已有 `turn/start` 的 id 会另铸
/// 空白会话。/resume 必须直接打开所选 id，并带上它自己的 workspace。
/// 再发 Create 即红。
#[test]
fn adopt_session_opens_the_existing_id_without_create() {
    let (mut app, task_rx) = dsh_app();
    app.dsh_adopt_session(crate::tui::session_picker::DshResumeRow {
        session_id: "session-target".into(),
        workspace_title: "beta".into(),
        workspace_path: "/w/beta".into(),
        title: None,
        activity_ms: 0,
        migration_required: false,
    });
    assert_eq!(app.dsh.as_ref().unwrap().cwd(), "/w/beta");
    assert_eq!(
        app.dsh.as_ref().unwrap().current_session(),
        Some("session-target")
    );
    let mut saw_history = false;
    while let Ok(task) = task_rx.try_recv() {
        match task {
            DshTask::History { session } if session == "session-target" => saw_history = true,
            DshTask::Create { .. } => panic!("resume must not call session/create"),
            _ => {}
        }
    }
    assert!(saw_history, "resume loads history for the selected session");
}

/// §2.6 步骤 ③-⑥（Created 回执驱动切换）：转录重置、preset 投影
/// 清零、标题清空（判别：任一步缺席即红；作用域随 2026-08-23
/// 返工撤销，无⑦）。
#[test]
fn created_reply_switches_and_resets_session_state() {
    let (mut app, task_rx) = dsh_app();
    // 预置旧会话残留：内容 + preset + 标题。
    frame(
        &mut app,
        DshFrame::SessionEvent {
            session_id: "session-test".into(),
            event: session_event("sandbox/mode", 1, json!({"mode": "read-only"})),
        },
    );
    app.session_title = Some("old title".into());
    event(
        &mut app,
        DshEvent::Reply(TaskReply::Created("session-new".into())),
    );
    let dsh = app.dsh.as_ref().expect("state");
    assert_eq!(dsh.current_session(), Some("session-new"));
    assert_eq!(dsh.session_tail, "session-new");
    assert_eq!(
        dsh.permission_preset(),
        None,
        "preset re-projects from the new session"
    );
    assert_eq!(app.session_title, None);
    assert!(app.conversation.is_empty());
    assert!(matches!(
        task_rx.try_recv(),
        Ok(DshTask::History { session }) if session == "session-new"
    ));
}

/// SD-T2: the initial DSH page stays bounded, scrolling near the loaded
/// top sends exactly one cursor request, and prepending preserves the
/// bottom-relative reading anchor until `hasMore` is exhausted.
#[test]
fn dsh_history_pages_load_on_scroll_with_single_flight_and_stable_anchor() {
    let (mut app, task_rx) = dsh_app();
    event(
        &mut app,
        DshEvent::Reply(TaskReply::Created("session-window".into())),
    );
    assert!(matches!(
        task_rx.try_recv(),
        Ok(DshTask::History { session }) if session == "session-window"
    ));
    assert!(matches!(task_rx.try_recv(), Ok(DshTask::ModelNames)));
    event(
        &mut app,
        DshEvent::Reply(TaskReply::History {
            session: "session-window".into(),
            events: vec![surface(
                "user/message",
                10,
                json!({"content": [{"type": "text", "text": "newest page"}]}),
            )],
            first_seq: Some(10),
            has_more: true,
        }),
    );
    app.conversation_area = Rect::new(0, 0, 80, 24);
    app.conversation.ensure_rendered(77);
    app.conversation_rows = app.conversation.total_lines(app.card_visibility);
    app.conversation_scroll_from_bottom = 3;
    assert!(app.conversation.toggle_reasoning());
    let width = conversation_wrap_width(app.conversation_area);
    let row = (0..app.conversation_rows)
        .find(|row| {
            app.conversation
                .row_plain_text(*row, width, app.card_visibility)
                .contains("newest page")
        })
        .unwrap();
    app.conversation_start = row;
    let anchor = app
        .conversation
        .row_anchor(row, app.card_visibility)
        .unwrap();

    app.maybe_load_older_conversation();
    app.maybe_load_older_conversation();
    assert!(app.conversation_history_loading);
    let DshTask::OlderHistory(request) = task_rx.try_recv().unwrap() else {
        panic!("expected one older page request");
    };
    assert_eq!(request.session, "session-window");
    assert_eq!(request.before_seq, 10);
    assert!(
        task_rx.try_recv().is_err(),
        "an in-flight page suppresses duplicate scroll requests"
    );

    event(
        &mut app,
        DshEvent::Reply(TaskReply::OlderHistory {
            request,
            result: Ok(HistoryPage {
                events: vec![
                    surface(
                        "user/message",
                        0,
                        json!({"content": [{"type": "text", "text": "oldest page"}]}),
                    ),
                    surface(
                        "assistant/message",
                        1,
                        json!({
                            "turn": 1,
                            "step": 1,
                            "message": {
                                "role": "assistant",
                                "content": [
                                    {"type": "reasoning", "text": "first thought\nsecond thought"},
                                    {"type": "text", "text": "oldest answer"}
                                ],
                                "source": {"provider": "deepseek", "model": "test-model"}
                            }
                        }),
                    ),
                ],
                first_seq: Some(0),
                has_more: false,
            }),
        }),
    );
    let anchor_row = app
        .conversation
        .row_for_anchor(anchor, app.card_visibility)
        .unwrap();
    assert_eq!(
        app.conversation_start, anchor_row,
        "the same message remains the reading anchor"
    );
    assert!(
        app.conversation
            .row_plain_text(anchor_row, width, app.card_visibility)
            .contains("newest page")
    );
    assert!(!app.conversation_has_more);
    assert!(!app.conversation_history_loading);
    let text = rendered_text(&mut app);
    assert!(text.contains("first thought"), "{text}");
    assert!(text.contains("second thought"), "{text}");
    assert!(
        text.find("oldest page") < text.find("newest page"),
        "older facts prepend in chronological order: {text}"
    );
}

/// INV-U3（Ctrl+O 同一 ConversationModel 天然继承）：dsh 态三态循环。
#[test]
fn ctrl_o_cycles_card_visibility_in_dsh_mode() {
    use crate::tui::conversation::ToolCardVisibility;
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    let (mut app, _task_rx) = dsh_app();
    let before = app.card_visibility;
    app.handle_ui_event(UiEvent::Terminal(Event::Key(KeyEvent::new(
        KeyCode::Char('o'),
        KeyModifiers::CONTROL,
    ))));
    assert_ne!(app.card_visibility, before);
    app.handle_ui_event(UiEvent::Terminal(Event::Key(KeyEvent::new(
        KeyCode::Char('o'),
        KeyModifiers::CONTROL,
    ))));
    assert_eq!(
        app.card_visibility,
        ToolCardVisibility::default().next().next()
    );
}

#[test]
fn queue_frame_cannot_replace_the_projected_steering_items() {
    let (mut app, _task_rx) = dsh_app();
    app.dsh_projection_changes(
        "session-test",
        10,
        vec![crate::dsh::projections::Change {
            key: "inbox".into(),
            val: json!({"next-step": [
                {"id": "first", "source": {"kind": "user"}, "content": [{"type": "text", "text": "first"}]},
                {"id": "second", "source": {"kind": "user"}, "content": [{"type": "text", "text": "second"}]},
            ]}),
        }],
    );
    assert_eq!(app.conversation.pending_steering_count(), 2);
    frame(
        &mut app,
        DshFrame::Queue {
            session_id: "session-test".into(),
            items: json!([]),
        },
    );
    assert_eq!(app.conversation.pending_steering_count(), 2);
}

/// 退出清理（2026-08-23 拍板）：Drop 带走自己 spawn 的宿主；重连
/// respawn 时旧句柄被替换、旧宿主一并带走（判别：去掉任一 kill
/// 即红——sleep 30 会活过断言窗口）；旁观进程不受影响。unix 门控：
/// 进程名不可移植。
#[cfg(unix)]
fn alive(pid: u32) -> bool {
    std::process::Command::new("ps")
        .arg("-p")
        .arg(pid.to_string())
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

#[cfg(unix)]
fn sleeper() -> crate::dsh::connect::OwnedDshHost {
    crate::dsh::connect::OwnedDshHost::spawn(
        std::process::Command::new("sleep")
            .arg("30")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null()),
    )
    .expect("sleep spawns")
}

#[cfg(unix)]
#[test]
fn dropping_the_state_kills_the_host_we_spawned() {
    // 旁观进程：只杀自己持有的句柄，别人的进程不动。
    use command_group::CommandGroup as _;
    let mut witness = std::process::Command::new("sleep")
        .arg("30")
        .group_spawn()
        .expect("witness spawns");
    assert!(alive(witness.id()));

    // 腿 1：Drop 带走自己 spawn 的宿主。
    let (mut app, _task_rx) = dsh_app();
    let host = sleeper();
    let host_pid = host.id();
    app.dsh.as_mut().unwrap().adopt_spawned_host(Some(host));
    assert!(alive(host_pid));
    drop(app);
    assert!(!alive(host_pid), "Drop must take the spawned host down");

    // 腿 2：重连替换——旧宿主被带走、新句柄在位（随后 Drop 一并
    // 带走）。
    let (mut app, _task_rx) = dsh_app();
    let old_host = sleeper();
    let old_pid = old_host.id();
    app.dsh.as_mut().unwrap().adopt_spawned_host(Some(old_host));
    let new_host = sleeper();
    let new_pid = new_host.id();
    app.dsh.as_mut().unwrap().adopt_spawned_host(Some(new_host));
    assert!(!alive(old_pid), "replacement kills the old spawned host");
    assert!(alive(new_pid));
    drop(app);
    assert!(!alive(new_pid));

    // 旁观者全程存活，测试收尾带走。
    let witness_pid = witness.id();
    assert!(alive(witness_pid), "unrelated processes are never touched");
    let _ = witness.kill();
    let _ = witness.wait();
}

/// FIX-3/CA-03（2026-08-24 审计，pre-fix 红）：自启宿主的清理是
/// **树级**的——忽视 TERM 的后代必须随 leader 一起消失。走真实
/// 生产路径：ensure_online（spawn + 就绪行 + probe 指纹）→ 收养 →
/// Drop。pre-fix：普通 spawn + leader-only kill/wait → 后代存活
/// → 红。
#[cfg(unix)]
#[test]
fn spawned_host_cleanup_takes_the_whole_tree() {
    use std::io::{Read as _, Write as _};

    // 新协议假宿主（0.2.2-rc.5+ 合同，2026-12-08 随原生 gateway 守卫升级）：
    // describe 一律 401（不落 Legacy 指纹），就绪行带 launch token；
    // token 交换 303+Set-Cookie、catalog 200、session/events 探针回
    // session/not-found——ensure_online 的 spawn + 能力面 + native gateway
    // 验证三段全过，测试钉的仍是树级清理而非旧协议形状。
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let describe_port = server.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in server.incoming() {
            let Ok(mut stream) = stream else { continue };
            // 读走请求（头到 \r\n\r\n + content-length body）。
            let mut buf = Vec::new();
            let mut byte = [0u8; 1];
            while stream.read(&mut byte).is_ok_and(|n| n > 0) {
                buf.push(byte[0]);
                if buf.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            let head_text = String::from_utf8_lossy(&buf).into_owned();
            let length: usize = head_text
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.trim()
                        .eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse().ok())?
                })
                .unwrap_or(0);
            let mut body = vec![0u8; length];
            if length > 0 {
                let _ = stream.read_exact(&mut body);
            }
            let mut request_parts = head_text.lines().next().unwrap_or_default().split(' ');
            let method = request_parts.next().unwrap_or_default();
            let path = request_parts.next().unwrap_or_default();
            // 信封 rpcId 必须回显（client 校验）。
            let rpc_id = serde_json::from_slice::<serde_json::Value>(&body)
                .ok()
                .and_then(|value| value.get("rpcId").cloned())
                .unwrap_or(serde_json::json!("rpc-tree-test"));
            let response = if method == "GET" && path == "/?token=fake-token" {
                "HTTP/1.1 303 See Other\r\nLocation: /\r\nSet-Cookie: dsh-auth-x=v1.y; Path=/; HttpOnly\r\nContent-Length: 0\r\n\r\n".to_owned()
            } else if method == "POST"
                && (path == "/api/permissionPresets/catalog" || path == "/api/session/events")
            {
                let result = if path == "/api/session/events" {
                    serde_json::json!({"ok": false, "error": {"code": "session/not-found", "message": "no such session"}})
                } else {
                    serde_json::json!({"ok": true, "value": true})
                };
                let payload = serde_json::json!({
                    "type": "server-response",
                    "rpcId": rpc_id,
                    "result": result,
                })
                .to_string();
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                    payload.len()
                )
            } else {
                "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n".to_owned()
            };
            let _ = stream.write_all(response.as_bytes());
        }
    });

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let pidfile = std::env::temp_dir().join(format!("clat-dsh-tree-{stamp}.pid"));
    let script = std::env::temp_dir().join(format!("clat-dsh-tree-{stamp}.sh"));
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\n(trap '' TERM; exec sleep 60) &\necho $! > \"{pidfile}\"\n\
             echo \"dsh web: http://127.0.0.1:{describe_port}/?token=fake-token\"\nsleep 60\n",
            pidfile = pidfile.display(),
            describe_port = describe_port,
        ),
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    // preferred port：闲置 scratch（probe 失败 → 走 spawn 路径）。
    let scratch = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        port
    };
    let home = std::env::temp_dir();
    let online = crate::dsh::connect::ensure_online(scratch, script.to_str().unwrap(), Some(&home))
        .expect("fake dsh connects");
    let leader = online.child.as_ref().expect("we spawned it").id();

    // 等后代 pid 落盘（trap '' TERM + exec sleep：忽视 TERM 的后代）。
    let mut descendant = None;
    for _ in 0..100 {
        if let Ok(text) = std::fs::read_to_string(&pidfile)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            descendant = Some(pid);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let descendant = descendant.expect("descendant pid recorded");
    assert!(alive(leader), "the leader is up");
    assert!(alive(descendant), "the TERM-ignoring descendant is up");

    // 收养 + Drop：树级清理必须带走整棵树。
    let (mut app, _task_rx) = dsh_app();
    app.dsh.as_mut().unwrap().adopt_spawned_host(online.child);
    drop(app);
    assert!(!alive(leader), "the leader must be gone");
    assert!(
        !alive(descendant),
        "the TERM-ignoring descendant must not outlive the group cleanup"
    );
    std::fs::remove_file(&script).ok();
    std::fs::remove_file(&pidfile).ok();
}

/// §2.4（preset 投影 → 输入框右上角档位词汇）：journal 值 → DSH
/// 产品标签；未知自定义值原样显示。
#[test]
fn preset_projection_maps_journal_values_to_web_labels() {
    // 期望值走 catalog（2026-10-26 文案不入 CI）：改措辞不红，
    // 映射错键/漏翻译照样红；未知自定义值原样透传。
    let locale = LocaleContext::default();
    assert_eq!(
        dsh_preset_label("read-only"),
        locale.text("tui.dsh_preset_read_only")
    );
    assert_eq!(
        dsh_preset_label("workspace-write"),
        locale.text("tui.dsh_preset_workspace_write")
    );
    assert_eq!(
        dsh_preset_label("danger-full-access"),
        locale.text("tui.dsh_preset_full_access")
    );
    assert_eq!(dsh_preset_label("auto"), locale.text("tui.dsh_preset_auto"));
    assert_eq!(dsh_preset_label("custom-audit-mode"), "custom-audit-mode");
    // PermissionMode 与 journal 值互转（dsh /perm 的 Apply 通道）。
    assert_eq!(
        PermissionMode::from_journal_value("workspace-write"),
        Some(PermissionMode::ProjectWrite)
    );
    assert_eq!(
        PermissionMode::ProjectWrite.journal_value(),
        "workspace-write"
    );
}

#[test]
fn gateway_probe_failure_reports_status_on_start_and_retries_on_reconnect() {
    let failure = || {
        DshEvent::Reply(TaskReply::GatewayProbeFailed {
            port: 3080,
            status: Some(404),
        })
    };
    let mut opening = App::open_dsh(3080).unwrap();
    event(&mut opening, failure());
    assert!(opening.should_quit);
    let error = opening.close_error.unwrap();
    assert!(error.contains("404") && error.contains("3080") && !error.contains("--url"));

    let (mut app, _tasks) = dsh_app();
    let state = app.dsh.as_mut().unwrap();
    state.connected = false;
    state.reconnecting = true;
    event(&mut app, failure());
    let state = app.dsh.as_ref().unwrap();
    assert!(!app.should_quit && !state.reconnecting && state.reconnect_deadline().is_some());
}

/// 审计 P1-3 判别：重连失败回执必须复位单飞守卫并重新排程——
/// 删掉复位即红（第二次 poll 不发包、deadline 永久 None）。
#[test]
fn reconnect_failure_re_arms_the_next_attempt() {
    let (mut app, task_rx) = dsh_app();
    event(
        &mut app,
        DshEvent::LinkDown {
            generation: 0,
            reason: "connection closed".into(),
        },
    );
    app.dsh.as_mut().unwrap().test_due_reconnect_now();
    app.poll_dsh();
    assert!(matches!(task_rx.try_recv(), Ok(DshTask::Reconnect)));

    // 重连失败回执：复位 + 重新排程。
    event(
        &mut app,
        DshEvent::Reply(TaskReply::ReconnectFailed("host is down".into())),
    );
    {
        let dsh = app.dsh.as_ref().unwrap();
        assert!(!dsh.reconnecting, "the single-flight guard must reset");
        assert!(
            dsh.reconnect_deadline().is_some(),
            "a retry must be scheduled again"
        );
    }

    // 再次到点 → 第二次重连尝试照发（一次失败不得永久停摆）。
    app.dsh.as_mut().unwrap().test_due_reconnect_now();
    app.poll_dsh();
    assert!(
        matches!(task_rx.try_recv(), Ok(DshTask::Reconnect)),
        "the second attempt must fire"
    );
}

/// 审计 P1-1 判别：旧会话有实质内容时切换——视图即刻清空、
/// live 帧暂存、整页回执后只剩目标历史（旧内容绝不串线；删掉
/// 视图清空或暂存态即红）。
#[test]
fn switching_sessions_replaces_the_view_and_replays_staged_frames() {
    let (mut app, task_rx) = dsh_app();
    frame(
        &mut app,
        DshFrame::SessionEvent {
            session_id: "session-test".into(),
            event: surface(
                "user/message",
                1,
                json!({"content": [{"type": "text", "text": "old session text"}]}),
            ),
        },
    );
    let text = rendered_text(&mut app);
    assert!(text.contains("old session text"), "{text}");

    // 收养新会话：视图即刻接管为空白，History 任务发出。
    event(
        &mut app,
        DshEvent::Reply(TaskReply::Created("session-target".into())),
    );
    assert!(
        app.conversation.is_empty(),
        "the old session's content must leave the view at the switch"
    );
    assert!(matches!(
        task_rx.try_recv(),
        Ok(DshTask::History { session }) if session == "session-target"
    ));

    // 竞态腿：整页回执未到，目标会话的 live 帧先到 → 暂存不显示。
    frame(
        &mut app,
        DshFrame::SessionEvent {
            session_id: "session-target".into(),
            event: surface(
                "user/message",
                6,
                json!({"content": [{"type": "text", "text": "live while loading"}]}),
            ),
        },
    );
    assert!(
        app.conversation.is_empty(),
        "live frames stay staged until the history page lands"
    );

    // 整页回执：重建 + 暂存补放，旧内容绝不回来。
    event(
        &mut app,
        DshEvent::Reply(TaskReply::History {
            session: "session-target".into(),
            first_seq: Some(5),
            has_more: false,
            events: vec![surface(
                "user/message",
                5,
                json!({"content": [{"type": "text", "text": "target history"}]}),
            )],
        }),
    );
    let text = rendered_text(&mut app);
    assert!(text.contains("target history"), "{text}");
    assert!(
        text.contains("live while loading"),
        "the staged live frame is replayed after the page: {text}"
    );
    assert!(
        !text.contains("old session text"),
        "cross-session bleed must not survive the switch: {text}"
    );
}

/// 审计 P1-2 判别：后台会话的审批/问答不得弹进当前视图，别处
/// 的落定不得关掉我们的弹框（删掉任一 session 关联即红）。
#[test]
fn dsh_approval_replies_to_each_host_request_without_upgrading_permissions() {
    let (mut app, requests) = dsh_app();
    for id in ["first", "second"] {
        frame(
            &mut app,
            DshFrame::ApprovalRequested {
                rpc_id: format!("delivery-{id}"),
                session_id: "session-test".into(),
                approval_id: id.into(),
                tool_name: "bash".into(),
                reason: Some(format!("reason-{id}")),
                call_id: None,
            },
        );
    }
    assert!(app.pending_permission.is_none());
    app.handle_ui_event(UiEvent::Terminal(Event::Key(KeyCode::Char('f').into())));
    assert!(requests.try_recv().is_err());
    for (key, id, choice) in [
        (KeyCode::Enter, "first", "allowed-once"),
        (KeyCode::Esc, "second", "rejected"),
    ] {
        assert!(app.dsh_approval_open());
        app.handle_ui_event(UiEvent::Terminal(Event::Key(key.into())));
        assert!(matches!(
            requests.try_recv(),
            Ok(DshTask::Respond { rpc_id, result })
                if rpc_id == format!("delivery-{id}")
                && result["approvalId"] == id && result["outcome"] == choice
        ));
    }
    assert!(!app.dsh_approval_open());
}

#[test]
fn approvals_and_questions_from_other_sessions_stay_out_of_the_view() {
    let (mut app, task_rx) = dsh_app();

    // 后台会话的审批：不弹框（用户绝不能代答一个自己没在看的会话）。
    frame(
        &mut app,
        DshFrame::ApprovalRequested {
            rpc_id: "rpc-bg".into(),
            session_id: "session-other".into(),
            approval_id: "apr-1".into(),
            tool_name: "bash".into(),
            call_id: None,
            reason: Some("runs a command".into()),
        },
    );
    assert!(
        !app.dsh_approval_open(),
        "a background session's approval must not open the dialog"
    );
    assert!(matches!(task_rx.try_recv(),
        Ok(DshTask::DelegateInteraction { rpc_id }) if rpc_id == "rpc-bg"));
    // 当前会话的审批：弹框。
    frame(
        &mut app,
        DshFrame::ApprovalRequested {
            rpc_id: "rpc-mine".into(),
            session_id: "session-test".into(),
            approval_id: "apr-2".into(),
            tool_name: "bash".into(),
            call_id: None,
            reason: None,
        },
    );
    assert!(app.dsh_approval_open());
    // 后台会话的落定：不动当前弹框。
    frame(
        &mut app,
        DshFrame::ApprovalResolved {
            session_id: "session-other".into(),
            approval_id: "apr-1".into(),
            outcome: "allowed-once".into(),
        },
    );
    assert!(
        app.dsh_approval_open(),
        "another session's resolution must not close our dialog"
    );
    // 同会话但别的审批的落定：也不动（按 approvalId 精确关联）。
    frame(
        &mut app,
        DshFrame::ApprovalResolved {
            session_id: "session-test".into(),
            approval_id: "apr-9".into(),
            outcome: "rejected".into(),
        },
    );
    assert!(app.dsh_approval_open());
    // 我们的落定：关框。
    frame(
        &mut app,
        DshFrame::ApprovalResolved {
            session_id: "session-test".into(),
            approval_id: "apr-2".into(),
            outcome: "allowed-once".into(),
        },
    );
    assert!(!app.dsh_approval_open());

    // 问答同规则：Requested 按 session 过滤、Resolved 按 session+rpc。
    frame(
        &mut app,
        DshFrame::QuestionRequested {
            rpc_id: "q-bg".into(),
            session_id: "session-other".into(),
            wait: None,
            questions: json!([{"id": "q1", "question": "background"}]),
        },
    );
    assert!(app.pending_ask_user.is_none());
    assert!(matches!(task_rx.try_recv(),
        Ok(DshTask::DelegateInteraction { rpc_id }) if rpc_id == "q-bg"));
    frame(
        &mut app,
        DshFrame::QuestionRequested {
            rpc_id: "q-mine".into(),
            session_id: "session-test".into(),
            wait: None,
            questions: json!([{"id": "q1", "question": "mine"}]),
        },
    );
    assert!(app.pending_ask_user.is_some());
    assert!(
        task_rx.try_recv().is_err(),
        "current questions belong in the dialog"
    );
    frame(
        &mut app,
        DshFrame::QuestionResolved {
            session_id: "session-other".into(),
            rpc_id: "q-bg".into(),
            outcome: json!({}),
        },
    );
    assert!(
        app.pending_ask_user.is_some(),
        "another session's resolution must not close our question"
    );
    frame(
        &mut app,
        DshFrame::QuestionResolved {
            session_id: "session-test".into(),
            rpc_id: "q-mine".into(),
            outcome: json!({}),
        },
    );
    assert!(app.pending_ask_user.is_none());
}

/// 审计 P1-4 判别：瞬时 WS 故障重连时探测命中仍健在的自家宿主
///（child=None）——句柄必须保留（删掉甄别即红：宿主被误杀）；
/// Drop 仍然带走它。unix 门控：进程名不可移植。
#[cfg(unix)]
#[test]
fn a_probe_hit_reconnect_never_kills_the_host_we_own() {
    let (mut app, _task_rx) = dsh_app();
    let host = sleeper();
    let pid = host.id();
    app.dsh.as_mut().unwrap().adopt_spawned_host(Some(host));
    assert!(alive(pid));
    // 探测直连的重连成功（child=None，downlink 开在死端口上失败
    // 无妨——断言只关心宿主生死）。
    event(
        &mut app,
        DshEvent::Reconnected {
            port: scratch_port(),
            describe: describe_fixture(),
            cookie: None,
            child: None,
        },
    );
    assert!(
        alive(pid),
        "a probe hit must never kill the host we spawned"
    );
    drop(app);
    assert!(!alive(pid), "Drop still owns the host for exit cleanup");
}

/// 审计 P2-2 判别：旧代际的迟到帧/断线一律作废——迟到的旧
/// LinkDown 不得把健康的新连接再标成断线（删掉代际过滤即红）。
#[test]
fn stale_generation_frames_and_link_downs_are_ignored() {
    let (mut app, _task_rx) = dsh_app();
    app.dsh.as_mut().unwrap().test_simulate_stream_generation();
    let current = app.dsh.as_ref().unwrap().generation;
    assert_eq!(current, 1);

    // 旧代际的迟到帧：作废（重复流不得再进入视图）。
    event(
        &mut app,
        DshEvent::Frame {
            generation: current - 1,
            frame: DshFrame::SessionEvent {
                session_id: "session-test".into(),
                event: surface(
                    "user/message",
                    1,
                    json!({"content": [{"type": "text", "text": "from the stale stream"}]}),
                ),
            },
        },
    );
    assert!(app.conversation.is_empty(), "stale frames must be dropped");

    // 旧代际的迟到断线：不得把健康的新连接标成断线。
    event(
        &mut app,
        DshEvent::LinkDown {
            generation: current - 1,
            reason: "late death of an old pump".into(),
        },
    );
    assert!(
        app.dsh.as_ref().unwrap().connected,
        "a stale LinkDown must not disconnect the live generation"
    );

    // 当前代际照常工作。
    event(
        &mut app,
        DshEvent::LinkDown {
            generation: current,
            reason: "real death".into(),
        },
    );
    assert!(!app.dsh.as_ref().unwrap().connected);
}

/// 读到 WS 升级请求头完整（`\r\n\r\n`）——**单次 read 会与 TCP
/// 分片竞态**：Windows CI 实证（2026-09-08，a45c4c5 腿红）：握手
/// 头分片到达 → key 残缺 → accept 错 → mux::open 失败。与
/// dsh/tests.rs 的 ws 腿同款字节循环；本仓库假宿主的既定纪律
///（HTTP 面走 dsh::tests::read_http_request，WS 升级面走本件）。
fn read_upgrade_request(stream: &mut std::net::TcpStream) -> String {
    use std::io::Read as _;
    let mut buffer = Vec::new();
    let mut byte = [0u8; 1];
    while stream.read(&mut byte).is_ok_and(|n| n == 1) {
        buffer.push(byte[0]);
        if buffer.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    String::from_utf8_lossy(&buffer).into_owned()
}

/// 审计 P2-2 场景腿：mux 握手成功、host 握手被拒（「第一条新 WS
/// 开成、第二条失败」）——重试必须重新排程，代际已自增（孤儿 mux
/// 泵属当前代际数据仍可用，下一次重连自增后自然作废）。
#[test]
fn a_partial_stream_open_failure_arms_a_retry() {
    // 迷你服务端：mux 路径回合法握手后静默持连；其余路径回 400。
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    // 每连接一线程：mux 连接握手后要被静默持有，不能阻塞后续
    //（host 路径的）accept——否则客户端的第二次握手永远等不到回音。
    fn serve(mut stream: std::net::TcpStream) {
        use std::io::{Read as _, Write};
        let request = read_upgrade_request(&mut stream);
        let key = request
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.trim()
                    .eq_ignore_ascii_case("sec-websocket-key")
                    .then(|| value.trim().to_owned())
            })
            .unwrap_or_default();
        if request.starts_with("GET /api/events.mux") {
            let accept = crate::dsh::ws::expected_accept(&key);
            let response = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
                 Connection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
            );
            let _ = stream.write_all(response.as_bytes());
            // 静默持连到 EOF。
            let mut sink = [0u8; 4096];
            let _ = stream.read(&mut sink);
        } else {
            let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n");
        }
    }
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            std::thread::spawn(move || serve(stream));
        }
    });

    let (mut app, _task_rx) = dsh_app();
    let before = app.dsh.as_ref().unwrap().generation;
    event(
        &mut app,
        DshEvent::Reconnected {
            port,
            describe: describe_fixture(),
            cookie: None,
            child: None,
        },
    );
    let dsh = app.dsh.as_ref().unwrap();
    assert!(!dsh.connected);
    assert!(
        dsh.reconnect_deadline().is_some(),
        "a retry must be armed after a partial open failure"
    );
    assert!(
        dsh.banner
            .as_deref()
            .is_some_and(|b| b.contains("reconnect failed")),
        "banner: {:?}",
        dsh.banner
    );
    assert_eq!(
        dsh.generation,
        before + 1,
        "the generation advances even on partial failure"
    );
}

/// DV-10 收尾判别（负责人 dogfood 病历 2026-09-07）：Typert 初始
/// 恢复的任务序必须是 **AdoptMux → History**——旧编排沿 Legacy 的
/// "历史装载完成后开 WS"，History 先进 worker 而 controller 恒缺席
///（状态栏 "typert history needs the mux controller (AdoptMux
/// missing)"）。判别：撤 dsh_switch_session 的 Typert 先开下行
/// （era 分支）即红——首任务变 History。
#[test]
fn typert_restore_adopts_the_mux_before_requesting_history() {
    // mux 握手假宿主：回合法 101 后静默持连。
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            std::thread::spawn(move || {
                use std::io::{Read as _, Write};
                let request = read_upgrade_request(&mut stream);
                let key = request
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.trim()
                            .eq_ignore_ascii_case("sec-websocket-key")
                            .then(|| value.trim().to_owned())
                    })
                    .unwrap_or_default();
                let accept = crate::dsh::ws::expected_accept(&key);
                let response = format!(
                    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
                     Connection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
                );
                let _ = stream.write_all(response.as_bytes());
                // 静默持连到 EOF。
                let mut sink = [0u8; 4096];
                let _ = stream.read(&mut sink);
            });
        }
    });

    let (mut app, task_rx) = dsh_app();
    {
        let state = app.dsh.as_mut().expect("dsh state");
        state.port = port;

        state.cookie = Some("dsh-auth-test=v1.x".into());
        state.current_session = None;
        state.ws_open = false; // 初始启动形态：下行未开
    }
    app.dsh_switch_session("session-target".into());

    let first = task_rx
        .recv_timeout(std::time::Duration::from_secs(15))
        .expect("a task arrives");
    let banner = app
        .dsh
        .as_ref()
        .and_then(|dsh| dsh.banner.clone())
        .unwrap_or_default();
    match first {
        DshTask::AdoptMux { .. } => {
            // 顺序契约的正例（握手成功）：AdoptMux 严格先于 History。
            let second = task_rx
                .recv_timeout(std::time::Duration::from_secs(15))
                .expect("the history task follows the adoption");
            match second {
                DshTask::History { session } => {
                    assert_eq!(session, "session-target")
                }
                other => panic!("History must follow the adoption, got {other:?}"),
            }
        }
        DshTask::History { session } => {
            // mux 开失败（Windows runner 满载病历 ×3：分段/超时/调度
            // ——环境事实，非顺序回归）时 History 即首任务。失败路径
            // 必须**诚实**：banner 如实记录原因；顺序契约由握手成功
            // 的腿（本测试正例分支）强制执行。
            assert_eq!(session, "session-target");
            assert!(
                banner.contains("cannot open the DSH mux"),
                "without AdoptMux the open failure must be honestly reported: \
                 banner={banner:?}"
            );
        }
        other => panic!("AdoptMux or History must lead, got {other:?}"),
    }
}

/// 审计 P2-1 UI 腿：启动链 Restore/History 失败（Failed 回执）时
/// 不得永久悬挂——流照常尝试打开，开不了则转入重连机制（删掉
/// fail-soft 开流即红：banner/排程缺席）。
#[test]
fn failed_startup_replies_never_hang_the_stream_open() {
    let mut app = App::open_dsh(3080).expect("dsh app opens");
    app.test_freeze_tick = true;
    app.clipboard_writer = discard_clipboard_sink;
    let (task_tx, _task_rx) = mpsc::channel::<DshTask>();
    let (events_tx, _events_rx) = backend::event_channel();
    // 不标记 ws_open：模拟启动链 Restore 失败、流尚未打开。
    let state = DshState::new(scratch_port(), describe_fixture(), task_tx, events_tx);
    app.dsh = Some(state);
    app.dsh_connect = None;
    app.dsh_connect_rx = None;
    event(
        &mut app,
        DshEvent::Reply(TaskReply::Failed("session.list refused".into())),
    );
    let dsh = app.dsh.as_ref().unwrap();
    assert!(!dsh.ws_open);
    assert!(
        dsh.reconnect_deadline().is_some(),
        "fail-soft: the reconnect machinery takes over instead of hanging"
    );
    assert!(
        dsh.banner
            .as_deref()
            .is_some_and(|b| b.contains("reconnecting")),
        "the failure must be visible: {:?}",
        dsh.banner
    );
}

/// 审计 P2-4 判别：`request/context` 是会话级模型真来源——live 帧
/// 与历史折叠都刷新 model_label（删掉任一刷新即红：标签残留
/// 前一会话的模型）。
#[test]
fn request_context_refreshes_the_model_label_per_session() {
    let (mut app, _task_rx) = dsh_app();
    assert_eq!(
        app.dsh.as_ref().unwrap().model_label,
        "deepseek · test-model"
    );
    // live 腿。
    frame(
        &mut app,
        DshFrame::SessionEvent {
            session_id: "session-test".into(),
            event: session_event(
                "request/context",
                1,
                json!({"provider": "anthropic", "model": "claude-x", "contextWindow": 200000}),
            ),
        },
    );
    assert_eq!(
        app.dsh.as_ref().unwrap().model_label,
        "anthropic · claude-x"
    );
    // 切换 + 历史折叠腿：目标会话的模型接管标签。
    event(
        &mut app,
        DshEvent::Reply(TaskReply::Created("session-target".into())),
    );
    event(
        &mut app,
        DshEvent::Reply(TaskReply::History {
            session: "session-target".into(),
            first_seq: Some(1),
            has_more: false,
            events: vec![session_event(
                "request/context",
                1,
                json!({"provider": "openai", "model": "gpt-test", "contextWindow": 128000}),
            )],
        }),
    );
    assert_eq!(
        app.dsh.as_ref().unwrap().model_label,
        "openai · gpt-test",
        "the target session's model must take over the header label"
    );
}

/// 负责人 dogfood（2026-08-23 第三轮）判别：标题栏标签用展示名
///（web 端同源 groups[].name / models[].name），不是裸 id；prime
/// 回执不开 picker、不 flash；索引未命中诚实回落裸 id（删掉 fold
/// 即红：标签停在 `deepseek · test-model`）。
#[test]
fn model_label_resolves_display_names_from_the_prime() {
    let (mut app, _task_rx) = dsh_app();
    // 索引未 prime：裸 id 回落（诚实，不编名字）。
    assert_eq!(
        app.dsh.as_ref().unwrap().model_label,
        "deepseek · test-model"
    );
    event(
        &mut app,
        DshEvent::Reply(TaskReply::ModelNames(json!({
            "groups": [{"id": "deepseek", "name": "DeepSeek", "models": [
                {"id": "test-model", "name": "Test Model Pro"}
            ]}],
            "current": {"provider": "deepseek", "model": "test-model"}
        }))),
    );
    assert_eq!(
        app.dsh.as_ref().unwrap().model_label,
        "DeepSeek · Test Model Pro",
        "the header must show display names, not raw ids"
    );
    // prime 是装饰性获取：不开 picker。
    assert!(app.picker.is_none());
}

/// prime 只发一次（每连接）：首次切换 History + ModelNames 两任务，
/// 再切换只有 History（目录是宿主全局的）。
#[test]
fn the_name_catalog_primes_once_per_connection() {
    let (mut app, task_rx) = dsh_app();
    event(
        &mut app,
        DshEvent::Reply(TaskReply::Created("session-target".into())),
    );
    assert!(matches!(
        task_rx.try_recv(),
        Ok(DshTask::History { session }) if session == "session-target"
    ));
    assert!(matches!(task_rx.try_recv(), Ok(DshTask::ModelNames)));
    event(
        &mut app,
        DshEvent::Reply(TaskReply::Created("session-target-2".into())),
    );
    assert!(matches!(
        task_rx.try_recv(),
        Ok(DshTask::History { session }) if session == "session-target-2"
    ));
    assert!(
        task_rx.try_recv().is_err(),
        "the catalog primes once per connection"
    );
}

#[test]
fn dsh_model_default_requires_an_explicitly_unconfigured_session() {
    for catalog_first in [true, false] {
        let (mut app, _tasks) = dsh_app();
        let catalog = || {
            DshEvent::Reply(TaskReply::ModelNames(json!({
                "default":{"provider":"p","model":"m","reasoningEffort":"high"},
                "groups":[{"id":"p","name":"Provider","models":[{"id":"m","name":"Default"}]}]
            })))
        };
        if catalog_first {
            event(&mut app, catalog());
            assert_eq!(
                app.dsh.as_ref().unwrap().model_label,
                "deepseek · test-model"
            );
        }
        app.dsh_projection_changes(
            "session-test",
            0,
            vec![crate::dsh::projections::Change {
                key: "modelSelection".into(),
                val: json!({"next": null}),
            }],
        );
        if !catalog_first {
            event(&mut app, catalog());
        }
        let dsh = app.dsh.as_ref().unwrap();
        assert_eq!(dsh.model_label, "Provider · Default");
        assert_eq!(dsh.current_effort.as_deref(), Some("high"));
        set_projected_model(&mut app, "other", "custom", None);
        event(&mut app, catalog());
        assert_eq!(app.dsh.as_ref().unwrap().model_label, "other · custom");
    }
}

/// 已明确选择的会话模型优先于目录默认值。
#[test]
fn models_reply_resolves_current_model_from_the_session_projection() {
    let (mut app, _task_rx) = dsh_app();
    set_projected_model(&mut app, "custom-ollama", "llama-local", None);
    event(
        &mut app,
        DshEvent::Reply(TaskReply::Models {
            scope: backend::ModelScope {
                session: "session-test".into(),
                generation: 0,
            },
            result: Ok(json!({
            "groups": [
                {"id": "deepseek", "name": "DeepSeek", "models": [
                    {"id": "test-model", "name": "Test Model Pro"}
                ]},
                {"id": "custom-ollama", "name": "Ollama (custom)", "models": [
                    {"id": "llama-local", "name": "Llama Local"}
                ]}
            ],
            "failures": [],
            "default": {"provider": "deepseek", "model": "test-model"}
            })),
        }),
    );
    assert!(
        app.picker.is_some(),
        "the /model reply still opens the picker"
    );
    assert_eq!(
        app.dsh.as_ref().unwrap().model_label,
        "Ollama (custom) · Llama Local",
        "the session model uses the display names from the catalog"
    );
}

fn set_projected_model(app: &mut App, provider: &str, model: &str, effort: Option<&str>) {
    app.dsh_projection_changes(
        "session-test",
        1,
        vec![crate::dsh::projections::Change {
            key: "modelSelection".into(),
            val: json!({"next": {"provider": provider, "model": model, "reasoningEffort": effort}}),
        }],
    );
}

/// 档位接入（2026-08-23）判别：`request/header` 是选择与档位的
/// 权威重投影源（历史 fold + 实时同通路）——切换会话后档位由
/// 历史恢复，标题栏档位段显示 efforts 表解析的展示名；切换本身
/// 先清档位（残留即红）。
#[test]
fn request_header_reprojects_selection_and_effort() {
    let (mut app, _task_rx) = dsh_app();
    // efforts 目录 prime（名字 + 档位表 + 当前档位 low）。
    set_projected_model(&mut app, "deepseek", "test-model", Some("low"));
    event(
        &mut app,
        DshEvent::Reply(TaskReply::ModelNames(json!({
            "groups": [{"id": "deepseek", "name": "DeepSeek", "models": [
                {"id": "test-model", "name": "Test Model Pro",
                 "reasoning": {"efforts": [
                    {"id": "off", "name": "Off"},
                    {"id": "low", "name": "Low"},
                    {"id": "high", "name": "High"}
                 ]}}
            ]}],
            "current": {"provider": "deepseek", "model": "test-model",
                        "reasoningEffort": "low"}
        }))),
    );
    assert_eq!(
        app.dsh.as_ref().unwrap().effort_display().as_deref(),
        Some("Low"),
        "modelSelection.next seeds the header effort segment"
    );
    // 切换：档位先清零。
    event(
        &mut app,
        DshEvent::Reply(TaskReply::Created("session-target".into())),
    );
    assert_eq!(
        app.dsh.as_ref().unwrap().effort_display(),
        None,
        "the effort resets with the session switch"
    );
    // 历史折叠腿：request/header 恢复选择与档位。
    event(
        &mut app,
        DshEvent::Reply(TaskReply::History {
            session: "session-target".into(),
            first_seq: Some(1),
            has_more: false,
            events: vec![session_event(
                "request/header",
                1,
                json!({"header": {"config": {
                    "provider": "deepseek", "model": "test-model",
                    "reasoningEffort": "high"
                }}, "reason": "change"}),
            )],
        }),
    );
    assert_eq!(
        app.dsh.as_ref().unwrap().effort_display().as_deref(),
        Some("High"),
        "history request/header re-projects the effort"
    );
    // 实时腿：后续 request/header 到场照收。
    frame(
        &mut app,
        DshFrame::SessionEvent {
            session_id: "session-target".into(),
            event: session_event(
                "request/header",
                2,
                json!({"header": {"config": {
                    "provider": "deepseek", "model": "test-model"
                }}, "reason": "change"}),
            ),
        },
    );
    assert_eq!(
        app.dsh.as_ref().unwrap().effort_display(),
        None,
        "a request header without reasoningEffort clears the segment"
    );
}

/// 档位接入判别：selectModel 落定回执携带宿主解析后的档位（可能
/// 与请求值不同——以回执为准）；主视图 Shift+Tab 从当前档位循环
/// 发出 Select（当前 low → 下一档 high）。
#[test]
fn main_view_shift_tab_cycles_the_current_effort() {
    let (mut app, task_rx) = dsh_app();
    set_projected_model(&mut app, "deepseek", "test-model", Some("low"));
    event(
        &mut app,
        DshEvent::Reply(TaskReply::ModelNames(json!({
            "groups": [{"id": "deepseek", "name": "DeepSeek", "models": [
                {"id": "test-model", "name": "Test Model Pro",
                 "reasoning": {"efforts": [
                    {"id": "off", "name": "Off"},
                    {"id": "low", "name": "Low"},
                    {"id": "high", "name": "High"}
                 ]}}
            ]}],
            "current": {"provider": "deepseek", "model": "test-model",
                        "reasoningEffort": "low"}
        }))),
    );
    // 清空 prime 期间积压的任务通道。
    while task_rx.try_recv().is_ok() {}
    app.handle_ui_event(UiEvent::Terminal(crossterm::event::Event::Key(
        crossterm::event::KeyEvent::new(KeyCode::BackTab, KeyModifiers::NONE),
    )));
    match task_rx.try_recv() {
        Ok(DshTask::Select {
            provider,
            model,
            effort,
            ..
        }) => {
            assert_eq!(provider, "deepseek");
            assert_eq!(model, "test-model");
            assert_eq!(effort.as_deref(), Some("high"), "low cycles to high");
        }
        other => panic!("Shift+Tab cycles the current model's effort: {other:?}"),
    }
    // 落定回执（宿主解析后的权威值）刷新档位段。
    event(
        &mut app,
        DshEvent::Reply(TaskReply::Selected {
            scope: backend::ModelScope {
                session: "session-test".into(),
                generation: 0,
            },
            result: Ok(backend::SelectedModel {
                provider: "deepseek".into(),
                model: "test-model".into(),
                effort: Some("max".into()),
            }),
        }),
    );
    assert_eq!(
        app.dsh.as_ref().unwrap().effort_display().as_deref(),
        Some("max"),
        "the resolved reply wins even when it differs from the request"
    );
}

/// 宿主断开时，文本与结构化草稿都保留，
/// 且不得只把文本发给宿主造成一次不可逆的半提交。
#[test]
fn dsh_submit_with_attachments_preserves_the_complete_draft() {
    let (mut app, task_rx) = dsh_app();
    app.dsh.as_mut().unwrap().connected = false;
    app.attachments
        .add_unchecked_for_test(std::path::PathBuf::from("/tmp/evidence.png"));
    app.input.insert_str("look at this");
    app.submit_input();
    assert_eq!(app.input.text(), "look at this");
    assert_eq!(app.attachments.len(), 1);
    assert!(task_rx.try_recv().is_err(), "no partial prompt is sent");
}

/// B-4（2026-08-24 负责人对齐：clat dsh 是宿主的终端客户端）判别：
/// 恢复带回会话自己的 workspace——状态栏/标题栏第二行显示会话
/// 项目目录，不再是 describe.cwd（宿主进程目录；被我们 spawn 时
/// 即本地运行目录）。缺席（未记录）诚实回落 describe.cwd。
#[test]
fn restored_session_carries_its_workspace_display() {
    let (mut app, task_rx) = dsh_app();
    event(
        &mut app,
        DshEvent::Reply(TaskReply::Restored {
            session: Some("session-ws".into()),
            cwd: Some("/w/target".into()),
        }),
    );
    assert_eq!(
        app.dsh.as_ref().unwrap().current_session(),
        Some("session-ws")
    );
    assert_eq!(app.dsh.as_ref().unwrap().cwd(), "/w/target");
    assert_eq!(
        app.default_status, "/w/target",
        "the persistent status line follows the session workspace"
    );
    // 切换会发出 History 任务（既有行为不变）。
    assert!(matches!(
        task_rx.try_recv(),
        Ok(DshTask::History { session }) if session == "session-ws"
    ));
    // FIX-4/CA-04（2026-08-24 审计，pre-fix 红）：缺席腿改为**同一
    // App** 序列——旧 workspace 必须被 None 覆盖（清除 → 回落
    // describe.cwd），否则旧值遮住回落（pre-fix：残留 /w/target →
    // 红），且 /new 不得在错误目录建会话。
    event(
        &mut app,
        DshEvent::Reply(TaskReply::Restored {
            session: Some("session-bare".into()),
            cwd: None,
        }),
    );
    assert_eq!(
        app.dsh.as_ref().unwrap().cwd(),
        "/home/dev/dsh-project",
        "absent cwd must clear the stale workspace and fall back to describe.cwd"
    );
    while task_rx.try_recv().is_ok() {}
    assert!(app.dispatch_dsh_client_command("/new"));
    match task_rx.try_recv() {
        Ok(DshTask::Create { session_id, cwd }) => {
            assert_eq!(session_id, None);
            assert_ne!(
                cwd.as_deref(),
                Some("/w/target"),
                "/new must not inherit the previous session's workspace"
            );
        }
        other => panic!("cwd-less restore then /new: {other:?}"),
    }
}

/// 历史页失败不得把已经打开的会话 workspace 清掉。
#[test]
fn history_failure_after_adopt_keeps_the_selected_workspace() {
    let (mut app, _task_rx) = dsh_app();
    app.dsh_adopt_session(crate::tui::session_picker::DshResumeRow {
        session_id: "session-x".into(),
        workspace_title: "x".into(),
        workspace_path: "/w/x".into(),
        title: None,
        activity_ms: 0,
        migration_required: false,
    });
    event(
        &mut app,
        DshEvent::Reply(TaskReply::Failed("invalid history event: boom".into())),
    );
    assert_eq!(app.dsh.as_ref().unwrap().cwd(), "/w/x");
    assert_eq!(
        app.dsh.as_ref().unwrap().current_session(),
        Some("session-x")
    );
}

/// B-4 功能腿：/new 继承**当前会话的 workspace**（此前继承
/// describe.cwd——宿主进程目录，恢复跨工作区会话后会在错误的
/// 目录创建新会话）。
#[test]
fn new_session_inherits_the_current_workspace() {
    let (mut app, task_rx) = dsh_app();
    event(
        &mut app,
        DshEvent::Reply(TaskReply::Restored {
            session: Some("session-ws".into()),
            cwd: Some("/w/target".into()),
        }),
    );
    while task_rx.try_recv().is_ok() {}
    assert!(app.dispatch_dsh_client_command("/new"));
    match task_rx.try_recv() {
        Ok(DshTask::Create { session_id, cwd }) => {
            assert_eq!(session_id, None);
            assert_eq!(cwd.as_deref(), Some("/w/target"));
        }
        other => panic!("/new creates in the current workspace: {other:?}"),
    }
}

/// B-5 铃判别（2026-08-24 负责人 dogfood：后台等待 turn 结束无铃）：
/// dsh turn 结束响铃（此前只有审批/问答弹框响）；aborted = 用户
/// 主动取消不响（同本地语义）。端到端 marker 腿——删掉 turn/end
/// 的 notify 即红（completed 的 marker 不出现）。
#[test]
fn dsh_turn_end_rings_the_bell_except_when_aborted() {
    let marker = std::env::temp_dir().join(format!(
        "clat-dsh-bell-{}.marker",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let (mut app, _task_rx) = dsh_app();
    app.bell = BellMode::Command(format!("printf ok > {:?}", marker));
    // 后台（B-1 三态：失焦必响）。
    app.focused = Some(false);
    // 用户取消：不响。
    frame(
        &mut app,
        DshFrame::SessionEvent {
            session_id: "session-test".into(),
            event: session_event(
                "turn/end",
                1,
                json!({"turn": 1, "reason": {"kind": "aborted"}}),
            ),
        },
    );
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        !marker.exists(),
        "an aborted (user-cancelled) turn must not ring"
    );
    // 自然结束：响。
    frame(
        &mut app,
        DshFrame::SessionEvent {
            session_id: "session-test".into(),
            event: session_event(
                "turn/end",
                2,
                json!({"turn": 2, "reason": {"kind": "completed"}}),
            ),
        },
    );
    let mut appeared = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        if marker.exists() {
            appeared = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(appeared, "a completed turn rings while unfocused");
    let _ = std::fs::remove_file(&marker);
}

/// 拍板 A（2026-08-24 客户端自记）判别：切换即写入「最后打开会话」
/// 记忆（restore/收养//new 全经 dsh_switch_session，单点写入；最后一
/// 次获胜）。删掉写入即红（文件缺席）。
#[test]
fn switching_sessions_remembers_the_last_open_session() {
    let (mut app, _task_rx) = dsh_app();
    let memo = app.dsh_memory_path.clone();
    event(
        &mut app,
        DshEvent::Reply(TaskReply::Restored {
            session: Some("session-aite".into()),
            cwd: Some("/w/aite".into()),
        }),
    );
    assert_eq!(
        crate::dsh::last_session::read_last_session_at(&memo),
        Some("session-aite".to_owned()),
        "a switch writes the client-side memory"
    );
    // 再切换 → 覆写（最后一次获胜）。
    event(
        &mut app,
        DshEvent::Reply(TaskReply::Created("session-clat".into())),
    );
    assert_eq!(
        crate::dsh::last_session::read_last_session_at(&memo),
        Some("session-clat".to_owned())
    );
    let _ = std::fs::remove_file(memo);
}

#[test]
fn dsh_permission_picker_submits_only_loaded_preset_ids() {
    let (mut app, requests) = dsh_app();
    assert!(app.dispatch_dsh_client_command("/perm"));
    let DshTask::PermissionCatalog {
        session,
        generation,
        request,
    } = requests.try_recv().unwrap()
    else {
        panic!("expected the permission catalog request");
    };
    let enter = || UiEvent::Terminal(Event::Key(KeyCode::Enter.into()));
    app.handle_ui_event(enter());
    assert!(requests.try_recv().is_err());
    assert!(app.permission_picker.is_some());

    app.handle_dsh_reply(TaskReply::PermissionCatalog {
        session,
        generation,
        request,
        result: Ok(serde_json::from_value(json!({
            "options": [{"value": "team-restricted", "name": "Team review"}]
        }))
        .unwrap()),
    });
    app.handle_ui_event(enter());
    assert!(matches!(
        requests.try_recv().unwrap(),
        DshTask::Command { line, .. } if line == "/permission team-restricted"
    ));
}

#[test]
fn dsh_permission_picker_requires_confirmation_before_enabling_auto_review() {
    use crate::dsh::commands::PermissionCatalog;

    let (mut app, requests) = dsh_app();

    assert!(app.dispatch_dsh_client_command("/perm"));
    let DshTask::PermissionCatalog {
        session,
        generation,
        request,
    } = requests.try_recv().unwrap()
    else {
        panic!("permission picker must request the native catalog");
    };
    let catalog: PermissionCatalog = serde_json::from_value(json!({
        "options": [
            {"value": "read-only", "name": "Read only"},
            {"value": "auto", "name": "Auto"}
        ]
    }))
    .unwrap();
    app.handle_dsh_reply(TaskReply::PermissionCatalog {
        session: session.clone(),
        generation,
        request,
        result: Ok(catalog),
    });

    let mut press = |key: KeyCode| app.handle_ui_event(UiEvent::Terminal(Event::Key(key.into())));
    press(KeyCode::Down);
    press(KeyCode::Enter);
    assert!(
        requests.try_recv().is_err(),
        "selecting Auto must only open confirmation"
    );
    press(KeyCode::Esc);
    assert!(
        requests.try_recv().is_err(),
        "cancelling must leave permissions unchanged"
    );
    press(KeyCode::Enter);
    assert!(
        requests.try_recv().is_err(),
        "reopening confirmation must still wait"
    );
    press(KeyCode::Enter);
    assert!(matches!(
        requests.try_recv().unwrap(),
        DshTask::Command { session: target, generation: epoch, line, .. }
            if target == session && epoch == generation && line == "/permission auto"
    ));
}

#[test]
fn dsh_file_reference_lookup_cannot_publish_candidates_after_disconnect() {
    use crate::dsh::references::Matches;

    let (mut app, _) = dsh_app();
    let dsh = app.dsh.as_mut().unwrap();

    dsh.file_reference_request = Some(7);
    let generation = dsh.generation;
    app.input.insert_str("read @docs/");
    let picker = &mut app.p1.file_picker;
    picker.open = true;
    picker.loading = true;
    picker.request_seq = 7;
    event(
        &mut app,
        DshEvent::LinkDown {
            generation,
            reason: "test disconnect".into(),
        },
    );
    app.handle_dsh_reply(TaskReply::FileReferences {
        generation,
        session: "session-test".into(),
        seq: 7,
        result: Matches {
            files: Ok(vec!["docs/stale.md".into()]),
            sessions: Vec::new(),
        },
    });
    assert!(!app.p1.file_picker.open && app.p1.file_picker.candidates.is_empty());
    assert_eq!(app.input.text(), "read @docs/");
}

#[test]
fn dsh_resume_can_open_host_search_without_an_active_session() {
    let (mut app, requests) = dsh_app();
    app.dsh.as_mut().unwrap().current_session = None;
    app.input.insert_str("/resume");

    app.submit_input();

    assert!(matches!(
        requests.try_recv(),
        Ok(DshTask::ListSessions {
            target: SessionListTarget::Resume { current: None, .. },
            ..
        })
    ));
    assert!(app.session_picker.is_some());
}

#[test]
fn dsh_resume_escape_dismisses_loading_and_ignores_its_late_reply() {
    let (mut app, requests) = dsh_app();

    app.dsh_open_resume_picker(Some("session-test".into()));
    let DshTask::ListSessions { generation, target } = requests.try_recv().unwrap() else {
        panic!("resume must request the Host session list");
    };
    assert!(app.session_picker.is_some(), "resume opens while loading");
    app.handle_ui_event(UiEvent::Terminal(Event::Key(KeyCode::Esc.into())));
    app.handle_dsh_reply(TaskReply::SessionList {
        generation,
        target: target.clone(),
        result: Ok(Vec::new()),
    });
    assert!(
        app.session_picker.is_none(),
        "closed resume must stay closed"
    );

    assert!(app.dispatch_dsh_client_command("/resume"));
    let DshTask::ListSessions {
        target: current, ..
    } = requests.try_recv().unwrap()
    else {
        panic!("reopening resume must request a fresh list");
    };
    app.handle_dsh_reply(TaskReply::SessionList {
        generation,
        target,
        result: Ok(Vec::new()),
    });
    let picker = app.session_picker.as_ref().expect("reopened picker");
    assert!(
        picker.dsh_list_request().is_some(),
        "old result must leave the new picker loading"
    );
    app.handle_dsh_reply(TaskReply::SessionList {
        generation,
        target: current,
        result: Ok(Vec::new()),
    });
    let picker = app.session_picker.as_ref().expect("loaded picker");
    assert!(picker.dsh_list_request().is_none());
}

#[test]
fn dsh_palette_uses_host_recent_sessions_and_rejects_replies_for_a_closed_palette() {
    use crate::dsh::files::DshSessionRow;
    use crate::tui::command_palette::PaletteGroup;

    let (mut app, requests) = dsh_app();
    let dsh = app.dsh.as_mut().unwrap();

    dsh.workspace_state = Some(crate::dsh::workspace::State {
        archived_session_ids: vec!["archived".into()],
        ..Default::default()
    });
    let open = |app: &mut App| {
        app.open_command_palette();
        assert!(matches!(
            requests.try_recv().unwrap(),
            DshTask::Commands {
                target: CommandCatalogTarget::Palette(_),
                ..
            }
        ));
        let DshTask::ListSessions {
            generation,
            target: SessionListTarget::Palette { request },
        } = requests.try_recv().unwrap()
        else {
            panic!("palette must use the host session catalog");
        };
        (generation, request)
    };
    let (generation, old) = open(&mut app);
    app.p1.command_palette = None;
    let (_, current) = open(&mut app);
    let row = |id: &str, activity_ms| DshSessionRow {
        session_id: id.into(),
        workspace_title: "fixture".into(),
        workspace_path: "/fixture".into(),
        title: Some(id.into()),
        created_at_ms: 0,
        activity_ms,
        migration_required: false,
    };
    let reply = |request, rows| TaskReply::SessionList {
        generation,
        target: SessionListTarget::Palette { request },
        result: Ok(rows),
    };
    app.handle_dsh_reply(reply(old, vec![row("stale", 10)]));
    assert!(
        app.p1
            .command_palette
            .as_ref()
            .unwrap()
            .entries
            .iter()
            .all(|row| row.group != PaletteGroup::Sessions)
    );
    app.handle_dsh_reply(reply(
        current,
        vec![row("earlier", 1), row("archived", 4), row("latest", 2)],
    ));
    let palette = app.p1.command_palette.as_ref().unwrap();
    let sessions: Vec<_> = palette
        .entries
        .iter()
        .filter(|row| row.group == PaletteGroup::Sessions)
        .map(|row| row.label.as_str())
        .collect();
    assert_eq!(sessions, ["latest", "earlier"]);
    assert!(app.session_picker.is_none());
}

#[test]
fn dsh_palette_keeps_host_commands_scoped_and_inserts_parameterized_commands() {
    use crate::dsh::commands::{Catalog, Command, CommandInput};
    use crate::tui::command_palette::PaletteAction;

    let (mut app, requests) = dsh_app();

    app.open_command_palette();
    let DshTask::Commands {
        session,
        generation,
        target,
    } = requests.try_recv().unwrap()
    else {
        panic!("palette must use the active session's command catalog");
    };
    let reply = |session| TaskReply::Commands {
        session,
        generation,
        target,
        result: Ok(Catalog {
            commands: vec![
                Command {
                    name: "new".into(),
                    description: "Native new session".into(),
                    definition_id: None,
                    input: None,
                },
                Command {
                    name: "native-task".into(),
                    description: "native task".into(),
                    definition_id: None,
                    input: Some(CommandInput {
                        hint: "<task>".into(),
                    }),
                },
            ],
            skills: Ok(vec![]),
        }),
    };
    app.handle_dsh_reply(reply("other-session".into()));
    let entries = &app.p1.command_palette.as_ref().unwrap().entries;
    assert!(!entries.iter().any(|row| row.label == "/native-task"));
    app.handle_dsh_reply(reply(session));
    let entries = &app.p1.command_palette.as_ref().unwrap().entries;
    assert_eq!(entries.iter().filter(|row| row.label == "/new").count(), 1);
    assert_eq!(
        entries
            .iter()
            .find(|row| row.label == "/new")
            .unwrap()
            .detail,
        "Native new session"
    );
    let native = entries
        .iter()
        .find(|row| row.label == "/native-task")
        .unwrap();
    assert_eq!(
        native.action,
        PaletteAction::FillInput("/native-task ".into())
    );
    assert!(matches!(
        requests.try_recv().unwrap(),
        DshTask::ListSessions { .. }
    ));
    app.p1
        .command_palette
        .as_mut()
        .unwrap()
        .paste_filter("native-task");
    assert!(app.handle_command_palette_key(KeyCode::Enter.into()));
    assert_eq!(app.input.text(), "/native-task ");
    assert!(
        requests.try_recv().is_err(),
        "opening the command must not execute it"
    );
}

#[test]
fn dsh_palette_opens_local_settings_and_preserves_the_composer() {
    let (mut app, requests) = dsh_app();

    app.input.insert_str("keep this draft");
    app.open_command_palette();
    assert!(matches!(
        requests.try_recv().unwrap(),
        DshTask::Commands { .. }
    ));
    assert!(matches!(
        requests.try_recv().unwrap(),
        DshTask::ListSessions { .. }
    ));
    app.p1
        .command_palette
        .as_mut()
        .unwrap()
        .paste_filter("/settings");
    assert!(app.handle_command_palette_key(KeyCode::Enter.into()));
    // `/settings` 现由 handle_local_presentation_command 直开设置
    // （不再绕 host 命令回环），草稿保留、无 DshTask::Command。
    assert!(app.settings.is_some());
    assert_eq!(app.input.text(), "keep this draft");
    assert!(
        requests.try_recv().is_err(),
        "settings are handled by the CLAT TUI"
    );
}

fn finish_unmatched_command(app: &mut App, requests: &Receiver<DshTask>, expected: &str) {
    let DshTask::Command {
        session,
        generation,
        line,
        draft,
    } = requests.try_recv().unwrap()
    else {
        panic!("expected a command sent to the host");
    };
    assert_eq!(line, expected);
    app.handle_dsh_reply(TaskReply::Command {
        session,
        generation,
        line,
        draft,
        result: Ok(crate::dsh::commands::Submission::Unknown),
    });
}

#[test]
fn dsh_priority_uses_host_dispatch_before_a_client_action() {
    let (mut app, requests) = dsh_app();
    app.input.insert_str("/new");
    app.submit_input();
    assert!(app.input.text().is_empty());
    finish_unmatched_command(&mut app, &requests, "/new");
    assert!(matches!(requests.try_recv(), Ok(DshTask::Create { .. })));

    app.conversation.push_user("visible history".into());
    app.input.insert_str("/clear");
    app.submit_input();
    finish_unmatched_command(&mut app, &requests, "/clear");
    assert!(!app.conversation.is_empty());
    assert_eq!(app.input.text(), "/clear");
    assert!(requests.try_recv().is_err());
}

#[test]
fn dsh_find_older_page_failure_preserves_view_and_can_retry() {
    let (mut app, requests) = dsh_app();
    let dsh = app.dsh.as_mut().unwrap();

    dsh.history_before_seq = Some(78);
    app.conversation_has_more = true;
    app.conversation_rows = 500;
    app.conversation_scroll_from_bottom = 7;
    app.input.insert_str("keep this draft");
    app.discovery.find = Some(Default::default());

    let load = |app: &mut App| {
        let key = KeyEvent::new(KeyCode::Char('l'), KeyModifiers::ALT);
        assert!(app.handle_conversation_find_key(key));
        assert_eq!(app.conversation_scroll_from_bottom, 7);
        assert!(app.conversation_history_loading);
        let DshTask::OlderHistory(request) = requests.try_recv().unwrap() else {
            panic!("find must request an older native page");
        };
        request
    };
    let first = load(&mut app);
    assert_eq!(first.before_seq, 78);
    app.handle_dsh_reply(TaskReply::OlderHistory {
        request: first.clone(),
        result: Err("temporary connection problem".into()),
    });
    assert!(!app.conversation_history_loading);
    assert!(app.conversation_has_more);
    assert!(app.discovery.find.is_some());
    assert_eq!(app.input.text(), "keep this draft");
    assert_eq!(app.conversation_scroll_from_bottom, 7);

    let second = load(&mut app);
    assert_eq!(second.before_seq, first.before_seq);
    assert_ne!(second.id, first.id);
    app.handle_dsh_reply(TaskReply::OlderHistory {
        request: first,
        result: Ok(HistoryPage {
            events: vec![],
            first_seq: None,
            has_more: false,
        }),
    });
    assert!(
        app.conversation_history_loading,
        "stale read must not settle the retry"
    );
    assert!(app.conversation_has_more);
    app.handle_dsh_reply(TaskReply::OlderHistory {
        request: second,
        result: Ok(HistoryPage {
            events: vec![],
            first_seq: None,
            has_more: false,
        }),
    });
    assert!(!app.conversation_history_loading);
    assert!(!app.conversation_has_more);
}

#[test]
fn dsh_escape_stops_without_removing_pending_steering() {
    let (mut app, requests) = dsh_app();
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    app.dsh.as_mut().unwrap().client = DshClient::new(server.local_addr().unwrap().port());
    app.running = true;
    app.dsh_projection_baseline(
        "session-test",
        serde_json::from_value(json!({
            "asOfSeq": 5,
            "values": {"inbox": {"next-turn": [], "next-step": [{
                "id": "pending", "source": {"kind": "user"},
                "content": [{"type": "text", "text": "pending steering"}]
            }]}}
        }))
        .unwrap(),
    );
    app.input.insert_str("current draft");

    app.handle_ui_event(UiEvent::Terminal(Event::Key(KeyCode::Esc.into())));

    assert!(app.cancel_requested);
    assert!(requests.try_recv().is_err(), "stop must not edit the inbox");
    assert_eq!(app.conversation.pending_steering_count(), 1);
    assert_eq!(app.input.text(), "current draft");
}

#[test]
fn dsh_explicit_steering_recall_restores_draft_only_after_native_ack() {
    use crate::dsh::{projections::Change, queue::Operation};

    let (mut app, requests) = dsh_app();

    app.running = true;
    let item = |id: &str, kind: &str, text: &str| {
        json!({
            "id": id, "source": {"kind": kind}, "content": [{"type":"text","text":text}]
        })
    };
    app.dsh_projection_changes(
        "session-test",
        10,
        vec![Change {
            key: "inbox".into(),
            val: json!({
                "next-turn": [],
                "next-step": [
                    item("older", "user", "first input"),
                    item("latest", "user", "second input"),
                    item("context", "runtime-context", "hidden context")
                ]
            }),
        }],
    );
    assert_eq!(app.conversation.pending_steering_count(), 2);
    app.input.insert_str("existing draft");

    app.select_dsh_pending_input("latest", true);
    let DshTask::Queue {
        session,
        generation,
        request,
        operation,
    } = requests.try_recv().unwrap()
    else {
        panic!("Recall must remove the selected pending input without cancelling the turn");
    };
    assert!(
        matches!(&operation, Operation::Remove { id, recall: Some(text) } if id == "latest" && text == "second input")
    );
    assert_eq!(app.input.text(), "existing draft");
    app.select_dsh_pending_input("older", true);
    assert!(
        requests.try_recv().is_err(),
        "another recall must wait for the outstanding receipt"
    );

    app.handle_dsh_reply(TaskReply::Queue {
        session: session.clone(),
        generation,
        request: uuid::Uuid::new_v4(),
        operation: operation.clone(),
        result: Ok(()),
    });
    assert_eq!(app.input.text(), "existing draft");
    assert!(app.dsh_queue_busy());

    app.handle_dsh_reply(TaskReply::Queue {
        session,
        generation,
        request,
        operation,
        result: Ok(()),
    });
    assert_eq!(app.input.text(), "second input\nexisting draft");
    assert!(app.running);
}

#[test]
fn dsh_steering_escape_stops_during_unrelated_queue_submission() {
    use crate::dsh::queue::{Delivery, Operation};

    let (mut app, requests) = dsh_app();
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let dsh = app.dsh.as_mut().unwrap();

    dsh.client = DshClient::new(server.local_addr().unwrap().port());
    app.running = true;
    app.dsh_projection_baseline(
        "session-test",
        serde_json::from_value(json!({
            "asOfSeq": 5,
            "values": {"inbox": {"next-turn": [], "next-step": []}}
        }))
        .unwrap(),
    );
    app.input.insert_str("send next turn");
    app.handle_ui_event(UiEvent::Terminal(Event::Key(KeyCode::Enter.into())));
    assert!(matches!(
        requests.try_recv().unwrap(),
        DshTask::Queue {
            operation: Operation::Enqueue {
                delivery: Delivery::Queued,
                ..
            },
            ..
        }
    ));
    app.handle_ui_event(UiEvent::Terminal(Event::Key(KeyCode::Esc.into())));
    assert!(
        app.cancel_requested,
        "Esc must stop the current turn while a next-turn submission awaits acknowledgement"
    );
    assert_eq!(app.input.text(), "send next turn");
}

#[test]
fn dsh_steering_keeps_draft_until_direct_prompt_accepted() {
    use crate::dsh::{
        projections::Change,
        queue::{Delivery, Operation},
    };

    let (mut app, requests) = dsh_app();

    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    app.dsh.as_mut().unwrap().client = DshClient::new(server.local_addr().unwrap().port());
    app.running = true;
    app.dsh_projection_changes(
        "session-test",
        5,
        vec![Change {
            key: "inbox".into(),
            val: json!({"next-turn": [], "next-step": []}),
        }],
    );
    app.input.insert_str("draft to steer");
    let key = KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL);
    app.handle_ui_event(UiEvent::Terminal(Event::Key(key)));
    let DshTask::Queue {
        session,
        generation,
        request,
        operation,
    } = requests.try_recv().unwrap()
    else {
        panic!("Ctrl+Enter must submit native steering");
    };
    assert!(
        matches!(&operation, Operation::Enqueue { delivery: Delivery::Steer, text, .. } if text == "draft to steer")
    );
    assert_eq!(app.input.text(), "draft to steer");
    app.handle_ui_event(UiEvent::Terminal(Event::Key(KeyCode::Esc.into())));
    assert!(
        app.cancel_requested,
        "stop does not wait for a steering receipt"
    );
    app.handle_dsh_reply(TaskReply::Queue {
        session,
        generation,
        request,
        operation,
        result: Err(crate::dsh::client::DshApiError {
            code: "fixture-refused".into(),
            message: "denied".into(),
        }),
    });
    assert_eq!(app.input.text(), "draft to steer");
    assert_eq!(app.conversation.pending_steering_count(), 0);
}

#[test]
fn dsh_steering_committed_identity_suppresses_lagging_inbox_echo() {
    use crate::dsh::projections::Change;

    let (mut app, _) = dsh_app();

    app.dsh_observe_admitted_input(&surface(
        "user/message",
        20,
        json!({
            "id": "already-admitted",
            "source": { "kind": "user" },
            "content": [{"type": "text", "text": "same words"}]
        }),
    ));
    let item = |id: &str| {
        json!({
            "id": id, "source": {"kind": "user"}, "content": [{"type": "text", "text": "same words"}]
        })
    };
    app.dsh_projection_changes("session-test", 19, vec![Change {
        key: "inbox".into(),
        val: json!({"next-turn": [], "next-step": [item("already-admitted"), item("still-pending")]}),
    }]);
    assert_eq!(
        app.conversation.pending_steering_count(),
        1,
        "only the pending identity with identical text remains"
    );
}

#[test]
fn dsh_attachment_alias_stages_image_and_ack_keeps_same_path_replacement() {
    use crate::dsh::queue::{DraftPart, Operation};

    let (mut app, requests) = dsh_app();
    let dsh = app.dsh.as_mut().unwrap();

    let root = AttachmentScratch::new();
    let store = Arc::new(crate::draft::DraftImageStore::new(&root.0));
    dsh.clipboard_drafts.set(store.clone()).ok().unwrap();
    let path = store.stage_png(&attachment_png()).unwrap();
    let enter = || UiEvent::Terminal(Event::Key(KeyCode::Enter.into()));

    app.input.insert_str(&format!("@ \"{}\"", path.display()));
    app.handle_ui_event(enter());
    assert_eq!(app.attachments.paths(), std::slice::from_ref(&path));
    assert!(
        requests.try_recv().is_err(),
        "the existing alias stages locally"
    );
    assert!(app.input.text().is_empty());

    app.input.insert_str("first draft");
    app.handle_ui_event(enter());
    let DshTask::Queue {
        session,
        generation,
        request,
        operation,
    } = requests.try_recv().unwrap()
    else {
        panic!("expected one native attachment submission");
    };
    assert!(
        matches!(&operation, Operation::Enqueue { attachments, .. } if attachments == &[DraftPart::Image(path.clone())])
    );

    app.clear_attachment_draft();
    assert!(path.is_file(), "the worker still needs the staged source");
    app.attachments.add_paths(&root.0, [path.clone()]).unwrap();
    app.input.insert_str(" with newer text");
    app.handle_dsh_reply(TaskReply::Queue {
        session,
        generation,
        request,
        operation,
        result: Ok(()),
    });
    assert_eq!(
        app.attachments.paths(),
        std::slice::from_ref(&path),
        "a new draft entry can reference the same path"
    );
    assert_eq!(app.input.text(), "first draft with newer text");
    assert!(path.is_file());
    app.clear_attachment_draft();
    assert!(!path.exists());
}

#[test]
fn dsh_attachment_ack_retires_only_sent_entries_and_failure_preserves_them() {
    let (mut app, requests) = dsh_app();
    let dsh = app.dsh.as_mut().unwrap();

    let root = AttachmentScratch::new();
    let store = Arc::new(crate::draft::DraftImageStore::new(&root.0));
    dsh.clipboard_drafts.set(store.clone()).ok().unwrap();
    let first = store.stage_png(&attachment_png()).unwrap();
    let second = store.stage_png(&attachment_png()).unwrap();
    app.attachments.add_paths(&root.0, [first.clone()]).unwrap();
    let enter = || UiEvent::Terminal(Event::Key(KeyCode::Enter.into()));

    app.handle_ui_event(enter());
    let DshTask::Queue {
        session,
        generation,
        request,
        operation,
    } = requests.try_recv().unwrap()
    else {
        panic!("image-only drafts must go to the host");
    };
    app.handle_dsh_reply(TaskReply::Queue {
        session,
        generation,
        request,
        operation,
        result: Err(crate::dsh::client::DshApiError {
            code: "fixture-refused".into(),
            message: "denied".into(),
        }),
    });
    assert_eq!(app.attachments.paths(), std::slice::from_ref(&first));
    assert!(first.is_file());

    app.handle_ui_event(enter());
    let DshTask::Queue {
        session,
        generation,
        request,
        operation,
    } = requests.try_recv().unwrap()
    else {
        panic!("the retained draft can be retried");
    };
    app.attachments
        .add_paths(&root.0, [second.clone()])
        .unwrap();
    app.handle_dsh_reply(TaskReply::Queue {
        session,
        generation,
        request,
        operation,
        result: Ok(()),
    });
    assert_eq!(app.attachments.paths(), std::slice::from_ref(&second));
    assert!(!first.exists());
    assert!(second.exists());
}

struct AttachmentScratch(std::path::PathBuf);

impl AttachmentScratch {
    fn new() -> Self {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("clat-dsh-attachment-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        Self(root)
    }
}

impl Drop for AttachmentScratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn attachment_png() -> Vec<u8> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(16, 16, image::Rgba([3, 20, 90, 255]))
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

#[test]
fn dsh_prompt_retry_reuses_native_identity_after_reconnect_and_rotates_on_edit() {
    use crate::dsh::queue::Operation;
    let (mut app, requests) = dsh_app();

    app.input.insert_str("keep the draft");
    let send = |app: &mut App| {
        app.handle_ui_event(UiEvent::Terminal(Event::Key(KeyCode::Enter.into())));
        let task = requests.try_recv().expect("explicit send request");
        let DshTask::Queue {
            operation: Operation::Enqueue {
                prompt_id, retry, ..
            },
            request,
            ..
        } = &task
        else {
            panic!("expected a native prompt task");
        };
        (*prompt_id, *retry, *request, task)
    };
    let unknown = |task: DshTask| {
        let DshTask::Queue {
            session,
            generation,
            request,
            operation,
        } = task
        else {
            unreachable!()
        };
        TaskReply::Queue {
            session,
            generation,
            request,
            operation,
            result: Err(crate::dsh::client::DshApiError {
                code: "prompt-status-unknown".into(),
                message: "lost acknowledgement".into(),
            }),
        }
    };
    let (first_id, retry, first_request, first) = send(&mut app);
    assert!(!retry);
    app.handle_dsh_reply(unknown(first));
    assert_eq!(app.input.text(), "keep the draft");
    assert!(
        requests.try_recv().is_err(),
        "unknown receipt cannot auto-resend"
    );

    app.dsh.as_mut().unwrap().test_simulate_stream_generation();
    let (same_id, retry, new_request, second) = send(&mut app);
    assert!(retry);
    assert_eq!(same_id, first_id);
    assert_ne!(
        new_request, first_request,
        "transport attempts own different replies"
    );
    app.handle_dsh_reply(unknown(second));

    app.input.insert_str(" revised");
    let (edited_id, retry, _, _) = send(&mut app);
    assert_ne!(edited_id, first_id);
    assert!(!retry);
}

#[test]
fn dsh_continued_questions_reopen_from_the_current_projection() {
    let (mut app, tasks) = dsh_app();

    let baseline = serde_json::from_value(json!({
        "asOfSeq": 10,
        "values": {
            "userQuestions": {"active": [{
                "callId": "continued",
                "state": "continued",
                "questions": [{"id": "q", "question": "Still answerable?", "options": [{"label": "Yes"}]}]
            }], "settled": []},
            "inbox": {"next-step": [], "next-turn": []}
        }
    }))
    .unwrap();
    app.dsh_projection_baseline("session-test", baseline);
    assert!(app.dispatch_dsh_client_command("/questions"));
    assert_eq!(
        app.pending_ask_user
            .as_ref()
            .map(|ask| ask.question.question.as_str()),
        Some("Still answerable?")
    );
    app.handle_ui_event(UiEvent::Terminal(Event::Key(KeyCode::Enter.into())));
    app.poll_dsh();
    let Ok(DshTask::AnswerContinued { target, answers }) = tasks.try_recv() else {
        panic!("expected one native late answer");
    };
    assert_eq!(target.session, "session-test");
    assert_eq!(target.call_id, "continued");
    assert_eq!(answers, [json!({"id": "q", "selected": ["Yes"]})]);
    app.handle_dsh_reply(TaskReply::ContinuedAnswered {
        target,
        result: Ok(true),
    });
    assert!(app.dispatch_dsh_client_command("/questions"));
    assert!(
        app.pending_ask_user.is_none(),
        "an accepted reply cannot be submitted twice"
    );
}

#[test]
fn dsh_rename_dialog_waits_for_the_host_before_closing() {
    let (mut app, tasks) = dsh_app();

    app.session_title = Some("before".into());
    assert!(app.dispatch_dsh_client_command("/rename"));
    let dialog = app.rename_dialog.as_mut().unwrap();
    dialog.buffer = InputBuffer::new(Vec::new());
    dialog.buffer.insert_str("replacement");
    app.handle_ui_event(UiEvent::Terminal(Event::Key(KeyCode::Enter.into())));
    let Ok(DshTask::Rename { request, title }) = tasks.try_recv() else {
        panic!("rename must be sent to the host");
    };
    assert_eq!(title, "replacement");
    app.handle_ui_event(UiEvent::Terminal(Event::Key(KeyCode::Enter.into())));
    assert!(tasks.try_recv().is_err(), "one request at a time");
    assert_eq!(
        app.rename_dialog
            .as_ref()
            .map(|dialog| dialog.buffer.text()),
        Some("replacement")
    );
    assert_eq!(app.session_title.as_deref(), Some("before"));
    app.handle_dsh_reply(TaskReply::Renamed {
        request: request.clone(),
        result: Err(crate::dsh::client::DshApiError {
            code: "session/title-invalid".into(),
            message: "fixture rejected the title".into(),
        }),
    });
    assert_eq!(
        app.rename_dialog.as_ref().unwrap().buffer.text(),
        "replacement"
    );
    app.handle_ui_event(UiEvent::Terminal(Event::Key(KeyCode::Enter.into())));
    let Ok(DshTask::Rename { request: retry, .. }) = tasks.try_recv() else {
        panic!("retry must reach the host");
    };
    assert_ne!(request.id, retry.id);
    app.handle_dsh_reply(TaskReply::Renamed {
        request,
        result: Ok(()),
    });
    assert!(
        app.rename_dialog.is_some(),
        "a retired reply cannot close the active dialog"
    );
    app.handle_dsh_reply(TaskReply::Renamed {
        request: retry,
        result: Ok(()),
    });
    assert!(
        app.rename_dialog.is_none(),
        "the matching receipt closes the dialog"
    );
    assert_eq!(
        app.session_title.as_deref(),
        Some("before"),
        "the host projection owns the title"
    );
}

#[test]
fn dsh_delayed_model_selection_never_updates_a_different_session() {
    let (mut app, _tasks) = dsh_app();
    let dsh = app.dsh.as_mut().unwrap();

    dsh.current_session = Some("session-new".into());
    dsh.set_model_ids("current", "keep");
    event(
        &mut app,
        DshEvent::Reply(TaskReply::Selected {
            scope: backend::ModelScope {
                session: "session-test".into(),
                generation: 0,
            },
            result: Ok(backend::SelectedModel {
                provider: "previous".into(),
                model: "late".into(),
                effort: Some("high".into()),
            }),
        }),
    );
    assert_eq!(
        app.dsh.as_ref().unwrap().model_ids,
        ("current".into(), "keep".into())
    );
    let dsh = app.dsh.as_mut().unwrap();
    dsh.generation = 3;
    event(
        &mut app,
        DshEvent::Reply(TaskReply::ModelNames(json!({
            "groups": [], "current": {"provider": "default", "model": "global"}
        }))),
    );
    assert_eq!(
        app.dsh.as_ref().unwrap().model_ids,
        ("current".into(), "keep".into())
    );
    for scope in [
        backend::ModelScope {
            session: "session-test".into(),
            generation: 3,
        },
        backend::ModelScope {
            session: "session-new".into(),
            generation: 2,
        },
    ] {
        event(
            &mut app,
            DshEvent::Reply(TaskReply::Models {
                scope,
                result: Ok(
                    json!({"groups": [{"id": "old", "name": "Old", "models": [{"id": "stale"}]}],
                             "current": {"provider": "old", "model": "stale"}}),
                ),
            }),
        );
        assert!(
            app.picker.is_none(),
            "a stale catalog cannot open a model picker"
        );
        assert_eq!(
            app.dsh.as_ref().unwrap().model_ids,
            ("current".into(), "keep".into())
        );
    }
}

#[test]
fn dsh_plan_review_sends_custom_feedback_to_the_host() {
    let (mut app, tasks) = dsh_app();

    frame(
        &mut app,
        DshFrame::QuestionRequested {
            rpc_id: "plan-delivery".into(),
            session_id: "session-test".into(),
            wait: None,
            questions: json!([{
                "id": "plan-review", "question": "Approve?",
                "detail": "# Fixture plan",
                "intent": {"kind": "plan-review", "approve": "Approve", "callId":"fixture"},
                "options": [{"label": "Approve"}, {"label": "Keep planning"}]
            }]),
        },
    );
    let ask = app.pending_ask_user.as_ref().unwrap();
    assert!(ask.question.question.contains("# Fixture plan"));
    assert!(ask.question.allow_custom, "plan feedback must be editable");
    let press = |app: &mut App, code: KeyCode| {
        app.handle_ui_event(UiEvent::Terminal(Event::Key(code.into())));
        app.poll_dsh();
    };
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Enter);
    app.handle_ui_event(UiEvent::Terminal(Event::Paste("请补上验收步骤".into())));
    press(&mut app, KeyCode::Enter);
    let Ok(DshTask::Respond { rpc_id, result }) = tasks.try_recv() else {
        panic!("the dialog must answer the original review");
    };
    assert_eq!(rpc_id, "plan-delivery");
    assert_eq!(
        result["answer"]["answers"],
        json!([{"id": "plan-review", "selected": [], "custom": "请补上验收步骤"}])
    );
}
