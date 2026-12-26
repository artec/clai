use crate::Project;
use crate::control_storage::ControlStorage;
use crate::control_storage::workspace::WorkspaceRecord;
use crate::model::{ModelConfig, ProviderCredentials, ProviderDescriptor};
use crate::plugin::Plugin;
use crate::presets::preset_by_id;
use crate::session::id::SessionId;
use crate::session::key::{ProjectKey, SessionKey};
use crate::session::persistence::JsonlCompression;
use crate::session::use_cases::{SessionService, SessionSummary, SessionView};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};

use super::*;

impl TrustedProjectApplication {
    #[cfg(test)]
    pub(crate) fn inject_session_persistence_faults(
        &self,
        hooks: crate::session::persistence::FaultHooks,
    ) {
        self.sessions.inject_persistence_faults(hooks);
    }

    #[cfg(test)]
    pub(crate) fn inject_next_wechat_chat_mapping_save_failure(&self) {
        self.control.inject_next_chat_mapping_save_failure();
    }

    #[cfg(test)]
    pub(crate) fn inject_next_admission_owner_scan_failure(&self) {
        self.sessions.inject_next_admission_owner_scan_failure();
    }

    #[cfg(test)]
    pub(crate) fn inject_next_session_quiesce_failure(&self) {
        self.sessions.inject_next_quiesce_failure();
    }

    pub fn draft_image_store(
        &self,
    ) -> Result<Arc<crate::draft::DraftImageStore>, ApplicationError> {
        self.draft_images.require()
    }

    pub(super) fn mount(
        project: Project,
        storage_root: PathBuf,
        authorize: bool,
        permission_modes: bool,
    ) -> Result<Self, ApplicationError> {
        Self::mount_with_providers(project, storage_root, authorize, None, permission_modes)
    }

    pub(super) fn mount_with_providers(
        project: Project,
        storage_root: PathBuf,
        authorize: bool,
        provider_plugins: Option<Vec<Arc<dyn Plugin>>>,
        permission_modes: bool,
    ) -> Result<Self, ApplicationError> {
        let storage = host_storage::HostStorage::open(&storage_root, authorize)?;
        Self::mount_in_host(
            project,
            storage,
            authorize,
            provider_plugins,
            permission_modes,
        )
    }

    pub(super) fn mount_in_host(
        project: Project,
        storage: Arc<host_storage::HostStorage>,
        authorize: bool,
        provider_plugins: Option<Vec<Arc<dyn Plugin>>>,
        permission_modes: bool,
    ) -> Result<Self, ApplicationError> {
        storage.trust_project(&project, authorize)?;
        let storage_root = storage.root().to_path_buf();
        let project = project
            .with_file_review(&storage_root)
            .map_err(|e| ApplicationError::new(format!("file recovery store: {e}")))?;
        let session_root = storage.session_root();
        let control = Arc::clone(&storage.control);
        // 4. Session service + Trusted Project scope.
        let session_service = Arc::new(
            SessionService::new(session_root, JsonlCompression::Zstd).map_err(session_error)?,
        );
        // ask-user 与 plugin-host 是 run 期间反复装/卸的项目级插槽；
        // Application 持有 typed clone，Composition 负责把它们接入插件树。
        let asker_slot = crate::interaction::AskUserSlot::shared();
        let plugin_host = crate::plugin_host::PluginHostBridge::shared();
        // 权限档位 cell 同时驱动策略和写围栏；Composition 只消费这一个
        // typed source，不复制会话恢复/切换语义。
        let permission_mode = Arc::new(std::sync::RwLock::new(
            crate::permission::PermissionMode::default(),
        ));
        let subscribers = Arc::new(Mutex::new(Vec::new()));
        let (composition, ports) = super::composition::TrustedProjectComposition::mount(
            super::composition::CompositionInput {
                lease: storage.lease.clone(),
                workflow: Arc::new(super::WorkflowState::default()),
                project: project.clone(),
                storage_root: storage_root.clone(),
                control: Arc::clone(&control),
                history_index: Arc::clone(&storage.history),
                job_capacity: Arc::clone(&storage.job_capacity),
                scheduler: Arc::clone(&storage.scheduler),
                sessions: Arc::clone(&session_service),
                provider_plugins,
                permission_modes,
                permission_mode: Arc::clone(&permission_mode),
                asker_slot: Arc::clone(&asker_slot),
                plugin_host: Arc::clone(&plugin_host),
                subscribers: Arc::clone(&subscribers),
            },
        )?;

        let mut application = Self::from_project_ports(
            project,
            storage,
            composition,
            ports,
            permission_mode,
            asker_slot,
            plugin_host,
            subscribers,
            permission_modes,
        );
        application.restore_mounted_project()?;
        application
            .host_storage
            .register_models(&application.monitor, &application.subscribers);
        Ok(application)
    }

    #[cfg(test)]
    pub(crate) fn tools_for_test(&self) -> &Arc<crate::tool::ToolRegistry> {
        &self.tools
    }

    #[allow(clippy::too_many_arguments)]
    fn from_project_ports(
        project: Project,
        storage: Arc<host_storage::HostStorage>,
        composition: composition::TrustedProjectComposition,
        ports: composition::ProjectPorts,
        permission_mode: Arc<std::sync::RwLock<crate::PermissionMode>>,
        asker_slot: Arc<crate::interaction::AskUserSlot>,
        plugin_host: Arc<crate::plugin_host::PluginHostBridge>,
        subscribers: Arc<Mutex<Vec<mpsc::Sender<ApplicationEvent>>>>,
        permission_modes: bool,
    ) -> Self {
        let canonical_root = development::canonical_root(&project);
        let control = Arc::clone(&storage.control);
        let language_startup_notice = Arc::new(Mutex::new(ports.language_startup_diagnostic));
        Self {
            development: ports.development,
            project: project.clone(),
            composition,
            sessions: ports.sessions,
            control,
            draft_images: crate::application::DraftImages(ports.draft_images),
            config: ports.config,
            web: ports.web,
            history: ports.history,
            jobs: ports.jobs,
            scheduler: ports.scheduler,
            providers: ports.providers,
            circuit_breaker: run_execution::failover::ModelCircuitBreaker::default(),
            tools: ports.tools,
            tool_pipeline: ports.tool_pipeline,
            prompts: ports.prompts,
            dynamic_instructions: InstructionPort(ports.dynamic_instructions),
            process_service: ports.process_service,
            plan_mode: ports.plan_mode,
            workflow: ports.workflow,
            tool_access: ports.tool_access,
            view_image: ImageToolPort(ports.view_image),
            skills: ports.skills,
            skill_catalog: ports.skill_catalog,
            invoked_skill: None,
            memory: ports.memory,
            goal: ports.goal,
            task: ports.task,
            subagents: ports.subagents,
            commands: ports.commands,
            agent: ports.agent,
            mcp_status: ports.mcp_status,
            monitor: ports.monitor,
            compactor: ports.compactor,
            pruner: ports.pruner,
            output_shield: ports.output_shield,
            image_offload: ports.image_offload,
            todo: ports.todo,
            titler: ports.titler,
            utility: ports.utility,
            deepseek: ports.deepseek,
            followups: Arc::new(Mutex::new(Default::default())),
            run_activity: Arc::new(Mutex::new(Default::default())),
            steer_receptions: Arc::new(Default::default()),
            title_worker: None,
            subscribers,
            language_startup_notice,
            canonical_root,
            workspace_id: None,
            selection: None,
            fresh_session_open: true,
            emitted_request_header: None,
            startup_diagnostic: None,
            transient_inputs: Default::default(),
            active_run: None,
            active_remote_route: None,
            active_compaction: None,
            active_vision_probe: None,
            permission_mode,
            permission_modes_enabled: permission_modes,
            asker_slot,
            plugin_host,
            host_storage: storage,
            #[cfg(any(test, feature = "test-support"))]
            fail_next_run_spawn: false,
            #[cfg(test)]
            fail_next_run_start_receive: false,
        }
    }

    fn restore_mounted_project(&mut self) -> Result<(), ApplicationError> {
        // 5. 进入工作区（§4.4）：realpath 命中注册表 → 恢复该工作区自己
        //    的当前会话；未命中 = 待注册（首条耐久会话落盘时惰性建区）。
        self.load_workspace_selection()?;
        if let Some(diagnostic) = self
            .memory
            .as_ref()
            .and_then(|memory| memory.take_diagnostic())
        {
            self.startup_diagnostic = match self.startup_diagnostic.take() {
                Some(existing) => Some(format!("{existing}; {diagnostic}")),
                None => Some(diagnostic),
            };
        }
        // 会话边界（mount 恢复）之后对齐档位 cell：恢复的会话用自己的
        // fold，Fresh 回落默认——绝不携带上一个进程的任何档位。
        self.reseed_permission_mode_from_session();
        if let (Some(titler), Some(utility)) = (&self.titler, &self.utility) {
            self.title_worker = Some(TitleWorker::spawn(
                Arc::clone(titler),
                Arc::clone(&self.sessions),
                Arc::clone(&self.subscribers),
                self.host_storage.root().to_path_buf(),
                utility.clone(),
            )?);
        }
        // B9 迁移腿（INV-M3 升级腿）：旧世界的唯一自定义持久化形态是
        // 单槽 model_state——档案注册表出现前切走即丢。挂载时把
        // `preset=None 且 endpoint 非空` 的存量态自动转为第一个档案；
        // 预设态永不迁移；注册表非空时幂等跳过（用户删光档案后活动态
        // 已被回退为出厂默认——endpoint 为空，同样不触发）。
        self.ensure_custom_profile_migration()?;

        Ok(())
    }

    /// B9：旧单槽自定义态 → 档案 #1（一次性迁移，见调用点注释）。
    fn ensure_custom_profile_migration(&self) -> Result<(), ApplicationError> {
        let profiles = self.list_model_profiles()?;
        if !profiles.is_empty() {
            return Ok(());
        }
        let Some((config, credentials)) = self.config.load_model_state().map_err(store_error)?
        else {
            return Ok(());
        };
        if config.preset.is_some() || config.endpoint.trim().is_empty() {
            return Ok(());
        }
        self.save_model_profile("Custom", &config, &credentials)?;
        // F-B9-1：迁移建档即接管活动指针——迁移档案就是当前活动态，
        // Custom 列表的 ● 必须落在它身上（save_model_profile 不动
        // 指针，显式设置）。
        self.set_active_model_profile(Some("Custom"))
    }

    /// 进入工作区并恢复现场（§4.4）：realpath 命中注册表 → 记录内
    /// `activeSessionId` 是恢复源；未命中 → 待注册（内存 Fresh，零写盘）。
    /// 不可恢复的指针（日志缺失/损坏）不改控制面——内存回退 Fresh，
    /// 诊断经 startup_diagnostic 由前端取走；下一次成功命令替换指针
    /// （与旧世界的语义一致）。
    fn load_workspace_selection(&mut self) -> Result<(), ApplicationError> {
        // 挂载期抢救诊断（撕裂残件改名等）一次性并入。
        let salvage = self.control.take_salvage_diagnostics();
        let path = self.canonical_root.to_string_lossy().into_owned();
        let entered: Option<(String, WorkspaceRecord)> = self
            .control
            .enter_workspace(&path)
            .map_err(|error| ApplicationError::new(error.to_string()))?;
        self.workspace_id = entered.as_ref().map(|(id, _)| id.clone());
        if !salvage.is_empty() && self.startup_diagnostic.is_none() {
            self.startup_diagnostic = Some(salvage.join("; "));
        }
        let pointer = entered
            .and_then(|(_, record)| record.active_session_id)
            .map(SessionId::new);
        match pointer {
            Some(id) => {
                let key = self.session_key(&id);
                match self.sessions.resume_windowed(&key) {
                    Ok(view) => {
                        self.selection = Some(id.clone());
                        self.fresh_session_open = true;
                        self.emitted_request_header = self.sessions.last_request_header();
                        self.restore_instruction_sources();
                        self.restore_todo_from(&view);
                        // The active replay/projection caches retain the full
                        // fold. Frontends choose a full or tail snapshot later,
                        // so mount never creates a second full transcript copy.
                    }
                    Err(error) => {
                        // 缺失/损坏：不修控制行，逻辑回退 Fresh；诊断经
                        // startup_diagnostic 由前端在订阅后取走（挂载时
                        // 订阅者列表还为空，广播必然丢失）。
                        self.selection = None;
                        let _ = self.sessions.quiesce_active();
                        let diagnostic = format!(
                            "workspace session {id} could not be loaded: {error}; \
                             start fresh with /new or pick another with /resume"
                        );
                        self.startup_diagnostic = match self.startup_diagnostic.take() {
                            Some(existing) => Some(format!("{existing}; {diagnostic}")),
                            None => Some(diagnostic),
                        };
                    }
                }
            }
            None => {
                self.selection = None;
            }
        }
        Ok(())
    }

    pub(super) fn session_key(&self, id: &SessionId) -> SessionKey {
        SessionKey {
            project: self.project_key(),
            id: id.clone(),
        }
    }

    /// request/header dedupe (catalog §2.7): the first dispatch of a
    /// session appends `initial` (fresh) or `resume` (reopened); an
    /// unchanged header appends nothing; a changed one appends `change`.
    /// Pure on purpose — the bookkeeping happens only after the run
    /// actually prepared (a spawn/prepare failure must not mark a header
    /// emitted that never reached the log; third-pass finding S1).
    pub(super) fn request_header_reason(
        &self,
        header: &Value,
        previous: Option<&Value>,
    ) -> Option<&'static str> {
        let Some(previous) = previous else {
            return Some("initial");
        };
        if self.fresh_session_open {
            return Some("resume");
        }
        // Compare the durable shape. The protected system prompt has its own
        // surface event, and the recorder compares the prepared snapshot.
        (previous != &crate::session::recorder::persisted_request_header(header))
            .then_some("change")
    }

    pub(super) fn project_key(&self) -> ProjectKey {
        // MP-1 §4.4：bucket 从 realpath 规范形正向编码——与 workspace
        // path 的编码是同一函数（收编反查的正向匹配面）。
        let cwd = self.canonical_root.to_string_lossy().into_owned();
        ProjectKey::from_cwd(&cwd)
    }

    pub fn memory_add(
        &self,
        scope: crate::memory::MemoryScope,
        content: &str,
        source: Option<&str>,
    ) -> Result<crate::memory::MemoryRecord, ApplicationError> {
        self.memory_service()?
            .add(scope, content, source)
            .map_err(ApplicationError::new)
    }

    pub fn memory_update(
        &self,
        id: &str,
        expected_revision: u64,
        content: &str,
    ) -> Result<crate::memory::MemoryRecord, ApplicationError> {
        self.memory_service()?
            .update(id, expected_revision, content)
            .map_err(ApplicationError::new)
    }

    pub fn memory_delete(
        &self,
        id: &str,
        expected_revision: u64,
    ) -> Result<crate::memory::MemoryRecord, ApplicationError> {
        self.memory_service()?
            .delete(id, expected_revision)
            .map_err(ApplicationError::new)
    }

    pub fn memory_get(
        &self,
        id: &str,
    ) -> Result<Option<crate::memory::MemoryHit>, ApplicationError> {
        self.memory_service()?
            .get(id)
            .map_err(ApplicationError::new)
    }

    pub fn memory_list(
        &self,
        scope: Option<crate::memory::MemoryScope>,
    ) -> Result<Vec<crate::memory::MemoryHit>, ApplicationError> {
        self.memory_service()?
            .list(scope)
            .map_err(ApplicationError::new)
    }

    pub fn goal(&self) -> Result<Option<crate::goal::GoalView>, ApplicationError> {
        self.goal
            .as_ref()
            .map_or_else(|| crate::goal::historical(&self.sessions), |s| s.current())
            .map_err(ApplicationError::new)
    }

    pub fn goal_create(
        &self,
        objective: &str,
        acceptance: crate::goal::GoalAcceptance,
        limits: crate::goal::GoalLimits,
        arm: bool,
    ) -> Result<crate::goal::GoalView, ApplicationError> {
        self.goal_service()?;
        self.reject_session_switch_while_busy()?;
        self.check_goal_task_exclusion()?;
        if arm {
            self.check_goal_activation()?;
        }
        self.goal_service()?
            .create(objective, acceptance, limits, arm)
            .map_err(ApplicationError::new)
    }

    pub fn goal_arm(
        &self,
        expected_revision: u64,
    ) -> Result<crate::goal::GoalView, ApplicationError> {
        self.goal_service()?;
        self.reject_session_switch_while_busy()?;
        self.check_goal_activation()?;
        self.goal_service()?
            .arm(expected_revision)
            .map_err(ApplicationError::new)
    }

    pub fn goal_edit(
        &self,
        expected_revision: u64,
        objective: &str,
    ) -> Result<crate::goal::GoalView, ApplicationError> {
        self.goal_service()?;
        self.reject_session_switch_while_busy()?;
        self.goal_service()?
            .edit_objective(expected_revision, objective)
            .map_err(ApplicationError::new)
    }

    pub fn goal_pause(
        &self,
        expected_revision: u64,
    ) -> Result<crate::goal::GoalView, ApplicationError> {
        self.goal_service()?;
        self.reject_session_switch_while_busy()?;
        let result = self
            .goal_service()?
            .pause(expected_revision)
            .map_err(ApplicationError::new);
        if result.is_ok() {
            self.cancel_workflow_continuation();
        }
        result
    }

    pub fn goal_resume(
        &self,
        expected_revision: u64,
    ) -> Result<crate::goal::GoalView, ApplicationError> {
        self.goal_service()?;
        self.reject_session_switch_while_busy()?;
        self.check_goal_task_exclusion()?;
        self.goal_service()?
            .resume(expected_revision)
            .map_err(ApplicationError::new)
    }

    pub fn goal_complete(
        &self,
        expected_revision: u64,
        summary: &str,
    ) -> Result<crate::goal::GoalView, ApplicationError> {
        self.goal_service()?;
        self.reject_session_switch_while_busy()?;
        let result = self
            .goal_service()?
            .complete_human(expected_revision, summary)
            .map_err(ApplicationError::new);
        if result.is_ok() {
            self.cancel_workflow_continuation();
        }
        result
    }

    pub fn goal_clear(&self, expected_revision: u64) -> Result<(), ApplicationError> {
        self.goal_service()?;
        self.reject_session_switch_while_busy()?;
        let result = self
            .goal_service()?
            .clear(expected_revision)
            .map_err(ApplicationError::new);
        if result.is_ok() {
            self.cancel_workflow_continuation();
        }
        result
    }

    pub fn subagents_enabled(&self) -> bool {
        self.subagents
            .as_ref()
            .is_some_and(|service| service.enabled(self.sessions.active_id().as_ref()))
    }

    pub fn set_subagents_enabled(&self, enabled: bool) -> Result<(), ApplicationError> {
        self.reject_session_switch_while_busy()?;
        self.subagent_service()?
            .set_enabled(self.sessions.active_id().as_ref(), enabled)
            .map_err(ApplicationError::new)
    }

    fn restore_todo_from(&mut self, view: &SessionView) {
        if let Some(todo_service) = &self.todo {
            todo_service.restore(
                Some(view.header.id.clone()),
                &view
                    .todos
                    .iter()
                    .map(|(content, status)| crate::plugins::services::TodoEntry {
                        content: content.clone(),
                        status: crate::plugins::services::TodoStatus::parse(status)
                            .unwrap_or(crate::plugins::services::TodoStatus::Pending),
                    })
                    .collect::<Vec<_>>(),
            );
        }
    }

    fn restore_instruction_sources(&mut self) {
        if let Err(error) = self
            .dynamic_instructions
            .restore_from_header(self.emitted_request_header.as_ref())
        {
            let diagnostic = format!("project instructions could not restore: {error}");
            self.startup_diagnostic = match self.startup_diagnostic.take() {
                Some(existing) => Some(format!("{existing}; {diagnostic}")),
                None => Some(diagnostic),
            };
        }
    }

    pub fn project(&self) -> &Project {
        &self.project
    }

    /// Mount-time diagnostic, if any (consumed once by the frontend).
    pub fn startup_diagnostic(&self) -> Option<&str> {
        self.startup_diagnostic.as_deref()
    }

    /// 当前权限档位（TUI 指示器/弹框用）。Classic 模式（exec）下返回
    /// 值无行为意义——策略不读 cell。
    pub fn permission_mode(&self) -> crate::permission::PermissionMode {
        *self.permission_mode.read().expect("permission mode lock")
    }

    /// 活跃会话 journal 的已提交水位（最后一帧 durable seq；无活跃
    /// 会话为 `None`）。只读访问器——serve 的 `session.info.last_seq`
    /// 与 `subscribed.last_seq` 竞态自检据此读水位（PWA-2 §1 事实的
    /// 门面转发；seq 语义见 run_journal `committed_seq`）。
    pub fn committed_seq(&self) -> Option<u64> {
        self.sessions
            .journal()
            .ok()
            .and_then(|journal| journal.committed_seq())
    }

    /// 切换权限档位：下一次权限检查生效（P3）。档位是会话属性——活跃
    /// 会话存在时向其 journal 追加 `sandbox/mode` 事件（append + flush 为
    /// commit point，checkpoint 仅为可重建缓存；DSH setSandboxMode 对应物），resume/重启随日志恢复；
    /// 同值切换零事件；无活跃会话（首条消息前）只改内存 cell，该值在
    /// `prepare_run` 物化时落为出生档（PS7）。有活跃会话时以 durable
    /// journal commit 为发布点：append/flush 任一步失败都不改变内存 cell；
    /// commit 后 checkpoint 刷新失败是可恢复降级，不能反报升级失败。
    pub fn set_permission_mode(
        &self,
        mode: crate::permission::PermissionMode,
    ) -> Result<(), ApplicationError> {
        if !self.permission_modes_enabled {
            self.publish_permission_mode(mode);
            return Ok(());
        }
        match self.sessions.record_permission_mode(mode) {
            Ok(_) => {
                self.publish_permission_mode(mode);
                Ok(())
            }
            Err(error) => Err(session_error(error)),
        }
    }

    fn publish_permission_mode(&self, mode: crate::permission::PermissionMode) {
        let mut current = self.permission_mode.write().expect("permission mode lock");
        if *current != mode {
            self.plugin_host.invalidate_network_context();
            *current = mode;
        }
    }

    /// Current core state, including an unmaterialized session's birth intent.
    pub fn plan_mode_active(&self) -> bool {
        self.plan_state().active
    }

    /// Read-only preflight also used by headless before rejecting interactive runs.
    pub fn check_goal_activation(&self) -> Result<(), ApplicationError> {
        self.check_goal_task_exclusion()?;
        if self.plan_mode_active() {
            return Err(ApplicationError::new(
                "exit plan mode first (/plan off) before arming the goal",
            ));
        }
        Ok(())
    }

    pub fn goal_run_message(&self) -> String {
        if self.plan_state().approved.is_some() {
            "Goal run started — approved plan will be injected".into()
        } else {
            "Goal run started".into()
        }
    }

    /// Enter or leave Plan Mode at an idle application boundary.
    pub fn set_plan_mode(&mut self, active: bool) -> Result<(), ApplicationError> {
        let service = self.plan_service()?.clone();
        let changed = self.plan_mode_active() != active;
        if self
            .active_run
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
        {
            return Err(ApplicationError::new(
                "cannot change Plan Mode while a run is active",
            ));
        }
        if self
            .active_compaction
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
        {
            return Err(ApplicationError::new(
                "cannot change Plan Mode while a compaction is active",
            ));
        }
        if active && self.goal()?.is_some_and(|goal| goal.armed) {
            return Err(ApplicationError::new(
                "disarm the goal first (/goal pause) before entering Plan Mode",
            ));
        }
        if self.sessions.active_id().is_some() {
            service.set_pending_birth(false);
            service.set_durable(active).map_err(session_error)?;
        } else {
            if !self.permission_modes_enabled {
                return Err(ApplicationError::new(
                    "Plan Mode needs an active session in headless mode",
                ));
            }
            service.set_pending_birth(active);
        }
        if changed {
            self.cancel_workflow_continuation();
        }
        Ok(())
    }

    /// 把档位 cell 对齐到活跃会话自己的 journal fold；无活跃会话或该
    /// 会话从未记录过档位（遗留会话）回落编译期默认（PS1/PS3）。只在
    /// 会话边界调用：mount 恢复、/resume 切换安装之后。同会话快速路径
    /// 不调——journal 写失败的内存档位不在此被静默回滚。
    pub(super) fn reseed_permission_mode_from_session(&self) {
        self.view_image.clear_external_grants();
        if !self.permission_modes_enabled {
            return;
        }
        let mode = self.sessions.permission_mode_state().unwrap_or_default();
        self.publish_permission_mode(mode);
    }

    pub fn snapshot(&mut self) -> Result<ProjectSnapshot, ApplicationError> {
        self.snapshot_with_history_limit(None)
            .map(|window| window.snapshot)
    }

    /// Project snapshot for a windowed transcript frontend. Only the newest
    /// message-aligned page is materialized; the full replay remains owned by
    /// SessionService for later page requests and non-windowed consumers.
    pub fn snapshot_tail(
        &mut self,
        max_messages: usize,
    ) -> Result<crate::application::HistoryWindow<ProjectSnapshot>, ApplicationError> {
        self.snapshot_with_history_limit(Some(max_messages))
    }

    fn snapshot_with_history_limit(
        &mut self,
        max_messages: Option<usize>,
    ) -> Result<crate::application::HistoryWindow<ProjectSnapshot>, ApplicationError> {
        let (config, credentials) = self.model_state()?;
        if let Some(monitor) = &self.monitor {
            monitor.configure(config.clone(), credentials.clone());
        }
        let (transcript, replay, replay_has_more, usage, input_history, session_id) =
            match self.sessions.active_id() {
                Some(id) => {
                    let inputs = self.sessions.recent_inputs(500).map_err(session_error)?;
                    let (transcript, replay, replay_has_more, usage) = match max_messages {
                        Some(max_messages) => {
                            let (page, usage) = self
                                .sessions
                                .history_active_with_usage(None, max_messages)
                                .map_err(session_error)?;
                            (Vec::new(), page.events, page.has_more, usage)
                        }
                        None => {
                            let transcript =
                                self.sessions.transcript_lines().map_err(session_error)?;
                            let (replay, usage) = self
                                .sessions
                                .replay_active_with_usage()
                                .map_err(session_error)?;
                            (transcript, replay, false, usage)
                        }
                    };
                    (transcript, replay, replay_has_more, usage, inputs, Some(id))
                }
                None => (
                    Vec::new(),
                    Vec::new(),
                    false,
                    crate::session::use_cases::UsageStats::default(),
                    Vec::new(),
                    None,
                ),
            };
        Ok(crate::application::HistoryWindow {
            snapshot: ProjectSnapshot {
                builtin_availability: self.builtin_availability(),
                session_id,
                session_title: self.effective_session_title(),
                transcript,
                replay,
                input_history,
                session_usage: usage.session,
                usage_routes: usage.routes,
                last_request_usage: usage.last_request,
                provider_descriptors: self.providers.descriptors(&credentials),
                config,
                credentials,
                mcp: McpStatusDto::from(self.mcp_status.as_ref()),
            },
            has_more: replay_has_more,
        })
    }

    /// Return a message-aligned backwards page for the active local session.
    /// The session core owns replay reuse and incremental catch-up; frontends
    /// only choose the exclusive cursor and page size.
    pub fn session_history(
        &self,
        before_seq: Option<u64>,
        max_messages: usize,
    ) -> Result<crate::session::use_cases::SessionHistoryPage, ApplicationError> {
        self.sessions
            .history_active(before_seq, max_messages)
            .map_err(session_error)
    }

    pub(crate) fn session_message_outline(
        &self,
    ) -> Result<Vec<crate::application::MessageOutlineDto>, ApplicationError> {
        self.sessions
            .message_outline_active()
            .map(|items| {
                items
                    .into_iter()
                    .map(|item| crate::application::MessageOutlineDto {
                        renderable: item.renderable,
                        time_ms: item.time_ms,
                        seq: item.seq,
                        turn: item.turn,
                        role: item.role,
                        preview: item.preview,
                    })
                    .collect()
            })
            .map_err(session_error)
    }

    pub fn current_session_id(&self) -> Option<SessionId> {
        self.sessions.active_id()
    }

    /// 前端图片读取的唯一应用边界：附件 id 必须先由当前会话的耐久
    /// 内容块证明可达，SessionService 再 no-follow 打开固定长度 reader。
    /// 这里不接收或返回路径，因此 serve/PWA 无法借该接口扩大本机文件
    /// 读取权限。
    pub(crate) fn open_current_attachment(
        &self,
        attachment_id: &str,
    ) -> Result<crate::session::use_cases::ActiveAttachmentReader, ApplicationError> {
        self.sessions
            .open_active_attachment(attachment_id)
            .map_err(session_error)
    }

    /// 当前会话的 effective 标题（title 投影：显式标题事件，否则首条
    /// 用户消息派生）。`ProjectSnapshot::session_title` 的即时版——
    /// fallback 标题是投影派生、不产生事件，前端在 run 结束等时机
    /// 主动拉取（对抗审计 2026-08-19：此前只有快照/事件两路，新会话
    /// 的 fallback 右标题直到 LLM 命名前不可见）。
    pub fn session_title(&self) -> Option<String> {
        self.effective_session_title()
    }

    /// 当前 MCP 状态快照（前端 `/mcp` 视图的数据源）。挂载完成前返回
    /// 默认值（0 configured），不阻塞、不触发重连。
    pub fn mcp_status(&self) -> McpStatusDto {
        McpStatusDto::from(self.mcp_status.as_ref())
    }

    /// 面向应用壳的轻量只读快照：增量追平用量折叠，不克隆 transcript/replay，
    /// 不返回 credentials，不配置 monitor，也不改变任何会话状态。
    pub fn workbench_snapshot(&self) -> Result<crate::WorkbenchSnapshot, ApplicationError> {
        let (config, credentials) = self.model_state()?;
        let usage = self.sessions.active_usage().map_err(session_error)?;
        let root = self.canonical_root.clone();
        let display = self.workspace_directory_entry();
        Ok(crate::WorkbenchSnapshot {
            builtin_availability: self.builtin_availability(),
            monitor_status: self
                .monitor
                .as_ref()
                .and_then(|monitor| monitor.snapshot(&config, &credentials)),
            route_usage: usage
                .route_bucket_for(&config.protocol.to_string(), &config.model)
                .map(|(_, bucket)| bucket.clone()),
            last_request_usage: usage.last_request,
            project: crate::WorkbenchProjectSnapshot {
                root,
                name: display.title,
                workspace_id: display.project_id,
            },
            session: crate::WorkbenchSessionSnapshot {
                id: self.current_session_id(),
                summary: self.workbench_conversation_summary()?,
                title: self.workbench_session_title()?,
                committed_seq: self.committed_seq(),
                recent_inputs: self
                    .sessions
                    .recent_inputs(crate::WORKBENCH_RECENT_INPUTS_LIMIT)
                    .map_err(session_error)?,
            },
            model: crate::WorkbenchModelSnapshot {
                vendor: config.vendor(),
                protocol: config.protocol,
                model: config.model.clone(),
                preset: config.preset.clone(),
                active_profile: self.active_model_profile()?,
                thinking_level: crate::effective_thinking_level(&config),
                max_context_tokens: config.max_context_tokens,
                overrides: config.overrides,
                run_token_budget: config.run_token_budget.unwrap_or(0),
                image_input: config.capabilities.accepts_image_input(),
            },
            permission_mode: self.permission_mode(),
            plan_mode_active: self.plan_mode_active(),
            goal_armed: self.goal()?.is_some_and(|goal| goal.armed),
            mcp: self.mcp_status(),
        })
    }

    fn workbench_conversation_summary(
        &self,
    ) -> Result<
        Option<crate::session::catalog::conversation_summary::ConversationSummary>,
        ApplicationError,
    > {
        // When the utility plugin is absent or its setting is off, the
        // saved summary remains session metadata without being exposed.
        if self.title_worker.is_none() || !self.utility_settings_view()?.summary_enabled {
            return Ok(None);
        }
        self.sessions.conversation_summary().map_err(session_error)
    }

    /// 注入下一次 run worker spawn 失败（A-03 不变量的测试钩）。
    #[cfg(any(test, feature = "test-support"))]
    pub fn fail_next_run_spawn_for_test(&mut self) {
        self.fail_next_run_spawn = true;
    }

    /// Close the worker-start receiver after the worker has spawned but
    /// before the durable prelude is delivered. This deterministically
    /// exercises the post-commit channel-failure contract.
    #[cfg(test)]
    pub(crate) fn fail_next_run_start_receive_for_test(&mut self) {
        self.fail_next_run_start_receive = true;
    }

    #[cfg(test)]
    pub(crate) fn todo_snapshot_for_test(&self) -> Vec<(String, &'static str)> {
        self.todo
            .as_ref()
            .map(|service| {
                service
                    .snapshot()
                    .into_iter()
                    .map(|entry| (entry.content, entry.status.as_str()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// INV-T3：活动 Run 或压缩期间拒绝会话切换（new/switch）。
    pub(super) fn reject_session_switch_while_busy(&self) -> Result<(), ApplicationError> {
        if self
            .active_run
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
        {
            return Err(ApplicationError::presented(crate::i18n::UiMessage::new(
                "session.switch_run_active",
            )));
        }
        if self
            .active_compaction
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
        {
            return Err(ApplicationError::presented(crate::i18n::UiMessage::new(
                "session.switch_compaction_active",
            )));
        }
        Ok(())
    }

    /// 持久化当前会话指针（记录内 `activeSessionId` + `global.active*`
    /// 同步）。未注册 + 置位 = 调用序错误（物化路径先 `ensure_registered`）；
    /// 未注册 + 清位 = 惰性 no-op（无记录可写）。§4.6：读写全程在同一把
    /// 控制面互斥内——原 per-project revision CAS 的守护对象由单写者
    /// 模型结构性覆盖。
    pub(super) fn persist_selection(
        &mut self,
        session: Option<&SessionId>,
    ) -> Result<(), ApplicationError> {
        let Some(workspace_id) = self.workspace_id.clone() else {
            if session.is_some() {
                return Err(ApplicationError::new(
                    "internal: session selection before workspace registration",
                ));
            }
            return Ok(());
        };
        self.control
            .set_workspace_selection(&workspace_id, session.map(|id| id.as_str()))
            .map_err(|error| ApplicationError::new(error.to_string()))
    }

    /// 惰性建区（§4.4-2）：首条耐久会话落盘/恢复旧会话时注册工作区。
    /// 收编清单 = `list_sessions`（bucket 扫描 + header cwd 证词），按
    /// （创建时间, id）确定性排序——旧世界遗留会话原位入账。
    pub(super) fn ensure_registered(&mut self) -> Result<(), ApplicationError> {
        if self.workspace_id.is_some() {
            return Ok(());
        }
        let summaries = self.list_sessions()?;
        let mut ids: Vec<(String, i64)> = summaries
            .iter()
            .map(|summary| (summary.id.as_str().to_owned(), summary.created_at_ms))
            .collect();
        ids.sort();
        let path = self.canonical_root.to_string_lossy().into_owned();
        let title = self
            .canonical_root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.clone());
        let workspace_id = self
            .control
            .register_workspace(
                &path,
                &title,
                &ids.into_iter().map(|(id, _)| id).collect::<Vec<_>>(),
            )
            .map_err(|error| ApplicationError::new(error.to_string()))?;
        // 注册即刷新该工作区的投影缓存（收编清单就是列表行）。
        let _ = self.control.update_projcache(&workspace_id, &summaries);
        self.workspace_id = Some(workspace_id);
        Ok(())
    }

    /// `/new`：指针持久化到 Fresh 后发布空内存态。懒会话——首条
    /// prompt 前什么都不落盘、也不起 writer。两阶段（审计 P1-08）：
    /// 指针写失败时旧会话原样保留；指针写成功后旧会话的清理失败也不
    /// 会让指针与内存分叉（Fresh + 无活动会话是自洽状态）。
    pub fn new_session(&mut self) -> Result<(), ApplicationError> {
        self.reject_pending_input_session_switch()?;
        self.persist_selection(None)?;
        self.selection = None;
        let quiesce = self.sessions.quiesce_active().map_err(session_error);
        self.fresh_session_open = true;
        self.emitted_request_header = None;
        self.restore_instruction_sources();
        if let Some(plan) = &self.plan_mode {
            plan.reset_for_new();
        }
        if let Some(goal) = &self.goal {
            goal.reset_for_new();
        }
        if let Some(subagents) = &self.subagents {
            subagents.session_boundary();
        }
        // SC-2：武装的显式技能调用不跨会话（与附件草稿同纪律）。
        self.clear_session_transient_inputs();
        // 新会话从默认档起步：上一个会话的档位绝不跨 /new 携带（PS1
        // 的进程内变体）；物化前 /perm 的选择仍是出生档（PS7）。
        if self.permission_modes_enabled {
            self.publish_permission_mode(crate::permission::PermissionMode::default());
        }
        if let Some(todo_service) = &self.todo {
            todo_service.restore(None, &[]);
        }
        quiesce.map_err(ApplicationError::with_selection_changed)
    }

    /// Copy the current session's completed turns into a new session in this
    /// workspace, then open that session. The source conversation stays intact.
    pub fn fork_workspace_session(&mut self) -> Result<SessionSnapshot, ApplicationError> {
        self.reject_pending_input_session_switch()?;
        self.reject_session_switch_while_busy()?;
        let source_id = self.current_session_id().ok_or_else(|| {
            ApplicationError::presented(crate::i18n::UiMessage::new("command.fork_needs_turn"))
        })?;
        let source = self.session_key(&source_id);
        let id = SessionId::generate();
        let target = crate::session::key::SessionKey {
            project: source.project.clone(),
            id: id.clone(),
        };
        self.sessions
            .fork_workspace_session(&source, target)
            .map_err(|error| match error {
                crate::session::persistence::SessionError::NotFound(_) => {
                    ApplicationError::presented(crate::i18n::UiMessage::new(
                        "command.fork_needs_turn",
                    ))
                }
                other => session_error(other),
            })?;
        self.switch_session(id)
    }

    pub fn list_sessions(&self) -> Result<Vec<SessionSummary>, ApplicationError> {
        let mut summaries = self
            .sessions
            .list_sessions(&self.project_key())
            .map_err(session_error)?;
        self.organize_summaries(&mut summaries);
        // 投影缓存顺势刷新（纯缓存，best-effort——事实源在会话日志）。
        if let Some(workspace_id) = &self.workspace_id {
            let _ = self.control.update_projcache(workspace_id, &summaries);
        }
        Ok(summaries)
    }

    /// 工作区枚举（MP-1 §5：多项目地基 API——v1 无 UI 消费方，
    /// PWA/桌面端面板立项时消费）。
    pub fn workspaces(&self) -> Result<Vec<WorkspaceInfo>, ApplicationError> {
        Ok(self
            .control
            .workspace_infos()
            .into_iter()
            .map(|(id, record)| WorkspaceInfo {
                id,
                path: record.path,
                title: record.title,
                session_ids: record.session_ids,
                active_session_id: record.active_session_id,
            })
            .collect())
    }

    /// `global.activeWorkspaceId` 指向的工作区（恢复现场读；可能不是
    /// 本进程当前的工作区——全局现场与当前进程位置是两个概念）。
    pub fn active_workspace(&self) -> Result<Option<WorkspaceInfo>, ApplicationError> {
        Ok(self
            .control
            .active_workspace()
            .map(|(id, record)| WorkspaceInfo {
                id,
                path: record.path,
                title: record.title,
                session_ids: record.session_ids,
                active_session_id: record.active_session_id,
            }))
    }

    pub(crate) fn rewind_revision(
        &self,
        id: &SessionId,
        seq: u64,
    ) -> Result<Option<(String, u64)>, ApplicationError> {
        if self.current_session_id().as_ref() != Some(id)
            || self.reject_pending_input_session_switch().is_err()
            || self.pending_inputs().interrupting
            || self.plan_mode_active()
            // Keep unfinished goals fenced. A completed goal in the retained
            // prefix is safe; the journal gate still refuses goal events in the tail.
            || self
                .goal()?
                .is_some_and(|goal| goal.armed || goal.state.phase != crate::goal::GoalPhase::Complete)
            || self.task_state()?.is_some()
            || self.has_schedule_rules(Some(id.as_str()))?
            || self.library_references_tail(id, seq.saturating_sub(1))?
        {
            return Ok(None);
        }
        let candidate = self
            .sessions
            .rewind_revision(&self.session_key(id), seq)
            .map_err(session_error)?;
        if let Some((_, turn)) = &candidate
            && let Some(review) = self.project.file_review()
            && !review
                .empty_turn(id.as_str(), *turn)
                .map_err(|e| ApplicationError::new(e.to_string()))?
        {
            return Ok(None);
        }
        Ok(candidate)
    }

    pub(crate) fn rewind_last_turn(
        &mut self,
        id: &SessionId,
        seq: u64,
        revision: &str,
    ) -> Result<(), ApplicationError> {
        let (_, turn) = self
            .rewind_revision(id, seq)?
            .filter(|(current, _)| current == revision)
            .ok_or_else(|| ApplicationError::new("session tail is no longer eligible"))?;
        if let Some(review) = self.project.file_review() {
            review
                .discard_empty_turn(id.as_str(), turn)
                .map_err(|e| ApplicationError::new(e.to_string()))?;
        }
        let view = self
            .sessions
            .rewind_tail(&self.session_key(id), seq, revision);
        // The log can have changed even when publication durability is uncertain.
        self.emitted_request_header = self.sessions.last_request_header();
        self.restore_instruction_sources();
        self.clear_session_transient_inputs();
        let view = view.map_err(|error| {
            let changed = self
                .sessions
                .rewind_revision(&self.session_key(id), seq)
                .ok()
                .flatten()
                .is_none_or(|(current, _)| current != revision);
            let error = session_error(error);
            if changed {
                error.with_selection_changed()
            } else {
                error
            }
        })?;
        self.restore_todo_from(&view);
        Ok(())
    }

    /// `/resume`：两阶段可回滚切换（审计 P1-08）。
    ///
    /// 1. **Prepare** the target completely — admission + cold restore,
    ///    then arm an unpublished writer so physical recovery, projection
    ///    catch-up, and view construction all finish while the old session
    ///    stays active. The resume seed is deliberately withheld.
    ///    A missing, corrupt, or capability-unsupported target fails HERE,
    ///    leaving the workspace pointer and the in-memory session
    ///    untouched.
    /// 2. **Commit** the workspace pointer (register the workspace first
    ///    if this is its first durable session). A failed write aborts
    ///    with the old session still active.
    /// 3. **Swap**: quiesce the old session, then perform an infallible
    ///    in-memory install and release the withheld resume seed.
    pub fn switch_session(&mut self, id: SessionId) -> Result<SessionSnapshot, ApplicationError> {
        self.switch_session_with_history_limit(id, None)
            .map(|window| window.snapshot)
    }

    /// Switch sessions while materializing only the newest replay page for a
    /// windowed frontend. The prepare scan remains single-pass and the active
    /// replay cache remains complete; only the duplicate return view is slim.
    pub fn switch_session_tail(
        &mut self,
        id: SessionId,
        max_messages: usize,
    ) -> Result<crate::application::HistoryWindow<SessionSnapshot>, ApplicationError> {
        self.switch_session_with_history_limit(id, Some(max_messages))
    }

    fn switch_session_with_history_limit(
        &mut self,
        id: SessionId,
        max_messages: Option<usize>,
    ) -> Result<crate::application::HistoryWindow<SessionSnapshot>, ApplicationError> {
        self.reject_pending_input_session_switch()?;
        let staged = self
            .sessions
            .stage_resume(&self.session_key(&id))
            .map_err(|error| {
                if matches!(
                    error,
                    crate::session::persistence::SessionError::NotFound(_)
                ) {
                    ApplicationError::not_found(format!(
                        "session {id} does not exist in this project"
                    ))
                } else {
                    session_error(error)
                }
            })?;
        if self.sessions.active_id().as_ref() == Some(&id) {
            let (transcript, replay, replay_has_more, usage) = match max_messages {
                Some(max_messages) => {
                    let (page, usage) = self
                        .sessions
                        .history_active_with_usage(None, max_messages)
                        .map_err(session_error)?;
                    (Vec::new(), page.events, page.has_more, usage)
                }
                None => {
                    let (replay, usage) = self
                        .sessions
                        .replay_active_with_usage()
                        .map_err(session_error)?;
                    (
                        self.sessions.transcript_lines().map_err(session_error)?,
                        replay,
                        false,
                        usage,
                    )
                }
            };
            return Ok(crate::application::HistoryWindow {
                snapshot: SessionSnapshot {
                    id,
                    session_title: self.effective_session_title(),
                    transcript,
                    replay,
                    session_usage: usage.session,
                    usage_routes: usage.routes,
                    last_request_usage: usage.last_request,
                    input_history: self.sessions.recent_inputs(500).map_err(session_error)?,
                },
                has_more: replay_has_more,
            });
        }
        // Finish every fallible storage operation before committing the
        // workspace pointer. A lost CAS closes this empty, unpublished
        // writer and leaves the old active session untouched.
        let armed = match max_messages {
            Some(_) => self.sessions.arm_session_windowed(staged),
            None => self.sessions.arm_session(staged),
        }
        .map_err(session_error)?;
        // Phase 2: commit the pointer (first durable activation in an
        // unregistered workspace also registers it — the target session
        // is by definition adopting-ready).
        let commit = self.ensure_registered().and_then(|()| {
            if let Some(workspace_id) = self.workspace_id.clone() {
                self.control
                    .append_session_to_workspace(&workspace_id, id.as_str())
                    .map_err(|error| ApplicationError::new(error.to_string()))?;
            }
            self.persist_selection(Some(&id))
        });
        if let Err(commit_error) = commit {
            return match self.sessions.discard_armed(armed) {
                Ok(()) => Err(commit_error),
                Err(close_error) => Err(ApplicationError::new(format!(
                    "{commit_error}; staged session close failed: {close_error}"
                ))),
            };
        }
        self.selection = Some(id.clone());
        // Phase 3: swap. A quiesce failure after the committed pointer is
        // reported, but the already-armed target still installs so control
        // and memory do not diverge.
        let quiesce = self.sessions.quiesce_active().map_err(session_error);
        let view = self.sessions.install_armed(armed);
        // 会话边界：新安装的会话带自己的档位（fold ?? 默认）——上一个
        // 会话的档位绝不跨 resume 携带（PS1，即用户报告的泄漏 bug）。
        self.reseed_permission_mode_from_session();
        self.fresh_session_open = true;
        // Dedupe authority: whatever the log already holds.
        self.emitted_request_header = self.sessions.last_request_header();
        self.restore_instruction_sources();
        self.installed_session_features();
        // SC-2：武装的显式技能调用不跨会话（与附件草稿同纪律）。
        self.clear_session_transient_inputs();
        self.restore_todo_from(&view);
        let input_history = self
            .sessions
            .recent_inputs(500)
            .map_err(session_error)
            .map_err(ApplicationError::with_selection_changed)?;
        quiesce.map_err(ApplicationError::with_selection_changed)?;
        let (transcript, replay, replay_has_more, usage) = match max_messages {
            Some(max_messages) => {
                let (page, usage) = self
                    .sessions
                    .history_active_with_usage(None, max_messages)
                    .map_err(session_error)
                    .map_err(ApplicationError::with_selection_changed)?;
                (Vec::new(), page.events, page.has_more, usage)
            }
            None => (view.transcript, view.replay, false, view.usage),
        };
        Ok(crate::application::HistoryWindow {
            snapshot: SessionSnapshot {
                id,
                session_title: self.effective_session_title(),
                transcript,
                replay,
                session_usage: usage.session,
                usage_routes: usage.routes,
                last_request_usage: usage.last_request,
                input_history,
            },
            has_more: replay_has_more,
        })
    }

    /// Effective 会话标题（title 投影：显式标题事件，否则首条用户消息
    /// 派生；无会话/空会话 None）。`session_title` 快照字段与
    /// `ApplicationEvent::TitleUpdated` 的唯一数据源。
    fn effective_session_title(&self) -> Option<String> {
        self.sessions.title_state().0
    }

    fn workbench_session_title(&self) -> Result<Option<String>, ApplicationError> {
        let (title, explicit_seq) = self.sessions.title_state();
        if explicit_seq.is_some() || self.sessions.active_turns().map_err(session_error)? > 0 {
            Ok(title)
        } else {
            Ok(None)
        }
    }

    /// `/rename` 门槛查询（N4）：当前会话是否有显式标题事件（LLM 已
    /// 命名，或此前已改名）。无活动会话同样 false。
    pub fn session_has_explicit_title(&self) -> bool {
        self.sessions.title_state().1.is_some()
    }

    pub fn model_state(&self) -> Result<(ModelConfig, ProviderCredentials), ApplicationError> {
        let (config, credentials) = self
            .config
            .load_model_state()
            .map_err(store_error)?
            .unwrap_or_else(|| {
                let config = ModelConfig::default();
                let credentials = ProviderCredentials::for_protocol(config.protocol);
                (config, credentials)
            });
        let mut config = config.normalized();
        super::model_settings::apply_kimi_tier(&mut config, self.control.kimi_tier());
        Ok((config, credentials))
    }

    pub fn save_model_state(
        &self,
        config: &ModelConfig,
        credentials: &ProviderCredentials,
    ) -> Result<(), ApplicationError> {
        let _update = self
            .host_storage
            .model_updates
            .lock()
            .expect("model updates");
        self.save_model_state_locked(config, credentials)
    }

    pub(super) fn save_model_state_locked(
        &self,
        config: &ModelConfig,
        credentials: &ProviderCredentials,
    ) -> Result<(), ApplicationError> {
        self.config
            .save_model_state(config, credentials)
            .map_err(store_error)?;
        // INV-VK1：输入即记忆——已知厂商且 key 非空时顺带写入厂商 key
        // 记忆库（空 key 不抹掉已记忆值）；`Other` 端点不入库（自定义
        // 端点互不相干，绝不互相串 key）。失败不回滚主状态：记忆库是
        // 增益，主保存已成功。
        if let Some(vendor) = crate::presets::vendor_credential_slot(&config.endpoint)
            && credentials
                .value(0)
                .is_some_and(|value| !value.trim().is_empty())
        {
            let _ = self.config.upsert_vendor_key(vendor, credentials);
        }
        self.host_storage.publish_models(config, credentials);
        // ControlStorage clears the pointer in the same commit as the state.
        Ok(())
    }

    /// 厂商 key 记忆库查询（INV-VK2）：切换模型时按目标端点的厂商回填
    /// 已记住的 key；`Other` 端点恒 None。
    pub fn vendor_key(
        &self,
        protocol: crate::model::ModelProtocol,
        endpoint: &str,
    ) -> Option<ProviderCredentials> {
        let vendor = crate::presets::vendor_credential_slot(endpoint)?;
        self.config.load_vendor_key(vendor, protocol).ok().flatten()
    }

    pub fn provider_descriptors(
        &self,
        credentials: &ProviderCredentials,
    ) -> Vec<ProviderDescriptor> {
        self.providers.descriptors(credentials)
    }

    pub fn save_model_profile(
        &self,
        name: &str,
        config: &ModelConfig,
        credentials: &ProviderCredentials,
    ) -> Result<(), ApplicationError> {
        let _update = self
            .host_storage
            .model_updates
            .lock()
            .expect("model updates");
        self.save_model_profile_locked(name, config, credentials)
    }

    pub(super) fn save_model_profile_locked(
        &self,
        name: &str,
        config: &ModelConfig,
        credentials: &ProviderCredentials,
    ) -> Result<(), ApplicationError> {
        self.config
            .save_profile(name, config, credentials)
            .map_err(store_error)?;
        let (config, credentials) = self.model_state()?;
        self.host_storage.publish_models(&config, &credentials);
        Ok(())
    }

    pub fn load_model_profile(
        &self,
        name: &str,
    ) -> Result<Option<(ModelConfig, ProviderCredentials)>, ApplicationError> {
        self.config.load_profile(name).map_err(store_error)
    }

    pub fn list_model_profiles(
        &self,
    ) -> Result<Vec<crate::control_storage::ModelProfileSummary>, ApplicationError> {
        self.config.list_profiles().map_err(store_error)
    }

    pub fn delete_model_profile(&self, name: &str) -> Result<(), ApplicationError> {
        let _update = self
            .host_storage
            .model_updates
            .lock()
            .expect("model updates");
        self.config.delete_profile(name).map_err(store_error)?;
        let (config, credentials) = self.model_state()?;
        self.host_storage.publish_models(&config, &credentials);
        Ok(())
    }

    /// B9（INV-M2）：激活一个档案 = 原子换装 (config, credentials)——
    /// 加载档案行、写入单槽活动态、指针指向档案。档案行自身不动
    /// （INV-M3：切换永不销毁档案数据）。档案不存在 → Ok(None)。
    pub fn activate_model_profile(
        &self,
        name: &str,
    ) -> Result<Option<(ModelConfig, ProviderCredentials)>, ApplicationError> {
        let _update = self
            .host_storage
            .model_updates
            .lock()
            .expect("model updates");
        let Some((config, credentials)) =
            self.config.activate_profile(name).map_err(store_error)?
        else {
            return Ok(None);
        };
        if let Some(vendor) = crate::presets::vendor_credential_slot(&config.endpoint)
            && credentials
                .value(0)
                .is_some_and(|value| !value.trim().is_empty())
        {
            let _ = self.config.upsert_vendor_key(vendor, &credentials);
        }
        self.host_storage.publish_models(&config, &credentials);
        Ok(Some((config, credentials)))
    }

    /// B9（INV-M3）：删除档案——删的是活动档案时活动指针回退：仍有
    /// 档案 → 激活首个；一个不剩 → 活动态重置为出厂默认（与全新安装
    /// 同态，绝不残留已删除档案的 config/key）。
    pub fn delete_model_profile_with_fallback(&self, name: &str) -> Result<(), ApplicationError> {
        let _update = self
            .host_storage
            .model_updates
            .lock()
            .expect("model updates");
        self.config
            .delete_profile_with_fallback(name)
            .map_err(store_error)?;
        let (config, credentials) = self.model_state()?;
        self.host_storage.publish_models(&config, &credentials);
        Ok(())
    }

    pub fn active_model_profile(&self) -> Result<Option<String>, ApplicationError> {
        self.config.active_profile().map_err(store_error)
    }

    pub fn set_active_model_profile(&self, name: Option<&str>) -> Result<(), ApplicationError> {
        let _update = self
            .host_storage
            .model_updates
            .lock()
            .expect("model updates");
        self.config.set_active_profile(name).map_err(store_error)?;
        let (config, credentials) = self.model_state()?;
        self.host_storage.publish_models(&config, &credentials);
        Ok(())
    }

    pub fn subscribe(&self, sender: mpsc::Sender<ApplicationEvent>) {
        if let Ok(mut subscribers) = self.subscribers.lock() {
            subscribers.push(sender.clone());
        }
        if let Ok(mut pending) = self.language_startup_notice.lock()
            && let Some(message) = pending.take()
        {
            let _ = sender.send(ApplicationEvent::LanguageIntelligenceNotice { message });
        }
        let Some(monitor) = &self.monitor else {
            return;
        };
        monitor.subscribe(sender);
        // Attached clients need monitoring without invoking the standalone
        // terminal's heavyweight snapshot path. Configure is idempotent for
        // an unchanged endpoint/account; another frontend does not refetch.
        if let Ok((config, credentials)) = self.model_state() {
            monitor.configure(config, credentials);
        }
    }

    pub fn refresh_monitor(&self) {
        if let Some(monitor) = &self.monitor {
            monitor.refresh();
        }
    }
}

impl TrustedProjectApplication {
    /// 分发一条斜杠命令（INV-C1：前端触达命令的唯一路径）。解析 →
    /// 查注册表 → 参数裁决（INV-C6）→ 处理器；outcome 由调用方渲染。
    /// dispatch 全程不构造 run/model 请求（INV-C5）、不生产 `command/*`
    /// 日志事件（INV-C7——持久效果由处理器调用的门面方法既有词表承载）。
    pub fn dispatch_command(
        &mut self,
        input: &str,
    ) -> Result<crate::command::CommandOutcome, crate::command::CommandError> {
        let (name, args) = crate::command::parse_command_input(input)?;
        if name == "update" && !self.sessions.is_legacy_read_only() {
            return Err(crate::command::CommandError::NotFound {
                input: input.to_owned(),
            });
        }
        // 条目是 owned 快照（handler 为 Arc 拷贝），查表的可变借用在此
        // 结束，处理器才能拿 `&mut self`。
        let entry =
            self.commands
                .lookup(&name)
                .ok_or_else(|| crate::command::CommandError::NotFound {
                    input: input.to_owned(),
                })?;
        if !args.is_empty() && !entry.takes_args {
            return Err(crate::command::CommandError::TakesNoArguments { name: entry.name });
        }
        // A4-4（W1-28）：扩展 handler 的 panic 被隔离为 Failed——对齐
        // run worker / 插件 mount 的 catch_unwind 先例，TUI 线程不崩、
        // 核心锁不毒化（`&mut self` 经 AssertUnwindSafe 借出，panic 后
        // 不再触碰 self）。
        let handler = entry.handler.clone();
        let args = args.to_owned();
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            handler.run(self, &args)
        })) {
            Ok(result) => result,
            Err(payload) => Err(crate::command::CommandError::Failed {
                message: format!(
                    "command `/{}` handler panicked: {}",
                    name,
                    crate::plugin::panic_message(payload)
                ),
            }),
        }
    }

    /// 命令目录（INV-C4：帮助表与未知命令提示的唯一事实源）。
    pub fn command_catalog(&self) -> Vec<crate::command::CommandInfo> {
        self.commands
            .catalog()
            .into_iter()
            .filter(|entry| entry.name != "update" || self.sessions.is_legacy_read_only())
            .collect()
    }

    pub fn session_is_read_only(&self) -> bool {
        self.sessions.is_read_only()
    }

    pub fn session_is_legacy_read_only(&self) -> bool {
        self.sessions.is_legacy_read_only()
    }

    pub fn update_legacy_session(&mut self) -> Result<(), ApplicationError> {
        self.reject_session_switch_while_busy()?;
        let view = self.sessions.upgrade_active().map_err(session_error)?;
        self.reseed_permission_mode_from_session();
        self.fresh_session_open = true;
        self.emitted_request_header = self.sessions.last_request_header();
        self.restore_instruction_sources();
        self.restore_todo_from(&view);
        Ok(())
    }

    /// `/skill`（无参）列表投影（SC-2）：当前三层 catalog 的
    /// display-ready 条目加发现诊断，与 `/context` 同一 fresh 快照来源。
    pub fn skills_overview(&self) -> Result<SkillsOverviewDto, ApplicationError> {
        let snapshot = self.skills_snapshot()?;
        Ok(SkillsOverviewDto {
            entries: snapshot
                .entries
                .iter()
                .map(|entry| SkillEntryDto {
                    name: entry.name.clone(),
                    source: entry.source.as_str().to_owned(),
                    requires_execution: entry.requires_execution,
                    description: entry.description.clone(),
                })
                .collect(),
            diagnostics: super::context::skill_diagnostics_dto(&snapshot),
        })
    }

    /// `/skill <name>`（SC-2，INV-SC-4）：武装"下一次提交的消息携带该
    /// 技能指令"。只校验名字在当前 catalog——正文解析发生在 run 边界，
    /// 针对 run 冻结 catalog（stale 即拒绝），armed 位本身不持久化。
    /// 返回来源层名供确认提示。
    pub fn arm_skill(&mut self, name: &str) -> Result<&'static str, ApplicationError> {
        self.skills_service()?;
        let snapshot = self.skills_snapshot()?;
        let Some(entry) = snapshot.entries.iter().find(|entry| entry.name == name) else {
            let mut candidates: Vec<&str> = snapshot
                .entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect();
            candidates.sort_unstable();
            let total = candidates.len();
            candidates.truncate(12);
            let mut listed = candidates.join(", ");
            if total > candidates.len() {
                listed.push_str(&format!(", +{} more", total - candidates.len()));
            }
            return Err(ApplicationError::new(format!(
                "unknown skill `{name}`; available skills: {listed}"
            )));
        };
        let source = entry.source.as_str();
        self.invoked_skill = Some(name.to_owned());
        Ok(source)
    }

    /// `/context` 的只读一瞥（SC-2）：不消费武装位（消费只属于 run 边
    /// 界）。解析失败以诊断形式回报，不把估算整体打红。
    pub(super) fn peek_invoked_skill(
        &self,
        snapshot: &crate::skills::SkillCatalogSnapshot,
    ) -> (
        Option<crate::skills::InvokedSkill>,
        Option<super::ContextSkillDiagnostic>,
    ) {
        let Some(name) = self.invoked_skill.as_deref() else {
            return (None, None);
        };
        let Some(service) = &self.skills else {
            return (None, None);
        };
        match service.resolve_invoked(snapshot, name) {
            Ok(skill) => (Some(skill), None),
            Err(message) => (
                None,
                Some(super::ContextSkillDiagnostic {
                    source: "invocation".into(),
                    name: Some(name.to_owned()),
                    kind: "unavailable".into(),
                    message,
                }),
            ),
        }
    }

    pub fn close(mut self) -> Result<(), ApplicationError> {
        self.close_inner()
    }

    fn close_inner(&mut self) -> Result<(), ApplicationError> {
        self.close_acp();
        self.steer_receptions.close();
        self.transient_inputs.queue.release_all_reception_holds();
        if let Some(utility) = &self.utility {
            utility.revoke();
        }
        let mut errors = Vec::new();
        if let Some(service) = &self.development
            && let Err(error) = service.close()
        {
            errors.push(error);
        }
        // 先停止一切会话事件生产者（run → 压缩 → 标题 worker），再
        // flush 会话与 checkpoint——标题 worker 仍持有 SessionService，
        // 迟到的自动命名若在 quiesce 之后写入会被静默丢弃。
        if let Some(handle) = self.active_run.take() {
            handle.cancel();
            if let Err(error) = handle.join() {
                errors.push(error.to_string());
            }
        }
        if let Some(handle) = self.active_compaction.take() {
            handle.cancel();
            if let Err(error) = handle.join() {
                errors.push(error.to_string());
            }
        }
        if let Some(worker) = self.title_worker.as_mut()
            && let Err(error) = worker.shutdown()
        {
            errors.push(error.to_string());
        }
        if let Some(jobs) = &self.jobs
            && let Err(error) = jobs.close()
        {
            errors.push(error.presentation().english());
        }
        if let Some(utility) = &self.utility
            && let Err(error) = utility.close()
        {
            errors.push(error);
        }
        if let Err(error) = self.flush_input_references() {
            errors.push(error.to_string());
        }
        if let Err(error) = self.sessions.quiesce_active() {
            errors.push(format!("session quiesce failed: {error}"));
        }
        if let Err(error) = self.composition.close() {
            errors.push(error.to_string());
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(ApplicationError::new(format!(
                "application close failed: {}",
                errors.join("; ")
            )))
        }
    }
}

/// 按激活模型算厂商专属 MCP 包（GLM Coding Plan 四件套，2026-08-19）：
/// 端点识别走 `preset.apply` 后的 vendor，凭据取当前 key。密钥只进
/// 内存（插件挂载期合并，用户 mcp.json 同名条目优先），不落盘。
/// 读不到模型状态/无 key/非 GLM 一律空包——MCP 挂载永不因此失败。
pub(super) fn glm_mcp_pack_from_control(
    control: &Arc<ControlStorage>,
) -> Vec<(String, crate::mcp::client::McpServerConfig)> {
    let Some((mut config, credentials)) = control.load_model_state().ok().flatten() else {
        return Vec::new();
    };
    if let Some(preset) = config.preset.as_deref().and_then(preset_by_id) {
        preset.apply(&mut config);
    }
    let Some(entry) = crate::presets::GlmCodingEntry::from_gateway(&config.endpoint) else {
        return Vec::new();
    };
    let api_key = credentials.value(0).unwrap_or_default().trim();
    if api_key.is_empty() {
        return Vec::new();
    }
    crate::mcp::client::glm_mcp_pack(entry, api_key)
}

impl Drop for TrustedProjectApplication {
    fn drop(&mut self) {
        let _ = self.close_inner();
    }
}
