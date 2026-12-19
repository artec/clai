//! Authenticated project routing. Each project has its own run, drafts,
//! approval arbitration and subscriber stream; the root control plane is shared.
use super::protocol::RpcError;
use super::state::ServeShared;
use crate::application::HostApplication;
use crate::{Project, ProjectAuthorization, TrustedProjectApplication};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAX_MOUNTED_PROJECTS: usize = 16;
mod directory;
#[cfg(test)]
mod lifecycle_tests;
mod organization;
mod reclaim;
pub(crate) const HOST_METHODS: &[&str] = &[
    "mcp.manage.list",
    "mcp.manage.get",
    "mcp.manage.save",
    "mcp.manage.remove",
    "mcp.manage.test",
    "plugin.list",
    "plugin.builtin.get",
    "plugin.builtin.preview",
    "plugin.builtin.set",
    "plugin.market",
    "plugin.prepare",
    "plugin.commit",
    "plugin.cancel",
    "plugin.remove",
    "host.describe",
    "host.focus",
    "host.focus.status",
    "host.runtime_status",
    "host.account_allowances",
    "host.stop",
    "host.restart_idle",
    "host.takeover",
    "workspace.list",
    "workspace.directory",
    "workspace.update",
    "workspace.reorder",
    "terminal.directory",
    "task.directory",
    "workspace.open",
];

struct Projects {
    application: HostApplication,
    routes: BTreeMap<String, Arc<ServeShared>>,
}

pub(crate) struct WorkspaceHost {
    projects: Mutex<Projects>,
    instance: String,
    description: Value,
    shutdown: Arc<AtomicBool>,
    allowance_request: Mutex<()>,
    _runtime_lease: Mutex<Option<std::fs::File>>,
    pub(super) notifications: super::notifications::Notifications,
    pub(super) attention: super::attention::FrontendAttention,
    pub(super) computer_use: Arc<crate::native_tools::ui_activity::Activity>,
}

impl Drop for WorkspaceHost {
    fn drop(&mut self) {
        // Includes startup failures before the accept loop takes ownership.
        let _ = self.close();
    }
}

impl WorkspaceHost {
    fn startup_description(&self) -> Result<Value, RpcError> {
        if self.shutdown.load(Ordering::SeqCst) {
            return Err(RpcError::busy("host is shutting down"));
        }
        Ok(self.description.clone())
    }
    pub(super) fn is_stopping(&self) -> bool {
        self.shutdown.load(Ordering::Acquire)
    }
    pub(crate) fn shutdown_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.shutdown)
    }
    pub(super) fn pending_notifications(&self) -> Vec<crate::host_client::HostNotification> {
        self.projects
            .lock()
            .expect("host projects")
            .routes
            .values()
            .flat_map(|shared| shared.pending_notifications())
            .collect()
    }

    pub(crate) fn pin_runtime(&self) -> Result<(), String> {
        *self
            ._runtime_lease
            .lock()
            .map_err(|_| "runtime lease lock poisoned")? =
            crate::host_client::backend::hold_current_runtime()?;
        Ok(())
    }

    pub(crate) fn publish_endpoint(&self, root: &Path, port: u16) -> Result<(), String> {
        crate::host_client::discovery::publish(root, port, &self.instance)
    }
    pub(crate) fn matches_instance(&self, expected: &str) -> bool {
        self.instance == expected
    }
    pub(crate) fn new(
        application: TrustedProjectApplication,
        token: String,
        port: u16,
        queue_frames: usize,
        build_fingerprint: String,
        shutdown: Arc<AtomicBool>,
    ) -> Arc<Self> {
        let project = application.project().clone();
        let availability = application.builtin_availability();
        let mut application = HostApplication::new(application);
        let instance = application.instance_id().to_owned();
        let description = json!({"protocol_version": 1, "instance_id": instance,
            "storage_root": application.storage_root(), "methods": HOST_METHODS,
            "wire_version": crate::wire::WIRE_VERSION,
            "journal_version": crate::session::compat::SESSION_FORMAT_VERSION,
            "product_version": crate::host_client::build_identity::product_version(),
            "build_fingerprint": build_fingerprint,
            "build_kind": if crate::host_client::build_identity::official_release() {"official"} else {"development"},
            "native_client_compatibility": 1,
            "capabilities": ["desktop-workbench-v1", "host.runtime_status", "computer-use-activity-v1"],
            "builtin_availability": availability});
        let app = application
            .attach(project)
            .expect("bootstrap project is mounted");
        let mut shared = ServeShared::new(app, token, port);
        shared.queue_frames = queue_frames;
        let shared = Arc::new(shared);
        let computer_use = application.computer_use_activity();
        let host = Arc::new(Self {
            projects: Mutex::new(Projects {
                application,
                routes: BTreeMap::from([("default".into(), shared.clone())]),
            }),
            instance,
            description,
            _runtime_lease: Mutex::new(None),
            notifications: Default::default(),
            attention: Default::default(),
            computer_use,
            shutdown,
            allowance_request: Mutex::new(()),
        });
        *shared.host.lock().expect("host link") = Arc::downgrade(&host);
        host.restore_automatic_projects();
        shared.spawn_notice_forwarder();
        shared.spawn_automatic();
        shared.spawn_acp_continuation();
        host
    }

    fn restore_automatic_projects(self: &Arc<Self>) {
        let mut projects = self.projects.lock().expect("host projects");
        let default = projects
            .routes
            .get("default")
            .expect("default route")
            .clone();
        let roots = {
            let app = default.app.lock().expect("application lock");
            app.automatic_projects().and_then(|mut roots| {
                roots.extend(app.acp_pending_projects()?);
                roots.sort();
                roots.dedup();
                Ok(roots)
            })
        };
        match roots {
            Ok(roots) => {
                for root in roots {
                    if let Err(error) = self.open(
                        &mut projects,
                        serde_json::json!({"root":root}).as_object().unwrap(),
                    ) {
                        default.automatic_notice(
                            "error",
                            None,
                            Some(
                                crate::i18n::UiMessage::new("schedule.project_unavailable")
                                    .arg("detail", error.message),
                            ),
                        );
                    }
                }
            }
            Err(error) => default.automatic_notice("error", None, Some(error.presentation())),
        }
    }

    pub(crate) fn route(&self, id: &str) -> Result<Arc<ServeShared>, RpcError> {
        self.projects
            .lock()
            .expect("host projects")
            .routes
            .get(id)
            .map(|shared| {
                shared.touch();
                shared.clone()
            })
            .ok_or_else(|| RpcError::not_found("workspace is not mounted"))
    }

    /// 列出全部已显式信任且目录存在的工作区 `(project_id, root, display_name)`，绝不暴露未授权目录。
    pub(crate) fn trusted_workspace_entries(&self) -> Vec<(String, std::path::PathBuf, String)> {
        let projects = self.projects.lock().expect("host projects");
        let mut entries = Vec::new();
        let mut seen_roots = std::collections::HashSet::new();
        let mut used_ids = std::collections::HashSet::new();

        if let Some(default) = projects.routes.get("default") {
            let (root, title) = route_root_and_title(default);
            let canon = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
            seen_roots.insert(canon);
            used_ids.insert("default".to_owned());
            entries.push(("default".to_owned(), root, title));
        }

        for (id, shared) in &projects.routes {
            if id == "default" {
                continue;
            }
            let (root, title) = route_root_and_title(shared);
            let canon = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
            if seen_roots.insert(canon) {
                let pid = unique_virtual_project_id(&title, Some(id), &mut used_ids);
                entries.push((pid, root, title));
            }
        }

        for item in projects.application.workspace_directory() {
            let root = std::path::PathBuf::from(&item.root);
            if !root.is_dir()
                || !projects
                    .application
                    .is_project_trusted(&Project::new(&root))
            {
                continue;
            }
            let canon = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
            if seen_roots.insert(canon) {
                let title = if item.title.trim().is_empty() {
                    path_display_name(&root)
                } else {
                    item.title.clone()
                };
                let pid =
                    unique_virtual_project_id(&title, item.project_id.as_deref(), &mut used_ids);
                entries.push((pid, root, title));
            }
        }
        entries
    }

    /// 按宿主机目录匹配或按需懒挂载已显式信任的工作区（严格 `trust: false`，拒绝未授权目录）。
    pub(crate) fn open_trusted_root(
        self: &Arc<Self>,
        target: &Path,
    ) -> Result<Arc<ServeShared>, String> {
        if let Some(existing) = self.route_for_root(target) {
            return Ok(existing);
        }
        let Some(root_str) = target.to_str() else {
            return Err("workspace path is not valid UTF-8".to_owned());
        };
        let mut projects = self.projects.lock().expect("host projects");
        let params = json!({ "root": root_str, "trust": false });
        let opened = self
            .open(&mut projects, params.as_object().expect("json object"))
            .map_err(|error| error.message)?;
        let id = opened
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| "opened workspace missing id".to_owned())?;
        projects
            .routes
            .get(id)
            .cloned()
            .ok_or_else(|| "opened workspace route missing".to_owned())
    }

    /// 按宿主机目录精确匹配已挂载工作区（拒绝任何未授权越界路径）。
    pub(crate) fn route_for_root(&self, target: &Path) -> Option<Arc<ServeShared>> {
        let canonical_target =
            std::fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
        let projects = self.projects.lock().expect("host projects");
        for shared in projects.routes.values() {
            let root = shared
                .app
                .lock()
                .expect("application lock")
                .project()
                .root()
                .to_path_buf();
            let canonical_root = std::fs::canonicalize(&root).unwrap_or(root);
            if canonical_root == canonical_target {
                shared.touch();
                return Some(Arc::clone(shared));
            }
        }
        None
    }

    pub(crate) fn dispatch(
        self: &Arc<Self>,
        method: &str,
        params: &Value,
    ) -> Result<Value, RpcError> {
        if method == "terminal.directory" {
            return self.terminal_directory();
        }
        if matches!(method, "host.focus" | "host.focus.status") {
            return self.attention.dispatch(method, params);
        }
        if method == "task.directory" {
            let reader = self
                .projects
                .lock()
                .expect("host projects")
                .application
                .task_directory_reader();
            let value = reader.read().map_err(super::protocol::app_error)?;
            return serde_json::to_value(value).map_err(|e| RpcError::internal(e.to_string()));
        }
        if let Some(value) = self.workspace_edit(method, params)? {
            return Ok(value);
        }
        if method == "host.account_allowances" {
            return self.account_allowances(params);
        }
        let params = params
            .as_object()
            .ok_or_else(|| RpcError::bad_request("params must be an object"))?;
        if method == "host.stop" {
            self.shutdown.store(true, Ordering::SeqCst);
            return Ok(json!({"stopping": true}));
        }
        if method == "host.takeover" {
            return self.takeover(params);
        }
        if method == "host.restart_idle" {
            self.check_shutdown_instance(params)?;
            let busy = if params.get("for_exit").and_then(Value::as_bool) == Some(true) {
                ServeShared::has_running_work
            } else {
                |shared: &ServeShared| !shared.is_idle_for_takeover()
            };
            return self.stop_when_idle(busy);
        }
        if method == "host.describe" {
            return self.startup_description();
        }
        let mut projects = self.projects.lock().expect("host projects");
        if self.shutdown.load(Ordering::SeqCst) {
            return Err(RpcError::busy("host is shutting down"));
        }
        if method.starts_with("mcp.manage.") {
            return super::mcp_settings::dispatch(&mut projects.application, method, params);
        }
        if method.starts_with("plugin.") {
            return super::plugins::dispatch(&mut projects.application, method, params);
        }
        match method {
            "host.runtime_status" => {
                let busy = projects
                    .routes
                    .iter()
                    .filter(|(_, shared)| !shared.is_idle_for_takeover())
                    .map(|(id, _)| id)
                    .collect::<Vec<_>>();
                let running = projects
                    .routes
                    .iter()
                    .filter(|(_, shared)| shared.has_running_work())
                    .map(|(id, _)| id)
                    .collect::<Vec<_>>();
                let activity = projects
                    .routes
                    .iter()
                    .filter(|(_, shared)| !shared.is_idle_for_takeover())
                    .map(|(_, shared)| shared.quit_facts())
                    .collect::<Vec<_>>();
                Ok(json!({"instance_id": self.instance,
                    "product_version": crate::host_client::build_identity::product_version(),
                    "ready": busy.is_empty(), "busy_workspaces": busy,
                    "running_workspaces": running, "activity": activity}))
            }
            "workspace.list" => Ok(
                json!({"workspaces": projects.routes.iter().map(|(id, shared)| {
                let app = shared.app.lock().expect("application lock");
                json!({"id": id, "root": app.project().root(), "api_prefix": format!("/workspace/{id}")})
            }).collect::<Vec<_>>()}),
            ),
            "workspace.directory" => Ok(directory::read(&projects)),
            "workspace.open" => self.open(&mut projects, params),
            _ => Err(RpcError::bad_request("unknown host method")),
        }
    }

    fn account_allowances(&self, params: &Value) -> Result<Value, RpcError> {
        if !params.as_object().is_some_and(|params| params.is_empty()) {
            return Err(RpcError::bad_request("allowance query accepts no fields"));
        }
        if self.is_stopping() {
            return Err(RpcError::busy("host is shutting down"));
        }
        let _request = self
            .allowance_request
            .try_lock()
            .map_err(|_| RpcError::busy("allowance refresh in progress"))?;
        let reader = self
            .route("default")?
            .app
            .lock()
            .expect("application lock")
            .account_allowances()
            .map_err(super::protocol::app_error)?;
        serde_json::to_value(reader.refresh())
            .map_err(|error| RpcError::internal(error.to_string()))
    }

    fn check_shutdown_instance(
        &self,
        params: &serde_json::Map<String, Value>,
    ) -> Result<(), RpcError> {
        let expected = params
            .get("expected_instance_id")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::bad_request("expected_instance_id is required"))?;
        if expected != self.instance {
            return Err(RpcError::busy(
                "host instance changed; refresh before requesting shutdown",
            ));
        }
        Ok(())
    }

    fn takeover(&self, params: &serde_json::Map<String, Value>) -> Result<Value, RpcError> {
        self.check_shutdown_instance(params)?;
        let replacement = params
            .get("replacement_product_version")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::bad_request("replacement_product_version is required"))?;
        let order = crate::host_client::build_identity::compare_product_versions(
            replacement,
            crate::host_client::build_identity::product_version(),
        )
        .map_err(|_| RpcError::bad_request("replacement_product_version is invalid"))?;
        if order != std::cmp::Ordering::Greater {
            return Err(RpcError::bad_request(
                "replacement_product_version must be newer than the running host",
            ));
        }

        self.stop_when_idle(|shared| !shared.is_idle_for_takeover())
    }

    fn stop_when_idle(&self, busy: fn(&ServeShared) -> bool) -> Result<Value, RpcError> {
        let projects = self.projects.lock().expect("host projects");
        if self.shutdown.load(Ordering::SeqCst) {
            return Ok(json!({"stopping": true}));
        }
        let routes = projects.routes.values().cloned().collect::<Vec<_>>();
        let _mutations = routes
            .iter()
            .map(|shared| shared.rpc_mutations.lock().expect("project RPC mutation"))
            .collect::<Vec<_>>();
        if routes.iter().any(|shared| busy(shared)) {
            return Err(RpcError::busy(
                "host has active work; finish or cancel it before restarting",
            ));
        }
        for shared in &routes {
            shared.mark_shutting_down();
        }
        self.shutdown.store(true, Ordering::SeqCst);
        Ok(json!({"stopping": true}))
    }

    fn open(
        self: &Arc<Self>,
        projects: &mut Projects,
        params: &serde_json::Map<String, Value>,
    ) -> Result<Value, RpcError> {
        let path = params
            .get("root")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::bad_request("root is required"))?;
        let path = std::path::Path::new(path);
        if !path.is_absolute() {
            return Err(RpcError::bad_request("root must be absolute"));
        }
        let root = path
            .canonicalize()
            .map_err(|_| RpcError::not_found("project directory is unavailable"))?;
        for (id, shared) in &projects.routes {
            if shared
                .app
                .lock()
                .expect("application lock")
                .project()
                .root()
                .canonicalize()
                .ok()
                .as_ref()
                == Some(&root)
            {
                projects
                    .application
                    .restore_workspace_listing(&root)
                    .map_err(|error| RpcError::bad_request(error.to_string()))?;
                shared.touch();
                return Ok(json!({"id": id, "api_prefix": format!("/workspace/{id}")}));
            }
        }
        // A transport credential alone is not project trust. Consent is explicit.
        let authorize = match params.get("trust") {
            None | Some(Value::Bool(false)) => false,
            Some(Value::Bool(true)) => true,
            _ => return Err(RpcError::bad_request("trust must be a boolean")),
        };
        if !root.is_dir() {
            let message = crate::i18n::UiMessage::new("host.project_unavailable");
            return Err(
                RpcError::bad_request("project must be a directory").with_presentation(message)
            );
        }
        if !authorize
            && !projects
                .application
                .is_project_trusted(&Project::new(&root))
        {
            let message = crate::i18n::UiMessage::new("host.project_untrusted");
            return Err(RpcError::bad_request(message.english()).with_presentation(message));
        }
        if projects.routes.len() >= MAX_MOUNTED_PROJECTS {
            self.reclaim_one(projects)?;
        }
        let app = if authorize {
            projects
                .application
                .authorize_and_attach(Project::new(root), ProjectAuthorization::grant())
        } else {
            projects.application.attach(Project::new(root))
        }
        .map_err(|error| RpcError::bad_request(error.to_string()))?;
        projects
            .application
            .restore_workspace_listing(app.lock().expect("application lock").project().root())
            .map_err(|error| RpcError::bad_request(error.to_string()))?;
        let shared = self.shared_for(projects, app);
        let id = uuid::Uuid::new_v4().to_string();
        *shared
            .notification_scope
            .lock()
            .expect("notification scope") = id.clone();
        projects.routes.insert(id.clone(), shared);
        Ok(json!({"id": id, "api_prefix": format!("/workspace/{id}")}))
    }

    fn shared_for(
        self: &Arc<Self>,
        projects: &Projects,
        app: Arc<Mutex<TrustedProjectApplication>>,
    ) -> Arc<ServeShared> {
        let default = projects.routes.get("default").expect("default route");
        let mut shared = ServeShared::new(app, default.token.clone(), default.port);
        shared.queue_frames = default.queue_frames;
        let shared = Arc::new(shared);
        *shared.host.lock().expect("host link") = Arc::downgrade(self);
        shared.spawn_notice_forwarder();
        shared.spawn_automatic();
        shared.spawn_acp_continuation();
        shared
    }

    pub(super) fn annotate_worktrees(&self, result: &mut Value) {
        let Some(rows) = result["trees"].as_array_mut() else {
            return;
        };
        let projects = self.projects.lock().expect("host projects");
        for row in rows {
            let Some(path) = row["path"].as_str().map(Path::new) else {
                continue;
            };
            if row["removed"] == true {
                continue;
            }
            let active = projects.routes.values().any(|shared| {
                let root = shared
                    .app
                    .lock()
                    .expect("application lock")
                    .project()
                    .root()
                    .to_owned();
                root.starts_with(path) && shared.has_running_work()
            });
            row["running"] = json!(active);
        }
    }

    pub(super) fn with_worktree_removal(
        self: &Arc<Self>,
        path: &Path,
        validate: impl FnOnce() -> Result<(), RpcError>,
        remove: impl FnOnce() -> Result<Value, RpcError>,
    ) -> Result<Value, RpcError> {
        // workspace.open takes this same lock. It cannot mount the directory
        // between the activity check and the Git removal.
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut validate = Some(validate);
        loop {
            let mut projects = self.projects.lock().expect("host projects");
            let Some((id, exact)) = mounted_worktree_route(&projects, path) else {
                return remove();
            };
            if let Some(validate) = validate.take() {
                validate()?;
            }
            if !exact {
                return Err(worktree_mounted("worktree project is mounted"));
            }
            if self.reclaim_route(&mut projects, &id)? {
                if nested_worktree_route(&projects, path) {
                    return Err(worktree_mounted("a nested worktree project is mounted"));
                }
                return remove();
            }
            let idle = projects
                .routes
                .get(&id)
                .is_some_and(|shared| shared.is_idle_for_reclaim());
            drop(projects);
            if !idle || Instant::now() >= deadline {
                return Err(worktree_mounted("worktree project is mounted"));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    pub(crate) fn close(&self) -> Result<(), String> {
        self.shutdown.store(true, Ordering::SeqCst);
        let routes = self
            .projects
            .lock()
            .expect("host projects")
            .routes
            .values()
            .cloned()
            .collect::<Vec<_>>();
        for shared in &routes {
            shared.mark_shutting_down();
            shared.cancel_active_run();
            shared.app.lock().expect("application lock").close_acp();
            shared.clear_subscribers();
        }
        for shared in &routes {
            shared.drain_connections();
            shared.drain_workers();
        }
        drop(routes);
        let mut projects = self.projects.lock().expect("host projects");
        projects.routes.clear();
        projects
            .application
            .close()
            .map_err(|error| error.to_string())
    }
}

fn route_root_and_title(shared: &Arc<ServeShared>) -> (std::path::PathBuf, String) {
    let app = shared.app.lock().expect("application lock");
    let root = app.project().root().to_path_buf();
    let entry = app.workspace_directory_entry();
    let title = if entry.title.trim().is_empty() {
        path_display_name(&root)
    } else {
        entry.title
    };
    (root, title)
}

fn path_display_name(root: &Path) -> String {
    root.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("workspace")
        .to_owned()
}

fn unique_virtual_project_id(
    title: &str,
    fallback_id: Option<&str>,
    used: &mut std::collections::HashSet<String>,
) -> String {
    let mut slug: String = title
        .chars()
        .filter_map(|ch| {
            if ch.is_ascii_alphanumeric() {
                Some(ch.to_ascii_lowercase())
            } else if matches!(ch, '-' | '_' | ' ') {
                Some('-')
            } else {
                None
            }
        })
        .collect();
    slug = slug.trim_matches('-').to_owned();
    let base = if !slug.is_empty() && atlink_core::validate_project_id(&slug).is_ok() {
        slug
    } else if let Some(fb) = fallback_id
        && atlink_core::validate_project_id(fb).is_ok()
    {
        fb.to_owned()
    } else {
        format!("proj-{}", used.len() + 1)
    };
    if used.insert(base.clone()) {
        return base;
    }
    let mut suffix = 2usize;
    loop {
        let candidate = format!("{base}-{suffix}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        suffix += 1;
    }
}

fn worktree_mounted(message: &str) -> RpcError {
    RpcError::busy(message).with_presentation(crate::i18n::UiMessage::new("worktree.mounted"))
}

fn mounted_worktree_route(projects: &Projects, path: &Path) -> Option<(String, bool)> {
    let canonical = path.canonicalize().ok();
    projects.routes.iter().find_map(|(id, shared)| {
        let app = shared.app.lock().expect("application lock");
        let root = app.project().root();
        canonical
            .as_deref()
            .filter(|path| root.starts_with(path))
            .map(|path| (id.clone(), root == path))
    })
}

fn nested_worktree_route(projects: &Projects, path: &Path) -> bool {
    let canonical = path.canonicalize().ok();
    projects.routes.values().any(|shared| {
        let app = shared.app.lock().expect("application lock");
        canonical
            .as_ref()
            .is_some_and(|path| app.project().root().starts_with(path))
    })
}
