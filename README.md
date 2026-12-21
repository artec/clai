# CLAT

English | [中文](README.zh.md)

**cl + at = command-line agent** · [Homepage](https://cl.at.cn)

CLAT is a local-first coding agent foundation shipped as one Rust binary. It
can inspect a repository, edit files, run commands, use external tools, and
keep durable conversations without requiring a JavaScript or Python runtime.
That guarantee covers the shipped CLAT core; optional MCP servers and the DSH
adapter may declare their own runtimes.

The project is built by dogfooding real repository work and turning recurring
needs into reusable, provider-neutral capabilities.

![CLAT desktop workbench](docs/images/screen.png)

## Quick start

```bash
# Open the terminal UI in the current repository.
clat

# Then run /model once to choose a preset and enter an API key.

# Headless use: positional text is the instruction; piped input is context.
clat exec "explain this repository in one sentence"
git diff | clat exec "review this diff"

# Deterministic offline proof of the model -> tool -> model loop.
clat demo

# Check whether a signed upgrade is available.
clat upgrade --check
```

Run `clat --help` for the complete command-line surface.

English, Simplified Chinese and Traditional Chinese interfaces follow the system
by default. Use `clat --lang zh-Hans --help`, `/language` in the TUI, or the
workbench language chooser. [Language settings](docs/localization.md).

## Interfaces

| Interface | Best for | Entry point |
|---|---|---|
| Terminal UI | Daily interactive repository work | `clat` |
| Headless runner | Scripts, CI, git hooks, editor integrations | `clat exec` |
| Web workbench | An installable local PWA and HTTP+SSE clients | `clat serve` |
| Native desktop | A standalone macOS/Windows app with its own backend and updater | [Desktop client](docs/desktop.md) |
| WeChat remote | Official iLink text, image, steering, and approvals | `clat serve --im wechat` |
| ATLink remote | Open reverse-dial live session sync and dual-surface approvals | `clat link bind` / `clat serve --im atlink` |
| Feishu remote | Enterprise self-built app, private-chat text | Settings → Remote → Start receiving |
| DSH client | Using CLAT's TUI with a local DeepSeek Harness host | `clat dsh` |
| Plugin manager | Browsing the signed market; installing, updating, auditing, or rolling back packages | `clat plugin` / [pi.at.cn](https://pi.at.cn) |
| Offline demo | Verifying the core loop without credentials | `clat demo` |

From v2.1.2, release assets use one shared signed `latest.json`; earlier CLI/Desktop clients need a one-time manual reinstall.

`clat serve` binds only to `127.0.0.1:2691` by default and opens the responsive
PWA in your default browser. Local access is automatic behind Host/Origin/Fetch
Metadata checks; remote authorities require credentials. Browser sessions are
private HttpOnly cookies, and credentials never enter URLs. Use `--no-open`
to suppress the browser handoff.
CLAT desktop installers accompany the CLI archives in desktop-enabled releases.
For local desktop development, use `bun start`; `bun app:build` creates a native
test installer. Desktop tooling runs directly on Bun/TypeScript, without Python.
Desktop reopens its last trusted project on launch; unavailable projects return
to the welcome page with a recovery message.
For formal releases, push the signed tag and run `./publish` while CI builds.
Windows installers reuse their platform's CLI; macOS desktop packages reuse CI
backends and build, sign and notarize locally, preserving completed stages after interruptions.
The desktop app shares Host data with the CLI/PWA and updates independently;
it requires no preinstalled CLI, Node.js or Python.
Windows currently ships through GitHub for developers and advanced users;
installers are Authenticode-signed (Certum cloud certificate, publisher
Artec Inc.), so SmartScreen reputation builds over time while managed-device
policies remain the owner's decision.
A Microsoft Store edition for general users, with Store-managed updates, is
planned and not yet available. See [desktop distribution](docs/desktop.md#windows-distribution-channels).
The optional official-iLink WeChat frontend supports explicit binding and pairing;
it remains off unless `serve` is started with `--im wechat`.
The optional Feishu frontend is a separate China-site long connection for one
self-built app. In Settings → Remote, save the app and choose Start receiving.
`clat serve --im feishu` turns on the same switch. See [Feishu private-chat text](docs/usage.md#feishu-private-chat-text).
The optional Telegram frontend is a separate bot long poll. In Settings → Remote, paste the BotFather token and choose Start receiving. Feishu and Telegram can both be on. `clat serve --im telegram` turns on only that switch. See [Telegram private-chat text](docs/usage.md#telegram-private-chat-text).
The optional ATLink remote sync natively embeds the open ATLink v0 reverse-dial client so your phone or browser shares live sessions and dual-surface tool approvals with your local CLAT Host. Bind once via `clat link bind` or Settings → Remote → ATLink, then turn on Start receiving (`clat serve --im atlink` turns on the same switch). See [ATLink remote sync](docs/atlink.md).

## What is included

- **Agent workflow** — an unbounded model → tool → model loop, in-run
  steering, user questions, per-session todos, automatic titles, and context
  compaction that preserves the original journal.
- **Workflow intelligence** — durable Plan Mode with structurally filtered tool
  access; bundled/user/project Markdown skills with lazy bounded loading;
  optional user-configured read-only LSP navigation (`definition`, `references`,
  `implementation`, `hover`) through CLAT-managed sandboxed stdio; and `/context`
  for a one-shot estimate of the model-facing context breakdown.
- **[System prompts](docs/usage.md#system-prompts)** — inspect token costs,
  toggle sections and add user or project snippets in Settings → Capabilities →
  System prompts. Use `/prompt` in the terminal. Changes apply to the next run
  without restarting the Host.
- **Agent intelligence** — explicit local project/user memory with no
  model writes; one durable CAS goal per session with user-armed
  continuation; and depth-1 explorer/reviewer delegation confined to three
  project-relative read tools, available by default in trusted projects.
- **Models** — built-in DeepSeek, GLM, Qwen, Kimi, Tencent Hy, OpenCode Go,
  Volcengine Ark (VA) Token Plan and MiniMax M Plan
  presets; named custom
  profiles; OpenAI Responses and OpenAI-compatible protocols; reasoning,
  usage, cache, context, and quota telemetry. Vision-capable routes use
  a structured TUI image draft with multi-path selection, explicit clipboard
  import, image-only prompts, and in-run image steering.
- **Conversation sharing** — attach all or recent turns from another active or
  archived conversation in the same project using the composer or `/share-session`.
- **macOS and Windows application controls** — inspect Accessibility trees, wait for
  interface conditions, and dispatch approved semantic actions. Manage
  application decisions with `/ui-consents`. [Permissions](docs/permissions.md#macos-application-interface-permissions)
- **Native tools** — bounded Git-aware literal/regex/glob search, file listing
  and reading, capability-gated visual inspection, atomic writes, exact edits,
  single-file multi-hunk patches, and
  run-owned command sessions with incremental output, stdin, PTY and owned
  process-group cleanup. macOS commands use functionally probed Seatbelt write/network
  confinement outside Full Access. Windows uses a restricted-token ACL sandbox
  and reports partial write enforcement with unrestricted reads and network;
  Linux reports supervised fallback. Scoped project instructions refresh as successful file tools reach
  nested paths.
- **Permissions** — Read Only, Project Write, and Full Access modes; full argument review for
  prompted calls, sandbox-bound native Execute without prompts in Project Write
  on macOS/Windows; project trust; path fences; fail-closed headless behavior.
- **Sessions** — crash-resilient, append-only, DSH-compatible journals under
  `~/.clat`, with local replay and per-project resume state.
- **ACP external Agents** — run a trusted, locally installed ACP v1 Agent in a
  separate conversation or delegate a task from the composer. CLAT can pick up
  a successful result in the original conversation. See [ACP integration](docs/acp.md).
- **MCP Servers and Skills** — independently managed in PWA/Desktop **Settings**
  (user or current-project scope, with links from Project Settings); the Host
  owns MCP connections, safe reloads, and layered Skill files. Attached TUI
  users can run `/mcp manage` and `/skill manage`; ordinary `/mcp` status
  and `/skill` invocation remain available. See [MCP](docs/mcp.md) and
  [Skills](docs/usage.md).
- **Plugins (Extensions)** — sandboxed WebAssembly components and the
  DSH/Cordis compatibility adapter, plus installable packaged MCP executables.
  The transactional plugin manager supports signed market discovery, dependency
  solving, publisher/revocation checks, capability review and rollback.
  Custom MCP servers and Skills do **not** need plugin packaging.
- **Client-neutral core** — the TUI, headless runner, local server, and optional
  WeChat frontend consume the same Application facade, permission pipeline,
  attachment admission, and event vocabulary. By default `clat` discovers or
  starts one background host on `127.0.0.1:2691`, so the terminal UI and the
  web workbench can stay open on the same sessions at the same time;
  `clat standalone` keeps the traditional in-process TUI.

## Install

macOS / Linux:

```bash
curl -fsSL https://raw.githubusercontent.com/artec/clat/main/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/artec/clat/main/install.ps1 | iex
```

The installers use prebuilt artifacts from GitHub Releases. If the package
cannot be downloaded, the installer exits with an error. Prebuilt binaries cover
macOS arm64 and x86_64, Windows x86_64 and arm64, and Linux x86_64 and aarch64
with glibc 2.39+. See [release signing](docs/releasing.md) for the trust model
and platform baselines.

Prebuilt installs go to `~/.local/bin/clat` on macOS/Linux and
`%LOCALAPPDATA%\clat\bin\clat.exe` on Windows; the installer prints a PATH hint
when needed. A source fallback uses Cargo's bin directory, normally
`~/.cargo/bin`. To uninstall, remove that executable. User state under
`~/.clat` is deliberately left intact unless you remove it separately.

## Documentation

Start with the document that matches your task:

| Goal | Document |
|---|---|
| Use the TUI, `exec`, `serve`, or `dsh` | [Using CLAT](docs/usage.md) |
| Install and update the native desktop client | [Desktop client](docs/desktop.md) |
| Choose or maintain interface languages | [Interface languages](docs/localization.md) |
| Configure a preset or custom model | [Model editor](docs/model-editor.md) |
| Understand approvals, modes, and path boundaries | [Permissions](docs/permissions.md) |
| Configure MCP servers | [MCP integration](docs/mcp.md) |
| Search and retrieve public web pages, or use official DSH web search and fetch | [Pages and search](docs/web.md) |
| Search session history and transfer DSH timeline archives | [History timeline](docs/history.md) |
| Inspect Host-owned commands, output, cancellation and recovery | [Background jobs](docs/jobs.md) |
| Set explicit grants, bounded Job follow-up, time rules and recovery | [Scheduled work](docs/schedules.md) |
| Run external ACP Agents | [ACP integration](docs/acp.md) |
| Sync live sessions with ATLink Hubs | [ATLink remote sync](docs/atlink.md) |
| Install and manage plugins from the PWA or CLI | [CLAT plugins](docs/plugins.md) |
| Install or author a WASM component | [WASM plugins](docs/wasm.md) |
| Understand the WASM network contract and delivery | [Network protocol and delivery](docs/wasm-net.md) |
| Port a DSH/Cordis plugin | [DSH plugin compatibility guide](docs/dsh-plugins.md) |
| Audit evidence-backed DSH compatibility claims | [DSH compatibility matrix](docs/dsh-compat.md) |
| Understand core boundaries and lifecycle | [Architecture](docs/architecture.md) |
| Understand provider adapters and retry behavior | [Providers](docs/providers.md) |
| Understand files, journals, and recovery | [Persistent state](docs/storage.md) |
| Build and publish a release | [Release signing](docs/releasing.md) |
| Run credentialed smoke tests | [Live-model validation](docs/live-validation.md) |
| Choose verification tiers and run tests | [Testing](docs/testing.md) |

The DSH adapter package also has standalone
[English](sdk/dsh-adapter/README.md) and
[Chinese](sdk/dsh-adapter/README.zh.md) package documentation.

## Development

For short edit feedback use `scripts/gates.sh [test-filter ...]`; run
`scripts/gates.sh --full` once when preparing a release at the owner's request. See [Testing](docs/testing.md).

Prerequisites are Git and the current stable Rust toolchain:

```bash
git clone https://github.com/artec/clat.git
cd clat
cargo test --all-targets --all-features
cargo build
./target/debug/clat demo
```

Useful repository paths:

| Path | Purpose |
|---|---|
| `src/` | Rust core and frontends |
| `crates/` | Workspace crates (`core`, `tokenplan-quota`) |
| `desktop/` | Tauri native desktop client |
| `locales/` | Shared English/Simplified/Traditional Chinese catalogs |
| `web/` | Zero-build assets embedded by `clat serve` |
| `wit/` | WASM plugin contract |
| `schemas/` | Machine-readable plugin/package schemas |
| `sdk/clat-plugin/` | Rust SDK for WASM plugin authors |
| `sdk/dsh-adapter/` | npm adapter for DSH plugin authors |
| `plugins/` | WASM examples and pilot plugins |
| `market/` | independently deployable `pi.at.cn` catalog and signed-index release tooling |

Live provider checks are intentionally separate from the normal test suite
because they require user credentials and may incur charges. Follow
[live-model validation](docs/live-validation.md) when provider behavior is in
scope. Contributors and coding agents should also read the project
constitution in [AGENTS.md](AGENTS.md).

## Principles

Local first · one binary · model agnostic · MCP native · project aware ·
permission first · dogfood driven · generalize, never special-case.

## License

[MIT](LICENSE)

Open-source notices for components linked into the program are embedded in
the binary. Open them with `clat licenses`, `/licenses`, or the name buttons
on About & updates.
