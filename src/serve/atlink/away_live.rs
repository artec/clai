//! Real WS controls and real tool execution, with a deterministic local model.
use super::*;
use crate::model::{
    ContentPart, FinishReason, ModelError, ModelEvent, ModelEventSink, ModelRequest, ModelResponse,
};
use crate::test_support::{TestModelScript, response};
use crate::{ModelItem, ToolCall};

struct WriteReport;

impl TestModelScript for WriteReport {
    fn stream(
        &self,
        request: ModelRequest<'_>,
        events: &mut dyn ModelEventSink,
    ) -> Result<ModelResponse, ModelError> {
        let text = request
            .items
            .iter()
            .rev()
            .find_map(|item| match item {
                ModelItem::User { content } => content.iter().find_map(|part| match part {
                    ContentPart::Text(s) => Some(s.as_str()),
                    _ => None,
                }),
                _ => None,
            })
            .unwrap_or("");
        let fresh = !request
            .items
            .iter()
            .rev()
            .take_while(|item| !matches!(item, ModelItem::User { .. }))
            .any(|item| matches!(item, ModelItem::ToolResult(_)));
        if fresh
            && matches!(text, "active" | "queued" | "expired" | "offline" | "read")
            && request.tools.iter().any(|t| t.name == "write_file")
        {
            let call = ToolCall {
                id: format!("call-{text}"),
                name: "write_file".into(),
                arguments: json!({"path":format!("reports/{text}.md"),"content":"created by the test"}),
            };
            events.emit(ModelEvent::ToolCallCompleted { call: call.clone() });
            events.emit(ModelEvent::ResponseCompleted {
                finish_reason: FinishReason::ToolCalls,
            });
            let mut output = response("", FinishReason::ToolCalls);
            output.tool_calls.push(call);
            return Ok(output);
        }
        events.emit(ModelEvent::TextDelta {
            delta: "done".into(),
        });
        events.emit(ModelEvent::ResponseCompleted {
            finish_reason: FinishReason::Completed,
        });
        Ok(response("done", FinishReason::Completed))
    }
}

fn run(
    backend: &mut ClatAtlinkBackend,
    session: &str,
    name: &str,
    marker: &std::path::Path,
) -> usize {
    let mut asked = 0;
    backend
        .run_prompt(
            json!({"sessionId":session,"deliveryId":format!("away-{name}"),
            "prompt":[{"type":"text","text":name}]}),
            &mut |event| {
                if name == "queued" && matches!(event, TurnStreamEvent::Heartbeat) {
                    std::fs::write(marker.with_extension("queued"), b"waiting").unwrap();
                }
            },
            &mut |_| {
                asked += 1;
                Ok("reject_once".into())
            },
        )
        .unwrap();
    asked
}

fn wait_for(marker: &std::path::Path, stage: &str) {
    eventually(
        || marker.with_extension(stage).exists().then_some(()),
        stage,
    );
}

#[test]
#[ignore = "paired with ailiao-hub isolated loopback fixture"]
fn away_live_hub() {
    let marker = PathBuf::from(std::env::var_os("CLAT_TEST_FINISH").unwrap());
    let (storage, root, shared) =
        build_test_shared("away-live", TestBehavior::Scripted(Arc::new(WriteReport)));
    let dir = shared.app.lock().unwrap().atlink_state_dir();
    bind_fixture(&dir, &loopback_url());
    let (tx, _rx) = mpsc::channel();
    let locale = RemoteLocale::fixed(LocaleContext::new(Locale::Simplified));
    let mut backend = ClatAtlinkBackend::new(shared.clone(), locale.clone(), tx);
    let session = backend
        .create_session(json!({"cwd":root.to_string_lossy()}))
        .unwrap();
    let id = session["sessionId"].as_str().unwrap();
    link::start_with_options(&shared, locale, true).unwrap();
    wait_for(&marker, "active");
    assert_eq!(run(&mut backend, id, "active", &marker), 0);
    assert_eq!(
        std::fs::read_to_string(root.join("reports/active.md")).unwrap(),
        "created by the test"
    );
    assert!(shared.try_claim_run("test-hold", crate::serve::state::now_ms()));
    thread::scope(|scope| {
        let pending = scope.spawn(|| run(&mut backend, id, "queued", &marker));
        wait_for(&marker, "strict");
        shared.release_run_claim();
        assert_eq!(pending.join().unwrap(), 1);
    });
    assert!(!root.join("reports/queued.md").exists());
    std::fs::write(marker.with_extension("checked"), b"ok").unwrap();
    wait_for(&marker, "read");
    assert_eq!(run(&mut backend, id, "read", &marker), 0);
    assert!(!root.join("reports/read.md").exists());
    shared.atlink_away.expire_for_test();
    assert_eq!(run(&mut backend, id, "expired", &marker), 1);
    assert!(!root.join("reports/expired.md").exists());
    std::fs::write(marker.with_extension("expired"), b"ok").unwrap();
    wait_for(&marker, "again");
    link::stop(&shared);
    assert_eq!(run(&mut backend, id, "offline", &marker), 1);
    assert!(!root.join("reports/offline.md").exists());
    shared.shutdown_flag().store(true, Ordering::Release);
    shared.drain_workers();
    drop(backend);
    drop(shared);
    cleanup_tree(&storage);
    cleanup_tree(&root);
}

struct FileProbe;

impl TestModelScript for FileProbe {
    fn stream(
        &self,
        request: ModelRequest<'_>,
        events: &mut dyn ModelEventSink,
    ) -> Result<ModelResponse, ModelError> {
        let found = request.items.iter().any(|item| {
            let ModelItem::User { content } = item else {
                return false;
            };
            content
                .iter()
                .any(|p| matches!(p, ContentPart::Text(t) if t.contains("only-in-upload-7e4d")))
        });
        let text = if found {
            "Verified attachment 7e4d"
        } else {
            "No bytes received"
        };
        events.emit(ModelEvent::TextDelta { delta: text.into() });
        events.emit(ModelEvent::ResponseCompleted {
            finish_reason: FinishReason::Completed,
        });
        Ok(response(text, FinishReason::Completed))
    }
}

#[test]
#[ignore = "requires isolated Hub fixture"]
fn attachment_live_hub() {
    let marker = PathBuf::from(std::env::var_os("CLAT_TEST_FINISH").unwrap());
    let (storage, root, shared) =
        build_test_shared("file-live", TestBehavior::Scripted(Arc::new(FileProbe)));
    let dir = shared.app.lock().unwrap().atlink_state_dir();
    bind_fixture(&dir, &loopback_url());
    let locale = RemoteLocale::fixed(LocaleContext::new(Locale::Simplified));
    link::start_with_options(&shared, locale, true).unwrap();
    wait_for(&marker, "done");
    link::stop(&shared);
    shared.shutdown_flag().store(true, Ordering::Release);
    shared.drain_workers();
    drop(shared);
    cleanup_tree(&storage);
    cleanup_tree(&root);
}
