//! Host scheduling pump. Model execution remains in RunExecutionEngine.
use super::state::{ServeShared, SseFrame};
use crate::application::{ApplicationRunResult, AutomaticRequest};
use crate::scheduler::Claim;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};
struct Running {
    claim: Claim,
    handle: crate::RunHandle,
    completion: mpsc::Receiver<ApplicationRunResult>,
    meter: Arc<AtomicU64>,
    web: Arc<crate::web_tools::PaidCallBudget>,
    started: Instant,
}
impl ServeShared {
    pub(super) fn spawn_automatic(self: &Arc<Self>) {
        if !self
            .app
            .lock()
            .expect("application lock")
            .builtin_available("builtin.scheduler")
        {
            return;
        }
        #[cfg(test)]
        crate::test_support::execution_observation::record("scheduler.worker");
        let weak = Arc::downgrade(self);
        let worker = std::thread::Builder::new()
            .name("clat-host-scheduler".into())
            .spawn(move || {
                let mut running = None;
                let mut last_error = String::new();
                let mut next_sync = Instant::now();
                let mut last_sync_error = String::new();
                loop {
                    let Some(shared) = weak.upgrade() else {
                        return;
                    };
                    if shared.is_shutting_down() {
                        return;
                    }
                    let result = tick(&shared, &mut running);
                    if let Err(error) = result {
                        if last_error != error.to_string() {
                            shared.automatic_notice("error", None, Some(error.presentation()));
                            last_error = error.to_string();
                        }
                    } else {
                        last_error.clear();
                    }
                    if Instant::now() >= next_sync {
                        match super::schedules::sync_publications(&shared) {
                            Err(e) if last_sync_error != e.to_string() => {
                                last_sync_error = e.to_string();
                                shared.automatic_notice("error", None, Some(e.presentation()));
                            }
                            Ok(()) => last_sync_error.clear(),
                            _ => {}
                        }
                        next_sync = Instant::now() + Duration::from_secs(3);
                    }
                    drop(shared);
                    std::thread::park_timeout(Duration::from_millis(500));
                }
            })
            .expect("spawn Host scheduler");
        self.register_worker(worker);
    }
    pub(super) fn is_automatic_run(&self) -> bool {
        self.inner
            .lock()
            .expect("serve inner lock")
            .active_run
            .as_ref()
            .is_some_and(|r| r.automatic)
    }
    pub(super) fn publication_action(
        &self,
        id: &str,
        resolution: Option<atlink_core::wire::ext::ActionResolution>,
    ) {
        let delivery = self
            .inner
            .lock()
            .expect("serve inner lock")
            .active_run
            .as_ref()
            .filter(|r| r.automatic)
            .and_then(|r| r.rpc_id.strip_prefix("auto-"))
            .map(str::to_owned);
        let Some(delivery) = delivery else { return };
        let result = self
            .app
            .lock()
            .expect("application lock")
            .publication_action(&delivery, id, resolution);
        if let Err(e) = result {
            self.automatic_notice("error", None, Some(e.presentation()))
        }
    }
    pub(super) fn scope_interaction(&self, mut ctl: serde_json::Value) -> serde_json::Value {
        if let Some(run) = self
            .inner
            .lock()
            .expect("serve inner lock")
            .active_run
            .as_ref()
            .filter(|r| r.automatic)
        {
            ctl["automatic_session_id"] = serde_json::json!(run.session_id);
        }
        ctl
    }
    pub(super) fn automatic_notice(
        &self,
        phase: &str,
        session: Option<&str>,
        message: Option<crate::i18n::UiMessage>,
    ) {
        self.broadcast(SseFrame { event: "notice", data: super::shapes::ctl_data(&serde_json::json!({
            "kind":"background_run", "payload":{"phase":phase,"session_id":session,"presentation":message}
        })) });
    }
}
fn tick(
    shared: &Arc<ServeShared>,
    running: &mut Option<Running>,
) -> Result<(), crate::ApplicationError> {
    if let Some(active) = running {
        match active.completion.try_recv() {
            Ok(result) => {
                let active = running.take().unwrap();
                return finish(shared, active, result);
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                let active = running.take().unwrap();
                return finish(
                    shared,
                    active,
                    Err(crate::ApplicationRunFailure {
                        receipt: None,
                        hint: None,
                        error: "automatic Run worker exited without a result".into(),
                        turns: 0,
                        usage: Default::default(),
                    }),
                );
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
        let reason = if !shared.pending.lock().expect("approvals").is_empty() {
            Some("approval_pending")
        } else if !shared.questions.0.lock().expect("questions").is_empty() {
            Some("question_pending")
        } else {
            None
        };
        let app = shared.app.lock().expect("application lock");
        if let Some(reason) = reason {
            app.block_automatic(&active.claim.rule.id, reason)?;
        }
        return Ok(());
    }
    let Ok(_mutation) = shared.rpc_mutations.try_lock() else {
        return Ok(());
    };
    if shared
        .inner
        .lock()
        .expect("serve inner lock")
        .active_run
        .is_some()
    {
        return Ok(());
    }
    *running = start(shared)?;
    Ok(())
}
fn start(shared: &Arc<ServeShared>) -> Result<Option<Running>, crate::ApplicationError> {
    let scrub = settlement_scrubber(shared);
    let mut app = shared.app.lock().expect("application lock");
    app.recover_automatic_with(scrub.as_ref())?;
    let Some(claim) = app.automatic_candidate(super::state::now_ms())? else {
        return Ok(None);
    };
    // rpc_mutations excludes human admission/takeover while the Application
    // reconciles and reserves real work. Empty/future-only polls have no Run.
    let rpc = format!("auto-{}", claim.delivery.id);
    if !shared.try_claim_run(&rpc, super::state::now_ms()) {
        return Ok(None); // The durable reservation remains pending, not replayed.
    }
    {
        let mut inner = shared.inner.lock().expect("serve inner lock");
        if let Some(run) = &mut inner.active_run {
            run.automatic = true;
            run.session_id = Some(claim.rule.scope.session.clone());
        }
    }
    let (completion, receive) = mpsc::channel();
    let meter = Arc::new(AtomicU64::new(u64::MAX));
    let web = Arc::new(crate::web_tools::PaidCallBudget::new(
        claim.rule.spec.budget.run_paid_web_calls,
    ));
    let started = Instant::now();
    let result = app.start_automatic(
        &claim,
        AutomaticRequest {
            approver: Arc::new(super::approver::ServeApprover::new(shared.clone())),
            asker: Some(Arc::new(super::questions::ServeAsker::new(shared))),
            events: Box::new(ScopedSink {
                shared: shared.clone(),
                session: claim.rule.scope.session.clone(),
            }),
            completion,
            meter: meter.clone(),
            web_budget: web.clone(),
        },
    );
    match result {
        Ok(handle) => {
            shared.automatic_notice("started", Some(&claim.rule.scope.session), None);
            Ok(Some(Running {
                claim,
                handle,
                completion: receive,
                meter,
                web,
                started,
            }))
        }
        Err(error) => {
            let failure = Err(crate::ApplicationRunFailure {
                receipt: error.admission_receipt().cloned().map(Box::new),
                hint: None,
                error: error.to_string(),
                turns: 0,
                usage: Default::default(),
            });
            let settled = app.settle_automatic(&claim, &failure, u64::MAX, 0, 0);
            shared.release_run_claim();
            settled?;
            Err(error)
        }
    }
}
// Workspace enumeration can take other application locks. Resolve the
// outbound mapper before acquiring the application lock for settlement.
fn settlement_scrubber(shared: &ServeShared) -> Option<atlink_core::OutboundScrubber> {
    let needed = shared
        .app
        .lock()
        .expect("application lock")
        .has_reserved_body();
    if needed {
        super::schedules::scrubber(shared).ok()
    } else {
        None
    }
}
fn finish(
    shared: &Arc<ServeShared>,
    active: Running,
    result: ApplicationRunResult,
) -> Result<(), crate::ApplicationError> {
    let scrub = settlement_scrubber(shared);
    let settlement = shared
        .app
        .lock()
        .expect("application lock")
        .settle_automatic_with(
            &active.claim,
            &result,
            active.meter.load(Ordering::Acquire),
            active.web.used(),
            active.started.elapsed().as_secs().saturating_add(1),
            scrub.as_ref(),
        );
    let _ = active.handle.join();
    // Terminal control commit precedes notice and slot release, even on failure.
    shared.finish_automatic_notice(super::shapes::ctl_data(&serde_json::json!({
        "kind":"background_run","payload":{"phase":"settled","session_id":active.claim.rule.scope.session,
        "presentation":settlement.as_ref().err().map(crate::ApplicationError::presentation)}
    })));
    if !shared.is_shutting_down() {
        super::inputs::settled(shared);
    }
    settlement
}
pub(super) struct ScopedSink {
    pub(super) shared: Arc<ServeShared>,
    pub(super) session: String,
}
impl crate::EventSink for ScopedSink {
    fn emit(&mut self, event: crate::RunEvent) {
        let wire: serde_json::Value =
            serde_json::from_str(&super::shapes::realtime_data(&event)).expect("Run wire JSON");
        self.shared.broadcast(SseFrame { event: "notice", data: super::shapes::ctl_data(&serde_json::json!({
            "kind":"background_run", "payload":{"phase":"event","session_id":self.session,"event":wire["event"]}
        })) });
        self.shared.publish_run_completion(&event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn absent_scheduler_never_reads_state_or_starts_a_host_poller() {
        let (storage, project) = crate::test_support::roots("absent-scheduler-worker");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&storage).unwrap();
        std::fs::write(
            storage.join("builtin-plugins.json"),
            serde_json::json!({
                "unit":{"name":"builtin-plugins","version":1},"disabled":["builtin.scheduler"]
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(storage.join("schedules.json"), b"{must never read").unwrap();
        crate::test_support::execution_observation::take();
        let app = crate::BootstrapApplication::open(crate::Project::new(&project), storage.clone())
            .unwrap()
            .authorize_and_mount_with_provider(Arc::new(crate::test_support::TestProviderPlugin {
                behavior: crate::test_support::TestBehavior::Success,
            }))
            .unwrap();
        let app = Arc::new(std::sync::Mutex::new(app));
        let shared = Arc::new(ServeShared::new(app.clone(), "fixture".into(), 0));
        shared.spawn_automatic();
        let calls = crate::test_support::execution_observation::take();
        for key in ["scheduler.create", "scheduler.read", "scheduler.worker"] {
            assert!(!calls.contains_key(key), "unexpected disabled call: {key}");
        }
        assert_eq!(
            std::fs::read(storage.join("schedules.json")).unwrap(),
            b"{must never read"
        );
        shared.drain_workers();
        drop(shared);
        Arc::try_unwrap(app)
            .ok()
            .expect("no remaining app owner")
            .into_inner()
            .unwrap()
            .close()
            .unwrap();
        crate::test_support::cleanup_tree(&storage);
        crate::test_support::cleanup_tree(&project);
    }
    #[test]
    fn idle_scheduler_poll_never_publishes_a_run_claim_while_waiting_for_application() {
        let (storage, project) = crate::test_support::roots("idle-scheduler-slot");
        std::fs::create_dir_all(&project).unwrap();
        let app = crate::BootstrapApplication::open(crate::Project::new(&project), storage.clone())
            .unwrap()
            .authorize_and_mount_with_provider(Arc::new(crate::test_support::TestProviderPlugin {
                behavior: crate::test_support::TestBehavior::Success,
            }))
            .unwrap();
        let app = Arc::new(std::sync::Mutex::new(app));
        let shared = Arc::new(ServeShared::new(app.clone(), "fixture".into(), 0));
        let held = app.lock().unwrap();
        let (done, receive) = mpsc::channel();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker = {
            let shared = shared.clone();
            let stop = stop.clone();
            std::thread::spawn(move || {
                // tick intentionally skips a contended RPC lane. Retry the
                // empty poll so the observer's try_lock cannot consume its
                // only attempt before it reaches the held Application lock.
                let result = (|| {
                    while !stop.load(Ordering::Acquire) {
                        tick(&shared, &mut None)?;
                        std::thread::yield_now();
                    }
                    Ok::<_, crate::ApplicationError>(())
                })();
                done.send(result.map_err(|e| e.to_string())).unwrap();
            })
        };
        let deadline = Instant::now() + Duration::from_secs(3);
        let entered = loop {
            if shared.rpc_mutations.try_lock().is_err() {
                break true;
            }
            if Instant::now() >= deadline {
                break false;
            }
            std::thread::yield_now();
        };
        let observe_until = Instant::now() + Duration::from_millis(200);
        let mut claimed = false;
        while Instant::now() < observe_until {
            if !shared.active_run_info().is_null() {
                claimed = true;
                break;
            }
            std::thread::yield_now();
        }
        stop.store(true, Ordering::Release);
        drop(held);
        receive
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .unwrap();
        worker.join().unwrap();
        drop(shared);
        Arc::try_unwrap(app)
            .ok()
            .expect("no remaining app owner")
            .into_inner()
            .unwrap()
            .close()
            .unwrap();
        crate::test_support::cleanup_tree(&storage);
        crate::test_support::cleanup_tree(&project);
        assert!(entered, "poll did not enter its mutation lane");
        assert!(
            !claimed,
            "an empty poll must not publish a phantom active Run"
        );
    }
}
