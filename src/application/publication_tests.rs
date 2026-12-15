use super::*;
use crate::scheduler::publication::{GrantState, PublicationState};
use atlink_core::{
    DetailLevel, HostOs, OutboundScrubber, VirtualPathMapper, wire::ext::PublishMode,
};

fn bind(app: &TrustedProjectApplication) -> (OutboundScrubber, rusqlite::Connection) {
    let dir = app.atlink_state_dir();
    let identity = crate::im::atlink::seed_bound_identity(&dir, "https://link.at.cn");
    let db = rusqlite::Connection::open(dir.join(atlink_client::LEDGER_FILE_NAME)).unwrap();
    db.execute(
        "INSERT INTO activity_targets(agent,hub,user,label) VALUES(?1,?2,'user_a','123****4567')",
        [&identity.agent_id, &identity.hub_url],
    )
    .unwrap();
    let mut map = VirtualPathMapper::new(
        if cfg!(windows) {
            HostOs::Windows
        } else {
            HostOs::Posix
        },
        None,
    )
    .unwrap();
    map.register_project_with_name("p1", &app.schedule_project(), Some("Hello".into()))
        .unwrap();
    (OutboundScrubber::new(DetailLevel::Summary, map), db)
}
fn consent(
    app: &TrustedProjectApplication,
    rule: &crate::scheduler::Rule,
    scrub: &OutboundScrubber,
    mode: PublishMode,
) {
    let ask = |confirmation: Option<&str>| {
        app.publication_consent(&rule.id, mode, false, scrub, confirmation)
    };
    let preview = ask(None).unwrap();
    let expected = preview["confirmation"].as_str();
    assert_eq!(preview["recipient"]["hubUserId"], "user_a");
    assert!(!preview.to_string().contains(&app.schedule_project()));
    assert!(!preview.to_string().contains("secret_agent_token"));
    assert!(
        app.publication_consent(&rule.id, mode, true, scrub, expected)
            .is_err()
    );
    ask(expected).unwrap();
    assert!(ask(expected).is_err());
    assert_eq!(&app.schedules().unwrap()[0], rule);
}
fn execute(app: &mut TrustedProjectApplication, settle: bool, scrub: &OutboundScrubber) -> String {
    let claim = app
        .automatic_candidate(crate::scheduler::now_ms())
        .unwrap()
        .unwrap();
    let (completion, rx) = mpsc::channel();
    let handle = app
        .start_automatic(
            &claim,
            AutomaticRequest {
                approver: allow_all_approver(),
                asker: None,
                events: Box::new(SharedEvents(Arc::new(Mutex::new(vec![])))),
                completion,
                meter: Arc::new(std::sync::atomic::AtomicU64::new(u64::MAX)),
                web_budget: Arc::new(crate::web_tools::PaidCallBudget::new(0)),
            },
        )
        .unwrap();
    let result = rx.recv_timeout(crate::test_support::HANG).unwrap();
    handle.join().unwrap();
    assert!(result.is_ok());
    if settle {
        app.settle_automatic_with(&claim, &result, 45, 0, 1, Some(scrub))
            .unwrap()
    }
    claim.delivery.id
}
#[test]
fn publication_reopen_before_settle_and_before_enqueue() {
    for settle in [false, true] {
        let (storage, root) = roots("publication-recover");
        std::fs::create_dir_all(&root).unwrap();
        let counter = Arc::new(crate::test_support::CountedTurn {
            user_text: "authorized follow-up",
            ..Default::default()
        });
        let mut app = mount(
            &Project::new(&root),
            &storage,
            TestBehavior::Scripted(counter.clone()),
        );
        configure_test_model(&app);
        app.title_worker.as_mut().unwrap().shutdown().unwrap();
        run(&mut app, "previous message").unwrap();
        let r = app
            .schedule_create(draft(&app.current_session_id().unwrap(), 1000))
            .unwrap();
        let r = authorize(&app, &r);
        let (scrub, db) = bind(&app);
        consent(&app, &r, &scrub, PublishMode::WithBody);
        let id = execute(&mut app, settle, &scrub);
        app.close().unwrap();
        let app = mount(
            &Project::new(&root),
            &storage,
            TestBehavior::Scripted(counter.clone()),
        );
        app.recover_automatic_with(Some(&scrub)).unwrap();
        let d = &app.schedule_deliveries().unwrap()[0];
        let raw = app.automatic_terminal(d, true).unwrap().1.unwrap();
        let before = app
            .scheduler_service()
            .unwrap()
            .publication_snapshot()
            .unwrap();
        assert_eq!(before.publications[0].state, PublicationState::Ready);
        assert_eq!(
            before.publications[0].local_full_body_sha256,
            Some(atlink_core::sha256_hex_lower(raw.as_bytes()))
        );
        assert_eq!(before.publications[0].delivery_id, id);
        let frozen = before.publications[0]
            .content_sha256
            .clone()
            .expect("transport digest must survive a crash before enqueue");
        for _ in 0..2 {
            app.sync_publications(&scrub).unwrap();
            assert!(
                app.automatic_candidate(crate::scheduler::now_ms())
                    .unwrap()
                    .is_none()
            );
        }
        let queued = app
            .scheduler_service()
            .unwrap()
            .publication_snapshot()
            .unwrap();
        assert_eq!(queued.publications[0].state, PublicationState::Queued);
        assert_eq!(
            queued.publications[0].content_sha256.as_deref(),
            Some(frozen.as_str())
        );
        assert_eq!(counter.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(queued.rules[0].used.runs, 1);
        assert_eq!(db.query_row("SELECT count(*) FROM activity_queue WHERE json_extract(payload,'$.payload.sourceEventId')=?1", [&id],|r|r.get::<_,i32>(0)).unwrap(),1);
        app.schedule_unpublish(&r.id).unwrap();
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM activity_queue WHERE payload IS NOT NULL AND method<>?1",
                [atlink_core::wire::ext::REVOKE_SCHEDULE],
                |r| r.get::<_, i32>(0)
            )
            .unwrap(),
            0
        );
        let stopped = app
            .scheduler_service()
            .unwrap()
            .publication_snapshot()
            .unwrap();
        assert!(stopped.publications.is_empty());
        assert_eq!(stopped.binding(&r.id).unwrap().state, GrantState::Revoking);
        drop(db);
        app.close().unwrap();
        crate::test_support::cleanup_tree(&storage);
        crate::test_support::cleanup_tree(&root);
    }
}

#[test]
fn publication_no_backfill_status_only_never_reads_output_and_edit_revokes() {
    let (storage, root) = roots("publication-no-backfill");
    std::fs::create_dir_all(&root).unwrap();
    let mut app = mount(&Project::new(&root), &storage, TestBehavior::Success);
    configure_test_model(&app);
    app.title_worker.as_mut().unwrap().shutdown().unwrap();
    run(&mut app, "seed").unwrap();
    let mut task = draft(&app.current_session_id().unwrap(), 1000);
    task.instruction = "CANARY_PRIVATE".into();
    task.trigger = Trigger::Time {
        rule: TimeRule::Interval {
            anchor_ms: 1000,
            every_ms: 1000,
        },
    };
    task.budget.max_runs = 3;
    task.budget.max_tokens *= 3;
    task.budget.max_seconds *= 3;
    let rule = authorize(&app, &app.schedule_create(task.clone()).unwrap());
    let (scrub, db) = bind(&app);
    let s = app.scheduler_service().unwrap();
    let p = app.schedule_project();
    let manual = || {
        s.run_now(
            &p,
            &rule.id,
            rule.revision,
            &uuid::Uuid::new_v4().to_string(),
        )
        .unwrap()
    };
    let first = manual();
    let r = app.schedules().unwrap().remove(0);
    consent(&app, &r, &scrub, PublishMode::StatusOnly);
    s.settle(
        &p,
        &first.id,
        DeliveryPhase::Failed,
        None,
        Some("CANARY_PRIVATE".into()),
        1000,
    )
    .unwrap();
    assert!(s.publication_snapshot().unwrap().publications.is_empty());
    let next = manual();
    s.admitted(
        &p,
        &next.id,
        crate::message::AdmissionReceipt::committed(
            format!("auto-{}", next.id),
            "m".into(),
            vec![],
        ),
    )
    .unwrap();
    let d = s
        .settle(
            &p,
            &next.id,
            DeliveryPhase::Completed,
            None,
            None,
            crate::scheduler::now_ms(),
        )
        .unwrap();
    let doc = s.publication_snapshot().unwrap();
    let b = doc.binding(&rule.id).unwrap();
    let i = &doc.publications[0];
    check_status_and_body(&app, &scrub, &db, b, i, &d);
    rejected_edit_preserves_outbox(&app, &rule, &task, &db);
    task.instruction = "edited".into();
    app.schedule_update(&rule.id, rule.revision, task).unwrap();
    assert_eq!(
        s.publication_snapshot()
            .unwrap()
            .binding(&rule.id)
            .unwrap()
            .state,
        GrantState::Revoking
    );
    drop(db);
    app.close().unwrap();
    crate::test_support::cleanup_tree(&storage);
    crate::test_support::cleanup_tree(&root);
}

fn check_status_and_body(
    app: &TrustedProjectApplication,
    scrub: &OutboundScrubber,
    db: &rusqlite::Connection,
    b: &crate::scheduler::publication::Binding,
    i: &crate::scheduler::publication::Intent,
    d: &crate::scheduler::Delivery,
) {
    let payload = b
        .payload(d, i, scrub, || panic!("status only read a reply"))
        .unwrap();
    assert!(payload.body_markdown.is_none());
    app.sync_publications(scrub).unwrap();
    let wire: String = db
        .query_row(
            "SELECT payload FROM activity_queue WHERE method=?1",
            [atlink_core::wire::ext::PUBLISH],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!wire.contains("CANARY_PRIVATE") && !wire.contains("bodyMarkdown"));
    let mut body = b.clone();
    body.publish_mode = PublishMode::WithBody;
    let raw = format!("{}a", "文".repeat(22000));
    let changed = format!("{}b", "文".repeat(22000));
    let mut i = i.clone();
    i.local_full_body_sha256 = Some(atlink_core::sha256_hex_lower(raw.as_bytes()));
    assert!(
        body.payload(d, &i, scrub, || Some(changed.clone()))
            .is_none()
    );
    let cut = body.payload(d, &i, scrub, || Some(raw.clone())).unwrap();
    i.local_full_body_sha256 = Some(atlink_core::sha256_hex_lower(changed.as_bytes()));
    let same_wire = body.payload(d, &i, scrub, || Some(changed)).unwrap();
    assert_eq!(
        atlink_core::wire::ext::canonical_activity_digest(&cut),
        atlink_core::wire::ext::canonical_activity_digest(&same_wire)
    );
    assert!(cut.body_truncated && cut.original_bytes == raw.len() as i32);
    assert_eq!(cut.body_markdown.unwrap().len(), 65535);
}

#[test]
fn publication_action_distinct_decisions_and_interrupted_reconciliation() {
    use atlink_core::wire::ext::{ActionResolution as R, PUBLISH, RESOLVE_ACTION};
    let (storage, root) = roots("publication-actions");
    std::fs::create_dir_all(&root).unwrap();
    let mut app = mount(&Project::new(&root), &storage, TestBehavior::Success);
    configure_test_model(&app);
    app.title_worker.as_mut().unwrap().shutdown().unwrap();
    run(&mut app, "seed").unwrap();
    let r = app
        .schedule_create(draft(&app.current_session_id().unwrap(), 1000))
        .unwrap();
    let r = authorize(&app, &r);
    let (scrub, db) = bind(&app);
    consent(&app, &r, &scrub, PublishMode::StatusOnly);
    let claim = app
        .automatic_candidate(crate::scheduler::now_ms())
        .unwrap()
        .unwrap();
    let id = &claim.delivery.id;
    for (req, res) in [
        ("a", Some(R::TimedOut)),
        ("b", Some(R::Approved)),
        ("c", None),
    ] {
        app.publication_action(id, req, None).unwrap();
        app.sync_publications(&scrub).unwrap();
        if let Some(r) = res {
            app.publication_action(id, req, Some(r)).unwrap();
            app.publication_action(id, req, Some(R::Denied)).unwrap();
        }
    }
    app.scheduler_service()
        .unwrap()
        .settle(
            &app.schedule_project(),
            id,
            DeliveryPhase::Interrupted,
            None,
            None,
            crate::scheduler::now_ms(),
        )
        .unwrap();
    for _ in 0..3 {
        app.sync_publications(&scrub).unwrap();
    }
    for (req, res) in [("a", "timed_out"), ("b", "approved"), ("c", "cancelled")] {
        let a = format!("{id}:act:{req}");
        let value:String=db.query_row("SELECT json_extract(payload,'$.resolution') FROM activity_queue WHERE method=?1 AND json_extract(payload,'$.actionId')=?2",
            [RESOLVE_ACTION,&a],|r|r.get(0)).unwrap();
        assert_eq!(value, res);
    }
    let count: i64 = db
        .query_row(
            "SELECT count(*) FROM activity_queue WHERE method=?1",
            [PUBLISH],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 4);
    drop(db);
    app.close().unwrap();
    crate::test_support::cleanup_tree(&storage);
    crate::test_support::cleanup_tree(&root);
}

#[test]
fn remote_schedule_recovers_without_another_phone_request() {
    use crate::scheduler::remote::{Owner, Remote, conflict};
    use atlink_core::wire::ext::{CreateScheduleDraft, ScheduleTimeRule};
    let (storage, root) = roots("remote-pending");
    std::fs::create_dir_all(&root).unwrap();
    let app = mount(&Project::new(&root), &storage, TestBehavior::Success);
    configure_test_model(&app);
    let (scrub, db) = bind(&app);
    let identity = atlink_client::BoundIdentity::load_from_dir(&app.atlink_state_dir()).unwrap();
    let remote = Remote {
        owner: Owner {
            hub_url: identity.hub_url,
            agent_id: identity.agent_id,
        },
        project: &app.schedule_project(),
        project_id: "p1",
        active_grants: &Default::default(),
        live: &|| true,
    };
    let p = CreateScheduleDraft {
        project_id: "p1".into(),
        client_request_id: "first-and-only".into(),
        requested_at_ms: crate::scheduler::now_ms(),
        title: "draft".into(),
        instruction: "local only".into(),
        time: ScheduleTimeRule::FixedInterval {
            anchor_ms: 0,
            every_ms: 1500,
        },
        previous_day: false,
    };
    let service = app.scheduler_service().unwrap();
    let result = service.create_remote_schedule_draft(
        &remote,
        &p,
        || crate::application::remote_schedules::draft_spec(&app, &p),
        |_| Err(conflict()),
        |_| panic!(),
    );
    assert!(result.is_err());
    let doc = service.publication_snapshot().unwrap();
    let reserved = doc.remote_drafts[0].pending.clone().unwrap();
    assert!(doc.rules.is_empty());
    assert!(
        app.has_schedule_rules(Some(&reserved.scope.session))
            .unwrap()
    );
    assert!(app.has_schedule_rules(None).unwrap());
    assert!(!app.has_schedule_rules(Some("unrelated")).unwrap());
    drop(db);
    app.close().unwrap();
    let app = mount(&Project::new(&root), &storage, TestBehavior::Success);
    let service = app.scheduler_service().unwrap();
    let foreground = app.current_session_id();
    assert_eq!(service.projects().unwrap(), vec![app.schedule_project()]);
    assert!(app.publication_work().unwrap());
    app.sync_publications(&scrub).unwrap();
    assert_eq!(app.current_session_id(), foreground);
    assert_eq!(app.schedules().unwrap(), vec![reserved.clone()]);
    let key = app.session_key(&SessionId::new(&reserved.scope.session));
    assert!(app.sessions.has_log(&key));
    assert!(!app.publication_work().unwrap());
    assert!(service.projects().unwrap().is_empty());
    let confirmed = authorize(&app, &reserved);
    assert_eq!(confirmed.phase, RulePhase::Enabled);
    app.close().unwrap();
    crate::test_support::cleanup_tree(&storage);
    crate::test_support::cleanup_tree(&root);
}

fn report_rule(app: &TrustedProjectApplication, session: &SessionId) -> crate::scheduler::Rule {
    let mut d = draft(session, 0);
    d.trigger = Trigger::Time {
        rule: TimeRule::Daily {
            hour: 9,
            minute: 0,
            timezone: "UTC".into(),
        },
    };
    let r = app.schedule_create(d).unwrap();
    let mut spec = r.spec.clone();
    spec.previous_day = true;
    let r = app
        .scheduler_service()
        .unwrap()
        .edit(&app.schedule_project(), &r.id, r.revision, spec)
        .unwrap();
    authorize(app, &r)
}

#[test]
fn remote_schedule_report_no_source_never_claims_success() {
    for settle in [true, false] {
        let (storage, root) = roots("report-missing-source");
        std::fs::create_dir_all(&root).unwrap();
        let mut app = mount(&Project::new(&root), &storage, TestBehavior::Success);
        configure_test_model(&app);
        run(&mut app, "seed").unwrap();
        let r = report_rule(&app, &app.current_session_id().unwrap());
        let (scrub, db) = bind(&app);
        let d = app
            .schedule_run_now(&r.id, r.revision, &uuid::Uuid::new_v4().to_string())
            .unwrap();
        let label = d.report_window.as_ref().unwrap();
        let expected = TimeRule::Daily {
            hour: 9,
            minute: 0,
            timezone: "UTC".into(),
        }
        .previous_day(d.started_at)
        .unwrap();
        assert_eq!(label, &expected);
        execute(&mut app, settle, &scrub);
        drop(db);
        app.close().unwrap();
        let app = mount(&Project::new(&root), &storage, TestBehavior::Success);
        app.recover_automatic().unwrap();
        assert_eq!(
            app.schedule_deliveries().unwrap()[0].phase,
            DeliveryPhase::Failed
        );
        app.close().unwrap();
        crate::test_support::cleanup_tree(&storage);
        crate::test_support::cleanup_tree(&root);
    }
}

struct ReportScript(serde_json::Value);
impl crate::test_support::TestModelScript for ReportScript {
    fn stream(
        &self,
        request: crate::model::ModelRequest<'_>,
        events: &mut dyn crate::model::ModelEventSink,
    ) -> Result<crate::ModelResponse, crate::model::ModelError> {
        use crate::model::{FinishReason, ModelEvent, ModelItem};
        if let Some(ModelItem::ToolResult(result)) = request.items.last() {
            assert_eq!(result.tool_name, "run_command");
            assert!(!result.is_error, "{}", result.output);
            // A misleading model answer after a failed read must not count.
            let text = "No commits";
            events.emit(ModelEvent::TextDelta { delta: text.into() });
            events.emit(ModelEvent::ResponseCompleted {
                finish_reason: FinishReason::Completed,
            });
            return Ok(crate::test_support::response(text, FinishReason::Completed));
        }
        crate::test_support::ToolOnceScript {
            call: crate::ToolCall {
                id: "report-git".into(),
                name: "run_command".into(),
                arguments: json!({"argv":self.0}),
            },
        }
        .stream(request, events)
    }
}

#[test]
fn remote_schedule_report_separates_empty_git_from_failed_or_unrelated_read() {
    for (empty_repo, correct_query, settle) in [
        (true, true, true),
        (true, true, false),
        (false, true, true),
        (true, false, false),
    ] {
        let (storage, root) = roots("report-source");
        std::fs::create_dir_all(&root).unwrap();
        if empty_repo {
            std::fs::create_dir_all(root.join(".git/objects")).unwrap();
            std::fs::create_dir_all(root.join(".git/refs/heads")).unwrap();
            std::fs::write(root.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        }
        let mut app = mount(&Project::new(&root), &storage, TestBehavior::Success);
        configure_test_model(&app);
        run(&mut app, "seed").unwrap();
        let r = report_rule(&app, &app.current_session_id().unwrap());
        let (scrub, db) = bind(&app);
        let d = app
            .schedule_run_now(&r.id, r.revision, &uuid::Uuid::new_v4().to_string())
            .unwrap();
        let mut argv = d.report_window.as_ref().unwrap().query_argv();
        if !correct_query {
            argv = json!(["git", "--version"]);
        }
        drop(db);
        app.close().unwrap();
        let script = ReportScript(argv);
        let mut app = mount(
            &Project::new(&root),
            &storage,
            TestBehavior::Scripted(Arc::new(script)),
        );
        execute(&mut app, settle, &scrub);
        app.close().unwrap();
        let app = mount(&Project::new(&root), &storage, TestBehavior::Success);
        app.recover_automatic().unwrap();
        let expected = if empty_repo && correct_query {
            DeliveryPhase::Completed
        } else {
            DeliveryPhase::Failed
        };
        let delivery = &app.schedule_deliveries().unwrap()[0];
        assert_eq!(
            delivery.phase, expected,
            "empty={empty_repo} query={correct_query} live={settle}"
        );
        assert_eq!(
            app.automatic_terminal(delivery, true).unwrap().1.is_some(),
            expected == DeliveryPhase::Completed
        );
        app.close().unwrap();
        crate::test_support::cleanup_tree(&storage);
        crate::test_support::cleanup_tree(&root);
    }
}

#[test]
fn publication_local_stop_fences_queue_without_agent_token_or_identity() {
    use atlink_core::wire::ext::{PUBLISH, REVOKE_SCHEDULE};
    for clear in [false, true] {
        let (storage, root) = roots("local-stop");
        std::fs::create_dir_all(&root).unwrap();
        let mut app = mount(&Project::new(&root), &storage, TestBehavior::Success);
        configure_test_model(&app);
        run(&mut app, "seed").unwrap();
        let rule = app
            .schedule_create(draft(&app.current_session_id().unwrap(), 1000))
            .unwrap();
        let rule = authorize(&app, &rule);
        let (scrub, db) = bind(&app);
        consent(&app, &rule, &scrub, PublishMode::WithBody);
        execute(&mut app, true, &scrub);
        app.sync_publications(&scrub).unwrap();
        let dir = app.atlink_state_dir();
        let count = |method: &str| {
            db.query_row(
                "SELECT count(*) FROM activity_queue WHERE payload IS NOT NULL AND method=?1",
                [method],
                |r| r.get::<_, i32>(0),
            )
            .unwrap()
        };
        assert_eq!(count(PUBLISH), 1);
        if clear {
            drop(db);
            crate::im::atlink::clear_state_dir(&dir).unwrap();
            let current = app.schedule_rule(&rule.id).unwrap();
            app.schedule_delete(&rule.id, current.revision).unwrap();
            assert!(app.schedules().unwrap().is_empty());
            assert!(!dir.join(atlink_client::LEDGER_FILE_NAME).exists());
        } else {
            let mut identity = atlink_client::BoundIdentity::load_from_dir(&dir).unwrap();
            identity.agent_token = None;
            identity.save_to_dir(&dir).unwrap();
            app.schedule_unpublish(&rule.id).unwrap();
            assert_eq!(count(PUBLISH), 0);
            assert_eq!(count(REVOKE_SCHEDULE), 1);
            drop(db);
        }
        app.close().unwrap();
        crate::test_support::cleanup_tree(&storage);
        crate::test_support::cleanup_tree(&root);
    }
}

#[test]
fn publication_followup_needs_both_authorizations_even_with_a_valid_receipt() {
    use atlink_core::wire::ext::{FollowupTarget, PUBLISH, REGISTER_GRANT};
    for (mode, allow) in [
        (PublishMode::StatusOnly, false),
        (PublishMode::WithBody, false),
        (PublishMode::WithBody, true),
    ] {
        let (storage, root) = roots("private-grant");
        std::fs::create_dir_all(&root).unwrap();
        let mut app = mount(&Project::new(&root), &storage, TestBehavior::Success);
        configure_test_model(&app);
        run(&mut app, "seed").unwrap();
        let rule = app
            .schedule_create(draft(&app.current_session_id().unwrap(), 1000))
            .unwrap();
        let r = authorize(&app, &rule);
        let (scrub, db) = bind(&app);
        let preview = app
            .publication_consent(&r.id, mode, allow, &scrub, None)
            .unwrap();
        app.publication_consent(&r.id, mode, allow, &scrub, preview["confirmation"].as_str())
            .unwrap();
        let event = execute(&mut app, true, &scrub);
        app.sync_publications(&scrub).unwrap();
        let hash:String=db.query_row("SELECT json_extract(payload,'$.contentSha256') FROM activity_queue WHERE method=?1",
            [PUBLISH], |r|r.get(0)).unwrap();
        let target = FollowupTarget {
            briefing_id: uuid::Uuid::new_v4().to_string(),
            project_id: "p1".into(),
            source_event_id: event,
            publish_auth_epoch: 1,
            content_sha256: hash,
        };
        for (method, data) in [
            (REGISTER_GRANT, json!({})),
            (
                PUBLISH,
                json!({"briefingId":target.briefing_id,"contentSha256":target.content_sha256}),
            ),
        ] {
            let ack = atlink_client::storage::activity::ActivityOutcome::Accepted(data);
            let n = db
                .execute(
                    "UPDATE activity_queue SET outcome=?1,payload=NULL WHERE method=?2",
                    [serde_json::to_string(&ack).unwrap(), method.into()],
                )
                .unwrap();
            assert_eq!(n, 1);
        }
        app.sync_publications(&scrub).unwrap();
        let before = app.current_session_id();
        let count = app.list_sessions().unwrap().len();
        let result = app.prepare_briefing(&target, &scrub);
        assert_eq!(
            result.is_ok(),
            allow,
            "mode={mode:?} allow={allow}: {result:?}"
        );
        if allow {
            let session = result.unwrap();
            assert_eq!(app.prepare_briefing(&target, &scrub).unwrap(), session);
            check_rotated_history(&app, &target, &scrub, &session);
        }
        assert_eq!(
            app.list_sessions().unwrap().len(),
            count + usize::from(allow)
        );
        assert_eq!(app.current_session_id(), before);
        drop(db);
        app.close().unwrap();
        crate::test_support::cleanup_tree(&storage);
        crate::test_support::cleanup_tree(&root);
    }
}

#[test]
fn remote_schedule_report_edit_keeps_source_checks() {
    let (storage, root) = roots("report-edit");
    std::fs::create_dir_all(&root).unwrap();
    let mut app = mount(&Project::new(&root), &storage, TestBehavior::Success);
    configure_test_model(&app);
    run(&mut app, "seed").unwrap();
    let session = app.current_session_id().unwrap();
    let r = report_rule(&app, &session);
    let mut d = draft(&session, 0);
    d.trigger = r.spec.trigger.clone();
    d.title = Some("Edited title".into());
    let updated = app.schedule_update(&r.id, r.revision, d).unwrap();
    assert!(updated.spec.previous_day);
    assert_eq!(updated.phase, RulePhase::Draft);
    assert!(updated.authorization.is_none());
    assert!(
        app.schedule_update(&r.id, updated.revision, draft(&session, 0))
            .is_err()
    );
    app.close().unwrap();
    crate::test_support::cleanup_tree(&storage);
    crate::test_support::cleanup_tree(&root);
}

fn rejected_edit_preserves_outbox(
    app: &TrustedProjectApplication,
    rule: &Rule,
    draft: &ScheduleDraft,
    db: &rusqlite::Connection,
) {
    let mut invalid = draft.clone();
    invalid.instruction.clear();
    assert!(
        app.schedule_update(&rule.id, rule.revision, invalid)
            .is_err()
    );
    let pending: u32 = db
        .query_row(
            "SELECT count(*) FROM activity_queue WHERE method=?1 AND payload IS NOT NULL",
            [atlink_core::wire::ext::PUBLISH],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(pending, 1, "rejected edit cancelled a valid publication");
}

fn check_rotated_history(
    app: &TrustedProjectApplication,
    target: &atlink_core::wire::ext::FollowupTarget,
    scrub: &OutboundScrubber,
    session: &str,
) {
    let service = app.scheduler_service().unwrap();
    let mut snapshot = service.publication_snapshot().unwrap();
    assert_eq!(snapshot.publications[0].state, PublicationState::Accepted);
    snapshot.publications.clear();
    snapshot.deliveries.clear();
    app.control
        .save_schedules(&serde_json::to_string(&snapshot).unwrap())
        .unwrap();
    service.reload().unwrap();
    assert_eq!(app.prepare_briefing(target, scrub).unwrap(), session);
    let mut wrong = target.clone();
    wrong.publish_auth_epoch += 1;
    assert!(app.prepare_briefing(&wrong, scrub).is_err());
    app.schedule_unpublish(&snapshot.rules[0].id).unwrap();
    assert!(app.prepare_briefing(target, scrub).is_err());
}
