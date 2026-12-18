use super::*;
use crate::application::{BootstrapApplication, host_tests::fixture};
use crate::test_support::{TestBehavior, TestProviderPlugin};
use std::sync::Arc;

#[test]
fn background_indicator_comes_only_from_running_host_owned_jobs_and_is_session_scoped() {
    use crate::background_jobs::JobView;
    let job = |session: &str, state: &str, finished_at: Option<i64>| JobView {
        reference: crate::task::JobReference {
            provider: "clat-native".into(),
            scope: "scope".into(),
            id: "id".into(),
            result_ref: "result".into(),
            last_observation: state.into(),
        },
        id: "id".into(),
        project: "project".into(),
        session: session.into(),
        label: "command".into(),
        state: state.into(),
        started_at: 1,
        finished_at,
        observation: None,
        persistence_error: None,
        cleanup_error: None,
        notification_id: None,
        notification_error: None,
    };
    let visible = background_command_activity([
        job("first", "running", None),
        job("second", "running", None),
        job("first", "running", None),
        job("first", "registered", None),
        job("first", "completed", Some(2)),
        job("first", "failed", Some(2)),
        job("second", "interrupted", Some(2)),
        job("other", "running", Some(2)),
    ]);
    assert_eq!(
        visible,
        vec![
            BackgroundActivity {
                session_id: "first".into(),
                kind: "terminal".into(),
                count: 2
            },
            BackgroundActivity {
                session_id: "second".into(),
                kind: "terminal".into(),
                count: 1
            },
        ]
    );
    assert!(background_command_activity(Vec::new()).is_empty());
}

#[test]
fn workspace_directory_is_read_only_and_retains_unavailable_registered_projects() {
    let (root, mut host, first, _) = fixture("directory-read-only");
    let unavailable = root.join("unavailable");
    let saved_id = host
        .storage
        .control
        .register_workspace(unavailable.to_str().unwrap(), "Saved title", &[])
        .unwrap();
    host.storage
        .control
        .set_workspace_selection(&saved_id, Some("saved-session"))
        .unwrap();
    let registry = host.storage_root().join("storages/workspace.json");
    let before = std::fs::read(&registry).unwrap();
    let projects = host.workspace_directory();
    assert_eq!(projects.len(), 2);
    assert_eq!(projects[0].project_id.as_deref(), Some(saved_id.as_str()));
    assert_eq!(projects[0].title, "Saved title");
    assert_eq!(
        projects[0].active_session_id.as_deref(),
        Some("saved-session")
    );
    assert!(!projects[0].mounted);
    assert!(!unavailable.exists());
    assert!(!host.is_project_trusted(&crate::Project::new(&unavailable)));
    let mounted = &projects[1];
    assert_eq!(
        mounted.root,
        first.root().canonicalize().unwrap().to_string_lossy()
    );
    assert!(mounted.project_id.is_none());
    assert!(mounted.mounted);
    assert!(mounted.active_session_id.is_none());
    assert!(!mounted.run_active && !mounted.compacting);
    assert_eq!(host.workspace_directory(), projects);
    assert_eq!(std::fs::read(&registry).unwrap(), before);
    assert_eq!(host.project_roots().len(), 1);
    host.close().unwrap();
    drop(host);
    crate::test_support::cleanup_tree(&root);
}

#[test]
fn workspace_directory_keeps_persistent_identity_after_unmount_and_cold_reopen() {
    let (root, mut host, first, second) = fixture("directory-stable-identity");
    let mounted = host.attach(first.clone()).unwrap();
    mounted.lock().unwrap().ensure_registered().unwrap();
    let before = host.workspace_directory();
    assert_eq!(
        before.len(),
        1,
        "registered and mounted identities must merge"
    );
    let id = before[0]
        .project_id
        .clone()
        .expect("explicit registration has an ID");
    drop(mounted);
    assert!(
        host.unmount_idle(first.root().canonicalize().unwrap().as_path())
            .unwrap()
    );
    std::fs::remove_dir_all(first.root()).unwrap();
    let unmounted = host.workspace_directory();
    assert_eq!(unmounted[0].project_id.as_ref(), Some(&id));
    assert!(!unmounted[0].mounted);
    host.close().unwrap();
    drop(host);
    // close(2) 释放 flock 后，满载下有毫秒级可见性窗口。只重试这一条
    // 误拒；真实占用会在 1 秒后失败。
    let app = crate::test_support::reopen_after_close(|| {
        BootstrapApplication::open(second.clone(), root.join("state"))?
            .authorize_and_mount_with_provider(Arc::new(TestProviderPlugin {
                behavior: TestBehavior::Success,
            }))
    });
    let mut reopened = HostApplication::new(app);
    let directory = reopened.workspace_directory();
    let saved = directory
        .iter()
        .find(|entry| entry.project_id.as_ref() == Some(&id))
        .unwrap();
    assert_eq!(saved.root, before[0].root);
    assert!(!saved.mounted);
    assert_eq!(
        reopened.project_roots().len(),
        1,
        "listing must not remount the missing project"
    );
    reopened.close().unwrap();
    drop(reopened);
    crate::test_support::cleanup_tree(&root);
}

#[test]
fn terminal_directory_sources_do_not_mount_or_create_project_sessions() {
    let (root, mut host, _, _) = fixture("terminal-directory-lazy");
    let missing = root.join("not-present");
    host.storage
        .control
        .register_workspace(missing.to_str().unwrap(), "Missing", &[])
        .unwrap();
    let before = host.project_roots();
    let sources = host.terminal_directory_sources();
    assert_eq!(sources.len(), 2);
    for (_, service) in &sources {
        assert!(
            service.read().unwrap()["terminals"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }
    assert!(!missing.exists());
    assert_eq!(before, host.project_roots());
    drop(sources);
    host.close().unwrap();
    drop(host);
    crate::test_support::cleanup_tree(&root);
}

#[cfg(unix)]
#[test]
fn terminal_directory_omits_old_rows_for_unmounted_projects() {
    use serde_json::json;

    let (root, mut host, project, _) = fixture("terminal-directory-no-output");
    let mounted = host.attach(project.clone()).unwrap();
    mounted.lock().unwrap().ensure_registered().unwrap();
    let service = mounted.lock().unwrap().development().unwrap();
    service
        .request(
            "terminal.create",
            json!({"operationId":"old-shell","clientId":"owner","shell":"/bin/sh"}),
            None,
        )
        .unwrap();
    service
        .request("terminal.close", json!({"id":"old-shell"}), None)
        .unwrap();
    drop(service);
    drop(mounted);
    assert!(
        host.unmount_idle(&project.root().canonicalize().unwrap())
            .unwrap()
    );
    let sources = host.terminal_directory_sources();
    assert_eq!(sources.len(), 1);
    assert!(!sources[0].0.mounted);
    assert_eq!(sources[0].1.read().unwrap()["terminals"], json!([]));
    host.close().unwrap();
    drop(host);
    crate::test_support::cleanup_tree(&root);
}

#[test]
fn project_organization_updates_live_titles_without_mounting_or_selecting() {
    let (root, mut host, first, _) = fixture("directory-organization");
    let missing = root.join("missing");
    let id = host
        .storage
        .control
        .register_workspace(missing.to_str().unwrap(), "Original", &[])
        .unwrap();
    let selected = host.storage.control.active_workspace().unwrap();
    let edit = super::super::WorkspaceUpdate {
        title: Some("Shared alias".into()),
        pinned: Some(true),
        ..Default::default()
    };
    let saved = host.update_workspace(Some(&id), None, edit).unwrap();
    assert_eq!(saved.title, "Shared alias");
    assert!(saved.pinned);
    assert!(!saved.mounted);
    assert!(!missing.exists());
    assert_eq!(host.project_roots().len(), 1);
    assert_eq!(
        host.storage.control.active_workspace().unwrap().0,
        selected.0
    );
    let active = host.attach(first.clone()).unwrap();
    let session = active.lock().unwrap().current_session_id();
    let real = first.root().canonicalize().unwrap();
    let saved = host
        .update_workspace(
            None,
            Some(&real),
            super::super::WorkspaceUpdate {
                title: Some("Active alias".into()),
                ..Default::default()
            },
        )
        .unwrap();
    let app = active.lock().unwrap();
    assert_eq!(
        app.workbench_snapshot().unwrap().project.name,
        "Active alias"
    );
    assert_eq!(app.current_session_id(), session);
    assert!(app.list_sessions().unwrap().is_empty());
    assert_eq!(app.workspace_directory_entry().project_id, saved.project_id);
    drop(app);
    drop(active);
    assert!(
        host.update_workspace(
            Some("unknown"),
            None,
            super::super::WorkspaceUpdate {
                pinned: Some(true),
                ..Default::default()
            }
        )
        .is_err()
    );
    host.close().unwrap();
    drop(host);
    crate::test_support::cleanup_tree(&root);
}

#[test]
fn project_pinning_is_a_stable_display_projection_not_restore_order() {
    let (root, mut host, _, _) = fixture("directory-pin-order");
    let mut ids = Vec::new();
    for name in ["a", "b", "c"] {
        ids.push(
            host.storage
                .control
                .register_workspace(&format!("/unavailable/{name}"), name, &[])
                .unwrap(),
        );
    }
    let original = host.storage.control.workspace_infos();
    for i in [2, 1] {
        host.update_workspace(
            Some(&ids[i]),
            None,
            super::super::WorkspaceUpdate {
                pinned: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
    }
    let rows = host.workspace_directory();
    assert_eq!(
        rows[..3]
            .iter()
            .map(|row| row.title.as_str())
            .collect::<Vec<_>>(),
        vec!["b", "c", "a"]
    );
    assert_eq!(
        host.storage
            .control
            .workspace_infos()
            .iter()
            .map(|(id, _)| id)
            .collect::<Vec<_>>(),
        original.iter().map(|(id, _)| id).collect::<Vec<_>>()
    );
    host.update_workspace(
        Some(&ids[1]),
        None,
        super::super::WorkspaceUpdate {
            pinned: Some(false),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        host.workspace_directory()[..3]
            .iter()
            .map(|row| row.title.as_str())
            .collect::<Vec<_>>(),
        vec!["c", "a", "b"]
    );
    host.close().unwrap();
    drop(host);
    crate::test_support::cleanup_tree(&root);
}

#[test]
fn project_drag_reorders_within_a_pin_group_and_rejects_the_other_group() {
    let (root, mut host, _, _) = fixture("directory-drag-order");
    let mut ids = Vec::new();
    for name in ["a", "b", "c"] {
        ids.push(
            host.storage
                .control
                .register_workspace(&format!("/unavailable/{name}"), name, &[])
                .unwrap(),
        );
    }
    for index in [2, 1] {
        host.update_workspace(
            Some(&ids[index]),
            None,
            super::super::WorkspaceUpdate {
                pinned: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
    }
    let titles = |host: &super::super::HostApplication| {
        host.workspace_directory()[..3]
            .iter()
            .map(|row| row.title.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(titles(&host), vec!["b", "c", "a"]);
    host.reorder_workspace(&ids[2], Some(&ids[1])).unwrap();
    assert_eq!(titles(&host), vec!["c", "b", "a"]);
    assert!(host.reorder_workspace(&ids[2], Some(&ids[0])).is_err());
    assert_eq!(titles(&host), vec!["c", "b", "a"]);
    host.reorder_workspace(&ids[2], None).unwrap();
    assert_eq!(titles(&host), vec!["b", "c", "a"]);
    host.close().unwrap();
    drop(host);
    crate::test_support::cleanup_tree(&root);
}

#[test]
fn removed_project_keeps_files_and_session_identity_and_can_be_readded() {
    let (root, mut host, first, _) = fixture("directory-remove");
    let app = host.attach(first.clone()).unwrap();
    app.lock().unwrap().ensure_registered().unwrap();
    let before = host.workspace_directory().remove(0);
    host.storage
        .control
        .register_workspace(&before.root, &before.title, &["retained-session".into()])
        .unwrap();
    let marker = first.root().join("keep.txt");
    std::fs::write(&marker, "keep project files").unwrap();
    let record = host.storage.control.workspace_infos();
    host.update_workspace(
        before.project_id.as_deref(),
        None,
        super::super::WorkspaceUpdate {
            removed: Some(true),
            ..Default::default()
        },
    )
    .unwrap();
    host.update_workspace(
        before.project_id.as_deref(),
        None,
        super::super::WorkspaceUpdate {
            removed: Some(true),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        host.workspace_directory().is_empty(),
        "mounted removed projects must stay absent"
    );
    assert_eq!(
        std::fs::read_to_string(&marker).unwrap(),
        "keep project files"
    );
    let stored = host.storage.control.workspace_infos();
    assert_eq!(stored[0].0, record[0].0);
    assert_eq!(stored[0].1.session_ids, record[0].1.session_ids);
    assert!(stored[0].1.removed);
    host.restore_workspace_listing(first.root().canonicalize().unwrap().as_path())
        .unwrap();
    assert_eq!(host.workspace_directory()[0].project_id, before.project_id);
    assert_eq!(
        std::fs::read_to_string(&marker).unwrap(),
        "keep project files"
    );
    drop(app);
    host.close().unwrap();
    drop(host);
    crate::test_support::cleanup_tree(&root);
}

#[test]
fn empty_background_activity_list_is_serialized_for_snapshot_mergers() {
    // Directory replies are complete snapshots: the workbench merges every row
    // into a cached record, so an omitted empty list would keep a settled
    // job's stale activity badge alive forever.
    let entry = WorkspaceDirectoryEntry {
        project_id: None,
        root: "/tmp/directory-projection".into(),
        title: "Directory projection".into(),
        pinned: false,
        mounted: true,
        active_session_id: None,
        run_active: false,
        compacting: false,
        background_activities: Vec::new(),
    };
    let settled = serde_json::to_value(&entry).unwrap();
    assert_eq!(
        settled.get("background_activities"),
        Some(&serde_json::json!([])),
        "the empty activity list must still serialize so cached merges clear state"
    );
    let active = WorkspaceDirectoryEntry {
        background_activities: vec![BackgroundActivity {
            session_id: "session".into(),
            kind: "terminal".into(),
            count: 1,
        }],
        ..entry
    };
    let running = serde_json::to_value(&active).unwrap();
    assert_eq!(
        running
            .get("background_activities")
            .and_then(|value| value.as_array())
            .map(Vec::len),
        Some(1)
    );
}
