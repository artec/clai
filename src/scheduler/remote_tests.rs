use super::remote::{Owner, Remote, conflict};
use super::*;
use atlink_core::wire::ext::{CreateScheduleDraft, ScheduleTimeRule};
use std::cell::Cell;

fn remote(project: &str) -> Remote<'_> {
    Remote {
        owner: Owner {
            hub_url: "https://test.invalid".into(),
            agent_id: "agent".into(),
        },
        project,
        project_id: "default",
        active_grants: const { &std::collections::BTreeMap::new() },
        live: &|| true,
    }
}
fn request() -> CreateScheduleDraft {
    CreateScheduleDraft {
        project_id: "default".into(),
        client_request_id: uuid::Uuid::new_v4().to_string(),
        requested_at_ms: now_ms(),
        title: "Test".into(),
        instruction: "Inspect".into(),
        time: ScheduleTimeRule::FixedInterval {
            anchor_ms: 1,
            every_ms: 1500,
        },
        previous_day: false,
    }
}

fn create(
    f: &Fixture,
    remote: &Remote<'_>,
    p: &CreateScheduleDraft,
) -> Result<Rule, ScheduleError> {
    let exists = Cell::new(false);
    f.service.create_remote_schedule_draft(
        remote,
        p,
        || {
            let mut s = f.spec();
            s.trigger = Trigger::Time {
                rule: p.time.clone().into(),
            };
            Ok(s)
        },
        |_| Ok(exists.get()),
        |_| {
            exists.set(true);
            Ok(())
        },
    )
}
#[test]
fn remote_schedule_confirm_retires_delete_even_after_edit() {
    let f = Fixture::new();
    let m = remote(&f.scope.project);
    let p = request();
    let r = create(&f, &m, &p).unwrap();
    assert_eq!(r, create(&f, &m, &p).unwrap());
    let mutate = |m: &Remote<'_>, rev, pause| f.service.remote_mutate(m, &r.id, rev, pause);
    let mut other = remote(&f.scope.project);
    other.owner.agent_id = "other".into();
    assert_eq!(mutate(&other, 1, false).unwrap_err().remote_error().0, 403);
    assert_eq!(mutate(&m, 1, true).unwrap_err().code, "cannot_pause_draft");
    let rev = f.service.review(m.project, &r.id, 1).unwrap();
    let r = f
        .service
        .confirm(m.project, &r.id, 1, &rev.nonce, &rev.digest, now_ms())
        .unwrap();
    assert_eq!(
        mutate(&m, r.revision, true).unwrap_err().remote_error().0,
        403
    );
    let mut edit = r.spec.clone();
    edit.instruction = "local change".into();
    let draft = f.service.edit(m.project, &r.id, r.revision, edit).unwrap();
    assert_eq!(draft.phase, RulePhase::Draft);
    assert_eq!(
        mutate(&m, draft.revision, false)
            .unwrap_err()
            .remote_error()
            .0,
        403
    );
    assert_eq!(
        f.service.list(m.project).unwrap()[0].spec.instruction,
        "local change"
    );
    let p = request();
    let r = create(&f, &m, &p).unwrap();
    f.service
        .remote_mutate(&m, &r.id, r.revision, false)
        .unwrap();
    assert_eq!(create(&f, &m, &p).unwrap_err().code, "draft_conflict");
}
#[test]
fn remote_schedule_restarts_preserve_reserved_ids_and_conflict_wins() {
    for crash in 0..4 {
        let f = Fixture::new();
        let m = remote(&f.scope.project);
        let p = request();
        let visits = Cell::new(0);
        let exists = Cell::new(false);
        let attempt = f.service.create_remote_schedule_draft(
            &m,
            &p,
            || {
                let mut spec = f.spec();
                spec.trigger = Trigger::Time {
                    rule: p.time.clone().into(),
                };
                Ok(spec)
            },
            |_| {
                visits.set(visits.get() + 1);
                if visits.get() == crash + 1 {
                    return Err(conflict());
                }
                Ok(exists.get())
            },
            |_| {
                exists.set(true);
                Ok(())
            },
        );
        assert_eq!(attempt.is_ok(), crash == 3);
        let reopened = SchedulerService::new(f.control.clone());
        let doc = reopened.publication_snapshot().unwrap();
        let reserved = &doc.remote_drafts[0];
        assert_eq!(doc.rules.len(), usize::from(crash >= 2));
        if crash == 2 {
            let result = reopened.create_remote_schedule_draft(
                &m,
                &p,
                || panic!(),
                |_| Err(conflict()),
                |_| panic!(),
            );
            assert_eq!(result.unwrap_err().code, "draft_conflict");
            assert!(
                reopened.publication_snapshot().unwrap().remote_drafts[0]
                    .pending
                    .is_some()
            );
        }
        let r = reopened
            .create_remote_schedule_draft(
                &m,
                &p,
                || panic!(),
                |_| Ok(exists.get()),
                |id| {
                    assert_eq!(id, reserved.scope.session);
                    assert!(!exists.replace(true));
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(r.id, reserved.rule_id);
        assert_eq!(r.scope, reserved.scope);
        assert_eq!(reopened.list(m.project).unwrap().len(), 1);
        let mut changed = p.clone();
        changed.title = "changed".into();
        let mismatch = reopened.create_remote_schedule_draft(
            &m,
            &changed,
            || panic!(),
            |_| panic!(),
            |_| panic!(),
        );
        assert_eq!(mismatch.unwrap_err().code, "draft_conflict");
    }
}
#[test]
fn remote_schedule_capacity_time_window_and_expired_once() {
    let f = Fixture::new();
    let m = remote(&f.scope.project);
    for offset in [-901_000, 121_000] {
        let mut old = request();
        old.requested_at_ms += offset;
        assert_eq!(create(&f, &m, &old).unwrap_err().code, "invalid_rule");
    }
    let mut once = request();
    once.time = ScheduleTimeRule::OnceAt { at_ms: 1000 };
    let r = create(&f, &m, &once).unwrap();
    let review = f.service.review(m.project, &r.id, 1).unwrap();
    let confirm = |now| {
        f.service
            .confirm(m.project, &r.id, 1, &review.nonce, &review.digest, now)
    };
    assert_eq!(confirm(1001).unwrap_err().code, "once_expired");
    confirm(900).unwrap();
    let due = f.service.due_times(m.project, 2000).unwrap();
    assert_eq!(due[0].1, 1000);
    let c = f.service.reserve(m.project, &r.id, 2, 1000, 2000).unwrap();
    f.service
        .settle(
            m.project,
            &c.delivery.id,
            DeliveryPhase::Failed,
            None,
            None,
            2100,
        )
        .unwrap();
    assert!(f.service.due_times(m.project, 3000).unwrap().is_empty());
    for i in 1..16 {
        let path = f.root.join(format!("p{}", i / 5));
        std::fs::create_dir_all(&path).unwrap();
        let path = path.canonicalize().unwrap();
        f.control.add_trust(&path).unwrap();
        let target = if i < 5 {
            m.project
        } else {
            path.to_str().unwrap()
        };
        create(&f, &remote(target), &request()).unwrap();
        if i == 4 {
            assert_eq!(create(&f, &m, &request()).unwrap_err().code, "capacity");
        }
    }
    assert_eq!(f.service.publication_snapshot().unwrap().occupied(), 16);
    let path = f.root.join("p3").canonicalize().unwrap();
    assert_eq!(
        create(&f, &remote(path.to_str().unwrap()), &request())
            .unwrap_err()
            .code,
        "capacity"
    );
    f.rule();
}

#[test]
fn remote_schedule_interval_round_trip_and_previous_day_dst() {
    let t = request().time;
    assert_eq!(ScheduleTimeRule::from(TimeRule::from(t.clone())), t);
    let daily = TimeRule::Daily {
        hour: 9,
        minute: 0,
        timezone: "America/New_York".into(),
    };
    let ms = |s: &str| s.parse::<jiff::Timestamp>().unwrap().as_millisecond();
    let spring = daily.previous_day(ms("2026-03-09T13:00:00Z")).unwrap();
    assert!(
        spring
            .label
            .contains("[2026-03-08T05:00:00Z, 2026-03-09T04:00:00Z)"),
        "{spring:?}"
    );
    let autumn = daily.previous_day(ms("2026-11-02T14:00:00Z")).unwrap();
    assert!(
        autumn
            .label
            .contains("[2026-11-01T04:00:00Z, 2026-11-02T05:00:00Z)"),
        "{autumn:?}"
    );
}

#[test]
fn remote_schedule_deletion_preserves_rate_limit_and_request_history() {
    let f = Fixture::new();
    let m = remote(&f.scope.project);
    let first = request();
    for n in 0..20 {
        let p = if n == 0 { first.clone() } else { request() };
        let r = create(&f, &m, &p).unwrap();
        f.service
            .remote_mutate(&m, &r.id, r.revision, false)
            .unwrap();
    }
    assert_eq!(create(&f, &m, &request()).unwrap_err().code, "capacity");
    assert_eq!(create(&f, &m, &first).unwrap_err().code, "draft_conflict");
    let age_first = |hours: i64| {
        f.service
            .transaction(|doc| {
                let o = &mut doc.remote_drafts[0];
                assert_eq!(o.client_request_id, first.client_request_id);
                o.created_at = now_ms() - hours * 3_600_000;
                o.deleted_at = Some(o.created_at);
                Ok(())
            })
            .unwrap()
    };
    age_first(47);
    assert_eq!(create(&f, &m, &first).unwrap_err().code, "draft_conflict");
    age_first(49);
    create(&f, &m, &request()).unwrap();
    let snapshot = f.service.publication_snapshot().unwrap();
    assert_eq!(snapshot.remote_drafts.len(), 20);
    assert!(
        !snapshot
            .remote_drafts
            .iter()
            .any(|o| o.client_request_id == first.client_request_id)
    );
}
