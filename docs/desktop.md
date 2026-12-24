# CLAT desktop client

CLAT's desktop app is the native macOS/Windows client of the same local Host used by
CLAT's attached TUI and web workbench. The installer contains its own private
backend: installing a separate `clat` command is optional. The CLI remains a
single-file installation with no Tauri or user-side Node/Python requirement.

Settings → General & Appearance includes device-wide background transparency (0–100%, default 0%) and frosted glass. On macOS, a second slider adjusts the native WindowServer blur radius: 0% disables blur, and moving right increases it. On Windows, frosted glass uses a switch and the system acrylic material. Left and right side panels share the sidebar palette, while the conversation uses the canvas palette. Rounded panel corners and gutters reveal the outer chrome background, rather than the conversation background. Regional sidebar, canvas and chrome colors remain distinct as transparency changes; enabling a small amount of transparency does not discard the existing palette. Text and controls remain opaque. Changes persist across projects and restarts. Old frosted-glass switches remain compatible (off → 0%, on → 25%). Blur dragging previews the effect; releasing the slider saves it. If the adjustable native API is unavailable, macOS falls back to the system material and a switch. Browser/PWA windows do not offer these native settings. High-contrast mode keeps an opaque background. macOS native transparency and variable blur use private system APIs in the directly distributed Desktop app; they are not an App Store distribution path.

Scrollbar painting follows the actual native WebView. macOS WKWebView and Linux
WebKitGTK use custom transparent WebKit tracks, even when they accept the
standard scrollbar color property. Windows WebView2 uses standard painting when
supported, with a custom fallback; browser workbenches use capability detection.
All paths share the same activity-driven auto-hide behavior: entering or scrolling
a scrollable region reveals its thumb, which hides after about 1.2 seconds of
inactivity. Hovering or dragging a custom thumb keeps it visible. High-contrast
mode keeps scrollbars visible. Visual appearance and interaction are manually reviewed.

The model picker uses a discrete thinking-intensity slider with a capsule track, an oversized round thumb and in-track stop dots aligned to its travel. Track fill follows the active CLAT theme; the current intensity appears above the track. Stops and labels come from the selected model’s Host-provided `thinking_levels` list, rather than a fixed three/four-level UI table. The entire slider shows a hand cursor when adjustable, and hovering over a stop enlarges its dot. Dragging previews the selection and releasing saves the existing model override; keyboard arrow keys work as well. Unsupported models show Not adjustable. Changes saved during a run apply from the next run. The slider keeps its normal colors while saving.

The composer toolbar groups add, permission, plan, context usage, model/thinking,
pending messages and send/stop controls. Toolbar icons share a centered control
size and stroke weight. The work mode button shows **Plan** or **Goal** beside
the active mode icon. Permissions are recognizable by shape and theme-aware
color: a blue eye for read-only, a green shield with a pen for project write,
and an amber unlocked padlock for full access. The permission popup opens on click or explicit keyboard activation.
Its left edge aligns with the composer's left border, with viewport avoidance.
It shows the current mode and three short descriptions, and switches permissions
directly. Enabling full access requires the existing explicit warning confirmation
inside the popup. Permission, context and pending-message popups share the project
overlay layer, so conversation clipping and the session list cannot cover them.
The add and model/thinking popups use that same layer, surface, padding, corner
radius and shadow. All composer popups sit 12px above their trigger, fit their
content and scroll within the same viewport-aware maximum height.
The model/thinking popup is centered above its trigger. Only context usage
previews on hover or keyboard focus; its unpinned preview closes shortly after
the pointer leaves, and a click pins it. Add, permission, model/thinking and
pending messages open only on click or explicit keyboard activation and stay
open when the pointer leaves. Hovering other controls never replaces an open
popup. Clicking another enabled trigger replaces it.
Click the same trigger again, click outside, move keyboard focus outside, or
press Esc to close. Only one popup is open at a time. Arrow Down enters a popup;
Tab and Shift+Tab move between its controls and the toolbar. The model popup
needs no close button. Context compaction is an explicit action inside its popup.
Pending messages use the context popup's
surface, aligned to the composer's right edge. The queue icon is disabled when
the pending count is zero; it opens the popup only when messages are present. During a
run, Send queues a message for the next model step; **Interject now** on a queued
item stops the current execution and automatically continues in the same
conversation. Each queued item has one compact action row for interrupting,
editing, recalling and removing it. Stop execution using the composer's stop
button; the queue popup does not duplicate it. Images and fixed file references remain attached. Esc dismisses an
open popup first, otherwise stops execution and cancels any automatic handoff.
These visual and interaction details are manually accepted on each platform.

## First-class MCP Servers and Skills settings

The Web/PWA and native Desktop share **Settings → MCP Servers** and
**Settings → Skills**, distinct from **Extensions** (the plugin manager).
Each page can switch between user-level and current-project scope; Project
Settings links to the current project's effective configuration. MCP changes
are coordinated by the authenticated Host across mounted projects when idle;
Skill edits apply to new runs without modifying an in-flight skill snapshot.
Passwords and external-server headers remain private Host state, not browser
preferences. The Host-attached TUI can manage the same sources with
`/mcp manage` and `/skill manage` commands.

## Conversation and contextual tools

In an Agent reply, click a web address and select **Open in browser** to open it
in the system browser. This also works for the default local CLAT Host address.

In the right sidebar, open **Session details** and select **Inspect context
usage** to see the estimate for the next request. The dialog shows the input
breakdown, image usage and output reserve. **Copy full text** includes the
technical details even when they are collapsed. The transcript stays in place.

The conversation sidebar groups projects under a Projects heading. Its add
button opens the desktop project picker (or project settings in the browser),
and its archive toggle shows archived conversations across the project list.
Archiving the open conversation starts a fresh one. From an archived row's
menu, **Delete archived conversation…** permanently removes that conversation
after two confirmations (the second names its title); only archived
conversations can be deleted.
Select **Show more** under a project to reveal six more conversations at a time.
The button disappears when all conversations in that list are visible.
Collapse and reopen the project to return to its initial list.
A new conversation appears with a running indicator when its first turn starts.
It shows an untitled label until the automatic title arrives during the run.
Automatic titles omit Markdown heading markers, so they read as plain text.
In the conversation and terminal sidebars, click the folder to pin or unpin
a project without opening it or changing its expansion state. A filled folder
marks a pinned project. The project menu (⋯) offers the same action.
Click the project name to expand or collapse its rows.
In the conversation sidebar, clicking a project name opens the project and
toggles its session list. Double-clicking the name opens Project files.
While the Host opens a project, its row shows a progress indicator. Once
the project is available, the sidebar can show its conversations while the
main pane loads the transcript. If you select several conversations during
startup, only the latest selection applies when the project is ready.
Switching away cancels the pending selection.
Hover or focus the row to reveal its menu and new conversation button. On
touch-only devices these actions stay visible. The active project's menu
also offers **New external session**. The breadcrumb shows project activity.
Hover or focus a conversation row to reveal its pin control on the left, aligned
with the project folder. The running indicator occupies that slot while the
conversation is running.

Agent questions show options as a full-width list with descriptions below their
labels. Select an option and send the answer, or enter a custom answer when
allowed; declining remains available. A selection does not submit until the
send button is activated.

Toolbar Back/Forward also support Cmd+[ / Cmd+] on macOS and Ctrl+[ / Ctrl+] on Windows/browser workbenches. macOS exposes them in the native View menu. They share the toolbar’s application history boundaries and do not navigate while a modal reader/dialog is open. The embedded, non-modal About and Updates panel does not block navigation, including when its settings page is hidden.

On macOS, entering native fullscreen removes the toolbar space reserved for the
traffic-light window buttons. Native window events restore that space when
leaving fullscreen, without requiring a click or focus change. This also applies
to the welcome page title bar.

The outer window shell does not scroll, including during focus and message
navigation. The toolbar keeps its full height; lists, messages and tool contents
scroll inside their own panels.

Both user questions and Agent replies offer Copy, Bookmark and a timestamp in
one compact action row. The whole row appears together on message hover or
keyboard focus, and remains visible on touch devices. Icon sizing and spacing
are shared between both roles. Copy preserves the original message text and
briefly shows a checkmark on success; bookmarked messages keep the bookmark
highlighted when the row is shown. Timestamps from today show only the local
time; other dates show the full local date and time. Labels and accessible
names follow the selected interface language.

Saving Rust toolchain and Cargo configuration files reports the pinned local
toolchain status or changed configuration keys in the editor status. See
[Rust development support](plugins.md).

Git change-group headings keep a stable height when hover actions appear. File counts sit at the right edge normally and move left to make room for those actions on hover or keyboard focus; the file list does not shift vertically.

History controls use compact circular icons: the top upward-to-line button loads earlier messages, with a spinner during loading. The bottom button jumps to the latest messages; during an active run it stays visible and shows three dots moving in a wave. Hover or keyboard focus reveals the downward arrow. After the run it shows an arrow only when away from the bottom. Both controls retain localized tooltips and accessible names; reduced-motion mode disables animation.

Loading earlier messages preserves the current reading position without a scroll animation. Prepending, process folding, preview sizing and removal of the exhausted loader share one synchronous position-restoration step with native scroll anchoring temporarily disabled. The reading anchor is captured when the page arrives, so scrolling while waiting for history does not return the reader to an older position. Long-message previews settle to their collapsed height before the reading position is restored, avoiding delayed height changes after each prepend. Hidden process rows are excluded from reading anchors. Explicit navigation retains its smooth scrolling.

While following the latest message, the transcript stays at the bottom as the
composer shrinks after sending, the run status updates, and the first reply
appears. This also applies when earlier turns already fill the viewport.
Scrolling up pauses following until you return to the bottom.

**History timeline** opens the shared Desktop and Web/PWA execution workbench. Recent sessions and cross-session results stay on the left. The timeline and collapsible turns show execution order, and the right pane loads details for the selected record. On narrow windows, details open in a drawer. Use **Refresh snapshot** to read newly committed records. See [history timeline](history.md) for search scope, precise navigation and the available record details.

Single-choice dropdowns in sidebars, pages, and dialogs use the task filters’ rounded field and chevron. The option menu uses the platform’s native picker. Settings uses its own field style.

Long user messages show a six-line preview with a fading lower edge. The entire collapsed text bubble is clickable (also Enter/Space), opening a centered Markdown reader with a blurred backdrop. The reader fits its content up to the window height limit, then scrolls the message while keeping the header and Copy full text button visible. Copy full text copies the original message, including Markdown syntax. Escape, Close or clicking the backdrop dismisses the reader without expanding the conversation or changing its scroll position. Attachments remain separate. Search hits in hidden text open the original text and highlight the exact match. Precise message navigation opens the Markdown reader. Web and Desktop share this behavior.

User messages preserve entered line breaks in the conversation and full-message reader.

Each Agent round has one process header below its initial user message. While
running, it displays an updating elapsed time and keeps process entries visible.
Mid-round user messages have extra space above the bubble to separate them from
the preceding activity, with a smaller gap before the conversation continues.
The current-action label below the live conversation has a rotating progress icon and uses a slow text-only spotlight
for thinking, tool work and response generation, with explicit approval/answer
waiting states. The reasoning preview itself stays static. Completion or a lost
connection clears the live activity; reduced-motion and forced-color settings
use static, readable status indicators.
Conversation body text uses 14 px (weight 300 for assistant replies, 400 for your messages) with platform font smoothing.
Emphasis and interface labels retain their separate weights. Thinking uses a
compact brain icon. In the conversation and history timeline, web searches use a
globe, file reads use an open book, file writes and edits use a pencil, and
commands use a rounded terminal. Agent questions use a circled question mark,
and MCP calls use four small circles. Other unrecognized tools use a wrench.
Tool details show the original identifier. Once the actual terminal event arrives,
the process collapses behind the elapsed-time chevron, leaving the last nonempty
answer visible. User inputs, failures, permission refusals and interruptions
remain visible. The process reading preference can keep completed rounds open;
individual toggles last for the current conversation view. Toggling a round
anchors the elapsed-time header while process rows expand or collapse below it.
Historical durations
based on message timestamps are marked approximate; missing times remain unknown.

The conversation map appears even for a single known round and remains available
with the desktop sidebar open; it is hidden only in narrow reading areas. It has one mark per round. The mark appears when the question is admitted. While the round is still running, the hover preview uses the first reply; after the round finishes, the preview is the final answer. Assistant text from a step that also calls tools is commentary: it stays in the process fold and never becomes the final answer or its preview. The question is on top, followed by the answer, using the session
list font size. The preview reserves one line for the question and three for the answer,
and skips blank lines in the source. Steering does not add marks. Search and exact message
navigation reveal hidden process content when needed. Completed compactions have
an independent disclosure showing the available journal range, distinct record
count, estimated source tokens and expandable context summary. Missing legacy
statistics are omitted. These are presentation projections, not changes to the
journal, compression algorithm or model context.

In the wide conversation layout, the session list defaults to 280 px and the right
panel to 320 px. The Resources sidebar also defaults to 280 px.
Drag the right edge of the conversation project list (no visible divider line; the
pointer changes to a horizontal resize cursor) to resize it between 260 px and
360 px; other pages follow the same saved sidebar width. Double-click the edge or
press Home while it has focus to restore and save the 280 px default.
Drag the right panel divider to resize it. Double-click
the divider or press Home while it has focus to restore and save the default width.

The work area has two reusable columns. **Conversation** shows the session list
and chat/composer. Project files, workspace changes, captured turn operations,
background jobs and plans/goals replace both columns with their own list and
details. Workspace changes, operation records, background jobs and the empty
goal view use the project-file view's centered icon and guidance layout;
selecting a list item opens its normal details. The right work-area overview is temporarily hidden and restored when
returning to the conversation. File viewing and editing/saving are described
under Human development tools below.

Git settings holds the generated commit-message language and the commit graph's
reference scope in one card with a divider between the two rows. The sparkle button inside the commit-message field generates a
message for staged changes. A thin divider separates repositories from history.
Both sections form one bottom-aligned group. The repository list expands to its
full content height without an internal scrollbar. The handle above the group
resizes only the scrollable commit graph; opening repositories leaves the graph
at the bottom. When the graph is collapsed, the group uses only its content
height and the resize handle is hidden. Reopening the graph restores its saved
size preference, limited by the space left after the repository list.
Selecting a commit expands its changed files; selecting it again collapses them.
Repository names come from each repository's own path (the project directory
name for the root repository), so selecting a sub-repository does not rename
the root entry or mix its name with another repository's branch.

Opening a tool replaces the conversation area with that tool; there is no tab
bar. The top breadcrumb shows the actual view hierarchy, and the existing Tools
menu switches tools without accumulating views. Conversation remains
mounted with its draft, images, file references, reading position and list state.
Use the × beside the last breadcrumb level of a tool to return to the
conversation. Esc dismisses temporary UI first, then returns from a
tool to Conversation without also stopping a run. Back/forward follow view
changes. On macOS, **View → Back / Forward** and `⌘[` / `⌘]` use the same bounded
application history as the toolbar arrows, through a direct native-to-renderer
navigation dispatch. Browser/Windows shortcuts use `Ctrl+[` / `Ctrl+]` (browser
macOS uses `⌘[` / `⌘]`). Modal dialogs block these navigation requests.
Narrow windows show a list, then details with a Back to list action.
Session changes invalidate the previous tool's ownership. Runs continue while
the user reads tools; the Conversation tab indicates activity and pending input.

The pending-input popover shows each message and its attachments. **Next turn**
waits for the active turn to finish. **Interject** sends the selected message
in the current turn. Edit, recall and removal target the selected
message. The PWA uses the same controls.

The composer and **Plans and goals** share one Host workflow. Plan Mode shows
its own pending, enabled or disabled state. When the agent requests review,
**Send feedback** keeps Plan Mode enabled and passes your feedback back to the
agent. **Approve and exit Plan Mode** approves the exact reviewed revision and
ends Plan Mode without starting a goal. The plan details also offer a separate
local action to run the plan as a new goal or with the current goal.

The plans/goals tool has a grouped list of plan revisions, the current goal and
model-maintained to-dos. Create a goal with **+ → Goal** in the composer and
send the objective. Goal details show the active, paused, blocked or complete phase. The strip attached above the input shows the current
objective and offers pause, continue, delete and details. In goal details, a
human-acceptance goal stops at
**Awaiting acceptance** when the agent submits its result; it is completed only
by an explicit acceptance. At that point the goal strip offers acceptance and
feedback actions. After acceptance the strip disappears; the completed goal
remains visible in **Plans and goals**. **Give feedback and continue** records the feedback
and resumes the same goal. Goal continuation has no local cumulative execution cap. Restart restores documents and progress, never silently rearms execution.
Visual appearance and all interaction are accepted manually on macOS/Windows.

The installed display name is **CLAT**: `CLAT.app` on macOS, and CLAT in the
Windows Start Menu and shortcuts. The desktop executable remains `clat-desktop`
(`clat-desktop.exe` on Windows), with application identifier
`com.artec.clat.desktop`. The separate CLI executable remains `clat`; desktop
release assets keep the `clat-desktop-` prefix.

## Install and open a project

Desktop installers ship alongside CLI archives in each desktop-enabled formal
[GitHub release](https://github.com/artec/clat/releases/latest):

- macOS 13+: choose `macos-arm64.dmg` or `macos-x64.dmg`, then drag CLAT
  into Applications.
- Windows 10 22H2 x64 / Windows 11 ARM64: choose the matching `windows-*-setup.exe`.
  Installation is per-user. The installer bootstraps shared Evergreen WebView2
  when needed; it does not ship a browser runtime or modify your CLI PATH.

### Windows distribution channels

The planned Microsoft Store edition is intended for general users, with
installation and updates managed by the Store. It is not available yet:
developer-account approval, app certification and the Store packaging/submission
workflow are still pending. Do not use the GitHub updater for a future Store
installation; that channel must use Store-managed updates when implemented.

The currently available GitHub edition is intended for developers and advanced
users who can verify the release source. It uses the built-in desktop updater or
manual installation. Its Windows installers are Authenticode-signed in CI with
a Certum cloud certificate (publisher `CN=Artec Inc.`, RFC3161 timestamp): the
installer, the embedded backend and the packaged CLI executable all carry the
signature. SmartScreen may still show an initial reputation note until the
certificate accumulates history, and endpoint security or managed-device
policies remain the device owner's decision. CLAT update signatures verify
update integrity independently of this publisher signature.

If security software blocks a download, keep the exact detection details and
request vendor review or an administrator's assessment of that specific file.
Do not disable system-wide protection to install CLAT. GitHub availability does
not guarantee that a device's security policy permits installation.

From v2.1.2, each macOS architecture has three files: the DMG for installation,
an App archive for automatic updates, and a combined SHA-256 list. Windows has
one installer/update EXE and its checksum. All signatures live in the shared
`latest.json`. Users of v2.1.1 or earlier must manually install v2.1.2 once;
subsequent releases use the new built-in update path.

Choose **Open project**, select a directory and explicitly approve
project trust when requested. Model configuration, permissions, tools, sessions
and tasks use the existing workbench and the Host's normal policies.
Context usage estimation rechecks the full request during image offload only
when an image is actually removed; text-only history entries do not trigger
repeated full-history estimates when an older session exceeds its context budget.
An over-budget session still reports its estimated context usage and capacity.
If an estimate cannot be read, the usage popup shows an unavailable state instead
of remaining in the loading state.
On later launches, CLAT reopens the last project viewed in the desktop workbench
and starts its packaged backend if no Host is running. It rechecks directory
availability and trust; saved UI preferences never grant trust. If recovery
fails, the welcome page keeps the reason and lets you choose a project manually.
Desktop remembers window size and position across a full quit and relaunch.
Screen fitting leaves an already in-bounds position untouched, avoiding a
redundant native move that could overwrite pending position restoration.
The startup logo is a fixed, non-scrolling cover while restoration is pending.
Its CLAT wordmark uses gray lettering with a white spotlight sweeping from left
to right; the icon stays still. Reduced-motion and forced-color preferences use
static text, and startup proceeds as soon as restoration finishes without waiting
for an animation cycle.
The welcome page, startup cover and desktop controls use the workbench's neutral
grayscale surfaces and CLAT blue, including the `#0c416f` primary button color.
This is a single startup attempt: disconnection or **Stop shared background**
does not automatically restart the Host. Opening a project restores its normal
Host-owned session state without sending a prompt or restarting prior work.
Switching conversations across projects also updates the desktop's remembered
project, so reopening after an update returns to the active project's session.
The initial window shows a CLAT logo while discovery, project restoration and
workbench navigation are pending. It reveals project selection only when needed
or when an error requires recovery, rather than flashing that page on every launch.
Project memory is desktop-only and shares the locked UI preference file with
language and update preferences; it does not change TUI's current-directory rule.
The application toolbar uses the native title area: macOS overlays the web
content beneath the titlebar, keeps the system traffic-light controls vertically
centered with the 48px toolbar, and reserves space for them. Windows uses a custom
title area with minimize, maximize/restore, and close controls. Drag empty toolbar
space to move the window; double-click
it to maximize/restore. Interactive controls do not start dragging. Closing still
hides the window and leaves the shared Host running. On the welcome page or an
older Host without the toolbar, a compact draggable title area remains available.
Native window commands share the existing main-window, exact-origin, and verified
Host checks; no general-purpose native window API is exposed.

The macOS **View** menu includes **Page Zoom**, with **Zoom In** (⌘=), **Zoom Out**
(⌘-), and **Actual Size** (⌘0). Windows has no application menu bar, so its
WebView2 default zoom handling is replaced by the same bridge actions for
`Ctrl+=` (including the plus/numpad keys), `Ctrl+-`, and `Ctrl+0`. Zoom uses
fixed browser-style levels from 50% to 200%, applies to the main window content,
persists in desktop preferences, and is restored when navigating between the
welcome page and the workbench.

The toolbar and right work area remain available across content pages. Desktop
update/about actions live under Settings → Updates and about in the redesigned
workbench. macOS retains standard system editing/window menus. Native completion
notifications show the run or background job outcome, the project folder name
and elapsed time when available. Completion and pending approval/question
notifications keep conversation text and raw diagnostics in the app, are
suppressed while the main window is visible and focused, and are configured
under a single **Notifications** section in **Settings → General & appearance**
(replacing the browser-only online page notifications control in Desktop).
Desktop sends system notification banners silently and plays the selected
completion sound directly (default `Funk` on macOS, `Default` on Windows;
configurable with live preview or muted) when CLAT is in the background, hidden,
or minimized, so Do Not Disturb or a disabled banner toggle does not silence the
alert when **Play sound when desktop notifications are off** is enabled. Set
`CLAT_NO_BELL=1` to mute notification audio or `CLAT_BELL_COMMAND` for a custom
detached sound command. Clicking a notification opens its project and admitted
session.

Desktop controls use the page's external stylesheets on both the welcome page
and Host workbench. The bundled terminal and editor also generate runtime style
sheets for cell metrics, fonts, syntax colors and cursors. Host CSP permits these
styles while scripts remain restricted to same-origin assets, without inline
scripts or eval. Terminal font selection and a custom family name share one row
below the section heading; unavailable local font faces report an error.
The desktop panel closes with the top-right × button, which has a localized
tooltip and accessible name; closing the panel does not stop the shared Host.
Its corner positioning is owned by the native bridge and remains correct when
connected to a compatible Host whose stylesheet predates that button.
The current Windows notification plugin only reports clicks while the banner is
on screen. Historical Action Center clicks and cold-start activation are not
supported yet; restore the app through its tray when the banner has expired.

## Coexistence and background work

Desktop, CLI/TUI and PWA share the current storage root, normally `~/.clat`.
There is one Host/writer, not a second desktop database. Each project's active
session remains shared across its clients. Desktop uses one main window.
The shared UI frame has fixed navigation, one content area and an optional right
extension area. Only Conversations contains the project/session list and chat
detail; Search, Tasks, Resources, Extensions, Settings and Help own their content
pages. Returning to Conversations preserves its draft, reading position and
panel preferences.
Opening Settings → Projects shows the trusted project directory immediately and
refreshes it. The conversation breadcrumb project name returns to that project's
conversation list and keeps the current draft.
Conversation text fades out above the floating composer and stays hidden beneath
the input area, including when window transparency is enabled.
Live output follows the bottom of the conversation. Scrolling up pauses follow
immediately, even while the agent is writing or running tools. Scroll back to the
bottom or use the floating latest-message button to resume. Sending a new question
from the current conversation also resumes follow when the send is accepted,
provided you stayed at the same reading position while it was being sent.
While reading earlier messages during a run, the button shows animated dots and
reveals the down arrow on hover or keyboard focus. With reduced motion enabled,
it shows static dots.
Extension navigation, built-in extension lists and overviews, composer shortcuts,
and extension help use the same puzzle-piece icon.

From the v2.1.2 coexistence baseline, official CLI/Desktop versions need not match:
authenticated Host/wire/journal contracts and native-client capabilities decide
whether they can share the running Host. Development builds retain strict
executable identity checks. Installed CLI/Desktop versions and the running Host
version are separate; replacing an installed executable does not itself replace
its running process.

A newer packaged backend uses the Host's existing atomic idle takeover during
activation. It never downgrades a newer Host. Missing/incompatible
Hosts are reported explicitly; reconnecting does not silently start another one.
From v2.2.0, automatic discovery and subsequent refresh use one core coordinator:

- A compatible Host is connected directly. During initial activation, a newer
  packaged backend can take over when idle; a busy compatible Host remains usable.
  If Desktop attaches to an older, busy Host, the running version and pending
  installed backend are shown in **About & updates** and in the main update rail,
  even when there is no new installer to download. Once the Host becomes idle,
  Desktop automatically attempts a handoff **only after the current workbench
  reports no unsent text, attachments, composition, pending operations, or
  uncommitted project drafts**. While drafts remain, the existing page and old
  Host are retained, and the update stays pending. The panel also offers
  **Activate updated Host** when idle for an explicit retry.
  Core re-discovers the authenticated Host, verifies its exact instance ID,
  trust and idle state, atomically requests takeover and waits for the exclusive
  storage root and port before launching the staged backend. A successful
  replacement must advertise a *different* instance, the installed product
  version, and the exact staged build fingerprint. Only then does Desktop
  navigate to the new Host. No arbitrary process termination or version
  downgrade is permitted.
- Equal/newer compatible Hosts are reused; an older backend never downgrades one.
  Incompatible protocols, unavailable projects, missing trust and failed takeover
  acknowledgements surface errors instead of forcing a stop or starting a second
  writer. Development backends require explicit startup for mismatched builds.
- Missing/disconnected Hosts require **Open project** to start. Switching Hosts can
  briefly disconnect other clients; refresh the PWA or reopen a current TUI if
  needed. Existing tasks must finish before automatic takeover is accepted.

The welcome page refreshes connection errors and their recovery. Settings shows
the verified Host connection separately from installed versions.
**Stop shared background** suspends automatic discovery in that Desktop process until
**Open project** succeeds (or Desktop is restarted), so its own polling does not undo
the stop.
Automatic desktop connections use `127.0.0.1:2691`; use the browser for an
explicitly configured custom-port `clat serve` instance.
**Settings → Remote → Feishu → Start receiving** opens the Feishu long
connection inside that same background. **Telegram → Start receiving** opens
that bot's long poll in the same background, and both can be on together.
Closing the window leaves them up. **Stop receiving** ends only the channel
you are looking at. **Stop shared background** ends all of them. The next
time the background starts, each saved **Start receiving** choice connects
again.

- Closing the window hides it; restore through the tray/Dock or launch again.
- **Quit desktop** quits the GUI. The app menu (including ⌘Q on macOS) and settings
  check the shared Host for work across projects and ask for confirmation
  if any work is in progress or the status is unavailable. The confirmation names
  each project and what is still going on — an open terminal, a running conversation,
  a Git operation, a background job — and where to close it. Quitting the desktop
  leaves that work running. The Host and its tasks continue if you confirm.
- **Stop shared background** explicitly stops the shared Host and affects all clients.
- Uninstalling the GUI does not delete shared data, the independent CLI or an
  already running backend.

Backend executables run from versioned, digest-checked desktop cache slots.
The core owns staging and runtime leases, so updating installation files cannot
replace an executing Windows backend. Current/previous and leased runtimes are
retained. Do not manually delete a running runtime's cache.

The Web/PWA **Settings → Updates & about** page shows the connected Host version
reported by `host.describe`; it refreshes when entering the page.

## Desktop updates

Automatic update checks are shared with `/settings` in the local TUI.
Desktop **Settings → Appearance** also shares message timestamps and the
default process display for completed turns. Desktop reads the shared values
when it starts, returns to the foreground, or opens Settings. Until either
client saves a process display, Desktop keeps its existing choice.

If Desktop and the attached TUI share a Host, task completion sounds are
silent whenever either client is in the foreground. When only the TUI has
focus, Desktop can still show a silent banner if enabled.

The app checks on startup and every 24 hours; automatic checking can be disabled.
A page indicator announces available updates. Checking never downloads or installs
without a user action. The panel exposes download progress, install and cancellation.

In Web/PWA and Desktop, live model-request notices show the vendor of the built-in
preset (for example, `GLM · glm-5.3`). Custom routes retain their protocol label.
The label comes from the run's frozen configuration, not the next-run model
selection; original protocol identifiers in events and journals remain unchanged.
Older Hosts without run metadata retain the original protocol label.

The navigation rail shows the **current conversation model's** remaining Plan
allowance when its provider supplies a percentage. It does not enumerate other
models or accounts. The ring represents the lowest remaining percentage among
that Plan's windows; hover or keyboard focus opens a card with window percentages,
provider-reported reset times and time remaining, and the last query time. Unknown
reset metadata is omitted, and reaching a reset time does not fabricate a new
quota. A wallet balance, such as a DeepSeek account, uses the same control
without a progress ring. The button shows at most three characters inside
a same-size wallet outline open on the left and right, with no currency sign; the card lists each exact
amount, its currency and the last query time. A zero balance is marked, and percentage thresholds are not applied.
When a percentage is also present, the ring remains. Switching
conversations or models clears the previous reading while fetching the new
one; unsupported providers and failed readings hide the control. Monitoring
continues through the existing Host monitor, without extra provider requests on hover.
Desktop updates take priority in the same rail position. The update card uses the
same hover behavior and shows current/latest versions, package size when known,
and download progress, with the existing download/install/cancel actions.

In the workbench, an update shortcut appears immediately above Settings in the
navigation rail when a new version is available. Click the download icon to
start. While downloading, it becomes the same compact ring used for allowances
and shows a number from 0 to 99 when the total size is known. With an unknown
total, the ring spins without a number. The hover card shows version and transfer
details. Once verification succeeds, a package icon with a checkmark appears.
Click it to install and restart. Download completion never starts installation automatically.
Click a busy or failed shortcut to view status, cancel a download or installation
wait, or retry. Draft protection failures open this status panel immediately.
Navigation and About share one update operation across project switches; installation
retains all existing draft, signature and Host readiness safeguards. The shortcut
is Desktop-only and does not appear in Web/PWA.

On macOS, choose **CLAT → Check for updates** to open updates and check
the official CDN. In the redesigned workbench, use **Settings → Updates & about** on both
platforms; native menu actions navigate to that same settings page. The welcome
page retains **Settings and about**. When connected to an older Host without the
integrated settings surface, Desktop retains its compatible standalone panel.
Windows has no application menu bar.
The panel identifies
the available desktop version and shows download progress. Choose **Download
update**, then **Install version …** after signature verification. Successful
installation restarts the desktop app. On macOS, the updater waits for the old
process to exit, then reopens the same installed app through Launch Services.
Background checks only announce updates.

The desktop updater and `clat upgrade` have separate installation targets and
signing roots. Neither overwrites the other's executable. Both use the same
formal release version and publication batch.

Downloaded packages require a signed release index, exact repository/version/
architecture matching and a Tauri package signature bound to the announced
version. Downgrades, malformed metadata and invalid signatures are rejected.
Installation checks every mounted project and waits for running conversation
turns and context compaction. Other Host-owned state does not hold up installing
the desktop package. Cancellation leaves work running; a new task racing the
check keeps its original cached Host alive.

The composer saves unsent text and images locally for each project and
conversation. Reopen a conversation after restarting Desktop to restore its
draft. The composer also saves drafts before the first message is sent.
Quit from the Desktop settings once draft writes finish. Before using the
native project picker or updating, finish any protected work flagged by the
desktop bridge. The in-page project list switches projects without stopping
their runs. In Settings → Projects, the active project is labeled beside its name.
The workbench bridge checks inactive projects and conversations, staged images,
unfinished submissions, composition and custom answers before its Open project,
Install and Quit actions. Installation preflight checks all owners before any
project locks its input; a rejected request leaves every project editable.
The single native update/about panel follows the active project's settings.
Checking for updates
preserves this work. Image drafts, approvals, queues and active
runs also block backend takeover; the updater never clears them to make progress.
The composer and attachment inputs stay locked while installation is waiting;
cancelling the wait restores editing. Checking and downloading can also be cancelled.
Once native installation begins, it cannot be cancelled or interrupted by quitting
the desktop app. An operation in progress excludes repeated update requests.

Download or verification failures allow another download. An interrupted or
cancelled download keeps the bytes already received for that same announced
package, including when a proxy change drops the connection. The next download
continues from those bytes. A different announced version starts over. A server
that ignores a range request, or rejects the saved prefix, downloads that
package from the start once. Signature verification still happens only after
the package is complete. If native installation
returns an error before handing off to the Windows installer, the same verified
package remains available for retry during this desktop session. Restarting the
app drops that verified copy, so installation after a restart downloads the
finished package again. An unfinished download is kept and continued. The panel
also links to the official GitHub installer for manual recovery. After a Windows
installer takes over, its own result UI reports
any later installation failure; reopen CLAT or use the installer to retry.
Neither failure recovery nor cancellation stops the shared Host or clears its data.

macOS release artifacts use Developer ID signing, Apple notarization and stapled
tickets. Windows installers carry the CI Certum Authenticode signature described
above; desktop update signatures remain mandatory and independent. See
[release signing](releasing.md) for the owner-side procedure.

External MCP programs still need their configured executables. Finder's PATH can
differ from a terminal's PATH; configure absolute executable paths when necessary.


## Language

The welcome page and workbench offer English, 简体中文 and 繁體中文, plus
following system languages. The desktop choice controls the embedded workbench,
native menus, notifications and update messages. It is separate from terminal
and ordinary-browser preferences. Switching keeps drafts, pending interactions
and update progress. Windows installers offer all three languages; macOS
system-owned dialogs retain the operating system's language behavior.
See [Interface languages](localization.md).

## Local desktop testing

From the repository root, run `bun start` to stage the matching private backend
and open the desktop development app. Use `bun app:build` to create a native
release-mode test installer with the current icons in `dist-desktop/`, or
`bun app:test` for packaging/release-tool contract tests. The target architecture
and workspace version are automatic. Development builds keep strict backend
identity checks; they never terminate a busy Host to make a test start.

Appearance is reviewed manually. CSS, icon and catalog-wording edits do not
select the Desktop native/tooling/browser jobs; language keys and parameters
still receive a lightweight check. The browser suite protects native actions,
update lifecycle and unsent work, without pixel or layout comparisons. See
[verification policy](testing.md#web-and-desktop-presentation-changes).

`bun start` uses Cargo's debug/incremental cache in the workspace target directory;
after staging the backend it uses that binary's normal `host status` / `host stop`
management commands to stop an existing Host and waits up to 30 seconds for it to
go offline before launching Desktop. This development-only restart ends running
Host tasks and terminals, just like manually invoking `clat host stop`; a failed
stop cancels startup and never force-kills the process. No discoverable Host means
there is nothing to stop. Installed Desktop and release builds keep their normal
Host lifetime policy.
It does not build a release installer. Both backend and GUI use the same native
target and build environment. Cargo still checks source freshness on every start,
but unchanged development backend resources and their manifest retain their
timestamps, avoiding needless resource rebuilds. Release packaging still stages
its resources afresh. The first build, dependency/toolchain changes, and changes
to embedded `web/` assets can require Rust recompilation. CLI-only builds without
an explicit target and test/release builds have distinct cache entries; they do
not guarantee a warm desktop development build.

Local test bundles have not completed production signing/notarization. Formal
publication continues to use the owner's existing signed-tag/CI/`./publish`
flow; see [release signing](releasing.md). Neither local command uploads or
publishes anything.

The desktop development and publication entry points run TypeScript directly
with Bun; they do not launch Python or a separate Node runtime. Dependencies
are pinned in `desktop/bun.lock`. The installed applications remain native
Rust programs and require none of these development tools.

The application/Dock icon derives from `desktop/icons/clat.png`. The macOS
menu bar uses the white `desktop/icons/clat-stat.png`. The Windows tray uses the
blue `desktop/icons/clat-tray-windows.png` for visibility on light and dark
backgrounds, including the hidden icons panel.


### Navigation settings and directory selection

The workbench integrates Updates and about into its settings page. The welcome
window retains its own small native controls. Update stages show applicable actions;
exiting Desktop and stopping the shared Host remain separate operations.
`desktop_pick_directory` returns only a selected directory. It does not open a new
page, trust the directory or mount a project: the workbench performs explicit trust
and mounting after selection. Existing `desktop_open_project` keeps its whole-window
welcome/open behavior. Both commands retain the verified-origin guard.

Native open/install/quit checks include unsaved settings and task editors across all
mounted project views, in addition to conversation text, attachments, composition and
in-flight submissions. Sensitive values are not cached for navigation recovery.
Browser bridge tests are not evidence of the native OS picker or update installer.


## Reading typography

The workbench uses system sans-serif text with a shared reading scale: conversation
and historical message bodies use 14px text (weight 300 for assistant replies, 400 for your messages) with a 1.7 line-height ratio. Message
bodies request grayscale font smoothing on supported macOS browsers and WebViews.
Other platforms use their native font rendering. Navigation,
forms and management-page copy use 14px, secondary information 13px, and code
blocks and tool output 13px monospace. Live conversations, history and task
readers share Markdown paragraph, list, table and code styles. Markdown emphasis
keeps the regular body weight (400) to avoid dense bold patches in small text;
document headings and table headers retain medium weight (500). Typography is reviewed visually without
pixel, wording or DOM-layout CI baselines.

The compact workbench composer, extension modules, message timestamps, automatic
next steps and context/allowance popover are described in [Using CLAT](usage.md#webdesktop-conversation-reading-and-next-steps).

## Human development tools

Git operation progress appears inside an expanded Operation result section. Successful
operations hide the section until the next operation; failures, cancellation and
uncertain outcomes remain available for review. A new operation clears the previous
operation's displayed result.

Files and Git reuse the shared project list/detail work area; Terminal has its own
left-navigation page. They use the same Rust client ports as the browser, with no
Desktop-only save/Git/process implementation. Worktrees use that same panel and
the conversation project and session menus. Project editor state survives conversation
switches. Unsaved text can be quoted as an explicitly unsaved snapshot without saving
the file. A Markdown file's action menu opens a rendered preview of the current editor
contents, including unsaved changes. Local Markdown file links in conversation replies
offer to open a file within the current project or copy its absolute or relative path;
outside the project only copying the absolute path is available. The editor continues
to enforce the project boundary. Titled Markdown links retain a single label and
destination in macOS system WebViews as well as browsers; automatic path and URL
recognition does not split a complete titled link.
Model lists mark image-capable
routes with `⧉` after the model name, and adding or sending images with a known text-only model is
blocked with a prompt to choose an image-capable model. Terminal appearance is configurable in Settings, with a live glyph preview and local system font selection. No font files are
bundled. See [usage](usage.md#project-editor-git-and-terminals)
for workflows and recovery boundaries. Native macOS/Windows font, IME, keyboard and
interactive terminal behavior is manually accepted separately from compilation.

The welcome page uses the application's system UI typeface and responsive heading
sizes. Headings wrap to the available width rather than using translation-embedded
line breaks; status details remain readable and the Open Project button keeps its
label and arrow together with consistent spacing.

Desktop suppresses the WebView's default context menu across the welcome page and
workbench. Application context menus continue to receive right-click events.
Visual focus rings are hidden; DOM focus, text carets and keyboard navigation remain.

### Menu bar and tray navigation

On macOS, the menu bar icon follows the local shared Host after Desktop has
launched in the current login session. It stays visible when you quit Desktop
and disappears after the Host stops. On Windows, the same panel is the CLAT
tray icon in the taskbar. Either mouse button opens that panel beside the icon.
The panel is placed on the icon’s current position, and its height is fitted
to the current rows, before it is shown. On Windows, WebView CSS pixels are
converted through the monitor scale and device pixel ratio, the width is
narrowed to fit the work area, and a pixel-ratio change after moving between
displays re-fits the panel. A moved menu-bar or tray icon does
not flash the previous location, and the first frame is not a shorter clipped
panel that then grows. Click the
icon again, or click outside the panel, to close it. The panel is one
page on both systems: **CLAT** and the running Host version at the top left, a
settings gear at the top right, **Quota** and **Recent** tabs, **Open main
window** at the bottom left, and a power icon with **Quit** at the bottom right.

The panel page is created when the tray icon starts and stays hidden until the
first click, so that click shows the panel without waiting to build the window.
Allowance reads start when the Host attaches. A hidden panel keeps the latest
rows, and opening the panel refreshes provider allowances in the background.
A visible panel updates in place when the answer arrives. A provider that answered within
the last ten seconds is not queried again for the same account, so reopening
within that time shows the earlier answer. A provider that could not be read, a
replaced key or another console account is queried again at once. CLAT’s own
checks, such as the refresh after a run, are not affected and always query
immediately. Vendor names and order follow the Models settings page. The panel is as tall as the tab you are looking at, and it changes height when
you switch tabs. Each row shows that vendor’s icon, the remaining percentage
as a bar, and the reset countdown as a vertical mark on that bar, with the
remaining time beside it. A provider that reports both a five-hour window and
a seven-day window shows both. Kimi Coding Plan is the exception: the other
coding plans pair the five-hour window with a weekly window, and Kimi pairs it
with a monthly window, so that row shows five hours and 30 days. A provider
that reports neither keeps its other percentage windows. Hy Token Plan is one
of those, and the measured package cycle is 30 days, so its row is labeled
30 days. A balance with no time window fills the row with its bar and amount. The figures use the panel text color. Below 15% the bar, the percentage, the
mark and the remaining time turn amber.
A wallet such as DeepSeek shows its balance and currency on a full or empty bar,
without a percentage or a countdown. Query timestamps stay on the conversation
rail’s allowance card.

For a manual check on macOS, start with at least one configured provider. Open
the status icon, keep the panel open through a refresh, then dismiss and open it
again. The same helper process must survive both openings, and the visible row
must keep its provider name and remaining value. Allowance rows are not buttons.
With automatic update checks enabled, a newer desktop package for this Mac is
shown on the Host version line. The update is based on the installed desktop
version. The helper stays with the Host and does not contact the release index.
When the TUI or Desktop has found a newer formal release, it records that signed
result. The line appears when the record is a newer installable package for this
Mac, including while the panel stays open. Clicking it opens **About & updates**
at the current download or installation stage. Download and installation use the
desktop updater's normal checks and confirmations. **Quit** in this panel stops
the displayed Host and closes the desktop window if it is open. It asks for
confirmation when work is running, naming the project and the work. Confirming
interrupts running conversations, closes open terminal processes, and stops
unfinished background jobs and scheduled runs. Saved conversations and project
files are not deleted. Older Hosts use their reported readiness for this check
and keep the shorter confirmation. Closing or quitting from the desktop app
itself lets the Host keep running.
The panel runs in a windowless helper with its own app identity, so closing or
updating the desktop app can leave the Host and panel running. When a different
desktop build opens, its helper takes over the icon without stopping the Host.

On Windows, both clicks open the same panel. **Quit** follows the normal desktop
exit checks and does not stop the shared Host by itself. Some third-party docks
forward a click without an icon rectangle; the panel still opens beside the pointer.

When the local Host uses Computer Use, macOS shows a separate screen icon. Click
it to see whether the Agent is listing apps, reading an interface, waiting for a
change or taking an action. From there, open the conversation or stop Computer
Use for that turn. Other conversation work can continue, and saved app access
applies to later turns. On Windows, hover over the existing CLAT tray icon to see
the current activity.
The status can remain for two seconds after an operation, and clears when the
turn ends, Computer Use is stopped, access is revoked, or the Host disconnects.

On macOS 14 or later, the conversation can show a live picture-in-picture
view above the composer on the right. Grant Desktop Screen Recording access
under **Settings → Computer Use → Picture in picture**. CLAT shares an
authorized app when it can identify one visible window. The card shows when
the window is being shared. Its **Stop sharing** button ends the view for the turn.
macOS can also show its own sharing indicator and stop control. Stopping
sharing ends the video and leaves the Computer Use session available.
The view follows the Computer Use activity and closes when you leave the
conversation. Frames stay in local memory and are excluded from conversation
history and model requests.

The panel’s Recent tab lists the last six conversations opened in this desktop
client across all projects, labeled with conversation title and project name.
The right side shows how long since that conversation last ended. Less than a
minute reads as just now. Longer times use the same day, hour and minute form
as an allowance countdown. The time is read from the open project, so a
conversation whose project is not currently open has no time.
Opening a conversation moves it to the top; a title update does not change the
order. The list is retained in private desktop preferences, independently of
session modification times and Agent execution. Newly enabled history accumulates
as conversations are opened. The native bridge records opened conversations
through explicitly permitted Tauri commands; bridge failures are reported in
desktop settings instead of being ignored.

Selecting a recent conversation uses the existing project/session navigation and
trust checks. The gear opens the existing settings view. **Open main window**
shows the desktop workbench. Panel labels follow the desktop language preference.

Terminal settings query the viewing device font library through the guarded
`desktop_fonts` command, backed by Core Text on macOS and DirectWrite on Windows.
Only family, face names, PostScript identifiers and monospace metadata cross the
bridge; no font files or filesystem paths are exposed. The selector uses local
font faces and validates loading before updating terminal appearance.

## First-use setup

On a fresh installation, choose a project directory and explicitly trust it.
Trust permits project instructions and tools under the normal permission policy;
it does not select Full Access. Cancelling the folder picker or trust prompt
keeps the welcome page available. A failed restore offers a retry of the saved
project without granting new trust; selecting another directory remains possible.
About & updates is available even when Host cannot start. That page lists
the principal open-source components; choosing a name opens the license text.
Grok is second, for terminal interface code adapted from that project.
Powertools is last, for the few interface modules the desktop shell adapts
from that project. The desktop executable carries the text, so it can open
before a Host is running.

After connection, Desktop reads the Host's actual model configuration. Existing
CLI/TUI settings are reused without another setup prompt or automatic network
check. Missing configuration opens a compact model page with the shared provider
catalog and custom profiles. A custom local endpoint may omit its API key.
Language follows the device by default and can be changed during setup.

**Save and verify** saves and activates the route, then sends one short text
request to that provider. Charges may apply. No project files, conversation
history or tools are supplied, and no session is created. Verification is a basic
connection check, not a guarantee of every Agent or image capability. **Save only**
leaves a clear unverified state. Failed or cancelled verification keeps the saved
configuration and supports retry or entry into the workbench.

**Set up later** records a device preference scoped to the storage root, so
switching projects does not repeatedly open the page. Manual files, Git and
terminals remain available. Sending ordinary conversation input checks model
configuration first, preserves the draft and opens setup when necessary; finishing
setup never sends that draft automatically. Models settings exposes the same
connection checker. Host restart preserves configuration but does not retain or
automatically repeat verification results.
