# Using CLAT

This guide is for people running CLAT. It covers the terminal UI, headless
runner, local web workbench, native desktop, and DSH client. Configuration internals belong in
[Model editor](model-editor.md), security semantics in
[Permissions](permissions.md), and persistence details in
[Persistent state](storage.md).

The CLAT desktop client provides a self-contained macOS/Windows installer, shares the
existing Host and data, and updates independently of the CLI. See
[desktop installation, background behavior and updates](desktop.md).

## Choose an interface

`clat standalone` (also `clat --standalone`) explicitly opens the traditional
in-process TUI without starting a background host. It retains the normal trust
prompt and exclusive storage lease; it cannot run alongside a host using that
same storage root.

Running `clat` without arguments now discovers or starts a background host, then
opens the traditional TUI as its client. An untrusted project requires an explicit
`y` confirmation before startup; declining writes nothing. Closing the TUI leaves
the host running. Scripts should use `clat exec`; default startup requires a TTY.
The attached TUI title uses `CLAT ● host` in green while connected and
`CLAT ○ host` in red while connecting or offline. Standalone remains bare `CLAT`;
the DSH client retains its corresponding `CLAT ●/○ dsh` marker.
`clat host start [--trust]` performs the same spawn-or-attach without opening a TUI.
The explicit `--trust` authorizes the current project; omit it for already trusted
projects. The host alone persists this authorization after storage preflight.

`clat host status [--port <n>]` checks an existing local host. Without `--port`,
it discovers the port from the storage root's private `host-endpoint.json` file;
an explicit port bypasses discovery.
`clat host stop [--port <n>]` explicitly requests graceful shutdown of that host,
including all its projects; every connected frontend will disconnect. Stop reports
acceptance, not completed shutdown. These commands authenticate using the current
storage root's persistent web token and verify protocol/storage identity. They
never spawn a host or retry a failed stop. Hosts started with a temporary `--token`
need matching credentials; these commands do not accept tokens on the command line.
Exiting an attached TUI with `/quit` remains client-only and does not stop the host.

Discovery also verifies the recorded instance ID against the authenticated host.
The file contains only a port and instance ID, never credentials. It may remain
after shutdown or a crash; a stale, missing or invalid record fails closed, without
falling back to another port. A newly started `serve` replaces it while holding the
exclusive storage lease. At initial startup only, a free root lease permits one
background launch on the stable `127.0.0.1:2691` address; concurrent launchers
converge on the winning host. If another process already owns port 2691, startup
fails loudly instead of hopping to a random port. Explicit `clat serve --port 0`
or another custom port remains available for tests and intentional multi-instance
use. An occupied lease never permits another writer. Startup failure reports an
error, never falls back to standalone; reconnect does not spawn.
`clat serve --trust` explicitly authorizes its current project when needed.
The host snapshots a path-independent build fingerprint and advertises its
human-readable product version before accepting clients. If a later native CLAT
build finds the same live, same-protocol host with a different fingerprint,
startup compares semantic product versions. A strictly newer client asks an idle
old host to yield, waits for the storage-root lease and stable `127.0.0.1:2691`
address to be released, then starts the replacement there; existing browser pages
can reconnect to the same address. Active work refuses automatic takeover and
leaves the old host running. A TUI that must attach to an older compatible
official Host shows a localized pending-update notice with both versions:
finish its work and reopen the TUI to activate the new binary. A running
Desktop frontend can instead defer the handoff and automatically activate it
when the Host is idle **and** client drafts are safe, or request activation
explicitly from the update rail/About dialog. Updating the executable alone
never alters an already running Host. A same-version different build or an
older client also retains the explicit `clat host stop` path instead of
replacing the host.
Explicit `host status` and `host stop` ignore only build differences so the old
host remains manageable. Hosts that predate the additive version/fingerprint
fields retain the existing rollout-compatibility behavior.

For local TUI development, plain `cargo run` reuses a Host with a matching
fingerprint. With a same-version build mismatch or a newer development Host,
it asks the running Host to shut down only if it is idle, then starts the newly
built binary after the writer lease is released. A busy Host declines the
request. An installed `clat` keeps the standard Host lifecycle above.

| Need | Command | State owner |
|---|---|---|
| Interactive work in the current repository | `clat` | background CLAT host |
| One run for a script or CI job | `clat exec [PROMPT]` | local CLAT |
| Browser workbench or local API | `clat serve` | local CLAT |
| CLAT TUI connected to DeepSeek Harness | `clat dsh` | DSH host |
| Offline core-loop smoke test | `clat demo` | temporary demo state |
| Check/install a published update | `clat upgrade [--check]` | installed binary |
| Manage local plugin packages | `clat plugin <COMMAND>` | local CLAT package store |
| Traditional in-process TUI without the background host | `clat standalone` (or `--standalone`) | this process |
| Connect the TUI to an already running local host | `clat attach --port PORT [--trust]` | running CLAT host |
| Start, inspect or stop the background host | `clat host start`, `clat host status`, `clat host stop` | background CLAT host |
| Read or save the interface language | `clat language [LANG]` | terminal preferences |
| Bind and pair the WeChat frontend | `clat wechat <COMMAND>` | local CLAT |
| Bind and manage the open ATLink reverse-dial hub | `clat link <COMMAND>` | local CLAT |
| Pages and search, history, jobs and schedules from a script | `clat web`, `clat history`, `clat jobs`, `clat schedule` | local CLAT |

All local interfaces use the same Application core, session journal, tools,
and permission semantics. They differ only in how input, events, and approval
requests are presented.

### Terms used in this guide

| Term | Meaning here |
|---|---|
| DSH | DeepSeek Harness, whose event/session vocabulary is CLAT's interoperability reference |
| PWA | installable browser application served by `clat serve` |
| SSE | server-sent event stream used for replay and live run events |
| NDJSON | one JSON object per line, used by `clat exec --json` |
| WIT | typed component contract used by WASM plugins |
| journal | append-only authoritative session event log |
| projection/checkpoint | derived state / a cache of derived state; neither replaces the journal |
| durable terminal | a run outcome published only after its closing journal events commit |

## Interface language

CLAT follows the system or browser by default and includes English, Simplified
Chinese and Traditional Chinese. Use `clat --lang zh-Hans --help` for one
invocation, `clat language zh-Hant` to save the terminal choice, or
`/language` (`Ctrl+Shift+L`) inside the TUI. During a conversation the language
picker opens over the dimmed conversation, like the theme picker. During
the initial project trust prompt, the conversation stays hidden.
Web/PWA and desktop offer a
chooser in settings and on the connection/welcome page. Each client chooses
independently; switching does not restart a Host or interrupt work.
See [Interface languages](localization.md) for precedence, storage and contracts.

## First run and project trust

Run `clat` in the repository you want CLAT to work on. The first open of an
untrusted directory shows a full-screen trust prompt. Before you approve it,
CLAT does not create a session, read project files, start MCP servers, or call a
model.

After trust is accepted, an empty conversation without a configured model
points to `/model`. Enter the command, choose a built-in preset or Custom, and
enter a provider credential if required. The welcome screen centers the CLAT
logo and shows the setup guidance next to the composer. With a model configured,
a short reminder near the composer lists `/resume`, `/model`, and `F1` as
space permits.
The model setting is reused by `clat exec` and `clat serve` for the same local
installation. In the model picker and title
bar, `⧉` means **accepts images**; the `✓` immediately before an entry's
name marks the currently configured item.

CLAT loads the root `AGENTS.md`, falling back to `CLAUDE.md`. When an approved
successful file tool reaches a nested path, the next model request also sees
the first instruction file found in each directory from the root to that
path. More-specific scopes appear later and apply only below their directory.
CLAT reads the complete files before each model request. If their combined text
exceeds the provider request-body limit, loading fails with the offending path.
An empty `AGENTS.md` stops fallback in its directory, and a read error stops the
request. The journal
records the selected paths and digests so a resumed session can rebuild the
scope set from current files.

The native `read_file` tool defaults to 64 KiB per page. Set `max_bytes` up to
1 MiB, or follow the returned cursor for more. Line numbers and JSON escaping
can reduce how much source fits on a page.

The native `search` tool defaults to case-insensitive literal matching and can
also use bounded regex, globs, extension filters, gitignore/hidden policy and
snapshot-bound cursors. Omitting the query switches it to file listing by
`include_globs` patterns alone (no contents are read), sorted by modification
time, newest first, with the same ignore policy and pagination cursors.
`write_file` creates new files by default. If the path already exists, it
returns an error and preserves its contents. Use `edit_file` to append or
change a section; intentional whole-file replacement requires
`overwrite: true` together with the complete replacement content. Creation
uses atomic no-replace publication; filesystems without hard-link support
return an error rather than replacing an existing path.

`edit_file` accepts either `old_str` / `new_str` or an `edits` array of
1–64 such pairs for one file. Every pair matches the **original snapshot**
exactly once (including overlapping occurrences); replacement ranges may not
overlap. All pairs are validated before a single snapshot-checked atomic
write. A missing/ambiguous pair, overlap, cancellation or size error preserves
the file. Empty/no-op pairs, mixed forms and unknown keys are rejected;
combined old/new text is limited to 2 MiB and the resulting file to 1 MiB.
For example:

```json
{"path":"src/config.rs","edits":[{"old_str":"first = 1","new_str":"first = 2"},{"old_str":"second = 3","new_str":"second = 4"}]}
```

A match failure may include `edit_recovery`: `applied: false`, a zero-based
`edit_index`, a stable `not_found` / `ambiguous` code, and up to three candidate
`read_file` windows (`start_line` / `end_line`). Not-found hints use a short
prefix and may be irrelevant or empty; they never authorize fuzzy replacement.
The locator examines at most 32 occurrences and reports omitted candidates.
Hints contain no file snippets, make no extra reads, and are only produced
after an authorized read. Re-read the same file, include unique context and
preserve exact bytes, including CRLF; the hints do not normalize line endings.
Argument rejection can include `argument_recovery`. Invalid read ranges report
`operation_started: false` and the supplied numeric bounds, so the agent can
check the intended range without automatically swapping bounds or widening a
read. Invalid edit forms report `applied: false`, up to eight structural issues
with zero-based `edit_index` (null for the request), and `issues_omitted`.
Allowed field names are supplied; unexpected keys, old/new text and file
contents are not echoed. Correct the whole rejected batch before resubmitting:
no entry was applied, ignored, or automatically retried. Permission denials,
I/O failures and cancellation do not acquire these argument-validation hints.
Permissions and path fences apply to single and batch edits alike.

The native `export_patch` tool freezes all current workspace changes against
Git HEAD, including non-ignored untracked files, into a standard binary-safe
Git patch and an adjacent `.manifest.json` containing source and patch SHA256
hashes. For example, `{"path":".tmp/delivery.patch"}` requires both output
paths to be new and Git ignored. It runs at the repository root, does not stage
or commit, and includes pre-existing edits rather than attributing them to the
Agent. The patch limit is 1 MiB, with at most 128 changed files, 1 MiB per source
and 8 MiB aggregate sources. Symlinks, submodules, unresolved merges, byte-changing
Git encoding/EOL conversions, limits and observed source drift are refused.
The manifest is written last: errors or cancellation can leave an incomplete
patch without a completion manifest; choose fresh names for a retry. Export
artifacts are separate from the code-edit FileReview ledger. Hashes let a
reviewer check reconstruction; before/after checks do not lock the repository.

For non-interactive setup, `clat exec --trust "..."` accepts trust for the
current project. `clat serve --trust` explicitly authorizes its current project
after storage preflight. Without `--trust`, serve requires existing trust;
open `clat` once or run `clat exec --trust` first.

## Upgrade

Starting with 2.4.1, installed binaries discover and download signed updates from
`https://cdn.artec.net/clat/`. Older clients continue using GitHub.

```bash
clat upgrade --check   # report availability without changing the binary
clat upgrade           # verify and install the newest release
```

The command prints live phase lines for checking, version discovery, downloading,
signature/checksum verification, extraction (archives only), and installation.
For example (illustrative versions):

```text
⟳ Checking for upgrade... (current version 2.1.0)
✓ Found new version v2.2.0.
⟳ Downloading upgrade...
⟳ Verifying signature and checksum...
⟳ Extracting files...
✓ Verification successful.
⟳ Installing upgrade...
✓ Upgrade successful! CLAT v2.2.0 is installed.
Restart running CLAT processes to use the new version.
```

`--check` stops after discovery and prints the install command. An up-to-date
installation gets its own confirmation. Failure prints an error and no upgrade
success line. An interrupted download keeps the bytes already received for that
same release asset. The next `clat upgrade` continues from there. A different
release starts over. Signature and checksum verification still run only after
the asset is complete. On an interactive terminal, the download phase renders a
live thin progress bar styled with the active CLAT theme accent color, showing
downloaded/total size and estimated remaining time; non-interactive and
redirected output keeps ordinary newline-separated text with no terminal control
codes. This command updates the CLI executable;
Desktop retains its independent updater. The TUI uses the same automatic-check
preference, schedule and signed release index as Desktop. When the index
announces a newer stable version, the TUI shows it at the right of its title bar
when space allows. When the composer is idle and has no draft or attachments,
the shortcuts row gives `Ctrl+U` Upgrade first priority, in the same color
as that title-bar notice. Pressing it in that state cleanly exits the TUI,
restores the terminal, and runs the signed `clat upgrade` flow in the same
process before returning to the shell. A draft keeps `Ctrl+U` as delete-to-start,
and a focused conversation block keeps it as a half-page scroll. `/upgrade`
performs the same exit.

Upgrades authenticate the asset manifest with the Minisign public key embedded
in the current binary, verify the SHA-256 digest and release-tag binding, then
stage and replace the executable with rollback on failure. The first-install
bootstrap has a different trust boundary; see [Release signing](releasing.md).

## Plugin packages

Use `clat plugin inspect <package-dir>` to verify a package without changing
state. Install, update, enable/disable, rollback and uninstall are top-level
commands because they operate on the global local package store, not on one
conversation or project:

```bash
clat plugin install ./plugin --config-file ./plugin-config.json \
  --accept-capabilities
clat plugin list
clat plugin pack ./plugin --output ./plugin.clatpkg
clat plugin update ./plugin-v2
clat plugin rollback dev.example.plugin
clat plugin disable dev.example.plugin
clat plugin uninstall dev.example.plugin
```

Package mutation fails with a busy diagnostic while another CLAT process owns
the storage root. Restart CLAT after a successful activation change; mounted
project scopes intentionally keep their frozen tool/prompt surface until
restart. See [CLAT plugins](plugins.md) for transactions, signatures and trust
labels. The signed market command family is `clat plugin market` with
`list`, `search`, `info`, `audit`, `install` and `update`; see
[signed remote market](plugins.md#signed-remote-market) for examples and options.

## Terminal UI

Running `clat` without a subcommand opens the TUI. The previous session is
restored in the background; input stays disabled until replay finishes, then
the conversation becomes interactive.

The TUI materializes the newest 50 messages first for both local sessions and
`clat dsh`. When you scroll to within roughly one screen of the loaded top, it
loads one earlier message-aligned page and keeps the current reading line in
place. A centered ▲ in the blank row under the title shows when earlier
messages remain or are being loaded; click it to jump to the loaded top.

User messages show their local time for today and an approximate age for older
messages. Messages without a reliable timestamp have no time label.

The main screen has three surfaces:

- **Top bar** — one quiet row: branch, working directory, and the CLAT host
  mark. The working directory replaces the home directory with `~`, keeps the
  last two folders in full, and shortens each earlier folder to its first
  letter (a leading dot stays, so `.config` becomes `.c`). A row that is still
  too narrow keeps only the last folder name. A blank row separates the bar
  from the transcript.
- **Conversation** — durable user and assistant messages, tool activity, and a
  scrollbar at the terminal's right edge, outside the transcript.
  Sending a question places it at the top of the conversation and leaves the
  rest of the viewport blank until the reply fills the screen. Scrolling, or
  jumping to the latest row, leaves that pinned layout. When you scroll up
  to read history, incoming text keeps that reading position in place.
  Jump to the latest row to follow new text again. A message sent inside
  the running turn does not move the view.
  Drag the bar, or the column just to its left, to scroll. When enabled, the
  turn timeline adds clickable ticks to the same track. Streaming responses
  use an animated marker. `Alt+↑` / `Alt+↓` (or `Alt+j` / `Alt+k`) focuses a
  block; while one is focused, `j` / `k` move to the next or previous block.
  The focused block shows `[⎘]` and `[↗]` in its top corner, in the same gray as
  the nearby text. The pointer turns them white and the cursor becomes the hand.
  Enter, Space, `Alt+V`, or `[↗]` opens the block viewer. Assistant and
  compaction blocks render as Markdown there; `r` shows the source, and other
  blocks open as source text. `n` toggles line numbers. The viewer has its own
  scrollbar. `c` or `[⎘]` copies the source text. Click a Markdown link,
  plain HTTP(S) URL, or existing project file path (including bare paths and
  inline-code paths) in the conversation or block viewer to open an anchored
  action popover directly below the link (flipping above when near the bottom)
  with **Open**, **Preview** (for readable documents, opening inside the
  built-in block viewer), **Copy**, and **Esc** (`←/→`, `Enter`, `Esc`, or
  mouse). A web address opens in the system browser; a relative file path must
  stay inside the project directory. While the pointer is on a link, its text
  turns solid and the title bar shows the address just to the right of the
  working directory, after a `|`. Terminals that honor OSC 8 draw the resting
  underline as a dashed line and can change the pointer. A URL that wraps
  still opens its full address. Drag to select text. File targets on tool
  cards use the same hyperlinks. Settled Markdown tables render with
  box-drawing borders, proportional multi-line cell wrapping, and a compact
  copy bar (`TSV`, `CSV`, `HTML`, `Markdown`) underneath. Fenced code uses
  editor syntax colors.
- **Message input** — Unicode-aware editing, multiline input, queued steering,
  and attachment chips. The model name, thinking effort, and active permission
  mode appear on the lower right border.
- **Shortcuts** — a short, context-sensitive key list. Status notices,
  including run results, occupy this space for five seconds. The right side
  shows wallet, cache, and numeric context usage as available (hovering over
  the context usage switches it in place to a fractional color block bar and
  percentage). As the window fills, the numbers and those blocks shift from
  the ordinary text color through the user accent to the warning color and
  finally the error color. The row fits up
  to five actions. After the first-visit hint, **F1** uses a spare slot when
  space allows.

### TUI settings

Open **Settings** with `/settings` or from the command palette. Use `/` to
filter by setting or group, **Space** to save a switch, and **Enter** to
choose and confirm a value. Browsing theme choices previews them. **Esc**
cancels the edit. Press **d** to see the current value, default and scope
before confirming a reset. **F1** opens shortcuts for the settings dialog.

Automatic update checks, message timestamps, and the default process display
for completed turns are shared with Desktop on the same machine. Changes apply
in the editing client after saving. The other client reads them when it returns
to the foreground or opens Settings. Existing clients keep their process
display until either client explicitly saves that setting. New installations
show summaries of completed turns. A manually opened or folded turn keeps its
selection. When a turn completes normally, recovered failed tool calls fold
into its process summary (with the failure count shown in the TUI summary and
readable error text surfaced ahead of raw recovery payloads); permission
denials, interactive prompts, and failed or cancelled turns stay visible.

Terminal appearance, the clock on today's question timestamps, wheel scroll
lines, reduced motion, and completion sounds are local to the TUI. The clock
is 24-hour by default. 12-hour form adds a localized morning or afternoon
marker, and questions from earlier days stay relative. Trackpad and wheel
input normalize per-terminal
event density, accumulate sub-line trackpad movement, and pace updates at a
60fps cadence with tapered coasting scaled by the configured wheel scroll
lines. Reduced motion uses static indicators and retains
elapsed time. The completion sound switch applies to finished turns and
background commands. Approval and question alerts keep their existing
behavior. When Desktop and attached TUI share a Host, having either client in
the foreground silences the Host's completion sounds.

### Git worktrees

Use `/worktree`, the command palette, or **W** in the **F6 → Git** tab to
list linked Git worktrees and switch to another project in the same terminal.
In the PWA and Desktop, the current project's menu in the conversation sidebar
opens the same list. A session's menu continues that conversation in a new
worktree. The Git page opens this same panel, including the choice to carry
uncommitted files. Opening a worktree switches projects through the existing
project list and leaves the previous project running.
Use **Alt+N** to create one. The default branch is `clat/<name>` and the default
destination is a sibling directory named `<repo>-worktrees/<name>`. Choose a
base ref, existing branch, or destination in the form. Creation starts clean.
Enable **Alt+C** to carry staged, unstaged, and non-ignored untracked changes from
the current HEAD. Review the affected paths before confirming. **Alt+F**
forks the current native conversation at its last completed turn.
The new conversation has its own history, attachments, and project permissions.
Host mode keeps other projects running during switches. Standalone mode
waits for the current project's active work to finish before switching.

Use **Alt+D** to remove an idle, unlocked worktree created by CLAT. Move or save
local files first, including ignored files. Removal keeps the Git branch and the
CLAT conversations. Select the removed entry and press **Enter** to restore the
directory and reopen its last conversation. If the branch advanced, choose its
current tip or enter a new branch name for the saved commit. If the original
branch is gone or checked out elsewhere, enter a new branch name.

```sh
clat worktree list
clat worktree create feature --base main --open
clat worktree create experiment --carry
clat worktree create follow-up --fork SESSION_ID --open
clat worktree open feature
clat worktree remove feature
clat worktree restore feature
clat worktree restore feature --at-removed-head --branch recovered
```

Targets can be exact paths, branch names, or unambiguous directory names.
Use `--json` for machine-readable output and `--yes` to confirm a filesystem
change without a prompt. Interactive restore opens the recovered project.
Use `--accept-branch-tip` to select the moved branch tip explicitly.
Opening an untrusted destination requires separate project trust. Supply
`--operation-id UUID` to retry a write with the same operation and options
after a lost response.

### Keyboard

Press **F1** to open the shortcuts for the focused TUI surface. Press **Tab** in
help to switch between the current surface and the full reference. Type a key,
an action, or a surface name to filter. The dialog fits the results and scrolls
the list when it is longer than the available space. Press **Esc** or click the
close button to return to your draft or previous selection. An approval or
question that arrives while help is open waits until you close it.

Centered TUI dialogs size to their contents, with more room for forms and
expanded review. In a narrow terminal, text details can wrap and long lists
or documents scroll inside the dialog. The command and file suggestions stay
above the composer and keep the highlighted candidate visible.
The first time the conversation footer introduces **F1**, it stays visible
until the next key press. CLAT remembers the introduction across launches.

The TUI reads custom bindings from the `keybindings` object in
`~/.clat/ui/terminal.json` at startup. For example, to use F10 for conversation
search, add this field to the existing JSON object:

```json
{ "keybindings": { "conversation.find": ["F10"] } }
```

The list replaces the default keys for that action. Use an empty list to
unbind it or remove the entry to restore its defaults. The first key in the
list is used in the bottom bar. The help lists all effective keys. Invalid
overrides activate the default bindings and display a diagnostic.

The configurable actions include `conversation.find`, `palette.toggle`,
`workbench.toggle`, `workbench.dock.focus`,
`session.resume`, `session.new`, `composer.stash`, `composer.suggest`,
`queue.add`, `queue.recall`, `conversation.round`, `conversation.followups`,
`conversation.compaction`, `conversation.tool_cards`,
`conversation.tool_at_viewport`, and `conversation.reasoning`. Use a
replacement function key from F10 through F24, or keep any of the action's
default keys. `composer.editor` and `workbench.dock.toggle` have no default
key; the external editor is `/editor`, and the workbench opens with `F6`.

| Key | Action |
|---|---|
| `Enter` | submit when idle. During a run, queue the draft for the next turn or send the oldest queued message as steering when the input is empty |
| `Ctrl+Enter` | send the current draft as steering during a run on terminals that report this chord |
| `Ctrl+Q` | explicitly queue text for the next ordinary turn while a CLAT run is active |
| `Alt+Q` | recall the first queued next-turn item into the composer, preserving existing text |
| `Shift+Enter`, `Alt+Enter`, `Ctrl+J` | insert a line break |
| `←` / `→`, `Home` / `End`, `Ctrl+A` / `Ctrl+E` | move the input cursor (current logical line start/end; `Ctrl+Home` / `Ctrl+End` jump to draft start/end) |
| `Alt+←` / `Alt+→`, `Alt+B` / `Alt+F`, `Ctrl+←` / `Ctrl+→` | move by word in the composer |
| `Backspace` / `Delete`, `Ctrl+W` / `Alt+Backspace`, `Ctrl+K` / `Ctrl+U` | delete a character, the previous word, to the end of the line, or to the start of the line |
| `Ctrl+Z`, `Ctrl+Shift+Z` / `Alt+Shift+Z` | undo / redo composer edits |
| `↑` / `↓` | move across multiline or wrapped draft lines; at the top/bottom edge, recall input history or scroll the conversation |
| `PageUp` / `PageDown` | scroll the conversation |
| `Shift+Tab` | cycle the active vendor's reasoning level |
| `Ctrl+R` | search and resume a session. In a DSH settings, MCP, schedule, or plugin panel, refresh that panel instead |
| `Ctrl+N` | start a new session |
| `Ctrl+S` or `/stash` | stash the composer draft, or restore it when the composer is empty. Some terminals swallow `Ctrl+S` |
| `F6` | open or focus the workbench. Switch tabs with Tab, or in list views with Left/Right, 1–8, or a click on the tab bar. In the turn list, Enter jumps to the selected turn |
| `Ctrl+\` | switch keyboard focus between the chat and the open workbench pane |
| `F7` | expand or collapse the completed turn in the conversation viewport |
| `F9` | expand or collapse the first compaction disclosure in the conversation viewport |
| `F8` | select an available automatic next-step suggestion; Enter adds it to the draft without sending; when none is available, show a status message |
| `Ctrl+O` | cycle tool cards through collapsed, expanded and hidden states |
| `Alt+O` | expand or collapse the active exploration group or single tool card in the viewport (clicking a card or group also toggles it in place) |
| `Ctrl+P` | open the global fuzzy Command Palette (commands, quick actions/settings, and recent sessions) |
| `Ctrl+F` | find original user/agent body text in the loaded conversation window (query limit 256 characters); while a permission or question dock is open, toggle centered fullscreen review |
| `Ctrl+G` (also `Alt+S`) | request one manual prompt suggestion when the utility policy allows it |
| `Alt+↑` / `Alt+↓`, `Alt+j` / `Alt+k` | focus the next or previous conversation block |
| `j` / `k` (block focused) | move to the next or previous block |
| `g` / `G` (block focused) | jump to the top or the bottom of the conversation |
| `e` / `E` (block focused) | fold the block in the viewport, or fold and restore every tool card |
| `o` / `O` (block focused) | open the next or previous link in the focused block |
| `Ctrl+E` (block focused) | expand or collapse Think details. In the composer, `Ctrl+E` still moves to the end of the line |
| `Ctrl+U` / `Ctrl+D` (block focused) | scroll half a page. In the composer, `Ctrl+U` deletes to the start of the line. When a newer release is shown and the composer is idle and empty, `Ctrl+U` exits and upgrades |
| `Ctrl+↑` (empty composer) | focus the previous conversation block |
| `Enter`, `Space`, or `Alt+V` (block focused) | open the focused block in the block viewer |
| `c` (block focused) | copy the focused block's source text |
| `Esc` (block focused or viewer open) | return focus to the composer; closing the viewer restores the transcript scroll position |
| `r` / `n` (block viewer) | toggle source text / line numbers |
| `j` / `k`, `↑` / `↓`, `PageUp` / `PageDown`, `Home` / `End` (block viewer) | scroll one line, one page, or to the top or bottom; drag the viewer's own scrollbar. `c` copies the source text |
| `/editor` | edit the current composer draft in `$VISUAL` / `$EDITOR`. Option+E and Command+E do not reach the program on macOS |
| `Alt+X` | expand a folded long-paste chip at the cursor. Enter does the same when the cursor is on the chip |
| `/upgrade` | same exit-and-upgrade action as idle `Ctrl+U` |
| mouse wheel | scroll the conversation (also works above an open permission or question inline dock) |
| mouse drag | select text and copy it on release via OSC 52 and the system clipboard |
| `Alt+C` | copy the active selection, or the latest assistant reply when nothing is selected |
| `Cmd+C` / `Ctrl+Shift+C` | copy the current selection again |
| `Cmd+X` / `Ctrl+Shift+X` | cut the input selection |
| `Esc` | while a run is active: stop it. Use Recall in the workbench to return a pending message to the composer. When idle, Esc clears the input |
| `Ctrl+C` | copy an active selection; otherwise quit |

While a block is focused, any other unmodified character clears that focus and
is typed into the composer. Inside the block viewer, Ctrl and Alt chords are
ignored; Esc closes the viewer.

Input history is the **current session's committed prompts** in both standalone
and attached (default host) mode. In host mode an accepted `prompt.send`
submission joins history at its admission receipt, and every
`workbench.info` snapshot replaces the list with the session's journal-derived
`recent_inputs` (bounded to the most recent 50, oldest first, including prompts
committed from other clients such as the web workbench). Queued steering joins
only after the host's durable claim; slash commands, UI drafts, and rejected
submissions never enter history. Browsing preserves the untouched draft:
the first `↑` stashes it and the `↓` past the newest entry restores it exactly,
including CJK and line breaks. Session switching or `/resume` reloads the list
from the newly selected session only. While browsing, duplicate snapshots keep
the cursor in place; genuinely newer commits migrate the cursor by its recalled
value, and the stashed draft remains recoverable past the newest entry.

Reasoning is shown inline in both local and `clat dsh` conversations. While a
model is thinking, the collapsed `Think` row follows its latest non-empty line;
after settlement it keeps the first line as the summary. Focus a conversation
block and press `Ctrl+E` to expand or collapse the complete reasoning text.

The right side inspector opens at 120 columns or wider, with a default width of
47 columns. Dragging keeps it at least 42 columns wide and still leaves the
conversation 72 columns. It has four single-row companion tabs: **Turns**, **Plan**, **Git**,
and **Quota** (DSH mode exposes only **Turns**). It uses a borderless surface
with a single left edge line, aligns its header and three-action footer
(`Select`, `Open`, `Back`) with the main pane, and shifts secondary shortcuts
into the main bottom bar while active. Keyboard focus changes only on explicit
click or key chords (`F6`, `Ctrl+\`, `Esc`): hovering and wheel
scrolling never steal focus, while the active side is visibly distinguished by
a lit composer border vs. lit left divider, bold accented active tab underline,
and highlighted selection rail. The conversation scrollbar and timeline stay at
the right edge of the left pane; hovering or dragging the resize handle thickens
the divider line and switches OSC 22 terminals to a horizontal resize pointer
(drag to resize, double-click to reset). **Turns** stays synced as older
conversation pages load on scrollback, while clicking the sticky question bar
scrolls to the start of that prompt without expanding folded work items. **Git**
opens directly on the current project repository's active branch changes with
the branch name in the header (`b` switches branches, `h` opens history, `r`
refreshes, `R` switches sub-repositories, `w` opens worktrees). **Quota**
mirrors the desktop rail allowance popover with model route, shortest-first
remaining progress bars, reset countdowns in local time, and `r` to refresh.
Pressing **Enter** on a Git file diff or Plan entry in the docked inspector
opens the full-screen viewer with syntax highlighting and returns to the list on
**Esc**. Below 120 columns (or when **Wide-screen side pane** is off in
`/settings`), the four companion tabs open as a centered dialog while preserving
tab and selection.

Standalone tools — **Next-turn queue**, **Operations**, **Rewind**, and
**Subagents** — open as dedicated centered modals from the Command Palette
(`Ctrl+P`) so heavy tables, editors, and destructive confirmations get full
width without crowding the narrow side inspector. In **Subagents**, Enter opens
details, Alt+V opens the scrollable viewer, `c` copies the summary, error, or
detail text, and `d` / Ctrl+D stops a running child after confirmation while
the parent turn continues. Reopened chats can show saved status, times, and
token counts; task and output text are available for runs observed by the
current process.

Pasting multi-paragraph text into the Message composer preserves the paragraph
structure. Terminal bracketed paste and the explicit `Ctrl+V` text path both
normalize line breaks the terminal delivers as `CR` or `CRLF` (plus Unicode
line/paragraph separators) to ordinary line breaks, so pasted paragraphs and
blank lines stay separate rows in the draft and in the submitted message. A
paste never submits: embedded newlines edit the draft only — press `Enter`
yourself to send. Longer pastes (at least 8 lines or 600 characters) collapse
into an inline chip such as `[Pasted: 19 lines]`. A paste that is under 8 lines
but at least 600 characters shows its size instead, such as `[Pasted: 12 KB]`.
With the cursor on the chip or just after it, a preview sits above the composer
and shows the first lines, the last lines, and how many lines are hidden. The
bottom border says how to expand it: on the chip, press Enter or double-click;
just after the chip, paste the same text again or double-click. `Alt+X` also
expands the chip under the cursor.
Chips delete atomically, support undo/redo, and expand to the original full
text on submission or copy. Selecting part of a folded chip copies or cuts the whole
paste. Typing inside its label inserts text after the chip. Browsing input
history and returning to the draft restores its folded pastes.

Long user messages show their first and last few lines in the conversation,
including when reopening an older session. Click **View full text** to read
the complete message in a scrollable viewer, then press `c` to copy it.
Conversation search also covers folded text.

Typing `@` followed by a path fragment (without a space) opens an inline fuzzy
file picker backed by the project file browser, supporting subsequence matches,
frecency ranking for recently chosen files, and preserved `#L` line suffixes.
`Tab` or `Enter` replaces only the active `@` token; email addresses and the
leading `@ <image>` attachment alias are left untouched. Run `/editor` to
pause the TUI, edit the current expanded draft in `$VISUAL` / `$EDITOR`
through a private temporary file, and return the saved text as an undoable
composer edit.

When a run ends, the transcript explains the stop in place: `completed`,
`cancelled`, or — for a failed run — `error: <reason>` with the host's real
failure detail (bounded to one line; when an older host sends no reason, an
explicit no-reason marker is shown instead). The same text survives session
switches, reconnection, and journal replay on every client, so a failure can
still be diagnosed after the transient status line expires. Credential-shaped
values inside failure text (`Bearer …` tokens, `sk-…` keys, `api_key=…`
assignments) are masked as `[REDACTED]` on every surface before display —
status codes, URLs, and messages stay diagnosable.

Regular tool permission prompts and `ask_user` questions dock inline at the
bottom in place of the composer rather than dimming the transcript, so you can
scroll the conversation with the mouse wheel while deciding. Concurrent
permission requests queue in FIFO order instead of preempting the active review.
Press `Ctrl+F` to switch an inline dock to centered fullscreen review (and back),
or `r` in native CLAT/Host permission prompts to attach an optional denial
reason for the model; `plan_review` stays a centered modal, and long permission
payloads keep their scroll-to-unlock and resize-reset safeguards. While a
permission dialog is open, `Esc` denies that tool call instead of cancelling
the run. In a question, use PageUp or PageDown to read the prompt. If the selected answer
is off screen, the first Enter brings it back into view and the next Enter confirms it.
Hold `Shift` while dragging if you want the terminal's own selection
behavior instead of CLAT's mouse handling.

Typing `/` opens commands and a separate Skills section from the current host's
read-only catalog. The selected entry has a leading arrow and a full-width
highlight. Each entry uses one row, with arguments beside the command and the
description aligned to the right. Long text is shortened with an ellipsis.
Narrow the name or description, use ↑/↓, and select with
Tab/Enter. Tab always fills editable input; Enter fills an incomplete choice
without executing it. If the input already exactly matches the selected
available command or its alias (for example `/quit` or `/exit`), Enter submits
that input directly. Skill selection only fills input. Press Enter after
editing to submit, or Esc to dismiss. A trailing space
also dismisses discovery, so `/help ` followed by Enter directly runs `/help`.
Skill rows show their source and `requires-execution` constraint; unavailable
rows explain why. Pasted paths and input-history recall do not open discovery.

In the CLAT TUI, type `@` to browse files in the current project. Type a few
characters immediately after it, such as `@README`, to narrow the list. Use
↑/↓ and then Tab or Enter to insert the relative path into the draft. Press
Enter after adding your question to send the message. A complete project-relative
path can also be typed directly, such as `@src/main.rs`.

In `clat dsh`, `/` stays ordinary input and does not open a candidate panel:
structured discovery is not exposed by that host. Use `/help` for the existing
DSH-mode command list, or type a complete command and press Enter.

In conversation find, Enter/Shift+Enter visits the next/previous match, Alt+L
loads one earlier page without jumping to the top, and Esc closes find without
changing the composer. In `clat dsh`, an earlier page that fails to load leaves
the current window available. Press Alt+L again to retry from that window.
The panel distinguishes the loaded window from all-loaded history, excludes
Think/tool output, and preserves the selected message across prefix loading
and new tokens. Raw Markdown matches that are not visible in rendered text
anchor the message body and appear in the source preview. `/resume` supports
title/ID filtering: press `/`, type or paste a filter, Enter to browse results,
and Esc to clear the filter before closing the picker. Empty results are explicit.

### Slash commands

The core command table is ordered by task flow (conversation → context →
model → safety → extensions → experiments → meta):

| Command | Purpose |
|---|---|
| `/new`, `/clear` | start a fresh, lazily materialized conversation |
| `/resume` | switch to a prior conversation in this project |
| `/share-session [N]` | attach all turns or the most recent N turns from another conversation in this project |
| `/update` | shown only in a selected legacy local session: retain the original generation, upgrade supported older formats to the current writable format (V4); disappears after success. A current V4 session with unsupported developer context or preset is read-only and cannot use `/update` |
| `/rename` | replace the current conversation title |
| `/task ...` | inspect, checkpoint, verify and explicitly resume one durable task |
| `/history ...` | search committed session history (see [History timeline](history.md)) |
| `/jobs ...` | list Host-owned background jobs, read output, stop or retry them (see [Background jobs](jobs.md)) |
| `/schedule ...` | review and control explicitly authorized schedules (see [Scheduled work](schedules.md)) |
| `/compact` | summarize older context in the background; original history remains on disk |
| `/prompt` | inspect [system prompts](#system-prompts), toggle sections or restore inheritance |
| `/context` | inspect a one-shot estimated model-context breakdown |
| `/model` | choose a provider preset or manage named custom profiles |
| `/perm`, `/permission [preset]` | show the permission list, or switch to `read-only`, `workspace-write`, or `danger-full-access` |
| `/plan [off\|message]` | enter Plan Mode. `/plan off` leaves it. Any other text is the next request, not a mode name |
| `/ui-consents` | check Host access and list or revoke app consent. Use `request-accessibility` to request macOS access. Registered on macOS and Windows only; Linux does not show it |
| `/mcp` | inspect MCP/WASM connection state, tools, and isolated failures |
| `/skill`, `/skills` | list cataloged skills, or arm one for your next message |
| `/plugin` | inspect built-in plugins, manage installed packages and browse the signed market in the host TUI; open Extensions in the PWA |
| `/capabilities [JSON]` | query registered capabilities with optional JSON filters or a detail id; nothing executes |
| `/web` | show or configure page retrieval and search (see [Pages and search](web.md)) |
| `/local-memory`, `/memory ...` | open a read-only memory dialog; add/edit/delete confirms in the status bar |
| `/goal ...` | open the current goal dialog, or explicitly control a goal |
| `/sub`, `/subagents on|off` | inspect or change read-only delegation for the current session |
| `/vision-probe` | run the one-shot vision probe against the current custom model |
| `/help` | open the command and key reference |
| `/quit`, `/exit` | close CLAT cleanly |

Renamed primaries keep their old inputs working: `/memory` and `/subagents`
still dispatch unchanged.

Terminal-local commands are not part of this host catalog: `/language` (see
[Interface languages](localization.md)), `/copy` (copy the latest assistant
reply, or `/copy code` for its last fenced code block, via OSC 52 and the
background system clipboard), `/theme` (preview and save a terminal theme),
`/compact-ui` (toggle compact layout), `/editor` (open the current draft in `$VISUAL`
/ `$EDITOR`), `/acp` (see [ACP](acp.md)) and `/suggest` act
inside the TUI itself, like `/share-session` above.

In `/theme`, use ↑ and ↓ to preview the whole screen, Enter to save or Esc to
restore the original appearance. Choose Auto to follow system appearance,
CLAT Night or CLAT Day for dark or light terminals, or Terminal to retain the
terminal's own background. Tokyo Night, Rosé Pine and Oscura require truecolor.
You can also select a theme directly, for example `/theme tokyo-night`. The
terminal saves theme and compact-layout choices alongside your language in
`~/.clat/ui/terminal.json`. A frame of 20 rows or fewer also uses the compact
layout for that frame only; the saved preference stays unchanged, and a frame
that has not been measured does not force compact. `CLAT_TUI_THEME` overrides the saved startup choice.
With `NO_COLOR` set, emphasis uses text attributes. Auto also uses a bounded
OSC 11 background probe and the terminal's `COLORFGBG` when available.

While the TUI is open it reports session status to the terminal. A running
turn, compact, or a DSH connection that is not up yet is `working`. A
permission prompt, a question, a plan review, or the project trust prompt is
`waiting`. The prompt with nothing in flight is `idle`. iTerm2 shows that on
the tab subtitle and colored dot through OSC 21337, so its Session Status
tool and Cockpit can sort sessions with their default priority. The same
state is also sent as OSC 7501 for terminals that understand program status.
The three status words stay in English; the optional detail line follows the
interface language. The report is cleared when the TUI exits. Inside tmux or
screen, only OSC 7501 is sent.

The tab and window title follow the session through OSC 0. iTerm2 uses that
icon title as the session name, which is the tab label above the status
subtitle. While a turn is in a phase, the title leads with the same spinner
and phase label as the status line, in the interface language, for example
`⠋ Thinking… - <session>`. Compaction uses the same spinner with its own
label. With nothing in flight, the title is the session title, or the project
folder name when the session has none. The title is cleared when the TUI exits.

The composer shows the session title and model or mode badges in its border.
During a turn, click the stop control above the composer to invoke Esc. When
the viewport starts partway through a turn, its question can stay pinned as a
three-row block, including at the bottom of the conversation. It gives way as
the next question approaches the top. The right side shows the time the
question was sent while the turn is running and the turn duration once it
settles, such as `2h 3m 8s`.
When the view is not at the latest row, a centered ▼ in the gap above the
composer marks content below; click it to jump to the tail. Block buttons stay
below that pinned block, so they do not take its clicks. Click the pinned
question or a timeline tick on the scrollbar to jump to the start of a turn.
Hovering the pinned question uses the same pointer as a link.
Ctrl+P includes actions for themes, compact layout and the timeline.

Long drafts beyond 14 visible lines scroll inside the composer viewport while
keeping the cursor and mouse selection aligned. `ask_user` custom answers use
the same line/word/undo editing keys and bracketed paste, and start editing
automatically when you type while the custom row is selected. Transcript tool
cards show localized action labels as their primary title and retain the raw
technical identifier in expanded, failed, or denied details. When tool cards
are collapsed, two or more consecutive settled read-only exploration calls
(file reads, search, directory listings, read-only Git) automatically fold into
a single `Exploration` summary row while pending, failed, denied, or
human-interaction cards stay visible; click any group or card (or press
`Alt+O`) to expand or collapse it in place without jumping the viewport.
Streaming assistant Markdown withholds incomplete trailing block prefixes and
heals unclosed inline markers on the active tail line to prevent flicker, then
renders exact standard Markdown once settled. An `edit_file` permission review
shows both complete arguments: the full old text, then the full new text, each
with syntax colors and a line-number gutter. Settled edit cards and the
read-only Git detail view (`F6`) render colored unified diffs with aligned
line-number gutters. TUI frames use DEC 2026 synchronized output to
reduce flicker on supporting terminals.

`/vision-probe` (VP-1) is the only capability probe CLAT runs, and it never
runs on its own: built-in presets carry officially-declared capabilities that
are hardcoded (no probing), so the command applies to custom model
configurations only. It is deliberately not listed in the in-app `/help`
(internal one-shot tool); this manual is its documentation. It generates a
small image containing a random four-digit
code, sends it with the current endpoint, model, and key, and grades the
answer. A pass writes the vision capability override into that custom
configuration (persisted; the fail-closed default is unchanged for everything
else) and appends a JSON evidence line to `vision-probe-log.jsonl` under the
storage root. A 4xx rejection and a 200 answer that cannot read the code are
reported separately; network, authentication, and server failures are
inconclusive — rerun the probe. `clat exec --command /vision-probe` joins the
probe and prints the verdict; serve clients receive it as a `vision_probe`
notice event.

These image-draft commands are TUI-local (they edit the terminal composer
without touching a session or model) and appear in the TUI help under
"Composer" (the `Ctrl+V` chord is listed under "Keys"):

| Command | Purpose |
|---|---|
| `/attach PATH...` | add project-relative or absolute image paths; quotes group paths with spaces |
| `@ PATH...` | keyboard-short alias for `/attach` (the required space avoids consuming `@mentions`) |
| `/pi, /paste-image` | explicitly read one image from the system clipboard on a bounded worker |
| `Ctrl+V` | paste a clipboard image through `/pi`, or insert clipboard text |
| `/image remove ID` | remove a stable `[Image #ID]` from the current draft |
| `/image move ID POSITION` | move that stable image to a one-based position |
| `/ac, /attach-clear` | clear the current structured image draft |

Image input requires `builtin.draft_images`. If it is disabled in
`builtin-plugins.json`, restart applies the change across all frontends, direct
attachments, queued messages, steering, WeChat and `/vision-probe`. A message
containing images is rejected as a whole and its text draft is kept. Historical
images and attachment downloads still work; the Agent's native `view_image` is
controlled by its separate plugin. Ordinary text and text paste remain available. Re-enabling creates fresh upload
and clipboard authority.

The editor, Git and independent terminals require `builtin.development`.
Disabling it closes those entry points while preserving their files, ordinary
conversation, session resources and native tool-operation history. Re-enable and
restart to use the existing recovery flow; CLAT does not automatically reopen
terminal processes or replay pending edits/Git operations.

The retired `/attachments` spelling (formerly `/attachments clear`) answers
with a one-line migration hint pointing at `/ac` instead of dispatching or
being sent as a message.

The core command catalog is shared with `clat exec --command`. Commands that
require an interactive picker, such as `/model`, `/resume`, and `/perm`,
report a usage error in headless mode instead of inventing a selection.
`/licenses` opens the complete open-source notices for components linked
into CLAT. `clat licenses` prints the same text. About & updates lists the
principal components; choosing a name opens that license text.

### Manage plugins inside the TUI

Run `/plugin` in the default host-attached TUI. The views use the shared
yellow dialog border, muted navigation hints and content-driven height. The window uses the same host
control plane as the PWA and shows installed versions, enabled state, runtime,
publisher and package health. Tab cycles through installed packages, built-in
plugins and the signed market. The built-in view shows localized responsibilities,
the bundled version and how many projects have mounted the plugin. It is read-only;
the PWA/Desktop detail view also exposes per-project service dependencies and
owned tools/commands under technical details. Refresh rereads actual mounts and
the immutable startup plan, including disabled candidates. For static built-in
configuration, stop CLAT, edit the storage-root `builtin-plugins.json`, and
restart; see [static composition](plugins.md#static-composition-and-absence-contracts).
Only entries whose project instance has `configurable: true` can currently be
disabled. A restart applies the plan; this view does not hot-unplug services.
Goal, Task, Jobs and Scheduler are independently configurable, alongside Skills,
Memory, Subagent, MCP and Plan Mode. Disabling execution plugins preserves
historical work and safety restrictions. Old Task unresolved operations still
block execution; Task continuation, edits, recovery checks and acceptance require
re-enabling it. Goal history shows inactive and requires an explicit start after
re-enable. Plan approval-only can work without Goal; approve-and-execute cannot.
The Tasks page loads available Jobs and schedules independently. Ordinary command
processes remain under Current Tasks, including when persistent Task and Jobs
are disabled. See the [absence contracts](plugins.md#static-composition-and-absence-contracts).
Arrows select, `/` edits the search filter, Enter finishes search,
R refreshes, and V switches market manifest generation v1/v2. Browse and search
use the host's verified index; a usable signed cache remains available offline.
An unavailable or expired index reports an error while local management remains
available.

Enter or I installs the selected market package. In the installed list, E enables,
U updates, C configures, B rolls back, D disables and X uninstalls. Installation,
update, enable, configure and rollback first open a verified permission review.
Read all pages with arrows/PgDown, press Space to explicitly approve, then Enter
to activate. Resizing resets review progress and consent. Disable and uninstall
require Y confirmation. Active runs or compaction can block a change; finish them
and refresh rather than retrying blindly.

During install, update or configure review, C opens a masked JSON editor. Paste
an object keyed by package ID, for example `{"dev.example.plugin":{"key":"..."}}`.
All entered values stay hidden. Enter keeps the draft, Shift+Enter adds a newline
on supporting terminals, Ctrl+U clears it, and Esc discards it. A blank update
retains existing configuration; Configure requires the package's complete object
(use `{"dev.example.plugin":{}}` to clear its fields). Existing values are never
read back. Drafts do not enter conversation input history and are cleared on
submission, cancellation, expiry, disconnection or closing the window.

Esc cancels review or confirmation and returns to the installed list; Esc in a
list closes the window. Reviews expire after 15 minutes. Late responses are
cancelled rather than attached to a reopened window. A lost activation reply is
not retried automatically: refresh the authoritative installed list and prepare
again if needed. Changes apply to all projects mounted in the host without a
restart. Runtime warnings direct you to `/mcp` for connection diagnostics.
Standalone shows a notice to use default `clat` or `clat attach` for shared
plugin management. DSH-attached terminals retain the DSH host command surface;
use the default CLAT host TUI to manage CLAT packages.

### Plan Mode, skills, LSP, and context inspection

`/plan` enters durable Plan Mode. `/plan off` leaves it, including when it is
already inactive. Any other text, including `on`, is the next request under
plan guidance, not a mode switch. Switching is refused while a run or compaction
is active.
When Plan Mode is active, the next run receives a planning policy and a
filtered tool catalog: only `Pure`/`Read` tools plus `exit_plan_mode` remain
model-callable. The same frozen policy guards the model schema, durable
`request/header`, direct dispatch, permission construction, and plugin-host
tool calls. `exit_plan_mode` first saves a versioned session-local Markdown
plan and then requests review. Legacy approval saves the approved plan and
ends that run; implementation tools return on the next user run. In Web/Desktop,
the explicit **Approve and execute** workflow instead starts a separate goal run
after the planning worker has completely settled. `/plan
off` leaves the mode at an idle boundary. Plan Mode is an agent authority guard,
not an operating-system sandbox.

The model can suggest a workflow through `request_plan_mode` or `propose_goal`
when the corresponding plugin is enabled. Both show a confirmation question
with selectable answers and a custom feedback field. Only the explicit confirm
choice accepts the proposal; typing feedback does not authorize it. Confirmation
ends the current run before later tools execute. After successful cleanup, CLAT
enters read-only Plan Mode or creates an **unarmed** Goal with existing default
limits and human acceptance. Entering Plan does not approve implementation;
creating a Goal does not start it. Use the existing Goal controls to start it.
Requests cannot replace unfinished Goals/Tasks, escape existing Plan restrictions,
or switch the foreground workflow from a non-current automatic target.

In Plan Mode the model is guided to investigate the project first, then use
`ask_user` for unresolved preferences, scope and important choices that only you
can decide. TUI shows a question dialog; Web/Desktop show inline question cards.
Options and custom text answers return to the model as tool history so it can
revise the plan. Clarification is separate from the final plan approval; clear
requirements do not require an artificial questionnaire. Disabling native
interaction removes `ask_user` and its guidance. Headless requests cannot confirm
a proposed workflow without an interactive client.

These capabilities can be independently disabled in the startup
`builtin-plugins.json` configuration; see [static composition](plugins.md#static-composition-and-absence-contracts).
Disabled plugins contribute no tools or commands; controls explain
unavailability. With Plan disabled, an old planning conversation stays read-only
under every permission mode, including Full Access. Historical plans remain
viewable without creating plan files. Re-enable Plan and restart to edit, approve,
execute a new plan handoff or leave planning mode. Ordinary new conversations,
Goal operations outside active planning mode, and automatic targets keep working.
Already approved plan text remains durable guidance. The TUI marks retained
planning restrictions as **Plan (read only)**.

The TUI composer title shows **Plan** in theme amber before the permission
label. An armed goal shows **Goal** in theme green in the same location;
paused or otherwise disarmed goals have no marker. These markers reflect core
state and are absent in the DSH frontend. Full Access keeps its existing warning
accent.

Active Plan Mode and an armed Goal are mutually exclusive. Creating a disarmed
goal is allowed during Plan Mode. Entering Plan Mode requires disarming an
armed goal, for example with `/goal pause`. Neither operation silently switches
the other mode. An **approved** plan can coexist with a Goal. The Goal strip's
start action confirms that the approved plan will be injected into the goal
round. `/goal resume` restores the active phase and does not arm continuation.

Skills are instruction bundles discovered one directory deep from three layers:

```text
<project>/.clat/skills/<name>/SKILL.md   # highest priority
~/.clat/skills/<name>/SKILL.md           # user layer
compiled-in skills                        # fallback
```

Each run freezes one deterministic catalog. The model sees lightweight skill
metadata and can use `skill(name, resource?)` to load the selected instructions
or an explicitly referenced file under `references/`, `scripts/`, or `assets/`.
Loading never executes code. A skill marked `requires-execution: true` is exposed
only where CLAT has graduated `sandbox="required"` enforcement; any script still
runs only through the ordinary Execute tools, approvals, ProcessService, and
sandbox policy.

The Desktop/Web work log gives actual `skill` tool calls a dedicated wand
icon and labels them with the loaded skill name when supplied. MCP tool calls
use the connected-node icon and an MCP label, while ACP operations use a
delegation icon and ACP label. The ACP delegation rail carries the same icon.
These indicators reflect real calls, not merely available skills, servers,
or agents. An explicit `/skill <name>` invocation instead injects instructions
at the next run boundary; it is not a tool call and does not generate a
fictional tool-card event.

`/skill` (alias `/skills`) uses the same catalog.

In the CLAT TUI, PWA and Desktop, typing `/skill` opens the current project's
skill choices. Type a space and part of the name or description to narrow the
list. Selecting a skill fills `/skill <name>`; send that command, then enter
the message that should use the skill.

- `/skill` lists every cataloged skill with its source layer
  (bundled/user/project) and `requires-execution` marking, plus discovery
  diagnostics. The TUI shows it as a dialog; `clat exec --command /skill`
  prints the same facts as text.
- `/skill <name>` arms that skill for your next message: the next run's
  system instructions carry the skill body verbatim, witnessed by
  `request/header.invokedSkill`, and the arm is consumed by exactly that one
  run. Session switching and `/new` clear an armed skill; restart does not
  restore it. This is prompt-side guidance only — it grants no new
  authority, and `requires-execution` skills still run their scripts solely
  through the ordinary sandboxed Execute path.
- An unknown name fails with the catalog's candidate list.

Skills can also be created, edited or deleted without touching their files:
**Settings → Skills** in PWA/Desktop switches **User** and **Current project**
with the same control as System prompts. **Project Settings** links to the project view. The authenticated Host
validates and atomically saves `SKILL.md`; each new run reads its catalog afresh.
This form manages the instruction text only. Skills with sibling
`references/`, `scripts/` or `assets/` resources are not deleted by this form;
copying/importing complete bundles is not yet part of the editor. Existing
bundled skills are not overwritten; a user/project layer may shadow them.

Host-attached TUI users can manage Skills through the Host:

```text
/skill manage list
/skill manage save user review-demo {"description":"Review carefully","body":"Audit code and tests."}
/skill manage delete user review-demo
```

`/skill` and `/skill <name>` keep their existing list/one-run-invocation
semantics. The management commands are not supported in `clat standalone`
without a shared Host.

Five skills ship compiled-in: `code-review`, `bug-diagnosis`,
`change-verification`, `docs-sync`, and `grill-me` (interrogate a plan before
implementation begins). User and project layers can override any of them by
name.

Optional read-only language intelligence is configured only by the user-level
`~/.clat/lsp.json`, for example:

```json
{
  "version": 1,
  "servers": {
    "rust": {
      "command": "rust-analyzer",
      "args": [],
      "extensions": { ".rs": "rust" }
    }
  }
}
```

The `lsp` tool supports `definition`, `references`, `implementation`, and
`hover`. It is `ExternalRead`, disappears from Plan Mode, and starts configured
servers only on demand through CLAT's managed stdio path with
`sandbox="required"` and `network=false`. Project files cannot choose the
server executable. Platforms without the required sandbox fail before spawn.

The separate, default-enabled **Rust development support** built-in uses Cargo
to synchronize `Cargo.lock` offline after a project `Cargo.toml` edit, including
Agent edits and saves in the project editor. It does not run checks/tests or
install missing dependencies. It currently requires macOS's enforced filesystem
and network sandbox; unavailable tooling or enforcement reports a synchronization
failure while preserving the file save. Disable `builtin.rust_support` in the
built-in extension configuration and restart the Host to opt out. See
[Rust development support](plugins.md#rust-development-support) for boundaries.
Cargo discovery uses the Host's PATH first, followed by the configured
`CARGO_HOME/bin` and the user's `.cargo/bin` when available.

### System prompts

In Web or Desktop, open **Settings → Capabilities → System prompts**.
The page starts in **Current project**. Switch to **User defaults** for changes
shared across projects. Totals and active labels always reflect the current
project after overrides. Use **Restore inheritance** on a row to follow future
user changes again. Resetting a scope clears its disabled list or overrides
and keeps custom snippets and their own switches.

Expand a row to inspect its original text and sources. Add, edit or delete
a snippet in the scope that owns it. A project can also switch a user snippet
on or off. Deleting a user snippet clears its overrides everywhere. Save before
leaving the page or changing scopes. Navigation and reconnection clear the
editor. If another client changes the settings before you save, CLAT reloads
the latest revision and keeps your title, text and enabled switch. Save again
to apply your draft or cancel to see the other client's changes.
Keep secrets out of snippets. Enabled text goes to the selected model and
can remain in session journals even after you delete the snippet.

Run `/prompt` in the chat composer or terminal to see IDs, states and estimated
costs. The command works in both standalone and Host-attached terminals.
The chat composer displays the results of inspections and edits in the
conversation. Enable and disable default to the current project. The following
sequence disables reply-link guidance by default, enables it in this project,
then removes that exception.

```text
/prompt disable builtin.reply_links:clat:reply-links --user
/prompt enable builtin.reply_links:clat:reply-links --project
/prompt reset builtin.reply_links:clat:reply-links
```

Saves apply to the next run and the next inspection. A run already in progress
keeps its choices. Switching off `builtin.project_instructions` skips automatic
project and nested instruction injection. Switching off checklist guidance
leaves the checklist tool available. Tool access still follows session permissions
in the composer or `/permission`. A disabled component must first be enabled in
**Extensions → Built-in components**, followed by a Host restart.

The chart covers prompt text and runtime context. Tool schemas appear separately.
Savings compare this project with every available section enabled. The estimate
includes active workflow rules and live checklist data. Memory retrieval depends
on the next message, so inspection shows its budget and assumes no retrieval.

### Context estimates

`/context` takes one read-only snapshot of the next model-facing context and
reports conservative estimates for base prompt, project instructions, other runtime context, plan
policy, skill catalog, an armed `/skill` invocation (zero when none is armed),
task and goal policies, tool schemas, history/compaction view, output reserve,
and total, plus skill discovery diagnostics. For multimodal history it also
reports the image count, normalized image bytes, visual-token estimate, and the
explicit safety factor. Typed tool-result images are counted in provider
projection order, not only images attached to user messages. Visual tokens are
a conservative local estimate included in the history total, not a claim about
exact provider billing. The numbers come from the same estimator used by
model-request budgeting and compaction; the command does not call a model,
write a session event, or start a live monitor.

CLAT publishes complete schemas for all tools currently allowed by the frozen
Run policy. It does not require discovering or promoting a hidden tool before
calling it. To reduce cold-start cost, CLAT keeps commonly used schemas first
and concise project instructions in the prompt; applicable extended project
rules remain available as normal project files. During a Run, recurring shell
inspections, including multi-line scripts, can prompt the model to review the
evidence it has already collected. Exact repeats can stop the Run after two
corrections. A command requires the same invocation and complete observed result
to count as an exact repeat. Ongoing wait and poll operations are exempt from
the static-evidence rule.

### Operate a desktop application

For a trusted project on macOS, you can ask CLAT to inspect an open
application and carry out supported Accessibility actions. Grant the CLAT
process Accessibility access in System Settings when macOS reports that
access is missing. A simple first task is to ask CLAT to list the buttons
in an open Finder window. For a task that operates a control, CLAT presents
the application consent and any individual action approval it needs.

`ui_apps` lists running applications and their Accessibility availability.
`ui_tree` reads an app, a zero-based window index, or a subtree from a
previous snapshot. It returns at most 100 nodes per page and a continuation
cursor when more nodes are available. For a quick overview, pass
`max_depth: 1` with the app PID to see windows and the menu bar without
walking their contents. Then read the relevant window or subtree. Set
`page_size` from 1 to 100 for each page and `max_nodes` from 1 to 8192 for
the entire snapshot. Continue with the same `snapshot_id` and the returned
`next_cursor`. The depth, node and value settings carry over. The
`limits_reached` array reports which traversal limits prevented further
reading. Narrow the subtree if you need to inspect a truncated branch. The run keeps its eight most recent snapshots. Secure values
stay masked, and other values require explicit
application consent. If macOS cannot list a control's actions or read its
description, CLAT can still show the control and the surrounding tree. It
advertises no actions for that control until it can verify the action list
and label.

`ui_wait` can wait for an element to appear, disappear, gain focus or match a
value for up to 10 seconds after consent. `ui_act` uses a snapshot and node
index to dispatch an advertised action such as press, confirm, cancel, pick,
show menu, raise or activate. `activate` brings the window's application to
the front. Set `activate_app` to true to activate that application in the
same call before another action. `raise` does not activate the application.
A background dispatch can succeed without taking effect; the result then
includes a warning. `ui_apps`, `ui_tree`, `ui_wait` and `ui_act` are included
in every model request. A run also stops when any tool returns the same result
41 times in a row for the same arguments. `query_capabilities` and
`describe_capability` stop after the same arguments 3 times in a row. A tool
also stops after 12 changed arguments in a row return nothing new. If macOS
cannot provide the control's value for repeat detection, CLAT compares its
other observable state. CLAT reads the
interface again to verify the result.
Screenshots, coordinate input, typing and clipboard operations are outside
the current tool set.

In Web, PWA and Desktop, **Settings → Computer Use** shows the connected
Host’s Accessibility status. **Request macOS access** starts the system
request on the Host Mac. **Refresh status** rechecks the running Host.
After you request access from Desktop, **Refresh status** can also restart
the matching packaged Host if it still reports missing access. It returns
to Computer Use in the current project. If the Host has active work or
the window has unsaved input, finish that work before refreshing again.
When testing a build with
a different signing identity, macOS can reject an existing Accessibility
entry for the same bundle ID. Use the signed release for acceptance, or
remove the old CLAT entry and authorize the installed test build separately.
You can also revoke individual app consent decisions.
On Windows, open the application in the unlocked desktop running CLAT Host.
`ui_apps` lists running apps with visible windows. `ui_tree` with a PID lists
the app and its windows. Pass a window's `snapshot_id` and `element_index`
to `ui_tree` or `ui_wait` to target it. If the window closes or changes
identity, obtain a fresh snapshot before continuing. An absence check on
a truncated tree returns an error. Windows supports the advertised
`press`, `pick`, `show_menu` and `activate` actions. `press`, `pick` and
`show_menu` require the corresponding UI Automation patterns. `activate`
asks Windows to bring that window to the front and reports a refusal
instead of claiming success. In **Settings → Computer Use**,
**Refresh status** checks the Windows Host desktop directly.

See [desktop application interface permissions](permissions.md#macos-application-interface-permissions)
for the approval rules and `/ui-consents` syntax.

### Memory, goals, and read-only subagents

Memory is explicit local knowledge, not an automatic transcript extractor.
Only the user-facing command/Application control plane can write it
(`/local-memory` is the primary name; `/memory` still dispatches):

```text
/local-memory list [all|project|user]
/local-memory show <id>
/local-memory add <project|user> <content> [--source file:path]
/local-memory edit <id> <revision> <content>
/local-memory delete <id> <revision>
```

`/local-memory` (or `list`) and `show <id>` open a read-only, scrollable TUI dialog.
Lists show up to 64 entries with 1 KiB UTF-8 content previews and explicit
omission markers; `show <id>` displays the full record. `/goal` (or `show`) and
`/sub` (or `status`) use the same dialog family. Use arrow keys or PgUp/PgDn to
scroll and Esc to close. Operation confirmations use the five-second status
flash. With `clat exec --command`, these content queries print to stdout;
the PWA presents them as multiline text notices.

Project records are visible only in the matching canonical project. User
records are global to this CLAT storage root. Updates and deletes require the
displayed revision, so a stale editor cannot overwrite a concurrent change.
The model receives only bounded run-start injection and the read-only
`memory_search` tool. CLAT never turns model output into memory automatically.
`/context` reports the actual injected byte count (zero when no future prompt is
known) and the fixed 8 KiB injection budget.

Each session may have one current goal. After completing it, you can create
another goal in the same session:

```text
/goal
/goal <objective>
/goal edit <objective>
/goal pause | resume | clear
/fork
```

`/goal` shows the current goal. `/goal <objective>` creates a disarmed goal and
does not start a turn. If an unfinished goal already exists, this is refused:
use `/goal edit` or `/goal clear`. `/goal edit` changes the objective of an
unfinished goal and keeps its identity, phase, and whether it is armed. Editing
a completed goal creates a new disarmed goal. `/goal resume` restores an
unfinished goal to the active phase and does not start a turn. `/fork` copies the
completed turns of the current session into a new session in the same workspace
and leaves the source session unchanged. It is not a git worktree fork.
Web/Desktop also provide typed **Approve and execute** and composer Goal controls. Restart,
session switch, an ordinary user prompt, cancellation, or a terminal goal state
removes that process-local authority. Goal state itself is durable and uses
revision/CAS transitions. Goal execution has no local cumulative token,
round, elapsed-time or failure-count limit. The Goal token-limit input has been
removed. Stored limits in older goals are historical metadata and do not
prevent continuation. Goal execution also bypasses a model profile's aggregate
run-token cap. Token, elapsed-time, round and failure counters remain visible
for accounting. A manual stop records usage without counting a failed round.
In Web/Desktop, save an ordered backup-model queue under **Settings →
Capabilities → Smart assistance → Model handoff**. Two independent switches
control when CLAT uses that queue: **Use for Goal quota handoff** (enabled by
default for existing configurations) and **Use for automatic failover** (opt-in,
disabled by default). When automatic failover is enabled, the picker includes
all configured constructible models—including routes without a quota source—and
marks those routes accordingly. Goal quota handoff continues to require a
connected allowance source for each candidate. Set the percentage threshold
(default 10%) and optionally add a note.

When **Use for automatic failover** is enabled and at least one compatible
backup exists, CLAT uses a fast-failover retry policy (initial attempt plus one
quick retry, skipping waits on `QuotaExhausted` or `RateLimited` hints of 15s or
longer). On `Transport`, `Server` (5xx), `RateLimited` (429), or
`QuotaExhausted` failures occurring **before any stream output is emitted** and
while not cancelled, CLAT switches to the next compatible, non-open candidate
without duplicating the user message or changing your saved primary model.
Candidates that cannot accept image history or fit the request inside their
configured context budget are skipped, and a switch to a text-only tool-result
model strips `view_image` from that request. Each failover emits an ignorable
`clat/model-failover` audit event and writes a `request/header` (`reason:
"change"`) so replay and route-level telemetry attribute usage to the active
model. A process-local three-state circuit breaker (`Closed` / `Open` /
`HalfOpen`, keyed only by normalized route metadata and credential hash) skips
routes after consecutive failover errors (60s base cooldown with exponential
backoff up to 300s) and probes again via a single half-open attempt once cooled
down; if every compatible route is open, CLAT tries the one with the shortest
remaining cooldown.

In **Plans and goals**, use the handoff
button beside the Goal to apply a copy of the saved configuration. Each authorized
candidate can receive the existing conversation context. Pause the Goal to apply
an updated configuration or turn off handoff for that Goal. The handoff button
can open during execution and offers a pause action. The timer above the
composer shows cumulative Goal execution time and stops when the Goal pauses.
The goal row in Plans and goals shows whether handoff is enabled. When enabled,
the composer also shows a shortcut beside the timer to open handoff controls.
The Smart assistance page shows the saved queue and percentage threshold.

CLAT checks the same allowance sources used by the sidebar, including linked
Qwen, Bailian and Tencent consoles. For percentage-based plans it tells the
running model when any reported window reaches the threshold, with the provider's
reset time when available. DeepSeek supplies monetary balances, so a positive
balance is eligible and a depleted balance triggers a warning.
The model can finish its current step and call `update_goal` with the handoff
operation and an optional progress note. CLAT also hands off on a structured
provider quota exhaustion error or a rate limit confirmed by a fresh zero
allowance sample. Other provider errors end the current attempt.

CLAT skips changed profiles and candidates whose allowance is unknown or at
or below the threshold. The next eligible model continues the same Goal in
the original conversation. If the queue has no eligible candidate, the Goal
pauses. Goal details show the active route, remaining queue and handoff
history. After restart, an explicit continue action resumes from the recorded
route. Keep the CLAT host running for unattended execution.

Goals with `user` acceptance can only
be completed by the explicit Web/Desktop **Accept result**
action. While awaiting acceptance, the goal strip provides acceptance and
feedback actions. The strip disappears after acceptance, and the completed goal
remains visible in **Plans and goals**. **Give feedback and continue** stores the feedback durably and resumes
the same goal with that context. A model completion candidate for a human-acceptance goal stops execution
at Awaiting acceptance; it is not counted as a failed verification. Typed pending
input at a model boundary preserves an already-running goal. A manual stop
revokes its automatic continuation.
File acceptance is project-relative and may be proposed by the model through
`update_goal`, but CLAT verifies it before committing completion.

With `builtin.subagent` enabled, the model can delegate independent repository
exploration and review in trusted projects outside Plan Mode. `/sub off` hides
the tool for the current session until the project is reopened, and `/sub on`
restores it. To turn off delegation across restarts, disable the built-in plugin
in the extension startup configuration. One call may launch one or two fixed
`explorer`/`reviewer` children. Children have independent empty history, depth
1, only project-confined `list_files`, `read_file`, and `search`, and no memory,
interaction, delegation, LSP, write, execute, network, or session-write tools.
Child count, token, wall-time, task, reference, and output sizes are hard-capped;
parent cancellation propagates to children, and start/end provenance is written
to the parent journal. Child usage is included in the parent run result and
spend ledger; a child reservation that cannot fit the remaining parent/Goal
token budget is rejected before launch. Each child request uses the remaining
child budget for both its estimated input and output allowance. Provider usage
replaces that request's reservation when available, so an unused output allowance
is available to later requests. An attempt without usage is charged its
reservation conservatively.

The shipped HTTP provider adapters consume the child deadline and cancellation
token. The provider interface is cooperative, so a future third-party adapter
must poll the token and honor the deadline; CLAT does not claim that arbitrary
adapter code can be forcibly killed inside the process.

### Steering, cancellation, and long runs

In terminal clients, Enter while a run is active queues the draft for the next turn.
Ctrl+Enter directs the draft to the next model step without interrupting the
in-flight request. Esc stops the current turn and keeps already streamed output.
Use the workbench to recall a pending message. Web and Desktop expose the same
stop and recall operations through their respective controls.
Clicking the permission icon opens a popup with the current mode and all three
permission descriptions. Select Read Only or Project Write to apply it directly;
Full Access requires confirming its warning and applying the change inside the
same popup. Context usage and the adjacent output-speed gauge icon (matched 1:1 in
diameter and ring stroke weight) preview on hover or keyboard focus; clicking pins that
preview. While a run is active, both rings tint smoothly in sync with the rotating
composer beam (context shifts by fill ratio relative to the model's actual compaction
threshold from accent to warning at 80% of the threshold to danger at the threshold;
output speed shifts by throughput from warning to accent to success) and return to the
default neutral tone when the run finishes. The output-speed gauge stays icon-only and scales its dial and needle to the current
session's peak output rate (100%), showing live/latest throughput, peak and average
speed, first-token latency, output totals and a recent throughput sparkline inside its
popup (live streaming uses incremental estimates, while settled request throughput is
folded directly from the persisted DSH session journal so each session's stats restore
automatically after reload, restart or session switching). While a run is active, the
composer border animates a tight rotating multi-color glow along the edge (falling back
to a static highlight under `prefers-reduced-motion`). In the right work area, the Task
Progress card visualizes active runs and multi-step `todo_write` checklists with a 3D
morphing particle orb, live phase title, 20-dot progress bar, real-time checklist
updates, collapsible tool-call trail (linking to full operation history) and elapsed
clock. Add, permission, model/thinking and
pending-message popups open on click or explicit keyboard activation, and remain open
when the pointer leaves. Click the trigger again, click outside or press Esc to close;
Esc closes the popup before stopping a running task. Model/thinking is centered above its
trigger. Context compaction uses an explicit button inside the context popup when
recommended.

Cancellation is acknowledged immediately and actively propagated. The status
line switches to `Cancelling…` on the keypress in both the standalone and
attached TUI, without waiting for the host round-trip, and the provider
layer races the cancel token against the blocking connect and
response-header wait — cancelling during a slow first byte stops the run
instead of waiting for the endpoint to respond (bounded by the request
timeouts). Child processes of a cancelled run are terminated with the
process group. A request whose cancel was already set is never sent, and a
cancelled run schedules no further model or tool steps.

The agent loop has no fixed turn count. A run ends when the model completes or
refuses, the user cancels, a failure occurs, or the token spend budget **you
set** is exhausted. There is no default cumulative budget: if you never set
one, CLAT never stops a long run on a local token cap (the former silent
10M default was removed on 2026-10-15). Set one in `/model` if you want a
hard stop; `0` disables an existing guardrail. Warnings are journaled at 50%
and 90% — and only for budgets you set. A run without a local cap is still
bounded by context compaction, per-request response limits, and your real
provider quota.

Context pressure is handled separately. Presets seed a context window, and
automatic compaction checks run both at run/Goal-round startup and before every
model request inside a long task. The common meter includes the effective
instructions, visible tools, messages, images, and the split host context
(stable `request_prefix` for project instructions, static plugin context,
permission mode, and model metadata right after `system` to maximize KV prefix
cache reuse; lightweight `request_tail` for per-turn memory, live todo state,
and transient run notices). For window `W` and output reserve `O`, message
capacity is `B = W - O`, headroom is
`H = min(32768, max(512, floor(B * 0.06)))`, the high-watermark trigger is
`T = min(floor(W * 0.95), B - H)` (scaling naturally from ~82–88% on 128K–500K
windows up to 94–95% on 1M-class windows). Built-in presets reserve CLAT's
own 32K reply room for this trigger and for the context-ring color. The
vendor maximum stays the request ceiling, and each request lowers `max_tokens`
to the unused window. A Max Output you set yourself replaces the 32K reserve.
Recent-text retention is capped at
`K = min(16384, floor(B * 0.16))`, and once paid summarization fires the
hysteresis drain target is `D = min(T, max(K, min(49152, floor(T * 0.40))))`
so a single compaction wave drains deep instead of thrashing near the
threshold. When switching models, startup compaction stops as soon as the
conversation fits the target model's hard input capacity. Output is reserved
once. Invalid capacity fails explicitly; the
maintenance trigger is separate from the hard request capacity. A single user
turn can therefore continue through many model/tool exchanges without waiting
for a new user message to reclaim context. Without a configured or preset
context window, CLAT does not invent an automatic compaction threshold.

In-run compaction first drains reducible completed history strictly before the
current turn's admitted prompt as one contiguous balanced prefix (with strict
item-by-item alignment against the live prefix), and only summarizes older
complete exchanges inside the active turn when pressure still exceeds the drain
target. The active turn's genuine user prompt, mid-run steering inputs, and the
newest complete tool exchange stay verbatim, and a model response's
tool-call/result pairs are never split. A finished turn whose tool call has no
result anywhere can still be swallowed with the later history; a span that
keeps the call and leaves its later result outside stays illegal. Earlier
checkpoints can be summarized again. Summary input is split into bounded, lossless text chunks. On a small
window, CLAT lowers the summary output reserve if the effective instructions
would leave too little room for source text. The checkpoint uses eight
sections: Primary Request and Intent, Key Technical Concepts, Files and Code,
Errors and Fixes, Pending Jobs, Current Work, Next Step, and Critical Context.
Its body follows the conversation language and preserves exact paths, commands,
errors, important quotations and completion evidence. A checkpoint also carries
bounded source excerpts separately from the generated summary: CLAT keeps the
original root user request plus the newest user excerpts (up to 12 items / 6 KB)
and structured tool facts prioritizing verification receipts and non-zero exit
codes (up to 16 items / 6 KB), capped at 12 KB total across re-compactions.
Evicted older excerpts fold into a single `omitted` index with sequence bounds
and session identity so the model can retrieve full originals on demand via
`session_event_read`. Excerpts count toward context size, so CLAT declines a
replacement that would fail to shrink the request. Summarization remains lossy
and the journal keeps the full originals. Images in summarized exchanges remain
actual image parts when sent to a compatible summary model; already offloaded
images retain their durable notices.

Internal summary attempts share the run's cancellation signal. Compaction has
no CLAT-added time limit, cumulative token budget, request-count limit or fixed
checkpoint-pass limit. It records token use for every attempt, including retries;
missing provider usage uses the conservative request estimate and output reserve.
A run's token cap does not interrupt compaction, but normal agent requests still
honor an explicitly configured cap after maintenance. Each applied checkpoint
must shrink the actual request. Maintenance stops when the request fits, the
caller cancels, or no safe progress is possible. Failed summaries leave the
selected history available. Three consecutive failures pause automatic summary
attempts for the rest of the run, including subsequent Goal rounds. Successful
compaction resets the failure count. Requests that fit can continue. A new run
or an explicit `/compact` can try summarizing again. A persistence failure stops execution without repeating tools
already executed.

`/compact` manually selects the largest safe history span with zero
recent-tail budget while no run is active. The span stays balanced except for a
closed-turn tool call whose result is absent from the whole history. The span can exceed one summary
request's capacity. CLAT summarizes it in bounded requests when necessary,
merges the parts, and publishes one checkpoint after the complete summary is
ready. The final node group and protected system boundaries remain outside the
selection. Automatic maintenance keeps its pressure-based selection policy.
Only one manual compaction can be active in a project. Repeating the request is
rejected immediately; it does not wait for the first request to finish. Host
state and cancellation are shared across clients regardless of which core entry
started the operation. Cancellation remains pending until the summary work stops.
A summary worker failure releases the busy state and reports an error; it does
not silently retry or replace history with a partial result.

All compaction modes use the same summary executor. It derives a low-effort
internal text profile without changing the conversation's model settings and
reserves generation space for reasoning as well as the summary. The summary
budget is a fixed constant, not a window fraction: 16,384 tokens of generation
(including low-effort reasoning), a 5,120-token acceptance limit and an
instruction target of roughly 3,000 tokens — small windows still clamp the
budget for safety. An empty or length-limited answer can be retried once. A
complete answer that exceeds the summary size limit can be condensed once
using its full text; CLAT never clips an answer to make it fit. Repeated
invalid answers stop the request; incomplete text is never accepted as the
replacement summary.
Summary requests carry no tool schemas: the instruction states before and
after that the model must not call tools and must only output the checkpoint.
If a provider still hallucinates a tool call, CLAT discards the response and
retries the same source once; a persistent hallucination degrades this
compaction attempt instead of failing the run.

Only each model request must fit the model's input and output capacity. History
that fits this capacity is summarized in one request; larger history is split
at UTF-8 boundaries. An unknown model window uses 24,000-token chunks as a
conservative fallback. For mixed image and text history, consecutive messages
share a request when they fit. Each original image travels with its first text
fragment. Long histories use as many chunks and reduction requests
as needed. Smaller windows also use shorter summaries so reduction continues
to make progress. Splitting text does not split
the journal's atomic replacement range.

Compaction appends summary and replacement events after durable admission; it
keeps the original journal events and human-readable transcript. Untouched live
tool results and image blocks retain their existing model projection.
The internal checkpoint carrier is model context, not a new user message. The
workbench shows a compact history marker instead of a user bubble containing the
summary. Checkpoints do not enter human input history, message navigation, or
public conversation search; original user and assistant messages stay available.

Pressure maintenance first uses the optional tool-result pruner, then a
model-free micro-compaction sweep, then eligible historical image offload, and
finally model summarization if still needed. The sweep clears old completed
tool groups — keeping the five most recent complete model-step groups
(each group may contain several tool results) — before any paid summary:
when the replacement is smaller, each cleared result becomes a one-line
placeholder preserving the tool name, call id, original sequence number and
character count. Pruned and swept results
include a reference to the original committed observation in the same session.
Checkpoints carry bounded structured facts such as recorded exit codes and
verification status and counts. The agent can use `session_event_read` to check
a cited observation after compaction or reopening, using the existing project
scope and redaction. Process output omitted from the journal at recording time
remains transient. Image, audio, attachment, unknown/non-text, error,
ambiguous-error and already-cleared results, plus anything at or after the
protected replay floor, are never swept.
`builtin.tool_result_pruner` trims Unicode text over 8,192 code points to a
4,096-point head and 1,024-point tail, preserving non-text blocks and control
metadata. The original safe-bounded tool result is journaled first. The prune
record and content-only replacement commit together; history keeps the original
result and does not show a second tool execution. Each successful durable
history rewrite also invalidates the Run's temporary read-evidence cache:
the agent may reread a source after compaction without being blocked as an
unproductive repeat. Its approved tool schemas and permissions do not change.

`builtin.compaction_image_offload` is independently configurable and enabled by
default. It records exact historical input-image occurrences using `image/offload`.
Current user-turn and steering images and model output images are protected.
Attachments and original messages remain available; cold replay honors the
omission even when the plugin is later disabled. Disabled offload never falls
back to silently dropping images in an adapter. Remaining capacity or modality
problems fail explicitly. `/context` only reads the durable view.

CLAT trusts the user's configured context window for each model; it does not
probe for, infer, or persist a hidden provider/plan limit from error wording.
Every target model uses the same pre-dispatch request budget, including 1M,
500K, 256K, 128K and user-defined windows. Before a model switch, CLAT prunes
or compacts when the measured request exceeds the **target's** input capacity
(after reserving output). A saved previous route is preferred to produce the
summary; when unavailable, the target route can attempt bounded summarization.
If the protected context or even the summary instructions cannot fit, CLAT
reports the failure without dispatching the target request. Switching back to
a larger model raises its future budget, but does not restore already compacted
history; full originals remain in the journal.

Once a request has reached a provider, an unexpected context-capacity or
membership rejection is reported directly. CLAT does not automatically retry
it with a guessed smaller context. Independent image-capacity recovery may
remove eligible images before any text/tool increment and retry only after
strict image-count reduction. Other errors keep ordinary retry rules; no
recovery repeats a tool or creates new authority. Failed switch preparation
keeps the old request header and the newly saved Host settings intact.

Automatic memory lookup samples a bounded UTF-8 query from long messages; the
full original user message, including its tail, stays in the journal and model
request. The explicit memory-search API keeps its existing query limit.

Summary generation reserves `min(65536, floor(S / 4))` tokens for known summary
window `S`, or 8,192 for unknown capacity. Each request prices its full effective
prefix, tools, input, generation and headroom. A matching session/route/prefix
usage anchor can conservatively raise estimates; stale headers cannot restore
closed capabilities. Prefix compatibility alone is not evidence of cache hits
or a measured latency improvement.

### Attached terminal information dialogs

In the native host-attached TUI, bare `/help`, `/skill` (`/skills`), `/local-memory`
(`/memory`), `/goal`, and `/sub` (`/subagents`) open read-only, scrollable
dialogs populated by the host. Use Up/Down or PageUp/PageDown to scroll;
Esc or Enter closes the dialog. The composer draft is preserved. Commands
with arguments retain their existing command behavior.

`/help` combines the host's authoritative command catalog with the terminal's
local Composer and Keys sections, so attachment commands and keyboard shortcuts
remain available after the default TUI attaches to the background host.

Bare `/context` opens the host's one-shot context estimate, including prompt
layers, history, image projection and visual tokens, memory budget, tools,
skills, and diagnostics. The terminal does not recalculate these values.
Estimates remain available when projected history exceeds the model's context
budget; inspecting usage does not send or compact that history. Actual model
requests still enforce the normal budget before provider I/O.
Close and reopen for a new snapshot; malformed responses show an error rather
than silently substituting zero estimates.

Bare `/mcp` uses the same dialog for host MCP/WASM connection status. Press
`r` or `R` to read the latest status and reset scrolling; this does not restart
or reconnect any MCP server. A late reply from an older refresh is discarded.

Closing a dialog, opening another, switching sessions, or reconnecting prevents
late responses from replacing its contents. Errors remain in the dialog; close
and reopen to retry. When offline, close the dialog and use `/reconnect` first.
These views do not mount a local runtime or read session storage directly.

### Image attachments

Pasting or dragging exactly one existing absolute image path turns it into a
structured draft entry. `~` is accepted; bare relative names and mixed text are
not auto-detected. For explicit selection, `/attach` (or `@ `) accepts
project-relative and absolute paths, quoted paths with spaces, and multiple
paths in one command. PNG and JPEG sources may be up to 8 MiB each; one message
is capped at 8 images, 32 MiB of source bytes, and 16 MiB after normalization.

Each image keeps a stable id, shown as `[Image #N]` on one shared line,
independent of editable message text. The marker does not include the file
name, pixel size, byte size, or estimated visual tokens. `/image remove` and
`/image move` operate on that stable id. Text-only model routes keep the draft
visible but block sending;
switch to a vision-capable route or remove the images. Vision capability is
hardcoded per preset, never probed at runtime: 44 of the 52 built-in presets,
spanning all eight vendors, open image input — officially-declared for
`deepseek-flash`, `qwen4-max`, `qwen3.8-max`, `qwen3.8-flash`, `deepseek-v4.1-flash-1214`,
`k3.1-pro`, `k3.1-pro-highspeed`, `k3.2-flash`, `kimi-for-coding`,
`hy4`, `hy4-flash`,
`hy-deepseek-v4.1-flash-1214`, `hy-k3.1-pro`, `hy-k3`,
`hy-minimax-m4`, `hy-minimax-m3.1-flash`, `hy-step-5`, the MiniMax M Plan hosted `minimax-deepseek-flash` and thirteen OpenCode Go presets (from the gateway's model
metadata), plus the seven VA Token Plan routes following the plan's
supported-models table (`va-doubao-seed-2.1-pro`, `va-doubao-seed-2.1-lite`,
`va-glm-5.3-flash`, `va-deepseek-v4.1-flash`, `va-kimi-k3.1-pro`,
`va-kimi-k3.2-flash`, `va-minimax-m4` — the last one from the Agent Plan
table only) and the two MiniMax M Plan routes (official
multimodal declarations plus the documented `image_url` examples),
probe-verified for `glm-5.3-flash` (with `glm-5.4` and the Hy
Common twins `hy-glm-5.3-flash` / `hy-glm-5.4` reusing the Flash vision
matrix) — and, for custom configurations, it is unlocked only by a
passing `/vision-probe`. See [Model editor](model-editor.md#built-in-presets)
for the complete list.
When switching to a text-only route, the enabled offload policy can durably omit
eligible historical input images. Current-turn images and model output images
remain protected. If any images remain, the next run fails before provider I/O
with actionable guidance to use a vision route or start `/new`. Disabled offload
keeps all retained images. Image-only prompts
are valid. Startup/admission failures restore the text and ordered draft. In the standalone
TUI, the workbench recalls queued image steering with its original sources. If cancellation
or failure seals the run before a queued steering message is claimed, its exact
text and ordered images return to the composer; multiple recovered messages
surface one at a time so their individual image budgets are preserved.
Successful session switches and `/new` clear unsent images so drafts never
cross sessions.
For an initial image-bearing message, source reads, full decode, normalization,
and durable admission run on a bounded background worker. The terminal remains
repaintable while input is briefly gated; the first run event cannot pass its
handoff barrier until the application and run state are back on the frontend.
Text-only startup keeps its existing fast path.

`/pi` (alias `/paste-image`) and the TUI's explicit `Ctrl+V` chord are the only
system clipboard probes: ordinary bracketed paste never probes the system
clipboard. `Ctrl+V` uses the same image path as `/pi`, falling back to ordinary
composer insertion when the clipboard contains text and showing a status-line
message when it is empty or unreadable. CLAT reads RGBA dimensions and enforces
the 16M-pixel/byte-layout guard immediately, encodes PNG on a single bounded
worker, and places the result in core-owned process-local staging before the TUI
receives a path. Clipboard staging is capped at 128 MiB in aggregate and swept
after one hour. Removing or clearing a draft, completing initial-message
admission, or durably claiming an image steering message reclaims its raw staged
PNG; CLAT never deletes a user-selected `/attach` source. macOS uses the native
pasteboard, Windows uses the Win32 clipboard, and Linux supports X11 plus
compatible Wayland data-control compositors. WSLg can use those Linux paths;
WSL without a graphical clipboard, Android, and Termux report an actionable
unsupported error. CLAT deliberately does not concatenate or run a
PowerShell/shell fallback.

On send (including steering during an active run), CLAT normalizes the image
into the content-addressed attachment store before journaling the turn. The
journal stores an opaque attachment reference and metadata rather than image
bytes or a host path. Only routes with a
probe-verified image capability receive native image input; unreadable or
route-rejected parts degrade to a path-free notice.

On any visual route (`accepts_image_input()`), the agent receives the read-only
`view_image` tool when `builtin.view_image` is enabled. It accepts one of an
attachment ID already reachable from the active session, a project-relative
PNG/JPEG/WebP path, a core-minted current-run scratch reference, or an explicit
`absolute_path` for external images (which prompts for approval in Read Only /
Project Write, skips prompting in Full Access, fails closed in headless runs,
and always blocks sensitive credential/system directories). `view_image` also
supports optional `crop` zooming (default normalized `0..1` coordinates, or
`pixels`) directly against the high-resolution stored source image so models can
read dense tables and small text without falling back to OCR. Read-only
subagents do not receive `view_image`. A successful call sends the admitted
image to the configured model provider, then journals only the descriptor so
the result remains replayable after a restart without storing any host path.

In the local web workbench, use **Add images**, paste an image into the
composer, or drop PNG, JPEG, or WebP files onto it (up to 12 MiB per image;
WebP inputs are normalized to standard PNG/JPEG for universal gateway
compatibility). The rail supports multiple images,
ordering, removal, image-only messages, and retry after an upload failure.
The workbench saves original draft images in local browser storage and stages
them with the Host under a short-lived scope. A restored draft stages its images
again when the selected model and Host support image input. Submissions refer to
opaque upload IDs. While a run is active, queued images enter the journal when
the run claims the message.

History thumbnails are fetched on demand through the authenticated local
attachment endpoint and displayed with temporary `blob:` URLs. Select a thumbnail
to expand it in place into a centered image preview. Close the preview with Escape,
the close button or the backdrop. For messages with multiple images, the side arrows
or Left/Right keys cycle through the available images in that message. Closing returns
to the currently displayed thumbnail. Reduced-motion settings skip the transition. In Desktop and
the web workbench, use **Copy image** from the thumbnail context menu or the
image preview to paste the image into another application. Browsers require
image clipboard support and may require permission to write to the clipboard.

Attachment IDs must be reachable from the active session. The endpoint never
reveals a disk path, and the pairing token is never placed in an image URL. The response is
fixed-length and streams from a verified no-follow file handle in 64KiB chunks;
at most four attachment downloads may occupy the slow-reader budget at once.
Each write may idle for at most 15 seconds and the full response is capped at
60 seconds.

### Rendering, copy, and notifications

Assistant Markdown supports fenced code, inline code, emphasis, headings,
lists, blockquotes, links, and horizontal rules. Unsupported syntax degrades
to plain text; model output is never interpreted as terminal control input.
Generic successful tool cards stay visually secondary: the status heading and
output text are dim, only the checkmark is green, and failures remain red.
Settled `read_file` rows use a line-number gutter and the same syntax colors
as fenced code, chosen from the file extension. Settled `search` matches use a
line-number gutter and highlight the query. `run_command` keeps ANSI colors
from the command output.

CLAT plays a focus-aware notification when an unattended run finishes or a
permission/question dialog needs attention. This covers standalone, DSH, and
host-attached sessions alike: a run settling on the background host — even one
driven from another client such as the web workbench — rings once in an
unfocused terminal, while runs you cancel yourself stay silent. Set
`CLAT_NO_BELL=1` to disable it, or `CLAT_BELL_COMMAND` to a detached shell
command that should provide the sound. When native system audio is unavailable,
CLAT falls back to the terminal bell.

### Model and usage status

The header shows the active model and reasoning level. Each model request also
includes that route: a built-in preset contributes its vendor and display name,
and any other route contributes its model identifier without a vendor. The
model can answer from those facts and is told not to guess a provider.
`Shift+Tab` changes the
level for the next run and persists the effective model configuration:

- DeepSeek, GLM, and Kimi use CLAT's Low / High / Max ladder.
- Qwen maps Low / High / Max to its `low` / `medium` / `xhigh` values.
- Tencent Hy always thinks server-side; the endpoint ignores `reasoning_effort`
  (probe-verified), so no ladder is offered and `Shift+Tab` has no effect —
  the title bar shows `Thinking · Server` instead of a level.
- OpenCode Go presets use a per-model ladder (see
  [Providers](providers.md#opencode-go)).
- Custom profiles on a known vendor domain use that vendor's mapping.
- Unknown endpoints do not receive an inferred reasoning parameter; configure
  it explicitly in Extra Body.

Conversation requests use the configured thinking effort, including short questions and confirmations.

Cache and context values are session facts restored from journal usage events.
Where supported, DeepSeek shows wallet balance and GLM/Kimi show remaining
plan quota for every window the provider reports (five-hour / weekly / monthly
as available). Missing provider data is shown as unknown rather than fabricated.
The host-attached TUI receives these values from the host, including when
attaching to existing history; it does not run a second quota monitor.
`workbench.info` exposes this as the additive `model.vendor` and `telemetry`
fields (`monitor`, current-route `route_usage`, and `last_request_usage`).
These contain display data only, never endpoint credentials.

### Run terminal states and unfinished work

A run's real outcome stays on the status bar after the run ends — `completed ·
N model turns`, `cancelled · …`, or `run failed after …: reason` — instead of
silently reverting to the project directory when a transient hint expires.
The next run clears it when it starts, so an active run is never mislabeled as
finished or failed by a leftover status. The transcript keeps the same
outcome line (`completed`, `cancelled`, or `error: …`), and a tool failure
(`✗ Tool / …`) remains a distinct card: a failed tool call does not fail the
run, and the model may continue after it.

`RunCompleted` means the run terminated, not that your task was verified
complete. When the session has observable unfinished work — todos that are
still `pending` or `in_progress` — the transcript adds an honest accounting
line (`run completed — 2 of 4 todos unfinished · task completion not
verified: …`) and the persistent status names the unfinished count. With no
observable unfinished items CLAT does not invent a completion score;
continuation is always your decision: send the next message to continue in
the same session, and the next run sees the same journal context without
re-running completed work.

## Headless runner (`clat exec`)

`clat exec` performs one agent run and exits:

```bash
clat exec "run cargo test and summarize any failure"
git diff | clat exec "review this diff"
clat exec --continue "continue with the second issue"
clat exec --session SESSION_ID "check the previous fix"
```

### Input and output contract

- With only a positional argument, it is the prompt.
- With only piped stdin, stdin is the prompt.
- With both, the argument is the instruction and stdin is labelled context.
- Piped input is capped at 8 MiB. Use `--` before a prompt beginning with `-`.
- Normal stdout contains assistant text only, streamed with one terminating
  newline. Status and tool activity go to stderr; `--quiet` suppresses them.
- A broken stdout pipe cancels the run and exits non-zero instead of reporting
  a successful truncated answer.

Exit codes are `0` for success, `1` for runtime failure, `2` for usage error,
and `130` for Ctrl-C. The first Ctrl-C requests a graceful cancellation; a
second hard-exits.

### Sessions, trust, and permissions

Each invocation starts a fresh session by default. `--continue` resumes the
project's newest session; `--session <id>` selects a specific journal. The two
options are mutually exclusive.

An untrusted project fails closed unless `--trust` is present. With terminal
stdin, a side-effecting tool displays its full arguments and waits for `y` or
`yes` (case-insensitive) + Enter; `Esc` or any other answer denies it. Input
typed before the prompt is discarded. With piped stdin there is nobody to ask, so side effects are denied
and returned to the model as tool errors. `--yes` approves every side effect,
including command execution. On macOS the native command tools still default
to workspace-write Seatbelt confinement; Windows reports partial ACL write
confinement with unrestricted network and reads. Linux has no graduated
provider, so unattended `--yes` should run only inside an
external container, sandbox or disposable environment.

### Machine-readable events

`--json` replaces text stdout with versioned NDJSON:

```json
{"v":1,"event":{"type":"run_started","project":"/repo","prompt":"hi"}}
{"v":1,"event":{"type":"model_stream","turn":1,"event":{"type":"text_delta","delta":"hello"}}}
{"v":1,"event":{"type":"run_completed","output":"hello","turns":1}}
{"v":1,"event":{"type":"exec_completed","exit_code":0}}
```

Run-terminal events close the model/tool lifecycle. The final
`exec_completed` or `exec_failed` line closes the whole invocation after
teardown and persistence, and is the authoritative machine result. Within v1,
event objects may gain optional fields; consumers must ignore unknown fields.
A changed event type requires a new envelope version.

`--json` cannot be combined with `--command`. Permission prompts still use
stderr/stdin; non-interactive consumers normally choose either fail-closed
behavior or an explicitly contained `--yes` run.

### Headless slash commands

`--command /name` dispatches one command through the same core registry and
does not call a model or read stdin:

```bash
clat exec --command /help
clat exec --continue --command /compact
```

Query results use stdout. Interactive-only continuations exit with code 2.
Memory, goal-state, and subagent enable/disable commands use this same registry;
an armed goal continuation itself requires the TUI or local web workbench so it
has normal approval/event channels. The web workbench routes slash commands
through `command.run`; it never sends them to the model as ordinary prompts.

## Command sessions and sandbox controls

The model-facing command surface has two session tools plus a compatibility
wrapper:

For disposable scripts, use the private scratch directory supplied in the model
context. In Project Write (and classic headless execution), native write/edit/
patch tools accept absolute paths inside it. The directory is outside the
workspace, so these files do not appear in workspace changes or FileReview.
Scratch is removed at run completion after child processes are reaped; do not
put results you need to retain there. Read Only approval does not open scratch
writes, and Full Access retains its existing unrestricted write behavior.

- `exec_command` starts a command in the project, a project-relative
  workdir, or an absolute directory inside the active run scratch root. It waits up to `yield_time_ms`; a still-running command returns a
  numeric `session_id`. Command text is capped at 64 KiB.
  Specify exactly one of `cmd` (shell text) or `argv` (an executable followed
  by literal arguments). `argv` accepts 1–128 strings, at most 64 KiB of UTF-8
  bytes in total, with no NUL; empty arguments after the program are preserved.
  Shell operators in an argument are literal text. Windows batch files require
  explicit shell execution through `cmd`.
  Non-PTY commands default to closed stdin (immediate EOF), so batch tests
  cannot wait on an unused input pipe. Set `"stdin":"pipe"` when input will
  later be sent through `write_stdin`. PTYs retain terminal input by default;
  `stdin: "closed"` requires `tty: false`.
- `write_stdin` writes characters, closes stdin, polls for output, or
  terminates that same-run id. An empty `chars` value is a poll. Raw characters
  are redacted from the durable tool-call journal; the model tool rejects
  `sensitive: true` rather than pretending to protect a secret already sent to
  the model. One write is capped at 256 KiB; five seconds of write backpressure
  terminates the session instead of starving cancellation/TTL teardown.
- `run_command` is the one-shot API over the same ProcessService. Supply
  exactly one of `command` (legacy shell text) or `argv` (literal executable and
  arguments). `workdir` defaults to the project root and accepts project-relative
  directories or the active scratch directory. Direct `argv` also accepts the
  same `verification` specification as `exec_command`; it waits until completion
  or timeout with stdin closed, without requiring a polling session. The result
  reports the resolved `cwd`, and `execution` / `exit_scope` distinguish a shell
  exit from a direct child's exit. No shell pipeline is rewritten automatically.

Known pre-execution command admission errors can include `invocation_recovery`.
An absolute workdir outside active scratch reports the bound project root and
the project-relative alternative; a conflicting shell/argv request reports how
to choose one form while retaining literal verification. A verification request in shell or PTY form also reports the required literal
`argv` / `tty=false` form, retaining the verification requirement instead of
silently dropping it. These rejected calls start no command. Recovery is guidance for another explicitly authorized call,
never automatic execution, a widened write root, a silent target change or a
fallback to a shell. Permission denials and runtime failures do not acquire this
validation-only label.

- `terminal_snapshot` reads current text cells of a current-run PTY created with
  `exec_command` and `tty: true`. Supply its `session_id`, optional `start_row`
  (default 0) and `row_count` (default 12, maximum 24); follow `next_row` when
  `has_more_rows` is true. The VT projection folds cursor, erase and alternate
  screen updates from capture start, without consuming raw output, writing input
  or extending process lifetime. Check `projection_complete` and
  `text_truncated`: capture stops after 4 MiB or an unsupported screen size
  (maximum 100 rows × 240 columns), and incomplete projections return no text.
  PTY handle/lifecycle metadata survives shared result pruning even when raw
  diagnostics require shortening. Each response contains at most 3000 text
  characters. This is a bounded VT text
  projection, with no scrollback, font/IME/image emulation or terminal query
  responses; long combining sequences may be shortened by its cell model.
  `projection_complete` describes capture/size bounds, not exact emulation.
  It is not proof of application or persistent state and cannot
  inspect a nested PTY hidden inside a non-PTY script. Screen text is omitted
  from the durable journal. Windows PTY execution remains unavailable.
- `verify_observation` evaluates explicit checks against a project-relative JSON
  observation file (maximum 256 KiB, regular files only, no symlink traversal).
  It returns the SHA-256 of the bytes read and per-check `passed`, `failed` or
  `inconclusive`, without returning the artifact data. Supply 1–16 `checks`, each
  with a unique ASCII `id`, an `op`, and a JSON `pointer`. `is_true` requires an
  observed boolean; `equals` compares an explicit `expected` JSON value, useful
  for a complete sequence of intermediate observations; `all_before` requires
  every `before` label to precede every `after` label in a string trace, with
  both groups present. Missing pointers, wrong types and missing order groups
  remain inconclusive. All checks must pass for overall success. Contracts
  (including expected literals) are hashed and omitted from the journal.
  This Read tool does not authenticate observers, freshness, source identity,
  coverage or the correctness of the declared contract. Use independent truth,
  normal controls and meaningful counterexamples; matching two wrong results
  or checking only a final value does not prove the intermediate behavior.
  Both new Read tools use the shared permission/cancellation path, are available
  in Plan Mode, and are outside the fixed subagent tool allowlist.
- `session_info` reads the conversation ID bound to the active run and its
  project root. It uses in-memory ownership, without listing session directories
  or inspecting timestamps, credentials or other conversations. The ID can resume
  the conversation; it is separate from an `exec_command` process ID. There is no
  result outside an active run. This Read tool is available in Plan Mode, but is
  outside the fixed read-only subagent allowlist.
  If a platform path cannot be represented as UTF-8, metadata reports
  `project_root: null` rather than inventing a lossy path or failing serialization;
  project-relative command addressing remains the appropriate interface.

To preserve a first failure before a rerun, `run_command` accepts explicit local
evidence recording in a writable project mode:

```json
{
  "argv": ["target/debug/deps/my-contract-test", "contract::denies_invalid", "--exact"],
  "evidence": {
    "directory": ".tmp/verification",
    "files": [".tmp/last-test.log"],
    "bind_files": ["src/contract.rs", "target/debug/deps/my-contract-test"]
  }
}
```

Each invocation creates a distinct `command-UUID.json` using create-only
publication. The result and durable tool-result metadata retain its relative
path and SHA-256; use `read_file` to inspect it later. A successful rerun never
replaces an earlier failure record. Raw retained stdout/stderr and explicitly
listed log snapshots are saved only when requested; choose a local ignored
directory for these artifacts. The journal still omits raw streams and panic
diagnostics. Files are not copied into user-edit recovery history.
New evidence files use mode 0600 on Unix; other platforms inherit the project
directory ACL. Create-only publication does not prevent external manual edits;
verify the returned SHA-256 when reusing an artifact.

Evidence directories, log files and binding paths must be project-relative
without parent/dot components, even when the command runs in scratch or a
different workdir. Root capability handles and no-follow regular-file reads
reject symlink escapes and special files. Read Only cannot record evidence.
Invalid requests fail before execution. If publication fails after execution,
`evidence.status=failed` does not change the actual command exit; do not repeat
side effects automatically to recreate a receipt.

At most four declared logs are captured, each capped at 256 KiB; truncation,
missing files and lossy UTF-8 are explicit. Retained command output uses the
existing one-shot output limits and may already be clipped. A record is capped
at 8 MiB. Up to eight explicit source/executable files can be hashed before and
after execution, with a 256 MiB per-file and 512 MiB per-phase read budget.
Changed/unavailable bindings require inspection, not a success claim. An absolute
project executable also gets a before-execution file observation; relative/PATH lookups,
shell programs and executables outside the project are not guessed. These are
file observations, not source/build freshness guarantees or proof of which test
or Host binary a build wrapper actually ran.

Command results may also include `failure_context`: up to eight cumulative Rust
failed-test names and eight short panic diagnostic lines retained before output
ring eviction, polling or display pruning. Each pending stdout/stderr line is
capped at 4096 bytes; clipped/invalid lines, missing EOF or excess observations
mark the context incomplete. The journal keeps bounded names/flags and omits
panic text. Wait for a running command; afterward inspect the failure and rerun
only failed/affected checks as repository policy permits. Names and diagnostics
are untrusted output observations, never executable instructions or authenticated
coverage; CLAT does not launch a retry, change a process exit or infer that all
other tests passed. Ordinary successful output adds no failure advice.

An unavailable `write_stdin` id still fails. Its error may include
`process_recovery` with at most eight current-run session ids, `running` and
`tty` flags, plus an omitted count. Running ids come first. This read-only
snapshot contains no command text, arguments, output or environment, excludes
managed MCP processes and other runs, and does not consume output. Use the
matching id to poll with empty chars; a snapshot can become stale, so the usual
owner/permission/cancellation checks still apply. No input is redirected and no
job is automatically restarted or terminated.

`test_discrimination` is a separate, opt-in Rust unit-test experiment. Prepare
two disposable, disjoint copies under the project or the active scratch root:
`candidate_dir` contains the intended production behavior and
`counterexample_dir` contains a deliberate production defect. Supply `package`,
the full exact `test_filter`, and relative `test_files` / `production_files`.
Listed test files and Cargo.toml/Cargo.lock must be identical; at least one listed
production file must differ. Copies must have a lockfile and locally cached
dependencies. The live project root cannot be an experiment arm.

The tool runs the same offline, locked `cargo test --lib` command in both copies,
using fresh separate target directories and the normal Execute permission /
sandbox. Cargo build scripts and tests execute code. `sandbox` defaults to
`required` (`auto` is available; `off` and network access are unavailable).
The per-arm `timeout_seconds` defaults to 120 and is capped at 300. A failed or
empty candidate run stops before the control is started. No source mutation,
automatic retries, or additional model requests are performed by the tool.

Results distinguish `not_discriminating` (both green),
`discriminates_declared_defect` (candidate green / comparable test failure),
and `inconclusive` (including build failure, zero matches, timeout or incomplete
output). Both-green evidence should lead to inspecting the test's real
production call path and strengthening its assertions before claiming it
protects the fix. Input hashes bind only the declared files, not every possible
dependency. Test counts are output signatures, not authenticated coverage;
callers must review the failure reason, completeness of the declared inputs,
and whether the defect models the intended contract. Raw experiment stdout /
stderr is transient and omitted from the durable journal.

Supply optional `expected_failure` with a literal assertion marker derived from
the intended invariant (nonblank, at most 512 UTF-8 bytes). A comparable red
control qualifies only when its retained Rust panic diagnostic contains that
marker. Printing it elsewhere in test stdout is insufficient. A different or
unavailable panic reason yields `inconclusive` and directs the agent to inspect
the actual failure before claiming discrimination. The check runs before the
transient diagnostic excerpt is shortened; only `matched`, `mismatched`, or
`unavailable` is added to the control observation and journal. It performs no
extra executions or model requests. Omission preserves the count-based result
and explicitly leaves the failure reason unverified. A marker match is an
output observation, not proof of source coverage or semantic relevance.

For Playwright experiments, supply `playwright` instead of `package` and
`test_filter`. This extends the same tool and permission path; the default Cargo
experiment is unchanged. Both disposable roots run the same literal `argv`
with stdin closed. Configure Playwright's JSON reporter and zero retries;
include every relevant test/helper in `test_files`, package manifests,
lockfiles and configuration in `build_files`, and production differences in
`production_files`. `build_files` must include a `package.json` (nested paths
are allowed). For example, the additional runner object can be:

```json
{
  "argv": ["node", "node_modules/@playwright/test/cli.js", "test", "contract.spec.js", "--reporter=json", "--retries=0"],
  "build_files": ["package.json", "package-lock.json", "playwright.config.js"],
  "artifact_files": ["bin/product"]
}
```

`expected_failure` is required here. A qualifying control must exit 1, have the
same nonempty test set as the successful candidate, and report ordinary failed
assertions containing this marker in each failed test's JSON error messages.
A marker printed in stdout, setup errors, expected failures, skips, retries,
timeouts, different tests or incomplete reports yield `inconclusive`. Two
ordinary passing reports yield `not_discriminating`. No report can authenticate
that its producer used the intended binary or that a chosen defect is relevant.

Up to four optional `artifact_files` bind explicit source-built executables or
other runtime inputs by SHA-256 before and after each execution. Each artifact
is limited to 256 MiB; ordinary declared files to 1 MiB; each arm's hashing phase
to 512 MiB. Declared inputs must be regular, non-symlink files inside their copy root and
cannot change after
preparation or while either arm runs. Both copies are rechecked after each arm,
including when the candidate fails and the control is skipped. These checks
compare boundary snapshots; they cannot detect a file changed and restored
between checks. These digests are observations, not proof
of build freshness or an inventory of every dependency. The JSON report and
stderr must each fit the one-shot process capture (32 KiB); clipped/lossy data
is inconclusive. Install project dependencies yourself; the tool adds no Node
runtime or dependency installer to CLAT. There is no network opt-in or sandbox-off option. Effective restrictions still
follow the selected permission mode and sandbox facts (Full Access is unconfined). Execute approval still applies to the
supplied program and any code it launches.

The Playwright tool/call journal stores argument hashes/counts instead of raw
argv or assertion markers. Results retain only bounded counts, identities,
artifact digests, lifecycle facts and classification. Up to two transient assertion messages (240 characters each)
help inspect an unrelated failure; these messages are omitted from tool/result
journals. Provider streaming and
other existing session records retain their own policies: never put credentials
in model tool arguments. The tool does not mutate source, rebuild artifacts,
retry tests, or add model requests.

All three tools add a structured `command_outcome` to command results and
native invocation errors. It contains `kind`, `reason`, and `evidence`:

| `kind` | Meaning |
| --- | --- |
| `running` | The command has not reached a terminal status. |
| `success` | The outer shell exited zero (`shell_exit_zero`), or an argv process exited zero (`process_exit_zero`). |
| `program_failure` | An ordinary nonzero exit (`nonzero_exit`), including compiler or assertion failures. |
| `environment_failure` | A supervised timeout, sandbox diagnostic, launch/session limit error, or recognized execution/loading/resource diagnostic. |
| `interrupted` | CLAT observed cancellation or explicit termination. |
| `unknown_failure` | An unexplained signal, ambiguous 126/127 exit, or an unclassified tool error. |

For example, exit 126 with a permission-denied diagnostic yields
`{"kind":"environment_failure","reason":"execution_denied","evidence":"output_signature"}`;
a compiler's exit 101 yields
`{"kind":"program_failure","reason":"nonzero_exit","evidence":"exit_status"}`.
The original exit code, signal, stderr, timeout fields, and error message remain
unchanged. Nonzero command exits keep their existing tool-result semantics;
invocation errors still have `is_error=true`. The labels never change approvals,
sandbox enforcement, retries, or process lifecycle.

`evidence=lifecycle` describes CLAT-observed supervision;
`exit_status` describes the reported outer process status.
`sandbox_diagnostic`, `output_signature`, and `operation_context` are diagnostic
classifications, not proof of an OS cause. Output signatures use the existing
bounded stderr/PTY rings, independently of the current output budget and
consumption cursor; old diagnostics can disappear if the ring overflows.
Bare `SIGKILL` is not labeled OOM, and ambiguous 126/127 exits remain unknown.
Missing executable/format, permission-denied, memory/allocation, disk-space,
and descriptor-limit messages are hints; an application can print those words.
`success` does not prove every command in a shell sequence or pipeline succeeded:
`false; echo ok` still reports the outer shell's zero exit. Check the actual test
output and match count before claiming verification.

Command results also carry `verification_witness`. It reports bounded,
unauthenticated observations from the **currently consumed bounded output bytes**,
before JSON-string escaping can truncate their display, separately
from the outer process status. Rust and Playwright list/line summary formats
are recognized separately. Complete Rust test summaries include `passed`,
`failed`, `ignored`, `filtered_out`, and `matched` (passed + failed); zero matches
are explicit. Cargo compile-failure messages have an unknown match count. Other
formats, incomplete lines and empty polls cannot prove a verification ran.
Every observation carries a stream and format; the envelope states
`evidence=output_signature`, `scope=consumed_output_bytes`, `authenticated=false`, and
`target_exit_code=null`. Programs can print these signatures themselves.

Up to eight observations are retained, including earlier failures before later
successes. Their ordering is per stream, not a merged stdout/stderr timeline.
`observations_truncated` reports an observation cap; `output_incomplete` reports
truncated/lossy bytes, a missing line prefix, or a fragment without its terminating
newline. A retained preceding newline proves the start of a polled line; a lost
prefix cannot. Polling does not replay
previously consumed summaries. The witness does not certify source identity,
assertion coverage or unseen pipeline stages; `status=unknown` remains unknown.
Invocation errors have an empty witness. This metadata never changes permissions
or command execution.

Without a cumulative receipt, a completed zero-exit command whose currently
consumed output contains a failed/compile-failed or zero-match signature also
returns `verification_guidance`. It reports `failure_observed` or `inconclusive`
and recommends inspecting output and, when needed, verifying the actual test
executable with literal `argv` and a receipt. It preserves the real outer exit
and `command_outcome`; `target_exit_code` stays null and `authenticated` false.
It never executes a retry or changes permissions. Normal successful output,
nonzero/interrupted/running results and existing receipts do not receive this
extra guidance. Missing, truncated or previously consumed signatures may be
unavailable; this is not cumulative verification. The bounded guidance survives
model-result pruning and journal/replay while raw streams remain transient.

The durable tool-result journal retains `command_outcome` and the bounded witness
counts and fixed labels while omitting raw
process streams. Older journal results without this field remain readable;
replay preserves recorded labels rather than recomputing them from missing output.

For verification, `exec_command` accepts an optional non-PTY `argv` mode:

```json
{
  "argv": ["cargo", "test", "--offline", "--lib", "contract", "--", "--exact"],
  "verification": {"format": "rust-test-summary", "minimum_executed": 1},
  "yield_time_ms": 1000
}
```

The returned `verification_receipt` is cumulative for that run-owned process,
including subsequent `write_stdin` polls. It reports `running`, `failed`,
`inconclusive`, or `passed`, the direct child's exit/lifecycle facts, an argv/cwd
fingerprint and bounded format-specific summary counts. Poll while running. Nonzero exits,
observed failures and compilation failures cannot pass; interruption, missing
evidence, zero/ignored-only matches or fewer than `minimum_executed` tests remain
inconclusive. The minimum must be 1–1,000,000. A failed test is a normal process
result, so inspect the receipt even when `is_error` is false.

For Playwright list/line reporters, select `"format":"playwright-summary"`.
For example, a one-shot invocation can use `argv: ["node",
"node_modules/@playwright/test/cli.js", "test", "contract"]` with
`workdir: "web/e2e"` and `verification.minimum_executed: 1`. On Windows use the
actual executable/Node entrypoint rather than a `.cmd` wrapper. The receipt
counts passed, failed, skipped/did-not-run (`ignored`) and flaky totals. Rust
summaries printed by a supporting host are not added to browser totals.
Skipped-only output cannot pass; any flaky total remains inconclusive and
requires inspection. These are unauthenticated reporter totals, not a proof of
coverage or that a retry was legitimate. HTML/JSON/dot/custom reporter output is
not inferred as list/line totals. Neither a wrapper's zero exit nor a printed
summary authenticates a hidden child exit. Summary receipts explicitly report
`expected_failure_visibility: "unavailable"`; list/line totals cannot distinguish
Playwright `test.fail` from ordinary successful assertions.

For per-test expectation accounting, use `"format":"playwright-json"` with
Playwright's `--reporter=json` and `tty: false`. The entire stdout must be one
JSON report, with `suites` and `errors`; do not mix a list reporter or arbitrary
stdout into it. The cumulative capture is capped at 512 KiB, 4096 tests and
32 nested suite levels. Malformed, partial or oversized reports cannot pass.
The receipt separates ordinary `passed` tests from `expected_failures`,
`unexpected_passes`, `ignored` and `flaky`/retried tests. An expected failure
with a zero process exit remains **inconclusive**, not a business pass;
unexpected passes and report errors fail. Real process exit, cancellation and
timeout facts still take precedence. These are unauthenticated report contents,
not independent proof of the observer or tested source.

The scanner joins partial lines before parsing, retains at most 64 summary rows
as aggregate counts, and buffers at most 4096 bytes per pending stdout/stderr
line. ANSI SGR color/style sequences are ignored when recognizing signatures;
raw output is unchanged and other terminal controls are not interpreted.
Long or invalid lines, counter overflow, missing EOF and excess summaries
make the scan incomplete. Summary counts remain unauthenticated output
signatures: a program can print them. `exit_scope=direct_child` does not recover
hidden exits inside an explicitly launched wrapper or shell, certify a test
binary/source version, or prove that the assertions cover the intended behavior.

Verification results reserve room for the receipt and shorten diagnostics based
on the actual serialized JSON size, before optional pressure-time pruning. The
receipt therefore survives long or escape-heavy output. Display truncation and
scanner completeness are separate facts; a bounded excerpt is not the full log.
Empty polls keep cumulative evidence without rerunning the process. The durable
journal retains receipt metadata while omitting raw streams. There are no
automatic retries, source edits or extra model calls, and the normal Execute,
sandbox, network, cancellation and run-ownership policies still apply. Legacy
`cmd` results keep their existing fragment-scoped witness behavior.

`tty: true` requests a real PTY on macOS/Linux; Windows rejects PTY sessions
until its process-tree isolation graduates. At most eight sessions may run in
one run. Every id belongs to exactly that run/session; cancellation, run end,
TTL, explicit termination or Application shutdown stops and reaps its process
group and ordinary descendants. Output is incrementally consumed from 256 KiB
per-stream transient rings, and one tool result is capped at 64 KiB. A `lossy`
or `output_truncated` flag means the cursor fell behind or more bounded output
remains.

That ownership guarantee covers CLAT-controlled lifecycle paths and descendants
that remain in the owned group. A deliberately daemonized child that creates a
new session/group can escape it. A fatal native crash, `SIGKILL`, power loss,
or another failure that cannot run teardown needs an external supervisor or
container boundary; macOS cannot promise parent-death cleanup for those cases.

Native command calls accept `sandbox: auto|required|off` and `network`:

In Project Write, native commands bound to macOS Seatbelt or the Windows ACL
runner run without a prompt. Explicit `network: true`, Linux fallback and
third-party Execute tools still ask. `write_stdin` uses the same-run command's
actual sandbox facts. A session id that is not in the current run, or a command
rejected before it can start, fails directly and does not open an approval
prompt. Missing enforcement never grants automatic approval;
provider launch failures fail closed. Read Only and classic `clat exec` approval
behavior are unchanged.

- macOS `auto`/`required` uses a functionally probed Seatbelt profile outside
  Full Access. Network is denied unless explicitly requested. `off` requires
  Full Access. Account-readable files and inherited environment variables stay
  visible; Workspace Write also permits `/tmp` and the process temporary
  directory.
- Windows `auto`/`required` uses the built-in ACL restricted-token runner with
  `provider=windows-acl, enforcement=partial`. Reads and network are unrestricted;
  NTFS hard-link aliases remain a limitation. TMP/TEMP point at private run
  scratch. Workspace ACL grants persist after shutdown; see [Permissions](permissions.md).
- Linux `auto` reports `provider=none, enforcement=none`;
  `required` fails closed. This is lifecycle supervision, not OS confinement.

Process completion also appears as an Application notice in TUI/PWA. It
contains only id and terminal metadata, never the command or raw output.

## Local server and web workbench (`clat serve`)

Start the loopback server from a trusted project:

```bash
clat serve
# listening on http://127.0.0.1:2691/
# your default browser opens directly into the workbench
clat serve --no-open             # print the URL without opening a browser

clat serve --rotate-token
clat serve --port 8099 --token <token>
clat serve --port 0 --token <token>   # OS-assigned test port
```

`--rotate-token` and `--token` are mutually exclusive. `--token` is a
process-only override; it neither reads nor changes the persistent token.

### Companion utility and manual suggestions

**Settings → Capabilities → Smart assistance** controls the host-wide companion utility policy.
Switches for continuous naming, session summaries, manual suggestions, and automatic
followups save automatically on change, and built-in presets automatically route
utility requests to their light companion model when available.
Disabling `builtin.utility_model` in `builtin-plugins.json` and restarting stops
automatic naming, session summaries, prompt suggestions and followups. Settings and manual renaming
remain available; compaction and Git keep their own model calls and shared route
configuration. Re-enabling does not catch up old auxiliary jobs: new completed
turns trigger future automatic work. The Extensions view explains effective
availability, including the dependent session-title plugin.
Continuous session naming is on by default; it coalesces duplicate notifications
for the same ended turn and never changes a user-owned title. Before the model
supplies a title, the conversation uses a short preview of the first message
(up to 32 display columns, with an ellipsis when clipped). The preview does
not change the original message. Generated titles summarize the session's
broader topic across the user's recent questions in the model's own words,
using the previous automatic title as a continuity hint when present; a long
line copied verbatim from the conversation is discarded. The model is asked for a short title suited to the conversation's language
(about 6 words in non-CJK languages, 12 CJK characters), and whatever it
returns is accepted only within a hard cap of **48 display columns** (24 CJK
characters / 48 Latin letters). Compliant titles are stored whole — never cut.
An over-long title is kept only when a provably safe cut exists: a whole-word
or grapheme boundary (emoji ZWJ sequences are never split, and unspaced CJK
runs count as one unbreakable word). Terminal control and bidirectional
spoofing characters are stripped, and when no safe prefix exists — a single
64-character token, or a 25-character unspaced CJK phrase — the previous title
is kept instead of saving a mid-word fragment. The TUI conversation header and
the PWA header/sidebar ellipsize long titles visually within the available
width; what is stored stays whole and manual renames (bounded separately at
60 characters) always take precedence.

**Session summary** is a separate switch directly below **Continuous naming**.
It defaults to on. Web and Desktop show the latest short progress paragraph and
its update time at the top of the current conversation's right work area.
Summaries consider recent user questions and assistant replies from the current
work, while titles consider recent user questions only. Summaries continue
after a manual rename and also work with continuous naming turned off. When
both features run, they share one auxiliary model request.
Turning off the summary hides it and stops future generation. The last saved
summary is available again when the switch is turned back on.

A summary uses the interface language captured when the turn is submitted.
The next eligible turn after a language change uses the new language. The
generation prompt asks the model for at most 80 characters on Chinese
interfaces and 40 words on English interfaces; how the model applies that
budget to mixed-language text is its own decision, and CLAT neither validates
nor truncates the result — the returned text (after control-character cleanup)
is stored and displayed whole.
The card shows at most five lines. When the text wraps past them, the last line
fades to show that more follows; clicking the body, or pressing Enter or Space
on it, expands the whole summary in place until it is clicked again. A summary
that fits is shown whole and has nothing to expand.
The active conversation restores its latest saved summary when reopened.
Manual prompt suggestions
are off by default. In Web/Desktop, use the add menu to request one next-message
hint when the policy, session and idle state allow it. In the TUI,
press **Ctrl+G** (Control, not Command, on macOS) or enter `/suggest`.
This shortcut does not require configuring Option as Meta in the terminal;
**Alt+S** remains a compatible alias. The shortcuts row shows **Ctrl+G** only
for an eligible idle composer: suggestions are enabled, the utility model is
available, the session is not DSH, no block is focused, the viewer and
workbench are closed, and no suggestion is already pending or ready. In the
attached TUI the host connection must also be up. The three-line preview is
hidden when the terminal is 16 rows or shorter. The composer border shows the
generating or ready state. **Ctrl+Y** adopts the preview. The hint is a
preview only: it is never submitted or written to the session journal until you
adopt it and send it as a normal prompt. In the TUI, **Esc** ignores it without
changing your text. Generation does not lock editing, and each terminal allows
only one outstanding suggestion request.
Switching sessions, starting a run, or editing the composer
invalidates an in-flight result. The utility profile may be the primary model
or an explicitly saved model profile; credentials remain write-only.

Neither naming nor manual suggestions has a per-session call quota. Naming
can update after every new completed turn, without a five-turn or five-minute
cooldown. Duplicate notifications for an already attempted turn do not issue
another request; failures can retry on the next completed turn. Suggestions
do not read or write the old attempt-budget file. Requests use short excerpts
of recent messages, so a long assistant reply cannot crowd out the user's
recent intent. Cancellation, request deadlines, and output-size bounds remain.

All one-shot auxiliary text tasks — **continuous naming**, **session
summaries**, **manual prompt suggestions**, **automatic followups**, and **Git
commit-message generation** — share one unified three-part policy independent of
the main agent loop's thinking settings:

1. **Prefer the vendor's light companion model**: when no custom utility profile
   is set, built-in presets resolve to their same-vendor, same-endpoint light
   companion model (such as `hy4-flash`, `deepseek-flash`, `glm-5.3-flash`,
   `kimi-for-coding`, `qwen3.8-flash`, or `deepseek-v4.1-flash` on OpenCode Go)
   while keeping credentials locked to the exact active entry endpoint.
2. **Disable thinking when supported, otherwise fall back to `low`**: requests
   never send a `thinking` object; models verified to support disabling thinking
   receive `reasoning_effort: "none"`, while other models lower an existing
   `reasoning_effort` to `low` when their tier ladder supports it.
3. **Scale the `max_tokens` ceiling with input size and thinking state** (always
   clamped by the model's `output_limit` and one third of its context window):
   - **Continuous naming**: `512` when thinking is disabled; `1024` (≤ 2,000
     chars) or `2048` (> 2,000 chars) when thinking remains active.
   - **Session summaries, manual suggestions, and automatic followups**: `768`
     (≤ 2,000 chars) or `1024` (> 2,000 chars) when thinking is disabled;
     `2048` / `4096` when thinking remains active.
   - **Git commit-message generation**: `1024` / `2048` / `4096` across small
     (≤ 5 files and ≤ 200 lines), medium (≤ 15 files and ≤ 800 lines), and large
     staged diffs when thinking is disabled; `2048` / `4096` / `8192` when
     thinking remains active.

When an active naming or suggestion request fails, one bounded evidence line is
appended to `~/.clat/utility-log.jsonl` and the frontends show the same
failure text. That text is a CLAT-owned category code — for example
`request failed (server)`, `request failed (transport)`,
`empty response (finish max-tokens)`, or `cancelled` — never the provider's
error body: response bodies from the network are untrusted input, so they are
classified by CLAT's own stable error taxonomy instead of being copied,
truncated, or echoed. The log records no credentials and no conversation
text, is serialized across writers, and rotates to `.1` once it exceeds
256 KiB; if rotation itself fails the line is dropped so the log stays
bounded. Naming never blocks the run and never retries in the background. Cancellation or Host
closure revokes final publication, including diagnostic writes from late replies.

#### Model activation (5-hour quota windows)

Under **Settings → Capabilities → Smart assistance** (alongside **Model handoff**), **Model activation** lets
the shared Host keep 5-hour quota windows started for selected built-in vendors that
carry a 5-hour rolling/periodic window (currently GLM Coding Plan, Kimi Coding Plan,
OpenCode Go, MiniMax M Plan and VA Token Plan — MiniMax since 2026-12-04 through the
official `GET /v1/token_plan/remains` quota endpoint. Before that window has
actually opened, MiniMax answers with a full five hours whose end slides
forward on every refresh; CLAT treats that full unused span as not started
and still sends the activation request. Once the window is open the countdown
comes back even if the usage counters stay at zero. GLM, MiniMax and VA each have
two entries and two key slots. The activation list offers only the entry currently
chosen in model settings; a key already saved on the other entry stays in that slot
and is not listed until that entry is the chosen one. VA quota is read through the
Volcengine control-plane `GetCodingPlanUsage` (Coding) or `GetAFPUsage` (Agent) after
the owner approved collecting account Access Keys in **Settings → Authorizations**;
both entries share that Access Key. DeepSeek
is balance-based, while Qwen Token Plan and Hy Token Plan are monthly plans; future
5-hour vendors with a quota endpoint appear automatically).

You configure two choices:

1. **Activation mode**:
   - **Off** (default): no background activation requests are sent.
   - **Automatic activation**: watches the selected vendors' 5-hour quota windows and,
     once a window expires or has not started, sends a minimal background prompt
     (`测试，无需回复`) without tools, system instructions, or session history so the
     5-hour countdown starts automatically. Successful activations enter a cooldown
     window so provider quota cache lag cannot cause repeated sends.
     OpenCode Go reports a provisional reset five hours ahead before the window
     starts. CLAT confirms that this time moves between fresh quota reads before
     treating the window as unstarted.
   - **Scheduled activation**: checks on the hour starting from local `00:00` every
     **1, 2, 3, or 4 hours**. When CLAT can read the vendor's 5-hour quota and sees
     the window is already counting down, it skips sending.
2. **Model vendors**: choose which configured 5-hour vendors participate. A vendor
   with two entries can be selected only for the entry currently chosen in model
   settings. Each vendor automatically uses its lightest built-in flash/companion
   model (for example, `glm-5.3-flash`, `kimi-for-coding`, or `deepseek-v4.1-flash`
   on OpenCode Go) without requiring manual per-model selection.

Project instruction loading can be disabled with `builtin.project_instructions`
in the same restart-based configuration. This stops automatic AGENTS.md and
CLAUDE.md discovery and injection, including old header source restoration.
Historical content remains, and explicit file reads remain ordinary tools.
Permission, retained Plan and retained Task constraints continue to apply.
Native image inspection can be disabled separately with `builtin.view_image`;
this does not change image input, historical attachments or model vision settings.

### WeChat remote control

The optional WeChat frontend uses the official iLink bot API from the same
`clat serve` process. It is disabled by default. Stop any running CLAT process,
then bind the machine, authorize one WeChat user, and start the host explicitly:

```bash
clat wechat bind                 # scan and confirm the QR code in WeChat
clat wechat pair                 # prints a one-time six-digit code
# In the bot chat, send the standalone message: /pair <code>
clat wechat status
clat serve --im wechat
```

Binding stores the bot credential locally in `~/.clat/im.json` with private
file permissions, but authorizes no sender. The pairing code expires after 60
minutes, succeeds once, and rate-limits repeated failures. You can replace a
confirmed binding with `clat wechat bind --replace`. To revoke the credential,
every paired user, chat mapping, cursor, and delivery receipt together, stop
serve and run `clat wechat unbind --confirm`. In Workbench, **Settings →
Integrations → Remote** shows binding status and activity counts for WeChat,
Feishu, and Telegram together. Select **WeChat** to scan a binding QR code,
create a pairing code, or manage that channel’s authorized users. **Refresh**
updates all channel summaries and the selected user list. Existing WeChat
settings links select WeChat in the shared panel. Feishu and Telegram help
links select their channels the same way. On Remote, **Help for this page**
follows the channel that is selected.

After pairing, use these standalone chat commands:

- `/new` arms a new CLAT session; the following text or image message
  materializes it and creates the durable chat-to-session mapping.
- `/status` reports whether the chat is mapped and whether a run is active.
- `/stop` cancels only the active run owned by this mapped chat.
- `/help` lists the commands.

Ordinary text enters the same typed prompt and journal-admission path as the
TUI and Workbench. A message arriving during this chat's run uses the same
in-run steering semantics. PNG and JPEG images are downloaded only from an
official Weixin HTTPS media host, decrypted, validated, staged as short-lived
input, and then pass through the normal attachment admission limits. Text that
looks like a path or URL grants no file authority.

Replies, selected run status, typing state, and permission requests are
projected back to the paired chat. Remote notices use the Host terminal language
when rendered; an explicit `--lang` or `CLAT_LANG` retains its usual precedence,
and otherwise a saved terminal language change applies to subsequent notices.
There is no separate remote-user language setting. The queue retains at most 128
Unicode-safe chunks; under backpressure it keeps the newest chunks and the next
text reply reports how many older status chunks were dropped. Chat mappings,
the poll cursor, and replay receipts survive a graceful restart. An invalid
iLink credential cancels an active run owned by that WeChat channel, clears the binding fail-closed, and
requires a new QR binding. See [Permissions](permissions.md#wechat-approval)
before approving tools from a phone.

### Feishu private-chat text

The optional Feishu frontend is a China-site long connection for one enterprise
self-built app. It is separate from the WeChat iLink bot and it does not use a
public webhook. In the Feishu console, enable the bot, grant
`im:message.p2p_msg:readonly` and `im:message:send_as_bot`, and publish a
version whose availability includes your own account. Leave external sharing
off. Leave event subscription unset until this computer is receiving.

In the desktop app or the workbench, open **Settings → Integrations →
Remote**, select **Feishu**, and enter the App ID and App Secret. Saving
does not authorize a user. Then choose **Start receiving**. That running
background keeps the Feishu connection; the window can be closed. **Stop
receiving** disconnects it. The choice is remembered in the `feishu` section
of `~/.clat/im.json`. Opening CLAT again connects by itself when receiving
was left on. A desktop **Quit** leaves the background running, so the
connection stays up. **Stop shared background** ends it until the next time
that background starts.

After **Start receiving** is on, save “使用长连接接收事件” in the Feishu
console and add `im.message.receive_v1`. Create a pairing code and, in the
bot private chat, send the standalone message `/pair <code>`.

Workbench Help walks through the same setup as **Create a Feishu bot**
(`#/help?topic=feishu`). **Go to this feature** opens Remote and selects
Feishu. The WeChat guide stays on iLink and the QR binding.

`clat feishu bind` asks for the same App ID and App Secret on two ordinary
lines and stores them as plaintext strings with the same 0600 atomic write
used for vendor API keys. `clat serve --im feishu` turns on the same switch.
`clat serve --im wechat` and `clat serve --im telegram` do not open the
Feishu connection for that process. Switching channels clears any displayed
pairing code or credential draft.

```bash
clat feishu bind
clat feishu pair
# In the bot private chat, send the standalone message: /pair <code>
clat serve --im feishu
```

This slice accepts only `https://open.feishu.cn` and a private-chat text
message from a user. Group messages, bot messages, and every other message
type are discarded with no reply. After pairing, `/new`, `/status`, `/stop`,
`/help`, and the approval messages match the WeChat commands above. There is
no image path. An invalid app credential cancels a run owned by the Feishu
channel and clears only the Feishu section. `clat feishu status` reports the
binding, `clat feishu bind --replace` replaces it, and
`clat feishu unbind --confirm` removes it.

### Telegram private-chat text

The optional Telegram frontend is a long poll for one bot token. It is
separate from WeChat and Feishu, and it does not use a public webhook. In
Telegram, open BotFather, send `/newbot`, and copy the token it returns.

In the desktop app or the workbench, open **Settings → Integrations →
Remote**, select **Telegram**, paste the token, and save. Saving does not
authorize a user. Then choose **Start receiving**. That running background
keeps the Telegram connection. Feishu can stay on at the same time: with no
`--im` flag, every saved **Start receiving** switch connects. **Stop
receiving** disconnects only that channel. The choice is remembered in the
`telegram` section of `~/.clat/im.json`. A desktop **Quit** leaves the
background running. **Stop shared background** ends every connection until
the next time that background starts.

Create a pairing code and, in the bot private chat, send the standalone
message `/pair <code>`. Group chats, channels, and every non-text message
are discarded with no reply. After pairing, `/new`, `/status`, `/stop`,
`/help`, and the approval messages match the WeChat commands above. One
project still has one active run, so a message from another channel cannot
steer the run that is already going.

Workbench Help walks through the same setup as **Create a Telegram bot**
(`#/help?topic=telegram`).

`clat telegram bind` asks for the token on one line and stores it as a
plaintext string with the same 0600 atomic write used for vendor API keys.
`clat serve --im telegram` turns on the same switch and does not open
Feishu or WeChat for that process. `clat serve --im wechat` does not open
Telegram and does not clear its saved switch.

```bash
clat telegram bind
clat telegram pair
# In the bot private chat, send the standalone message: /pair <code>
clat serve --im telegram
```

This slice accepts only `https://api.telegram.org` and a private-chat text
message. An invalid token cancels a run owned by the Telegram channel and
clears only the Telegram section. `clat telegram status` reports the
binding without printing the token, `clat telegram bind --replace` replaces
it, and `clat telegram unbind --confirm` removes it.

### ATLink remote sync

The optional ATLink integration natively embeds the open ATLink v0 reverse-dial
client (`atlink-core` / `atlink-client`) inside `clat` without requiring Node.js
or port forwarding. Bind once via `clat link bind` (defaults to
`https://link.at.cn`; pass `--hub-url <URL>` for self-hosted Hubs) or in
**Settings → Integrations → Remote → ATLink**, verify the 8-character security
code (`short_sas`) on both screens, and turn on **Start receiving** (or run
`clat serve --im atlink`). Remote turns stream live into local CLAT Web,
Desktop, and `clat attach` TUI sessions with dual-surface first-response-wins
tool approvals. See [ATLink remote sync](atlink.md) for the full workflow,
storage isolation (`~/.clat/atlink/`), AAL-2 key anchoring, and revocation
behavior.

### Running serve continuously

`clat serve` owns one project and the local `~/.clat` storage root for its
complete lifetime. A second CLAT process using that storage root fails with
`another CLAT process holds this storage root; close it first`, even when the
two processes request different ports. Keep the working directory and `HOME`
stable across restarts so the process reopens the intended project, sessions,
credentials, and browser token.

Ctrl-C and, on Unix, SIGTERM/SIGHUP all enter the same graceful shutdown path:
the server stops accepting requests, cancels the active run, drains bounded
connection/work queues, closes the Application, and flushes its journal before
exiting. A second signal is an emergency hard exit and does not promise those
steps. Service managers should therefore send SIGTERM and allow a shutdown
grace period instead of using SIGKILL.

For a simple foreground session that survives a terminal disconnect:

```bash
tmux new-session -s clat-serve 'cd /absolute/project && exec clat serve'
# Reattach later with: tmux attach -t clat-serve
```

Append `--im wechat`, `--im feishu`, or `--im telegram` to the tmux, launchd,
or systemd command only after that channel's binding and user pairing are
complete. Only one `--im` backend can be selected. It starts that channel and
leaves every other saved switch unchanged. With no `--im` flag, a desktop
background connects each Feishu or Telegram switch that was already left on.

On macOS, save a user LaunchAgent such as
`~/Library/LaunchAgents/io.artec.clat.serve.plist` with absolute paths:

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN"
  "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>io.artec.clat.serve</string>
  <key>ProgramArguments</key><array>
    <string>/absolute/path/to/clat</string><string>serve</string>
  </array>
  <key>WorkingDirectory</key><string>/absolute/project</string>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
  <key>StandardOutPath</key><string>/absolute/log/clat-serve.log</string>
  <key>StandardErrorPath</key><string>/absolute/log/clat-serve.err</string>
</dict></plist>
```

Load it with `launchctl bootstrap gui/$(id -u)
~/Library/LaunchAgents/io.artec.clat.serve.plist`. Stop it gracefully with
`launchctl kill SIGTERM gui/$(id -u)/io.artec.clat.serve` before changing the
project or configuration.

On Linux, a user service at `~/.config/systemd/user/clat-serve.service` can use:

```ini
[Unit]
Description=CLAT local serve host

[Service]
Type=simple
WorkingDirectory=/absolute/project
ExecStart=/absolute/path/to/clat serve
Restart=on-failure
KillSignal=SIGTERM
TimeoutStopSec=30

[Install]
WantedBy=default.target
```

Run `systemctl --user daemon-reload && systemctl --user enable --now
clat-serve.service`; inspect it with `systemctl --user status
clat-serve.service`. These examples intentionally keep daemonization outside
CLAT: the binary remains a foreground process with one explicit lifecycle
owner.

### Security boundary

- The listener is IPv4 loopback-only. There is no `--host` option.
- The default token is created once at `~/.clat/web-token`, stored as a normal
  `0600` file, and reused across restarts.
- `--rotate-token` atomically replaces it and revokes previously paired
  clients after the new server starts listening.
- Long-lived credentials never appear in URL queries, cookies, manifests,
  assets, logs, journals, or new browser storage. Script clients retain
  `Authorization: Bearer <token>` support.
- Local access is automatic when Host is exactly `127.0.0.1:<bound-port>` or
  `localhost:<bound-port>`, Origin is absent or equals `http://<Host>`, and
  Sec-Fetch-Site is `same-origin`, `same-site`, or `none`. Missing Fetch Metadata
  is accepted only when Origin is absent (local command-line clients), except a
  WebSocket upgrade whose Origin equals `http://<Host>`. Browsers send that
  Origin and omit Sec-Fetch-Site on the handshake.
  Cross-site requests and mismatched Origins are rejected even with credentials.
- Other authorities require a valid Bearer credential or an unexpired signed
  browser session bound to that exact authority. This reserves a remote access
  gate; it does not add a remote listener or a `--host` option. An SSH-forwarded
  loopback connection is treated as local; only forward it to trusted users.
- No CORS headers are emitted. The shell CSP permits the public catalog at
  `https://pi.at.cn`; catalog requests omit credentials. Generated renderer styles
  are allowed for terminal/editor layout and font application; scripts remain
  same-origin only, with inline scripts and eval blocked.
- The credential grants the entire API. This is a single-user boundary;
  local processes are trusted, rather than authenticated as separate users.

`POST /auth` silently establishes a local browser session. Remote pairing
accepts an operator-supplied credential in Authorization and exchanges it for
an authority-bound, 30-day HMAC-SHA256 session cookie: HttpOnly, SameSite=Strict,
host-only, and separately named per port. The cookie contains no original
credential. Rotation revokes remote sessions; local access recovers silently.
Old browser localStorage credentials migrate once and are removed after a
successful exchange. Explicit `invalid_credentials` errors clear legacy
credentials; an ordinary unauthorized/policy error retains them and retries.
Credentials for remote access must be delivered privately out of band, never
in a URL. Remote TLS/Secure-cookie deployment remains a separate feature.

Static navigation through localhost redirects to 127.0.0.1, preserving the
workspace selector and discarding credential query parameters. Both spellings
enter automatically. `clat serve` opens the clean URL in the system default
browser; `clat host start [--trust] [--no-open]` opens only when it starts a new
host. Automatic TUI host startup does not open a browser. SSH, CI, and detected
non-graphical sessions suppress the handoff; opener failure falls back to the
printed URL. Use `--no-open` for supervised services.

### Web workbench

In Web, PWA, and Desktop, assistant replies cite a project file or HTTP(S)
address with a short description in the reply language. That description is
the visible text; the path, optional line, or URL is the destination. For
example, `[Architecture notes](./docs/architecture.md:42)` opens the verified
file at line 42, and `[Local preview](http://localhost:3000/)` opens the
browser. Hover to see the destination. Right-click, or press
Shift+F10 on a focused link, for open and copy actions. Explicit paths outside
the current project offer a copy action. Project navigation uses the same
file access checks as the editor.

A bare filename stays as written. Recognized raw addresses and verified
paths still open their actions menu on a primary click. Use a Markdown link
with an angle-bracketed destination for a path with spaces, such as
`[Report](<./reports/weekly report.md>)`. A loopback address such as
`localhost:3000` points to the device running the browser. If the Host runs
elsewhere, use an address reachable from your device.

In Web, PWA, or Desktop, open the composer's **+** menu and choose **Share
conversation content** under **Add content**. Choose another active or archived
conversation in this project, then select all turns or the most recent N turns.
The composer shows the source title, turn count, and character count. You can
remove any reference or send the references on their own. If the source changes
before sending, refresh its preview and submit again. You can edit the text of a
queued message without changing its frozen quotation. Returning a queued message
to the composer restores removable references and previews them for the next send.

In the standalone and Host-connected TUI, use `/share-session` or
`/share-session N` to open the picker. Use `F2` to switch between active and
archived conversations. Use `/share-session list`, `/share-session remove N`,
or `/share-session refresh N` to manage references by their position in the draft.

Sending quotes the selected user messages and final assistant responses and
records them in the destination message. The quote excludes reasoning, tool calls
and results, approvals, question records, and internal context. It is historical
data, and permissions follow the current conversation. The source stays read-only.
The selected range is included in full, subject to the existing Host HTTP body
(8 MiB), native client event frame (16 MiB), journal record or decoded frame
(64 MiB), and serialized model request (32 MiB) limits. The provider limit is
checked against the complete request when the run builds it, including other
context and attachments. An oversized provider request fails the run and keeps
the admitted message in the destination history.

The toolbar and fixed navigation share one application background. Rounded content
surfaces distinguish the active page and optional right work area without frame
divider lines. The conversation map appears only when the message column has
enough room; opening a list or work area can hide it even in a wide window. Its
outline and navigation remain available when space returns.

The permanent global navigation opens conversations, resources, tasks, history,
extensions, settings, and help. The project/session list can collapse within
Conversations; global actions remain available. Settings, tasks, history, and extensions
use full content pages. Moving between these pages preserves the current conversation,
its reading position, and unsent text in this browser page. Back/Forward and hash routes
return to the corresponding function page. Reloading restores the saved composer draft.
The right work area is independent of the content page. Files, changes, or tasks
opened there remain available while visiting resources, tasks, search, extensions,
settings, or help. Its project/conversation scope is shown explicitly. Closing and
reopening it preserves the selected review; quoting a file returns to the retained
conversation draft. Narrow windows use an overlay beneath the global toolbar.

Scrollbars in lists, conversations, the work area, and nested Markdown tables or
code blocks appear during scrolling or pointer/keyboard interaction and hide
after about 1.2 seconds of inactivity. Modern clients use native scrollbar colors for consistent show/hide behavior. Their space stays reserved, so hiding them
does not move the content. Dragging keeps the scrollbar visible; high-contrast
system modes retain visible scrollbars.

Settings lists the following categories in navigation order.

| Group | Categories |
| --- | --- |
| Workspace | General & appearance, Projects, Terminal, Git |
| Capabilities | Models, Authorizations, System prompts, Skills, Computer Use, Smart assistance |
| Integrations | MCP Servers, External Agents, Pages and search, Remote |
| Application | About & updates |

Notification preferences are in General & appearance. The composer permission
control opens the session permission selector. Manage model profiles opens Models.

Conversations are grouped beneath their project names. Each project can be
collapsed independently and has a new-conversation action. Recent sessions appear
first. Show more reveals six more at a time. Collapsing a project resets its
list to the initial view. Searching shows all matching session
entries in expanded projects. Active and Archived tabs filter every project's rows
strictly by archive state, including each project's selected conversation. Archiving
or restoring a session moves its list entry to the matching tab while retaining the
open transcript and unsent draft. Within the matching tab, the selected conversation
stays reachable in a shortened list. Paths are available in project tooltips.

Expanding a mounted project reads its session directory without switching the
conversation, starting another event subscription, or loading transcript content.
A saved project that is not mounted requires an explicit open action first.
Clicking a conversation activates its project and uses the normal guarded session
switch. Drafts and running work retain their original project/session ownership.
The current project's session rows provide a more-actions button and a right-click
menu, also accessible with Shift+F10; other projects' rows open the corresponding
conversation so its full actions are available there. The current session can be
renamed from that menu.
Create conversations with the plus button beside their project. The toolbar owns
the project-list toggle; the list header has no duplicate collapse control. The
toolbar wrench opens the tools menu, with its name available on hover and to
assistive technology. Tools, conversation search and the extension-area toggle
share consistent outline icons and button sizing. Agent markers align with the first visible content row,
including collapsed reasoning summaries.
The first navigation button combines the CLAT brand mark with Conversations;
it uses the supplied vector mark, with a white glyph on the official `#0c416f`
background when selected. There is no separate logo/home button; the unselected
mark follows the current theme. Navigation glyphs use optical sizing to balance
their different shapes and internal whitespace, with consistent stroke weight.
Conversation action menus in both the toolbar and session list share the Tools
menu's icon-and-label rows, popup sizing and theme treatment. Toolbar popups keep
a small inset from the content's rounded edges; list popups anchor to their own
button and stay within the viewport.
Click the same three-dot button again to close its menu, or click outside it.
The workbench uses neutral grayscale surfaces, text and borders in both themes.
CLAT's `#0c416f` brand blue anchors primary buttons and the selected brand mark;
blue foreground accents are lighter in dark mode for readability. Green denotes
success or added changes, rather than ordinary backgrounds or feature identity.
The base stylesheet owns the palette so feature pages and overlays share it.
Feature-page navigation does not automatically focus a content control. Keyboard
users retain navigation focus and can Tab into the page.
The application toolbar shows the current
project and content page (or conversation title), application-local Back/Forward,
conversation actions, and the global work-area toggle. Its list button toggles the
project/session list within Conversations; on phones it opens the drawer. Session rows keep their own
more-actions menu. Phone drawers
always show session titles, even if this browser last used a collapsed desktop rail.
If a background snapshot closes a stale session menu, keyboard focus returns
to that session's current row rather than a detached element.
The composer model picker shows the current route's provider beside the model
when the Host identifies it. It exposes the route's host-reported thinking
intensities; models without adjustable thinking show a disabled control.
You can adjust thinking intensity during a run. The saved setting applies to
the next run, and the current run keeps the intensity it started with.
Its clickable width follows the model/intensity label, bounded on narrow screens
with an ellipsis so it stays separate from Send and Stop. On phones, the menu
opens above the composer and scrolls within the available viewport height.
The right work area starts closed and remembers its visibility. Its overview shows
core Plan/Goal facts, todos, and attachments from currently loaded messages. Files,
workspace changes, captured operations, and current run tasks open beside the
conversation. The overview does not claim to be a complete session materials index.
The work area can be resized on desktop; dragging the right edge of the
conversation project list (cursor-only, no divider line) adjusts the shared left
sidebar width across views between 260 px and 360 px (double-click to reset to
280 px). Technical session/model/MCP details remain
available under Session details. Context inspection adds a read-only breakdown to the conversation
without sending the composer draft or making a model request.

The composer **Add** menu groups image attachments, project file references,
Plan Mode/Goal details, command/skill discovery, and extensions. Plan Mode changes
the core policy while idle; it never sends the ordinary draft. `exit_plan_mode`
requests render their existing plan text as an expandable card with copying and raw
parameters. Tool completion, user approval, todos, and Goal execution retain their
separate meanings.

Pending questions and approvals appear above the composer. They can be collapsed,
restored, or switched without losing custom answers or the ordinary draft. The origin
action returns to the request's transcript or scheduled-task location. Scheduled
requests also mark the task-center entry. Answering still uses the original request
identity and first-answer-wins Host protocol; no UI action grants extra permission.

The composer recalls the **current session's committed prompts** with the arrow
keys. `↑` steps from newest to older, `↓` steps back, and the `↓` past the
newest entry restores the untouched draft exactly (including CJK and line
breaks). The list comes from the same journal-derived
`workbench.info → session.recent_inputs` authority as the terminal (bounded to
the most recent 50, oldest first), so prompts committed from the TUI are
recallable here and vice versa after the next snapshot. Boundaries follow the
caret's **visual line** — soft-wrapped rows count: arrows move within the body
first, and history triggers only when the caret sits on the first visual line
(`↑`) or the last visual line (`↓`) with no active selection; IME composition
and the open command/skills picker always keep the keys. While browsing, a
duplicate snapshot never disturbs the cursor, and genuinely newer commits
arrive by value-anchoring the cursor so the pre-browse draft stays recoverable
past the newest entry. Queued steering joins the list only after the host's
durable claim, slash commands and failed submissions never do, and nothing is
written to browser storage.

The conversation is the default reading space: details start closed in a new
browser, while an existing desktop open/closed preference is respected. Phone
drawers start closed. Neutral controls and a restrained warm-gray light / dark
palette keep answers prominent; body text and tables are 14 px, and fenced
code is 13 px. Wide tables and code scroll within their own containers.
The permission control remains visible next to the composer tools; Plan, Goal,
run status, attachments and cancellation retain their existing behavior.

Appearance offers **User bubbles** (default) and **Single column** for comparing
role layouts on the same conversation. **Work summaries** (default) keeps the
conversation body focused on prose: internal thinking, tool calls, retries and
trace notices stay folded behind each round's single expandable elapsed-time
header while the round is running as well as after it completes. Natural-language
progress updates emitted by the model stay visible while the round is running
(with inline reasoning hidden), and the current-action label below the
conversation shows the active phase or tool with a text-only spotlight. A spinner
identifies the running session in the project list; reduced-motion settings keep
status text readable without animation. At the actual terminal event, intermediate
progress updates join the round's process fold behind the elapsed-time chevron
and the last nonempty answer stays visible. Click the round header at any time —
while running or after completion — to inspect intermediate explanations,
reasoning, retries and tool records; each tool's arguments and output retain
their own disclosure. Known tools have action SVG icons, while unknown external
tools use the generic icon. **All steps** keeps both running and completed
processes open.

User inputs (including steering), approvals/questions, plan cards, permission
refusals, failed tools on non-completed turns and non-completed turn endings
stay visible. Display toggles preserve message identities, content and order;
they do not change events or permissions. The elapsed clock stops on completion
or disconnection. Historical message-based durations are approximate; missing
timestamps remain unknown. Display settings are browser presentation
preferences, and per-round toggles remain in the current conversation view.

The conversation map contains one navigation mark per round rather than per
model/tool step. A round is added when its question is admitted, before the
round finishes. While it is still running, the hover preview uses the first
reply; when the round finishes, that preview becomes the final answer.
Assistant text emitted in a step that also calls tools is progress commentary:
it stays visible as live prose while the round is running, folds into the round's
process once the round completes, and never becomes the round's final answer.
Selecting a mark goes to that round's first message. Scrolled to the latest
message, the map marks that round even when a short round leaves the previous
one visible above it. Find and exact message navigation
expand hidden process content as needed. Compaction has its own expandable row
with the context summary and any available journal range, distinct record count
and source-token estimate. These statistics come from existing compaction facts;
missing legacy fields are omitted, and no current usage is substituted.

Compaction preserves a smaller working context; it does not independently verify
task completion. Keep critical requirements, pending approvals and acceptance
evidence explicit during long tasks. A request can still be refused when protected
user input and the newest complete tool exchange alone exceed the model's capacity.
That refusal must not silently drop the input or replay a tool. Provider-specific
long-task validation is described in [Live validation](live-validation.md#synthetic-long-task-reliability-campaign);
it is separate from deterministic safety and replay tests.

The embedded zero-build PWA has a fixed navigation rail, a content area and an
optional right extension area. Conversations own their project/session list and
message detail as a nested workspace. Resources, Tasks, Search, Extensions,
Settings and Help replace that content page; they never retain the conversation
list beside them. The list toggle belongs to Conversations. On narrow screens
its list and the optional right work area become drawers.
Resources reuses bounded project-file search, preview and checked snapshot
quoting. It also lists attachments from the currently loaded conversation
messages, not an all-session persistent library. Quoting a file returns to the
conversation and appends to the retained draft.
Browser storage retains presentation preferences and unsent composer drafts.
Authentication uses a private HttpOnly session cookie. Session content, run state, permission mode, model state,
and MCP facts are rebuilt from authenticated snapshots, journal replay, and
live events.
Assistant replies and reasoning render a safe Markdown subset (headings, lists,
tables, quotes, fenced and inline code, emphasis, links, and rules) during
streaming and on completion. Raw HTML and remote Markdown images are never
interpreted, and only HTTP(S) links become clickable.

The composer saves unsent text and ordered images on this device by Host
storage root, project and session. Switching back, reloading the workbench or
restarting Desktop restores them for the same browser or Desktop profile.
A project also has a draft for a conversation that has yet to send its first
message. The draft follows that conversation when it gets a session ID.
Restoring a draft never sends it. Once the Host accepts a submission, the
composer clears the accepted content and preserves newer edits. A submitted
attachment must finish its admission receipt before switching.

Settled replies and fenced code have **Copy reply** / **Copy code** actions
that copy their original text, including Markdown/code line breaks. Selecting
body text exposes **Quote selection**, which appends an editable quote without
replacing the current draft. Opening a link’s context menu dismisses the quote
action until a new selection gesture. Clipboard failures are reported on the button.

The PWA `/` picker shares the structured command/skill catalog and fill-only
keyboard behavior above. Model, permission, resume, rename and compact entries
instead navigate to their existing controls; choosing them does not perform
the action. IME composition and pasted paths do not submit a candidate.

Use the conversation's Find button or Ctrl/Cmd+F to search original user/agent
body text. Enter/Shift+Enter and the arrow buttons visit matches; **Earlier**
reads one older page. The compact search panel opens beneath the toolbar,
using the same right inset as the Tools menu, and stays within the window.
Its toolbar gap matches the Tools menu. Bottom spacing accounts for the input
row's own inset so the first and last lines have balanced visual breathing room. Conversation toolbar controls are ordered Find,
Tools, Help, and Workspace toggle. The panel closes when Find is clicked again,
when clicking outside it, switching views, or with Escape. Clicking Find leaves focus in place;
Ctrl/Cmd+F focuses the search field for immediate typing. The scope label says whether
earlier messages remain unloaded. Prefix pages and streaming tokens preserve
the selected message; the preview shows the exact source occurrence. This is
not cross-session full-text search. Sidebar search only filters session titles
and IDs, not their message content. Both frontends display up to 2,000 matches.

The header **Tools** menu groups Workspace changes, Captured operations, Files,
Plan / Goal, Tasks and Help without crowding the reading surface.

Open **Help** in the workbench sidebar to search the in-app guides. The
page-specific help action opens the guide for the current tool or settings
page. Guides include steps for sharing conversation content, opening links in
replies, transferring DSH timelines and setting up Skills, MCP, external
Agents and Computer Use.

**Workspace changes** opens a file list and loads a selected file's
staged/unstaged diff on demand. It shows current project working-tree facts,
including pre-existing user edits and changes left after failed/cancelled runs;
it does not attribute them to this agent or turn. Refresh after further edits.
Git is optional: missing Git, a non-repository project and a failed query are
explicit states, not “no changes.” Staging, committing and the other Git
operations come from the Git tool this view hosts (see the development tools
below); the read-only review queries described here keep their limits.
The list is capped at 500 files (with a truncation label); Git output is bounded
to 512 KiB for status and 128 KiB per patch, with a three-second child-process
deadline and only one review query in progress. Untracked text previews use the
same 128-KiB limit; binary/conflict/submodule and oversized results explain the
fallback. Symlink untracked previews and paths outside the project are refused.
External diff, textconv, fsmonitor and configured clean/process filters are
disabled for review, as is lazy object fetching; incomplete repositories may
therefore report an error rather than trigger a fetch.

**Captured operations** is a separate, session/turn-owned native-file ledger.
It distinguishes the pre-operation baseline (including your existing dirty
edits), captured native result, and current disk identity/content check. It
covers relative-path `write_file`, `edit_file` and native patch commits only:
shell/MCP writes, absolute paths, directory creation and external effects are
not undone or attributed. Empty capture does not prove no workspace changes.
Records survive failed/cancelled runs and restart. Files are limited to 1 MiB
of UTF-8 text per baseline/result; binary baselines are refused. An unfinished
follow-up write preserves the last confirmed result separately from its intent.
There are limits of 100 files and 16 MiB serialized record per turn; capture
persistence failure refuses the native commit rather than proceeding without evidence.

**Restore captured files…** requires confirmation and an idle host, and is
unavailable in Read Only mode. The host rechecks the ledger revision, path,
identity, metadata and content before each restoration. Conflicts stop the batch;
partial results are persisted, and retries skip already restored entries.
Recovery never overwrites a new occupant: it detaches and checks the captured
file, then publishes into an absent name. Private `.clat-restore-*` directories
retain recovery bytes; no automatic cleanup deletes them. Interrupted or racing
non-cooperating edits may require manual inspection of that reported directory.
This is not an atomic multi-file transaction or a general undo of a run.

**Files** searches the current project (100 results; at most 10,000 entries,
depth 32 and a 200-ms scan budget). Preview is UTF-8 text, up to a 256-KiB prefix
and 200 lines. Binary/non-UTF-8 files use an explicit unsupported state; images
retain the existing attachment workflow. All symlink components, traversal,
the actual configured CLAT storage tree (even if nested inside the project),
private recovery paths and common secrets such as `.env`, `.pem`, `.key`
and SSH keys are refused. This exclusion list is not comprehensive secret
detection: check file contents yourself before quoting them.
The preview carries a project-relative path, range, read time and version.
**Read / recheck** refreshes it; **Quote snapshot to draft** rechecks the version
and appends an editable fixed text snapshot (at most 32 KiB) without replacing
your draft. Later file changes do not update that quote at send time. Narrow the
range for larger files; PDF/Office/video parsing is not provided.

Session menus provide **Pin**, explicit **Archive**, and **Restore**. Organization
is saved by the core for the workspace and shared with TUI; it is not a browser
hide preference. The **Active / Archived** tabs switch the recoverable session
lists; arrow keys and Home/End move between tabs without changing the conversation
or draft. The project header's arrow opens project selection. Archiving
retains chat; archiving the currently open conversation starts a fresh,
lazily materialized one, while archiving another row keeps the current
selection. Archived conversations accept no new messages — restore one before
continuing it. Organization is unavailable while a run/compaction owns the
session. TUI `/resume`: P toggles pin. A archives an idle conversation and clears its pin. If the conversation has an active turn, A again confirms stopping it and archiving the conversation. Esc dismisses the confirmation. F2 switches the
archived list, A restores an archived entry, and D twice deletes an archived
entry (archived list only). `/` filtering takes precedence.

Deletion exists only in the archived domain. In the web workbench an archived
row's menu offers **Delete archived conversation…** with two confirmations —
the second names the conversation's title; in the TUI archived list press D
twice. A delete removes that conversation's whole stored history permanently;
only archived conversations can be deleted, and a conversation quoted by
another conversation's frozen session-share is refused with the quoting
titles named. Deleting the archived conversation you are currently browsing
is the normal path — it succeeds and starts a fresh conversation.

**Tasks** reads only the selected current run generation's ProcessService
commands, running/completed status, exit code and bounded stdout/stderr/PTY
tails (16 KiB each). Refresh explicitly; consumed entries may disappear on the
next spawn, and run cleanup/restart removes all entries. No cross-run history,
background jobs, stdin or process-specific cancel controls are added. Viewing
logs does not consume the tool's output cursor or extend a process lifetime.

**Help** opens the contextual, searchable guides described below; online page
notification controls remain in General & Appearance settings.
Notifications are off by default and require a user click plus browser permission;
completion, failure, approval and questions come only from live host facts and
are deduplicated in this page. Focused pages use inline status; notifications do
not include prompt/file text. There is no Web Push or closed-browser delivery,
and mobile/background browser restrictions apply. **Latest messages** returns
from older text to the bottom; Find remains available on mobile. The project-name
area links directly to project selection. Browser Ctrl/Cmd+L and IME keys are
not repurposed.

The active model is chosen from the compact picker immediately before **Send**;
built-in presets and saved profiles share that next-run menu, while write-only
preset keys may be supplied there. Workbench settings retain profile creation,
editing, and deletion, but no longer hide the everyday model switch among
configuration controls. Running requests keep the route they started with.
That route's vendor and model name are included in what the model reads, using
the same preset and custom-route rules as the terminal.

The workbench supports streaming responses, tool cards, approvals, new/switch/
rename session actions, permission-mode changes, cancellation, in-run steering,
and manual history compaction. The Session inspector's **Compact history**
button starts the same core compactor as `/compact`; while it is active the
composer and session mutations are locked, and the button becomes a cancellation
control. Completion is journal-backed and therefore visible again after reload.
Full Access requires both a UI warning acknowledgement and the protocol
confirmation described in [Permissions](permissions.md).

Tool cards pair by call id exactly like the TUI: one card per tool call,
opened at the request position and settled in place when the result arrives
(arguments and output on the same card; `Failed`/`Denied` states and the
permission notice stay visible). Duplicate or late request frames reuse the
same card instead of opening a second one, and a result that arrives without
a usable call id (or before its request was replayed) still shows a fallback
result card at the finish position — results are never silently dropped.
Successful cards group into the collapsible work summary, while a failed call
moves its card out of the summary so errors are never hidden; a tool failure
never ends the run by itself. Reloads and reconnects rebuild the same
one-card-per-call view from the journal, including during an active run.

When a run settles with observable unfinished todos, the transcript shows the
same honest accounting line as the TUI (`… todos unfinished · task completion
not verified · send a message to continue`); it reappears after a reload, and
the run state under the composer keeps the real terminal state instead of
going quiet. Duplicate terminal notices are deduplicated, and a settled frame
only owns the terminal when no new run has started — a late completion notice
after you already sent the next message never overwrites the active run, and
accounting replies that come back after you switched sessions are dropped
rather than leaking into the new session's transcript.

Conversation history opens on the newest message. The server sends a
message-aligned tail window (50 messages by default), and the workbench loads
earlier pages automatically when scrolling within 512 px of the top. Prepending
keeps the current reading line fixed. A slim map on the right represents every
user and assistant message in the session; hover or keyboard focus shows a
bounded turn preview without Markdown punctuation, and selecting an unloaded
marker fetches earlier pages before jumping. The preview distinguishes your
message in primary text from the agent reply in softer gray. For long sessions it renders only
the visible marker window, while retaining the full scroll range and per-message
positions; the focused map can be browsed with arrow, Page, Home, and End keys.
The map hides on narrow mobile layouts. The composer floats
above the transcript while measured bottom clearance keeps the last message
fully readable.

Informational slash commands use the same core command catalog. `/context`
renders its estimate as a readable multi-line breakdown, including plan, goal,
and memory injection state. The composer shows **Plan** and pins the current
Goal above the input, including paused goals and after reload or session selection.
The browser does not persist workflow authority in localStorage or infer it
from command text. The command bridge adds `memory`, `goal`, and `subagent_status`
result kinds with read-only DTOs and a text `message`; `goal_run` also includes
its confirmation message. `workbench.info` adds `plan_mode_active` and
`goal_armed` booleans. RunEvent vocabulary is unchanged; versioned plan documents
add the ignorable journal extension described in [Storage](storage.md).

The Work mode menu and **Tools → Plans and goals** open the same workflow.
The tool uses the entire list/detail work area: plan revisions, the current goal
and to-dos on the left; the selected document, status and actions on the right.
To-dos remain model-maintained progress, not proof that a goal passed acceptance.

Plan documents have stable IDs, immutable revision text and digests. Approval
binds the exact latest revision; revising an approved plan preserves its old
text and creates another draft. The primary **Approve and execute** operation
saves approval, leaves Plan Mode, waits for the planning worker to settle and
starts or continues a compatible goal in that session. It cannot overwrite an
unrelated unfinished goal or start a second run. Stops cancel a pending handoff;
failed starts keep the document and approved state for an explicit retry.
To replan a goal started in the composer, pause it and enter Plan mode.
When reviewing the new plan, choose **Approve and continue current goal**.
This links the reviewed revision to the paused goal and preserves its objective,
progress and limits. Entering Plan Mode revises the linked plan for an unfinished
goal. After the goal is complete, you can enter Plan Mode for new work in the
same session. Earlier drafts stay in plan history. To continue a particular
draft or revise an approved plan, use **Revise** on its document.
A plan already linked to a different goal cannot be attached through the
continuation action.

In Web and Desktop, choose **+ → Goal**, enter the objective and send it.
The bottom work mode control shows **Goal** while drafting. After sending, the goal strip offers pause,
continue, delete and details. The conversation shows the objective once when
the goal starts. Continuing the goal adds execution progress to that conversation.
Confirm deletion to clear the selected goal while retaining its recorded history.
If that goal is running, deletion also stops its run. The **Plans and goals** view still shows plan documents
and goal progress. Goal controls use typed, session-bound, idempotent Host
operations and goal ID/revision checks. Existing TUI commands and
legacy approval keep their contracts. Plans/goals survive restart, while the
process-local authority to continue execution does not. See [Desktop](desktop.md)
for workspace navigation and manual interaction acceptance.

Model lifecycle and reasoning traces use human-readable labels in the visual
surface (`Model request started`, `Reasoning summary`, and so on). Reasoning is
shown as a compact **Think** disclosure row: while streaming it follows the
latest line with a reduced-motion-aware sweep; once settled it summarizes with
the first line, and expanding it reveals the full trace. The stable
wire event id remains available as diagnostic metadata; the frontend does not
rename or mutate the underlying `RunEvent` protocol. The workbench uses one
consistent inline SVG icon language for actions, tools, traces and panel
navigation, including keyboard and reduced-motion accessibility.

The sidebar's Plugin Index shows a searchable projection of the public
[pi.at.cn](https://pi.at.cn) catalog. The public catalog is a display surface;
its cross-origin GET explicitly omits credentials, cookies, referrer and the
local Bearer token. When the catalog is unavailable, the PWA shows a clearly
labelled built-in preview. The sidebar contains categories, search and extension
results; the optional **Browse extension website (pi.at.cn)** action is available
only in Discover's top toolbar menu. Desktop opens it in the system browser;
the Web client opens a separate tab. The panel installs,
updates and manages packages through the authenticated local host, which owns
signature verification and permission review. The public website cannot install
or remove packages. See [PWA and TUI plugin control](plugins.md#install-and-manage-from-the-pwa-or-tui)
for panel controls and [the signed market workflow](plugins.md#signed-remote-market)
for CLI operations.

The manifest and all asset URLs are credential-free. With the default stable
port and persistent token, an installed PWA survives normal server restarts.
Local access survives credential rotation silently; remote sessions need a new credential exchange. There is no offline data
mode; without a running server the shell cannot load conversations.

Changing the port changes the browser origin. An app installed from the old
port keeps opening that old origin; it is not redirected automatically. Open
the new `http://127.0.0.1:<port>/` in a browser, connect automatically, and
install that origin as a separate app if a standalone window is desired. The
old app can then be removed independently.

### RPC and event contracts

RPC uses `POST /api/<method>` and returns either
`{"ok":true,"value":...}` or
`{"ok":false,"error":{"code":"...","message":"..."}}`. Admission
errors for client-keyed messages add `error.receipt`; clients must follow its
`state` and `retryable` fields instead of guessing whether to resend.

`workbench.info` returns the live method catalog (`methods`), which is the
authority; the families below summarize it and are not exhaustive:

- workbench and sessions: `workbench.info`, `session.*` (list, info, new,
  switch, history, rename, organize, delete, compact, rewind),
  `conversation.stats`, `command.run`, `interaction.catalog`
- `prompt.settings.get` returns the project view, estimates and revision.
  `prompt.settings.save` accepts `expectedRevision`, `scope` (`user` or `project`)
  and an `action` with type `set_enabled`, `reset_override`, `upsert_custom`,
  `remove_custom` or `reset_scope`. It returns the updated view. Reload on
  `prompt_settings_conflict` before editing again.
- runs and input: `prompt.send`, `prompt.suggest`, `prompt.followups`,
  `steer.send`, `run.cancel`, `input.*`, `draft.open`,
  `approval.respond`, `question.respond`
- models, quota and permission: `model.*` (settings, setup, profile, utility,
  preset select/entry/tier, thinking, overrides), `quota.*`, `permission.set`
- project tools: `workspace.*`, `editor.*`, `git.*`, `terminal.*`, `files.*`,
  `operations.*`, `turn.*`, `history.*`, `library.*`, `web.settings.*`
- workflow: `workflow.*`, `tasks.*`, `task.directory`, `jobs.*`, `schedule.*`
- extensions: `plugin.*`, `mcp.manage.*`, `skill.manage.*`, `acp.*`
- remote: `wechat.*`

The host-level `host.*` and `workspace.*` methods are listed under
[Multiple projects in the web workbench](#multiple-projects-in-the-web-workbench)
below.

`workbench.info` is lightweight: it returns project, active-session, model
(including all five typed override states), permission, MCP, capability,
active-run, and active-compaction summaries without loading a transcript or
returning credentials. `session.recent_inputs` inside it is the active
session's bounded (50, oldest first) committed user prompts — the shared
input-recall authority for the TUI and PWA composers; it never includes slash
commands, unadmitted drafts, or another session's text.
`session.compact` accepts `{"action":"start"}` (the
default) or `{"action":"cancel"}`. It is mutually exclusive with a run and a
second compaction, and reports progress through `notice` frames rather than
holding the RPC request open.
`model.overrides.set` changes exactly one allowlisted override with
`{"field":"output_limit","state":"inherit|set|clear","value":...}`;
`value` is required only for `set`, and credentials are never accepted.
During an active run, `thinking_level` can be saved for the next run. Other
overrides return `busy`. Only one run is active at a time, so `prompt.send`
returns `busy` if another run is active.

A client-keyed `prompt.send` acceptance and its `prompt.settled` frame carry a
Committed receipt. `steer.send` returns Reserved while queued, the live
`steering_applied` event upgrades it to Committed after journal flush, and a
recall/not-running result is RolledBack and retryable. Reconnect replay of a
keyed user message also carries the rebuilt Committed receipt.

`draft.open` returns a random, short-lived scope bound to the current session
selection. Raw `POST /api/drafts/<scope>/images` accepts one bounded PNG or
JPEG after Bearer authentication; `prompt.send` and `steer.send` reference its
opaque upload IDs. `GET /api/attachments/<attachment-id>` is likewise Bearer
protected and reads only a descriptor reachable from the active session through
a fixed-length 64KiB stream (with a separate four-download slow-reader limit,
15-second write-idle timeout, and 60-second whole-response timeout).

Stable v1 error codes are `bad-request`, `unauthorized`, `forbidden`,
`not-found`, `busy`, `not-pending`, and `internal`. Clients should preserve an
unknown raw code while treating it like `internal`.

`GET /api/events` is an authenticated SSE stream. On connection it sends
journal replay, `subscribed`, any buffered active-run events, and then live v1
RunEvent envelopes. Every accepted prompt ends with one `prompt.settled`
frame. Application notices and approval requests use separate frame kinds;
clients should ignore unknown notices.

There is no resume cursor: reconnecting replays the active session. Slow
consumers are disconnected rather than blocking the agent. If every subscriber
disconnects while an approval is pending, or no answer arrives within ten
minutes, the call is denied. Across several tabs, observation is per tab and
approval is first-answer-wins.

Ctrl-C cancels an active run, closes the Application, flushes the journal, and
stops the listener. A clean shutdown exits 0; accept-loop or persistence
failures exit non-zero for supervisors.

## DeepSeek Harness client (`clat dsh`)

`clat dsh` opens the CLAT TUI against a local DSH web host. The minimum supported DSH version is `0.2.2-rc.5`.

```bash
clat dsh
clat dsh --port 3080
```

CLAT uses the Typert Gateway (`/api/remote.mux`) with browser-session authentication.
To attach to a separately started `dsh web`, wait for it to print its launch
URL, then run `clat dsh` in another terminal using the same `DSH_HOME`.
Use `--port` if the host listens on a port other than 3080. CLAT checks the
read-only permission catalog and the native session history endpoint. A gateway
HTTP 404 indicates a missing endpoint, so check the host version and port.

- If a host is already running and your `~/.dsh/.credentials.yaml` carries
  the browser-session record (it does once `dsh web` has run on this
  machine), CLAT reads that single record and mints its own short-lived
  session cookie — no token ceremony. CLAT only ever reads this one
  record and never writes anything under `~/.dsh`.
- If no host is running and the `dsh` executable is installed, CLAT starts
  `dsh web` itself (retrying on an OS-assigned port when the preferred one
  is taken) and reads the launch token from the startup line — again no
  extra input needed. A host CLAT started is stopped when CLAT exits.
- If the cookie mint is not possible (no credentials record yet, or the
  host rejects it), pass the host's startup URL (the token is printed once
  in the host's stdout and cannot be probed):

  ```bash
  clat dsh --url 'http://127.0.0.1:3080/?token=<launch-token>'
  # or: CLAT_DSH_URL='http://127.0.0.1:3080/?token=…' clat dsh
  ```

  Only loopback URLs are accepted. This is DSH's security model: the
  browser-session gate applies to every API call and the stream upgrade.

It probes and fingerprints the host; a host that answers with
"credentials required" is connected rather than replaced — CLAT never
spawns onto a port an authenticated host already owns. A non-DSH process
occupying the requested port is rejected.

DSH owns sessions, providers, permissions, tools, and execution. CLAT renders
the host's events and never writes `~/.dsh`. It remembers only the last opened
DSH session id in `~/.clat/dsh-last-session`; missing or invalid memory falls
back to the newest host session. `/resume` opens the selected existing session
and loads its history. It does not call `session/create`. On DSH 0.2.2-rc.5,
`session/create` reuses only a still-blank session; an id that already has a
turn is left untouched and the reply is a newly minted blank session. `/new`
is the create path.

- `/model` opens the active session's model picker. The picker and startup
  model labels use the same DSH catalog. CLAT requests `models/catalog` on
  DSH 0.3 and falls back to `session/modelCatalog` for older hosts when the
  first endpoint returns HTTP 404. When the session has no explicit model
  selection, both the status line and picker show the host default.
- `/resume` opens immediately and loads the sessions visible to the host. Press Esc to close it while it loads. If an archive update removes the highlighted session, the picker first tries another visible session in the current workspace. Use P to pin or unpin and A to archive. If the host reports active work, press A again to stop that work and archive, or Esc to leave it running. F2 switches to the archived list, where A restores the selected session. `/fork` opens a new session at the last completed turn. `/perm` reads DSH's permission presets and the current session's selection. Switching to Full Access or Auto review from the picker requires confirmation. Auto review runs without a sandbox and asks the current model to review tool use. `/permission` also takes a preset argument.
- Open `/resume` once connected to the DSH host, including from the welcome screen before selecting a conversation. Press `/` to filter titles and IDs. Press F3 to search message content across the host's sessions, then press Enter to open a result. Each result includes an excerpt. Content search requires a DSH profile with its session-query index enabled. DSH rc.5 ships with this index off. For a profile you manage, a later DSH patch layer can set the `session-query-sqlite` row's `config` to `{ path: ':memory:', openAt: first-search }`. Ctrl+F still searches within the open conversation.
- `/quit` and `/exit` close this terminal only. They are not sent to the host, so an open Web client or a host authentication failure cannot keep the terminal open.
- Type `/` to browse the current session's host commands and skills. Command availability follows the selected DSH session and installed packages. Host commands and their descriptions take precedence over CLAT controls with the same name. `/clear` follows the host command result. For example, `/compact` is available when the host lists it.
- Press Ctrl+P to open the CLAT command palette. It loads commands for the current DSH session and recent sessions from the host. Selecting a host command with arguments fills the composer for editing. Open CLAT's local TUI preferences with `/settings` in the palette or composer.
- Type `@` to browse files and other sessions. Tab enters a directory, and Enter inserts the selected reference. If the connection drops, the picker closes and keeps the draft. Continue typing after reconnecting to refresh suggestions. Use `/attach-file <path>` to upload a file with the next message. Use `/attach <path>`, `@ <path>` with a space, or clipboard paste to include an image. A refused submission keeps its draft. If delivery cannot be confirmed, sending the unchanged draft again in the same session first checks for the original request and reuses its identity if another submission is needed. Once the host accepts it, the composer removes the attachments from that submission and preserves anything added meanwhile.
- While a turn is running, Enter adds the current draft to the host's next-turn queue. Enter with an empty draft moves the first pending item to the active turn when the host allows it. Ctrl+Enter sends a draft directly as steering. Pending steering shown in the conversation comes from the host. Esc stops the active turn without withdrawing a pending message. The workbench queue shows next-turn and next-step inputs. From the queue details, use E to edit a pending text-only message, R to recall it, or S to steer a next-turn item into the active turn. The composer shows Plan while the host plan projection is active, and the pending plan-mode label while a switch is still waiting for the next step. Leaving plan mode or approving a plan removes it. The F6 workbench also shows the host plan, goal, task list, session usage, account status, and recorded changes. In usage, press A to open the account controls. In changes, open a recorded file to see its host diff.
- Stopping the current turn leaves pending messages in the host's queue. The host reports when the turn ends. If CLAT cannot confirm the stop request, you can retry while the turn is still running.
- The workbench's Changes tab shows the last reported turn's file changes while the DSH host still serves them. The file list refreshes when the host reports new changes. An open diff stays on screen until you return to the list. Open Subagents from `Ctrl+P` to browse the active session's child catalog, read a child session, or request a stop.
- `/rename` opens the title editor for the current DSH session. If the host rejects the title, the editor keeps the entered text for another try.
- While a `/fork` request is pending, CLAT sends it once and opens the new session when the host confirms it. If you switch sessions while waiting, the child stays available in `/resume`.
- `/account` opens the host's DeepSeek account panel with browser sign-in and wallet balance. `/presets` lists the host's agent presets. Use `/new <preset>` to start a session with one of them.
- `/host-settings` opens the settings published by the DSH host. Select a section and setting with the arrow keys and Enter, then confirm to save. Use D to preview an inherited value and Ctrl+R to reload after a conflict. To change the default agent preset for new sessions, open `/host-settings agent-preset-registry`.
- `/host-models` opens the model provider settings published by DSH. Press A to add a custom provider when the host offers the adapter. Use Tab to move between fields and the arrow keys to choose a protocol. Press F3 to discover models from the endpoint shown in the draft. Enter adds the selected model and Esc returns to the draft. You can also declare models in the JSON array. Press Enter to review and again to create the provider. The key is masked and is stored separately by the DSH host. For an existing provider, F3 in its model-list editor discovers models using that provider’s host configuration. For a credential reference provided by the host, press Enter to replace its stored value or D to confirm removal. The reference appears in the dialog and the entered value is masked. Changes apply to every client or provider on the host that uses the same reference. To edit a configured provider’s declared model list, select its `models` field, press Enter, edit the JSON array, and confirm. Each model needs a unique `id`. If another client changed the list, reload with Ctrl+R, then reopen the field to edit the latest version.
- `/mcp` shows live MCP status on the DSH host. Use A to add a disabled stdio or HTTP server, E to edit its endpoint, and Space to enable or disable it. P tests the connection, R restarts the server, and D removes entries created in the host's user configuration. Confirm each action in the panel. Use Ctrl+R to reload settings after another client changes them. Press X on an existing server to edit its transport options, timeouts, or reconnect policy. Tab selects a field and Enter reviews the selected field before saving. Environment variables and HTTP headers accept a JSON object to set individual entries. Use a JSON null to remove an override. Press C in the server list to save a masked credential on the host, then reference it as `${credential:NAME}` in a transport template.
- `/web` opens the DSH host's search and fetch settings. Use Enter to review a provider or billing choice, then confirm to save. Esc returns to the settings sections, including DeepSeek billing and Messages search. Provider names come from the host's registry. A registered provider can still require credentials before it serves requests.
- `/skills` opens the active DSH session's skill list. Type to filter. Enter or Tab inserts the skill's slash name, and F2 previews its instruction file when the host publishes one. If the host does not handle a command, CLAT may open the corresponding terminal control. An unhandled command with no terminal control stays in the composer.
- `/jobs` lists background jobs visible to the current DSH session. Press Enter to follow the retained output or S to confirm a stop. A stop request and the eventual stopped status are reported separately. The panel also opens while a turn is running.
- `/schedule` manages scheduled prompts on the host. Press A to add, E to edit, P to pause or resume, R to deliver immediately, H for delivery history, or D to remove. Enter opens details or confirms a reviewed change. Ctrl+R refreshes the host catalog. Timings include `after 600`, `at 2030-05-01T09:00:00Z`, `every 3600`, `daily 09:00:00 Asia/Shanghai`, `weekly 09:00:00 Asia/Shanghai 1,3,5`, `cron Asia/Shanghai 0 9 * * 1-5`, and `rrule` followed by the DTSTART and RRULE lines. Use `session <id>` for an existing conversation, `new_once` for a new conversation reused on later deliveries, or `new` for a fresh conversation each time. An immediate delivery confirms that the target accepted the prompt.
- `/plugin` manages plugins on the DSH host. Press Tab to switch between bundles and profile entries, Enter for details, or Space to review an enable or disable action. In the bundle list, use I to inspect a package source, U to browse available registry versions, or D to review removal. Newly installed bundles stay disabled until explicitly enabled. While an installation is pending, press C to ask DSH to cancel it. The panel waits for the original installation result. Press Ctrl+R to reload the host catalog.

In the DSH settings, MCP, scheduled tasks, and plugin dialogs, Ctrl+R refreshes the open dialog. Elsewhere, Ctrl+R searches and resumes a session. Focus a conversation block and press Ctrl+E to expand or collapse reasoning details.

CLAT reconnects after a transport or temporary host-service failure. If a prompt receipt is lost, CLAT checks the pending queue and recent history for that request. If the host still cannot confirm it, CLAT keeps the draft and leaves any resend to the user.

Approval and question dialogs belong to the session you are viewing. The DSH approval dialog shows the requested tool and host reason over the dimmed conversation. Press Enter or y to allow that call once, or Esc or n to reject it. If another client answers a pending approval first, the DSH host closes that request in CLAT. An answer sent after the host settles the request has no effect. CLAT returns requests for other sessions to the DSH host so another eligible client can answer or the host can finish without an answer. In a multiple-choice question that allows several selections, use Space to toggle an option, Enter to submit, or c to add a custom answer alongside the checked options. Press Esc to close an identified question and open it again with `/questions`. Closing an unnamed blocking request sends the host a cancellation. DSH controls when a timed question expires and becomes answerable as a late reply.

When a DSH plan review opens, choose **Approve** to leave plan mode, **Keep planning** to request another revision, or the custom-answer row to send specific feedback.

If the DSH host's timed question has already let the agent continue, use `/questions` to reopen it in the current session. When several questions are available, use the listed `/questions <number>` command. Press Esc to close a reopened question. The host still owns the pending question.

## Session and workspace behavior

Local CLAT sessions are project-specific and durable. `/new` persists the
workspace's Fresh selection so reopening does not silently revive the old
conversation, but creates no new session directory or journal until the first
prompt. `/resume` switches the project's active session, and reopening the
project restores that choice. Each materialized session carries its own
permission mode, title, todo state, usage, and transcript.

Only one CLAT process may own the local storage root at a time. A second local
process exits with a clear lease error. This also means `clat`, `clat exec`,
and `clat serve` should not be run concurrently against the same default
`~/.clat` root.

See [Persistent state](storage.md) for the complete file layout, recovery
rules, and the legacy SQLite cutover.

## Safe working habits

- Review the actual arguments in every approval instead of trusting the tool
  name alone.
- Check `git status` and preserve pre-existing work before asking the agent to
  edit. Use focused diffs and normal version-control recovery appropriate to
  your repository.
- Keep Project Write as the normal interactive mode. Use Full Access only when
  the repository and requested operations justify removing all prompts.
- In CI, prefer fail-closed defaults. On macOS the default Seatbelt profile is
  an additional boundary, but exported environment secrets remain visible.
  Windows ACL confines writes partially; it does not filter reads, network or
  inherited secrets. On Linux use `--yes` only inside a container, sandbox, disposable
  checkout, or similarly explicit containment boundary.
- Inspect the returned `sandbox.provider`, `enforcement`, `policy_digest`,
  fallback and denial facts. Process-tree cleanup proves lifecycle ownership;
  it does not prove OS confinement on a fallback platform.
- Treat MCP servers and WASM components as code you are choosing to run; read
  [MCP security](mcp.md#security-posture) and
  [WASM write grants](wasm.md#filesystem-write-grants) before adding
  third-party extensions.
## Multiple projects in the web workbench

Workbench settings includes a Projects section. Enter an absolute local project
directory; a previously untrusted project requires the explicit trust checkbox.
Adding a project opens it in the same window. Use the project list to return to
another project; its conversation draft, staged images, reading position,
function page and side workspace stay in memory. Existing project links still
offer a separate tab. Projects share the host's model configuration and
credentials, but keep separate sessions, permissions, drafts and event streams.
Switching does not stop a run or transfer a submitted operation to the new
project. Late replies reconcile with the project that issued them. Each project
still allows one Agent Run; different projects can run independently.
Back/forward navigation and project query links select the corresponding view.
Refreshing reconnects to that route and restores the saved unsent text and
images for that project's session.
Closing a browser tab does not stop the host. Up to 16 projects may remain
mounted at once. When capacity is reached, the host reclaims an idle additional
project runtime; connected event streams, active operations and live drafts
prevent reclamation. Session history and trust remain on disk, and the host
keeps its storage-root lease. If every project is active, opening another
project fails with a capacity error rather than disrupting existing work.

Authenticated clients can call `host.describe`, `workspace.list`, `workspace.directory`,
`workspace.update`, `workspace.reorder` (`projectId`, optional `beforeProjectId`),
`workspace.open` (`root`, optional boolean `trust`), and `host.stop`.
`host.takeover` additionally requires the exact instance id and a strictly
newer product version; it serves the native startup upgrade flow described
earlier and is rejected for same-version or older clients.
`host.restart_idle` requires the exact instance id and uses the same idle
check. Desktop uses it to restart its packaged Host after an Accessibility
request when the running Host still reports missing access.
`workspace.open` returns an opaque `id` and `api_prefix`; prepend that prefix
to the existing `/api/...` paths, including events, image uploads and image
reads. These route identifiers are temporary; reopen the project after an idle
runtime is reclaimed or after a host restart. `host.describe` reports instance,
wire, journal and additive build-fingerprint identities so native clients can
reject incompatible or stale builds. Browser/raw HTTP clients do not present or
compare a CLAT executable identity and continue to attach normally.

`workspace.list` retains its mounted-route listing. `workspace.directory` returns
a read-only `projects` array merging persisted registrations and mounted runtime
summaries, with pinned projects first. Within the pinned projects, and within the
other projects, order starts as registration order and changes when a project
row is dragged. A pinned project cannot be dropped among unpinned projects.
Sessions stay ordered by the latest exchange. Fresh mounted projects append to
the base order. Each entry
separates the persistent `project_id` from the current `route_id`/`api_prefix`;
an untouched project has a null persistent id, and an unmounted entry has no route.
Entries include root/title, pinned state, mounted state, active-session pointer, Agent Run and
compaction activity. Unmounted pointers are saved metadata. Listing never mounts,
grants trust, checks path availability, or loads session content; unavailable
registered projects remain listed. Selecting an unmounted entry calls the
existing open/trust flow; the directory alone does not open it. Unavailable
projects retain their entry and report the opening error. Running and pending
markers reflect local subscriptions and the latest directory snapshot.

Automatic startup rejects a live, authenticated, identity-matched incompatible
host or different advertised build immediately. It never stops that host or
starts a replacement writer; stop the old host explicitly before upgrading or
testing a newly rebuilt development binary.

`clat attach --port 2691` connects the terminal to an already running local host
and opens the current project; add `--trust` to explicitly authorize that
project. It verifies the storage root, instance, protocol versions and any
advertised build fingerprint, then reads the host's private saved token (an
explicit serve token is not saved).
This initial client supports text and PNG/JPEG submission, streaming, cancellation, session
commands, shared approvals and ask-user dialogs. `/reconnect` rebuilds a disconnected view;
uncertain submissions are not automatically resent. Closing the terminal
disconnects only that client, not the host.
`/quit` and `/exit` also detach locally, even while offline or a host run is
active. `/compact` starts host-owned history compaction; `/compact cancel`
requests cancellation. Start/cancel results and completion notices appear in
the status line. `/cancel` still cancels a run, not compaction. These operations
do not delete the original history or automatically retry uncertain requests.
`/perm` (`/permission`) opens the traditional permission selector using the
host's current mode. Full Access requires a second confirmation, including
when the last received snapshot already shows Full Access. A disconnected
client cannot change permissions; a session change invalidates an open picker.
`/resume` opens the traditional keyboard/mouse session picker using the host's
session list. `/rename` opens the existing editable title dialog; a selection
change while it is open prevents a stale rename from reaching another session.
Once you rename a session, model-generated titles cannot replace your title,
including after the session is reopened.
Automatic naming starts in the background as soon as the first prompt is
committed, while the first run proceeds. After later successful turns it may
update a model-generated title using recent conversation. There are no lifetime
quotas or time-based cooldowns. The scheduling sidecar prevents duplicate calls
for the same turn, including after reopening. Each request uses at most 12 recent
user/assistant messages, 1000 characters per message and 6000 characters total,
without tools. An unreadable or damaged scheduling file pauses automatic naming,
but does not disable manual suggestions.
Built-in DeepSeek, GLM, Qwen, Kimi, Hy, OpenCode Go, VA Token Plan and
MiniMax M Plan routes use the table-declared
companion for naming (for example, `k3.1-pro` uses `kimi-for-coding`,
`hy4` uses `hy4-flash`, `opencode-glm-5.3` uses `opencode-glm-5.3-flash`,
the VA Token Plan routes share `va-doubao-seed-2.1-lite`, and
`minimax-m4` uses `minimax-m3.1-flash`); other models and customized routes use the primary
model. Companion requests
keep the same endpoint and credentials, use the companion's model settings,
and record the actual model in the title's source. Like suggestions, they
are shaped as one-shot low-effort requests without a `thinking` object
(see *Companion utility and manual suggestions*).
If an error carries a committed admission receipt, the submitted text is not
restored as a new draft; any newer input is preserved. Without a valid receipt,
the text is kept with a warning to check host history before sending it again.

Use `/attach path/to/image.png` (or `@ path/to/image.png`) to prepare images;
Enter sends them with the text, including an image-only message. Existing image
list/remove/reorder/clear commands remain local. Files are uploaded to a scoped
host draft; their local paths are never sent as attachment references. In-run
image steering waits for durable admission before consuming the draft. Failed
uploads retain images and text without clearing newer edits; cancellation
remains available while waiting. The composer and conversation history show
the picture itself, several to a row, without the file name, pixel size, or
byte size. The TUI shows a short image marker on one line, also without that
detail.

`Ctrl+V` captures clipboard images or falls back to text; `/pi` and
`/paste-image` capture images only. Bracketed paste never probes the clipboard.
Captured images live in a private, client-owned temporary draft: unsuccessful
submissions retain them, while committed submissions and draft removal release
only those temporary sources. User-selected source files are never deleted.

`/model` opens the traditional two-level picker using host profile summaries.
Preset selection, existing-profile activation and confirmed deletion go through
the host; credentials stay there and changes apply to the next run. Failed
requests keep the picker open; check host settings before retrying an uncertain
result. Basic profile creation/editing, write-only API-key entry and Shift+Tab
thinking levels are supported; see [Model editor](model-editor.md#attached-terminal-support)
for the save-versus-activate distinction. Advanced profile fields remain pending.

Host ask-user questions open the traditional terminal dialog: arrows and Enter
select an option, `c` opens custom input when allowed, and Esc backs out of custom
input or declines the question. Questions without options open directly in text
input mode. Multiple questions queue without replacing the current answer draft.
Every attached client can see pending questions; the first valid answer wins and
closes that question on other clients. A newly attached client receives unanswered
questions. Closing one terminal does not decline on behalf of other clients.
Cancellation, loss of all subscribers, or a ten-minute timeout declines the
question; failed answer requests retain the local answer and are not retried
automatically. Questions and answers remain ordinary tool history, not new
journal event types. PWA shows the same pending questions as inline cards: click
an offered option, enter a custom answer when allowed (or when no options exist),
or explicitly Decline. All controls are disabled during submission. Request
failures retain the answer for manual retry; a host resolution closes only its
matching card. Disconnecting disables old cards without declining; reconnecting
rebuilds unanswered questions from the host (unsent browser answer drafts are not
persisted across reconnects or reloads).

For other clients, `question.respond` accepts `rpcId` and `answer`: either
`{"kind":"selected","value":"exact option label"}`, `{"kind":"custom","value":"text"}`,
or `{"kind":"declined"}`. It is scoped to the target project and uses normal host
authentication. Invalid answers leave the question pending; duplicate, cancelled
or expired answers return `not-pending`. Custom text must be nonblank and at most
64 KiB. The host admits at most 32 concurrent questions, each at most 64 KiB of
serialized question data. Live `notice` payloads use `question_requested` (with
`rpc_id` and `question`) and `question_resolved` (with `rpc_id`).

Advanced custom-profile fields are still edited in the Web workbench rather
than in this terminal. Plain `clat` opens this
attached mode by default — it discovers or starts the background host before
showing the TUI — while `clat standalone` keeps the traditional in-process TUI.

During a live foreground turn, elapsed time stays on the status row above the
composer and the process stays visible. After the run has actually settled,
that duration follows the turn's closing status. Folded work is one line of its
own, with a blank line above and below: a `+` and the counts of what was
folded, such as thoughts, commands, shell and reads. Click that line, or press
F7, to open it; the mark becomes `-` and the work shows underneath. Steering
messages, failure details and the final reply stay visible either way. A
steering message that lands inside the turn has no question band; its mark is
`↳` rather than the prompt arrow.
A disconnected run is not treated as completed. F6 lists loaded replay turns
and turns observed in the current terminal session. Use Tab, Shift+Tab or
click a tab to switch Workbench sections. The DSH connection exposes Rounds.
Completed rounds retain permission-denial and question details; retry notices
are included in the expandable process. Some older journals record the reason
for asking permission rather than the user's rejection reason; the tool result
retains whatever failure details are available.
A successfully committed context summary appears as a separate disclosure;
F9 reveals the available summary and recorded scope. Failed or cancelled
attempts do not create a success disclosure, and reopening the conversation
uses the same journal identity to avoid duplicates.

The F6 workbench offers **Edit last prompt** for a final text-only turn that
the user stopped before any tool call, or that ended because the model run
failed, when it passes the same side-effect and pending-input checks as Web.
A failed turn may already have called tools. Edit the text, press Enter to
review, then Enter again to replace and resend; Esc cancels. Shift+Enter
inserts a newline. Other turns cannot be rewound, and an uncertain result
reloads the conversation while preserving the edited text in the composer.
Existing composer drafts are retained; a successful resend does not add the
sent text to the draft.

### Next-turn queue

In the Host-backed terminal, press Enter while a turn is running to queue the
draft, including attachments, for the next turn. Ctrl+Enter submits it as a next-step
interjection. With an empty draft, Enter promotes the first eligible next-turn
item. F6 shows pending messages with their placement and attachments. Open a row
and use E to edit its text while keeping the attachments, S to move a next-turn
item to the next step, or D followed by Y to remove the selected item. Queue
entries are held in memory until the Host admits them to a run.

The F6 plan-allowance panel reads the current model's existing monitor cache;
opening it does not request the provider. Available quota windows show the
remaining percentage and known reset and query times (UTC). A model or session
change discards the previous view; unavailable or unsupported quotas are not
presented as zero.

The F6 plans and goals panel lists the current session's plan revisions, goal,
and to-dos. Select an entry and press Enter to read its full text; use the arrow
keys or Page Up/Down to scroll and Esc to return to the list. The goal detail
also shows its known status, progress, latest result and any blocking reason.

When a planning run requests review, the terminal shows the exact plan revision.
Use Page Up/Down to read it. C sends feedback and keeps Plan Mode active.
**Approve and exit Plan Mode** approves the reviewed revision and exits planning.
The separate goal action also launches execution after the planning run settles.
An outdated revision must be refreshed and reviewed again. Esc declines the review.

The F6 Git panel selects a repository and shows staged changes, unstaged changes,
or recent commits. Select a changed file to read its comparison; Git queries run
in the background and do not stage, commit, fetch, pull, or push.

The F6 operation-history panel reads the current session. T cycles the turn
filter, S cycles result status, and Page Up/Down changes pages. Enter opens the
recorded arguments and result. A failed Cargo.lock maintenance step is shown
independently of the original file operation's result.

The web and desktop composer uses an upward arrow icon (`↑`) to send while idle.
During a run, the same button slot shows the square Stop button (`■`) when the
input is empty, and switches to a rightward interjection arrow (`→`) as soon as
the composer contains text, staged images, or shared sessions — clicking it
sends the draft directly as a next-step interjection. Stopping keeps the unsent draft.
The sidebar's schedules, background jobs and history timeline entries keep their
icons when collapsed, with localized tooltips and accessible names.

Each successful run dispatches one FIFO item as an ordinary new run; successive
successful runs continue draining. Cancellation or failure pauses the queue and
retains every undispatched item. Recall items to edit them, or submit a normal
human prompt: its successful completion resumes draining. Admission failure
before durable commit retains the item; a message already committed is never
resent. Recall prepends text instead of overwriting an existing draft. The PWA
also restores unclaimed plain-text steering when its run ends. A lost recall
response can be retried with the same request id; after a session switch, its
text returns to the original session draft. Recall receipts are bounded and
process-local.

Queues belong to a mounted project and its current session, exist only in the
host process, and disappear on process exit/restart. Session new/switch refuses
while items remain; recall them first. Opening another workspace keeps the old
project's queue in that mounted project; it is never transferred to the new
workspace. Non-empty queues prevent automatic host takeover and idle project
reclamation. DSH terminals and the WeChat channel have no new queue entry point.

### Web/Desktop interjections and pending messages

Send or Enter starts a run while idle. While the run is active, Enter queues the
draft for the next turn; pressing Enter again with an empty draft promotes the
oldest eligible **Next turn** entry to a **Next step** interjection (matching
the terminal workflow). Ctrl+Enter sends the current draft directly as an
interjection for the next model request in the current turn. If the Host can no
longer accept it in that turn, the draft stays in the composer. Text, staged
images and fixed file references travel together. A message leaves the pending
list on durable admission or an explicit recall or removal.

When **Settings → Companion utility → Instant interjection reception** is
enabled (on by default) and a companion utility model is available, mid-run
interjections stream an immediate ephemeral reply from the fast companion model
using three-tier triage:
- **Direct answer & withdraw**: simple status, progress, or self-contained
  questions that need no workspace or task change are answered directly and
  automatically withdrawn from the pending queue so the active run stays
  undisturbed. The card offers **Still forward to primary model** if you want
  the primary model to act on it anyway.
- **Seamless next-step forward**: task additions, new constraints, minor
  adjustments, or interjections with attachments/references are acknowledged
  right away and queued for the next step without interrupting the active step.
  While queued, the card provides **Withdraw interjection** and **Stop current
  step and switch now**.
- **Automatic interrupt & switch**: when you explicitly stop, cancel, or reverse
  the current direction mid-run, the companion confirms right away and
  automatically stops the current step to hand off immediately to your new
  instruction.
- Any companion-model error, timeout (3 s triage gate cap), or cancellation
  fails open so the interjection is still received normally. Reception replies
  are ephemeral and never persisted into the main journal or model context.

An interjection accepted while a run is active is visible immediately: the web
transcript shows it as a dimmed user message at the tail, and the same node
settles into a regular message when the model claims it at the next request
boundary (`steering_applied`). If the run ends before the claim, the dimmed
message is removed — the pending list still shows the message, and on hosts
without the pending-input interface the text returns to the composer. The
in-flight model request itself is never interrupted by an interjection.

The submission confirmation disappears when the message leaves the pending
list or after a few seconds. The queue icon next to Send continues to show the
pending count. At zero it is disabled;
with pending messages, click or explicit keyboard activation opens the same
popup surface as context usage. Pointer departure does not dismiss it; click
the trigger again, click outside or press Esc to close. The popup aligns to the
composer's right edge. Choose **Interject** once to prioritize the message.
The item changes from **Next turn** to **Interject**. If that turn settles
before receiving it, it returns to **Next turn**. Other pending messages keep
their relative order. The popup also supports editing, returning a message to the
composer and deleting it. Editing stays inside the popup and supports
adding/removing images. Returning a message preserves the current draft; a merge
that exceeds the existing image limits leaves the queued message untouched.
The recall request carries the current draft's selected upload IDs; previously
removed staging files do not consume that message's capacity.

Use the square Stop button to stop the run. Esc closes an open popup or is
available to the input method. Manual stop or failure pauses the queue
without discarding its messages. Sending again, or explicitly choosing a
pending message to run, resumes it. After the run ends, use Send to resume a
paused queue. Claimed messages cannot be edited or deleted; a late edit is kept
locally for recovery instead of overwriting history. Reconnection reads the Host's
authoritative snapshot and reconciles already-authorized idle inputs. Retrying an
acknowledged input also rechecks dispatch without admitting it twice. Explicitly
paused queues stay paused until the user resumes them. Pending inputs suppress
cached follow-up suggestions as well as new suggestion generation.
Pending state and operation receipts are process-local;
they are not a persistent queue across Host restarts.

In Web/PWA/Desktop, hover over the user message for the active text-only run
to see its pencil alongside the other actions and timestamp. Select the pencil
to stop the run and open the inline editor
when the Host confirms the turn can be replaced. You can do this before the
model has produced any output. The Host supplies the admitted prompt identity
when cancellation settles, independently of the message outline. The composer
shows a waiting status during the stop and eligibility check. If you use Stop separately, the
pencil for an eligible stopped turn is available on hover or keyboard focus.
**Send and rerun** replaces the last turn in
the same conversation and starts the edited text through normal input
admission. The original message and its response are removed from replay and
model context. Earlier turns and project files are preserved.

The Host permits a user-stopped ordinary text turn only before any tool call.
A turn that ended because the model run failed can be replaced even after
tool calls; those calls leave the journal with the question, and their
effects on files stay. In-turn compaction does not block replacement.
Attachments, steering, captured native file changes, workflow state or
unrecognized records in the affected turn can make the action unavailable.
An earlier completed goal is preserved and does not block editing a later
stopped or failed text turn.
The Host rechecks the selection and journal revision at submission. A stale
edit cannot replace newer history.

The additive `input.submit`, `input.pending`, `input.update`, `input.recall`,
`input.delete`, `input.interject`, `input.interrupt` and `input.image` methods are advertised in
`workbench.info.methods`. The compatibility method `input.interrupt` serves
older clients. A new composer interjection sets `expectedTurn` using the
Host's turn target. The queue action uses that same target and schedules an
existing message by ID and version. Mutations use an operation ID and pending items have stable
IDs and versions. Selection generations fence stale mutations, and known receipt
replays never mutate a newly selected conversation. Both terminal modes, Web and Desktop use the same pending-input queue.

## Durable task progress and explicit recovery (`/task`)

A task is an explicitly created objective and progress record in the selected
session. Ordinary conversations remain ordinary conversations. A task is separate
from Todo, compaction summaries and the optional Goal driver: finish/clear a
separate Goal and exit Plan Mode before creating or continuing a task. Task
and unfinished Goal workflows exclude each other in both directions: complete
or cancel the task before creating, resuming or arming a Goal, even when Goal
creation requests no immediate execution. Restored conflicting state grants no
execution authority. Task
continuation starts **one new Run**, with the current permission policy and
approver; it never restores an old approval, process, PTY, tool handle or armed
Goal. The user can declare completion or explicitly authorize acceptance of a
model completion candidate under a confirmed contract (see below). Cancellation
remains a user operation. A model checkpoint is a progress claim.

Create a task in the TUI or PWA command composer:

```text
/task create {"objective":"Read local materials, prepare a table and report","acceptance":["Review the report totals"],"budget":{"max_tokens":1000000,"max_runs":8,"max_seconds":3600,"run_tokens":200000,"run_seconds":600}}
/task show
/task check
```

All five budget fields are explicit positive limits: total tokens, total Runs,
total active seconds, and tokens/seconds for each continuation. At most 32 Runs
and 86,400 total seconds are accepted. A configured model run-token cap can
further reduce a continuation's cap. Normal completion, failure, retry, sampling
and internal compaction share the existing conservative spend ledger. Pausing
or reopening never clears consumption. Before a Run starts, its token/time
slice is reserved durably; settlement replaces it with measured conservative
usage and monotonic elapsed time. If the process dies or settlement fails, the
reservation remains charged and is marked unknown consumption. An exhausted
task does not execute again. Start a new task only as a new explicit decision.

The reservation has its own unique Run ID and no session turn until the normal
message admission commits. A failure before admission leaves no user message;
retrying uses a new Run ID and preserves the prior budget record. A crash before
settlement keeps the reserved slice charged. After admission, the actual session
turn is bound durably before any model request or task effect.

`/task check` is read-only and does not call a model or execute a saved next step.
It returns the task identity, revision, current permission mode, remaining budget,
artifact observations, unresolved operations, known required-tool availability,
and a `digest` binding those observations. Reopening only makes saved progress
available; it does not start work. To continue, copy the identity, revision and
check digest from the report:

```text
/task continue <task-id> <revision> <check-digest>
```

Application checks the observations again at start. A changed revision, file
hash, permission mode, model configuration or job observation requires a new check and explicit
continuation. Changed, missing, restricted artifacts or unresolved job
observations also require `--accept-changes` after reviewing the report; this
acknowledgement does not resolve an uncertain operation or grant tool permission.
Execution still checks each actual tool invocation under the current policy.
Required-tool availability uses the same Plan, subagent and verified model
capability policy as the actual Run; image tools require verified image input
and image tool-result support. Registered tools are not automatically usable.
The model receives the saved objective/progress, recovery observations, pending
questions and confirmed operation references through the normal context owner.

During a task Run, `read_task` exposes the current revision and operation
references. `update_task` saves a complete bounded semantic checkpoint using
`task_id`, `expected_revision` and `progress`. Progress supports `summary`,
`steps`, `questions`, `next`, `required_tools`, `artifacts` and `jobs`; omitted
fields use empty defaults. Artifact records contain a project-relative `path`,
`summary`, SHA-256 `digest` and `evidence` operation IDs. Saving checks the actual
bytes and the evidence's committed identity. Prior artifact/job references are
retained when omitted; adding a reference does not certify its business content.
User checkpoints use the same format:

```text
/task save <task-id> <revision> {"summary":"Table saved; report remains","steps":["Read materials","Prepare table"],"questions":["Confirm totals"],"next":"Write report"}
/task pause
/task complete <task-id> <revision>
/task cancel <task-id> <revision>
```

In the TUI, use Esc to cancel a running task, then `/task pause` when idle;
slash commands retain the existing idle-only rule. The Application/PWA pause
command cancels and joins a live task Run, preserving its last committed semantic
checkpoint and execution facts. Normal exit does the same through the existing
run shutdown. It does not promise to recover uncommitted model thoughts.

An execution intent is committed after permission and before invocation. A
returned result becomes confirmed only after its outcome commits; a confirmed
error is still an error, with possible side effects. Cancellation before actual
invocation is recorded as `not_executed`; cancellation during/after invocation,
or a crash between intent and outcome, remains `unknown`. Result-persistence
failure stops further task effects, including nested host-tool calls. Recovery
never replays saved tool arguments. An identical confirmed side-effecting tool
invocation from an earlier Run is refused; this fingerprint fence cannot prove
semantic equivalence of different requests or provide external exactly-once.
Investigate unknown results in the affected system first. Only an explicit user
decision can resolve one, with a note:

```text
/task resolve <task-id> <revision> <operation-id> confirmed <what was checked>
/task resolve <task-id> <revision> <operation-id> not_executed <basis for retry>
```

Unknown operations block continuation, completion and ordinary prompts in the
same session. Use a separate session for unrelated work while investigating.
A resolution is a human
statement, not automatic verification. Any later execution still passes normal
approval. Do not classify an operation from the mere presence of `tool/call`,
the absence of `tool/result`, or an error message.

Task recovery pins the original project-directory identity; moving/replacing
a root under the same name requires a new explicit task/session rather than
automatically rebinding old work. Checks read only the recorded project-relative regular files, reject symlink
components and read at most 8 MiB per file/32 MiB per checkpoint or check.
`unchanged`, `changed`, `missing` and `restricted` are separate observations;
an equal hash only describes bytes read during that check. State is bounded to
128 KiB, 64 artifacts, 32 external-job references and 128 recorded operations.
Capacity exhaustion refuses further continuation rather than dropping evidence.
Job references contain provider, scope, stable ID, non-secret result reference
and last observation. This version supplies an injected read-only query port
with shared cancellation/deadline, tested with a local fake adapter. No provider
adapter is bundled; without one, jobs remain `Unavailable` and need review.
CLAT never restarts an external job or adopts an old local process.

For headless use, create once with `clat exec --command '/task create ...'`, then
use `--continue --command '/task check'` and
`--continue --command '/task continue <id> <revision> <digest>'`. `--session`
can select a specific session instead. Check/show/save do not require a model;
continuation uses the normal headless event, cancellation and approval paths.
Non-interactive Ask decisions remain denied unless the user supplies `--yes`.
TUI and PWA use the same Application/command/event paths.


### Confirmed acceptance and evidence-backed completion

Structured acceptance is optional. Without it, `/task complete <id> <revision>`
records `human_declaration`, and older text conditions remain human conditions.
With a contract, that command requires verified completion or an explicit user
`override` with a note. An override records `human_override`; failed/inconclusive
reports keep their original results. The model cannot activate contracts, attest
human conditions, authorize rechecks or call an override.

Activate a contract while idle, using the current task ID/revision from
`/task show`. The first contract has `version:1`; replacement must advance by
exactly one, clears current human confirmations/candidates/recheck grants, and
retains historical reports. Copy each original text condition into a required
`human` clause named `legacy-1`, `legacy-2`, etc., with version 1, source `human`
and `parameters:{"text":"<original condition>"}`. These cannot silently become
machine checks. Example for a task created with an empty text acceptance list:

```text
/task acceptance <id> <revision> {"version":1,"allow_model_completion":false,"clauses":[{"id":"sections","required":true,"checker":"text","checker_version":1,"source":"project_files","files":["report.md"],"parameters":{"path":"report.md","contains":["Results","Total: 5"]}}]}
/task verify
/task verify-save <id> <revision>
/task verification-status
/task complete-verified <id> <revision> <saved-report-id>
```

`verify` only calculates; `verification-status [report-id]` only views the saved
report and recomputes its current applicability. Neither saves results, invokes
a model nor starts a command. `verify-save` explicitly persists a new report and
returns a new revision. Use that revision for the next write. Save and completion
are separate commits: completion must reference a previously durable report.
The headless form is `clat exec --continue --command '/task verify'` (or select
`--session`). TUI and PWA use the same commands and results.

Each clause has a stable `id`, `required`, `checker`, `checker_version`, `source`,
`files` and `parameters`. There must be at least one required clause. Installed
version-1 checkers are:

| Checker / source | Parameters and checked meaning |
| --- | --- |
| `human` / `human` | User description; `/task attest <id> <revision> <clause-id> <note>` confirms it explicitly. |
| `text` / `project_files` | `{"path":"report.md","contains":["Results"]}`; bounded UTF-8 text must contain every required literal. |
| `json` / `project_files` | `{"path":"result.json","checks":[{"op":"equals","id":"count","pointer":"/count","expected":2}]}`; the existing `verify_observation` JSON-pointer assertions (`equals`, `is_true`, `all_before`). |
| `records` / `project_files` | `{"input":"input.json","table":"table.json","report":"report.md","value_field":"amount","total_label":"Total:"}`; independently computes source row count and exact signed 64-bit sum. |
| `command` / `command_operation` | `{"argv":["cargo","test","selected_test"],"cwd":".","format":"rust-test-summary","minimum_executed":1}`; runtime-linked, complete command observation with declared input identities. |

For local checkers, `files` must exactly name the parameter paths. `records`
expects a source JSON array, a table object with `rows` equal to that entire
array, `row_count` equal to its length, and `total` equal to the independently
computed sum. Each source record must contain an integer `value_field` within
i64; fractional values or overflow are inconclusive. The UTF-8 report needs
exactly one line beginning with `total_label`, whose trimmed whole line equals
`<label> <computed sum>`. Add separate text/JSON clauses for additional sections
or fields. This does not infer requirements or certify source completeness.

Command clauses declare a nonempty `files` input scope. Obtain a receipt through
the normal native **`run_command` or non-PTY `exec_command`** argv invocation, with its existing
`verification:{"format":"…","minimum_executed":1}` option. Formats are
`rust-test-summary`, `playwright-summary` and `playwright-json`. The same argv,
project-relative `workdir` (or `.`), format and minimum must match the contract.
Pass an explicit operation map when checking/saving:

```text
/task verify {"tests":"op-<actual-operation-id>"}
/task verify-save <id> <revision> {"tests":"op-<actual-operation-id>"}
/task recheck <id> <revision> tests
```

Use the actual operation ID from `/task show` or `read_task`; no “latest receipt”
is guessed. Arbitrary JSON is not a command receipt. The gate binds the actual
process/cwd/argv, Task/contract/operation identity, exit status, cancellation,
EOF/complete scan, nonzero minimum, and declared file hashes before/after the
command and at checking time. Running, interrupted, incomplete or zero-test
observations cannot pass. Failed exit/test observations remain failed;
flaky/expected-failure or otherwise ambiguous observations remain inconclusive.
Ignored/skipped and other receipt metadata are retained. A Cargo-shaped stdout
signature remains an output observation: it cannot authenticate test coverage,
observer correctness or build freshness. Declare all relevant inputs and review
the command/conditions yourself. An `exec_command` result is eligible only when that invocation already returned
terminal, fully scanned output. A running launch remains inconclusive; later
`write_stdin` polls cannot replace its saved Task command fact or act as a new
producer. Use an explicitly authorized new invocation to obtain fresh complete
evidence. PTY adoption is not an acceptance source.

The prior-Run duplicate-effect fence remains active. Native commands record the execution identity from frozen preparation: actual
argv or shell text and resolved cwd, shared by `run_command` and `exec_command`.
Changing wrappers, timeout/format/output options, or equivalent workdir spelling
does not authorize replay. Shell requests share identity across the `command`
and `cmd` aliases, but shell text is not treated as semantically equivalent to
an arbitrary argv request or admitted as a receipt-checking rule. Earlier GA-2
relative-digest facts keep their fence through the matching confirmed contract;
if that old rule is unavailable, CLAT refuses to infer new execution authority.
Inspect and explicitly authorize a new declared check or start a new Task. After inspecting the prior effect, `recheck`
grants one new matching invocation; intent and grant consumption commit together.
Normal permission approval, unknown-operation fences and budget accounting still
apply. A failed, still-running or interrupted invocation does not restore a consumed
grant; polling it grants no new invocation.
Nothing automatically runs or retries a check.

During an explicitly continued Task Run, the model can use:

- `check_task_acceptance({"evidence":{...},"offset":0})`: read-only recomputation;
- `verify_task_acceptance({"task_id":"…","expected_revision":N,"evidence":{...}})`:
  compute and durably save a report;
- `propose_task_completion({"task_id":"…","expected_revision":N,"report_id":"…"})`:
  save only a pending candidate referencing a durable passing report.

Those tools are unavailable to ordinary Runs. `update_task` accepts progress
only. Large model results are bounded summaries (4 KiB); `read_task` accepts
`section:"operations"|"reports"|"contract"` and `offset` to page identities and
results. Follow `next_offset`; full confirmed rules remain in Task recovery
context and user `/task show`. Read-only check results also support clause pages.
Full durable reports are not replaced by the model summary.

Setting `allow_model_completion:true` is explicit user authorization for the
core to accept a candidate **after** the Task Run's journal, process cleanup,
budget settlement and Run-scope disposal succeed. The final gate rereads the
evidence and refuses stale or unresolved results. Cancellation, panic, cleanup,
settlement or persistence failure cannot leave a verified success. Reopening or
an unrelated ordinary Run never executes/promotes a saved candidate. With the
option disabled, the candidate stays pending for user confirmation. For Task Runs, exactly one final Run terminal agrees with the Application result:
final gates and required disposal run before it is published. An accepted Task
completion and the final `turn/end` share an atomic durable batch; a failed final
commit cannot publish success. Check Task provenance for the declared acceptance
scope; an ordinary completed Run without an accepted candidate still does not
claim the Task is complete.

Required failed clauses make the aggregate `failed`; otherwise any required
inconclusive clause makes it `inconclusive`. Missing/unsupported checkers and
versions keep their clauses and cannot pass. Human-only completion is labelled
`human_attested`, mixed human/machine completion `mixed_verified`, and machine
completion `verified`, with separate user/model authorization provenance. A
normal budget settlement changes the CAS revision without invalidating unchanged
evidence. Contract/attestation changes or changed input/output bytes make an old
report inapplicable. External changes after completion mark current evidence
stale; they do not rewrite historical results or reopen the completed Task.

Limits: 16 clauses, 8 files and 8 KiB parameters per clause, 32 KiB contract,
64 distinct files, 8 MiB per file and 32 MiB total reads including the second
stability read. Contract parameters have depth 32 / 4,096-node limits. JSON
assertion files are at most 256 KiB; records input/table/report at most
1 MiB / 2 MiB / 256 KiB, with 10,000 rows. Checks cooperatively observe cancellation
and a 250 ms deadline. Missing, restricted, changed-during-read or over-limit
sources yield inconclusive results. History holds at most 8 reports,
16 attestations and 32 single-use grants, within the overall 128 KiB Task cap;
exhaustion rejects a write without discarding history. Checks never follow
symlinks, read outside the held project capability, install software or use a
remote validation service.

## Inspect capabilities before choosing a tool

While idle, `/capabilities` lists registered tools. The same command works in
standalone/attached TUI, headless `clat exec --command`, and the PWA. Optional
JSON filters use the same core query as the model:

```text
/capabilities {"text":"测试","output":"command-receipt","scope":"local","limit":1}
/capabilities {"name":"read_file"}
/capabilities {"source":"mcp"}
/capabilities {"id":"<id returned by this snapshot>","schema_offset":0}
```

Models use `query_capabilities` and `describe_capability` to inspect a tool.
The initial request carries the full schema of every tool the current Run is
allowed to use. Plan, modality, Task and subagent fences still decide which
names are visible. Read-only children keep their existing three-tool
allowlist. `/context` reports the schemas
actually sent, so a new session's tool total is the resident set until a tool
is promoted.
User diagnostics use the broader **idle-user** domain and are rejected during an
active Run. Viewing does not create a conversation, run tools, probe dependencies,
connect/reconnect services, install software, ask for approval or change a Task.
Normal model query calls/results still enter the ordinary conversation journal.

`name` is exact; `source` is an exact source kind, adapter or plugin owner.
`text` matches names, the first 16 KiB of descriptions and explicit labels:
ASCII case is ignored, whitespace-separated terms are ANDed, and Chinese terms
are literal substrings. There is no semantic search or automatic translation.
`input`, `output` and `scope` compare explicit declarations. An undeclared field
produces a candidate requiring confirmation; a declared mismatch excludes it.
These candidates carry reasons and missing conditions. They are suggestions,
with local/external/unknown boundaries preserved, never equivalent replacements,
execution evidence, authorization or a promise of eventual success. For example,
`write_file` can save supplied JSON/report text; it does not compute aggregates or
certify spreadsheet support. An external tool's unknown output is not PDF/XLSX
support. No confirmed path is a valid result.

Each item separates registration/visibility, handler availability, unknown
binary/dependency/configuration/login/health checks and invocation-time policy.
A native handler being available says nothing about a path or command. MCP
startup/handshake and WASM loading do not prove end-to-end readiness. Idle source
diagnostics show existing startup observations, including missing executable,
missing configuration, connecting or failure. They expose no raw startup command,
secret configuration or underlying error. Fix configuration/dependencies or login
explicitly, then use the existing plugin management reload; discovery performs
none of these actions. HTTP disconnects without an existing observation remain
unknown; this is not a health monitor.

Use `next_cursor` with the **same filters and limit** to continue. A different Run,
session selection, registry/lease generation or observed source state invalidates
old pages/ids; requery instead of treating historical text as live authority.
Actual calls still use normal preparation, approval, cancellation, budgets,
unknown-operation fences, one-use verification grants and acceptance gates.

Requests are at most 2,048 serialized JSON bytes; text is at most 256 UTF-8 bytes
and eight terms; filters/ids are at most 128 bytes; cursors at most 256. A page
contains at most four items (default two, possibly fewer to fit), and each reply
is at most 4,096 serialized JSON bytes. More than 4,096 registered visible entries
returns an explicit unsupported-size error. Source diagnostics show at most two
observations with `has_more`; filter by source/adapter to narrow them. Descriptions
are bounded previews with completeness flags; optional labels are bounded partial
declarations. Details return exact model input-schema JSON as text chunks with
`offset`, `next_offset`, `total_bytes` and `complete`; only an entire first chunk
can be `complete`. Each chunk is at most 1,024 bytes **after JSON escaping**;
schemas above 65,536 serialized bytes are explicitly omitted. Never execute using
a partial schema as though it were complete. Reissue list/detail after compaction
or cold reopen; no capability database or historical tool handle is restored.

Preview limits count JSON escaping too: name/owner/adapter 128 bytes,
source/scope 64, description/limitations 256, and each displayed label family
128 bytes in total. Label lists and limitations are explicitly partial previews;
use current model schema and producer documentation before a call. An observed
stdio reader EOF marks that adapter/channel blocked and expires old observation
ids. No new connectivity check is performed.

Schema annotations have recognized secrets removed before publication and
pagination. Model definitions and user/model details share that public schema;
validation constraints are preserved. A tool whose schema contains a recognized
secret in a property name or other structural data is refused at registration,
with a fixed diagnostic. Correct the producer definition and explicitly reload;
discovery cannot supply an altered schema for such a tool.

## Pages and search, history and background work

The workbench offers Pages and search, committed-session full-text search,
background Job inspection and explicitly authorized schedules. TUI equivalents
are `/web`, `/history`, `/jobs`, and `/schedule`; CLI equivalents are `clat web`,
`clat history`, `clat jobs`, and `clat schedule`. Query commands select the
current already mounted project without implicitly trusting or mounting another.
See [Pages and search](web.md), [History timeline](history.md), [Background jobs](jobs.md), and
[Scheduled work](schedules.md) for scope, permissions, quotas and recovery.


### Navigation content pages

Feature pages have explicit enter/leave lifecycles, rather than dialog close
semantics. Use navigation or Back/Forward to change pages; Escape dismisses only
menus and temporary editors. The global extension remains independently available.
In the desktop layout of Tasks, History and Extensions, choose **Back to
overview** in the detail header or click the first breadcrumb. The current
filters, search and category stay available when the details close.
Unsaved ordinary settings and task edits remain in the current client session;
password inputs, pairing codes and binding previews are cleared when leaving.
A save acknowledgment does not clear later edits. Reload discards these local
form drafts; cross-restart conversation text recovery is a separate feature.

Resources opens bounded project directories and file search, with version-checked
preview and fixed-text quotation. Conversation materials read the selected
conversation's full available attachment history, not just currently loaded chat
bubbles. Bookmarks and explicitly submitted file snapshots keep stable message
references in core-owned private organization metadata; message and attachment
bodies remain in the journal. Historical images are read only after proving their
message/attachment association. Sources that are no longer accessible fail visibly.

History initially shows recent conversations. Search results open public messages
without selecting an execution target; raw event inspection remains under Advanced.
Continuing a conversation explicitly selects the target, while obeying the single
Run constraint. Cross-project reading does not imply permission to send there.

Tasks and History place the project selector directly below search. Choose one
project or **All trusted projects** to filter the list. In Tasks, **Type**
distinguishes scheduled work (including job-triggered continuations) from
background jobs. **Status** filters
for running, next executions or tasks that need attention, and combines with Type.
The all-project list names each task's project. Selecting a task in another project
opens its project and task details. Selecting a scheduled task retains its list and shows its fixed conversation;
selecting a process task shows actual process state and output. Reading does not
select an execution target. Continuing explicitly selects the conversation and shares
its existing text draft. A busy project cannot silently redirect the send to another
running conversation. Use **New task** in the sidebar or choose a template to
fill in a task. The editor asks for the instruction, schedule and linked
conversation. Review the draft before enabling it. Task rows offer contextual
actions, and the detail pane shows the next run and execution history.

Task names and notification policy are persisted with the approved specification.
Editing revokes authorization and requires review again. Copy as new task allows a
new target; editing preserves the original conversation and job trigger. Run now is
available for enabled time rules, checks authorization and remaining budgets in core,
reserves normal budget and deduplicates retried requests without changing the next
normal trigger time. Pause prevents future triggers, and deletion retains conversation
history. Notifications are attention-only by default, optionally every completion or
off; the online page uses core status, excludes prompt/output contents and does not
promise delivery after the browser closes.

Extensions separates Installed from Discover, preserving existing consent,
configuration, update and rollback flows. Public previews are distinguished from
installable packages. The WeChat section of Remote settings lists paired and manually authorized users;
complete revocation removes both grant sources. Pages and search separates fetch mode
from search credentials. Configuration is not a successful connectivity check.
Help uses the shared searchable list/detail layout. Each main page, workspace tool
and settings category offers **Help for this page** in its top Tools menu; the
Help navigation button also selects the guide for the page being viewed. On
Remote, that guide follows the selected WeChat or Feishu channel. Guides
cover concrete steps, common problems and related features, with links that only
navigate: they do not submit, restore, launch shells or change permissions.
Search covers guide titles and bodies in the current interface language and stays
local; it does not query conversations, files or a remote service. No-match results
provide a clear-search action. The selected guide is addressable by
`#/help?topic=git` (with the normal project URL retained), including browser
back/forward navigation. **Return to source page** restores the originating tool,
conversation or settings category while that project and conversation still match;
changing either invalidates that return target. Conversation drafts and tool state
remain owned by their existing controllers. Help itself does not run diagnostics
or claim that saved configuration proves connectivity.


### Web/Desktop conversation reading and next steps

The right workspace shortcuts and the Tools menu open Project Files, Git,
Operation Records, Current Tasks, and Plans & Goals in a shared list/detail area.
There is no conversation/tool tab bar. Column widths retain their short eased
transition. When returning from a tool, only the conversation history stays
transparent during resizing, restores its reading position at the final width,
then fades in. The composer and sidebars remain visible; tools do not fade as a
whole. History text is never scaled. Rapid navigation
interrupts motion immediately, and the system Reduce Motion preference disables it. The top breadcrumb shows the actual view
hierarchy; only these five tools have an × beside the last level. The × or parent
conversation name returns to the existing conversation, preserving its draft and
reading position. The project name in that breadcrumb returns to the same
project's conversation list, expands the list if it was collapsed, and keeps the
current conversation and draft. Closing a tool keeps editor buffers, Git commit drafts and tool
selection; it never stops execution. Back/Forward continues to navigate history.

The top list control operates on the current view. Each page/tool remembers its
own collapsed preference on this device; the old preference migrates to Conversation
only. Narrow windows use list → detail → back to list, independently of that desktop
preference. Page-specific toolbar actions replace unrelated conversation controls.
At most three primary actions are shown, with other actions in the click menu.
Only Conversation and its five tools offer the workspace tool switcher. Pending
conversation interactions and updates appear beside its breadcrumb while a tool is open.

Operation Records reads recorded tool requests/results for the current conversation,
including file, command and MCP calls, grouped newest turn first. Filters and paging
never execute or replay calls. A missing result is shown as unconfirmed; a result
without its request is explicitly unknown. Technical details are redacted and bounded.
Each record may expand **that turn's file captures**, which is aggregate turn evidence,
not undo for the selected call. Recovery remains revision-checked and explicitly
confirmed; shell, MCP and external effects have no general undo. Missing captures,
missing history and read errors are distinct from an empty filtered call list.
Authenticated project clients use `operations.list` with a history-style `reference`,
optional `filter` (`turn`, `tool`, `status`) and `cursor`; `operations.detail` takes
that reference and a returned record `id`. Both RPCs require the current
`expected_selection_generation` and selected session. Record IDs are scoped to the
referenced project/session. List pages freeze a committed prefix; refreshing starts
from current facts, while older page cursors do not absorb later appends.

In the active conversation transcript, assistant copy, bookmark and timestamp
actions appear only on the round's final nonempty answer after it ends. Running
and intermediate assistant messages keep these actions hidden, including when
the process is expanded. User messages retain their message actions. Hover or
keyboard focus reveals the available actions; touch devices show them directly.
Missing timestamps are unavailable, never replaced
by the page-load time. Bookmark precedes the timestamp in message actions.
Scrollbars across lists, conversation panels, side modules and nested Markdown
use transparent tracks in both themes, with theme-aware draggable thumbs.
The compact composer retains its editor and bottom
controls. Plan uses the bottom button's active state; pending questions,
approvals, queued messages and recoverable status appear outside the editor.

Automatic follow-up suggestions are enabled by default independently of manual
suggestions. A completed foreground run can request up to three suggestions
from the utility model; failures/cancellation and historical replay do not
initiate this request. This can incur provider charges. Disable it in intelligent
assistance settings. In the TUI, click an option or choose one with **F8** and
**Enter**. Each option has a star marker for display. Choosing an option
appends its suggestion text to the draft for you to review and send. The next
run clears the previous options. Duplicate requests
from multiple windows share one generation per completed run. Results are
non-durable and bounded in Host memory (latest result for up to 64 conversations
per mounted project); refresh can read existing results, while a Host restart
never regenerates old suggestions. An explicit retry is offered after failure.
Suggestions do not enter the conversation journal or model context.
Disabling automatic suggestions also clears the displayed TUI suggestions;
an older in-flight reply cannot restore them.

The context ring beside the model opens a usage popover by hover, focus or click.
When core estimates pressure above the shared capacity-scaled maintenance threshold
and there is compressible history, the ring turns red. Open the popup and use
its explicit compaction button to start the existing model-backed compaction flow.
Compaction may incur model usage and can lose detail in the model summary; original
conversation records remain intact. During compaction the ring shows an indeterminate
animation and rejects duplicate clicks. After completion it refreshes the estimate
and smoothly transitions the small ring to the actual new occupancy. Percentages
remain in the usage popover rather than inside the icon; unknown capacities show no
invented percentage. Reduced-motion preferences disable these animations.
The popover is centered above the ring (kept within narrow windows), sits above
conversation navigation controls, and uses theme-blue section headings to separate statistics.
The model picker also sits above conversation navigation controls; its thinking
intensity selector follows the shared themed form style. Mouse opening leaves
focus in place; keyboard opening guides focus to the selected model after loading
without stealing focus from a control the user has already entered.
It shows the estimated next-request input versus **the currently configured
model context window**, excluding unsent drafts, plus the session's last request
and the current model route's cumulative input/output/cache usage. Reopening a
session reuses the last recorded provider calibration when the model route,
request prefix, and model-visible history still support it. When calibration is
unavailable, the popover and workbench `/context` label the input as a local
estimate. The recent request remains visible separately as provider usage. Model switches,
manual window changes, and Kimi Plus/Pro selection refresh this capacity from the
Host; neither this popover nor the TUI status line infers a tier from provider
errors. The TUI status line also shows configured windows for custom vendors and
uses binary notation (256K/128K) for exact power-of-two windows, without
substituting a preset value for an explicitly unset window. Context estimates are
not cumulative spend.
Provider allowances retain units/currencies and update times. Unsupported,
loading, failed and zero balances are distinct. The popover reads the existing
monitor cache; hovering never causes an additional provider balance query.
When a run ends on a Qianwen, Bailian or Tencent console-quota route, the Host
refreshes that provider’s quota in the background, even if its cached value is
recent. Concurrent refreshes for the same provider and storage root share one
lookup. Tool calls within a run do not trigger this refresh.
The navigation rail's allowance popover shows the current route as
`Provider · model` when the provider is known.
The navigation rail shows that same cached balance as at most three
characters inside a same-size wallet outline open on the left and right, without a currency sign, when the
provider reports money rather than a percentage; the exact value and currency
stay in the rail card.

## Project editor, Git and terminals

The Files and Workspace Changes tools reuse the workbench's list/detail area.
Resources opens the same project file editor under Project Files. Switching
between Resources and the conversation Files tool keeps one set of editor tabs
and unsaved buffers. Use the Resources drop-down to open Conversation Materials or Bookmarks. Editor tabs, unsaved buffers and Git selections belong
to the project and survive conversation switches. Returning to Conversation restores the transcript and draft.
These are human development controls: Agent planning/read-only mode does not prevent
your own edits or shell input, and these ports are not registered as Agent tools.

The editor supports UTF-8 files up to 2 MiB, syntax highlighting, search/replace,
independent undo histories, file/folder operations and Cmd/Ctrl+S (Shift for Save All).
Saving preserves BOM and LF/CRLF. Mixed endings, unsupported encodings and binaries
open read-only. External changes reload clean buffers; dirty buffers offer a comparison,
reload or explicit overwrite. Unsaved buffers are privately checkpointed after a short
idle interval, never automatically written to the project. A restarted window can use
**Recover unsaved files** to recover another window's saved buffers without replacing
its existing buffers. A hard crash before an outstanding checkpoint completes can lose
those newest keystrokes. Closing a modified tab offers Save, Discard or Cancel.

The project file workspace uses a compact directory tree, preview/pinned tabs,
clickable path breadcrumbs and a cursor/encoding/language status bar. Single-click
previews a file; double-clicking or editing pins it. Folder and file menus contain
file management, quoting and terminal actions. Search preserves the expanded tree
when cleared. The file tree’s more menu includes **Collapse all folders** and
unsaved-file recovery. No Timeline panel is shown. All saving remains manual; this
interface does not run a formatter or rewrite indentation on open/save.

Markdown files (`.md`, `.markdown`, `.mdx`) open in **Reading** mode by default
(jumping to a specific line number or opening a newly created empty file opens **Source**
mode directly). Use the toolbar switcher (**Reading** / **Split** / **Source**, or
`Ctrl/Cmd+Shift+M`) to switch modes without losing scroll position or edits, toggle the
collapsible document **Outline** sidebar, or press `Ctrl/Cmd+F` to search inside the
reading view. Reading mode renders GitHub-style Markdown including YAML frontmatter
metadata, GitHub Alerts (`NOTE`, `TIP`, `IMPORTANT`, `WARNING`, `CAUTION`), offline
syntax-highlighted code blocks with copy buttons, HTML tables, centered sections, and
collapsible details. Heading links jump within the preview, and relative document links
open in the editor. The preview displays supported repository images up to 2 MiB each.
External images and badges display their alternative text. Embedded scripts and arbitrary
HTML styles are excluded from the preview.

The offline format registry covers common source languages (including Rust, C/C++,
PHP, Java, Go, C#, Kotlin, Swift, Python, Ruby and Lua), JS/TS/JSX/TSX, Vue/Svelte,
HTML/CSS/SCSS/Less, Markdown code fences, JSON/JSONC, YAML/TOML/XML, SQL, CSV/TSV,
shell/PowerShell/batch, configuration and engineering files. Full names such as
Dockerfile, Makefile, Cargo.lock and Git dotfiles are recognized alongside extensions
and executable shebangs. Unknown formats use plain text; unsupported encodings and
large files retain the existing read-only restrictions. Legacy/lightweight modes
provide syntax coloring without promising semantic analysis or uniform folding.
The status-bar language selector changes highlighting only. Editors and Git diffs
share the format registry and theme, with no downloaded fonts or runtime CDN.

Git separates working changes from staged changes and provides comparison, stage/unstage,
discard/recovery, commits, branches, history and fetch/pull/push. Its Worktrees
action opens the same panel as the conversation sidebar. A commit includes only
the approved staged snapshot. Type a message to use it unchanged, or leave it empty and
click Commit to generate a description and commit automatically. Generate Message fills
the field without committing. The message-language selector and Settings → Workspace → Git share
one project preference: System, English, Simplified Chinese or Traditional Chinese.
System means the initiating client's OS/browser language, independently of UI language.
Generation uses the configured utility profile, otherwise the project's current model;
it makes one tool-free model request using staged changes. CLAT builds a local
inventory of changed files and sends binary files, recognized dependency lockfiles,
and minified JavaScript and CSS as statistics. A single text patch larger than
32 KiB is also statistics only: the prompt keeps the path and added/deleted
counts and records that the patch was omitted for size. When the remaining text
patches exceed the model window, it keeps small patches and selects changed
lines from larger patches across files. Handwritten messages use a staged-change check without building patches.
When a commit-message request ends, CLAT refreshes the allowance for the
account that generated it, including when generation fails. A successful
handwritten commit refreshes the active model’s allowance. These lookups run
in the background and use the provider’s balance or quota endpoint.
Editing the message, changing its language or cancelling generation
stops automatic continuation. Changes to
HEAD/index invalidate approval; the generated description remains available for review.
Retries reconcile the original operation rather than producing another commit.

Settings → Workspace → Git saves the following preferences per project. Both switches
start off.

- **Stage automatically when nothing is staged** skips the staging confirmation
  when committing and stages the listed working changes, including untracked
  files. An existing staged selection is committed as-is. Generate Message
  still asks before staging.
- **Push after committing** runs Git push after a successful local commit,
  using the repository’s push configuration. A failed push keeps the local
  commit. CLAT keeps failed or uncertain push results visible and never retries
  them automatically. A successful commit and push closes the operation result.
- **Commit instructions** guides the model when generating a commit message,
  whether you choose Generate Message or commit with the message field empty.
  Handwritten messages are used as entered.

Git uses installed system Git and its credential helper/SSH agent, hooks, filters and
signing. Set up missing authentication in the built-in terminal. Pull follows explicit
repository configuration, or uses fast-forward-only when none is configured. Unsaved
editor buffers block branch switching/pulling in the client. Advanced conflicts/rebases
and force pushes belong in the terminal. Restore lists retained discard backups; newer
working edits are never overwritten by recovery. File-operation snapshots and backups
are bounded; oversized operations fail with the source intact. A project mounted below
the repository root cannot commit staged files outside that project: open the root first.

**Terminal** is a separate left-navigation page with a terminal list and selected shell.
CLAT shows localized operation notices in the toolbar and keeps raw errors in
expandable technical details. Shell and command output is shown as written.
It supports up to eight running shells per project, resizing, interactive TUI applications,
search, copying, clear, rename and explicit input takeover. Only one client controls a
terminal; other clients observe it. In the desktop app, the window that is allowed to
type keeps one local connection open for keystrokes and shell output, so a key is not
a separate request. Other windows still only watch. The screen shows what the shell
returns. The Host answers a program's questions about the terminal type, colors and
modes as soon as it reads them, so those answers do not remain on the prompt after
the program exits. Switching a desktop input method with Shift keeps the terminal
responsive: an unchanged composition is not measured again. Ctrl+C belongs to the
foreground shell program, and
Esc does not cancel an Agent run. Page/conversation switches detach the view, not the shell.
Host restart clears the previous terminals and their in-memory output from the
directory. It never re-executes their commands.
On Windows, terminal input/output stays attached to ConPTY even when the Host's
own standard streams are redirected to files, pipes or a service launcher.
The header omits the Shell name when it matches the terminal name. The output
area keeps reading space inside the terminal rather than outside its scroll viewport,
so the scrollbar reaches the pane's right edge. It mirrors the scrollbar gutter on the left;
the complete character grid is centered, including leftover space smaller than one
column. The Shell theme's own prompt indent remains unchanged.
The terminal page disables the outer shared-page scrollbar gutter; only the
terminal's own viewport owns output scrolling.

Settings → Workspace → Terminal controls font, size, weight, line height, spacing, cursor and scrollback.
The default text font is Menlo on macOS and Consolas on Windows, resolved on the
viewing device. Missing system fonts visibly fall back to the system monospace
family. No fonts are embedded; Nerd glyphs require an installed compatible font
selected by the user. Initial defaults are
14px, 1.15 line height, zero spacing, a non-blinking block cursor and 10,000 scrollback
lines. Appearance belongs to the viewing device. Font changes resize the PTY without
restarting the shell. The preview includes CJK, emoji, Powerline and Nerd symbols;
Cmd +/-/0 on macOS and Ctrl+Shift +/-/0 elsewhere adjust terminal text size.

Terminal navigation uses the same project-list and content layout as conversations.
Both sidebar search fields share the same search icon and sizing.
Its sidebar lists terminals across all registered projects and supports search and
per-row action menus. Each terminal row aligns its status icon, name and centered
action button on one line. The project plus button creates a shell in that project;
the title plus button targets the current project. The shell menu names its target.
Running terminals use green icons. Ended terminals use gray icons and stay
selectable while their output is available. Reopening or reloading the terminal
page can replay that output. Entries with no output disappear automatically
after the Host finishes reading the terminal stream.
Closing a running terminal requires confirmation and stops its process tree before
removing the record. Ended records can be removed directly. Bulk cleanup in the
terminal toolbar More menu removes ended terminals only.

Terminal font settings provide System Default and a custom
installed family name. Desktop offers searchable installed families and their real
font faces (for example Light, Regular and Bold), loaded by PostScript identity.
Selecting a face uses that actual design rather than synthesizing numeric weights;
the numeric weight field is hidden for an explicitly selected face. Browser clients
retain manual family input. Custom names are validated on Enter or blur, not on every
keystroke. A failed change keeps the prior font; the effective font and any fallback
are displayed. Valid changes update the preview and existing terminals, remeasure
cells and resize PTYs without restarting shells. Former bundled font selections
migrate to System Default; other saved family names remain custom choices.

A new shell receives measured rows/columns before execution, avoiding the temporary
80-column startup used previously. Terminal cursor focus is independent of hidden
control focus outlines. CLAT leaves zsh/oh-my-zsh/Powerlevel10k configuration intact.
Third-party notices open inside Terminal settings with scrolling and copy/retry
controls; they no longer depend on opening a separate WebView.


### Navigation pages

Resources, Tasks, History and Extensions share the conversation/terminal sidebar
and detail layout. Search, tabs, SVG controls, selected rows and scroll behavior
are consistent. The inspector is hidden while these pages use the content area.
On narrow windows select a row to read its detail, then use Back to list.
Page switches retain queries, filters, selection and reading position; returning
to the conversation restores its transcript and unsent draft.

The conversation sidebar and Settings → Projects share a **Remove from CLAT**
project action. After confirmation, the project disappears from these lists.
Its directory, files, session history and identity remain intact. Selecting the
directory again restores its project entry and access to its existing conversations.
Removing an entry does not stop active work in that project.

Resources keeps Files, Materials and Bookmarks within the current project, with
file previews, attachment previews, source messages, snapshot references and
bookmark removal in the detail area. Its sidebar search retains the localized
file/material/bookmark hint across categories, using the shared navigation field.
Tasks keeps its project selector and existing
type/status filters, schedule forms, execution controls and output. History starts
with current-project conversations and preserves the opt-in cross-project search;
reading a result does not select an active conversation unless Continue is used.
Extensions starts on Installed; Discover has its own query and selection. Choose
an extension to view its actions or review permissions in the detail area. Merely
selecting an extension does not approve it; leaving a review clears credentials
and cancels an unsubmitted ticket. Existing catalog fallback remains available.
The local-token notice appears below the extension cards, aligned with their
left edge in the same content column.

Before selecting an item, Resources shows category guidance and shortcuts;
History offers recent conversations and read-only browsing guidance. Extensions
shows a selection from the public pi.at.cn catalog even on the Installed tab,
without treating catalog entries as installed packages. Catalog preview and
availability labels remain visible; selecting a recommendation opens its details
in Discover. Offline mode uses the existing explicitly labelled preview catalog.

### Git source control

The workspace Git tool keeps its existing entry points and uses the shared
breadcrumb close control to return to the conversation.
On Windows, background Git operations run without opening a terminal window.
Its sidebar combines a compact commit form, conflict/staged/working-tree groups,
repository selection and a commit graph. Hover or focus file rows for actions;
click a file to preview its diff, double-click to pin its comparison tab. Tabs keep
independent reading positions. Comparison headers distinguish HEAD, index, working
tree and historical versions. Small detail areas use unified diffs automatically;
the toolbar also offers explicit layout and previous/next-change controls.

Repository discovery includes the current project, initialized submodules and
independent repositories nested beneath it. Uninitialized submodules are labelled
and never initialized automatically. Scans are bounded and indicate partial results.
Only one repository is selected for an operation; commit drafts, pending operations
and comparison tabs remain attached to it when switching repositories.

The graph walks the current branch or all existing local/remote references without
fetching. Reference tips, including annotated tag chains, are resolved in one batch
and deduplicated before freezing the paginated walk; extra labels do not consume
separate revision slots. Tags pointing to non-commit objects are excluded.
Expand a commit to select its changed files. Merge commits default to the
first parent and allow choosing another parent; root commits compare against an
empty version. Binary, oversized, conflicted and submodule entries show a bounded
explanation instead of an ordinary editable comparison.

With working changes, both Commit and Generate message are clickable. When nothing is staged, clicking either asks to stage all current changes in the selected repository and continue with that action. Declining makes no changes. Conflicts must be resolved first. An unsuccessful or uncertain stage, repository switch or message edit stops the continuation. Existing staged selections are used as-is: unstaged content is never silently added. Generate message never commits.

When the selected working tree is clean and has a configured upstream, the main button becomes **Push N ↑** for outgoing commits, or **Pull N ↓** when incoming commits must be integrated first. Counts use local tracking refs, without an automatic fetch. The commit button also pushes if you enable **Push after committing** in Settings → Workspace → Git. Without an upstream, the existing Git actions remain available and no outgoing count is guessed.

Commits still include staged changes only. An empty message authorizes generation
and commit, while Generate message only fills the draft. The existing project
language setting applies, and Cmd/Ctrl+Enter in the message field submits. Editing
the draft or language during generation cancels automatic submission. Fetch, pull,
push, branches and backup restoration remain in the repository controls. Graph
browsing, repository selection and page navigation perform no remote mutations.

The workspace Changes entry opens the Git tool from either the tools menu or the
right-side workspace shortcuts. Both entry points and the contextual tool menu use the
same icons: a branch for Git, a history arrow for operation records, and a jobs
icon for background jobs. Background jobs opens the retained background jobs of
this project and reads their output. The Current work checklist shows
to-do progress.

Git file-row actions take no space until the row is hovered or keyboard-focused;
touch devices keep the actions visible. Filenames use the available width before
ellipsis, with directory text yielding space first. The `U` badge means an
untracked file; hovering it shows the localized status. These are presentation
labels only: Git's original status data is preserved in core responses.

A partial repository-discovery notice appears inside Repositories, not above the
changed-file list. It concerns the bounded search for nested repositories only;
it does not indicate that the current repository's changed-file list was cut off.

Automatic nested-repository discovery follows local project ignore rules, so
ignored build outputs and temporary directory trees do not consume its directory
budget. Registered submodules and linked worktrees beneath the project are still
listed even when their locations are ignored; outside-project worktrees are not
added. This discovery budget is independent of the number of changed files.

The conversation workspace sidebar prioritizes compact tool shortcuts. It does
not repeat the project/session identity already shown in the application toolbar.
When todos exist, a compact summary shows their completed count and at most two
lines of the current unfinished item. Click the summary to expand the complete
scrollable list; use Plan and goals to inspect the full workflow. Expansion is
retained across updates in the same session and reset when switching sessions.
Normal connection/model metadata stays in collapsed Session details; reconnecting
or disconnected status still appears above the workspace tools.

### Settings layout

Settings uses the shared navigation title spacing, a compact grouped category sidebar with shared icons and the same
search control as the other navigation pages. Search filters category names only; it does not read credential values or
change the open panel. Press Enter to open the first matching category.
All navigation pages share a shell without an extra reserved scrollbar gutter.
Split views, including Settings, own their list/detail scrollers; the outer shell
does not scroll. Split navigation pages, including Help, keep separate sidebar and detail scrollers.
Settings text and cards retain their centered reading width, independently of the
detail scrollbar at the workspace edge.

In the conversation toolbar, Session actions and search use the same top/right
menu spacing as Tools. Clicking Tools while Session actions is open closes that
menu and opens Tools instead.

The detail area has a centered reading column, section headings and grouped rows.
Each category uses a single title row with its scope/effect timing in muted text
beside the name, followed by its description. Scope is shown once; current values
and operation feedback remain with their controls.
About & updates groups application/Host/bundled-backend versions, update status
and controls, and shared-backend management into separate sections. The desktop
welcome dialog and integrated settings reuse the same panel and localized labels.
The native About CLAT and Check for updates menu items both open this panel:
inside Settings when the workspace is available, or as a dialog on the welcome
page without requiring a Host connection. Check for updates also starts the
update check. Menu requests survive page initialization and do not wait for Host
startup; About does not launch a separate native information window or start a Host.
Appearance separates language/theme from conversation reading; terminal settings
group font/spacing, cursor, scrollback and the live preview.
Terminal block elements and box lines are drawn to character-cell boundaries by
the shared Canvas renderer, including in the settings preview. Zero character
spacing adds no extra spacing; it does not remove a font glyph's own side bearings.
The Canvas glyph cache stays connected to the document while hidden so WKWebView
can resolve locally installed fonts consistently. A selected Nerd face supplies
its own icons; CLAT does not bundle or download fonts.
Model profiles, project forms, permissions, integrations, Git and desktop updates use the same card and
control styling. Each category retains its reading position while Settings remains
mounted. On narrow windows, open a category and use Back to list or the top list
control to return to the categories.

Changes still use their existing save behavior: device appearance and terminal
preferences apply immediately, while settings with an Apply/Save button require
that explicit action. Permission confirmation, unsaved form recovery and credential
clearing continue to apply. This layout does not add new Agent capabilities.

Built-in model settings show the Host catalog grouped by the same vendors as
the TUI picker. Choose a model, optionally supply its API key, then
Use model to activate it across projects. A saved key appears as asterisks.
Editing that field changes the button to Save key, which stores the new key.
A saved key can be shown, copied, or cleared. Clearing removes the
remembered key and returns the active route to not configured when that key is
the one in use. Custom profiles remain available below and offer the same
controls when a key is saved. Leaving Settings clears unsubmitted keys. The
project page's alternate-tab links are browser-only; Desktop uses same-window
project switching.

The status panel’s Recent tab shows the conversation title above its project on
macOS and Windows, with how long since it last ended on the right. Less than a
minute reads as just now; longer times use the allowance countdown’s day, hour
and minute form. Choosing a conversation opens it; the title and project are
not separate actions.


### Project display names and pinning

Project rows in Conversations, Terminal and Settings → Projects share a three-dot
menu and the same right-click menu: Rename project, Pin/Unpin project, and Use
directory name. The menu button appears on hover or keyboard focus without
reserving blank text space; touch devices keep it available. In conversation and
terminal project rows, the menu sits immediately left of the new-item plus button.
In Settings → Projects it sits immediately left of the same-window switch button,
so that button stays aligned when the menu appears.
Renaming uses a
small form (Enter saves, Escape cancels); failed saves keep the entered name.
Custom names are trimmed, allow 1–128 Unicode characters, and reject controls.

These preferences belong to the Host storage root and are shared across clients.
Pinned projects appear first, with original order retained within each group;
unpinning restores the original relative order. Lists, project selectors,
breadcrumbs and recent-conversation project subtitles use the same display name.
The tray still orders its six conversations by last opening, not project pinning.
Real paths remain visible in details/tooltips. Names do not rename directories,
change Git identities or Shell working directories, or alter Agent context.
A project with no conversation can be organized without creating a conversation.

Each generated round-end suggestion has a shared sparkle icon. The whole row
still only appends the original suggestion to the draft; it never auto-sends.

### Desktop first conversation

Choose and trust a project directory, then configure a model in the first-use
page. Existing CLI/TUI configuration is reused. Pick a built-in provider or a
custom endpoint; custom local services can omit API keys. **Save and verify**
sends one short, potentially billable request without project or chat content;
**Save only** skips that check. Failed checks retain saved configuration.
**Set up later** opens the workbench for manual files, Git and terminals. The
conversation keeps a configuration entry, and sending an ordinary prompt before
configuration preserves its draft and returns to setup. Finishing setup never
automatically sends a message. Connection checks are also available in Models
settings. See [Desktop](desktop.md#first-use-setup) for recovery and startup details.


## External Agents and ACP delegation

Use **Settings → External Agents** in Web, PWA or Desktop to configure a local
Agent. Select **Delegate to an external Agent** in the composer, or open a new
external session from the active project’s sidebar menu (⋯). In TUI, use `/acp`. See [ACP external
Agents](acp.md) for configuration, commands and capability coverage.
