# Scheduled work and Job follow-up

CLAT's Host can execute explicitly authorized instructions in their original
conversation. Desktop and PWA provide **Scheduled work**; TUI uses `/schedule`,
and the CLI uses `clat schedule`. The same core service owns all rules.

In Desktop and PWA, choose **New task**, enter what should happen, and choose
when and in which conversation to run it. **Save** creates a draft.
Review the instruction, schedule and linked conversation, then choose
**Confirm and enable**.
Creating a draft or allowing a normal tool call does not authorize automatic
model execution. Changing the instruction, model or budget revokes the grant.
Pausing stops future admission; an admitted execution can still finish. Delete
the rule to remove future work. Explicitly cancel a running Agent separately.

New tasks created in the workbench use the project's current model route and
attention-only notifications. One-time tasks and Job follow-ups allow one
execution. Repeating tasks allow up to 30. CLAT sets a per-run limit of 100,000
tokens and 300 seconds, with zero paid native Web calls. Editing an existing
task preserves its model-profile selection, limits and notification policy.
If a repeating task reaches its limit, use **Copy as new task** to review and
authorize a fresh schedule.

Supported time rules are a delay, a specific time, a fixed interval, daily and
weekly. Daily/weekly rules retain an explicit IANA time zone. A daylight-saving
gap is skipped; a repeated local time fires only at the earlier instant. There
is no cron parser. The Host must be running: sleep or shutdown pauses execution.
On recovery, a one-shot rule is delivered once and a periodic rule catches only
its most recent due occurrence. Clock rollback does not replay an older one.

Every rule has a maximum execution count and total/per-execution token, time
and paid native Web-call limits. Tokens include input and output, with the
existing conservative reservation when a provider omits usage. Native DeepSeek
search/fetch share the explicit paid-call allowance; public HTTP fetch is free.
Automatic work disables subagent delegation, automatic title generation and
auxiliary plugin model sampling so those paths cannot silently spend outside the
grant. Ordinary interactive runs keep their existing behavior. Third-party tool
content and diagnostics remain original text; UI language does not change the
instruction submitted to the model.

Only one Agent Run executes per project. User runs and queued human input have
priority. A scheduled Run uses the normal model, permission, tool, context,
recorder and cleanup pipeline, with dependencies bound to its original session.
It does not select that session or consume the draft shown by another client.
Automatic approval/question cards are shown in Scheduled work, labeled with the
original session. They remain pending until answered, cancelled or timed out;
an automatic-execution grant never bypasses tool permission checks.

In **Background jobs**, choose **Authorize completion follow-up** to create a
separate grant. It applies to that specific Job only. Known success or failure
can trigger analysis; interrupted, explicitly killed, missing, unsaved or
uncleaned Jobs cannot. A Job started by the follow-up does not inherit its grant.
Closing a page or GUI does not cancel a Job or revoke a schedule.

The model tools `schedule_create`, `schedule_list`, `schedule_update` and
`schedule_delete` are scoped to the current actual session. Create/update only
produce drafts; model output contains no confirmation nonce. They cannot select
another project or enable a task. Subagents cannot create schedules.

## Static availability

`builtin.scheduler` and `builtin.jobs` can be disabled independently in the
storage-root `builtin-plugins.json`, taking effect after restart. Scheduler
absence does not load scheduling state, restore automatic projects or poll for
work. Jobs absence does not prevent time scheduling; job-triggered rules wait
without reserving a new delivery, spending budget or changing their saved
specification. The Tasks page explains unavailable sections while retaining the
available section and ordinary process inspection.

Re-enabling Scheduler restores the existing authorization and budget, including
pending delivery identity. Periodic work handles only the most recent due
occurrence, and overdue one-shot work may execute. Recovery does not unarchive
sessions or grant project trust. Re-enabling Jobs marks unfinished work uncertain
or interrupted; it never adopts an old PID or reruns the command.

## Terminal management

`clat schedule list` and `clat schedule deliveries` inspect the current project's
Host. `/schedule` has the same commands in the TUI. `create <JSON>` accepts a full
`ScheduleDraft`: `session`, `instruction`, `trigger`, `model_profile` (null for
the current route), and `budget`. `update <id> <revision> <JSON>` replaces it with
a draft and revokes authorization. For example:

```json
{
  "session": "SESSION-ID",
  "instruction": "Inspect the working tree and report pending changes.",
  "trigger": {"kind": "time", "rule": {"kind": "daily", "hour": 9, "minute": 0, "timezone": "Asia/Shanghai"}},
  "model_profile": null,
  "budget": {"max_runs": 5, "max_tokens": 500000, "max_seconds": 1500,
    "run_tokens": 100000, "run_seconds": 300,
    "max_paid_web_calls": 0, "run_paid_web_calls": 0}
}
```

`review <id> <revision>` prints the exact rule and a revision-bound nonce/digest.
After reading it, use `confirm <id> <revision> <nonce> <digest>`. These are user
management commands; do not put confirmation values into a model prompt.
`pause`, `resume`, and `delete` take the rule ID and revision. A changed model
configuration blocks dispatch and requires a new review. CLI commands do not
start a missing Host. Preferences and rule facts are shared, but UI language
remains client-local.

## Persistence and recovery

`schedules.json` is private, bounded, atomic Host control state; it stores rules,
grants, next times, reservations and delivery records. It stores no model API key.
Session journals remain the source of execution facts. Occurrences have stable
IDs and admission receipts. A reserved occurrence with proven absent admission
can resume after restart; a committed occurrence is never automatically rerun.
If its terminal journal fact exists, it supplies the recovered outcome; otherwise
the record becomes interrupted with unknown usage conservatively reserved.
There is no exactly-once promise for external side effects.

Corrupt state, external revisions and publication errors stop scheduling instead
of discarding rules. Preserve the file, repair it deliberately, then use
`reload --confirm`. Only settled delivery history is trimmed at the retention
limit. Pending/admitted work blocks Host takeover; future timers alone do not.
Sessions with rules require explicit removal of those rules before archival.

Local coverage uses fake models, isolated storage, real temporary child processes,
loopback Hosts and pure simulated-time calculations. It does not establish paid
provider, native Windows, or native desktop notification acceptance.

## Sharing scheduled reports with your account

Scheduled results stay on this computer by default. After connecting ATLink to
a compatible Hub, use the local terminal to choose one confirmed time-based
task. Check the masked account, Hub, device, project and task version before
confirming. The Host remembers the verified recipient for offline use.

```sh
clat schedule publish <id>
clat schedule publish <id> --mode with-body
clat schedule publish <id> --mode with-body --allow-followup
clat schedule unpublish <id>
```

The default `--mode status-only` shares task and project labels, timing and
status. It never derives a summary from the assistant's reply. Choose
`with-body` only when the text is suitable for that account. Reports are
retained for 30 days on the Hub. A long report shows its first 64 KiB at a
UTF-8 boundary. The optional follow-up grant is separate and requires support
on both ends.

Only executions reserved after confirmation are eligible. Sharing leaves the
execution grant, usage, limits and next trigger unchanged. Pausing preserves
existing reports. Editing or deleting the rule stops sharing. Unpublishing
stops queued reports locally and requests removal on the Hub when connected.
To revoke while your computer is offline, stop receiving the task on your
phone. If a pending grant becomes stale, confirm again on the computer.

### Drafts from a paired device

See [ATLink schedule management](atlink.md#schedules-on-a-desktop-or-headless-computer)
for review and activation from a terminal. Before confirmation, a one-time
deadline must still be in the future. The previous-day template anchors
the report at the scheduled date in the selected IANA zone. It spans the
previous local midnight up to, but excluding, that date's midnight. The
report keeps the date range even when the computer wakes later. Timestamps
in the instruction include the corresponding UTC bounds.

The template reads Git commit times across local branches in the project's
`.git` directory. It does not fetch remote branches. The command goes through
the usual tool permissions. A successful read can yield an empty report.
A missing, denied, failed or truncated read cannot count as a successful
report, even if the model says there were no commits.

The phone can delete only its own never-confirmed drafts. Repeated creation
with the same request and content resumes the same reservation. If recovery
finds unrelated content in the dedicated session, it preserves both records
and reports the conflict. Remote drafts and tasks together are limited to
16 of the Host's 64 slots and five per project, including exhausted tasks.
