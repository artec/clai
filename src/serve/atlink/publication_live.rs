//! Loopback pair for ailiao-hub's opt-in PostgreSQL fixture. No real account.
use super::*;
use crate::serve::{atlink::link, protocol};

fn eventually<T>(mut read: impl FnMut() -> Option<T>, label: &str) -> T {
    let until = Instant::now() + Duration::from_secs(35);
    loop {
        if let Some(value) = read() {
            return value;
        }
        assert!(Instant::now() < until, "{label}");
        thread::sleep(Duration::from_millis(80));
    }
}
fn prepare_rule(shared: &Arc<ServeShared>, root: &std::path::Path, prompt: &str) -> Value {
    let (tx, _rx) = mpsc::channel();
    let mut backend = ClatAtlinkBackend::new(
        shared.clone(),
        RemoteLocale::fixed(LocaleContext::new(Locale::Simplified)),
        tx,
    );
    let created = backend
        .create_session(json!({"cwd":root.to_string_lossy(),"_meta":{atlink_core::wire::META_FORCE_NEW_SESSION:true}}))
        .unwrap();
    let session = &created["sessionId"];
    backend.run_prompt(json!({"sessionId":session,"deliveryId":format!("initial-{}",uuid::Uuid::new_v4()),"prompt":[{"type":"text","text":"seed"}]}),&mut |_|{},&mut |_|Ok("reject_once".into())).unwrap();
    let session = shared
        .app
        .lock()
        .unwrap()
        .current_session_id()
        .unwrap()
        .to_string();
    let rpc = |method: &str, p: Value| {
        protocol::dispatch(method, &p, shared)
            .map_err(|e| e.message)
            .unwrap()
    };
    let r = rpc(
        "schedule.create",
        json!({"title":"今天的简报","session":session,"instruction":prompt,
        "trigger":{"kind":"time","rule":{"kind":"interval","every_ms":86400000,"anchor_ms":crate::scheduler::now_ms()+3600000}},
        "model_profile":null,"budget":{"max_runs":30,"max_tokens":3000000,"max_seconds":900,
        "run_tokens":100000,"run_seconds":30,"max_paid_web_calls":0,"run_paid_web_calls":0}}),
    );
    let r = &r["rule"];
    let mut p = json!({"id":r["id"],"revision":r["revision"]});
    let review = rpc("schedule.review", p.clone());
    p["nonce"] = review["review"]["nonce"].clone();
    p["digest"] = review["review"]["digest"].clone();
    rpc("schedule.confirm", p)["rule"].clone()
}

#[test]
#[ignore = "paired with ailiao-hub isolated loopback fixture"]
fn publication_live_hub() {
    let url = loopback_url();
    let counter = Arc::new(crate::test_support::CountedTurn {
        user_text: "write summary",
        approval_text: Some("这期有什么值得留意？"),
        ..Default::default()
    });
    let (storage, root, shared) = build_test_shared(
        "atlink-live-publication",
        TestBehavior::Scripted(counter.clone()),
    );
    let dir = shared.app.lock().unwrap().atlink_state_dir();
    let identity = bind_fixture(&dir, &url);
    let faults = std::env::var_os("CLAT_TEST_ACTIVITY_FAULTS").is_some();
    let dropped = faults.then(|| lose_first_receipt(&dir));
    let rule = prepare_rule(&shared, &root, "write summary");
    let locale = RemoteLocale::fixed(LocaleContext::new(Locale::Simplified));
    link::start_with_options(&shared, locale, true).unwrap();
    shared.spawn_automatic();
    let event = publish_once(&shared, &rule, &identity.agent_id, true);
    let ledger = atlink_client::LocalLedger::open(&dir, &identity.ledger_id).unwrap();
    let result = acknowledged(&ledger, &identity, &rule, &event);
    if let Some(db) = dropped {
        let saved: String = db
            .query_row("SELECT receipt FROM lost_receipt", [], |row| row.get(0))
            .unwrap();
        assert_eq!(serde_json::to_string(&result).unwrap(), saved);
    } else {
        let finish = std::path::PathBuf::from(std::env::var_os("CLAT_TEST_FINISH").unwrap());
        verify_pending_control(&shared, &finish);
        eventually(
            || {
                (finish.exists() && ledger.list_pending_finalized().unwrap().is_empty())
                    .then_some(())
            },
            "missing followup acknowledgement",
        );
        verify_isolation(&shared);
    }
    assert_eq!(counter.calls.load(Ordering::SeqCst), 1);
    assert_eq!(ledger.last_acked_seq().unwrap(), 0);
    assert_eq!(shared.subscriber_count(), 0);
    drop(ledger);
    shared.shutdown_flag().store(true, Ordering::Release);
    shared.drain_workers();
    drop(shared);
    cleanup_tree(&storage);
    cleanup_tree(&root);
}

fn publish_once(shared: &Arc<ServeShared>, rule: &Value, agent: &str, with_body: bool) -> String {
    let mode = if with_body {
        "with_body"
    } else {
        "status_only"
    };
    let mut p = json!({"id":rule["id"],"mode":mode,"allow_followup":with_body});
    let preview = eventually(
        || {
            if !link::online(shared) {
                return None;
            }
            Some(
                protocol::dispatch("schedule.publication_target", &p, shared)
                    .map_err(|e| e.message)
                    .unwrap(),
            )
        },
        "no verified recipient",
    );
    assert_eq!(preview["recipient"]["agentId"], agent);
    p["confirmation"] = preview["confirmation"].clone();
    let rpc = |m: &str, v: Value| {
        protocol::dispatch(m, &v, shared)
            .map_err(|e| e.message)
            .unwrap()
    };
    rpc("schedule.publish", p);
    run_period(shared, rule)
}

fn run_period(shared: &Arc<ServeShared>, rule: &Value) -> String {
    let d = protocol::dispatch(
        "schedule.run_now",
        &json!({"id":rule["id"],"revision":rule["revision"],"request_id":uuid::Uuid::new_v4().to_string()}),
        shared,
    ).map_err(|e|e.message).unwrap();
    let event = d["delivery"]["id"].as_str().unwrap();
    event.to_owned()
}

fn verify_isolation(shared: &Arc<ServeShared>) {
    let app = shared.app.lock().unwrap();
    let sessions = app.list_sessions().unwrap();
    let (private, ordinary): (Vec<_>, Vec<_>) = sessions
        .iter()
        .partition(|s| s.id.as_str().starts_with("briefing-"));
    assert_eq!(private.len(), 1);
    assert_eq!(private[0].turns, 2);
    let selected = app.current_session_id().unwrap();
    assert_eq!(ordinary.iter().find(|s| s.id == selected).unwrap().turns, 2);
}

// Restore exactly the pre-ACK queue row once. This forces the transport to
// resend the same bytes, while preserving the first ACK outside the queue.
fn lose_first_receipt(dir: &std::path::Path) -> rusqlite::Connection {
    let db = rusqlite::Connection::open(dir.join(atlink_client::LEDGER_FILE_NAME)).unwrap();
    db.execute_batch("CREATE TABLE lost_receipt(receipt TEXT NOT NULL);
        CREATE TRIGGER lose_one AFTER UPDATE OF outcome ON activity_queue
        WHEN OLD.method='_cn.at/activity/publish' AND NEW.outcome IS NOT NULL
         AND json_extract(NEW.outcome,'$.Accepted.receiptId') IS NOT NULL
         AND NOT EXISTS (SELECT 1 FROM lost_receipt)
        BEGIN
         INSERT INTO lost_receipt VALUES(NEW.outcome);
         UPDATE activity_queue SET payload=OLD.payload,outcome=NULL WHERE owner=OLD.owner AND item=OLD.item;
        END;").unwrap();
    db
}

fn verify_pending_control(shared: &Arc<ServeShared>, finish: &std::path::Path) {
    // No user is present during publication. Open the local workbench only
    // for the question, or its normal disconnect policy immediately denies.
    assert_eq!(shared.subscriber_count(), 0);
    let (id, _events, _) = shared.register_replay_subscriber();
    std::fs::write(finish.with_extension("ready"), b"open").unwrap();
    let rpc = eventually(
        || shared.pending.lock().unwrap().keys().next().cloned(),
        "no pending approval during the first question",
    );
    std::fs::write(finish.with_extension("pending"), b"waiting").unwrap();
    eventually(
        || finish.with_extension("listed").exists().then_some(()),
        "schedule list stalled behind approval",
    );
    let params = json!({"rpcId":rpc,"decision":"deny"});
    approver::respond(shared, params.as_object().unwrap()).unwrap();
    shared.remove_subscriber(id);
}

fn loopback_url() -> String {
    let url = std::env::var("CLAT_TEST_HUB").unwrap();
    let addr = url
        .strip_prefix("http://")
        .unwrap()
        .parse::<std::net::SocketAddr>()
        .unwrap();
    assert!(addr.ip().is_loopback());
    url
}

fn bind_fixture(dir: &std::path::Path, url: &str) -> atlink_client::BoundIdentity {
    let mut identity = seed_bound_identity(dir, url);
    identity.agent_id = std::env::var("CLAT_TEST_AGENT").unwrap();
    identity.agent_token = Some(atlink_core::RedactedSecret::new(
        std::env::var("CLAT_TEST_TOKEN").unwrap(),
    ));
    identity.save_to_dir(dir).unwrap();
    identity
}

fn acknowledged(
    ledger: &atlink_client::LocalLedger,
    identity: &atlink_client::BoundIdentity,
    rule: &Value,
    event: &str,
) -> atlink_client::storage::activity::ActivityOutcome {
    let target = ledger.activity_target(identity).unwrap();
    let result = eventually(
        || {
            let (state, _) = ledger
                .publication_outcome(&target, rule["id"].as_str().unwrap(), 1, event)
                .unwrap()?;
            (!matches!(
                state,
                atlink_client::storage::activity::ActivityOutcome::Pending
            ))
            .then_some(state)
        },
        "no terminal activity receipt",
    );
    assert!(
        matches!(
            result,
            atlink_client::storage::activity::ActivityOutcome::Accepted(_)
        ),
        "{result:?}"
    );
    result
}

#[path = "periods_live.rs"]
mod periods;

#[path = "away_live.rs"]
mod away;

#[path = "memory_live.rs"]
mod memory;

#[test]
#[ignore = "paired with ailiao-hub isolated loopback fixture"]
fn history_live_hub() {
    let marker = PathBuf::from(std::env::var_os("CLAT_TEST_FINISH").unwrap());
    let (storage, root, shared) = build_test_shared("history-live", TestBehavior::Success);
    let dir = shared.app.lock().unwrap().atlink_state_dir();
    bind_fixture(&dir, &loopback_url());
    // 不手动开通，验证普通绑定即可按需读取。
    assert!(
        shared
            .app
            .lock()
            .unwrap()
            .atlink_policy()
            .unwrap()
            .remote_history_enabled
    );
    for q in ["first desktop question", "second desktop question"] {
        protocol::dispatch("prompt.send", &json!({"text":q}), &shared).unwrap();
        eventually(
            || (!shared.has_running_work()).then_some(()),
            "desktop run completion",
        );
    }
    let locale = RemoteLocale::fixed(LocaleContext::new(Locale::Simplified));
    link::start_with_options(&shared, locale, true).unwrap();
    eventually(
        || marker.with_extension("revoke").exists().then_some(()),
        "history read",
    );
    {
        let app = shared.app.lock().unwrap();
        let mut policy = app.atlink_policy().unwrap();
        policy.remote_history_enabled = false;
        app.set_atlink_policy(policy).unwrap();
    }
    std::fs::write(marker.with_extension("revoked"), b"ok").unwrap();
    eventually(
        || marker.with_extension("done").exists().then_some(()),
        "history denial",
    );
    link::stop(&shared);
    shared.shutdown_flag().store(true, Ordering::Release);
    shared.drain_workers();
    drop(shared);
    cleanup_tree(&storage);
    cleanup_tree(&root);
}
