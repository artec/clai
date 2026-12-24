//! Run-owned process sessions with bounded transient output.

use crate::sandbox::{SandboxFacts, SandboxRequest, SandboxService};
use crate::{CancelToken, Project};
use command_group::CommandGroup;
#[cfg(not(windows))]
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
mod background;
mod capture;
pub(crate) use background::BackgroundPlan;
mod direct;
mod error;
pub(crate) use error::ProcessError;
mod failures;
mod launch;
pub(crate) mod launch_path;
mod outcome;
mod playwright;
mod playwright_json;
mod receipt;
mod recovery;
mod supervised_child;
mod terminal;
#[cfg(unix)]
mod terminate;
pub use supervised_child::SupervisedChild;
#[cfg(unix)]
pub(crate) use supervised_child::reap_until;
#[cfg(unix)]
pub(crate) use terminate::exited_without_reaping;
pub(crate) mod verification;
pub(crate) use capture::capture_command;
pub(crate) use capture::{Captured, capture_command_cancellable};
pub(crate) use outcome::{CommandOutcome, classify_tool_error};
pub(crate) use receipt::{Format, VerificationSpec, invocation_digest};

/// Non-interactive process group. A windowless Windows host must not let a
/// console-subsystem child such as `git.exe` allocate its own terminal.
pub(crate) fn spawn_group(
    command: &mut std::process::Command,
) -> std::io::Result<command_group::GroupChild> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

        // The group builder replaces the flags on Command when it spawns.
        command.group().creation_flags(CREATE_NO_WINDOW).spawn()
    }
    #[cfg(not(windows))]
    {
        command.group_spawn()
    }
}

const STREAM_RING_BYTES: usize = 256 * 1024;
const MANAGED_STDOUT_RING_BYTES: usize = 4 * 1024 * 1024 + 64 * 1024;
const MANAGED_STDERR_RING_BYTES: usize = 256 * 1024;
const MAX_MANAGED_STDIN_WRITE_BYTES: usize = 4 * 1024 * 1024 + 64 * 1024;
const MAX_ACTIVE_PROCESSES: usize = 8;
const MAX_COMPLETED_PROCESSES: usize = 64;
const MAX_MANAGED_STDIO_PROCESSES: usize = 2;
pub(crate) const MAX_STDIN_WRITE_BYTES: usize = 256 * 1024;
const DRAIN_GRACE: Duration = Duration::from_secs(1);
const KILL_GRACE: Duration = Duration::from_millis(500);
const JOIN_GRACE: Duration = Duration::from_secs(5);

/// Bounded infrastructure probe routed through the process module so sandbox
/// providers never grow a second ad-hoc spawn implementation. This is not a
/// model job and carries no project authority.
// 唯一消费者是 macOS 的 seatbelt 探测；其他平台的 provider 落地后再放宽。
#[cfg(any(target_os = "macos", windows))]
pub(crate) fn probe_command(
    program: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<std::process::ExitStatus, String> {
    let mut process = std::process::Command::new(program);
    process
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let mut child = spawn_group(&mut process)
        .map_err(|error| format!("process probe spawn failed: {error}"))?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(None) => {
                let _ = terminate_group(&mut child);
                return Err("process probe timed out".into());
            }
            Err(error) => {
                let _ = terminate_group(&mut child);
                return Err(format!("process probe wait failed: {error}"));
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn compile_rust_test_helper(source: &Path, output: &Path) -> Result<(), String> {
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("create Rust test-helper output directory: {error}"))?;
    }
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| OsString::from("rustc"));
    let result = std::process::Command::new(rustc)
        .arg("--edition=2024")
        .arg(source)
        .arg("-o")
        .arg(output)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
        .map_err(|error| format!("compile Rust test helper: {error}"))?;
    if result.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&result.stderr);
    let mut detail = stderr.chars().take(4096).collect::<String>();
    if stderr.chars().count() > 4096 {
        detail.push('…');
    }
    Err(format!(
        "compile Rust test helper failed with {}: {detail}",
        result.status
    ))
}

#[derive(Clone, Copy)]
pub(crate) struct ProcessLimits {
    pub max_lifetime: Duration,
    pub idle_timeout: Duration,
    pub stdin_write_timeout: Duration,
}

impl Default for ProcessLimits {
    fn default() -> Self {
        Self {
            max_lifetime: Duration::from_secs(30 * 60),
            idle_timeout: Duration::from_secs(10 * 60),
            stdin_write_timeout: Duration::from_secs(5),
        }
    }
}

#[derive(Clone)]
struct PipedSpawnOptions {
    verification: Option<receipt::Context>,
    limits: ProcessLimits,
    stdout_capacity: usize,
    stderr_capacity: usize,
    strip_credential_env: bool,
    isolated_env: Option<Vec<(OsString, OsString)>>,
    background_scratch: Option<PathBuf>,
}

impl Default for PipedSpawnOptions {
    fn default() -> Self {
        Self {
            verification: None,
            limits: ProcessLimits::default(),
            stdout_capacity: STREAM_RING_BYTES,
            stderr_capacity: STREAM_RING_BYTES,
            strip_credential_env: false,
            isolated_env: None,
            background_scratch: None,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ProcessStart {
    pub command: String,
    pub workdir: Option<String>,
    pub tty: bool,
    pub network: bool,
    pub sandbox: SandboxRequest,
}

#[derive(Clone, Debug)]
pub(crate) struct ManagedStdioStart {
    pub server_id: String,
    pub program: OsString,
    pub args: Vec<OsString>,
}

#[derive(Clone)]
pub(crate) struct ManagedStdioLease {
    key: String,
    shared: Arc<ManagedStdioShared>,
}

struct ManagedStdioShared {
    entry: Arc<ProcessEntry>,
    stdout_cursor: Mutex<u64>,
}

impl ManagedStdioLease {
    pub(crate) fn write_all(&self, bytes: &[u8]) -> Result<(), String> {
        self.shared
            .entry
            .write_stdin_bounded(bytes, MAX_MANAGED_STDIN_WRITE_BYTES)
            .map_err(|_| "managed stdio write failed".to_owned())
    }

    pub(crate) fn read_stdout(&self, wait: Duration, max_bytes: usize) -> Result<Vec<u8>, String> {
        let mut cursor = self
            .shared
            .stdout_cursor
            .lock()
            .expect("managed stdout cursor");
        self.shared
            .entry
            .read_stdout_raw(&mut cursor, wait, max_bytes)
    }

    // 仅 macOS 门控的 seatbelt/LSP 测试读取 stderr 快照。
    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn stderr_tail(&self) -> Vec<u8> {
        self.shared.entry.stderr_snapshot_raw()
    }

    pub(crate) fn terminate(&self) {
        self.shared.entry.request_terminate();
    }

    pub(crate) fn terminal_output(
        &self,
        limit: usize,
    ) -> (String, bool, Option<serde_json::Value>) {
        use serde_json::json;
        let entry = &self.shared.entry;
        let state = entry.state.lock().expect("process entry lock");
        let mut bytes = state.stdout.snapshot();
        bytes.extend(state.stderr.snapshot());
        let mut truncated = bytes.len() > limit
            || !state.stdout.starts_line_at(0)
            || !state.stderr.starts_line_at(0);
        let mut text = String::from_utf8_lossy(&bytes).into_owned();
        if text.len() > limit {
            truncated = true;
            let mut start = text.len() - limit;
            while !text.is_char_boundary(start) {
                start += 1;
            }
            text.drain(..start);
        }
        let status = state
            .terminal
            .as_ref()
            .map(|terminal| json!({"exitCode":terminal.exit_code,"signal":terminal.signal}));
        (text, truncated, status)
    }

    pub(crate) fn sandbox_facts(&self) -> SandboxFacts {
        self.shared.entry.sandbox.clone()
    }

    pub(crate) fn is_terminal(&self) -> bool {
        self.shared.entry.is_terminal()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ProcessOutput {
    pub failure_context: Option<serde_json::Value>,
    pub verification_receipt: Option<serde_json::Value>,
    pub direct: bool,
    pub verification_witness: serde_json::Value,
    pub verification_failed: bool,
    pub verification_zero: bool,
    pub command_outcome: CommandOutcome,
    pub session_id: u64,
    pub command: String,
    pub tty: bool,
    pub running: bool,
    pub stdout: String,
    pub stderr: String,
    pub pty: String,
    pub stdout_bytes: usize,
    pub stderr_bytes: usize,
    pub pty_bytes: usize,
    pub stdout_lossy: bool,
    pub stderr_lossy: bool,
    pub pty_lossy: bool,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
    pub pty_truncated: bool,
    pub output_truncated: bool,
    pub exit_code: Option<i32>,
    pub signal: Option<String>,
    pub timed_out: bool,
    pub cancelled: bool,
    pub terminated: bool,
    pub sandbox: SandboxFacts,
    pub sandbox_denied: bool,
    pub sandbox_unavailable: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ProcessNotice {
    pub session_id: u64,
    pub exit_code: Option<i32>,
    pub signal: Option<String>,
    pub timed_out: bool,
    pub cancelled: bool,
    pub terminated: bool,
}

type NoticeSink = Arc<dyn Fn(ProcessNotice) + Send + Sync>;

#[derive(Clone)]
struct RunOwner {
    generation: u64,
    session_id: String,
    cancel: CancelToken,
}

struct ServiceState {
    generation: u64,
    next_process_id: u64,
    owner: Option<RunOwner>,
    entries: HashMap<u64, Arc<ProcessEntry>>,
    managed: HashMap<String, Arc<ManagedStdioShared>>,
    closed: bool,
}

pub(crate) struct PreparedStdin {
    generation: u64,
    level: crate::sandbox::SandboxLevel,
    pub(crate) facts: SandboxFacts,
    pub(crate) eligible: bool,
}

pub(crate) struct PreparedProcess {
    stdin_pipe: bool,
    verification: Option<receipt::Context>,
    owner: RunOwner,
    workdir: PathBuf,
    pub(crate) planned: crate::sandbox::PlannedCommand,
}

impl PreparedProcess {
    pub(crate) fn with_stdin_pipe(mut self, open: bool) -> Self {
        self.stdin_pipe = open;
        self
    }

    pub(crate) fn working_directory(&self) -> &Path {
        &self.workdir
    }
}

pub(crate) struct ProcessService {
    project: Project,
    sandbox: Arc<SandboxService>,
    limits: ProcessLimits,
    state: Mutex<ServiceState>,
    notice_sink: Mutex<Option<NoticeSink>>,
    background: bool,
    #[cfg(test)]
    pub(crate) fail_background_after_spawn: AtomicBool,
    #[cfg(test)]
    pub(crate) fail_next_cleanup: AtomicBool,
}

impl ProcessService {
    pub(crate) fn new(project: Project, sandbox: Arc<SandboxService>) -> Self {
        Self::with_limits(project, sandbox, ProcessLimits::default())
    }

    fn with_limits(
        mut project: Project,
        sandbox: Arc<SandboxService>,
        limits: ProcessLimits,
    ) -> Self {
        project.roots = sandbox.roots_source();
        Self {
            project,
            sandbox,
            limits,
            state: Mutex::new(ServiceState {
                generation: 0,
                next_process_id: 1,
                owner: None,
                entries: HashMap::new(),
                managed: HashMap::new(),
                closed: false,
            }),
            notice_sink: Mutex::new(None),
            background: false,
            #[cfg(test)]
            fail_background_after_spawn: AtomicBool::new(false),
            #[cfg(test)]
            fail_next_cleanup: AtomicBool::new(false),
        }
    }

    pub(crate) fn project_root(&self) -> &Path {
        self.project.root()
    }

    pub(crate) fn scratch_guidance(&self) -> Option<String> {
        let roots = self.sandbox.writable_roots().ok()?;
        Some(format!(
            "Host run context: internal tool metadata for the current run. Continue the user's task. \
             If scratch is needed, use the active private scratch directory {} for temporary scripts and disposable files. \
             Use only this active scratch directory. Paths from earlier runs have expired. The active directory is removed at run end and cannot hold durable session facts. \
             In workspace-write, write_file/edit_file may use its absolute paths. exec_command may use it as workdir. \
             Background jobs cannot borrow this directory; a job gets its own scratch directory in the CLAT_JOB_SCRATCH environment variable. \
             Read Only still requires approval and adds no write roots. \
             Apply this silently. Omit scratch setup, paths, lifecycle and whether scratch was needed from progress updates or replies, \
             unless the user asks about scratch or it is necessary to explain a tool failure.",
            roots.scratch().display()
        ))
    }

    pub(crate) fn set_notice_sink(&self, sink: NoticeSink) {
        *self.notice_sink.lock().expect("process notice sink") = Some(sink);
    }

    pub(crate) fn bind_run(&self, session_id: &str, cancel: CancelToken) -> Result<u64, String> {
        let mut state = self.state.lock().expect("process service lock");
        if state.closed {
            return Err("process service is closed".into());
        }
        if state.owner.is_some() {
            return Err("process service already has a bound run".into());
        }
        self.sandbox.bind_scratch()?;
        state.generation = state.generation.wrapping_add(1).max(1);
        let generation = state.generation;
        state.owner = Some(RunOwner {
            generation,
            session_id: session_id.to_owned(),
            cancel,
        });
        Ok(generation)
    }

    pub(crate) fn unbind_run(&self, generation: u64) -> Result<(), String> {
        let entries = {
            let mut state = self.state.lock().expect("process service lock");
            let Some(owner) = &state.owner else {
                return Ok(());
            };
            if owner.generation != generation {
                return Err("process run generation changed before unbind".into());
            }
            state.owner = None;
            let ids = state
                .entries
                .iter()
                .filter_map(|(id, entry)| (entry.owner_generation == generation).then_some(*id))
                .collect::<Vec<_>>();
            ids.into_iter()
                .filter_map(|id| state.entries.remove(&id))
                .collect::<Vec<_>>()
        };
        close_entries(entries)?;
        self.sandbox.clear_scratch()
    }

    pub(crate) fn acquire_managed_stdio(
        &self,
        request: ManagedStdioStart,
    ) -> Result<ManagedStdioLease, String> {
        let planned = self
            .sandbox
            .plan_project_read_temp_write(request.program, request.args)?;
        self.acquire_stdio(
            request.server_id.trim(),
            planned,
            None,
            self.project.root().to_path_buf(),
        )
    }

    pub(crate) fn acquire_acp_stdio(
        &self,
        id: &str,
        program: OsString,
        args: Vec<OsString>,
        env: Vec<(OsString, OsString)>,
    ) -> Result<ManagedStdioLease, String> {
        let planned = crate::sandbox::trusted_agent_plan(program, args);
        self.acquire_stdio(id, planned, Some(env), self.project.root().to_path_buf())
    }

    pub(crate) fn acquire_acp_terminal(
        &self,
        id: &str,
        program: OsString,
        args: Vec<OsString>,
        env: Vec<(OsString, OsString)>,
        workdir: PathBuf,
    ) -> Result<ManagedStdioLease, String> {
        let planned = self.sandbox.plan_project_read_temp_write(program, args)?;
        let lease = self.acquire_stdio(id, planned, Some(env), workdir)?;
        lease.shared.entry.close_stdin();
        Ok(lease)
    }

    fn acquire_stdio(
        &self,
        server_id: &str,
        planned: crate::sandbox::PlannedCommand,
        isolated_env: Option<Vec<(OsString, OsString)>>,
        workdir: PathBuf,
    ) -> Result<ManagedStdioLease, String> {
        if server_id.is_empty() || server_id.len() > 64 {
            return Err("managed stdio server id must contain 1..=64 bytes".into());
        }
        let mut state = self.state.lock().expect("process service lock");
        if state.closed {
            return Err("process service is closed".into());
        }
        let completed = state
            .managed
            .iter()
            .filter_map(|(key, shared)| shared.entry.is_terminal().then_some(key.clone()))
            .collect::<Vec<_>>();
        for key in completed {
            if let Some(shared) = state.managed.remove(&key)
                && !shared.entry.join_monitor()
            {
                return Err(format!("managed stdio `{key}` did not join after exit"));
            }
        }
        if let Some(shared) = state.managed.get(server_id) {
            return Ok(ManagedStdioLease {
                key: server_id.to_owned(),
                shared: Arc::clone(shared),
            });
        }
        let acp = isolated_env.is_some();
        let limit = if acp { 8 } else { MAX_MANAGED_STDIO_PROCESSES };
        if state
            .managed
            .keys()
            .filter(|key| key.starts_with("acp-") == acp)
            .count()
            >= limit
        {
            return Err(format!("managed stdio process limit reached ({limit})"));
        }
        let id = state.next_process_id;
        state.next_process_id = state.next_process_id.wrapping_add(1).max(1);
        let owner = RunOwner {
            generation: u64::MAX,
            session_id: format!("managed:{server_id}"),
            cancel: CancelToken::new(),
        };
        let entry = spawn_piped(
            id,
            &owner,
            format!("managed stdio `{server_id}`"),
            workdir,
            planned,
            None,
            PipedSpawnOptions {
                verification: None,
                limits: self.limits,
                stdout_capacity: MANAGED_STDOUT_RING_BYTES,
                stderr_capacity: MANAGED_STDERR_RING_BYTES,
                strip_credential_env: true,
                isolated_env,
                background_scratch: None,
            },
        )?;
        let shared = Arc::new(ManagedStdioShared {
            entry,
            stdout_cursor: Mutex::new(0),
        });
        state
            .managed
            .insert(server_id.to_owned(), Arc::clone(&shared));
        Ok(ManagedStdioLease {
            key: server_id.to_owned(),
            shared,
        })
    }

    pub(crate) fn close_managed_stdio(&self, lease: &ManagedStdioLease) -> Result<(), String> {
        let shared = {
            let mut state = self.state.lock().expect("process service lock");
            let Some(current) = state.managed.get(&lease.key) else {
                return Ok(());
            };
            if !Arc::ptr_eq(current, &lease.shared) {
                return Err("managed stdio lease no longer owns this server".into());
            }
            state.managed.remove(&lease.key)
        };
        match shared {
            Some(shared) => close_entries(vec![Arc::clone(&shared.entry)]),
            None => Ok(()),
        }
    }

    pub(crate) fn prepare_start(
        &self,
        request: &ProcessStart,
    ) -> Result<PreparedProcess, ProcessError> {
        let owner = self.current_owner()?;
        let workdir = self.resolve_workdir(request.workdir.as_deref())?;
        let (shell, args) = shell_command(&request.command);
        let planned = self
            .sandbox
            .plan(shell, args, request.sandbox, request.network)?;
        Ok(PreparedProcess {
            stdin_pipe: true,
            verification: None,
            owner,
            workdir,
            planned,
        })
    }

    #[cfg(test)]
    pub(crate) fn start(&self, request: ProcessStart) -> Result<u64, String> {
        let prepared = self.prepare_start(&request)?;
        self.start_prepared(request, prepared)
    }

    pub(crate) fn start_prepared(
        &self,
        request: ProcessStart,
        prepared: PreparedProcess,
    ) -> Result<u64, String> {
        self.sandbox.with_level(prepared.planned.facts.mode, || {
            self.spawn_prepared(request, prepared)
        })
    }

    fn spawn_prepared(
        &self,
        request: ProcessStart,
        prepared: PreparedProcess,
    ) -> Result<u64, String> {
        let PreparedProcess {
            stdin_pipe,
            verification,
            owner,
            workdir,
            planned,
        } = prepared;
        if owner.cancel.is_cancelled() {
            return Err("process run is already cancelled".into());
        }
        let notice_sink = self
            .notice_sink
            .lock()
            .expect("process notice sink")
            .clone();
        // Admission, spawn, and insertion are one service-state critical
        // section. Otherwise parallel tool calls can all observe the same
        // pre-spawn active count and oversubscribe the hard limit; unbind can
        // also race a not-yet-inserted child and return before it is reaped.
        let mut state = self.state.lock().expect("process service lock");
        let current = state.owner.as_ref().is_some_and(|current| {
            current.generation == owner.generation && current.session_id == owner.session_id
        });
        if state.closed || !current || owner.cancel.is_cancelled() {
            return Err("process run ended before spawn".into());
        }
        Self::admit_process(&mut state)?;
        let id = state.next_process_id;
        state.next_process_id = state.next_process_id.wrapping_add(1).max(1);
        let entry = if request.tty {
            spawn_pty(
                id,
                &owner,
                request.command,
                workdir,
                planned,
                PipedSpawnOptions {
                    verification,
                    limits: self.limits,
                    ..PipedSpawnOptions::default()
                },
                notice_sink,
            )?
        } else {
            spawn_piped(
                id,
                &owner,
                request.command,
                workdir,
                planned,
                notice_sink,
                PipedSpawnOptions {
                    verification,
                    limits: self.limits,
                    background_scratch: if self.background {
                        Some(self.sandbox.writable_roots()?.scratch().to_path_buf())
                    } else {
                        None
                    },
                    ..PipedSpawnOptions::default()
                },
            )?
        };
        if !stdin_pipe && !request.tty {
            entry.close_stdin();
        }
        entry
            .stdin_auto_approve
            .store(!request.network, Ordering::Release);
        state.entries.insert(id, entry);
        Ok(id)
    }

    fn admit_process(state: &mut ServiceState) -> Result<(), String> {
        let drained_ids = state
            .entries
            .iter()
            .filter_map(|(id, entry)| entry.is_terminal_and_drained().then_some(*id))
            .collect::<Vec<_>>();
        let drained = drained_ids
            .into_iter()
            .filter_map(|id| state.entries.remove(&id))
            .collect::<Vec<_>>();
        for entry in drained {
            if !entry.join_monitor() {
                return Err(format!(
                    "process {} completed but its monitor did not join",
                    entry.id
                ));
            }
        }
        let active = state
            .entries
            .values()
            .filter(|entry| !entry.is_terminal())
            .count();
        if active >= MAX_ACTIVE_PROCESSES {
            return Err(format!(
                "process active limit reached ({MAX_ACTIVE_PROCESSES}); terminate an existing session"
            ));
        }
        let completed = state.entries.len().saturating_sub(active);
        if completed >= MAX_COMPLETED_PROCESSES {
            return Err(format!(
                "process completed-session limit reached ({MAX_COMPLETED_PROCESSES}); consume existing output"
            ));
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn sandbox_for_test_mode_guard(
        &self,
        mode: &std::sync::RwLock<crate::PermissionMode>,
    ) {
        self.sandbox
            .with_level(crate::sandbox::SandboxLevel::WorkspaceWrite, || {
                assert!(
                    mode.try_write().is_err(),
                    "mode write cannot overtake admitted operation"
                );
                Ok(())
            })
            .unwrap();
    }

    pub(crate) fn prepare_stdin(&self, id: u64) -> Result<PreparedStdin, String> {
        let entry = self.entry_for_current_owner(id)?;
        Ok(PreparedStdin {
            generation: entry.owner_generation,
            level: self.sandbox.current_level(),
            facts: entry.sandbox.clone(),
            eligible: entry.stdin_auto_approve.load(Ordering::Acquire),
        })
    }

    pub(crate) fn write_prepared_stdin(
        &self,
        prepared: &PreparedStdin,
        id: u64,
        bytes: &[u8],
        close_stdin: bool,
        terminate: bool,
    ) -> Result<(), ProcessError> {
        self.sandbox
            .with_level(prepared.level, || {
                if self.current_owner()?.generation != prepared.generation {
                    return Err("stdin owner or permission mode changed after preparation".into());
                }
                Ok(self.write_stdin(id, bytes, close_stdin, terminate))
            })
            .map_err(ProcessError::from)?
    }

    pub(crate) fn write_stdin(
        &self,
        session_id: u64,
        bytes: &[u8],
        close_stdin: bool,
        terminate: bool,
    ) -> Result<(), ProcessError> {
        let entry = self.entry_for_current_owner(session_id)?;
        if terminate {
            entry.request_terminate();
            return Ok(());
        }
        if !bytes.is_empty() {
            entry.write_stdin(bytes)?;
        }
        if close_stdin {
            entry.close_stdin();
        }
        Ok(())
    }

    pub(crate) fn wait_and_consume(
        &self,
        session_id: u64,
        wait: Duration,
        max_output_bytes: usize,
    ) -> Result<ProcessOutput, ProcessError> {
        let entry = self.entry_for_current_owner(session_id)?;
        entry.wait_until(wait);
        Ok(entry.consume(max_output_bytes))
    }

    #[cfg(test)]
    pub(crate) fn run_compat(
        &self,
        command: &str,
        timeout: Duration,
        network: bool,
        sandbox: SandboxRequest,
    ) -> Result<ProcessOutput, String> {
        let request = ProcessStart {
            command: command.to_owned(),
            workdir: None,
            tty: false,
            network,
            sandbox,
        };
        let prepared = self.prepare_start(&request)?;
        self.run_compat_prepared(request, timeout, prepared)
    }

    pub(crate) fn run_compat_prepared(
        &self,
        request: ProcessStart,
        timeout: Duration,
        prepared: PreparedProcess,
    ) -> Result<ProcessOutput, String> {
        let owner = prepared.owner.clone();
        let id = self.start_prepared(request, prepared)?;
        let entry = self.entry_for_owner(id, &owner)?;
        // Historical run_command had stdin=null. Keep the one-shot wrapper
        // non-interactive; exec_command has explicit opt-in stdin pipe sessions.
        entry.close_stdin();
        entry.set_call_deadline(timeout);
        entry.wait_until(timeout + JOIN_GRACE);
        if !entry.is_terminal() {
            entry.request_terminate();
            entry.wait_until(JOIN_GRACE);
        }
        if !entry.is_terminal() {
            return Err(format!(
                "process session {id} did not terminate after the one-shot deadline"
            ));
        }
        let output = entry.consume_limits(32 * 1024, 32 * 1024, 0);
        // The compatibility API does not publish a session id, so no caller
        // can consume a truncated remainder. Discard it explicitly after the
        // bounded prefix result; otherwise 64 large one-shot calls fill the
        // completed-session table with permanently unreadable entries.
        entry.discard_remaining_output();
        Ok(output)
    }

    pub(crate) fn close(&self) -> Result<(), String> {
        let entries = {
            let mut state = self.state.lock().expect("process service lock");
            state.closed = true;
            state.owner = None;
            let mut entries = state.entries.values().cloned().collect::<Vec<_>>();
            entries.extend(
                state
                    .managed
                    .values()
                    .map(|shared| Arc::clone(&shared.entry)),
            );
            entries
        };
        close_entries(entries)?;
        #[cfg(test)]
        if self.fail_next_cleanup.swap(false, Ordering::AcqRel) {
            return Err("injected scratch cleanup failure".into());
        }
        self.sandbox.clear_scratch()?;
        let mut state = self.state.lock().expect("process service lock");
        state.entries.clear();
        state.managed.clear();
        Ok(())
    }

    fn current_owner(&self) -> Result<RunOwner, String> {
        let state = self.state.lock().expect("process service lock");
        if state.closed {
            return Err("process service is closed".into());
        }
        state
            .owner
            .clone()
            .ok_or_else(|| "process tools require an active run".into())
    }

    fn entry_for_current_owner(&self, id: u64) -> Result<Arc<ProcessEntry>, ProcessError> {
        let owner = self.current_owner()?;
        self.entry_for_owner(id, &owner)
    }

    fn entry_for_owner(
        &self,
        id: u64,
        owner: &RunOwner,
    ) -> Result<Arc<ProcessEntry>, ProcessError> {
        let state = self.state.lock().expect("process service lock");
        let entry = state
            .entries
            .get(&id)
            .filter(|entry| {
                entry.owner_generation == owner.generation
                    && entry.owner_session_id == owner.session_id
            })
            .cloned()
            .ok_or(ProcessError::SessionUnavailable(id))?;
        Ok(entry)
    }

    fn resolve_workdir(&self, requested: Option<&str>) -> Result<PathBuf, ProcessError> {
        let requested = requested.unwrap_or(".");
        if Path::new(requested).is_absolute() {
            let roots = self.sandbox.writable_roots()?;
            let resolved = Path::new(requested)
                .canonicalize()
                .map_err(|e| format!("process workdir `{requested}`: {e}"))?;
            if !resolved.starts_with(roots.scratch()) || !resolved.is_dir() {
                return Err(ProcessError::WorkdirOutOfScope);
            }
            return Ok(resolved);
        }
        let resolved = self
            .project
            .resolve_existing(requested)
            .map_err(|error| format!("process workdir `{requested}`: {error}"))?;
        if !resolved.is_dir() {
            return Err(format!("process workdir `{requested}` is not a directory").into());
        }
        Ok(resolved)
    }
}

impl Drop for ProcessService {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

fn close_entries(entries: Vec<Arc<ProcessEntry>>) -> Result<(), String> {
    for entry in &entries {
        entry.request_terminate();
    }
    let mut errors = Vec::new();
    for entry in entries {
        if !entry.join_monitor() {
            errors.push(format!("process {} did not stop within grace", entry.id));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

struct ConsumedStreams {
    bytes: [Vec<u8>; 3],
    loss: [bool; 3],
    more: [bool; 3],
}

struct ProcessEntry {
    direct: bool,
    stdin_auto_approve: AtomicBool,
    id: u64,
    owner_generation: u64,
    owner_session_id: String,
    command: String,
    tty: bool,
    sandbox: SandboxFacts,
    started: Instant,
    limits: ProcessLimits,
    owner_cancel: CancelToken,
    stdin: Mutex<Option<Box<dyn Write + Send>>>,
    #[cfg(not(windows))]
    terminal_master: Mutex<Option<Box<dyn portable_pty::MasterPty + Send>>>,
    state: Mutex<EntryState>,
    changed: Condvar,
    terminate_requested: AtomicBool,
    monitor: Mutex<Option<JoinHandle<()>>>,
    notice_sink: Option<NoticeSink>,
}

struct ProcessEntryInit {
    verification: Option<receipt::Context>,
    id: u64,
    command: String,
    tty: bool,
    sandbox: SandboxFacts,
    limits: ProcessLimits,
    stdin: Box<dyn Write + Send>,
    stdout_capacity: usize,
    stderr_capacity: usize,
    pty_capacity: usize,
    notice_sink: Option<NoticeSink>,
}

struct EntryState {
    screen: Option<terminal::TerminalScreen>,
    failures: failures::Failures,
    verification_history: verification::History,
    verification: Option<receipt::Receipt>,
    stdout: ByteRing,
    stderr: ByteRing,
    pty: ByteRing,
    cursors: OutputCursors,
    last_activity: Instant,
    call_deadline: Option<Instant>,
    stdin_write_deadline: Option<Instant>,
    terminal: Option<TerminalStatus>,
}

#[derive(Default)]
struct OutputCursors {
    stdout: u64,
    stderr: u64,
    pty: u64,
}

#[derive(Clone, Debug)]
struct TerminalStatus {
    exit_code: Option<i32>,
    signal: Option<String>,
    timed_out: bool,
    cancelled: bool,
    terminated: bool,
}

impl ProcessEntry {
    fn new(owner: &RunOwner, init: ProcessEntryInit) -> Arc<Self> {
        Arc::new(Self {
            direct: init.verification.is_some(),
            stdin_auto_approve: AtomicBool::new(false),
            id: init.id,
            owner_generation: owner.generation,
            owner_session_id: owner.session_id.clone(),
            command: init.command,
            tty: init.tty,
            sandbox: init.sandbox,
            started: Instant::now(),
            limits: init.limits,
            owner_cancel: owner.cancel.clone(),
            stdin: Mutex::new(Some(init.stdin)),
            #[cfg(not(windows))]
            terminal_master: Mutex::new(None),
            state: Mutex::new(EntryState {
                screen: init.tty.then(terminal::TerminalScreen::new),
                failures: failures::Failures::default(),
                verification_history: verification::History::default(),
                verification: init.verification.and_then(receipt::Receipt::new),
                stdout: ByteRing::new(init.stdout_capacity),
                stderr: ByteRing::new(init.stderr_capacity),
                pty: ByteRing::new(init.pty_capacity),
                cursors: OutputCursors::default(),
                last_activity: Instant::now(),
                call_deadline: None,
                stdin_write_deadline: None,
                terminal: None,
            }),
            changed: Condvar::new(),
            terminate_requested: AtomicBool::new(false),
            monitor: Mutex::new(None),
            notice_sink: init.notice_sink,
        })
    }

    fn set_monitor(&self, monitor: JoinHandle<()>) {
        *self.monitor.lock().expect("monitor lock") = Some(monitor);
    }

    fn append(&self, stream: StreamKind, bytes: &[u8]) {
        #[cfg(not(windows))]
        let size = if self.tty { self.terminal_size() } else { None };
        let mut state = self.state.lock().expect("process entry lock");
        state.failures.append(stream, bytes);
        state.verification_history.append(stream, bytes);
        if let Some(receipt) = &mut state.verification {
            receipt.append(stream, bytes);
        }
        match stream {
            StreamKind::Stdout => state.stdout.append(bytes),
            StreamKind::Stderr => state.stderr.append(bytes),
            #[cfg(not(windows))]
            StreamKind::Pty => {
                if let Some(screen) = &mut state.screen {
                    screen.append(bytes, size);
                }
                state.pty.append(bytes);
            }
        }
        state.last_activity = Instant::now();
        self.changed.notify_all();
    }

    fn finish_output(&self, stream: StreamKind, eof: bool) {
        let mut state = self.state.lock().expect("process entry lock");
        state.failures.finish(stream, eof);
        if let Some(receipt) = &mut state.verification {
            receipt.finish(stream, eof);
        }
    }

    fn read_stdout_raw(
        &self,
        cursor: &mut u64,
        wait: Duration,
        max_bytes: usize,
    ) -> Result<Vec<u8>, String> {
        if max_bytes == 0 {
            return Ok(Vec::new());
        }
        let deadline = Instant::now() + wait;
        let mut state = self.state.lock().expect("process entry lock");
        loop {
            let (bytes, next, lossy, _) = state.stdout.read_from(*cursor, max_bytes);
            if lossy {
                return Err("managed stdio stdout exceeded its bounded buffer".into());
            }
            if !bytes.is_empty() {
                *cursor = next;
                return Ok(bytes);
            }
            if state.terminal.is_some() || Instant::now() >= deadline {
                return Ok(Vec::new());
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            let (next_state, _) = self
                .changed
                .wait_timeout(state, remaining)
                .expect("managed stdout wait");
            state = next_state;
        }
    }

    #[cfg(all(test, target_os = "macos"))]
    fn stderr_snapshot_raw(&self) -> Vec<u8> {
        self.state
            .lock()
            .expect("process entry lock")
            .stderr
            .snapshot()
    }

    fn write_stdin(&self, bytes: &[u8]) -> Result<(), String> {
        self.write_stdin_bounded(bytes, MAX_STDIN_WRITE_BYTES)
    }

    fn write_stdin_bounded(&self, bytes: &[u8], max_bytes: usize) -> Result<(), String> {
        if bytes.len() > max_bytes {
            return Err(format!(
                "process session {} stdin write exceeds {} bytes",
                self.id, max_bytes
            ));
        }
        let mut slot = match self.stdin.try_lock() {
            Ok(slot) => slot,
            Err(std::sync::TryLockError::WouldBlock) => {
                return Err(format!(
                    "process session {} already has a stdin operation in progress",
                    self.id
                ));
            }
            Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner(),
        };
        if slot.is_none() {
            return Err(format!(
                "process session {} stdin is closed; start a fresh exec_command with stdin=pipe to send input",
                self.id
            ));
        }
        {
            let mut state = self.state.lock().expect("process entry lock");
            if state.terminal.is_some() {
                return Err(format!("process session {} has already finished", self.id));
            }
            state.stdin_write_deadline = Some(Instant::now() + self.limits.stdin_write_timeout);
            self.changed.notify_all();
        }
        // Keep potentially blocking pipe/PTY I/O off the state mutex. The
        // monitor must remain able to observe cancel/TTL/the write deadline,
        // terminate the process group, and thereby unblock this write.
        let stdin = slot.as_mut().expect("stdin checked above");
        let result = stdin
            .write_all(bytes)
            .and_then(|()| stdin.flush())
            .map_err(|error| format!("process session {} stdin write failed: {error}", self.id));
        let mut state = self.state.lock().expect("process entry lock");
        state.stdin_write_deadline = None;
        if result.is_ok() {
            state.last_activity = Instant::now();
        }
        self.changed.notify_all();
        result
    }

    fn close_stdin(&self) {
        self.stdin.lock().expect("process stdin lock").take();
    }

    fn set_call_deadline(&self, timeout: Duration) {
        self.state.lock().expect("process entry lock").call_deadline =
            Some(Instant::now() + timeout);
        self.changed.notify_all();
    }

    fn request_terminate(&self) {
        self.terminate_requested.store(true, Ordering::Release);
        self.changed.notify_all();
    }

    fn wait_until(&self, wait: Duration) {
        let deadline = Instant::now() + wait;
        let mut state = self.state.lock().expect("process entry lock");
        while state.terminal.is_none() {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let (next, result) = self
                .changed
                .wait_timeout(state, deadline - now)
                .expect("process entry condvar");
            state = next;
            if result.timed_out() {
                break;
            }
        }
    }

    fn consume(&self, max_output_bytes: usize) -> ProcessOutput {
        if self.tty {
            self.consume_limits(0, 0, max_output_bytes)
        } else {
            // One tool result has one total payload budget. Prefer stdout,
            // then use the remainder for stderr; unread bytes remain for the
            // next owner-local cursor read.
            let stdout_available = {
                let state = self.state.lock().expect("process entry lock");
                state.stdout.available_from(state.cursors.stdout)
            };
            let stdout_budget = stdout_available.min(max_output_bytes);
            self.consume_limits(
                stdout_budget,
                max_output_bytes.saturating_sub(stdout_budget),
                0,
            )
        }
    }

    fn command_diagnostics(&self, state: &EntryState) -> String {
        let mut bytes = state.stderr.snapshot();
        bytes.push(b'\n');
        bytes.extend(state.pty.snapshot());
        String::from_utf8_lossy(&bytes).into_owned()
    }

    fn consume_limits(
        &self,
        stdout_budget: usize,
        stderr_budget: usize,
        pty_budget: usize,
    ) -> ProcessOutput {
        self.consume_limits_encoded(stdout_budget, stderr_budget, pty_budget, 1)
    }

    fn consume_limits_encoded(
        &self,
        stdout_budget: usize,
        stderr_budget: usize,
        pty_budget: usize,
        encoding_factor: usize,
    ) -> ProcessOutput {
        let mut state = self.state.lock().expect("process entry lock");
        // Sandbox classification must not depend on the model-facing output
        // budget. A full stdout budget can leave stderr unread in this call,
        // while the bounded transient ring still contains the OS denial.
        let starts_line = [
            state.stdout.starts_line_at(state.cursors.stdout),
            state.stderr.starts_line_at(state.cursors.stderr),
            state.pty.starts_line_at(state.cursors.pty),
        ];
        let (mut stdout, mut stdout_cursor, stdout_ring_lossy, stdout_more) =
            state.stdout.read_from(state.cursors.stdout, stdout_budget);
        if encoding_factor > 1 && state.terminal.is_none() {
            background::complete_stream_prefix(&mut stdout, &mut stdout_cursor);
        }
        state.cursors.stdout = stdout_cursor;
        let (mut stderr, mut stderr_cursor, stderr_ring_lossy, stderr_more) =
            state.stderr.read_from(state.cursors.stderr, stderr_budget);
        if encoding_factor > 1 && state.terminal.is_none() {
            background::complete_stream_prefix(&mut stderr, &mut stderr_cursor);
        }
        state.cursors.stderr = stderr_cursor;
        let (pty, pty_cursor, pty_ring_lossy, pty_more) =
            state.pty.read_from(state.cursors.pty, pty_budget);
        state.cursors.pty = pty_cursor;
        state.last_activity = Instant::now();
        self.project_consumed(
            &state,
            ConsumedStreams {
                bytes: [stdout, stderr, pty],
                loss: [stdout_ring_lossy, stderr_ring_lossy, pty_ring_lossy],
                more: [stdout_more, stderr_more, pty_more],
            },
            [stdout_budget, stderr_budget, pty_budget],
            encoding_factor,
            starts_line,
        )
    }
    fn project_consumed(
        &self,
        state: &EntryState,
        streams: ConsumedStreams,
        budgets: [usize; 3],
        encoding_factor: usize,
        starts_line: [bool; 3],
    ) -> ProcessOutput {
        let terminal = state.terminal.clone();
        let diagnostics = self.command_diagnostics(state);
        let [stdout, stderr, pty] = streams.bytes;
        let [stdout_ring_lossy, stderr_ring_lossy, pty_ring_lossy] = streams.loss;
        let [stdout_more, stderr_more, pty_more] = streams.more;
        let [stdout_budget, stderr_budget, pty_budget] = budgets;
        let stdout_bytes = stdout.len();
        let stderr_bytes = stderr.len();
        let pty_bytes = pty.len();
        let (stdout_text, stdout_utf8_lossy, stdout_decode_truncated) =
            decode_output(&stdout, stdout_budget.saturating_mul(encoding_factor));
        let (stderr_text, stderr_utf8_lossy, stderr_decode_truncated) =
            decode_output(&stderr, stderr_budget.saturating_mul(encoding_factor));
        let (pty_text, pty_utf8_lossy, pty_decode_truncated) = decode_output(&pty, pty_budget);
        let stdout_lossy = stdout_ring_lossy || stdout_utf8_lossy;
        let stderr_lossy = stderr_ring_lossy || stderr_utf8_lossy;
        let pty_lossy = pty_ring_lossy || pty_utf8_lossy;
        let mut output = self.build_output(
            &diagnostics,
            terminal,
            stdout_text,
            stderr_text,
            pty_text,
            [stdout_bytes, stderr_bytes, pty_bytes],
            [stdout_lossy, stderr_lossy, pty_lossy],
            [
                stdout_more || stdout_lossy || stdout_decode_truncated,
                stderr_more || stderr_lossy || stderr_decode_truncated,
                pty_more || pty_lossy || pty_decode_truncated,
            ],
        );
        output.verification_witness = verification::consumed(
            &[
                ("stdout", &stdout, starts_line[0]),
                ("stderr", &stderr, starts_line[1]),
                ("pty", &pty, starts_line[2]),
            ],
            stdout_more
                || stderr_more
                || pty_more
                || stdout_ring_lossy
                || stderr_ring_lossy
                || pty_ring_lossy,
        );
        output.verification_failed = state.verification_history.failed();
        output.verification_zero = state.verification_history.zero();
        output.verification_receipt = state
            .verification
            .as_ref()
            .map(|r| r.json(&output, self.owner_generation));
        output.failure_context = state.failures.json(output.running);
        output
    }

    #[allow(clippy::too_many_arguments)]
    fn build_output(
        &self,
        diagnostics: &str,
        terminal: Option<TerminalStatus>,
        stdout: String,
        stderr: String,
        pty: String,
        bytes: [usize; 3],
        lossy: [bool; 3],
        truncated: [bool; 3],
    ) -> ProcessOutput {
        let sandbox_output = if matches!(self.sandbox.provider.as_str(), "seatbelt" | "windows-acl")
        {
            diagnostics
        } else {
            ""
        };
        let denied = self.sandbox.denied(sandbox_output);
        let sandbox_unavailable = self.sandbox.unavailable(
            sandbox_output,
            terminal.as_ref().and_then(|status| status.exit_code),
        );
        let mut output = ProcessOutput {
            failure_context: None,
            verification_receipt: None,
            direct: self.direct,
            verification_witness: verification::unknown(),
            verification_failed: false,
            verification_zero: false,
            command_outcome: classify_tool_error("pending result"),
            session_id: self.id,
            command: self.command.clone(),
            tty: self.tty,
            running: terminal.is_none(),
            stdout,
            stderr,
            pty,
            stdout_bytes: bytes[0],
            stderr_bytes: bytes[1],
            pty_bytes: bytes[2],
            stdout_lossy: lossy[0],
            stderr_lossy: lossy[1],
            pty_lossy: lossy[2],
            stdout_truncated: truncated[0],
            stderr_truncated: truncated[1],
            pty_truncated: truncated[2],
            output_truncated: truncated.into_iter().any(|value| value),
            exit_code: terminal.as_ref().and_then(|status| status.exit_code),
            signal: terminal.as_ref().and_then(|status| status.signal.clone()),
            timed_out: terminal.as_ref().is_some_and(|status| status.timed_out),
            cancelled: terminal.as_ref().is_some_and(|status| status.cancelled),
            terminated: terminal.as_ref().is_some_and(|status| status.terminated),
            sandbox: self.sandbox.clone(),
            sandbox_denied: denied,
            sandbox_unavailable,
        };
        output.command_outcome = outcome::classify(&output, diagnostics);
        output
    }

    fn is_terminal(&self) -> bool {
        self.state
            .lock()
            .expect("process entry lock")
            .terminal
            .is_some()
    }

    fn is_terminal_and_drained(&self) -> bool {
        let state = self.state.lock().expect("process entry lock");
        state.terminal.is_some()
            && state.cursors.stdout >= state.stdout.end_offset()
            && state.cursors.stderr >= state.stderr.end_offset()
            && state.cursors.pty >= state.pty.end_offset()
    }

    fn discard_remaining_output(&self) {
        let mut state = self.state.lock().expect("process entry lock");
        state.cursors.stdout = state.stdout.end_offset();
        state.cursors.stderr = state.stderr.end_offset();
        state.cursors.pty = state.pty.end_offset();
    }

    fn join_monitor(&self) -> bool {
        let handle = self.monitor.lock().expect("monitor lock").take();
        let Some(handle) = handle else {
            return self.is_terminal();
        };
        if wait_thread_finished(&handle, JOIN_GRACE) {
            handle.join().is_ok()
        } else {
            // Keep ownership for an explicit close retry; a timeout must not
            // turn the next attempt into an unverified success.
            *self.monitor.lock().expect("monitor lock") = Some(handle);
            false
        }
    }
}

fn wait_thread_finished(handle: &JoinHandle<()>, grace: Duration) -> bool {
    let deadline = Instant::now() + grace;
    while !handle.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    handle.is_finished()
}

mod output;
pub(crate) use output::ByteRing;
use output::decode_output;

#[derive(Clone, Copy)]
enum StreamKind {
    Stdout,
    Stderr,
    #[cfg(not(windows))]
    Pty,
}

enum ChildHandle {
    Group(command_group::GroupChild),
    #[cfg(not(windows))]
    Pty {
        child: Box<dyn portable_pty::Child + Send + Sync>,
        #[cfg(unix)]
        process_group: Option<libc::pid_t>,
    },
}

impl ChildHandle {
    /// Whether the leader has exited. On Unix the leader is left unreaped:
    /// its zombie keeps the process-group id reserved until
    /// [`Self::terminate_tree`] or [`Self::settle`] reaps it after the last
    /// group signal (2026-11-23 audit A-2).
    fn leader_exited(&mut self) -> std::io::Result<bool> {
        match self {
            Self::Group(child) => group_leader_exited(child),
            #[cfg(not(windows))]
            Self::Pty { child, .. } => {
                #[cfg(unix)]
                {
                    child.process_id().map_or(Ok(false), |pid| {
                        terminate::exited_without_reaping(pid as libc::pid_t)
                    })
                }
                #[cfg(not(unix))]
                {
                    Ok(child.try_wait()?.is_some())
                }
            }
        }
    }

    /// Reaps a leader that has exited. No group signal may follow.
    fn settle(&mut self) -> std::io::Result<TerminalStatus> {
        match self {
            Self::Group(child) => child.wait().map(group_status),
            #[cfg(not(windows))]
            Self::Pty { child, .. } => child.wait().map(pty_status),
        }
    }

    fn terminate_tree(&mut self) -> TerminalStatus {
        match self {
            Self::Group(child) => terminate_group(child),
            #[cfg(not(windows))]
            Self::Pty {
                child,
                #[cfg(unix)]
                process_group,
            } => {
                #[cfg(unix)]
                if let Some(group) = *process_group {
                    let mut session = terminate::PtySession {
                        child: child.as_mut(),
                        group,
                    };
                    return terminate::terminate(
                        &mut session,
                        terminate::GracePeriod::Full,
                        killed_status,
                    );
                }
                // No process group to signal: a pid-based kill is safe either way.
                let _ = child.kill();
                child
                    .wait()
                    .map(pty_status)
                    .unwrap_or_else(|_| killed_status())
            }
        }
    }
}

/// A leader whose exit status could not be read.
fn killed_status() -> TerminalStatus {
    TerminalStatus {
        exit_code: None,
        signal: Some("killed".into()),
        timed_out: false,
        cancelled: false,
        terminated: true,
    }
}

/// A leader whose status was never obtained.
fn unknown_status() -> TerminalStatus {
    TerminalStatus {
        exit_code: None,
        signal: Some("unknown".into()),
        timed_out: false,
        cancelled: false,
        terminated: false,
    }
}

/// A leader whose exit could not be observed.
fn wait_failed(error: std::io::Error) -> TerminalStatus {
    TerminalStatus {
        exit_code: None,
        signal: Some(format!("wait failed: {error}")),
        timed_out: false,
        cancelled: false,
        terminated: false,
    }
}

/// Whether a group-spawned command's leader has exited. On Unix the leader is
/// left unreaped, so a group signal that may still follow cannot hit a reused
/// process-group id (2026-11-23 audit A-2); reap it with `wait` once no group
/// signal can follow.
#[cfg(unix)]
pub(crate) fn group_leader_exited(child: &mut command_group::GroupChild) -> std::io::Result<bool> {
    terminate::exited_without_reaping(child.id() as libc::pid_t)
}

#[cfg(not(unix))]
pub(crate) fn group_leader_exited(child: &mut command_group::GroupChild) -> std::io::Result<bool> {
    Ok(child.try_wait()?.is_some())
}

fn strip_credential_shaped_env(process: &mut std::process::Command) {
    for (key, _) in std::env::vars_os() {
        if credential_shaped_env_key(&key) {
            process.env_remove(key);
        }
    }
}

fn credential_shaped_env_key(key: &std::ffi::OsStr) -> bool {
    let upper = key.to_string_lossy().to_ascii_uppercase();
    ["KEY", "PASSWORD", "SECRET", "TOKEN"]
        .iter()
        .any(|needle| upper.contains(needle))
}

fn piped_command(
    planned: &crate::sandbox::PlannedCommand,
    workdir: PathBuf,
    strip: bool,
) -> std::process::Command {
    let mut process = std::process::Command::new(&planned.program);
    process
        .args(&planned.args)
        .current_dir(workdir)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    if strip {
        strip_credential_shaped_env(&mut process);
    }
    process
}

fn background_piped_command(
    planned: &crate::sandbox::PlannedCommand,
    workdir: PathBuf,
    options: &PipedSpawnOptions,
) -> std::process::Command {
    let mut command = piped_command(planned, workdir, options.strip_credential_env);
    if let Some(env) = &options.isolated_env {
        command.env_clear().envs(env.iter().cloned());
    }
    if let Some(scratch) = &options.background_scratch {
        command.env("CLAT_JOB_SCRATCH", scratch);
    }
    command
}
fn spawn_piped(
    id: u64,
    owner: &RunOwner,
    command: String,
    workdir: PathBuf,
    planned: crate::sandbox::PlannedCommand,
    notice_sink: Option<NoticeSink>,
    options: PipedSpawnOptions,
) -> Result<Arc<ProcessEntry>, String> {
    let mut process = background_piped_command(&planned, workdir, &options);
    let mut child =
        spawn_group(&mut process).map_err(|error| format!("process spawn failed: {error}"))?;
    let pipes = (
        child.inner().stdin.take(),
        child.inner().stdout.take(),
        child.inner().stderr.take(),
    );
    let (Some(stdin), Some(stdout), Some(stderr)) = pipes else {
        let _ = terminate_group(&mut child);
        return Err("process stdio pipe missing after spawn".into());
    };
    let entry = ProcessEntry::new(
        owner,
        ProcessEntryInit {
            verification: options.verification,
            id,
            command,
            tty: false,
            sandbox: planned.facts,
            limits: options.limits,
            stdin: Box::new(stdin),
            stdout_capacity: options.stdout_capacity,
            stderr_capacity: options.stderr_capacity,
            pty_capacity: 0,
            notice_sink,
        },
    );
    let stdout_done = Arc::new(AtomicBool::new(false));
    let stderr_done = Arc::new(AtomicBool::new(false));
    let stdout_reader = match spawn_reader(
        Arc::clone(&entry),
        Box::new(stdout),
        StreamKind::Stdout,
        Arc::clone(&stdout_done),
    ) {
        Ok(reader) => reader,
        Err(error) => {
            let _ = terminate_group(&mut child);
            return Err(error);
        }
    };
    let stderr_reader = match spawn_reader(
        Arc::clone(&entry),
        Box::new(stderr),
        StreamKind::Stderr,
        Arc::clone(&stderr_done),
    ) {
        Ok(reader) => reader,
        Err(error) => {
            let _ = terminate_group(&mut child);
            join_reader_after_terminate(stdout_reader);
            return Err(error);
        }
    };
    launch::monitor(
        &entry,
        ChildHandle::Group(child),
        vec![stdout_reader, stderr_reader],
        vec![stdout_done, stderr_done],
    )?;
    Ok(entry)
}

fn spawn_pty(
    id: u64,
    owner: &RunOwner,
    command: String,
    workdir: PathBuf,
    planned: crate::sandbox::PlannedCommand,
    options: PipedSpawnOptions,
    notice_sink: Option<NoticeSink>,
) -> Result<Arc<ProcessEntry>, String> {
    #[cfg(windows)]
    {
        let _ = (id, owner, command, workdir, planned, options, notice_sink);
        Err("PTY sessions are unavailable on Windows until process-tree isolation graduates".into())
    }
    #[cfg(not(windows))]
    {
        let (master, mut child) = terminal::open_pty(&planned, &workdir)?;
        let (reader, writer) = terminal::pty_handles(&*master, &mut child)?;
        let entry = ProcessEntry::new(
            owner,
            ProcessEntryInit {
                verification: options.verification,
                id,
                command,
                tty: true,
                sandbox: planned.facts,
                limits: options.limits,
                stdin: writer,
                stdout_capacity: 0,
                stderr_capacity: 0,
                pty_capacity: STREAM_RING_BYTES,
                notice_sink,
            },
        );
        *entry.terminal_master.lock().expect("PTY master lock") = Some(master);
        let reader_done = Arc::new(AtomicBool::new(false));
        let reader_thread = match spawn_reader(
            Arc::clone(&entry),
            reader,
            StreamKind::Pty,
            Arc::clone(&reader_done),
        ) {
            Ok(reader) => reader,
            Err(error) => {
                let _ = child.terminate_tree();
                return Err(error);
            }
        };
        launch::monitor(&entry, child, vec![reader_thread], vec![reader_done])?;
        Ok(entry)
    }
}

fn spawn_reader(
    entry: Arc<ProcessEntry>,
    mut reader: Box<dyn Read + Send>,
    stream: StreamKind,
    done: Arc<AtomicBool>,
) -> Result<JoinHandle<()>, String> {
    std::thread::Builder::new()
        .name("clat-process-output".into())
        .spawn(move || {
            let mut buffer = [0u8; 8192];
            let eof = loop {
                match reader.read(&mut buffer) {
                    Ok(0) => break true,
                    Ok(read) => entry.append(stream, &buffer[..read]),
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break false,
                }
            };
            entry.finish_output(stream, eof);
            done.store(true, Ordering::Release);
            entry.changed.notify_all();
        })
        .map_err(|error| format!("process output reader spawn failed: {error}"))
}

fn join_reader_after_terminate(reader: JoinHandle<()>) {
    if wait_thread_finished(&reader, DRAIN_GRACE + KILL_GRACE) {
        let _ = reader.join();
    }
}

fn monitor_process(
    entry: Arc<ProcessEntry>,
    mut child: ChildHandle,
    readers: Vec<JoinHandle<()>>,
    reader_done: Vec<Arc<AtomicBool>>,
) {
    // Assigned on every exit path of the loop below.
    let terminal: Option<TerminalStatus>;
    let mut final_flags = None;
    let mut leader_done_at = None;
    loop {
        let now = Instant::now();
        let (last_activity, call_deadline, stdin_write_deadline) = {
            let state = entry.state.lock().expect("process entry lock");
            (
                state.last_activity,
                state.call_deadline,
                state.stdin_write_deadline,
            )
        };
        let cancelled = entry.owner_cancel.is_cancelled();
        let timed_out = now >= entry.started + entry.limits.max_lifetime
            || now >= last_activity + entry.limits.idle_timeout
            || call_deadline.is_some_and(|deadline| now >= deadline)
            || stdin_write_deadline.is_some_and(|deadline| now >= deadline);
        let terminated = entry.terminate_requested.load(Ordering::Acquire);
        if cancelled || timed_out || terminated {
            final_flags = Some((timed_out, cancelled, terminated));
            terminal = Some(child.terminate_tree());
            break;
        }
        // Observed, not reaped: `terminate_tree` may still signal the group
        // below and needs the leader to hold its id (2026-11-23 audit A-2).
        if leader_done_at.is_none() {
            match child.leader_exited() {
                Ok(true) => leader_done_at = Some(now),
                Ok(false) => {}
                Err(error) => {
                    terminal = Some(wait_failed(error));
                    break;
                }
            }
        }
        if let Some(done_at) = leader_done_at {
            if reader_done.iter().all(|done| done.load(Ordering::Acquire)) {
                // Reaped last: the readers are done, so no group signal follows.
                terminal = Some(child.settle().unwrap_or_else(|_| unknown_status()));
                break;
            }
            if now >= done_at + DRAIN_GRACE {
                terminal = Some(child.terminate_tree());
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    for reader in readers {
        if wait_thread_finished(&reader, DRAIN_GRACE + KILL_GRACE) {
            let _ = reader.join();
        }
    }
    let mut terminal = terminal.unwrap_or(TerminalStatus {
        exit_code: None,
        signal: Some("unknown".into()),
        timed_out: false,
        cancelled: false,
        terminated: false,
    });
    let (timed_out, cancelled, terminated) = final_flags.unwrap_or((false, false, false));
    terminal.timed_out = timed_out;
    terminal.cancelled = cancelled;
    terminal.terminated = terminated;
    let mut state = entry.state.lock().expect("process entry lock");
    state.terminal = Some(terminal.clone());
    drop(state);
    entry.changed.notify_all();
    entry.stdin.lock().expect("process stdin lock").take();
    if let Some(sink) = &entry.notice_sink {
        sink(ProcessNotice {
            session_id: entry.id,
            exit_code: terminal.exit_code,
            signal: terminal.signal,
            timed_out: terminal.timed_out,
            cancelled: terminal.cancelled,
            terminated: terminal.terminated,
        });
    }
}

fn shell_command(command: &str) -> (OsString, Vec<OsString>) {
    #[cfg(unix)]
    {
        (OsString::from("/bin/sh"), vec!["-c".into(), command.into()])
    }
    #[cfg(windows)]
    {
        (OsString::from("cmd.exe"), vec!["/C".into(), command.into()])
    }
}

fn group_status(status: std::process::ExitStatus) -> TerminalStatus {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt as _;
        TerminalStatus {
            exit_code: status.code(),
            signal: status.signal().map(|signal| signal.to_string()),
            timed_out: false,
            cancelled: false,
            terminated: false,
        }
    }
    #[cfg(windows)]
    {
        TerminalStatus {
            exit_code: status.code(),
            signal: None,
            timed_out: false,
            cancelled: false,
            terminated: false,
        }
    }
}

#[cfg(not(windows))]
fn pty_status(status: portable_pty::ExitStatus) -> TerminalStatus {
    TerminalStatus {
        exit_code: Some(status.exit_code() as i32),
        signal: status.signal().map(str::to_owned),
        timed_out: false,
        cancelled: false,
        terminated: false,
    }
}

fn terminate_group(child: &mut command_group::GroupChild) -> TerminalStatus {
    #[cfg(unix)]
    {
        terminate::terminate(
            &mut terminate::GroupCommand(child),
            terminate::GracePeriod::UntilLeaderExit,
            killed_status,
        )
    }
    #[cfg(not(unix))]
    {
        let _ = child.kill();
        child
            .wait()
            .map(group_status)
            .unwrap_or_else(|_| killed_status())
    }
}

#[cfg(test)]
mod outcome_tests;
#[cfg(test)]
mod receipt_tests;
#[cfg(test)]
mod tests;
