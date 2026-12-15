//! Cross-repo test for two editions, private content and workspace isolation.
use super::*;
use crate::ModelItem;
use crate::model::{
    ContentPart, FinishReason, ModelError, ModelEvent, ModelEventSink, ModelRequest, ModelResponse,
};
use crate::serve::workspaces::WorkspaceHost;
use crate::test_support::{TestModelScript, response};

#[derive(Default)]
struct EditionModel {
    editions: AtomicUsize,
    private: AtomicUsize,
    answers: AtomicUsize,
}

impl TestModelScript for EditionModel {
    fn stream(
        &self,
        request: ModelRequest<'_>,
        events: &mut dyn ModelEventSink,
    ) -> Result<ModelResponse, ModelError> {
        let users: Vec<_> = request
            .items
            .iter()
            .filter_map(|item| match item {
                ModelItem::User { content } => content.iter().find_map(|part| match part {
                    ContentPart::Text(s) => Some(s.as_str()),
                    _ => None,
                }),
                _ => None,
            })
            .collect();
        let text = match users.last().copied() {
            Some("edition") => match self.editions.fetch_add(1, Ordering::SeqCst) {
                0 => format!("第一期\n{}\n尾注是灯塔", "潮汐。".repeat(7500)),
                1 => "第二期，尾注是帆船".to_owned(),
                _ => panic!("unexpected additional run"),
            },
            Some("private") => {
                if !request
                    .items
                    .iter()
                    .any(|item| matches!(item, ModelItem::ToolResult(_)))
                {
                    return crate::test_support::ToolOnceScript {
                        call: crate::tool::ToolCall {
                            id: "private-tool".into(),
                            name: "run_command".into(),
                            arguments: json!({"command":"echo PRIVATE_COMMAND", "network":true}),
                        },
                    }
                    .stream(request, events);
                }
                self.private.fetch_add(1, Ordering::SeqCst);
                "PRIVATE_BODY_DO_NOT_EXPORT".into()
            }
            Some("尾注是什么？") => {
                self.answers.fetch_add(1, Ordering::SeqCst);
                let history = users.join("\n");
                assert!(
                    !history.contains("帆船") && !history.contains("PRIVATE_BODY_DO_NOT_EXPORT")
                );
                assert!(history.contains("第一期") && history.contains("尾注是灯塔"));
                "第一期尾注是灯塔".into()
            }
            _ => "done".to_owned(),
        };
        events.emit(ModelEvent::TextDelta {
            delta: text.clone(),
        });
        events.emit(ModelEvent::ResponseCompleted {
            finish_reason: FinishReason::Completed,
        });
        Ok(response(&text, FinishReason::Completed))
    }
}

#[test]
#[ignore = "paired with ailiao-hub isolated loopback fixture"]
fn publication_periods_hub() {
    let url = loopback_url();
    let model = Arc::new(EditionModel::default());
    let (storage, root) = roots("atlink-live-periods");
    std::fs::create_dir_all(&root).unwrap();
    let app = BootstrapApplication::open(Project::new(&root), storage.clone())
        .unwrap()
        .with_permission_modes()
        .authorize_and_mount_with_provider(Arc::new(TestProviderPlugin {
            behavior: TestBehavior::Scripted(model.clone()),
        }))
        .unwrap();
    configure_test_model(&app);
    let dir = app.atlink_state_dir();
    let identity = bind_fixture(&dir, &url);
    let ledger = atlink_client::LocalLedger::open(&dir, &identity.ledger_id).unwrap();
    let host = WorkspaceHost::new(
        app,
        "tok".into(),
        0,
        32,
        "periods".into(),
        Arc::new(AtomicBool::new(false)),
    );
    let shared = host.route("default").unwrap();
    let report = prepare_rule(&shared, &root, "edition");
    let private = prepare_rule(&shared, &root, "private");
    let locale = RemoteLocale::fixed(LocaleContext::new(Locale::Simplified));
    link::start_with_options(&shared, locale, true).unwrap();
    let first = publish_once(&shared, &report, &identity.agent_id, true);
    acknowledged(&ledger, &identity, &report, &first);
    let second = run_period(&shared, &report);
    acknowledged(&ledger, &identity, &report, &second);
    let marker = PathBuf::from(std::env::var_os("CLAT_TEST_FINISH").unwrap());
    let status = publish_once(&shared, &private, &identity.agent_id, false);
    dismiss_on_computer(&shared, &marker);
    acknowledged(&ledger, &identity, &private, &status);
    let other = root.join("another-project");
    std::fs::create_dir_all(&other).unwrap();
    let opened = host
        .dispatch("workspace.open", &json!({"root":other,"trust":true}))
        .unwrap();
    let alternate = host.route(opened["id"].as_str().unwrap()).unwrap();
    let foreground = alternate.app.lock().unwrap().current_session_id();
    let original = shared.app.lock().unwrap().current_session_id();
    std::fs::write(marker.with_extension("ready"), b"ok").unwrap();
    eventually(
        || (marker.exists() && ledger.list_pending_finalized().unwrap().is_empty()).then_some(()),
        "missing followup ACK",
    );
    assert_eq!(model.editions.load(Ordering::SeqCst), 2);
    assert_eq!(model.private.load(Ordering::SeqCst), 1);
    assert_eq!(model.answers.load(Ordering::SeqCst), 1);
    verify_workspaces(&shared, &alternate, original, foreground);
    assert_eq!(ledger.last_acked_seq().unwrap(), 0);
    drop((ledger, shared, alternate));
    host.close().unwrap();
    cleanup_tree(&storage);
    cleanup_tree(&root);
}

fn verify_workspaces(
    shared: &ServeShared,
    alternate: &ServeShared,
    original: Option<crate::session::id::SessionId>,
    foreground: Option<crate::session::id::SessionId>,
) {
    let other_app = alternate.app.lock().unwrap();
    assert_eq!(other_app.current_session_id(), foreground);
    assert!(
        other_app
            .list_sessions()
            .unwrap()
            .iter()
            .all(|s| s.turns == 0)
    );
    drop(other_app);
    let app = shared.app.lock().unwrap();
    assert_eq!(app.current_session_id(), original);
    let sessions = app.list_sessions().unwrap();
    assert_eq!(
        sessions
            .iter()
            .filter(|s| s.id.as_str().starts_with("briefing-"))
            .map(|s| s.turns)
            .collect::<Vec<_>>(),
        [1]
    );
    assert_eq!(
        sessions
            .iter()
            .filter(|s| !s.id.as_str().starts_with("briefing-"))
            .map(|s| s.turns as u64)
            .sum::<u64>(),
        5
    );
    drop(app);
}

fn dismiss_on_computer(shared: &Arc<ServeShared>, marker: &std::path::Path) {
    let id = eventually(
        || shared.pending.lock().unwrap().keys().next().cloned(),
        "no action pending",
    );
    assert_eq!(shared.subscriber_count(), 0);
    eventually(
        || marker.with_extension("seen").exists().then_some(()),
        "phone did not see pending action",
    );
    let (sub, replay, _) = shared.register_replay_subscriber();
    assert!(
        replay
            .try_iter()
            .any(|f| f.event == "approval.requested" && f.data.contains(&id))
    );
    let params = json!({"rpcId":id,"decision":"deny"});
    approver::respond(shared, params.as_object().unwrap()).unwrap();
    shared.remove_subscriber(sub);
}
