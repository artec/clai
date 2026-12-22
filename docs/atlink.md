# ATLink remote sync

CLAT natively embeds the open ATLink v0 reverse-dial client (`atlink-core` and `atlink-client`) inside the single `clat` binary—no Node.js runtime, public IP, or port forwarding required. Once bound to an ATLink Hub (default `https://link.at.cn`, or any self-hosted Hub), the shared CLAT Host keeps a single-active WebSocket connection so your phone or browser shares live sessions and dual-surface tool approvals with your computer.

## Conversation selection

The session directory restores project routes after a reconnect. Each prompt must identify a known conversation. CLAT checks the selection after preparing attachments and starts the run under the same application lock. A missing route or a replaced empty conversation stops the request. A phone cancellation targets only its own pending or running turn, including briefing follow-ups. It cannot stop unrelated desktop work.

## Binding and connecting

### Terminal (`clat link`)

```bash
# Bind this computer (defaults to https://link.at.cn; use --hub-url for self-hosted Hubs)
clat link bind --machine-label "My Mac"

# Inspect binding status, trust level, and connection switch
clat link status

# Start the shared Host immediately with ATLink enabled (or use `clat host start` / CLAT Desktop)
clat serve --im atlink

# Unbind and remove local credentials + SQLite delivery ledger
clat link unbind --confirm
```

During `clat link bind`, confirm the 8-character connection code on the Hub page (e.g., `https://my.at.cn/device`) and verify that the 8-character security code (`short_sas`, such as `D9WN-4VHN`) matches on both screens before answering `y`. Credentials and the deduplication ledger are written atomically with `0700`/`0600` permissions under `<storage_root>/atlink/` (default `~/.clat/atlink/`), kept separate from standalone `atlink-cli` (`~/.atlink/`).

### Desktop and Web Workbench

Open **Settings → Integrations → Remote → ATLink**:

1. Click **Bind ATLink**, review the Hub URL and device label, and click **Generate bind code**.
2. Scan the QR code with your phone, or click the verification link (which opens your browser with the 8-character connection code pre-filled) and confirm on the Hub page.
3. Once confirmed in your browser, CLAT automatically completes the Hub-hosted (`aal1_hub_hosted`) binding, enables receiving in `~/.clat/im.json`, and connects immediately so `clat host start` and CLAT Desktop stay online across launches. (If a Hub ever claims a mismatched trust level, CLAT pauses and requires manual 8-character `short_sas` verification before saving.)

## Shared sessions and dual-surface permissions

- **Live co-viewing**: Every remote turn runs inside the shared CLAT Host (`ServeShared`), streaming `RunEvent` frames live to local CLAT Web, Desktop, and `clat attach` TUI clients while writing to the same DSH-compatible session journal.
- **Drafts and final answers**: Chat turns stream live previews. For both chat and briefing follow-ups, only the completed answer is sent for finalization. Tool preambles and interrupted drafts stay out of the final answer.
- **Session continuity**: When a workspace already has an active CLAT session, incoming ATLink `session/new` attaches to that session so follow-ups from your phone continue the exact conversation context from your computer.
  - Loading or resuming requires an explicit session ID. A temporary phone ID remains usable before and after the first turn while its workspace mapping is alive. Invalid targets never fall back to the currently open conversation.
- **Dual-surface first-response-wins approval**: When a remote turn triggers a side-effecting tool approval (`InteractivePermissionPolicy`), CLAT presents the prompt simultaneously to local Web/Desktop/TUI clients and as an Ed25519-signed card on your remote device. Whichever surface answers first wins immediately and dismisses the prompt on the other surface.
  - Once registered, both surfaces submit decisions to the same ATLink arbiter. A late local approval cannot override a rejection, cancellation, timeout, or disconnect.
  - Remote approvals strictly strip `allow_always` (one-shot allow/deny only).
  - All outbound text, progress summaries, and errors pass through `redact_secrets` and `OutboundScrubber`, mapping workspace roots through `/@at-project/<id>`.
  - To require independent AAL-2 keys only (`strict_zero_hub_tcb`), anchor an independent key with `clat link trust-key --aal2 --pub-key <HEX> --sig <B64>` and enable the strict policy toggle in Settings.

## Read earlier questions and answers on your phone

Binding a computer includes on-demand access to completed questions and answers in trusted projects. There is no separate history switch. Older history preferences are ignored. Keep the computer online. Both peers must negotiate `cn.at/sessions.history`, the built-in history feature must be available, and strict zero-Hub-trust mode must be off. Project memory sharing remains a separate permission.

Select a project and conversation on the phone. The current view requests the latest completed exchange. Open history to read up to 20 at a time and scroll up for earlier pages. Refresh for new desktop answers. Reading does not activate the conversation on the desktop. CLAT omits intermediate tools, hidden reasoning, attachments and unfinished runs. Normal phone messages still use their usual delivery and retention rules.

The Hub relays the text to the owner. The browser may keep recently read pages for offline viewing. Unbinding stops new reads. Revoke the computer on the phone to clear the corresponding browser cache. An offline device cannot be wiped remotely. Sign out on that browser to clear its local history cache.

## Away mode for a connected project

On a phone, open **Settings**, choose an online computer, then select
**Away mode** and a trusted project. This control requires both peers to
support `cn.at/away`. Hosts requiring independent approval keys
(`strict_zero_hub_tcb`) do not offer it.

| Profile | What a remote chat can do |
| --- | --- |
| Strict (default) | Require confirmation for side effects other than session writes. Ordinary reads and pure tools keep the local policy. |
| Read only | List, read and search project files using native tools. |
| Reports | Also create new Markdown files directly under `reports/`. File stems may contain letters, numbers, hyphens and underscores. Existing files cannot be overwritten. |

Choose 15, 30 or 60 minutes for either temporary profile. Both refuse
commands and any action that would still need approval on the computer.
Select **Restore strict approval** to end the interval early. Expiry, loss
of the original connection or a Host restart also restores strict approval.
If another device changed the setting, refresh before trying again.

The Host checks the current profile when a queued turn requests a tool.
Changing profiles cannot undo a tool that has already run. The profile
leaves local sessions and [scheduled task approvals](schedules.md) unchanged.

## Revocation and recovery

- Revoking the device remotely from the Hub closes the WebSocket with `4001 token_revoked`. CLAT cancels any active remote turn, clears the local `agent_token`, switches `receiving` to off, and stops reconnecting automatically.
- Local unbind (`clat link unbind --confirm` or the **Unbind** button) stops the connection first, then removes `<storage_root>/atlink/identity.json`, `ledger.sqlite`, and resets the persisted switch.

## Schedules on a desktop or headless computer

A connected phone can create a draft in a trusted project if both peers
support schedule drafts. CLAT creates a separate read-only session and uses
the project's default model. A one-time draft allows one run. Recurring
drafts allow up to 30 runs. Each run has limits of 100,000 tokens, 300
seconds and zero paid web calls. Saving a draft never starts the model.

On a server, sign in over SSH as the same operating-system user that runs
the Host. Use that Host's storage root and change to the trusted project
directory. The cloud-host label is descriptive and confers no permissions.
Use a private interactive terminal for the following steps.

1. Run `clat schedule list` and identify the draft and its revision.
2. Run `clat schedule review <id> <revision>`. Read the instruction, absolute
   time or recurrence, time zone, project, model and budget. If a one-time
   deadline has passed, update the draft and review its new revision.
3. Run `clat schedule confirm <id> <revision> <nonce> <digest>` using the
   review output. Keep the confirmation values out of chat. A later edit
   requires a new review. The phone permanently loses the right to delete
   this draft on its first confirmation.
4. To share **future** results, run `clat schedule publish <id>`. Check the
   masked recipient, service and device. The default is status only. Use
   `clat schedule publish <id> --mode with-body --allow-followup` only if
   this account should receive the text and ask about the full local report.
5. Run `clat schedule unpublish <id>` to stop sharing. On an offline computer
   you can also revoke the task from its report on the phone.

An active shared schedule can be paused from the phone. An admitted run can
still finish. Use the current revision with `clat schedule resume <id> <revision>`
or `clat schedule delete <id> <revision>` on the computer. One-time work
already confirmed before sleep runs once on wake. Recurring work runs only
the most recent missed occurrence.

Reading a report leaves the selected session untouched. Follow-ups use a
separate session bound to that report. The computer must be online and able
to verify the original full text, including any portion omitted from the
phone preview. Ordinary chat, approvals and report history stay separate.

## Receiving files from a paired room

A compatible Hub and computer must both enable `cn.at/attachments`. Strict
zero-Hub-trust mode disables it. Confirm the upload in the room to give the
bound computer a one-use download for that delivery. Sending the message
again requires a new upload. The computer contacts only its configured Hub
and checks the size and SHA-256 digest before passing data to the session.

Small UTF-8 text and JSON files (up to 64 KiB) enter the conversation as
untrusted input. Supported images go through normal image admission. Other
files use a temporary copy for the turn and require permitted tools to read.
The maximum upload is 8 MiB. Session history and model requests may retain
content already shared, even after the temporary file expires.

The paired 艾聊 Hub can offer the complete shared reply to an attachment
as `reply.md`. The card requires a fresh download grant. A path mentioned
in a reply never authorizes a download from the computer.
