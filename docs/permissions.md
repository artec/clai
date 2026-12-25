# Permissions

CLAT separates three questions that are easy to conflate:

1. **May this project activate agent capabilities?** — project trust.
2. **May this tool call run without asking?** — permission mode and tool
   effect.
3. **Where may the operation reach?** — path/write scope and extension
   capabilities.

Every side-effecting tool call passes through the same core permission pipeline.
The TUI and PWA present decisions; they do not own the policy.

## Permission modes

Interactive local clients use three session-scoped modes:

| Tool effect | Read Only | Project Write (default) | Full Access |
|---|---|---|---|
| `Pure`, `Read`, `SessionWrite` | allow | allow | allow |
| `Write` | ask | allow | allow |
| `Network`, `ExternalRead` | ask | allow | allow |
| `Execute` | ask | allow only with a prepared native sandbox invocation; otherwise ask | allow |
| `Destructive` | ask | ask | allow |
| `UIStructureRead` | allow | allow | allow |
| `UIAction` | ask each time after application consent | ask each time after application consent | application consent, plus individual approval for sensitive actions |

Native web tools have an address-aware gate in addition to the ordinary
Network permission effect. **Full Access** implicitly authorizes non-public
destinations for built-in `web_search`/`web_fetch`: no separate per-host/IP
prompt, including when a TUN DNS maps public domains into fake-IP space.
The tool retries a blocked request once with exactly the DNS answers resolved
for that host (no blanket 198.18.0.0/15 allowlist), and does not save a
persistent host grant. DNS pins, URL-shape validation, cancellation, timeouts
and response limits remain enforced.

In **Read Only** and **Project Write**, non-public destinations — loopback,
RFC1918, link-local, fake-IP ranges, literal IPs and public-looking domains
that resolve privately — still require interactive consent (Allow once /
Always allow this address range / Deny). "Always allow" remembers the IANA
special-use block that contains the resolved private address, such as
`198.18.0.0/15` for a TUN fake-IP, not the hostname. A later name whose
private answers all fall inside a remembered block does not prompt. Older
per-host grants still apply to that host.
Public targets do not prompt. **Headless** runs have no interactive session
mode and fail closed without an existing consent. The native override does
not apply to guest/WASM network capabilities.

Project Write is the daily-driver mode: file edits and network/search tools run
without interruption. Native commands run without prompting when that invocation
is bound to macOS Seatbelt or the Windows ACL runner. Linux commands, third-party
Execute tools, explicit `network: true` requests and destructive operations still
ask. Full
Access removes mode-level tool prompts and unlocks absolute-path writes, so cold
switches require a separate warning confirmation. Tool-specific safety checks
may still apply, but native Web address consent no longer asks again in Full
Access; UI action and external capability consent retain their own policies.

Read Only does not create a hard deny. It asks before every side effect and
still confines approved writes to the project. A deny always comes from the
approver or from an unavailable approver, not from a table-level mode rule.

CLAT deliberately has no "read-only shell command" approval allowlist. An
apparently harmless command can contain a write, network call, or destructive
suffix. Native `run_command` and `exec_command` instead prepare and freeze the
actual sandbox plan before permission review. Project Write bypasses Ask only
for Seatbelt `full` or Windows ACL `partial` workspace-write enforcement, with
no explicit network request. The Windows read/network/hard-link limitations
below remain part of this boundary. `write_stdin` qualifies only through the
actual facts of a command session owned by the same run.

A call that cannot start does not ask. That includes a `write_stdin` id with
no session in the current run, a workdir outside the active scratch, and
`sandbox: off` outside Full Access. The tool returns that error directly.
Allowing it would not create the session or widen the plan. A runnable command
whose enforcement is not the automatic workspace grant still asks, including
explicit `network: true` and Linux's unenforced provider. Mode/run changes
invalidate a prepared invocation rather than rebuilding it with wider
authority. `sandbox: off` requires Full Access. Third-party Execute tools
cannot mint the native proof.
Read Only, Full Access, Destructive and the classic headless approval policy
retain their existing decisions. Approval reasons for prepared native commands
include enforcement status.

### Session persistence

The active mode is a session property. Interactive switches append a DSH
`sandbox/mode` event:

```json
{"mode":"read-only"}
{"mode":"workspace-write"}
{"mode":"danger-full-access"}
```

The latest event wins. New sessions begin in Project Write, resuming restores
that session's own value, and mode never leaks between sessions. Sessions from
before the mode vocabulary existed also default to Project Write.

If journaling a mode switch fails, the in-process switch remains effective for
the current process and a notice reports the persistence failure. The retired
`permission_modes.json` file is not read.

Headless `clat exec` does not use this session-mode system. It always uses the
SafeByDefault classifier described below and does not append mode events.

### Switching modes

The terminal and browser expose the permission preset as a separate setting.

- **TUI `/perm` or `/permission`** — choose any mode. A cold switch to Full
  Access requires a second confirmation. This is also the normal downgrade
  path.
- **PWA Workbench settings** — calls the core setter through
  `permission.set`. `danger-full-access` additionally requires
  `confirm: "danger-full-access"`; a checked browser control alone is not
  authority.

An approval applies to the current tool call. Switch presets explicitly with
the permission picker or settings. The chosen preset applies at the next
permission check, and any open approval still requires its own decision.

## Tool-effect classification

Each tool declares one `ToolEffect`:

| Effect | Meaning |
|---|---|
| `Pure` | deterministic computation without external reads or writes |
| `Read` | trusted native read capability |
| `SessionWrite` | CLAT-local session metadata only, such as `todo_write` |
| `ExternalRead` | extension-provided read capability |
| `Network` | read-oriented network access |
| `Write` | file or external-state mutation |
| `Execute` | process or command execution |
| `Destructive` | mutation with destructive or insufficiently declared semantics |
| `UIStructureRead` | read-only inspection of an application's accessibility tree, including waits (macOS/Windows) |
| `UIAction` | dispatching an approved semantic action to an application (macOS/Windows) |

`SessionWrite` is narrow: a tool that also touches project files, processes,
or the network must not use it.

For `clat exec` and other classic headless clients, `SafeByDefault` allows only
`Pure`, `Read`, `SessionWrite`, and `UIStructureRead`; every other effect asks. This is identical
to the Read Only decision column, but it is not a journaled interactive mode.

## Interactive approval

When policy returns `Ask`, the run pauses before middleware or tool invocation
and emits a `PermissionRequest` containing the final tool name, effect, reason,
and complete arguments.

The TUI renders dangerous native calls as readable previews:

- `edit_file` shows the old and new snippets as a diff;
- `write_file` shows the target and full content;
- `export_patch` shows the artifact target and exports current workspace edits
  into fresh Git-ignored local artifacts; it does not stage, commit or publish;
- `run_command` shows the command, working directory, timeout, sandbox request,
  and whether network is requested;
- other tools show formatted JSON plus all top-level field names.

Long previews scroll with arrows, PageUp/PageDown, Home, and End. Allow remains
disabled until the final line has actually been visible; jumping directly to
End does not count. If the terminal cannot display any argument line, the user
must enlarge it. Deny is always available.

An allow proceeds into middleware and invocation. A deny never invokes the
tool and returns a structured error result to the model, allowing the run to
adapt. Dropping a dialog disconnects its one-shot response channel and resolves
fail-closed instead of deadlocking shutdown.

### Headless approval

With terminal stdin, `clat exec` displays the request only while it is pending.
Input typed before the request is discarded. `y` or `yes` + Enter allows,
case-insensitively (for example `Y`, `YES` or `Yes`); `Esc` or any other answer
denies. Ctrl-C resolves the wait and cancels the run.

With piped stdin, no person can answer. Every `Ask` becomes unavailable/denied
and the model receives the tool error. `--yes` installs an allow-all approver;
it does not replace sandbox policy. On macOS classic headless commands still
use the workspace-write Seatbelt profile by default. Windows uses partial ACL
write confinement; Linux `auto` is an explicitly reported no-enforcement
fallback requiring external containment for unattended `--yes` execution.

### Server approval

Local browser access is automatic behind exact loopback Host, matching or
absent Origin, and non-cross-site Fetch Metadata checks. With Origin present,
missing Fetch Metadata fails closed, except a WebSocket upgrade whose Origin
equals `http://<Host>`. Browsers omit Sec-Fetch-Site on that handshake.
Remote authorities require an explicit Bearer credential or an authority-bound,
expiring HttpOnly session cookie;
credentials never bypass cross-site checks. Browser localStorage no longer
stores new raw access credentials. This authentication boundary does not grant
project trust, approve tools, or change the permission mode. See
[local server security](usage.md#security-boundary).

Conversation sharing uses the current project's read-only history access.
When you send a shared conversation, its quoted text enters the destination
conversation and the model request. Tool permissions continue to follow the
destination conversation.

The workbench CSP permits generated inline styles for the bundled terminal and
editor renderers (fonts, terminal cell dimensions, colors and cursor placement).
Scripts remain same-origin only; inline scripts and eval stay blocked. This style
allowance does not grant native commands, terminal input or filesystem access.

`clat serve` publishes an `approval.requested` SSE frame. An authenticated
client answers through `approval.respond`; the first answer wins and late
answers receive `not-pending`. Cancellation, a ten-minute timeout, or losing
all event subscribers while a request is pending resolves it as deny.
Clients joining while approval is pending receive the unresolved request too.
Resolution publishes a `notice` with kind `approval_resolved` and the request
ID, so clients can mark that specific prompt resolved. The PWA retains buttons
until that client answers: a late answer receives `not-pending` and displays
“already answered elsewhere”. A confirmed local answer is not overwritten by
a delayed notification. The attached TUI dismisses its matching dialog. Merely closing
one client's prompt on disconnect does not submit a denial on another client's
behalf; the server retains the timeout and all-subscribers-lost policy above.

### ATLink remote chat

The [project's away mode](atlink.md#away-mode-for-a-connected-project)
can further restrict an ATLink chat. The Host applies the current profile
after the base policy and prepared tool requirements. It preserves denials
and unavailable decisions. A temporary profile rejects requests that
still need human approval. The Host checks again after a human response
so an outstanding approval cannot bypass a newly applied restriction.

### WeChat approval

When `clat serve --im wechat` is enabled, an explicitly paired WeChat user can
answer permission requests for that user's mapped session. The chat projection
contains a random request ID, tool name, effect, and a bounded redacted reason.
It intentionally does not send full tool arguments, command lines, or sensitive
paths through the IM service. If that summary is insufficient, deny the request
and review the complete arguments in the TUI or Workbench.

Only one of these exact standalone messages is an answer:

```text
/allow <requestId>
/deny <requestId>
/always <requestId>
```

The request ID is scoped to the paired user; the first matching answer wins.
An ID belonging to another user, an unknown or expired ID, extra words, an
embedded command, or natural language such as “allow it” has no approval
authority. Run cancellation and the ten-minute deadline both resolve the wait
as deny.

`/allow` affects one pending call. `/always` is an explicit escalation: before
that call proceeds, CLAT switches the current session to Full Access through
the same core session-mode setter and journal path used by local clients. It
does not create a global allowlist. Removing the paired user or unbinding the
bot prevents later messages from approving or starting work; unbinding also
clears the old credential's replay and chat-mapping state.

### Feishu approval

A Feishu connection started with **Start receiving** in Settings → Remote, or
with `clat serve --im feishu`, uses the same approval messages for a paired
Feishu user. The projection is text only: a request ID, tool name, effect, and a
bounded redacted reason. The exact `/allow`, `/deny`, and `/always` messages
above have the same scope and the same ten-minute deny deadline. Unbinding the
Feishu app clears that section's grants, mappings, and receipts. It does not
change the WeChat section.

### Telegram approval

A Telegram connection started with **Start receiving** in Settings → Remote,
or with `clat serve --im telegram`, uses the same approval messages for a
paired Telegram user. The projection is private-chat text only. The exact
`/allow`, `/deny`, and `/always` messages above have the same scope and the
same ten-minute deny deadline. Unbinding the bot clears that section's
grants, mappings, and receipts. It does not change the WeChat or Feishu
sections. A Feishu run that is already going stays owned by Feishu; a new
Telegram message cannot steer it.

## Project trust

Trust controls whether a repository may activate project-aware capabilities at
all. Until trust is accepted:

- no project file is read;
- no session or model credential is loaded into a trusted scope;
- no MCP subprocess or remote connection starts;
- no model request or native project tool can run.

Trust is remembered by canonical project path. The type boundary between
`BootstrapApplication` and `TrustedProjectApplication` prevents pre-trust code
from acquiring trusted services accidentally.

Trust does not mean every future tool call is approved. After mount, the active
permission mode and path scope still apply.

## Workflow and language-intelligence boundaries

Plan Mode is stricter than a prompt convention but narrower than an OS
sandbox. One frozen `ToolAccessPolicy` removes side-effecting schemas from the
model and also rejects forged/direct/plugin-host calls. It does not terminate or
re-sandbox already mounted extension code; those components keep their own
runtime boundaries.

The native `skill` loader is `Read`. Loading a `SKILL.md` body or referenced
resource never inherits Execute authority. A `requires-execution: true` skill is
model-visible only after the platform's required sandbox capability has
graduated, and its script still runs only through normal `exec_command` or
`run_command` as `Execute`, with the ordinary approval and ProcessService path.

The optional `lsp` tool is always `ExternalRead`. It is absent from Plan Mode and
may spawn only the executable chosen in the user-level `lsp.json`; the spawn
requires the project-read/temp-write OS sandbox with network disabled. If that
required provider is unavailable, CLAT fails before spawning the server.

Memory, goals, and subagents narrow authority independently of the current
permission mode:

- only direct user commands/Application APIs write `memory.json`; the model's
  `memory_search` surface is `Read`, bounded, and cannot promote project memory
  into user scope;
- `update_goal` is `SessionWrite`, uses expected-revision CAS, and cannot bypass
  a registered acceptance verifier. Arming continuation is user-only and
  process-local; each continued tool call still passes through the original
  run permission policy. The verifier constrains only model completion
  candidates submitted through `update_goal`. The Web/Desktop **Accept result**
  action is the user's explicit final authority: it may complete any non-complete
  current goal without satisfying the verifier, while still using the current
  revision/CAS transition and durable `goal/change` commit;
- `delegate_readonly` is `SessionWrite` because it spends model tokens and
  records parent-session provenance. It is available by default outside Plan
  Mode when the built-in plugin is mounted. `/sub off` opts out for the session.
  Children use a separate fixed access snapshot containing only
  project-relative `list_files`, `read_file`, and `search`; absolute paths,
  third-party `Read` tools, host sampling, approval, write, execute, network,
  interaction, LSP, memory, and recursive delegation are structurally absent.

The ordinary parent read tools still accept absolute paths as described below.
That ambient-read behavior is deliberately **not** inherited by a child.

## Read and write scope

Permission decides whether a call asks. Path scope independently decides what
the operation may address.

### Reads

Native read tools accept absolute paths in every mode. This follows the current
DSH-aligned rule that reading is not project-confined. Project-relative paths
still reject `..` traversal and use symlink-aware capability resolution.

Image authority is deliberately narrower than this ambient read rule.
`view_image` is a `Read` tool, and it is registered in a run's model-facing
catalog whenever the frozen model route accepts image input (officially-declared
built-in visual presets across every vendor, or a custom route unlocked by a
passing `/vision-probe`). Routes that do not natively carry images on `role:
"tool"` still use `view_image` safely through a deterministic follow-up `user`
image message after the tool-result batch. Its argument must resolve through
exactly one of four authorities:

- an `attachment_id` reachable from the active session (also supports `crop`
  zooming against the high-resolution stored image);
- a `project_relative_path` resolved through the project's no-follow reader;
- an unforgeable current-run `run_scratch_ref` minted by core; or
- an explicit `absolute_path` for images outside the project: sensitive system
  and credential directories (`.ssh`, `.gnupg`, `.aws`, `.kube`, `.clat`,
  `/etc`, etc.) are blocked in every mode including Full Access; **Read Only**
  and **Project Write** require interactive user confirmation (showing path,
  file size, and model-provider transfer notice, with once / folder-for-session
  / deny choices); **Full Access** skips the prompt while keeping the sensitive
  directory fence and no-follow regular-file/magic checks; headless runs fail
  closed.

Full Access does not widen the visual catalog to text-only routes, and read-only
subagents never receive `view_image`. A successful invocation returns a typed
image tool result to the provider; journal and client events retain only the
fenced reference and metadata, never the host path or image bytes.

PWA draft upload ids follow a different boundary. They are random, short-lived,
Host-authentication- and selection-generation-bound capabilities for pre-admission raw
files. `prompt.send` and `steer.send` may reference those ids, but the browser
cannot name a server path or turn an upload id into a durable attachment
without core validation and the journal commit point. Session/project switch,
token rotation, expiry, rollback, and unclaimed steering invalidate or release
the corresponding authority.

The consequence is intentional and important: Read Only means "ask before
side effects," not "the agent can read only this repository." Do not start CLAT
with a model or extension you would not trust with local readable data.

### Writes

`WriteScope` is derived from the same mode cell used by permission checks for
the native `write_file` and `edit_file` tools:

| Client/mode | Writable paths |
|---|---|
| TUI/PWA Read Only | project-relative only, after approval |
| TUI/PWA Project Write | project-relative plus absolute writable roots (workspace and active scratch; Unix also `/tmp` and process temp) |
| TUI/PWA Full Access | project-relative and absolute |
| `clat exec` | same workspace-write roots; `--yes` changes approval only |

The writable-root set has one core-owned definition consumed by native path
fences and OS providers. Windows grants only workspace + private run scratch;
Unix retains `/tmp` and process temp for existing command compatibility. A
scratch directory is minted outside the project for each run (Unix mode 0700),
its path is supplied to the model for disposable scripts, and it is removed
after run processes are reaped. Read Only gains no extra native write roots;
Full Access remains unrestricted. Creation errors abort the run rather than
falling back to writing temporary scripts in the project. Cleanup errors are
reported as run failures; abrupt process termination may leave temporary files.

This table governs CLAT's native write/edit/patch path resolver; command
confinement is a separate boundary. On macOS, classic headless, Read Only and
Project Write commands default to a functionally probed Seatbelt profile.
Classic/Project Write can write only the canonical project, `/tmp`, and the
process temporary directory and the active private scratch directory; Read Only cannot write the project. Network is
denied unless the tool call explicitly sets `network: true`. Full Access is
deliberately unconfined.
The current profile intentionally permits account-readable filesystem reads,
inherits CLAT's environment, and permits Workspace Write commands to use those
temporary roots. It is graduated write/network confinement, not a
container or a secret filter.

Windows `auto` and `required` use the built-in `windows-acl` runner. A restricted
token, capability SIDs and Low integrity constrain filesystem writes; a
kill-on-close Job contains ordinary descendants. The runner is the same CLAT
binary, and token, ACL, runner or Job failures refuse execution. Facts report
`enforcement=partial`: reads and network remain unrestricted, and NTFS hard-link
aliases can bypass path confinement. `network: false` does not block Windows
network traffic. Private run scratch replaces TMP/TEMP; shared system temp is
not a write grant. LSP and execution-required skills remain unavailable on
Windows because their stronger required boundary has not graduated.

Workspace grants leave persistent capability ACEs, an ambient delete-child
deny and Low integrity labels on the workspace tree. These changes are
invisible to ordinary file listings and are intentionally retained across
runs. Initial ACL propagation can take tens of seconds on large trees;
protected ACLs or unsupported filesystems fail closed rather than widening
authority. Private scratch grants are revoked during run cleanup.

Linux `auto` reports `provider=none, enforcement=none`; `required` fails closed.
On Linux, `clat exec --yes` therefore retains the account's ordinary authority.

Project-relative writes bind all parent creation, inspection, temporary-file
creation, and rename operations to opened directory capabilities. Final
symlinks are rejected. Under Full Access, CLAT canonicalizes and opens the
absolute target parent before applying the same atomic discipline.

`run_command` always runs in the canonical project root. `exec_command` accepts
a project-relative existing directory or an absolute existing directory inside the active scratch root. Both use the same ProcessService
and sandbox plan. `sandbox: "off"` is accepted only under interactive Full
Access; `required` refuses when the current platform/policy cannot provide the
claimed confinement.

## Native side-effecting tools

| Tool | Effect | Core guarantees |
|---|---|---|
| `write_file` | `Write` | content ≤1 MiB; default atomic create-only publication; explicit overwrite:true permits whole-file replacement preserving mode bits; capability-relative path operations |
| `edit_file` | `Write` | target/result ≤1 MiB; exactly one text match; cooperating writers serialized; source snapshot revalidated before atomic replace |
| `export_patch` | `Write` | repository root; fresh Git-ignored project-relative artifacts; standard binary-safe patch plus SHA manifest written last; 128 files, 1 MiB patch/per-file, 8 MiB total source; code-edit recovery ledger excludes artifacts |
| `exec_command` | `Execute` | run-owned session; project-relative cwd; incremental stdout/stderr or real PTY; 256 KiB transient rings; sandbox facts; max 8 active jobs |
| `write_stdin` | `Execute` | poll/input/close/terminate one same-run session; ≤256 KiB per write with a 5 s backpressure deadline; characters redacted from durable `tool/call`; sensitive model input rejected |
| `run_command` | `Execute` | one-shot ProcessService wrapper; canonical project cwd; ≤600 s call timeout; owned process-group termination; 32 KiB stdout/stderr compatibility result |

The edit lock coordinates CLAT writers, not arbitrary external editors.
Snapshot revalidation reports a conflict when a cooperating or visible
concurrent change occurs; no advisory filesystem lock can make unrelated
processes transactional.

Commands inherit the CLAT process environment. That is useful for normal
tooling and also means secrets exported in the launching shell are visible to
approved commands even under a filesystem/network sandbox. Seatbelt is not an
environment-secret filter.

## macOS application interface permissions

CLAT uses the macOS Accessibility APIs in the process that runs the tools.
In **Settings → Computer Use**, select **Request macOS access** when the
Host lacks access. In the TUI, use `/ui-consents request-accessibility`.
macOS handles the request on the Mac running the tools. Enable access under
**System Settings → Privacy & Security → Accessibility**, then refresh the
status. The optional macOS Desktop picture-in-picture view uses a separate Screen
Recording permission and an existing consent for the app. Live frames stay
in local memory.
Interface calls run outside the command Seatbelt sandbox and have their
own permission checks.

- `ui_apps`, structural `ui_tree` reads and structural `ui_wait` conditions
  can run in Plan Mode and in headless sessions. Values start hidden.
  CLAT masks fields identified as secure by Accessibility.
- Value reads, value comparisons and actions require interactive consent
  for the application. The choices are **Allow for this session**,
  **Always allow**, and **Deny**. A session decision takes precedence over
  a cross-session decision. The control plane stores up to 256 decisions
  in `ui-consents.json` by application identity and scope.
- Read Only and Project Write require individual action approval after
  application consent. Full Access also asks each time for controls whose
  labels indicate sensitive operations such as submitting, deleting or
  purchasing. Actions and value reads are blocked in Plan Mode and without
  an interactive question channel.
- Actions against CLAT or the terminal hosting its approvals are blocked.
  Browser and unclassified application actions require a standalone local
  TUI with a verified terminal ancestor. A shared Host permits actions
  on recognized native system apps such as Finder and TextEdit.
- An action rechecks the running process, window or menu, element, label
  and supported action after approval. `activate` brings that window's
  application to the front. `activate_app: true` does this inside the same
  call, then rechecks the target before dispatching the original action.
  If activation fails, the original action is not dispatched. `raise` only
  raises a window inside its application and does not activate it. A
  dispatch while the application is not in front carries a warning: an
  action that depends on keyboard focus or a text selection may have no
  effect. Each call, including one with `activate_app`, counts as one of
  the 20 actions allowed in a run. Three consecutive actions on the same
  element with unchanged observable state stop further repetitions. The
  stop means the action was dispatched and the observed state did not
  change, which can happen when the application is not in front or the
  control does not respond.
- Use `/ui-consents` to list decisions for the current session and across
  sessions. Use `/ui-consents revoke session APP_ID` or
  `/ui-consents revoke always APP_ID` to remove the selected decision.
  Revocation invalidates affected handles, cancels pending approvals and
  blocks any dispatch that has yet to cross the authorization boundary.
  In the workbench, **Settings → Computer Use** shows the Host process’s
  Accessibility status and lets you revoke individual consent decisions.

## Windows application interface permissions

CLAT uses Windows UI Automation in the process running the tools. The Host
needs an unlocked interactive desktop. The target must run in the same
Windows session under the same user without elevation or a higher integrity
level. CLAT masks password values and controls whose password status it
cannot confirm. The Windows backend supports reading, waiting and a limited
set of UI Automation actions on an observed window.

Windows uses the same application consent, Plan Mode, per-action approval,
revocation and action limits described above, including `activate` and
`activate_app`. Bringing a window to the front uses `SetForegroundWindow`.
If Windows refuses, CLAT reports the failure and does not dispatch the
action. A shared Host permits actions
on recognized native Windows apps such as File Explorer and Notepad.
Browser and unclassified targets require a standalone TUI with a verified
local console. CLAT, the approval console and protected system applications
are fenced. **Settings → Computer Use** reports the connected Host's Windows
desktop status and lets you revoke individual application decisions.

## MCP effects

MCP annotations are untrusted hints used only to choose a conservative effect:

| Annotation shape | CLAT effect |
|---|---|
| read-only, closed world | `ExternalRead` |
| read-only, open world | `Network` |
| destructive or missing/ambiguous | `Destructive` |
| non-destructive, open world (`openWorldHint` defaults to true) | `Network` |
| non-destructive, closed world | `Write` |

An MCP server cannot claim the auto-allowed native `Read` effect. Under Read
Only every MCP call asks. Under Project Write, ExternalRead, Network, and Write
follow the mode table; Destructive still asks. Full Access skips the approval
dialog, but protocol resource limits and the per-run sampling budget remain.

For the subprocess environment, secret storage, and network threat model, see
[MCP security posture](mcp.md#security-posture).

## WASM capabilities and write grants

Permission mode expresses trust in the agent's requested operation. A WASM
component is third-party code and receives a separate capability boundary.

The project root is preopened read-only. A component declaring write-capable
tools can receive project write access in Project Write or Full Access, and
configured extra directories only in Full Access. Before those preopens become
read-write, the user approves a grant bound to:

- plugin name;
- component SHA-256;
- exact directory set.

Changing any member requires a new approval. Rejection keeps that run
read-only; a non-interactive run without a stored grant fails closed. Grant
records live in `~/.clat/plugin-grants.json` and can be revoked by deleting the
matching record. See [WASM plugins](wasm.md#filesystem-write-grants).

## Package capability review

`clat plugin install/update --accept-capabilities` is an install-time review,
not a replacement for runtime permission checks. It accepts the manifest's
static ceiling (tools, prompts, sampling, elicitation, host context and named
host tools). A later update that adds any ceiling entry stops until it is
accepted explicitly; same/subset updates and rollback to an already accepted
artifact do not widen authority.

Runtime calls still pass the ordinary permission policy, project fence,
cancellation and tool pipeline. WASM write preopens still require their
separate hash/directory-bound grant. For MCP packages, capability review cannot
sandbox arbitrary executable code; the package trust label and MCP security
posture remain visible distinctions. See [CLAT plugins](plugins.md).

PWA package management uses the same review requirement. Its local host first
verifies a package proposal, then requires explicit approval of the reviewed
capabilities and native executable access before activation. Consent to install
does not approve later Network/Write/Execute tool calls: they continue through
the ordinary per-run permission policy. Management credentials never go to the
public market. See [PWA plugin control](plugins.md#install-and-manage-from-the-pwa-or-tui).

## Core design

Each Run Scope creates `InteractivePermissionPolicy` around one classifier:

- `SafeByDefault` for classic/headless operation;
- `ModePolicy` for TUI and serve/PWA, reading a shared
  `Arc<RwLock<PermissionMode>>` on every check.

The same mode cell feeds `WriteScopeSource`, so prompt decisions and path
permissions change at the same call boundary. `escalation_targets` is the
single source of truth for which wider modes can allow a pending effect.

The execution order is fixed:

```text
final tool arguments
  → permission decision
  → ordered tool middleware
  → tool invocation
  → ordered post observers
```

This ordering is an architecture contract. Moving permission behind middleware
would let extension code observe or act on a call before the user authorizes
it. Frontend code may change presentation, but it must continue to inject the
approver and delegate all semantics to core.

### Plan documents and workflow execution

Saving a plan document is a narrowly scoped, core-owned session metadata effect:
it creates a private Markdown projection of journaled text in that session only.
It does not permit general project writes, command execution or external access
in Plan Mode. The existing frozen tool-access policy continues to apply.

**Approve and execute** is explicit authority to leave planning and start the
bound goal after the planning worker settles; opening a document, switching
views or merely saving/approving it does not grant that authority. The goal uses
the existing injected permission approver. **Stop and enter Plan mode** waits for
the old execution to end before the new policy takes effect; manual stop cancels
that pending transition. Human acceptance remains a separate explicit action.

## Explicit human development actions

The project editor, Git controls and independent terminals are trusted-client human
operations. Their authorization is distinct from the selected Agent permission mode:
you can edit your project while the Agent plans read-only. Core services enforce the
project/path boundary, versions, input ownership and operation receipts. No Agent tool
accepts a parameter that turns its call into a human action; the new human service is
not published in the model's tool registry.

Clicking Commit with an empty message explicitly authorizes description generation and
one commit of the approved staged snapshot. Generating a description alone does not
commit. Git configuration can run hooks, filters, signing and credential helpers during
human writes; CLAT respects those settings and does not silently skip a failed hook.
Destructive UI actions require explicit confirmation and use bounded recovery copies.
No normal editor/Git operation implicitly grants the Agent broader access.

A human terminal is an ordinary user shell, with the OS account's filesystem/network
permissions, rather than an Agent sandbox. Creating it explicitly authorizes that shell;
input requires the current client control lease. On the desktop, that lease is carried
by one persistent local connection instead of a request per keystroke. The connection
is accepted only for the current lease. Observers, including other desktop windows,
cannot write through it and must explicitly take control.
Closing a view does not end it, while closing the terminal/Host reaps its process tree.
Clipboard-writing terminal escape sequences are ignored; copying is a user action.

Desktop font discovery is a read-only device presentation operation, guarded by
the same main-window origin check and an explicit Tauri capability. It exposes
font names only to the local client, never to the Host or Agent tools.

Git repository selection uses core-issued identities within the trusted project's
scope. A client cannot select an arbitrary filesystem path by sending a repository
ID. Nested repository discovery skips symbolic-link directories and Git metadata
contents. Submodule initialization is never an implicit consequence of browsing.
Historical version reads remain read-only with executable Git filters/drivers
isolated; actual human mutations retain the existing hooks, signing, confirmation
and staged-version checks. Selecting another repository does not change Agent mode.

### First-use setup

Trusting a directory does not grant Full Access. Setup preserves the existing
project trust and Agent permission policies. The explicitly triggered connection
check is a standalone model request with a fixed text input and no tools or
project/conversation data. It cannot act as an Agent execution or change model
capability permissions. Model settings remain shared across the same Host storage
root, and setup APIs use the existing authenticated RPC channel. Deferring model
setup does not prevent separately authorized manual file, Git or terminal use.


## ACP external Agents

Trust is explicit per project and tied to the executable and launch
configuration. A trusted local Agent runs with the Host account's permissions
and may act within its own process without an ACP request. CLAT mediates only
the actions that come through its ACP callbacks. Project text writes require
approval and a target recheck. Client-hosted terminal requests are subject to
the advertised platform policy and approval. Revoking trust cancels active
work and closes idle connections for that project.

The result of a user delegation becomes reference material in the original
CLAT session's normal admission path. That session's current permissions
apply. See [ACP external Agents](acp.md).
