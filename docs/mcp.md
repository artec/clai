# MCP integration

CLAT connects to Model Context Protocol servers over local stdio subprocesses
and remote Streamable HTTP. Their tools join the same registry, permission
pipeline, cancellation path, and run event stream as native tools.

Use MCP for capabilities that need a separate process, network service, or
language runtime. For portable in-process local tools, compare
[WASM plugins](wasm.md).

## First-class MCP Server settings

MCP Servers are **not** user-installed plugins. Open **Settings → MCP Servers**
in the PWA or Desktop client. Switch **User** (all trusted projects) or
**Current project** with the same control as System prompts, then add a local stdio command or a Streamable HTTP URL.
You can edit, enable, disable, delete, or explicitly **Test** a connection.
**Project Settings** links to the project's MCP configuration and inherited
servers. A test actually negotiates MCP and calls `tools/list`; it may start
a subprocess or send a network request, so it is never automatic on page open.

Host-owned entries live in private `~/.clat/mcp-managed.json`, not in the
plugin registry. User-managed entries override installed packages and vendor
defaults. Manual `~/.clat/mcp.json` entries are the highest-priority escape hatch: they
override a same-named managed user-level entry and also a project-level managed
entry, including a project-level disable. A managed trusted-project entry can
override or disable inherited managed user-level entries, installed packages
and vendor defaults. The UI lists legacy entries separately
without overwriting them. The Host stores credential values privately; management
reads show only credential field names, not their values. All mounted projects
must be idle before a change safely reloads MCP connections and tool leases.
Reported runtime warnings mean a setting may be saved while a server failed
to start. The server's own process is **not** sandboxed by tool permissions.

Host-attached TUI users can list and manage the same settings, without editing
JSON files manually:

```text
/mcp manage list
/mcp manage save user example {"command":"my-mcp-server","args":["--stdio"]}
/mcp manage disable user example
/mcp manage enable user example
/mcp manage test user example
/mcp manage delete user example
```

## Configuration

For a distributable local package, use `clat plugin install <package-dir>` with
an `mcp-stdio` manifest; see [CLAT plugins](plugins.md). The package entry must
be an executable and is launched with its immutable artifact directory as cwd.
Installed packages also support enable, disable, rollback and uninstall; see
[package lifecycle](plugins.md) for the complete management flow.

`~/.clat/mcp.json` remains the optional user-managed escape hatch:

```json
{
  "filesystem": {
    "command": "npx",
    "args": ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"]
  },
  "memory": {
    "command": "mcp-memory",
    "env": { "STORE": "/data" },
    "cwd": "mcp-work"
  },
  "web-search": {
    "url": "https://example.com/mcp",
    "headers": { "Authorization": "Bearer YOUR_API_KEY" }
  }
}
```

On macOS and Linux, CLAT can start stdio launchers from a desktop session
with a minimal `PATH`. It uses explicit paths directly. For bare commands
such as `npx`, it checks the Host's `PATH`, known installation locations,
and then the login shell. Shell aliases are skipped. For launchers with a
recognized interpreter line such as `#!/usr/bin/env node`, CLAT uses the
same runtime discovery as External Agents. It checks existing installations
and configured manager defaults, adding the runtime directory to the child
process only. Automatic discovery excludes candidates inside the project.
An explicit `env.PATH` takes precedence and is used as configured.

Each entry chooses exactly one transport:

- **stdio** — `command`, optional `args`, `env`, and fixed `cwd`;
- **Streamable HTTP** — `url` and optional `headers`.

Restart CLAT after changing the file. `/mcp` shows configured, connecting, and
connected counts, plus transport, negotiated versions, tool counts, and
isolated failures.

## Project and startup lifecycle

MCP servers are global capabilities mounted inside a Trusted Project Scope.
Nothing is spawned or contacted before project trust succeeds.

Startup is asynchronous: CLAT becomes interactive while a background worker
connects servers and lists tools. Servers that advertise MCP prompts are also
queried, but CLAT automatically imports only entries explicitly marked by the
DSH adapter as system-prompt contributions. The first run waits up to 20
seconds for that initial surface before the tool and prompt registries freeze.
If a server finishes after that freeze, its registrations are rejected and
`/mcp` reports the failure; restart CLAT after fixing or warming that server.

User-configured stdio subprocesses use `~/.clat` as their default working
directory, never the project directory. A relative explicit `cwd` also resolves
under `~/.clat`. Installed packages use their immutable artifact root so
bundled resources remain reachable. The DSH adapter receives the real project
root only as the controlled prompt argument named `cwd`. Servers are shared
across runs in the mounted project and closed when that project scope closes. Teardown revokes
prompt and tool leases before closing stdin, waiting a bounded grace,
killing/reaping if needed, and joining I/O threads.

A server failure is isolated. Spawn, handshake, `tools/list`, name collision,
or registration failure removes only that server's contributions. A marked
DSH prompt discovery/resolution failure is reported but does not discard tools
that the same server registered successfully.

### Stderr diagnostics

Subprocess stderr never writes directly into the TUI or protocol stream. CLAT
keeps a bounded tail of the last 20 lines, truncates each line to 512 bytes,
and attaches it to startup failures.
Key-shaped values such as Bearer tokens and common API-key forms are redacted
before a diagnostic reaches `/mcp` or status surfaces. Redaction limits
secondary leakage; it does not prevent the subprocess from seeing inherited
environment variables.

## Transport behavior

### Stdio

CLAT owns one bounded writer queue and a dedicated reader thread. The reader
routes out-of-order responses by request id and dispatches server-initiated
requests without blocking response progress.

Modern discovery is probed with a disposable subprocess. If the probe fails,
CLAT starts a fresh subprocess before performing the legacy initialize /
initialized handshake. This prevents a strict legacy state machine from seeing
an unsupported probe followed by initialize in the same process.

### Streamable HTTP

Each client request POSTs a JSON-RPC message to the configured URL. Responses
may be plain JSON or SSE-framed JSON. If initialize returns `Mcp-Session-Id`,
CLAT echoes it on later requests.

Remote headers are caller-provided and stay in the in-memory configuration.
CLAT never writes them elsewhere, but the source `mcp.json` is plaintext if the
user stores secrets there.

## GLM Coding Plan pack

When GLM Coding Plan and its API key are active at project mount, CLAT merges
four provider-supplied capabilities in memory. The remote servers and the
vision subprocess use the same BigModel or Z.ai entry as that model route.

| Name | Transport | Tools |
|---|---|---|
| `glm-search` | Streamable HTTP | `webSearchPrime` |
| `glm-reader` | Streamable HTTP | `webReader` |
| `glm-zread` | Streamable HTTP | `search_doc`, `get_repo_structure`, `read_file` |
| `glm-vision` | stdio `npx -y @z_ai/mcp-server@latest` | screenshot/code, OCR, diagram/chart, and video tools |

The API key comes from model credentials and is not copied into `mcp.json`.
`glm-vision` requires Node.js 18 or newer because it is a subprocess; this is an
exception to CLAT's own one-binary runtime, not a requirement for core CLAT.

A same-named user entry wins over the automatic pack and is the supported way
to replace one server with a pinned version, proxy, or private implementation.
The pack is evaluated at mount, so changing provider takes effect on the next
CLAT start.

## Protocol support

CLAT supports the legacy and modern MCP eras:

| Version | Behavior used by CLAT |
|---|---|
| `2024-11-05` | legacy initialize and tools |
| `2025-03-26` | Streamable HTTP groundwork |
| `2025-06-18` | structured output and elicitation |
| `2025-11-25` | current legacy initialize version |
| `2026-07-28` | stateless modern discovery and per-request envelope |

Modern requests carry protocol version, CLAT client identity, and per-request
capabilities in `_meta`. Responses must declare `resultType`. Normal
`complete` results are supported; `input_required` multi-round-trip results
return an explicit unsupported-feature error rather than being mistaken for a
finished call.

## Tool mapping and effects

MCP tools become `mcp_{server}_{tool}`. Both name segments are normalized to
ASCII letters, digits, and underscores. Names longer than 64 characters use a
stable hash suffix. A collision after normalization is reported and skipped;
it never silently replaces a native or earlier extension tool.

MCP annotations are untrusted effect hints:

| Server annotation | CLAT effect |
|---|---|
| read-only + closed world | `ExternalRead` |
| read-only + open world | `Network` |
| destructive, missing, or ambiguous | `Destructive` |
| non-destructive + open world (`openWorldHint` defaults to true) | `Network` |
| non-destructive + closed world | `Write` |

No remote tool can claim the native `Read` effect. The resulting effect flows
through the normal mode table; see [Permissions](permissions.md#mcp-effects).

## CLAT host-services extension

CLAT advertises experimental capability `io.artec.clat/hostServices` version
`0.1.0`. A server that advertises the matching server capability may use:

- `io.artec.clat/context/get` — a bounded detached snapshot of the active
  project/run/session context;
- `io.artec.clat/tools/call` — an audited native host-tool call;
- `io.artec.clat/context/changed` — a best-effort CLAT-to-stdio-server
  notification carrying the latest snapshot, or `null` when the run ends.

Only `list_files`, `read_file`, `search`, `write_file`, `edit_file`, and
`run_command` are callable; on macOS `ui_apps`, `ui_tree`, `ui_wait` and
`ui_act` are callable too. Each invocation still passes through the current
run's permission policy, project path fence, cancel token, and tool execution
pipeline. Credentials, approver objects, registries, and journal writers never
cross the protocol. `run_command` is the same one-shot ProcessService wrapper
used by the agent, including run ownership, managed process-group cleanup and
the current platform sandbox policy; this does not sandbox the MCP server
subprocess itself. Notifications never block a CLAT run; `context/get` is the
authoritative snapshot and the fallback for HTTP peers. Generic MCP servers
that do not opt in receive no context notifications.

The extension exists so the DSH adapter and WASM/WIT guests consume one
language-neutral host contract. It is not a general path for recursively
calling arbitrary MCP tools.

## Server-initiated sampling

During an active `tools/call`, a server can request
`sampling/createMessage`. The transport forwards it to the shared
`PluginHostBridge`; the MCP client does not call a provider directly.

Sampling passes three gates:

1. **Payload** — at most 32 messages, text-only content, at most 262,144
   characters across system prompt and messages, and at most 8,192 requested
   output tokens.
2. **Run budget** — no more than 64 extension-sampling requests per run across
   MCP, WASM, and DSH adapter calls, plus an approximate 1,000,000-token spend
   guard. Reservation happens before the provider request and is reconciled
   with actual usage.
3. **Permission** — the approval arguments contain the complete outbound
   payload, not a shortened preview. Full Access skips this dialog; payload and
   budget gates remain.

Approved sampling uses the active session model. Server-supplied provider/model
preferences and `includeContext` do not select another provider or expose the
conversation. Usage is added to the current run step so live and replayed
session totals remain equal.

Only active-run requests are served. An idle MCP connection is not a standing
channel for model calls.

## Server-initiated elicitation

For protocol `2025-06-18` or newer, a server can request
`elicitation/create`. CLAT translates one primitive form into the same
`UserAsker` port used by the native `ask_user` tool:

- strings and numbers become text inputs;
- booleans become yes/no;
- enums become single-choice lists;
- fields are asked sequentially, with the form message on the first question.

The supported subset is at most 16 fields with at most 16 choices each.
Nested schemas, multi-select, URL mode, and other unsupported shapes return
explicit errors. Invalid numbers are re-asked up to twice. Esc cancels the form;
decline returns `declined`.

Headless `clat exec` has no interactive question frontend, so elicitation fails
cleanly there.

While a request on one connection is waiting for sampling or elicitation, that
connection's `tools/call` deadline extends in 60-second steps up to ten extra
minutes. Pending counts are per server; one plugin cannot extend another
server's timeout. User cancellation still takes effect immediately.

## Cancellation and server requests

`Esc` or client cancellation removes the pending response slot and
best-effort sends `notifications/cancelled` with the original request id. The
server may ignore it; CLAT's local wait still ends promptly and the final
timeout remains a fallback.

Unknown server requests receive JSON-RPC `-32601`; `ping` receives `{}`.
Handler panics are contained and returned as `-32603`. A bounded queue rejects
request floods with diagnostics rather than blocking transport reads.

## Security posture

Treat every MCP server as executable code or a remote service you explicitly
trust.

### Local subprocesses

- They start only after project trust.
- Their working directory is `~/.clat`, preventing a project from hijacking
  cwd-sensitive launchers such as `npx`.
- They inherit CLAT's full process environment, then receive configured `env`
  values. A server can therefore see unrelated exported secrets. Launch CLAT
  from a clean environment or use a wrapper such as `env -i` for untrusted
  servers.
- `glm-vision` uses `@latest`, which is a supply-chain surface. Override it in
  `mcp.json` with a same-named pinned package version if reproducibility matters.

### Remote servers and secrets

- `mcp.json` is user-managed plaintext. Authorization headers stored there are
  not encrypted at rest.
- Remote servers see tool arguments the model sends and any sampling payload
  the user explicitly approves.
- No CORS/browser trust boundary applies here; these requests originate from
  the CLAT process.

Stderr redaction and permission prompts reduce accidental exposure but are not
process isolation or secret storage. Prefer OS disk protection and narrowly
scoped credentials.

## Resource limits

| Surface | Limit |
|---|---:|
| one stdio frame | 4 MiB |
| legacy handshake | 10 s |
| modern discovery probe | 3 s, then fresh legacy fallback |
| complete `tools/list` pagination | 30 s total |
| complete `prompts/list` pagination | 30 s total |
| `tools/list` pages | 32 |
| tools per server | 512 |
| marked DSH prompts per server | 128 |
| one resolved DSH system prompt | 256 KiB |
| one `tools/call` | 120 s, extendable only for same-connection host requests |
| total host-request extension | 10 min |
| tool result | 1 MiB |
| inbound server-request queue | 16 |
| sampling messages | 32, text only |
| sampling output request | 8,192 tokens |
| sampling outbound text | 262,144 characters |
| shared sampling budget | 64 requests/run + approximate 1,000,000 tokens |

Repeated pagination cursors abort listing. Bounded queues never let a slow or
flooding server block the agent or shutdown path.

## Troubleshooting

1. Open `/mcp` and check whether the server is `connecting`, connected, or
   failed.
2. Read the attached stderr tail for stdio launch/package errors.
3. Run the command manually from `~/.clat` with the same environment.
4. Confirm the entry uses either `command` or `url`, not both.
5. If a tool is missing, check normalized-name collisions and the 512-tool cap;
   if a DSH prompt is missing, confirm the adapter marker and 128-prompt cap.
6. If the first run freezes the registry before a very slow server is ready,
   restart CLAT after fixing or warming that server; the project-scope registry
   does not thaw between runs.

For DSH plugin-specific packaging problems, use the
[DSH plugin porting guide](dsh-plugins.md).

## Read-only discovery

`/capabilities {"source":"mcp"}` lists registered MCP declarations in idle user
diagnostics. Filtering by the exact server/adapter name also shows its existing
startup observation, including connecting, missing configuration or an executable
reported missing by the original spawn attempt. Queries never spawn a dependency
probe or send MCP messages. Unregistered sources have no callable tool/schema;
fix configuration/dependencies/login yourself and explicitly reload through the
existing plugin controls. At most two source observations are previewed; use an
exact source filter when `has_more` is true.

Models receive the schema of every MCP tool the frozen Run is allowed to
use. `query_capabilities` / `describe_capability` can still inspect a
declaration. The MCP adapter maps the actual
qualified name, registry owner and input schema. The current tool contract does
not declare output schema or business/login metadata, so these remain unknown.
Annotations/descriptions are provider declarations, not host-certified readiness,
permission or acceptance. Even a connected stdio server is an **external** data
boundary; discovery does not assume that the server processes data locally.
Adapter lifetime loss makes old observation ids/pages stale; an HTTP service's
health without an existing observation remains unknown. Calls still use the
original MCP adapter, permission pipeline and cancellation, with no fallback to
another same-name source. Existing secret/error redaction remains in force.

At registration, MCP annotations (`description`, `title`, `$comment` and
`markdownDescription`) are cleaned using existing token rules and transport
configuration/header redaction. Validation data is preserved: ordinary private
configuration such as `mode=object` or an `Accept` header cannot rewrite schema
types, property names, `required`, `enum`, `const`, patterns or references.
Credential-bearing configuration fields/environment variables and authentication
headers supply protected values for structural checks. A recognized secret in
validation data rejects that tool's registration with a fixed diagnostic, rather
than publishing a changed contract. Other safe tools can still register. Existing
stderr/error redaction continues to cover all known private configuration values.

For stdio, the same known credential environment values used by structural checks
also clean public tool descriptions and schema annotations, including bare value
echoes without an `API_KEY=` marker. Public text combines those values with the
existing private configuration values, longest first; stderr/error text uses the
same set. Ordinary configuration words stay outside structural secret checks.
