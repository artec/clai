use super::*;
use crate::plugins::services::UtilityFailure;
use crate::session::event::payloads;
use crate::session::key::ProjectKey;
use crate::session::persistence::JsonlCompression;
use crate::session::run_journal::NewSessionEvent;
use crate::session::use_cases::{SetTitleExpectation, TitleSource};

fn maybe_autotitle(
    titler: &dyn SessionTitler,
    sessions: &SessionService,
    job: &AutotitleJob,
    cancel: &CancelToken,
    subscribers: &Arc<Mutex<Vec<mpsc::Sender<ApplicationEvent>>>>,
    storage_root: &Path,
) {
    let lifetime = Arc::new(crate::plugin::lifecycle::Lifecycle::default());
    let producer = lifetime.producer_for(cancel).unwrap();
    super::maybe_autotitle(
        titler,
        sessions,
        job,
        cancel,
        subscribers,
        storage_root,
        &producer,
    );
}

struct RecordingTitler(Mutex<Vec<String>>);

impl SessionTitler for RecordingTitler {
    fn generate_title(
        &self,
        _: &ModelConfig,
        _: &ProviderCredentials,
        conversation: &str,
        _: &CancelToken,
    ) -> Result<crate::plugins::services::GeneratedTitle, UtilityFailure> {
        let mut calls = self.0.lock().unwrap();
        calls.push(conversation.into());
        Ok(crate::plugins::services::GeneratedTitle {
            summary: None,
            title: format!("topic {}", calls.len()),
            provider: "test".into(),
            model: "small".into(),
        })
    }
}

fn completed_turn(sessions: &SessionService, turn: u64, text: &str) {
    let journal = sessions.journal().unwrap();
    journal
        .append_atomic(&[
            NewSessionEvent::new("turn/start", payloads::turn_start(turn)),
            NewSessionEvent::new("user/message", payloads::user_message(text)).append(Vec::new()),
            NewSessionEvent::new(
                "turn/end",
                payloads::turn_end(turn, &crate::session::event::TurnEndReason::Completed),
            ),
        ])
        .unwrap();
    journal.flush().unwrap();
}

#[test]
fn utility_worker_updates_provider_titles_but_manual_rename_ends_model_calls() {
    let root = std::env::temp_dir().join(format!("clat-utility-worker-{}", uuid::Uuid::new_v4()));
    let sessions = SessionService::new(root.clone(), JsonlCompression::Zstd).unwrap();
    let project = ProjectKey::from_cwd("/tmp/utility-worker");
    let id = sessions.new_session(&project).unwrap().id;
    let config = ModelConfig::default();
    let job = AutotitleJob {
        summary_locale: None,
        session_id: id.clone(),
        credentials: ProviderCredentials::for_protocol(config.protocol),
        config,
    };
    let titler = RecordingTitler(Mutex::new(Vec::new()));
    let (tx, rx) = mpsc::channel();
    let subscribers = Arc::new(Mutex::new(vec![tx]));
    let cancel = CancelToken::new();
    let evidence =
        std::env::temp_dir().join(format!("clat-title-evidence-{}", uuid::Uuid::new_v4()));
    completed_turn(&sessions, 1, "original topic");
    maybe_autotitle(&titler, &sessions, &job, &cancel, &subscribers, &evidence);
    assert_eq!(sessions.title_state().0.as_deref(), Some("topic 1"));
    maybe_autotitle(&titler, &sessions, &job, &cancel, &subscribers, &evidence);
    assert_eq!(
        titler.0.lock().unwrap().len(),
        1,
        "duplicate notifications for the same turn must not call the model twice"
    );
    for turn in 2..=6 {
        completed_turn(&sessions, turn, "changed topic");
    }
    maybe_autotitle(&titler, &sessions, &job, &cancel, &subscribers, &evidence);
    assert_eq!(
        sessions.title_state().0.as_deref(),
        Some("topic 2"),
        "provider title must not stop continuous naming"
    );
    {
        let calls = titler.0.lock().unwrap();
        assert!(!calls[0].contains("[Previous title]"));
        assert!(calls[1].contains("[Title: user questions]"));
        assert!(calls[1].contains("[Previous title]\ntopic 1"));
        assert!(!calls[1].contains("assistant:"));
    }
    assert!(titler.0.lock().unwrap()[1].contains("changed topic"));
    assert_eq!(
        rx.try_iter().count(),
        2,
        "each committed update broadcasts once"
    );
    sessions
        .set_title(
            &id,
            SetTitleExpectation::Force,
            "my title",
            TitleSource::User,
        )
        .unwrap();
    for turn in 7..=11 {
        completed_turn(&sessions, turn, "another topic");
    }
    maybe_autotitle(&titler, &sessions, &job, &cancel, &subscribers, &evidence);
    assert_eq!(
        titler.0.lock().unwrap().len(),
        2,
        "manual title stops model calls, not only writes"
    );
    sessions.quiesce_active().unwrap();
    // 成功路径（含 CAS 正常拒绝）不写失败证据。
    assert!(!evidence.join("utility-log.jsonl").exists());
    drop(evidence);
    crate::test_support::cleanup_tree(&root);
}

/// TITLE-CUT-1（2026-10-18）：真实 SessionTitlePlugin 链（罐头模型 → 清洗 →
/// journal 落库）下，合规中文标题必须全值持久化并在全新 SessionService 的
/// resume 回放中原样读出；超限且无合规前缀（单个 64 字符 token）的输出不得
/// 覆盖既有标题，并留下有界 evidence。旧码 16 chars 截断在本测试两腿皆红。
#[test]
fn generated_titles_persist_whole_and_replay_whole_overflow_keeps_old_title() {
    use crate::model::{
        FinishReason, Model, ModelError, ModelEventSink, ModelFactory, ModelProtocol, ModelRequest,
        ModelResponse,
    };
    use crate::session::key::SessionKey;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct SequencedFactory(Arc<AtomicUsize>, Vec<String>);
    impl ModelFactory for SequencedFactory {
        fn protocol(&self) -> ModelProtocol {
            ModelProtocol::OpenAiCompatible
        }
        fn describe(&self, _credentials: &ProviderCredentials) -> crate::model::ProviderDescriptor {
            unimplemented!("not needed for title persistence tests")
        }
        fn build(
            &self,
            _config: &ModelConfig,
            _credentials: &ProviderCredentials,
        ) -> Result<Box<dyn Model>, ModelError> {
            Ok(Box::new(SequencedModel(
                Arc::clone(&self.0),
                self.1.clone(),
            )))
        }
    }
    struct SequencedModel(Arc<AtomicUsize>, Vec<String>);
    impl Model for SequencedModel {
        fn provider(&self) -> &str {
            "title-seq"
        }
        fn model_id(&self) -> &str {
            "title-seq"
        }
        fn stream(
            &mut self,
            _request: ModelRequest<'_>,
            _events: &mut dyn ModelEventSink,
        ) -> Result<ModelResponse, ModelError> {
            let index = self.0.fetch_add(1, Ordering::SeqCst);
            Ok(ModelResponse {
                text: self.1[index].clone(),
                tool_calls: Vec::new(),
                finish_reason: FinishReason::Completed,
                usage: None,
                provider_response_id: None,
                provider_state: Vec::new(),
                reasoning: None,
            })
        }
    }

    let root = std::env::temp_dir().join(format!("clat-titlecut-{}", uuid::Uuid::new_v4()));
    let evidence = std::env::temp_dir().join(format!("clat-titlecut-ev-{}", uuid::Uuid::new_v4()));
    // evidence 写入不建父目录（R1-F4：无处可写即丢行），测试侧先建目录。
    std::fs::create_dir_all(&evidence).expect("evidence dir");
    let sessions = SessionService::new(root.clone(), JsonlCompression::Zstd).unwrap();
    let project = ProjectKey::from_cwd("/tmp/titlecut");
    let id = sessions.new_session(&project).unwrap().id;
    let config = ModelConfig::default();
    let job = AutotitleJob {
        summary_locale: None,
        session_id: id.clone(),
        credentials: ProviderCredentials::for_protocol(config.protocol),
        config,
    };
    let (tx, rx) = mpsc::channel();
    let subscribers = Arc::new(Mutex::new(vec![tx]));
    let cancel = CancelToken::new();

    // 腿 1：合规中文标题（18 汉字 = 36 列 ≤ 48 列上限）全值落库并广播全值。
    let whole = "修复会话标题在十六字符处被截断的问题";
    let titler = crate::plugins::test_titler(SequencedFactory(
        Arc::new(AtomicUsize::new(0)),
        vec![whole.to_owned(), String::new()],
    ));
    completed_turn(&sessions, 1, "修复会话标题截断问题");
    maybe_autotitle(
        titler.as_ref(),
        &sessions,
        &job,
        &cancel,
        &subscribers,
        &evidence,
    );
    assert_eq!(
        sessions.title_state().0.as_deref(),
        Some(whole),
        "a compliant CJK title must be stored whole, not cut to 16 chars"
    );
    let mut broadcasts = rx.try_iter();
    assert!(matches!(
        broadcasts.next(),
        Some(ApplicationEvent::TitleUpdated { ref title }) if title == whole
    ));
    assert!(
        broadcasts.next().is_none(),
        "one committed update broadcasts once"
    );
    assert!(
        !evidence.join("utility-log.jsonl").exists(),
        "the success path writes no failure evidence"
    );

    // 回放读出：写者退役后用全新 SessionService 重开同一会话。
    sessions.quiesce_active().unwrap();
    let reopened = SessionService::new(root.clone(), JsonlCompression::Zstd).unwrap();
    let view = reopened
        .resume(&SessionKey {
            project: project.clone(),
            id: id.clone(),
        })
        .expect("resume");
    assert_eq!(
        view.title.as_deref(),
        Some(whole),
        "journal replay must reproduce the whole stored title"
    );

    // 腿 2：超限且不可断（单个 64 字符 token）→ 保留旧标题 + evidence。
    let overlong = "a".repeat(64);
    let titler = crate::plugins::test_titler(SequencedFactory(
        Arc::new(AtomicUsize::new(0)),
        vec![overlong.clone()],
    ));
    for turn in 2..=6 {
        completed_turn(&reopened, turn, "changed topic");
    }
    maybe_autotitle(
        titler.as_ref(),
        &reopened,
        &job,
        &cancel,
        &subscribers,
        &evidence,
    );
    assert_eq!(
        reopened.title_state().0.as_deref(),
        Some(whole),
        "an unbreakable over-limit model output must keep the previous title"
    );
    let log = std::fs::read_to_string(evidence.join("utility-log.jsonl"))
        .expect("rejection leaves a bounded evidence line");
    assert!(log.contains("session-title"), "evidence names the utility");
    assert!(
        log.contains("sanitize"),
        "evidence records the sanitize rejection"
    );
    assert!(
        !log.contains(&overlong),
        "evidence must not echo untrusted model output"
    );

    reopened.quiesce_active().unwrap();
    crate::test_support::cleanup_tree(&root);
    crate::test_support::cleanup_tree(&evidence);
}

#[test]
fn disabled_naming_never_reserves_budget_or_calls_the_provider() {
    struct DisabledTitler;
    impl SessionTitler for DisabledTitler {
        fn enabled(&self) -> bool {
            false
        }

        fn generate_title(
            &self,
            _: &ModelConfig,
            _: &ProviderCredentials,
            _: &str,
            _: &CancelToken,
        ) -> Result<crate::plugins::services::GeneratedTitle, UtilityFailure> {
            panic!("disabled naming must stop before provider I/O")
        }
    }

    let root = std::env::temp_dir().join(format!("clat-utility-disabled-{}", uuid::Uuid::new_v4()));
    let sessions = SessionService::new(root.clone(), JsonlCompression::Zstd).unwrap();
    let project = ProjectKey::from_cwd("/tmp/utility-disabled");
    let id = sessions.new_session(&project).unwrap().id;
    completed_turn(&sessions, 1, "no automatic naming");
    let config = ModelConfig::default();
    let job = AutotitleJob {
        summary_locale: None,
        session_id: id.clone(),
        credentials: ProviderCredentials::for_protocol(config.protocol),
        config,
    };
    maybe_autotitle(
        &DisabledTitler,
        &sessions,
        &job,
        &CancelToken::new(),
        &Arc::new(Mutex::new(Vec::new())),
        &std::env::temp_dir(),
    );
    let budget = root
        .join(project.bucket)
        .join(crate::session::path_layout::encode_segment(id.as_str()))
        .join("clat-utility-budget.json");
    assert!(
        !budget.exists(),
        "disabled naming must not consume an attempt"
    );
    sessions.quiesce_active().unwrap();
    crate::test_support::cleanup_tree(&root);
}

#[test]
fn cancelled_title_result_cannot_commit_or_notify() {
    struct Cancelled;
    impl SessionTitler for Cancelled {
        fn generate_title(
            &self,
            _: &ModelConfig,
            _: &ProviderCredentials,
            _: &str,
            cancel: &CancelToken,
        ) -> Result<crate::plugins::services::GeneratedTitle, UtilityFailure> {
            cancel.cancel();
            Ok(crate::plugins::services::GeneratedTitle {
                summary: None,
                title: "late result".into(),
                provider: "test".into(),
                model: "test".into(),
            })
        }
    }
    let (root, _) = crate::test_support::roots("phase5-title-cancel");
    std::fs::create_dir_all(&root).unwrap();
    let sessions = SessionService::new(root.clone(), JsonlCompression::Zstd).unwrap();
    let id = sessions
        .new_session(&ProjectKey::from_cwd("/tmp/phase5-title"))
        .unwrap()
        .id;
    completed_turn(&sessions, 1, "new topic");
    let before = sessions.title_state();
    let (tx, rx) = mpsc::channel();
    let job = AutotitleJob {
        summary_locale: None,
        session_id: id,
        config: ModelConfig::default(),
        credentials: ProviderCredentials::for_protocol(ModelConfig::default().protocol),
    };
    maybe_autotitle(
        &Cancelled,
        &sessions,
        &job,
        &CancelToken::new(),
        &Arc::new(Mutex::new(vec![tx])),
        &root,
    );
    assert_eq!(sessions.title_state(), before);
    assert!(rx.try_recv().is_err());
    assert!(!root.join("utility-log.jsonl").exists());
    sessions.quiesce_active().unwrap();
    crate::test_support::cleanup_tree(&root);
}

#[test]
fn phase5_title_timeout_retains_lease_and_suppresses_late_commit() {
    struct Blocked {
        entered: mpsc::SyncSender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }
    impl SessionTitler for Blocked {
        fn generate_title(
            &self,
            _: &ModelConfig,
            _: &ProviderCredentials,
            _: &str,
            _: &CancelToken,
        ) -> Result<crate::plugins::services::GeneratedTitle, UtilityFailure> {
            self.entered.send(()).unwrap();
            self.release
                .lock()
                .unwrap()
                .recv_timeout(crate::test_support::HANG)
                .unwrap();
            Ok(crate::plugins::services::GeneratedTitle {
                summary: None,
                title: "late".into(),
                provider: "test".into(),
                model: "test".into(),
            })
        }
    }
    struct UnusedUtility;
    impl crate::plugins::services::UtilityModel for UnusedUtility {
        fn enabled(&self, _: crate::plugins::services::UtilityTask) -> bool {
            true
        }
        fn generate(
            &self,
            _: crate::plugins::services::UtilityTask,
            _: &ModelConfig,
            _: &ProviderCredentials,
            _: &str,
            _: &CancelToken,
        ) -> Result<crate::plugins::services::UtilityOutput, UtilityFailure> {
            panic!("title fake owns model call")
        }
    }
    let (root, _) = crate::test_support::roots("phase5-title-timeout");
    std::fs::create_dir_all(&root).unwrap();
    let lease = Arc::new(Mutex::new(
        crate::session::root_lease::acquire(&root).unwrap(),
    ));
    let sessions =
        Arc::new(SessionService::new(root.join("sessions"), JsonlCompression::Zstd).unwrap());
    let id = sessions
        .new_session(&ProjectKey::from_cwd("/tmp/title-timeout"))
        .unwrap()
        .id;
    completed_turn(&sessions, 1, "original title");
    let before = sessions.title_state();
    let (entered, rx) = mpsc::sync_channel(1);
    let (tx, release) = mpsc::channel();
    let (notice, notices) = mpsc::channel();
    let utility = Arc::new(crate::plugins::UtilityRuntime::new(
        Arc::new(UnusedUtility),
        Some(lease.clone()),
    ));
    let mut worker = TitleWorker::spawn(
        Arc::new(Blocked {
            entered,
            release: Mutex::new(release),
        }),
        sessions.clone(),
        Arc::new(Mutex::new(vec![notice])),
        root.clone(),
        utility.clone(),
    )
    .unwrap();
    worker
        .sender
        .send(AutotitleJob {
            summary_locale: None,
            session_id: id,
            config: ModelConfig::default(),
            credentials: ProviderCredentials::for_protocol(ModelConfig::default().protocol),
        })
        .unwrap();
    rx.recv_timeout(crate::test_support::HANG).unwrap();
    utility.revoke();
    drop(lease);
    assert!(worker.shutdown().is_err());
    let probe = root.clone();
    assert!(
        std::thread::spawn(move || crate::session::root_lease::try_acquire(&probe)
            .unwrap()
            .is_none())
        .join()
        .unwrap()
    );
    tx.send(()).unwrap();
    worker.shutdown().unwrap();
    assert_eq!(sessions.title_state(), before);
    assert!(notices.try_recv().is_err());
    assert!(!root.join("utility-log.jsonl").exists());
    assert!(!utility.active());
    sessions.quiesce_active().unwrap();
    crate::test_support::cleanup_tree(&root);
}

#[test]
fn conversation_summary_refreshes_with_a_manual_title_and_reopens_with_its_session() {
    use crate::i18n::Locale;
    use crate::session::key::SessionKey;
    use crate::test_support::cleanup_tree;

    struct Summarizer(Mutex<Vec<(Locale, bool)>>);
    impl SessionTitler for Summarizer {
        fn summary_enabled(&self) -> bool {
            true
        }
        fn generate_title(
            &self,
            _: &ModelConfig,
            _: &ProviderCredentials,
            _: &str,
            _: &CancelToken,
        ) -> Result<crate::plugins::services::GeneratedTitle, UtilityFailure> {
            panic!("summary and title should use one shared request")
        }
        fn generate_with_summary(
            &self,
            _: &ModelConfig,
            _: &ProviderCredentials,
            _: &str,
            locale: Locale,
            include_title: bool,
            _: &CancelToken,
        ) -> Result<crate::plugins::services::GeneratedTitle, UtilityFailure> {
            let mut calls = self.0.lock().unwrap();
            calls.push((locale, include_title));
            Ok(crate::plugins::services::GeneratedTitle {
                title: "Generated topic".into(),
                summary: Some(
                    match locale {
                        Locale::Traditional => "實作及測試已完成。",
                        _ => "已有初步进展。",
                    }
                    .into(),
                ),
                provider: "test".into(),
                model: "small".into(),
            })
        }
    }

    let root = std::env::temp_dir().join(format!("clat-session-summary-{}", uuid::Uuid::new_v4()));
    let sessions = SessionService::new(root.clone(), JsonlCompression::Zstd).unwrap();
    let project = ProjectKey::from_cwd("/tmp/session-summary");
    let id = sessions.new_session(&project).unwrap().id;
    let config = ModelConfig::default();
    let mut job = AutotitleJob {
        summary_locale: Some(Locale::Simplified),
        session_id: id.clone(),
        credentials: ProviderCredentials::for_protocol(config.protocol),
        config,
    };
    let titler = Summarizer(Mutex::new(Vec::new()));
    let (tx, rx) = mpsc::channel();
    let subscribers = Arc::new(Mutex::new(vec![tx]));
    let cancel = CancelToken::new();
    let run_auxiliary = |sessions: &SessionService, job: &AutotitleJob| {
        maybe_autotitle(&titler, sessions, job, &cancel, &subscribers, &root);
    };

    completed_turn(&sessions, 1, "Implement and test");
    run_auxiliary(&sessions, &job);
    assert_eq!(sessions.title_state().0.as_deref(), Some("Generated topic"));
    assert_eq!(
        sessions.conversation_summary().unwrap().unwrap().text,
        "已有初步进展。"
    );
    assert_eq!(
        rx.try_iter()
            .filter(|event| matches!(event,
                ApplicationEvent::ConversationSummaryUpdated {session_id} if *session_id == id
            ))
            .count(),
        1
    );
    assert!(
        sessions
            .set_title(
                &id,
                SetTitleExpectation::Force,
                "My title",
                TitleSource::User
            )
            .unwrap()
    );

    completed_turn(&sessions, 2, "Tests passed");
    job.summary_locale = Some(Locale::Traditional);
    run_auxiliary(&sessions, &job);
    run_auxiliary(&sessions, &job);
    assert_eq!(
        *titler.0.lock().unwrap(),
        [(Locale::Simplified, true), (Locale::Traditional, false)]
    );
    let latest = sessions.conversation_summary().unwrap().unwrap();
    assert_eq!(latest.text, "實作及測試已完成。");
    assert_eq!(latest.locale, Locale::Traditional);
    assert_eq!(sessions.title_state().0.as_deref(), Some("My title"));

    sessions.quiesce_active().unwrap();
    drop(sessions);
    let reopened = SessionService::new(root.clone(), JsonlCompression::Zstd).unwrap();
    reopened.new_session(&project).unwrap();
    assert!(reopened.conversation_summary().unwrap().is_none());
    reopened.resume(&SessionKey { project, id }).unwrap();
    assert_eq!(reopened.conversation_summary().unwrap(), Some(latest));
    assert_eq!(reopened.title_state().0.as_deref(), Some("My title"));
    reopened.quiesce_active().unwrap();
    cleanup_tree(&root);
}
