# CLAT plugins and package model

CLAT has one plugin product surface with multiple delivery runtimes. The goal
is a future CLAT marketplace that can index both DSH-compatible packages and
CLAT-native packages without pretending that JavaScript and Rust share an ABI.

## Runtime choices

| Authoring/runtime | Boundary | Best for |
|---|---|---|
| Rust built-in `Plugin` | statically linked catalog | CLAT core and audited first-party services |
| Rust → WASM component | `clat:plugin@0.1.0` WIT | portable CLAT-native third-party plugins |
| DSH/Cordis adapter | MCP stdio + CLAT host extension | reusing existing DSH TypeScript plugins |
| General MCP | stdio or Streamable HTTP | services in any language or hosted capabilities |

The [official DSH web recipe](web.md) composes pinned, unchanged npm packages
and builds a standalone MCP executable plus manifest for runtime-free installs.

Rust developers can therefore implement the same language-neutral behavior as
a DSH plugin: tools, prompts, sampling, elicitation, host context, filesystem,
shell, and the documented read-only session/agent mirrors. They do not
implement the TypeScript `apply(ctx)` source ABI. A portable Rust marketplace
package should compile to WASM/WIT; CLAT does not expose a dynamic-library ABI,
because Rust compiler ABIs are not stable enough for a durable plugin market.

### Built-in agent capability plugins

First-party agent capabilities use the same static `Plugin`/service/lease
lifecycle as other built-ins. They are independently removable catalog entries,
not UI special cases. Configurability follows the explicit Application service
contract below. The current workflow/intelligence set is
`builtin.plan_mode`, `builtin.skills`, `builtin.language_intelligence`,
`builtin.context_inspector`, `builtin.memory`, `builtin.goal`,
`builtin.subagent`, `builtin.task`, and `builtin.output_shield`. Omitting one removes its commands/tools/service; closing the
Trusted Project scope revokes its leases and joins owned workers.

This internal packaging does not make a capability a downloadable marketplace
package. Memory, goal, subagent, and durable task recovery currently depend on CLAT-owned Rust runtime
interfaces and durable-event gates; they may become portable only after those
contracts have an interoperable external ABI.

The **Built-in** view in Extensions exposes the static plugins actually mounted
in this Host's trusted projects. Names and responsibilities follow the current
interface language. Each entry shows the bundled CLAT version and project
instances. Technical details present status, scope, configurability, dependencies
and owned capabilities in a readable table, using localized plugin and action
names. The expandable **Original JSON** retains the original plugin id, service
ids, tools, commands and other instance fields. **Copy**, beside **Original JSON**, copies that original
runtime information for troubleshooting; it is not an editable
`builtin-plugins.json` configuration and does not change settings.
A mounted adapter does not imply that its external provider,
account or language server is ready. Closed projects disappear on refresh.

`builtin.development` owns the human editor, Git and persistent-terminal service.
`builtin.draft_images` owns all new user image input, including clipboard, browser
uploads, direct attachments, steering and WeChat media, before message admission. Both enter through the same typed service and cleanup lifecycle as
other static plugins. Closing the project stops development operations and
reclaims transient attachments even when a client retains a service handle;
late uploads cannot publish into the closed store. Durable attachments and
message admission remain session-owned.
Transient source deletion stays under a storage-root directory capability,
including upload cancellation and expiry cleanup; a replaced parent symlink
cannot redirect these deletions outside storage. Connection-local clipboard
buffers in Host clients remain client-process resources, outside this Host's
project inventory.

Built-ins are updated with the CLAT binary. Their package-store actions remain
read-only: update, rollback and uninstall apply to external packages. Static
composition can be saved through the Built-in view while CLAT is running and takes effect only on a complete Host restart. Manual file editing still requires stopping CLAT first.
The standalone `clat plugin list` command continues to list installed external
packages without mounting a project.

### Editing built-in startup configuration

The settings button at the far right of the Extensions toolbar opens **Built-in
startup configuration**, a batch draft shared across this Host's projects. The
same toolbar entry opens the editor on narrow screens. The editor appears only at
this destination; individual plugin details show that plugin's information.
Expand **Choose enabled features**, change
the checkboxes, then **Preview changes**.
The preview distinguishes direct changes from dependency effects. Core features
remain protected by their service contracts. Dependencies are not silently enabled:
a configured-on feature may remain unavailable until you explicitly enable its
required dependencies. **Save for next startup** saves the complete explicit
selection; **Discard changes** restores the saved selection.

The editor distinguishes current effective state, saved next-start state and
unsaved choices. Saving never stops a run or changes the running composition,
even for projects opened afterward or external packages reloaded in the same Host.
A pending-restart message clears when the saved configuration matches the current
startup selection. To apply a different selection, stop every client and the Host
using that storage root, then start CLAT again. Closing a Desktop window or
refreshing a browser alone does not restart the shared Host.

Unsaved choices stay in the client while navigating the same Host. Leaving offers
keep, discard or return to editing. Reconnecting or changing Host instances revokes
preview eligibility; refresh and review the retained draft before saving. A
configuration conflict preserves the draft and requires a new preview. If a save
fails or its acknowledgement is lost, read back the configuration to verify it;
CLAT does not automatically retry or overwrite another client's changes. Drafts
are not persisted across client process exits or browser reloads.

TUI uses Space to toggle, `p` to preview, `s` to save, `d` to discard and `a` to
refresh/review. Leaving a dirty draft offers `k` to keep it, `d` to discard or
`b`/Esc to return. Hosts without the configuration methods keep the read-only
inventory and manual-edit instructions. Configuration errors do not prevent
reading the remaining extension inventory.

The Host-level methods `plugin.builtin.get`, `plugin.builtin.preview` and
`plugin.builtin.set` operate independently of external package management.
Preview/set take `instance_id`, `revision` and the complete `disabled` array;
set also takes the returned `preview_id`. The Host validates the same descriptor
graph and core roots used at startup, then checks the revision again before an
atomic private-file publication. Unknown fields/IDs, protected features and stale
previews are rejected. The file format remains version 1. These methods do not
alter `plugin.list`, current `builtin_availability`, permissions or durable facts.

### Rust development support

`builtin.rust_support` is an independently switchable built-in, enabled by
default. Rust support detects artifact changes after Agent file, patch or command operations and human editor saves. The reaction table contains:

- `Cargo.toml` locates its workspace and runs `cargo update --workspace --offline` to synchronize `Cargo.lock`.
- `rust-toolchain.toml` reports the pinned channel and its installation status in the local rustup toolchain directory. If that directory cannot be located, installation status is unknown.
- `.cargo/config.toml` reports changed configuration keys without their values. If previous content is unavailable, the report identifies the missing baseline.

The latter two reactions only read local files. They do not launch, install, download or switch a toolchain. Rust source changes do not trigger formatting, Clippy or checks. Cargo uses cached registry index data and preserves existing dependency versions where possible.

Missing Cargo/cache entries, invalid manifests, cancellation or an unsupported
sandbox produce a separate synchronization failure; a completed editor save is
still a completed save. Editor status exposes the failure and its diagnostic;
Agent tool output includes `rust_support` details. Rust maintenance is serialized
per project, bounded to 30 seconds, and cancelled at plugin shutdown. Commands
require enforced project-write/network-disabled sandboxing; currently that means
macOS. Other platforms retain the saved file and report unavailable enforcement,
without falling back to an unrestricted command. Automatic Agent maintenance
requires interactive Project Write or Full Access mode; Read Only and classic
headless file-write approval do not implicitly authorize a Cargo process. Human
editor saves remain a separate explicit user action. A Cargo workspace outside
the project is not written.
Background commands still running after a tool returns and writes made by other
applications are not watched. Explicit native file writes are observed even when
the file is ignored. Broader patch and command discovery respects ignore rules
and has depth, file and size limits.

Use **Extensions → Built-ins → Rust development support** to disable it for the
next Host startup, or add `builtin.rust_support` to `disabled` in
`builtin-plugins.json`. This does not disable the editor or other languages.
Rust symbol queries continue through the separate, user-configured
`builtin.language_intelligence` / `rust-analyzer` integration described in
[Using CLAT](usage.md); this plugin does not install or reconfigure that server.

### Static composition and absence contracts

CLAT chooses a fixed composition before running plugins. It does not load native
libraries or a JavaScript host to reconfigure built-ins. Create
`builtin-plugins.json` in the storage root (`~/.clat` by default):

```json
{
  "unit": { "name": "builtin-plugins", "version": 1 },
  "disabled": ["builtin.web", "builtin.language_intelligence", "builtin.provider_monitor"]
}
```

Stop all CLAT clients/Host using that root before editing, then restart. Removing
an id re-enables that candidate on the next Host startup. A missing file preserves
the default composition. The file is at most 64 KiB; invalid JSON, unknown fields,
unsupported units/versions and unknown plugin ids are rejected. Corrupt activation
facts are never renamed or replaced with defaults. The Host reads one immutable
snapshot; attaching another project or reloading external packages cannot bypass it.
Model/profile writes do not rewrite this independent file.

Each project resolves a complete plan before any plugin mounts. Hard dependencies
propagate disablement to dependent optional plugins; soft dependencies do not.
Disabling a core contract provider or its hard dependency is rejected with
a localized reason before mount. The existing mount engine still owns ordered
activation, rollback and reverse cleanup. Mount failures abort with rollback;
CLAT does not silently pretend a failed feature is available.

`host.describe` publishes the immutable `builtin_availability` captured from
the successful startup composition without taking project or session locks.
Web/Desktop fetch it when connecting, in parallel with conversation replay;
enabled controls do not wait for history or external extension connections.
Reconnects discard previous connection snapshots and reject late responses.
The existing workbench snapshot remains a fallback for older Hosts.

The inventory includes configured-disabled candidates as well as actual mounts.
Per-project `configurable` reports whether a candidate can currently be disabled;
`disabled_by` contains the explicitly disabled ids responsible for its absence.
Each instance also includes `required_by`, sorted by `service_id`, with
`{service_id, reason_presentation}` for every core contract protecting it through
hard dependency edges. An empty array means configurable; `configurable` is
computed from that same result. Web/Desktop/TUI show the reasons and retain a
generic explanation when connected to an older Host without this field.
Only active instances contribute tools or commands. Workbench snapshots,
`workflow.details` and the interaction catalog include `builtin_availability`,
a plugin-id map of effective `enabled` flags and optional localized `reason`
descriptors, all derived from the same startup plan. Aggregated pages retain
available content when one feature is absent; direct feature operations return
the existing typed unavailable error.

`builtin.plan_mode` contributes `request_plan_mode` as well as plan review;
`builtin.goal` contributes `propose_goal` as well as `update_goal`. These proposal
tools reuse the Host's question bridge. They require human confirmation and a
successful run boundary: Plan enters read-only policy, while Goal creation keeps
continuation unarmed. `builtin.native_interaction` separately owns the general
`ask_user` clarification tool. Model guidance is derived from the frozen visible
tool catalog, so disabled or policy-hidden capabilities are not advertised.
No new plugin switch, RPC, configuration level or automatic Host restart is
introduced by these tools.

Skills, Memory, Subagent, MCP and Plan Mode can each be disabled independently,
including all five together. For example:

```json
{
  "unit": { "name": "builtin-plugins", "version": 1 },
  "disabled": ["builtin.skills", "builtin.memory", "builtin.subagent", "builtin.mcp_adapter", "builtin.plan_mode"]
}
```

- Skills absence removes both the service and run catalog slot. No user/project
  skill directories are scanned, no bundled catalog is injected, and no explicit
  invocation remains armed. Request assembly uses a pure empty snapshot.
- Memory absence never opens or repairs `memory.json`, performs retrieval or adds
  new injection. Existing journal and summary text is preserved.
- Subagent absence creates no service or child workers and reports effective off.
  Its ordinary experimental on/off control remains process-local.
- MCP absence skips server configuration, credential-derived packs and subprocess
  startup. External package installation/update/reload cannot reactivate it.
  WASM remains independent, observed by the core `builtin.extension_status` owner.
- Plan absence removes its editing/review tools and commands, while Session facts
  retain an old planning conversation's read-only guard, even under Full Access.
  Viewing historical plans does not regenerate Markdown files. Editing, approval,
  new plan execution binding and leaving planning mode require re-enabling Plan
  and restarting. A new session starts without the old session's plan state.

Ordinary conversation, Goal handoff/cancellation/idempotency and automatic target
runs remain available when these five features are absent. Existing approved
plans remain durable guidance. An active old planning session must leave planning
mode before it can arm Goal execution; disabling the plugin grants no new authority.

Web, history querying,
language intelligence and quota monitoring have explicit absence behavior: their
services are not mounted, affected APIs return unavailable or omit optional data,
and normal model selection, notifications and conversation execution continue.
Compaction, Todo, titles and contribution-only plugins can also be absent.
The three independent maintenance capabilities are `builtin.compaction`
(model summaries), `builtin.tool_result_pruner` (pressure-time text trimming)
and `builtin.compaction_image_offload` (durable historical input-image omission,
enabled by default). They share no hard dependency on one another. Image offload
is independent of new user-image input, native image viewing and utility models.
Existing checkpoints, tool-result replacements and image-offload facts remain
readable through Session core when their decision plugins are disabled. The
original journal, attachment files, permissions and Plan/Task constraints remain
owned by core. Configuration uses the same Host-wide preview/save/manual-restart
flow; package reload cannot reactivate a disabled capability.

Goal, Task, background Jobs and Scheduler can also be independently disabled
with `builtin.goal`, `builtin.task`, `builtin.jobs` and `builtin.scheduler`.
All nine context/execution features can be absent together while ordinary
conversation, native tools and normal session management continue to work.

- Goal absence creates no execution service, continuation rounds or new Goal
  context. History retains identity, revision, approval and budget facts, with
  effective activation off. Re-enabling requires explicitly starting the Goal.
  Plan editing and approval-only remain available when Plan is enabled; approve
  and execute, new Goal creation and execution handoff require Goal before any
  approval, cancellation or operation receipt is written.
- Task absence creates no Task service, recovery checker, acceptance chain or
  artifact scan. Session facts still enforce project/session ownership, directory
  identity, unresolved-operation admission and Goal/Task exclusion. Previously
  allowed ordinary conversation remains possible; continuing, changing, checking
  or accepting the Task requires re-enabling it. Historical Task details remain
  readable in Plans & Goals. Disabling a plugin never completes or clears work.
- Jobs absence creates no registry or recovery scan and contributes no background
  Job tools. `exec_command` and `write_stdin` belong to
  ProcessService and remain available. Task evidence about Jobs reports
  `Unavailable`, without treating it as successful completion. On re-enable,
  unfinished Job records are marked interrupted/uncertain, never adopted by PID
  or replayed.
- Scheduler absence creates no shared execution service, reads no scheduling
  file, restores no automatic projects and starts no polling worker. Time rules
  work independently of Jobs. Job-triggered rules retain their original facts
  while Jobs is absent and reserve no new work or budget. Re-enabling Scheduler
  preserves existing authorization, budgets and delivery idempotency: periodic
  work catches only its latest occurrence; overdue one-shot work may still run.
  Archived sessions stay archived and project trust is never granted by recovery.

The task center loads Jobs and Scheduler separately and reports actual read
failures while keeping other available content. Availability comes from the
same startup plan on Web, Desktop and TUI.

The human workspace and new user images are also independently optional:

```json
{
  "unit": { "name": "builtin-plugins", "version": 1 },
  "disabled": ["builtin.development", "builtin.draft_images"]
}
```

Stop CLAT before changing this file; restart to apply it. Disabling development
removes the editor, Git, independent terminals and their history entry points.
It does not construct their services or read their private state. Files remain
on disk. The global terminal directory preserves project rows and reports why
terminals are unavailable; enabled, unmounted projects are read from existing
metadata without mounting services, creating directories or granting trust.
Actual read errors remain visible. Re-enabling uses the existing recovery rules,
without starting terminals, replaying Git operations or applying editor drafts.

Disabling draft images rejects an entire new image-bearing message, including
its text, before admission or execution changes. This covers Web, Desktop, TUI,
CLI client ports, queued input, steering, direct/prepared images and WeChat
before media download. Text drafts survive failure. The vision probe also
requires this plugin. Plain text, paste, native file/process tools and native
`view_image` remain available when their own plugins are enabled. Historical images, attachment previews, downloads
and existing image context remain Session-owned; model vision settings do not
change. A committed same-key/same-digest retry still returns its original receipt.
Re-enabling grants fresh scopes and upload IDs, never resurrecting old ones.
Host-client clipboard stores initialize only after the current Host/project has
confirmed availability and actual image staging is needed.

**Reply links** (`builtin.reply_links`) is enabled by default. It adds a
short system prompt section that requires final replies to cite known project
files, optional line numbers, and HTTP(S) addresses as Markdown links. The
visible label is a short description in the reply language and does not repeat
the path, filename, or URL. Symbols and error codes stay in backticks. A
request for the literal path or URL takes precedence.
Clients render the Markdown of existing and new replies even when the
guidance plugin is disabled.

Project instructions, companion utility and native image inspection are independently
optional as well:

```json
{
  "unit": { "name": "builtin-plugins", "version": 1 },
  "disabled": ["builtin.project_instructions", "builtin.utility_model", "builtin.view_image"]
}
```

With project instructions disabled, CLAT does not automatically discover, read,
observe or inject `AGENTS.md`/`CLAUDE.md`, including instruction sources from old
request headers. Historical messages and summaries remain intact. Explicit file
reads still work, and permission policy plus retained Plan/Task guards remain
core responsibilities.

Utility absence stops automatic naming, manual prompt suggestions and followup
generation. Its dependent `builtin.session_title` becomes effectively unavailable
without changing either configured setting. Existing titles, manual renaming and
settings remain available. Compaction and Git keep their independent model calls,
including the shared route setting. Re-enabling does not replay auxiliary jobs:
only future completed turns trigger new automatic work. Disabled generation
returns an unavailable error; passive followup reads return an empty snapshot.

Native `view_image` absence removes the tool, result transformer and transient
image authority together. User image input is controlled separately by
`builtin.draft_images`; historical attachment reads, downloads and model image
context remain Session-owned. External tools retain their own image capabilities.
Targeted background runs bind image inspection to their target session, including
its result transformer and per-run scratch state. Old scratch references never
become valid in a new run or Host.

Auxiliary and workbench producers share an internal lifecycle owner and retain
the existing Host root lease until their final action. Close revokes new work
and commits before teardown; unfinished or panicked workers report cleanup
failure. Prepared, unstarted suggestions cannot execute after close or keep an
idle root locked. This does not add another lock protocol or runtime toggle.

The same `builtin_availability` projection drives controls on every frontend;
unknown startup availability cannot initiate workspace, image or auxiliary generation I/O.

The core boundary is defined by thirteen service contracts, not a plugin-id
allowlist or a commitment to keep one implementation forever:

| Responsibility | Mandatory service contracts |
|---|---|
| Durable state and configuration | Session, Config |
| Execution and safety | Agent Runtime, Process, Sandbox, Permission, Tool Access, Tool Pipeline |
| Contribution registries | Tools, Providers, Prompts, Commands |
| Extension observation | Extension Status (historical ID `core.mcp_status`) |

Sandbox is an explicit root even without the Process dependency edge. Process
owns run binding, cancellation, process inspection and cleanup; disabling
`builtin.exec_tools` removes its model-facing tools while preserving those
responsibilities. Permission checks and durable Plan/Task guards cannot be
removed by disabling optional tools or instructions. Registries remain available
when individual native tools, default prompts, commands or model adapters are
disabled. With no model adapters, configuration and session management remain
available; model execution reports the missing provider.

Host root leases, project trust and identity, Session projections and workflow
authority stay in the core coordination layer. Core protection prevents user
configuration from disabling a required provider; it does not forbid controlled
Extension Status generation replacement during external package reload. A future
alternative implementation must satisfy the same contracts and safety checks.
Ephemeral run resources and per-session preset trees are not listed.

`builtin.task` owns acceptance orchestration and explicitly mounts built-in
process-domain checker adapters (`text`, `json`, `records`, `command`, version 1).
The internal Rust checker seam consumes bounded declared-file snapshots and
runtime-linked observations; it cannot execute evidence-producing commands.
Unknown/unmounted versions remain inconclusive. The command adapter supports native `run_command` and already-terminal non-PTY
`exec_command` receipts. Native prepared tools expose the actual frozen execution
identity for a shared replay fence; a running launch, poll or old PTY/process
cannot be adopted as fresh passing Task evidence.
`check_task_acceptance` is read-only; `verify_task_acceptance` and
`propose_task_completion` are SessionWrite metadata tools restricted to explicit
Task Runs. User contract/attestation/override/recheck authority stays in the
Application/command layer. These are static service contributions, not a new
marketplace API; see [usage](usage.md#confirmed-acceptance-and-evidence-backed-completion).

## One semantic host

MCP server requests and WIT imports terminate in `PluginHostBridge`. Transport
code only translates JSON-RPC or component values. The bridge owns:

- active-run context lifetime and bounded session metadata;
- sampling permission, budget, cancellation, and usage accounting;
- elicitation through the frontend-neutral question port;
- the native host-tool allowlist and its permission/path/pipeline execution.

This keeps DSH compatibility useful for the future native ecosystem: a new
host capability is designed once and then projected into MCP and WIT.

## Package manifest v1

`clat-plugin.json` is language-neutral distribution metadata. Its schema is
`schemas/clat-plugin-manifest.schema.json`. It binds:

- stable package id, display name, and version;
- runtime kind, package-relative entry, arguments, and SHA-256;
- declared tools, prompts, sampling, elicitation, context, and host tools;
- static system-prompt contributions;
- configuration schema;
- optional compatibility provenance such as a pinned DSH revision.

Runtime kinds are `wasm-component` and `mcp-stdio`. Both are installed and
activated by the same local package store. A WASM entry enters Wasmtime; an MCP
entry is a package-relative executable launched out of process. CLAT never
runs package install hooks and never requires an end-user language runtime.
DSH authors can use `clat-dsh package` to compile their adapter and dependencies
into one Bun executable.

Package ingestion rejects unknown fields, identity or digest mismatch,
directory and symlink escape, special files, oversized trees, undeclared
prompts/tools, invalid required configuration, malformed registry state, and
tampered installed content before guest execution.

A malformed/unknown-version registry is a global activation-control failure and
fails closed. A bad artifact behind one otherwise valid record is isolated:
that package is reported in `/mcp`, while other verified packages of the same
runtime continue to mount. `clat plugin list` reports its health error;
`disable` and pointer-first `uninstall` remain available as recovery actions,
while `enable`, update and rollback always verify the bytes they would expose.

## Local package lifecycle

Inspecting is read-only:

```bash
clat plugin inspect ./my-plugin
```

Installation and the first capability-bearing activation require explicit
review:

```bash
clat plugin install ./my-plugin --accept-capabilities
clat plugin install ./my-plugin --config-file ./plugin-config.json \
  --accept-capabilities
```

`--config-json` is also available for non-secret automation. Prefer the bounded,
non-symlink `--config-file` path for credentials so values do not enter shell
history or process arguments. The resulting JSON is stored only in the 0600
registry and capped at 64 KiB.

Lifecycle commands are:

```text
clat plugin list
clat plugin update <package-dir> [--accept-capabilities]
clat plugin disable <id>
clat plugin enable <id>
clat plugin rollback <id>
clat plugin uninstall <id>
```

An update with the same or a narrower capability set needs no redundant
acceptance. Any newly enabled capability or host-tool name stops before
activation and lists the expansion. Rollback swaps the active and previous
already-reviewed activations, including their private configuration.

The immutable artifact tree is copied under `~/.clat/plugin-store/artifacts`
and addressed by a deterministic complete-tree SHA-256. `registry.json` is the
only active/enabled pointer. Artifact copy, digest verification and fsync
finish before one atomic registry replacement commits activation. A failed or
interrupted update therefore leaves the old version active; stale staging is
inert and removed under the storage-root lease. The registry retains the
active and one rollback activation; older unreferenced trees are reclaimed on
the next package-store mutation.

Uninstall commits pointer removal before deleting artifact bytes. A cleanup
failure can leave an unreachable directory but cannot leave half-active code.

## Trust and signatures

Unsigned directories are displayed as `local/unverified`. A signed directory
contains both:

- `clat-plugin.publisher.json` — schema version 1, publisher id and Minisign
  public key;
- `clat-plugin.minisig` — signature over the canonical package identity and
  complete content tree (excluding the signature file itself).

A valid self-contained signature is displayed as `publisher/verified` and is
reverified from immutable installed bytes at activation. This proves that the
same publisher key signed the package; by itself it does **not** mean the CLAT
market reviewed that publisher. Remote installation additionally requires the
signed market index to name the exact publisher and key as trusted and valid at
the package publication time.

An in-place update must retain the exact publisher id and key (including the
unsigned `local/unverified` identity). A publisher/key change or signed-to-
unsigned downgrade requires explicit uninstall followed by a fresh install;
ordinary update can never switch identity silently.

`clat-dsh package` can produce this format with `--publisher`,
`--publisher-key`, and `--minisign-key`.

MCP Servers and Skills are independently managed in **Settings**, not under
the downloadable Extensions/Plugins navigation. The internal MCP adapter and
built-in Skills plugin remain implementation machinery; externally installed
executable MCP packages still follow this package lifecycle. See
[MCP management](mcp.md#first-class-mcp-server-settings) and [Skills](usage.md).

## Legacy override files

`~/.clat/plugins.json` and `~/.clat/mcp.json` remain supported escape hatches.
When a user-managed entry has the same id as an installed package, the user
entry wins and installed manifest prompts/config do not leak into the override.
The exclusion happens before artifact activation verification, so an explicit
override is also a recovery path for a damaged installed artifact; all other
enabled installed packages remain verified normally.
Installed MCP processes receive package identity/trust plus private config in
`CLAT_PLUGIN_*` environment fields and run with their immutable artifact root
as cwd. User-configured MCP entries may set an explicit `cwd`; a relative value
is resolved under `~/.clat`, never under the untrusted project.

## Signed remote market

The official market origin is [pi.at.cn](https://pi.at.cn). Its human catalog
and website are static; `index.json` plus `index.json.minisig` are the
machine-readable source. The production trust anchor is the same embedded
Minisign public key used for CLAT releases. The index signature's trusted
comment binds the market id and generation timestamp, and each index expires
within fourteen days. CLAT accepts HTTPS only, except loopback HTTP for local
testing.

The schema is `schemas/clat-plugin-market-index.schema.json`. It carries:

- reviewed publishers, active/retired/revoked keys and validity windows;
- immutable package versions, capabilities, compatibility and dependencies;
- target-specific or `any` content-addressed `.clatpkg` artifacts;
- yanks, timed package/version/artifact revocations and vulnerability records.

Publisher onboarding requires a stable publisher id, a Minisign public key, a
review record, and separate review of runtime risk. A capability-bounded WASM
component and an unrestricted `mcp-stdio` executable can share the market but
must not receive the same review conclusion merely because both signatures are
valid. Rotation adds the new key before it is used and retires the old key;
compromise marks the key revoked and adds affected artifact revocations.

Browse without executing package code:

```text
clat plugin market list
clat plugin market search <query>
clat plugin market info <id>
clat plugin market audit
```

`audit` compares installed publisher keys and versions with the current signed
publisher, revocation and vulnerability records. It reports; it never silently
disables a working local plugin merely because the network or market is
unavailable. Operators decide whether to disable, roll back or uninstall.

Install or update from a mirror/staging index by adding `--market <HTTPS-URL>`:

```bash
clat plugin market install <id> --version '^1.2.0' --accept-capabilities
clat plugin market update <id> --accept-capabilities
```

Both commands accept `--config-json <json>` or `--config-file <path>` for
package-private configuration. Prefer a private file for credentials so values
do not enter shell history. See the configuration rules above.

`market info` displays the market summary but omits v2 network/clock
capabilities; `clat plugin inspect <package-dir>` displays them from the manifest.

Supported dependency constraints are `*`, an exact three-component SemVer,
`^`, `~`, and space/comma-separated `>`, `>=`, `<`, `<=` comparisons. The
solver deterministically chooses the highest compatible non-yanked version for
the current CLAT and target. Missing versions, conflicts, dependency cycles,
revocations and unknown range syntax fail closed. A known vulnerability also
blocks installation; `--accept-vulnerabilities` is an explicit emergency
override, not a global preference.

The index and signature cache is usable only after signature and expiry checks.
Artifacts are streamed with advertised length and outer SHA-256 checks. CLAT
then validates the `.clatpkg` file table, extracts with non-overwriting paths,
checks each file digest, and reuses the manifest, complete-tree and publisher
signature verification from local install. All transitive dependencies finish
those checks before one registry replacement activates the complete graph.

## `.clatpkg` bundles and publishing

Authors or market operators can build a deterministic container without a
language runtime or install hook:

```bash
clat plugin inspect ./my-plugin
clat plugin pack ./my-plugin --output my-plugin-1.0.0-any.clatpkg
```

The format begins with `CLATPKG1`, a bounded JSON file table, then sorted raw
file bodies. Paths are UTF-8 relative paths; absolute/parent paths, duplicate
entries, symlinks, special files, truncation, trailing data, oversized files
and digest mismatch are rejected. The market index binds the entire container
length and SHA-256; the package signature binds its identity and inner content.

The independently deployable site and signed-index release tooling live in
`market/`; its deployment runbook is `market/README.md`. As verified on
2026-10-06, `io.artec.dsh-official-web` and `io.artec.dsh-official-web-wasm`
are `available` on pi.at.cn; the other catalog entries remain `preview`.
A preview does not become remotely installable until a reviewed publisher,
signed index record and immutable artifact are deployed together.

## Install and manage from the PWA or TUI

Run `/plugin` in the host-attached TUI, or open **Extensions** in the local PWA
or Desktop. Use **Built-in** for bundled services, **Installed** for local
packages, and **Discover** for the public catalog. Choose an available package, review its
permissions and native-process risk, enter any configuration, and select
**Install**. The same panel lists installed packages with Configure, Disable,
Enable, Update, Roll back and Uninstall controls. Changes become available in
all mounted projects without restarting CLAT; finish active runs or compaction
before preparing or committing changes, and wait for plugin startup to settle.
The dialog scrolls when its installed packages, review form or public catalog
exceed the available screen height, including on mobile screens.

The public catalog is a display surface. Its cross-origin request uses no
credentials or local Bearer token. Download, signature verification, publisher
trust checks, capability consent and installation belong to the authenticated
local host. The public website cannot install or remove anything. Unsupported
platforms, revoked publishers, expired indexes and known vulnerabilities fail
closed; vulnerability overrides remain an explicit CLI operation.

Preparing an install downloads and verifies the complete dependency solution
without running it. The host allows at most eight pending `plugin.prepare`
reviews. At that limit, cancel an unused review before preparing another. A single-use,
15-minute review ticket binds the package
trees and installed-registry revision. Commit rechecks the index lifetime and
publisher identities; changed state requires a new review. Cancelled or expired
reviews never activate a package. Enable, rollback and configuration changes
also require consent; disable and uninstall revoke contributions before
registry publication and artifact cleanup.

Configuration values are write-only in the UI and travel only in a local POST
body into the owner-only package registry. The form is cleared on submission or
close; values never appear in management replies, the catalog, browser storage
or installation events. Authors should annotate secret schema properties with
`writeOnly: true` (or `format: "password"`) and provide a clear title and
description. Flat object properties have a guided form; other shapes accept
JSON. On update, leave configuration blank to retain existing values; entered
configuration replaces it. Configure replaces the complete object.

Installed packages continue to work with the market offline. Configure, Enable,
Disable, rollback and Uninstall use local state only. Runtime startup failures
are reported separately from a committed installation; inspect MCP status and
configuration if a package starts unsuccessfully.

The additive local RPC amendment adds `plugin.list`, `plugin.market`, `plugin.prepare`,
`plugin.commit`, `plugin.cancel` and `plugin.remove`. These are host-scoped
methods, independent of session selection, journal events and `RunEvent`.
`plugin.list` retains its `installed` package array and adds `builtins`. Each
built-in row carries `id`, `runtime: "rust-builtin"`, `version`,
`management: "bundled"`, localized name/summary descriptors and `scope`.
Its `instances` array carries the canonical `project` path, `phase` (`active` or
`disabled`), `configurable`, `disabled_by`, `required_by`, `provides`, `requires`, `optional`,
`tools` and `commands`. These are read-only startup-plan/manager/registry
projections; no credential values
are included. A Host with no mounted projects returns an empty array.
`plugin.prepare` takes an id and action (`install`, `update`, `enable`,
`rollback`, `configure`); `plugin.commit` takes the returned ticket,
`accept_capabilities: true` and optional `configs` keyed by package id.
`plugin.remove` takes an id and an `action` of `disable` or `uninstall`. A lost response is
reconciled with `plugin.list`, never an optimistic browser installation cache.

See [WASM authoring](wasm.md), [DSH porting](dsh-plugins.md),
[MCP integration](mcp.md), and [architecture](architecture.md).

`plugin.market` returns a read-only verified package projection for the requested
`market_generation` (1 or 2). `command.run` returns `kind: "plugin_manager"` for
`/plugin`; each frontend opens its own management view. A caller may optionally
provide a UUID `ticket` to `plugin.prepare`, allowing cancellation even if its
prepare acknowledgement is lost. Omission preserves the previous behavior.
TUI review ownership is cancelled on close, expiry, stale responses and graceful
exit; abrupt process termination still relies on the host's review expiry.


## Network WASM components (manifest v2)

Machine-readable schemas for manifest v2 and the v2 market index are not yet
available. The two files under `schemas/` describe v1 only and reject v2; do
not use them to validate v2 packages or indexes.

Manifest v2 selects a separate semantic HTTP/DNS runtime. Each invocation gets
fresh guest state, no filesystem preopens, environment, sockets or host tools.
The signed `capabilities.network` declares exact scheme/hostname/port and HTTP
methods using `clat:net-task@0.1.0`; `capabilities.clock` can explicitly declare
`wasi:clocks@0.2.10`. Every outbound operation also uses the current run's Network
permission policy. Cancellation, policy changes and unloading revoke authority.
This first runtime exports tools/config only; sampling, elicitation, prompts and
host context are rejected at installation rather than silently granted.

Optional configuration `networkPolicy` narrows these declarations; it cannot
expand them. New origins or methods in an update require capability consent.
Reopening, configuring and rolling back retain the signed capability ceiling.
V1 components continue to use the original runtime and linker. During v2
mounting, tool discovery runs in a separate, network-free Discovery scope with
a 30-second total budget; discovery does not grant invocation network authority.

The first official DSH WASM release is a search-only variant with independent id
`io.artec.dsh-official-web-wasm`. Its network ceiling is DeepSeek's declared API
origin. Arbitrary URL fetching remains available through
`io.artec.dsh-official-web`, the existing Bun/MCP package. Original upstream
packages are consumed unchanged by both flavors. The WASM release passed
independent final review on 2026-10-05 and was published on pi.at.cn; its catalog
status was verified as `available` on 2026-10-06.

Network packages use a separate signed v2 index at `https://pi.at.cn/v2/`:

```sh
clat plugin market install io.artec.dsh-official-web-wasm --market https://pi.at.cn/v2/ --accept-capabilities
```

The PWA consent card displays the verified network origins and methods. Its
catalog's `manifestVersion: 2` selects that fixed index; catalog data cannot
supply arbitrary download or trust URLs. The ordinary v1 index remains separate.


### Startup verification and compiled-code cache

Every installed package is fully verified against its manifest, directory tree,
registry and publisher signature before activation. The tree scan also validates
the executable digest; MCP mounting consumes that activation-local evidence and
rechecks file identity and change timestamps. Windows additionally retains a final full digest check because its timestamps
can be explicitly rewritten. Verification is never postponed
until after executable code has started. ARM hosts detect SHA-256 instructions at
runtime and retain a software fallback; x86 keeps its existing SHA/AVX2 path.

Both WASM interfaces reuse compiled code in a private
`.clat-wasm-cache-<storage-id>` directory beside the storage root. Entries bind
the complete component bytes and Wasmtime engine compatibility. A private local
host key authenticates the complete compiled artifact before deserialization;
modified, truncated, foreign or incompatible entries are cache misses and are
recompiled. Publication is atomic. Each authenticated compiled-cache entry is
capped at 256 MiB. Cache failures, including a read-only storage
root, fall back to compilation. Network invocations get fresh instances; legacy
plugins retain their existing permission-bound instance lifecycle. Configuration,
resource limits and permission checks remain per runtime use; the cache stores
no credentials, grants or guest state. The cache assumes the same protected local
user storage boundary as CLAT's credentials; code running with the host user's
full filesystem privileges is outside that boundary. WASM filesystem preopens
may not expose this directory or an ancestor; such grants fail before execution
or write-grant persistence. Ordinary project and storage-root grants remain
available. The cache can be deleted
while CLAT is stopped; the next activation rebuilds it. First compilation remains
slower than subsequent activations.

## Capability declarations and discovery

`/capabilities` and model query/detail tools derive their views from actual tool
registrations. Plugin owner and registration identity come from registry leases;
source/adapter declarations are supplied at the native/MCP/WASM boundary, never
guessed from a tool-name prefix. Rust tools may optionally implement
`Tool::capability_metadata`; existing tools and `ToolDefinition` literals continue
to work with undeclared input/output/health information. No WIT or external ABI
change is required. Native text-file tools describe raw text/JSON storage rather
than inventing parsers or aggregate computation.

CLAT gives the model decision rules for using its registered tools. The rules
connect the user's intent and current state to a first action, such as reading
source files, checking prior session events, discovering plugins, or resuming a
tracked task from its checkpoint. They also explain when to run a command in the
current turn, start or inspect a Host background job, or draft a schedule when
the user asks for future or recurring work. The model checks actual results
before reporting completion and confirms activation before promising follow-up.
Guidance comes from the same frozen, policy-filtered tool view as the model
request and checks native ownership of each named tool. A visible tool may
still require approval or report an unavailable dependency when called.

MCP and both WASM component paths expose existing definitions and owner/adapter
identity. Output schema, business labels and login checks that were not declared
remain unknown. Component instantiation, configuration presence and connection
startup do not certify safety, availability or output correctness. Discovery
runs no plugin callbacks, processes or probes. Provider descriptions are untrusted
data in tool results, never new system instructions. User startup diagnoses are
typed summaries; credentials, configuration, component paths and raw failures
are not copied into them. Lifecycle changes invalidate ids/pages; recommendations
do not install, connect, retry, approve or invoke a replacement.

All tool sources pass a shared public-schema boundary at registration. It cleans
recognized secrets in schema annotations before model definitions, user/model
details, pagination and normal tool-result journals consume the same definition.
Data inside `const`, `enum`, `default`, `examples` and unknown extensions is never
rewritten as annotation text. Recognized secrets in structural data reject the
tool with `tool schema cannot be safely published`; no altered parameter contract
is installed. Producers should remove secrets from their definitions and reload.
The optional `Tool::public_definition` hook can provide transport-specific
annotation cleanup and stricter structural checks; its default preserves the old
`definition` implementation, and the registry always applies shared checks.
This adds no required Rust method or WIT change. Checks recognize supported token
spellings and declared credential fields; they cannot identify arbitrary unmarked
sensitive prose. Traversal is bounded to depth 128 and 65,536 visited nodes.
