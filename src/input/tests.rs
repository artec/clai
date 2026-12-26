use super::*;

#[test]
fn pending_share_keeps_snapshot_out_of_view_and_attaches_it_on_claim() {
    let queue = InputQueue::default();
    let mut message = PendingMessage::from_front_end("draft", Some("share".into()), Vec::new());
    let selection = crate::application::SessionShareSelection {
        reference: crate::application::HistoryReference {
            project: Some("/project".into()),
            session: "source".into(),
            seq: None,
        },
        recent_turns: None,
        version: "revision".into(),
    };
    message.bind_session_share_identity(std::slice::from_ref(&selection));
    let digest = message.request_digest();
    let draft = InputDraft {
        session_shares: vec![selection],
        frozen_shares: vec!["private historical content".into()],
        ..Default::default()
    };
    queue.enqueue("share".into(), message, draft, None).unwrap();
    let view = serde_json::to_string(&queue.snapshot()).unwrap();
    assert!(!view.contains("private historical content"));
    assert!(view.contains("draft"));
    let claimed = queue.claim(true).unwrap();
    assert!(
        claimed
            .content
            .plain_text()
            .contains("private historical content")
    );
    assert_eq!(claimed.request_digest(), digest);
}

fn queued(queue: &InputQueue, id: &str) {
    queue
        .enqueue(
            id.to_owned(),
            PendingMessage::from_front_end(id, Some(id.to_owned()), Vec::new()),
            InputDraft::default(),
            None,
        )
        .unwrap();
}

#[test]
fn pending_input_claim_is_retained_until_commit_and_fifo_is_preserved() {
    let queue = InputQueue::default();
    queued(&queue, "first");
    queued(&queue, "second");
    assert_eq!(
        queue.claim(false).unwrap().client_message_id.as_deref(),
        Some("first")
    );
    assert_eq!(queue.snapshot().items.len(), 2);
    assert!(
        queue.claim(false).is_none(),
        "a claim cannot be delivered twice"
    );
    assert!(queue.remove("first", 1).is_err());
    queue
        .committed(
            "first",
            &PendingMessage::from_front_end("first", Some("first".into()), Vec::new())
                .request_digest(),
        )
        .unwrap();
    assert_eq!(
        queue.claim(false).unwrap().client_message_id.as_deref(),
        Some("second")
    );
}

#[test]
fn pending_input_interject_registers_before_a_claim_is_available() {
    let queue = InputQueue::default();
    queue.agent_started();
    for id in ["claiming", "first", "chosen", "last"] {
        queued(&queue, id);
    }
    let in_progress = queue.claim(false).unwrap();
    assert_eq!(queue.interject("claiming", 1).unwrap(), "receiving");
    assert!(queue.interject("chosen", 2).is_err());
    assert_eq!(queue.interject("chosen", 1).unwrap(), "queued");
    assert_eq!(queue.interject("chosen", 1).unwrap(), "queued");
    assert!(queue.snapshot().items[1].prioritized);
    assert!(queue.claim(false).is_none());

    for id in ["claiming", "chosen", "first", "last"] {
        let message = if id == "claiming" {
            in_progress.clone()
        } else {
            queue.claim(false).unwrap()
        };
        assert_eq!(message.client_message_id.as_deref(), Some(id));
        queue.committed(id, &message.request_digest()).unwrap();
    }

    assert!(queue.seal_if_no_steer());
    queued(&queue, "older");
    queued(&queue, "after");
    queue.pause();
    assert_eq!(queue.interject("after", 1).unwrap(), "queued");
    assert!(queue.snapshot().paused);
    assert!(queue.claim(true).is_none());
    queued(&queue, "resume");
    queue.prefer_initial("resume".into());
    queue.begin_run();
    let initial = queue.claim(true).unwrap();
    assert_eq!(initial.client_message_id.as_deref(), Some("resume"));
    queue
        .committed("resume", &initial.request_digest())
        .unwrap();
    queue.agent_started();
    assert_eq!(
        queue.claim(false).unwrap().client_message_id.as_deref(),
        Some("after")
    );
}

#[test]
fn pending_input_interrupt_is_single_and_keeps_the_remaining_order() {
    let queue = InputQueue::default();
    for id in ["first", "urgent", "last"] {
        queued(&queue, id);
    }
    queue.interrupt("urgent", 1).unwrap();
    assert!(queue.interrupt("last", 1).is_err());
    assert!(
        queue.claim(false).is_none(),
        "old worker must not receive another message"
    );
    assert_eq!(
        queue.claim(true).unwrap().client_message_id.as_deref(),
        Some("urgent")
    );
    queue
        .committed(
            "urgent",
            &PendingMessage::from_front_end("urgent", Some("urgent".into()), Vec::new())
                .request_digest(),
        )
        .unwrap();
    assert_eq!(
        queue
            .snapshot()
            .items
            .iter()
            .map(|e| e.id.as_str())
            .collect::<Vec<_>>(),
        ["first", "last"]
    );
}

#[test]
fn pending_input_stop_cancels_handoff_and_failure_keeps_uncommitted_content() {
    let queue = InputQueue::default();
    queued(&queue, "urgent");
    queue.interrupt("urgent", 1).unwrap();
    queue.pause();
    queue.settled(InputSettlement::Failed);
    assert!(queue.claim(true).is_none());
    assert!(!queue.snapshot().interrupting);
    queued(&queue, "resume");
    queue.begin_run();
    assert_eq!(
        queue.claim(false).unwrap().client_message_id.as_deref(),
        Some("urgent")
    );
    queue.settled(InputSettlement::Failed);
    assert_eq!(queue.snapshot().items[0].phase, "queued");
    assert!(queue.snapshot().paused);
}

#[test]
fn pending_input_edit_and_recall_are_versioned_atomic_and_preserve_drafts() {
    let queue = InputQueue::default();
    queued(&queue, "text");
    queue
        .replace(
            "text",
            1,
            PendingMessage::from_front_end("changed", Some("text".into()), Vec::new()),
            InputDraft::default(),
            || Ok(()),
        )
        .unwrap();
    assert!(queue.remove("text", 1).is_err());
    assert!(
        queue
            .recall("text", 2, |_| Err("capacity exceeded".into()))
            .is_err()
    );
    assert_eq!(queue.snapshot().items.len(), 1);
    let view = queue.recall("text", 2, |_| Ok(())).unwrap();
    assert_eq!(view.text, "changed");
    assert!(queue.is_empty());
    queue.remember(
        "operation".into(),
        "args".into(),
        serde_json::json!({"item":view}),
    );
    assert!(queue.receipt("operation", "args").unwrap().is_some());
    assert!(queue.receipt("operation", "other args").is_err());
}

#[test]
fn pending_input_idle_submission_starts_before_paused_messages_without_reordering_them() {
    let queue = InputQueue::default();
    queued(&queue, "old-first");
    queued(&queue, "old-second");
    queue.pause();
    queued(&queue, "new-draft");
    queue.prefer_initial("new-draft".into());
    queued(&queue, "later-draft");
    queue.prefer_initial("later-draft".into());
    assert!(queue.claim(false).is_none());
    let message = queue.claim(true).unwrap();
    assert_eq!(message.client_message_id.as_deref(), Some("new-draft"));
    queue
        .committed("new-draft", &message.request_digest())
        .unwrap();
    assert_eq!(
        queue.claim(false).unwrap().client_message_id.as_deref(),
        Some("old-first")
    );
    assert_eq!(
        queue
            .snapshot()
            .items
            .iter()
            .map(|entry| entry.id.as_str())
            .collect::<Vec<_>>(),
        ["old-first", "old-second", "later-draft"]
    );
}

#[test]
fn removing_preferred_input_does_not_block_later_inputs() {
    let queue = InputQueue::default();
    queued(&queue, "removed");
    queue.prefer_initial("removed".into());
    queue.remove("removed", 1).unwrap();
    queued(&queue, "next");
    queue.prefer_initial("next".into());
    assert_eq!(
        queue.claim(true).unwrap().client_message_id.as_deref(),
        Some("next")
    );
}

#[test]
fn recalling_preferred_input_preserves_reservation_on_failure_and_releases_it_on_success() {
    let queue = InputQueue::default();
    queued(&queue, "original");
    queue.prefer_initial("original".into());
    assert!(
        queue
            .recall("original", 1, |_| Err("draft unavailable".into()))
            .is_err()
    );
    assert_eq!(queue.snapshot().items[0].id, "original");
    queue.recall("original", 1, |_| Ok(())).unwrap();
    queued(&queue, "next");
    queue.prefer_initial("next".into());
    assert_eq!(
        queue.claim(true).unwrap().client_message_id.as_deref(),
        Some("next")
    );
}

#[test]
fn pending_input_late_receipt_cannot_remove_unclaimed_or_different_content() {
    let queue = InputQueue::default();
    queued(&queue, "human");
    let message = queue.existing("human").unwrap();
    assert!(
        queue
            .committed("human", &message.request_digest())
            .is_none()
    );
    assert!(!queue.accepts_initial(&message));
    queue.claim(false).unwrap();
    assert!(queue.accepts_initial(&message));
    assert!(queue.committed("human", "different digest").is_none());
    queue.committed("human", &message.request_digest()).unwrap();
    assert!(
        queue
            .committed("human", &message.request_digest())
            .is_none()
    );
}

#[test]
fn pending_input_resubmission_during_cleanup_resumes_but_later_failure_pauses() {
    let queue = InputQueue::default();
    queued(&queue, "old");
    queue.terminal();
    queued(&queue, "resume");
    queue.settled(InputSettlement::Failed);
    assert!(!queue.snapshot().paused);
    queue.begin_run();
    queue.agent_started();
    queue.settled(InputSettlement::Failed);
    assert!(queue.snapshot().paused);
}

#[test]
fn pending_input_seals_at_the_final_model_boundary() {
    let queue = InputQueue::default();
    queue.agent_started();
    queued(&queue, "before finish");
    assert!(!queue.seal_if_no_steer());
    let message = queue.claim(false).unwrap();
    queue
        .committed("before finish", &message.request_digest())
        .unwrap();

    assert!(queue.seal_if_no_steer());
    let late = "late interjection";
    let submit_to_round = |round| {
        queue.enqueue(
            late.into(),
            PendingMessage::from_front_end(late, Some(late.into()), Vec::new()),
            InputDraft::default(),
            Some(round),
        )
    };
    assert_eq!(
        submit_to_round(1).unwrap_err().presentation().key,
        "input.turn_changed"
    );
    queued(&queue, "after finish");
    queue.settled(InputSettlement::Cancelled);
    assert!(!queue.snapshot().paused);
    assert_eq!(
        queue.claim(true).unwrap().content.plain_text(),
        "after finish"
    );
    queue.agent_started();
    assert_eq!(
        submit_to_round(1).unwrap_err().presentation().key,
        "input.turn_changed"
    );
    queue.pause();
    assert_eq!(
        submit_to_round(2).unwrap_err().presentation().key,
        "input.turn_changed"
    );
}

#[test]
fn pending_input_failed_handoff_restores_selected_item_and_pauses() {
    let queue = InputQueue::default();
    queued(&queue, "first");
    queued(&queue, "urgent");
    queue.interrupt("urgent", 1).unwrap();
    queue.settled(InputSettlement::Failed);
    let snapshot = queue.snapshot();
    assert!(
        snapshot.paused,
        "failed handoff must wait for explicit retry"
    );
    assert!(!snapshot.interrupting);
    assert_eq!(snapshot.items[1].phase, "queued");
    assert_eq!(
        snapshot
            .items
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        ["first", "urgent"]
    );
}

#[test]
fn placement_controls_admission_and_promotion_targets_only_the_selected_item() {
    let queue = InputQueue::default();
    queue.begin_run();
    queue.agent_started();
    for id in ["first", "selected", "last"] {
        queue
            .enqueue_at(
                id.into(),
                PendingMessage::from_front_end(id, Some(id.into()), Vec::new()),
                InputDraft::default(),
                None,
                InputPlacement::NextTurn,
            )
            .unwrap();
    }
    assert!(queue.claim(false).is_none());
    assert!(queue.interject_at("selected", 1, Some(0)).is_err());
    queue.interject_at("selected", 1, Some(1)).unwrap();
    let snapshot = serde_json::to_value(queue.snapshot()).unwrap();
    assert_eq!(snapshot["items"][0]["placement"], "next-step");
    assert_eq!(snapshot["items"][1]["placement"], "next-turn");
    assert_eq!(snapshot["items"][0]["id"], "selected");
    assert_eq!(snapshot["items"][2]["id"], "last");
    assert!(!queue.seal_if_no_steer());
    let message = queue.claim(false).unwrap();
    assert_eq!(message.client_message_id.as_deref(), Some("selected"));
    queue
        .committed("selected", &message.request_digest())
        .unwrap();
    assert!(queue.claim(false).is_none());
    assert!(queue.seal_if_no_steer());
    assert_eq!(
        queue.claim(true).unwrap().client_message_id.as_deref(),
        Some("first")
    );
}

#[test]
fn a_cancelled_turn_recovers_an_unclaimed_interjection_as_next_turn() {
    let queue = InputQueue::default();
    queue.begin_run();
    queue.agent_started();
    queue
        .enqueue_at(
            "draft".into(),
            PendingMessage::from_front_end("keep this", Some("draft".into()), Vec::new()),
            InputDraft::default(),
            Some(1),
            InputPlacement::NextStep,
        )
        .unwrap();
    queue.settled(InputSettlement::Cancelled);
    let snapshot = queue.snapshot();
    assert_eq!(snapshot.items[0].text, "keep this");
    assert_eq!(snapshot.items[0].placement, InputPlacement::NextTurn);
    assert!(snapshot.paused);
}

#[test]
fn reception_hold_gates_claim_atomically_and_rejects_non_plain_text_entries() {
    use std::time::{Duration, Instant};

    let queue = InputQueue::default();
    queue.begin_run();
    queue.agent_started();
    queue
        .enqueue_at(
            "plain".into(),
            PendingMessage::from_front_end("what step?", Some("plain".into()), Vec::new()),
            InputDraft::default(),
            Some(1),
            InputPlacement::NextStep,
        )
        .unwrap();
    assert!(queue.hold_for_reception("plain", 1, Instant::now() + Duration::from_secs(2),));

    // 另一线程调用 claim(false) 会等待放行，一旦 release_reception_hold 被调用立即唤醒。
    let claim_queue = queue.clone();
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(30));
        claim_queue.release_reception_hold("plain");
    });
    let started = Instant::now();
    let claimed = queue.claim(false).expect("must claim after hold release");
    releaser.join().unwrap();
    assert_eq!(claimed.client_message_id.as_deref(), Some("plain"));
    assert!(started.elapsed() < Duration::from_secs(1));
    queue.committed("plain", &claimed.request_digest()).unwrap();

    // withdraw_handled 原子检查版本与暂挂状态，成功后条目直接离队。
    queue
        .enqueue_at(
            "handled".into(),
            PendingMessage::from_front_end("progress?", Some("handled".into()), Vec::new()),
            InputDraft::default(),
            Some(1),
            InputPlacement::NextStep,
        )
        .unwrap();
    assert!(queue.hold_for_reception("handled", 1, Instant::now() + Duration::from_secs(2),));
    assert!(
        queue.withdraw_handled("handled", 99).is_none(),
        "version mismatch must refuse withdrawal"
    );
    assert!(queue.withdraw_handled("handled", 1).is_some());
    assert!(queue.claim(false).is_none());

    // INV-SR1：含文件引用（或附件/分享）的插话拒绝暂挂，直接放行给主模型。
    let draft_with_ref = InputDraft {
        references: vec![serde_json::json!({
            "path": "src/lib.rs",
            "version": "v1",
            "quote": "fn main",
        })],
        ..Default::default()
    };
    queue
        .enqueue_at(
            "with-ref".into(),
            PendingMessage::from_front_end("check this", Some("with-ref".into()), Vec::new()),
            draft_with_ref,
            Some(1),
            InputPlacement::NextStep,
        )
        .unwrap();
    assert!(!queue.hold_for_reception("with-ref", 1, Instant::now() + Duration::from_secs(2),));
    assert_eq!(
        queue.claim(false).unwrap().client_message_id.as_deref(),
        Some("with-ref")
    );
}
