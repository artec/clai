# Providers

Model vendors are adapters behind CLAT-owned interfaces. This document is for
maintainers and advanced users who need request, streaming, retry, or preset
details. Normal setup should begin with the [Model editor](model-editor.md).

## Protocol adapters

CLAT ships three provider-neutral protocol implementations.

### OpenAI Compatible

`OpenAiCompatibleModel` targets streaming `/chat/completions`-style APIs and is
the default for new custom profiles. Endpoint, request path, authentication,
headers, and body additions are configurable.

The adapter protects fields owned by the runtime—`model`, `messages`, `tools`,
and `stream`—from Extra Body overrides. It assembles incremental text,
reasoning, tool-call arguments, finish reason, and usage into typed
`ModelEvent`s.

### OpenAI Responses

`OpenAiModel` targets the `/responses` SSE API.

- Tool schemas carry their declared `strict` setting.
- Provider reasoning items are retained as opaque `provider_state` and replayed
  on later turns without leaking the wire format into `Run`.
- Managed request fields such as `model`, `stream`, `instructions`, and input
  items cannot be replaced by provider options.

### DeepSeek Messages

`DeepSeekMessagesModel` targets the Anthropic-compatible streaming `/v1/messages`
API used by DeepSeek's official Messages endpoint
(`https://api.deepseek.com/anthropic/v1/messages`) and any custom route that
explicitly selects `deepseek_messages`.

- Default authentication sends `x-api-key` when `auth_header`/`auth_prefix` stay
  at their generic defaults; explicit custom auth headers are forwarded intact.
- Maps `reasoning_effort` (`low`/`high`/`max`) to `output_config.effort` and
  `none`/`off` to `thinking: { "type": "disabled" }`.
- Replays thinking blocks and opaque `deepseek-messages` signatures across
  turns, supports in-history `role: "system"` updates on routes that declare
  `in-history`, and emits `anthropic-beta: mid-conversation-tool-changes-2026-07-01`
  only when tool-change blocks are present.

All three adapters receive the same `ModelRequest`, tool definitions,
cancellation token, output limit, and event sink. The agent loop does not
branch on vendor.

## Built-in presets

The preset catalog configures the official DeepSeek default presets with the
DeepSeek Messages adapter (with OpenAI-compatible fallback presets right beside
them) and all remaining built-in presets with the OpenAI-compatible adapter:

| Vendor/preset | Model | Context | Max output | Reasoning default |
|---|---|---:|---:|---|
| DeepSeek V4.1 Flash | `deepseek-flash` | 1M | 384K | `max` |
| DeepSeek V4.0 Pro | `deepseek-v4-pro` | 1M | 384K | `max` |
| DeepSeek V4.1 Flash (OpenAI) | `deepseek-flash` | 1M | 384K | `max` |
| DeepSeek V4.0 Pro (OpenAI) | `deepseek-v4-pro` | 1M | 384K | `max` |
| GLM 5.4 Coding Plan | `glm-5.4` | 1M | 128K | `max` |
| GLM 5.3 Coding Plan | `glm-5.3` | 1M | 128K | `max` |
| GLM 5.3 Flash | `glm-5.3-flash` | 1M | 128K | `max` |
| Kimi K3.1 Pro Coding Plan | `k3.1-pro` | 1M | 128K | `max` |
| Kimi K3.1 Pro Highspeed · Kimi Coding Plan | `k3.1-pro-highspeed` | 1M | 128K | `max` |
| Kimi K3.2 Flash · Kimi Coding Plan | `k3.2-flash` | 1M | 128K | `max` |
| Kimi for Coding · Kimi Coding Plan | `kimi-for-coding` | 1M | 128K | `max` |
| MiniMax M4 · MiniMax M Plan | `minimax-m4` | 1M | 256K | `max` |
| MiniMax M3.1 Flash · MiniMax M Plan | `minimax-m3.1-flash` | 1M | 512K | `max` |
| DeepSeek V4.1 Flash · MiniMax M Plan | `minimax-deepseek-flash` | 1M | 384K | `max` |
| Qwen4 Max Token Plan | `qwen4-max` | 1M | 128K | `xhigh` |
| Qwen3.8 Max Token Plan | `qwen3.8-max` | 1M | 128K | `xhigh` |
| Qwen3.8 Flash Token Plan | `qwen3.8-flash` | 1M | 128K | `xhigh` |
| DeepSeek V4.1 Flash · Qwen Token Plan | `deepseek-v4.1-flash-1214` | 1M | 384K | `max` |
| DeepSeek V4.0 Pro · Qwen Token Plan | `deepseek-v4-pro-0813` | 1M | 384K | `max` |
| GLM 5.3 · Qwen Token Plan | `qwen-glm-5.3` | 1M | 128K | `max` |
| Hy 4 · Hy Token Plan | `hy4` | 1M | 64K | — (server default) |
| Hy 4 Flash · Hy Token Plan | `hy4-flash` | 1M | 64K | — (server default) |
| DeepSeek V4.1 Flash · Hy Common | `hy-deepseek-v4.1-flash-1214` | 1M | 384K | — (server default) |
| GLM 5.4 · Hy Common | `hy-glm-5.4` | 1M | 128K | — (server default) |
| GLM 5.3 · Hy Common | `hy-glm-5.3` | 1M | 128K | — (server default) |
| GLM 5.3 Flash · Hy Common | `hy-glm-5.3-flash` | 1M | 128K | — (server default) |
| Kimi K3.1 Pro · Hy Common | `hy-k3.1-pro` | 1M | 128K | — (server default) |
| Kimi K3 · Hy Common | `hy-k3` | 1M | 128K | — (server default) |
| MiniMax M4 · Hy Common | `hy-minimax-m4` | 1M | 256K | — (server default) |
| MiniMax M3.1 Flash · Hy Common | `hy-minimax-m3.1-flash` | 1M | 128K | — (server default) |
| Step 5 · Hy Common | `hy-step-5` | 1M | 64K | — (server default) |
| Doubao Seed 2.1 Pro · VA Token Plan | `va-doubao-seed-2.1-pro` | 1M | 256K | `high` |
| Doubao Seed 2.1 Lite · VA Token Plan | `va-doubao-seed-2.1-lite` | 1M | 256K | `high` |
| GLM 5.3 · VA Token Plan | `va-glm-5.3` | 1M | 128K | `max` |
| GLM 5.3 Flash · VA Token Plan | `va-glm-5.3-flash` | 1M | 128K | `max` |
| DeepSeek V4.1 Flash · VA Token Plan | `va-deepseek-v4.1-flash` | 1M | 384K | `max` |
| DeepSeek V4.0 Pro · VA Token Plan | `va-deepseek-v4-pro` | 1M | 384K | `max` |
| Kimi K3.1 Pro · VA Token Plan | `va-kimi-k3.1-pro` | 1M | 128K | `max` |
| Kimi K3.2 Flash · VA Token Plan | `va-kimi-k3.2-flash` | 1M | 128K | `max` |
| MiniMax M4 · VA Token Plan | `va-minimax-m4` | 1M | 256K | `max` |
| DeepSeek V4 Pro · OpenCode Go | `opencode-deepseek-v4-pro` | 1M | 384K | `max` |
| DeepSeek V4.1 Flash · OpenCode Go | `opencode-deepseek-v4.1-flash` | 1M | 384K | `max` |
| Kimi K3.1 Pro · OpenCode Go | `opencode-kimi-k3.1-pro` | 1M | 256K | `max` |
| Kimi K3.2 Flash · OpenCode Go | `opencode-kimi-k3.2-flash` | 1M | 256K | `max` |
| GLM 5.3 · OpenCode Go | `opencode-glm-5.3` | 1M | 128K | `max` |
| GLM 5.3 Flash · OpenCode Go | `opencode-glm-5.3-flash` | 1M | 128K | `max` |
| Qwen4 Max · OpenCode Go | `opencode-qwen4-max` | 1M | 262K | `high` |
| Qwen3.8 Flash · OpenCode Go | `opencode-qwen3.8-flash` | 1M | 128K | `low` |
| MiniMax M4 · OpenCode Go | `opencode-minimax-m4` | 1M | 256K | `max` |
| MiniMax M3.1 Flash · OpenCode Go | `opencode-minimax-m3.1-flash` | 1M | 512K | `max` |
| Step 5 · OpenCode Go | `opencode-step-5` | 1M | 64K | — (no effort array) |
| Claude Haiku 5.5 · OpenCode Go | `opencode-claude-haiku-5-5` | 1M | 128K | `max` |
| GPT-6 Luna · OpenCode Go | `opencode-gpt-6-luna` | 1.05M | 128K | `max` |
| Gemini 4 Argon · OpenCode Go | `opencode-gemini-4-argon` | 1M | 64K | `high` |
| Grok 4.7 · OpenCode Go | `opencode-grok-4.7` | 500K | 256K | `high` |

Vision capability is hardcoded per preset, never probed at runtime: the
vendor-declared
image-input routes are `deepseek-flash`, `deepseek-flash-openai`, `qwen4-max`,
`qwen3.8-max`, `qwen3.8-flash`, `deepseek-v4.1-flash-1214`, `k3.1-pro`,
`k3.1-pro-highspeed`, `k3.2-flash`, `kimi-for-coding`, `hy4`, `hy4-flash`,
`hy-deepseek-v4.1-flash-1214`, `hy-k3.1-pro`, `hy-k3`,
`hy-minimax-m4`, `hy-minimax-m3.1-flash`, and `hy-step-5` (the Hy Common third-party
routes follow each model's own official documentation) — plus
`glm-5.3-flash` and `glm-5.4` (both verified for image tool results; 5.4
reuses the Flash vision matrix) and their Hy Common twins
`hy-glm-5.3-flash` and `hy-glm-5.4`, which reuse that probe-verified
matrix — and the thirteen
OpenCode Go vision routes (`opencode-deepseek-v4.1-flash`,
`opencode-kimi-k3.1-pro`, `opencode-kimi-k3.2-flash`, `opencode-glm-5.3-flash`,
`opencode-qwen4-max`, `opencode-qwen3.8-flash`, `opencode-minimax-m4`,
`opencode-minimax-m3.1-flash`, `opencode-step-5`, `opencode-claude-haiku-5-5`,
`opencode-gpt-6-luna`, `opencode-gemini-4-argon`, `opencode-grok-4.7`)
follow the gateway's own `/v1/models` metadata snapshot — and the seven
VA Token Plan vision routes (`va-doubao-seed-2.1-pro`,
`va-doubao-seed-2.1-lite`, `va-glm-5.3-flash`, `va-deepseek-v4.1-flash`,
`va-kimi-k3.1-pro`, `va-kimi-k3.2-flash`) follow the plan's official
supported-models table (input-modality column, 2026-12-03), as does
`va-minimax-m4` (Agent Plan table, 2026-12-09), as do the two
MiniMax M Plan routes (`minimax-m4`, `minimax-m3.1-flash`; the hosted
`minimax-deepseek-flash` follows its official matrix row (text+image);
official
multimodal declarations plus the documented `image_url` examples). The vendor-declared
visual presets
use a conservative per-request policy of eight images, at most 4 MiB per image;
custom profiles default to the same limits once image input has been enabled
by a successful `/vision-probe`. All other presets are text-only.

Kimi note (2026-11-03): the Coding-plan flagship was upgraded in place from
`kimi-k3` to `k3.1-pro` (K3.1 Pro). The wire id is `k3.1-pro` — the
open-platform spelling `kimi-k3.1-pro` does not apply to the coding
endpoint, and the endpoint silently falls back to a non-thinking K2.8
Preview on unknown ids, so no compatibility alias is kept. Saved
configurations referencing `kimi-k3` simply stop resolving to a preset.
The highspeed variant and the overseas `api.kimi.ai/coding/v1` endpoint are
deliberately not presetted.

DeepSeek note (2026-09-10): the official V4.1 Flash release replaced the
retired `deepseek-v4-flash` and experimental `deepseek-v4-flash-vision-exp`
models; the preset was upgraded in place to `deepseek-flash` with the V4.0
Flash parameters carried over and the vision slot inherited. Saved
configurations still referencing the old ids are not migrated — they simply
stop resolving to a preset.

The context value also seeds automatic compaction. The output value bounds
request configuration and the aggregated response budget. User edits convert a
preset to Custom so the label cannot outlive its owned parameters.

### DeepSeek

The default official presets (`deepseek-flash` and `deepseek-v4-pro`) use the
native Messages endpoint `https://api.deepseek.com/anthropic` (`/v1/messages`,
`DeepSeekMessages` protocol) and share the same `DeepSeek` API key slot with
the OpenAI-compatible fallback presets (`deepseek-flash-openai` and
`deepseek-v4-pro-openai` at `https://api.deepseek.com`, `/chat/completions`).
Existing saved configs pinned to `deepseek-flash` or `deepseek-v4-pro`
automatically upgrade to the native Messages endpoint on load without losing
their saved API key or explicit user overrides.

The default Messages presets declare:

- `deepseek-flash`: multimodal image input plus `in-history` system updates and
  `addition-only` tool updates for KV-cache stability;
- `deepseek-v4-pro`: text-only with `Head` / `Full` updates (matching the
  official catalog) and `deepseek-flash` as its utility companion.

The OpenAI-compatible fallback presets (`deepseek-flash-openai` /
`deepseek-v4-pro-openai`) use `https://api.deepseek.com` and explicitly send:

```json
{
  "thinking": { "type": "enabled" },
  "reasoning_effort": "max",
  "stream_options": { "include_usage": true }
}
```

Thinking mode ignores sampling fields such as temperature, so all four presets
leave them unset. Usage parsing recognizes DeepSeek's cache-hit token field on
both protocols (`cache_read_input_tokens` on Messages;
`prompt_cache_hit_tokens` on OpenAI Compatible). Native image input is
officially declared on `deepseek-flash`, so attach admission is open on both
`deepseek-flash` and `deepseek-flash-openai`.

On Messages, DeepSeek streams chain-of-thought as `thinking` blocks (plus
opaque signatures replayed via `provider_state`). On OpenAI Compatible,
DeepSeek streams chain-of-thought as `delta.reasoning_content`; core retains
that original content on every assistant item, including plain answers.
Following the [official thinking-mode guide](https://api-docs.deepseek.com/guides/thinking_mode/),
OpenAI-compatible requests to the official endpoint carrying tools replay
reasoning from every loaded assistant turn, even when that turn did not call a
tool. Tool calls remain grouped with their assistant message and followed by
the matching results. Without tools, plain-answer reasoning is omitted. Missing
historical reasoning is never synthesized.

### GLM Coding Plan

The presets use the dedicated Coding Plan endpoint for the entry selected in
**Settings → Models**. The China entry uses `https://open.bigmodel.cn/api/coding/paas/v4`
and the international entry uses `https://api.z.ai/api/coding/paas/v4`.
Each entry uses its own API key. See the [official endpoint guide](https://zcode.z.ai/cn/docs/configuration).
Both entries send enabled preserved thinking:

```json
{
  "thinking": { "type": "enabled", "clear_thinking": false },
  "reasoning_effort": "max"
}
```

Following the [official preserved-thinking guide](https://docs.z.ai/guides/capabilities/thinking-mode),
CLAT returns complete, unmodified reasoning from all loaded assistant turns
when preserved thinking is active, including answers without tool calls.
The official Coding endpoint enables this by default; an effective
`thinking.clear_thinking: true` disables plain-answer replay. Request overrides
are evaluated after merging configuration, so the replay policy follows the
parameters actually sent.

GLM 5.3 does not accept disabled reasoning. The status monitor reports Coding
Plan quota when the provider endpoint makes it available.

The GLM 5.3 Flash and GLM 5.4 presets use the same Coding endpoint with the
probe-verified text+image route (5.4 reuses the Flash vision matrix), a
131,072-token output limit, and a 1M context
window. Their request policy sends at most five PNG/JPEG images of at most
5,000,000 bytes each. A newly submitted message outside that frozen policy is
rejected before provider I/O rather than partially sending its images. Across
history, core also limits one request to 12 image blocks and 20,000,000
normalized image bytes. When context pressure requires it, only older images
are replaced, in stable oldest-first order, with a fixed path-free notice; the
latest user turn is never silently degraded. Final adapter projection applies
the same boundary to storage/integrity failures: an unavailable current image
or current-turn tool image fails before network I/O with a path-free error,
while an unavailable historical image remains a visible path-free notice so a
damaged old session can still continue. Every visual route (officially-declared multimodal presets across all vendors as
well as custom routes unlocked by `/vision-probe`) exposes CLAT's fenced
`view_image` tool (including `crop` zooming against the high-resolution stored
attachment) when `builtin.view_image` is enabled; routes that verified native
`role: "tool"` images (such as GLM 5.3 Flash and GLM 5.4) inline them on the
tool message, while all other OpenAI-compatible and OpenAI Responses visual
routes emit plain-text tool results followed by one deterministic synthetic
`user` image message after the tool batch completes. Text-only presets never
expose `view_image`. Every sent image is accompanied by a deterministic,
path-free metadata handle naming the file, `attachment_id`, and stored/preview
dimensions.

When this preset and its API key are active at project mount, the MCP adapter
also prepares the GLM Coding Plan server pack. See
[MCP integration](mcp.md#glm-coding-plan-pack).

### Qwen Token Plan

The presets use the Token Plan endpoint and their subscription key. Since
2026-11-20 the settings page offers a **Token Plan entry** radio on the Qwen
card: **Aliyun Bailian** (the Singapore MaaS endpoint, the default) or
**Qianwen AI Platform** (`token-plan.maas.qianwenaiapi.com`, the
`qianwenai.com` subscription entry; live-verified to serve both presets with
the same parameter surface). One preset pair, one key slot — the radio only
switches the endpoint. Switching while a Qwen Token Plan model is active
takes effect immediately and keeps your tuning overrides; on an inactive card
the choice rides the next **Apply**. Applying the preset without an explicit
entry keeps the currently selected entry (the radio is the single source of
truth; only an explicit entry overrides it), and switching entries accepts a
newly typed key in the same step — the key field value is submitted with the
radio, since one platform's key is rejected by the other (identical 401
bodies, so an entry/key mismatch is easy to misread). Re-selecting the preset
later — even after switching to another vendor or restarting — restores the
entry from the remembered key slot: the `sk-sp-` prefix identifies the
Qianwen AI Platform key and re-pairs the Qianwen endpoint; any other key
shape falls back to the Aliyun default. The settings radio mirrors this
restored entry (`model.settings.get` reports it as `qwen_entry`), so the
selected option matches the endpoint actually in effect. Console-credential quota (2026-11-22): on the Qianwen entry the
quota icon in the left rail can sign in through the platform's device flow —
click the ring with the key glyph to open **Settings → Authorizations** for
that platform, approve in the browser, and the per-window
usage percentages appear (credentials are stored locally, encrypted at rest
with an embedded key; the model API key is never involved). The Aliyun
entry works the same way through its own console sign-in (2026-11-22): the
browser calls back to a local listener on this machine and hands CLAT the
console access token (cancelling the sign-in closes that listener at once; a
callback that reaches this machine afterwards is never stored); quota then
reads from the Bailian console gateway. The listener accepts requests split
across reads, parses exactly the declared body, and rejects oversized requests
or ambiguous length headers. Both entries report the same `per*` window
fields as **0..1 ratios** and CLAT
scales them ×100 (2026-11-23 live capture: the Bailian gateway returned
`per1MonthPercentage: 0.1799` for the account the Qianwen entry read as
17.99% used). One platform caveat: the two console sites share one login
session (ONE_CONSOLE), and a successful Qianwen quota read pins that session
to the Qianwen site — the Bailian gateway then answers
`BailianGateway.Login.NotLogined` for some minutes until the pin decays, so
the Bailian card may read unavailable right after a Qianwen refresh and
recover on its own; a fresh Bailian browser login re-pins the session the
other way. The callback page itself is confirmed by a reply that repeats
`Access-Control-Allow-Origin: *` (2026-11-23: without it the page never saw
the reply and the browser tab hung open after authorizing, even though the
token had already reached this machine).
In Web and Desktop, open **Settings → Authorizations** to manage the Qianwen,
Aliyun Bailian, Tencent and Volcengine quota credentials from any model or
project. Start
or repeat the Qianwen or Aliyun Bailian browser authorization, save or replace
the Tencent Cloud API key or the Volcengine Access Key, and choose
**Refresh all** to refresh the plan
quotas. Removing an authorization
deletes the Host's saved quota credential. Model API keys are managed in
**Models**. Authorizations are shared across projects on the same Host.

The Qianwen AI Platform
applies content inspection to the request text (`data_inspection_failed`);
conversation content such as fetched web pages can trigger it, in which case
a fresh session or the Aliyun entry resolves it. They send top-level
`reasoning_effort`
without a `thinking` object. CLAT maps
its Low / High / Max UI to Qwen's `low` / `medium` / `xhigh` ladder. Both
`qwen4-max` and the incremental `qwen3.8-flash` preset carry image input per
the official model pages (Qwen4 Max is the flagship multimodal follow-up; the
vision understanding is officially confirmed; flash documents Image+Text
input, video stays outside CLAT's scope). Their context/output budgets match
the documented 1,000,000 / 131,072 values.

Qwen note (2026-11-18): the flagship was upgraded in place from `qwen3.8-max`
to `qwen4-max` (Qwen4 Max). The preview-window id `qwen4-max-preview` and the
nonexistent `qwen4-flash` are deliberately not presetted; `qwen3.8-flash`
remains the utility companion. Saved configurations referencing
`qwen3.8-max` simply stop resolving to a preset.

Hosted third-party note (2026-11-28; snapshot refreshed 2026-12-16):
the plan also serves other families, presetted alongside the Qwen pair
on the same key slot — the DeepSeek snapshots `deepseek-v4.1-flash-1214`
(replaced from `-1017` per owner mandate after Bailian listed the
2026-12-14 snapshot; identical pinned specs, `1017` remains listed
server-side) and `deepseek-v4-pro-0813` (display names carry
no snapshot dates, per owner ruling — the date lives only in the model
id), plus `qwen-glm-5.3` (the Bailian-hosted GLM-5.3; the `qwen-` prefix
keeps it clear of the GLM Coding Plan preset of the same wire id). Their
documented `reasoning_effort` ladder is the default `low`/`high`/`max`
spelling (DeepSeek: default `high`; GLM: three depth levels) — not Qwen's
own `low`/`medium`/`xhigh` — so the thinking-level cycle sends
`high`/`max` for these models; GLM-5.3 thinking is forced on server-side
and CLAT sends no `thinking` object. Input is officially declared as
Text+Image for the V4.1 Flash snapshot only (V4 Pro and GLM-5.3 are
text-only). The Aliyun Bailian entry is the canonical endpoint; the
Qianwen entry's carriage of these hosted models is not confirmed by an
official model list yet (2026-11-28), so if the Qianwen entry reports an
unknown model, switch back to the Aliyun entry.

Context caching is implicit. Usage parsing accepts both
`prompt_tokens_details.cached_tokens` and the transitional top-level cached
token field. CLAT does not send explicit `cache_control`, whose availability
and miss pricing differ from this endpoint's documented implicit cache.

The model API key itself has no public balance endpoint, so without a console
authorization the status surface shows cache and context but does not invent a
Token segment. Authorize in **Settings → Authorizations** (see above) to show
the per-window quota percentages.

### Kimi Coding Plan

Settings → Models displays a **Plus / Pro or higher** radio
selection beside the Kimi Coding Plan heading, matching the Qwen Token Plan
heading controls. The user-selected subscription tier is saved as a vendor-wide
preference in `settings.json` (`kimiTier`), independently of the active model
or profile; missing historical settings default to Plus. The tier gates the
flagship `k3.1-pro` context: 262,144 tokens on Plus, 1,048,576 on Pro and
higher. `kimi-for-coding` (K2.8 Preview) is exempt from the tier gate — the
official Kimi Code model table lists its 1,048,576-token window with no
subscription-tier note (available from Plus), so it always uses 1,048,576
regardless of the selection (live-verified on a Plus account, 2026-11-21).
Changing the selection immediately updates an active Kimi preset, while other
vendors retain their own context windows. Selecting Kimi later, including after
a Host restart, restores the user's tier. An old automatic capacity cache does
not override this explicit choice; CLAT does not verify subscription entitlement.
The output-token preset and the endpoint/API key remain unchanged.

Two more presets follow the official Kimi Code model table (2026-11-28).
`k3.1-pro-highspeed` (K3.1 Pro Highspeed, same capabilities as the standard
flagship at roughly 3× speed and 2× credit consumption) is marked "Pro and
above" in that table, so it is gated to the Pro tier: on Plus it is hidden
from every selection surface (Host preset views, the TUI model picker and
editor cycle share one visibility rule) and direct selection is refused; if
it is the active model, downgrading the tier is refused until another model
is selected. `k3.2-flash` (K3.2 Flash) is available on every tier and keeps
the **full 1M window on every tier** — its official row carries no "1M: Pro+"
qualifier, unlike `k3.1-pro`'s tier-window mechanism (262,144 on Plus,
1,048,576 on Pro and higher), so it follows the `kimi-for-coding`
always-1M exception. The retired `kimi-k3` and replaced `k3` ids stay
unresolved (the endpoint's silent fallback to the non-thinking K2.8 Preview
for unknown ids remains a documented hazard). K3.2 Flash is always-on
thinking: official levels low/high/max with the official default high; the
CLAT preset selects max, and the official FAQ notes the K3.1 Pro series and
K3.2 Flash reject thinking-off requests (changing the effort level also
invalidates the context cache).

The preset uses `https://api.kimi.com/coding/v1`, top-level
`reasoning_effort`, and automatic context caching. Low / High / Max map directly
to the vendor ladder. `k3.1-pro`, `k3.1-pro-highspeed` and `k3.2-flash` image input is
declared by the official model documentation, so attach admission is open on
those routes.

The endpoint also strictly validates tool JSON schemas: every
`tools.function.parameters` property must declare an explicit `type` — an
enum-only property is rejected with 400 "type is not defined" (2026-11-21,
live-reproduced; other vendors accept it, so the gap only surfaces here). The
same-day fix covered `ui_wait`'s `condition`, `ui_act`'s `action`, and the
schedule tools' `time` (an `anyOf` without a top-level `type`); an invariant
test now walks every registered tool schema so new tools cannot regress this.

Messages are validated just as strictly: an assistant message with no
payload — the empty-string serialization of a thinking-only turn — is
rejected with 400 "must not be empty" (same day, live-reproduced; an empty
`content` alongside `tool_calls` is accepted, so tool turns keep their
historical shape). CLAT now skips payloadless assistant turns when
serializing history; reasoning-replay endpoints (DeepSeek, GLM) still emit
`reasoning_content` as the turn's payload and keep the turn. Tool-call
pairing is enforced too: every `tool_call_id` must be followed by a
responding tool message, so a cancelled or interrupted call whose result
was never journaled is rejected with 400 "did not have response messages"
(same day, live-reproduced). CLAT now synthesizes an honest
`[no recorded result]` placeholder response for such calls when serializing
history.

The selected Plus / Pro-or-higher tier sets the actual Kimi Coding Plan
context window. CLAT no longer guesses this entitlement from provider 403
wording, probes for a smaller window, or stores inferred limits in
`~/.clat/tier_limits.json`. A mismatch between the user's selected tier and
the server's actual entitlement is reported as a provider error; no
automatic capacity-based compaction/retry occurs in response to that error.
Switching to or from Kimi uses the same target-window compaction policy as
all other models (including Grok's configured 500K window).

The Coding membership endpoint historically admitted subscription traffic only
for allowlisted coding-agent User-Agents (community matrix, 2026-08), and the
preset injected the compatible `claude-cli/2.1.161` disguise. A 2026-11-21 live
probe with a valid Coding-plan key returned 200 for CLAT's own `clat/<version>`
User-Agent — and even a generic client UA — on both inference and `/usages`, so
the gate is withdrawn and the disguise retired: the presets now send CLAT's own
identity User-Agent. Saved configurations seeded by the older preset are
migrated on the next load; a custom User-Agent in Extra Headers still wins.

The status monitor reads `/usages` and displays one entry per distinct window
the vendor reports — as many as exist, never padded. Today that is the
five-hour window plus a single monthly entry read from `limit_month_total`;
the vendor's `limit_month_code` meter is deliberately ignored (owner ruling,
2026-11-21). No weekly window is reported today; one appears automatically
if the vendor starts returning it.

### Tencent Hy Token Plan

The preset uses `https://tokenhub.tencentmaas.com/plan/v3` with `hy4`
(GA) — the subscription endpoint for Tencent's own Hunyuan models. Since
2026-11-28 the settings page also offers a **plan radio** beside the Hy
Token Plan heading: **Common** (the default — the "general" Token Plan
aggregating third-party models) or **Hy** (the standalone Hunyuan plan).
The official docs define the two as
independent subscriptions sharing one API key and endpoint; the radio
therefore switches only the selection surface, not the endpoint: the Hy
plan's roster is the Hunyuan pair, while the Common plan additionally
carries nine third-party presets (`hy-deepseek-v4.1-flash-1214` —
switched from `-1017` per owner mandate on 2026-12-16 after the official
Common table listed the 1214 snapshot, `hy-glm-5.4`, `hy-glm-5.3`,
`hy-glm-5.3-flash`, `hy-k3.1-pro`, `hy-k3`,
`hy-minimax-m4`, `hy-minimax-m3.1-flash`, `hy-step-5`; the 2026-12-09
owner order replaced MiniMax M3 in place with M4 and added StepFun's
Step 5 — both newly listed on the official Common-plan table; ids carry
the `hy-` prefix so
they never shadow the direct vendors' presets, and the gateway's raw Kimi
ids are `kimi-k3.1-pro`/`kimi-k3`). On the Hy radio the nine are hidden
from every selection surface and direct selection is refused; if one is
the active model, downgrading the plan is refused until another model is
selected. The choice persists like the Kimi tier (`hyTier` in
`settings.json`, missing legacy settings default to Common, 2026-11-28
second owner ruling). The plan docs do
not publish per-model context/output specs, so those presets pin each
model's own vendor documentation values (sources per preset in
`presets/hy_plan.rs`); thinking parameters stay unsent (server default; see
the thinking behavior below), and the plan bills by credits per model id.
Generate the key in the TokenHub console; the same key and URL serve both
plans and deduct by model id.

Console-credential quota (2026-11-22): the model key cannot read quota.
TokenHub exposes it through the Tencent Cloud OpenAPI
(`tokenhub.tencentcloudapi.com`, TC3-signed). The rail quota icon offers a
key-glyph ring on this route: click it to open **Settings → Authorizations**
and paste a cloud **SecretId /
SecretKey** pair (create one in the Tencent Cloud console, ideally on a
read-only sub-account). The reading **follows the plan radio** (2026-12-23,
owner ruling): Common reads the `personal` product type, Hy reads
`personal-hunyuan` — exactly the series the radio selected, never the other
one. Only an `ACTIVE` package with positive quota is a live reading: a
destroyed record still reports `TotalQuota` with `TotalUsed` zeroed (live
capture 2026-12-23 — the Hy record kept rendering a permanent 100% after
the owner switched to the Common plan), so a non-`ACTIVE` record on the
selected series renders the honest no-active-subscription note (the same
`reclaimed` presentation as Volcengine), while an unread series is a read
failure, kept strictly distinct. The remaining-credits percentage is computed from
the provider-reported total/used; the hover popover and the authorization
card also show the cycle refresh time from the package's `ExpireTime`
(2026-11-23: a Beijing wall-clock string without a zone — parsed as fixed
UTC+8, never as UTC, since the live package opened 13:12 local and a UTC
reading would have been in the future). That same live package's `ExpireTime`
was exactly 30 days after `StartTime`, and calendar-month renewals span
28–31 whole days; those calendar-month spans are normalized to the **monthly**
720-hour unit used by Qwen Token Plan, so the UI keeps the daily/weekly/monthly
wording instead of showing an arbitrary hour count. The time
beside the percentage is how long remains until `ExpireTime`, not the window
length. A shorter package uses its own whole-day span; a missing end leaves the
window unlabeled. The pair is stored locally,
encrypted at rest with an embedded key.

Hy note (2026-11-07, updated 2026-11-30): the GA release upgraded the preset
in place from `hy4-preview` to `hy4`; the endpoint spelling follows the
official plan docs (`tokenhub.tencentmaas.com`, with the legacy
`lkeap.cloud.tencent.com` host kept for vendor detection of saved custom
configurations). Saved configurations referencing `hy4-preview` simply stop
resolving to a preset. Image input is enabled for `hy4` (2026-11-07 owner
ruling) and `hy4-flash` (owner confirmation, 2026-11-18) through the declared
vision capability, overriding the earlier text-only reading of the plan's
model list.

Silent upgrade (2026-12-24, owner-verified): the TokenHub product page states
「Hy4 flash 模型静默升级为 Hy4.1 flash」 — the model behind the **unchanged
`hy4-flash` id** is now Hy4.1 Flash (formally released and open-sourced
2026-12-24; roughly 1/12 the cost, slightly better than Hy4). No platform
introduced a `hy4.1-flash` id, so the preset keeps calling `hy4-flash` with
zero changes. Same-day live re-probe on `plan/v3`: the reply model field,
the 1M/960K/64K window specs, and `reasoning_effort: "none"` thinking-off
(`reasoning_tokens = 0`, the utility companion's dependency) all still work.
The OpenCode Go gateway did not follow (2026-12-24 `/v1/models` snapshot
still lists only `hy4`/`hy4-flash`).

Thinking behavior on `tokenhub.tencentmaas.com/plan/v3`:

- **GA live re-probe (2026-11-30)** on `hy4` and `hy4-flash` (both streaming
  and non-streaming): unlike the earlier `hy4-preview` TC-0 probe
  (`docs/research/tc0-probe/`, 2026-09-02, where `disabled` and
  `reasoning_effort` were ignored), GA `hy4` and `hy4-flash` now **support
  disabling thinking**. Both `reasoning_effort: "none"` and
  `thinking: {"type":"disabled"}` produce `reasoning_content = ""` and
  `reasoning_tokens = 0` (`enable_thinking: false` is still ignored).
- **Controlled paired re-test (2026-12-25)** on `hy4` and `hy4-flash`:
  `reasoning_effort: "none"` and `thinking: {"type":"disabled"}` again
  produced `reasoning_tokens = 0`, `enable_thinking: false` was ignored, and
  an invalid effort returned HTTP 400. `low`/`medium`/`high`/`xhigh`/`max`
  were accepted, but repeated paired samples across two prompts showed no
  stable monotonic intensity ordering (differences stayed within run-to-run
  variance). CLAT therefore exposes no `Shift+Tab` effort ladder for Tencent
  and sends no thinking parameters in foreground chat, leaving thinking to
  the server default; internal utility tasks on the `hy4-flash` companion
  send `reasoning_effort: "none"` to disable thinking.
- **CLAT routing policy**: foreground chat presets for Hy send no thinking
  parameters (using server-default thinking with no `Shift+Tab` ladder).
  One-shot internal text tasks (Git commit message generation, session
  naming/summaries/suggestions, and quota activation probes) resolve to the
  vendor's light companion (`hy4-flash`) when no custom utility profile is
  configured and send `reasoning_effort: "none"` to disable thinking on
  `hy4` and `hy4-flash`. The nine Hy Common third-party models have not been
  re-probed with a Common-plan key, so they keep conservative fallback
  shaping (`low` when supported) and rely on `hy4-flash` companion routing
  plus input-scaled output limits (across naming, summaries, suggestions,
  followups, and Git commit-message generation).
- `max_tokens` is enforced (a 64-token request finishes with `length` at
  exactly 64; a 1024-token thinking request can exhaust the budget before
  emitting body text) and has no schema upper bound; the longest observed
  natural completion is 44,240 tokens, so the output limit is pinned at
  65,536.
- The context window follows the official 1M total-window figure (the same
  pinning style as GLM). The interface decomposes it into roughly 960K input
  plus 64K output, which is exactly what the probe observed: prompts of
  929,775 and 958,177 tokens were served while a ~1M-token prompt alone fails
  with engine error `20057` rather than a clean context rejection. Pinning
  rule (owner ruling, TC-2): official documentation wins; probes only verify
  surprises — a single-sample anomaly must not override a documented claim.
- The preset's vendor level reads "Hy Token Plan", matching the plan-name
  pattern of the other subscription presets; vendor detection and the key
  slot still resolve to Tencent via the endpoint domain.
- Streaming usage rides every SSE chunk (real values on the final one), so no
  `stream_options` is sent. CLAT drops the all-zero intermediate usage
  payloads (`prompt_tokens == 0 && completion_tokens == 0` carries no
  information and would overwrite the status bar's context watermark during
  streaming); a single real usage or a partial-zero one still passes through.
- Tool calling follows the OpenAI shape, including the `index` field on
  streamed `tool_calls`.
- Image input is declared for both presets (`OFFICIAL_VISION_CAPS`: PNG/JPEG,
  at most eight images per request, at most 4 MiB each). An earlier probe
  concluded that the endpoint silently drops image parts and answers blind with
  HTTP 200; the 2026-11-07 and 2026-11-18 owner rulings overturned that
  reading, and CLAT now routes images to these presets.
- Error signatures: bad key → `401 not_authorized`; unknown model →
  `400 code 20033`.

**Terms-of-use note**: the Hy Token Plan key is, per Tencent's usage terms,
restricted to *interactive use inside AI tools*; automated scripting and
custom application backends are outside the terms and risk key revocation.
Interactive CLAT sessions (TUI, workbench) fit that intent. Headless `clat
exec` in CI or scripted automation is a gray zone — you alone are responsible
for complying with the plan's terms.

Use **Settings → Authorizations** to manage the Tencent Cloud key and refresh
the personal plan quota. You can also check it in the
[TokenHub console](https://console.cloud.tencent.com/tokenhub/tokenplan).
Concurrency limits scale with the plan tier and may tighten at peak hours.

### OpenCode Go

Fifteen presets ride the compliant OpenCode gateway
`https://opencode.ai/inference/go/v1` — the owner-mandated address
(2026-11-18): the open-source models (DeepSeek V4 line, Kimi K3/K3.2 Flash line,
GLM-5.3 line, Qwen4 Max with Qwen3.8 Flash, MiniMax M4 with M3.1 Flash),
StepFun's Step 5 (added 2026-12-09, ordered below the open-source group and
above the closed one), plus four overseas closed models added by
the owner on 2026-11-19 (Claude Haiku 5.5, GPT-6 Luna, Gemini 4 Argon,
Grok 4.7). The 2026-12-09 owner upgrade replaced MiniMax M3 in place with
M4 (companion M3.1 Flash) and gave Qwen4 Max its same-family companion
Qwen3.8 Flash; all pinned from that day's `/v1/models` snapshot. Step 5
declares reasoning without an effort array, so it sends no effort parameter
(the M3/hy4 precedent) and its Shift+Tab ladder is empty; Qwen3.8 Flash's
array (low/medium/xhigh) leaves only Low in the ladder. The gateway is OpenAI-compatible; preset ids carry an
`opencode-` prefix because four gateway model ids collide with the direct
Connection-plan presets (`glm-5.3`, `glm-5.3-flash`, `qwen4-max`,
`deepseek-v4-pro`) — the `model` field still uses the raw gateway id.
Context and output values are pinned from the gateway's public `/v1/models`
snapshot (including non-power-of-two originals — GPT-6 Luna's
1,050,000/128,000, the gateway DeepSeek lines' decimal 384,000 output, the
gateway Kimi lines' 1,048,576 context — all corrected by the 2026-11-19
full audit) and deliberately not
cross-referenced with each vendor's own
endpoint documentation (Kimi K3/K3.1 Pro serve 1M output here versus 128K
on the Kimi Coding endpoint; MiniMax M3 above 512K context is priced ×2;
the gateway also lists `gpt-5.6-luna`, which stays unpresetted because it
was not named). For the three models whose advertised maximum output equals
the whole context window (Kimi K3, Kimi K3.1 Pro at 1M/1M, Grok 4.7 at
500K/500K), the raw maximum is not a pinnable value — CLAT's capacity
budget requires positive input room after the output reserve — so those
presets pin a pragmatic 262,144-token output cap instead (the same style as
the Hy presets, which pin below the endpoint's accepted maximum); a
sentinel test rejects any future preset whose window/output pair fails the
budget.

The gateway's third-party policy explicitly allows coding agents and lists
CLAT-class clients among verified clients, with two wire obligations the
presets satisfy:

- **Own User-Agent** — every OpenCode preset injects
  `User-Agent: clat/<version>` (overridable in Extra Headers, cleaned again
  when switching presets if the value is still a preset-seeded `clat/*`).
- **Stable `x-opencode-session` routing header on every request** — missing
  the header is rejected with 400. The run carries its session id into every
  model request; read-only subagent children carry the parent session id;
  sessionless one-shot requests (titles, suggestions, Git commit messages,
  sampling) fall back to the stable `clat-auxiliary` routing key. The
  adapter injects the header only when the endpoint domain is
  `opencode.ai`, so ordinary endpoints never observe it.

Reasoning effort follows the gateway's **per-model** effort arrays (the
original "unified ladder" research reading was overturned by the 2026-11-19
`/v1/models` audit — the first batch's `medium` pin was invalid on six of
the eight open models). Each preset pins the highest CLAT ladder level its
own model's array supports — `max` where available (DeepSeek V4 Pro/V4.1
Flash, Kimi K3.1 Pro/K3.2 Flash, GLM, MiniMax, Claude Haiku 5.5, GPT-6 Luna), `high`
for Qwen4 Max, Gemini 4 Argon, and Grok 4.7 (their ladders stop at High),
`low` for Qwen3.8 Flash (its CLAT ladder offers only Low), and nothing for
Step 5 (no effort array — the same send-no-ineffective-parameter precedent
as the Hy presets); the OC pins follow each model's array top. The Shift+Tab ladder is
also per model: a level is offered exactly when its wire value is in the
model's array (Kimi K3.2 Flash offers Low through Max, DeepSeek V4 Pro starts at High,
Grok 4.7 / Gemini 4 Argon / Qwen4 Max stop at High, Step 5 has none),
and a saved level the model does not accept — for example a Max carried
over from another model — is neither displayed nor sent; the preset's
pinned effort goes out instead. The gateway config uses top-level
`reasoning_effort` for models that support it. CLAT requests the final
streaming usage chunk with `stream_options.include_usage`. When the standard
cache-read fields are absent, CLAT can use the gateway's
`usage.opencode.tokens` breakdown if it agrees with the reported input.
Cache writes contribute to total input, while only cache reads contribute to
the hit rate. See the [OpenCode inference API](https://opencode.ai/docs/console/api/inference/#cost).

The gateway's chat-completions facade also translates tool schemas per
upstream family and rejects some standard JSON-Schema constructs that
direct endpoints accept (owner live test, 2026-11-19): Google models
reject `strict: true` outright; OpenAI strict mode requires `required` to
list every property, which CLAT's optional-parameter tools cannot satisfy;
Anthropic's schema whitelist rejects array-bound keywords such as
`maxItems`. On `opencode.ai` endpoints the adapter therefore omits
`strict` for `gemini-*`, `gpt-*`, and `claude-*` models and recursively
strips `maxItems`/`minItems` from tool schemas for `claude-*`; the
gateway-native open-model families and every other endpoint keep the wire
shape unchanged.

**Workspace regions**: each OpenCode workspace carries a privacy
data-residency setting, and models hosted outside the selected regions are
refused with an actionable 400 naming the console URL (owner live test,
2026-11-19: both gateway DeepSeek lines are hosted outside Europe/US and
require the workspace region setting `Global`; the other ten models route
under the EU/US default). This is a console-side decision, not a CLAT
configuration — the error text propagates as-is.

**Quota windows**: `GET /v1/usage` (Bearer) reports three windows — rolling
(5 hours, capped at 20% of the monthly allowance), weekly (50%), and
monthly. The status monitor maps each window to a remaining-percentage
quota item with its reset time when the gateway reports one
(`resetsAt` as ISO text or epoch milliseconds); missing reset times stay
absent rather than invented.

### VA Token Plan

Eight presets ride the Volcengine Ark Coding Plan subscription gateway
`https://ark.cn-beijing.volces.com/api/coding/v3` (owner mandate,
2026-12-03). The vendor label is the owner-mandated short form
**VA Token Plan**; preset ids carry a `va-` prefix because gateway model
ids collide with the direct, Bailian-hosted and Hy-gateway presets
(`glm-5.3`, `deepseek-v4-pro`, …) — the `model` field still uses the raw
plan model id. The official docs are explicit that the pay-as-you-go
`/api/v3` base URL on the same domain does **not** consume the plan
allowance and would bill separately, so the presets pin the coding leg;
the Anthropic-protocol leg `/api/coding` is not used by CLAT.

The roster follows the official supported-models table and owner rulings:
Doubao contributes exactly the flagship/light pair (`doubao-seed-2.1-pro`
/ `doubao-seed-2.1-lite`); `glm-5.4` is deliberately absent (owner
ruling); the same owner order retired `deepseek-v4.1-flash-economy` and
`deepseek-v4-flash` (2026-12-03), leaving the DeepSeek pair
`deepseek-v4.1-flash` + `deepseek-v4-pro`; `kimi-k3` is marked
"即将下线" (decommissioning) and stays out;
the MiniMax slot changed on 2026-12-09: `va-minimax-m4` joined from the
**Agent Plan table** (advanced tier, all four tiers, text+image input) —
the Coding Plan table still lists no MiniMax model, so this preset only
answers on the Agent entry (the model errors as absent on the coding
endpoint);
`ark-code-latest` (the console-switched Auto alias) and the embedding
model are not presetted. Context/output values come from the plan table's
K notation read as binary KiB — cross-checked by the output limits that
match each vendor's own documentation (384K = 393,216 for DeepSeek,
128K = 131,072 for GLM/Kimi) — so 1024K windows pin 1,048,576 and the
Doubao pair pins 262,144 output. Kimi K3.1 Pro's advertised 1024K maximum
output equals the whole window and is therefore not pinnable (the same
capacity-budget rule as the OpenCode 1M/1M gateways); it pins the Kimi
family value 131,072.

Reasoning effort is a top-level `reasoning_effort` following the
platform's per-model effort tables (all values are accepted and normalized
per an official mapping table): each preset pins the highest tier its
ladder offers — `high` for the Doubao 2.1 pair (its ladder stops at High)
and `max` for the GLM/DeepSeek/Kimi/MiniMax rows. No `thinking` object is sent: the plan serves thinking-on
defaults per family and the Kimi rows officially "do not use the thinking
parameter". Kimi K3.2 Flash is always-on thinking with official
low/high/max levels and the preset selects max; the retired
`kimi-k2.8-preview` had no thinking row. The Shift+Tab ladder is per
model: Doubao 2.1 offers Low/High (its table maps `max` back to `high`,
so Max would be a no-op lie and is withheld), GLM/DeepSeek/Kimi K3.1
Pro/Kimi K3.2 Flash offer all three levels, and unknown `volces.com`
models get no ladder. Streaming usage is
requested with `stream_options.include_usage`; the two DeepSeek V4.1
Flash snapshots ignore the switch and return usage on their
`finish_reason` chunk instead (officially documented), and
`usage.prompt_tokens_details.cached_tokens` feeds the status-bar cache
percentage.

The Lite and Pro plans share one model table (quota and TPM differ), so
no preset carries a plan-tier gate. All nine presets send CLAT's own
identity User-Agent
`clat/<version>` (owner ruling 2026-12-04, same ruling as MiniMax): the
console's usage source attribution reads the request User-Agent, and CLAT
identifies itself by its own name — no UA whitelist is enforced (verified
2026-12-03: the official tool-config pages carry no UA item), and a custom
User-Agent in Extra Headers still wins.

**Dual entry: Coding Plan / Agent Plan** (owner mandate, 2026-12-05).
Volcengine Ark sells two subscriptions on the same gateway: the Coding
Plan above and the newer **Agent Plan** — an upgraded subscription aimed
at agent/multimodal workloads with four tiers (Small ¥40 / Medium ¥200 /
Large ¥500 / Max ¥1000 per month) metered in **AFP fuel points** rather
than request windows. Its OpenAI-compatible base URL is
`https://ark.cn-beijing.volces.com/api/plan/v3` (Anthropic leg
`/api/plan`; official [other-tools
page](https://docs.volcengine.com/docs/ark/agent-plan-personal-other-tools?lang=zh)),
and it issues a **dedicated API key that is not interchangeable** with
the Coding Plan key or a regular Ark key. The language-model table is
identical to the Coding Plan's (doubao-seed / glm / deepseek / kimi
rows), so the same nine presets ride both entries; the Agent Plan's
video (Seedance, Large/Max only), image (Seedream) and voice models are
outside CLAT's scope. **Settings → Models** shows a Coding/Agent radio on
the VA card exactly like the GLM/MiniMax entry radios: the choice is
remembered per vendor, survives model changes and restarts, and each
entry keeps its own API-key memory slot (`Volcengine` /
`VolcengineAgent`). Unlike GLM/MiniMax the two entries share one domain,
so slot routing distinguishes them by path (`/api/coding` vs `/api/plan`);
the pay-as-you-go `/api/v3` keeps falling back to the plain vendor slot.

Console-credential quota (2026-12-04, owner-approved): the plans' inference
keys cannot read quota — the usage query lives on Volcengine's control-plane
OpenAPI and only accepts account Access Key (AK/SK) HMAC-SHA256 V4 request
signing (official [Base URL and
authentication](https://docs.volcengine.com/docs/ark/base-url-and-authentication)
policy). CLAT reads the usage action on `open.volcengineapi.com`
(service `ark`, region from the endpoint host). The Coding Plan's
`GetCodingPlanUsage` reports the `session` (5-hour), weekly and monthly
windows as used percentages with second-resolution reset timestamps; the
Agent Plan's `GetAFPUsage` (2026-12-05; official [GetAFPUsage
doc](https://docs.volcengine.com/docs/ark/get-afp-usage-api?lang=zh))
reports the 5-hour/daily/weekly/monthly AFP windows as `Quota`/`Used`
point strings with millisecond `ResetTime`, from which CLAT derives the
used percentage. A plan without an active subscription answers the plan
lifecycle instead of usage rows (`{"Status":"Reclaimed", "UpdateTimestamp":…,
"HasReward":false}`, no windows — live capture 2026-12-18; the wire answer
cannot distinguish reclaimed from never-subscribed); CLAT surfaces that as
an honest `reclaimed` state (「该套餐暂无有效订阅」) on the Volcengine
authorization card and the TUI allowance panel instead of a read failure,
caches it like a stable reading, and keeps every other window-less response
a shape error (fail-closed). Per the official overview the **daily** window
only meters
image/video/voice models and Harness (they carry no 5-hour/weekly limits),
while text and embedding models are bound to the 5-hour/weekly/monthly
windows only — so a coding-only workload keeps the daily readout at 100%,
which is faithful accounting, not a misattributed bucket. The monthly pool
is shared by both kinds of traffic (multimodal usage draws it without
touching the 5-hour/weekly coding windows), and the daily cap is a rate
limit, not a reservation: coding-only workloads can spend the whole
monthly quota. The entry that is active decides which action the rail
reads (owner ruling 2026-12-05: whichever entry is selected is the one
shown, never both side by side). The Volcengine authorization card also
follows the active entry, and while the active model sits on another
vendor it follows the **configured VA entry** (`vaEntry`; 2026-12-18
owner ruling) so an agent-only user's card keeps reading the plan they
actually use instead of a Coding Plan they never subscribed to. Both
entries share the one Volcengine authorization (same account
AK/SK) while keeping separate read caches. The rail quota icon offers the same
key-glyph ring as Tencent Hy on this route: click it to open
**Settings → Authorizations** and paste a Volcengine **Access Key ID /
Secret Access Key** pair. Main-account keys come from the console's
API 访问密钥 page (创建密钥); the safer sub-account flow (owner-verified
2026-12-04) is 访问控制 → 创建用户 → 通过用户名创建 with access method
**编程访问**, granting the **`ArkReadOnlyAccess`** policy, after which the
sub-account's Access Key ID / Secret Access Key pair is available
([official IAM doc](https://docs.volcengine.com/docs/iam/api-access-key-management?lang=zh)).
The signer reproduces
Volcengine's own SDK signatures (pinned against SDK-captured vectors). With
a readable quota source the vendor is registered in the five-hour
activation catalog with one target id per entry (`va:coding` and `va:agent`,
light activation model `va-doubao-seed-2.1-lite`). The activation list shows
only the entry currently chosen in model settings; a key saved on the other
entry stays in its slot. The pair is stored
locally encrypted like the Tencent key, and the same removal flow deletes
it.

**Plan-native search** (2026-12-05, owner mandate + probe): both plan
entries expose 火山方舟's server-side web search, but only on the **Responses
leg** of the same base URL (`/api/plan/v3/responses`, `/api/coding/v3/responses`).
The Chat Completions leg used for conversations rejects built-in tools
outright — `{"type":"web_search"}` returns `MissingParameter tools.function`,
the same error as any other non-function tool, while a function tool
succeeds. A live probe against Agent Plan with `{"type":"web_search"}`
returned `usage.tool_usage.web_search` / `tool_usage_details.web_search.doubao`
counts and structured `url_citation` annotations (url/title/site_name/
publish_time/summary), so keyless plan conversations route there instead of
the shared Ceramic proxy (see [Web tools](web.md)). The Coding Plan leg is
wired through the same path-prefix rule but could not be verified: the
stored `Volcengine` key was rejected with HTTP 401 on `/api/coding/v3`.

**Gateway admission cuts under load** (2026-12-15, measured across a full
day on the Agent entry): the plan gateways meter admission by load, not by
a fixed clock. Under afternoon load a ~460–510K-token **uncached** prefill
was cut 9/9 with zero response bytes and no HTTP error (production
incident 8/8 at 33–43s across `minimax-m4` and `kimi-k3.1-pro`, probe 1/1
at 35.3s; the client sees `peer closed connection without sending TLS
close_notify`), and every retry re-runs the same cold prefill. The
**identical 462K pure-cold probe completed in 8.5s off-peak** that same
evening — the cut is load-triggered, not a fixed deadline. First-byte
latency is model-dependent and slowness alone is not death: `minimax-m4`
prefills ~289K cold in 5.1s, `kimi-k3.1-pro` 286K cold in 23.4s and
1,015,646 tokens in 47.3s, `doubao-seed-2.1-pro` 289K cold in 33.6s and
782K in 45.1s — all succeeded; a 75-second continuous stream also
survives. A second overload mode exists: requests that cannot be
admitted queue and are rejected with HTTP 429 `ServerOverloaded` after
~120s (`doubao-seed-2.1-pro` at ~1M ×2, 120.6/120.7s — an admission
failure, not a window rejection, which would be an immediate
`OutofContextError` 400). **The 1M windows are intact** (three-model
probe, incremental prefix-cached steps of ~110–245K fresh tokens each):
`minimax-m4` passed 1,026,035 tokens (7.5s) including a 399K +
`max_tokens=262,144` step (661K total, 3.8s); `kimi-k3.1-pro` passed
1,015,646 including its full 131,072 output budget; `doubao-seed-2.1-pro`
passed 782,432 including its full 262,144 budget (beyond 782K it only saw
the queue 429 above, so its >782K window is table-backed but not
exercised tonight); `reasoning_effort` low vs max took real effect on
`minimax-m4` (493 vs 2,419 reasoning tokens). The same ~510K session that
failed on VA answered on Kimi Coding Plan with a 5–6s first byte,
ruling out client and request-body causes. Practical bounds: keep a
single request's **uncached** input below roughly 300K tokens when
switching vendors mid-session or working at peak — a session grown warm
on the VA entry is fine up to the full 1M window. The Coding entry could
not be re-measured (its stored key 401s, see above).

When this exact signature is detected — a send-stage transport failure
(zero response bytes received) after at least 25s of silence with a
peer-cut io shape (connection reset/aborted/unexpected EOF; ureq timeouts
use a separate variant and are excluded) — the provider tags the failure
with the stable hint code `ModelErrorHint::GatewayFirstByte`
(`gateway_first_byte`). Hints are presentation-only and never alter retry
or recovery decisions; the turn-end notice keeps the raw diagnostic and
appends a localized line advising a fresh session on the vendor or a
smaller context. This code rides the journal `turn/end`
(`reason.error.hint`) and the `prompt.settled` failed outcome (`hint`).

**Terms-of-use note**: the plan overview states the allowance is valid
only inside supported AI coding tools and that using the plan Base URL and
API Key elsewhere may be treated as abuse. CLAT is a local coding agent of
the same class as the officially listed tools (Claude Code, OpenCode,
Cline, …); the integration was explicitly confirmed by the owner on
2026-12-03. See the
[official Coding Plan overview](https://docs.volcengine.com/docs/ark/coding-plan-personal-plan-overview).

### MiniMax M Plan

Three presets ride the MiniMax M Plan subscription gateway, mirroring the GLM
Coding Plan **dual-entry** model: one preset table, two official
OpenAI-compatible entries that each issue their own key —
`https://api.minimax.cn/v1` (China, default) and `https://api.minimax.io/v1`
(international). **Settings → Models** shows a cn/io entry radio exactly like
the GLM bigmodel/zai one; the choice is remembered per vendor, survives model
changes and restarts, and each entry keeps its own API-key memory slot
(`MiniMax` / `MiniMaxIo`). The subscription key does not work on the
pay-as-you-go API and vice versa.

The language-model roster is `MiniMax-M4` (flagship),
`MiniMax-M3.1-Flash` (light tier, also M4's utility companion) and the
hosted `DeepSeek-Flash` (2026-12-16 owner mandate; the official model list
identifies it as "DeepSeek V4.1 Flash (1214)" — the same snapshot the
Bailian and Tencent entries just moved to). The official docs state all
four plan tiers — Go/Explore/Build/Scale — include all three language
models; tiers differ only in quota multiples, video model access (out of
CLAT's scope) and window semantics (Go–Build: M4 and DeepSeek V4.1 Flash
draw the weekly window only, M3.1-Flash both windows; Scale: weekly only),
so no preset carries a plan gate and there is no tier selector. The
preset id carries the `minimax-` prefix (`minimax-deepseek-flash`)
because the raw id lower-cases onto the direct DeepSeek `deepseek-flash`
preset; the `model` field keeps the official casing. The two MiniMax models declare native
multimodal input with documented `image_url` examples, and the hosted
DeepSeek row declares text+image input, so all three presets carry the
officially-declared vision matrix. Context is the officially documented
1,000,000 for all three; output pins the API reference ceilings — 262,144
for M4, 524,288 for M3.1-Flash and 384K (393,216) for DeepSeek-Flash (the
131,072 recommendation is guidance, not a limit).

Reasoning is a top-level `reasoning_effort` with the official enum
low/medium/high/xhigh/max (default max for the MiniMax models; thinking
cannot be disabled — `none` and `thinking: {"type":"disabled"}` both
return 400); the hosted DeepSeek-Flash shares the enum but defaults to
`high` and accepts `none` (closable thinking). CLAT has no Off level, so
the difference never changes the wire. The `reasoning_split` output-format
switch is not sent. CLAT's Low/High/Max levels are all native enum values,
so Shift+Tab maps them directly with no per-model branches. Presets pin
`max` (the highest tier available). Streaming usage is requested with
`stream_options.include_usage` and `usage.prompt_tokens_details.cached_tokens`
feeds the status-bar cache percentage. `temperature`/`top_p` are server-fixed
and left unset.

Quota (2026-12-04): the official FAQ's third method — `GET
/v1/token_plan/remains` with the plan's own Bearer API key — is wired as the
vendor's direct allowance source (cn and io entries each read their own
entry host; `www.minimax.cn` / `www.minimax.io` in the FAQ answer the same
path as the `api.` hosts). The response's `model_remains[]` rows carry a
5-hour (`current_interval_*`) and a weekly (`current_weekly_*`) window;
`*_remaining_percent` is read as authoritative when present, otherwise
`*_usage_count` follows the official CLI's no-percent default
(remaining-count reading), `*_status` 2 marks exhaustion and 3 an unlimited/
absent bucket, and `weekly_boost_permille` scales the weekly percentage per
the official display math. Windows reset times come from the absolute
`end_time`/`weekly_end_time` (epoch ms). An unopened placeholder keeps both
counts at zero, remaining percent at 100, and the remaining duration at the
entire window (a few milliseconds short); that span slides forward on every
read, so CLAT omits its reset and activation treats it as idle. After the
window opens the counts can stay zero — remaining percent and the shortened
remaining duration are the real values, and the countdown stays. With a readable quota source the
vendor is registered in the five-hour activation catalog with one target per
entry (`minimax:cn` / `minimax:io`, GLM bigmodel/zai semantics), resolving
`minimax-m3.1-flash` as the light activation model. Both presets send CLAT's
own identity User-Agent `clat/<version>` (owner ruling 2026-12-04): the
console's subscription-usage **Source** column derives from the request
User-Agent — the official CLI sends `mmx-cli/<version>` — so CLAT traffic
carries its own name instead of a blank source; a custom User-Agent in Extra
Headers still wins. See the
[official M Plan overview](https://platform.minimax.cn/docs/m-plan/intro)
(China) and [minimax.io](https://www.minimax.io/m-plan) (international).

## Reasoning control

`ThinkingLevel` is provider-aware:

| CLAT level | DeepSeek / GLM / Kimi | Qwen | Tencent Hy | OpenCode Go | Volcengine (VA) | MiniMax M Plan |
|---|---|---|---|---|---|---|
| Low | `low` | `low` | — | `low` | `low` | `low` |
| High | `high` | `medium` | — | `high` | `high` | `high` |
| Max | `max` | `xhigh` | — | `max` | `max` | `max` |

Tencent Hy exposes no preset effort ladder (see above): CLAT sends no
thinking parameters and lets the service use its own default, `Shift+Tab` has
no effect on that vendor, and the title bar shows `Thinking · Server`.
Internal utility tasks on the `hy4-flash` companion send
`reasoning_effort: "none"` to turn thinking off.

On OpenCode Go the mapping above is the vendor-wide default, and the actual
ladder is narrowed per model from the gateway's effort arrays (see the
OpenCode Go section): models without `max` never offer Max, DeepSeek
V4 Pro starts at High, Qwen3.8 Flash's array (low/medium/xhigh) leaves Low
as its only rung, Step 5 declares no effort array at all (empty ladder, no
parameter sent), and a saved out-of-ladder level is not sent — the preset
pin goes out instead (Kimi K3 offered only Max before its 2026-12-24
replacement; K3.2 Flash offers the full Low–Max range).

On VA Token Plan the same applies with the platform's official per-model
normalization table (see the VA Token Plan section): the Doubao 2.1 pair
stops at High because the gateway maps `max` back to `high`, Kimi K3.2
Flash offers all three levels, and unknown `volces.com` models have no
ladder; the gateway accepts all effort spellings and normalizes them per
model.

Known endpoint domains receive this mapping even for a custom profile. Unknown
domains do not receive an inferred field. The raw Extra Body remains the
escape hatch for local gateways or other vendors.

Reasoning deltas are observable live, but private reasoning is not rendered as
ordinary assistant text. Provider replay state persists only when required for
correct subsequent requests.

## Response resource budgets

Transport and aggregation limits prevent a hostile or broken endpoint from
exhausting memory:

| Surface | Limit |
|---|---:|
| serialized request body | 32 MiB |
| baseline connection setup timeout | 30 s |
| baseline response-header timeout | 60 s |
| stream idle timeout | 300 s |
| one SSE line | 1 MiB |
| provider error body | 64 KiB |
| aggregated response | output tokens × 64 bytes, clamped to 1–64 MiB |

The response ceiling scales with the configured output limit so legitimate
large outputs are not subject to an unrelated flat cap. Crossing any limit
returns a typed provider error. The connection/header values are transport
baselines; consumer deadlines can narrow them. The idle timeout bounds silent
stream waits, not the total duration of an interactive turn.

Journal zstd frames have their own 64 MiB decoded budget; see
[Persistent state](storage.md#session-journals).

## Retry policy

Every model call is built through a `ModelFactory` and wrapped by `RetryModel`.
Each attempt creates a fresh adapter instance, so connection state is not reused.
The default policy allows four total attempts (the initial call and up to three
retries), with 1 s, 2 s and 4 s backoff delays.

Typed errors control retry:

| Error class | Retry? |
|---|---|
| transport | yes |
| rate limited | yes |
| server | yes |
| decode | no |
| authentication | no |
| invalid request | no |
| other | no |

For any non-success HTTP response carrying `Retry-After`, the advertised delay
is capped at 30 seconds. Retry eligibility still follows the typed error
classification above. Once any stream event has
been emitted to the caller, the attempt is no longer retryable; resending would
duplicate output or tool calls the user already observed.

Factory failures follow the same typed classification.

## Deadlines and attempt caps

Normal interactive agent turns have no total deadline; the user cancellation
token is their outer lifetime. Internal model consumers use explicit budgets:

| Consumer | Total deadline | Underlying attempt cap |
|---|---:|---:|
| automatic session title | 15 s | 1 |
| manual prompt suggestion (utility) | 15 s | 1 |
| extension sampling | 120 s | 2 |
| compaction map/reduce | none | 2 per failed request |

A deadline is attached to a child `CancelToken`, not only to retry sleep. It
therefore bounds connection setup, response headers, a silent SSE body, and
backoff together. Provider connect/header/global timeouts are clamped to the
remaining time.

Compaction map/reduce adds no total deadline and no job-wide attempt cap: each
failed summary request is retried once (two attempts, 1 s backoff), and history
length never limits the job. The caller's cancellation token still ends it.

## Interactive tool arguments

Both HTTP adapters require one complete JSON object for `ask_user`.
Malformed input becomes a failed tool result with instructions to retry.
The native tool validates field types, option labels and size limits before
showing a question. DeepSeek thinking mode ignores temperature, so this
recovery does not depend on sampling settings.

## Cancellation

Providers check the shared token between SSE reads and before decoding a
completed tool call. Cancelling a compatible stream discards incomplete tool
arguments instead of reporting misleading malformed JSON.

Parent cancellation always wins over an internal deadline. Run cancellation
also propagates to native tools, MCP requests, WASM execution, and plugin-host
sampling so the provider layer is not an isolated cancellation island.

## Prompt cache policy

DeepSeek, Qwen and Kimi presets use their endpoint's automatic caching rather
than injecting one vendor's explicit cache controls into another vendor's API.
GLM additionally uses preserved thinking as described above. Unknown compatible
endpoints retain the conservative tool-turn-only reasoning replay policy.
The Responses adapter preserves native opaque reasoning state; it does not
substitute compatible-API `reasoning_content` for that state.

Stable instructions and all policy-allowed tool schemas precede growing
conversation history. The core orders common tools in a fixed table, then
other allowed tools by name; RESIDENT controls order, not publication.
A `describe_capability` request must never be required to call a tool
already admitted by the frozen policy. Keeping definitions visible and
ordered preserves functional tool access and maximizes reusable prefix
opportunities. Both HTTP adapters append transient host context, such as
the active scratch directory, after projecting history. That context is counted
against the input budget and regenerated for the next run. Scratch guidance
asks the model to apply it silently and keep routine setup out of replies and
progress updates.
Instructions, model/permission/skill changes and context compaction can change
the reusable prefix. A new conversation or an expired server cache can have a
low hit rate; enabling caching does not promise a particular hit percentage.
See the [DeepSeek cache guide](https://api-docs.deepseek.com/guides/kv_cache/),
[Qwen cache guide](https://www.alibabacloud.com/help/en/model-studio/context-cache)
and [OpenAI cache guide](https://developers.openai.com/api/docs/guides/prompt-caching).
Optional cache lifetimes and paid explicit writes are not enabled by default;
endpoint-specific options remain available through model configuration.

## Usage accounting

Provider usage is normalized into input, output, optional cache-read, and
reasoning token counts. It drives:

- live frontend telemetry;
- per-run spend reconciliation;
- durable session statistics;
- context estimates used for compaction;
- usage attributed to extension sampling.

Malformed main token fields are treated as absent, leaving the conservative
pre-request reservation in place. Values are clamped to a sane numeric domain
before arithmetic, so a custom endpoint cannot wrap the ledger with an absurd
report.

## Parameter sources and cross-checks

Every preset's pinned values trace to a dated primary source; diverging
secondary sources are recorded rather than silently followed.

| Preset family | Primary source (dated) |
|---|---|
| DeepSeek (`deepseek-flash`, `deepseek-v4-pro`) | [Models & Pricing](https://api-docs.deepseek.com/quick_start/pricing), api-docs.deepseek.com, re-checked 2026-11-03 |
| GLM Coding Plan (`glm-5.4`, `glm-5.3`, `glm-5.3-flash`) | [GLM 5.3 guide](https://docs.z.ai/guides/llm/glm-5.3) + the [Coding endpoint](https://open.bigmodel.cn/api/coding/paas/v4) docs; owner first-party confirmation 2026-08; `glm-5.4` reuses the Flash vision matrix |
| Qwen Token Plan (`qwen4-max`, `qwen3.8-flash`) | [Qwen4 Max](https://help.aliyun.com/zh/model-studio/qwen4-max), [Qwen3.8 Flash](https://help.aliyun.com/zh/model-studio/qwen3-8-flash), [Token Plan overview](https://www.alibabacloud.com/help/zh/model-studio/token-plan-personal-overview), checked 2026-11-18 |
| Kimi Coding Plan (`k3.1-pro`, `kimi-for-coding`) | Kimi Code docs [model configuration](https://www.kimi.com/code/docs/kimi-code/models.html), re-checked 2026-11-21 (the Coding model table now lives here; previously platform.kimi.com docs, first fetched 2026-11-03) |
| Hy Token Plan (`hy4`, `hy4-flash`) | TokenHub plan/calling guides (2026-11-04/11-07 updates) behind the [TokenHub console](https://console.cloud.tencent.com/tokenhub/tokenplan), plus the TC-0 live probe (`docs/research/tc0-probe/`) |
| OpenCode Go (12 presets) | The gateway's own public `GET https://opencode.ai/inference/go/v1/models` — snapshots 2026-11-18 and 2026-11-19 (zero drift between them); [console docs](https://opencode.ai/docs/console/go) for policy |
| MiniMax M Plan (2 presets) | MiniMax [M Plan overview](https://platform.minimax.cn/docs/m-plan/intro) + FAQ (tier check; quota-query method three `GET /v1/token_plan/remains` with response semantics cross-checked against the official CLI's `resolveQuotaCounts`/quota fixtures, 2026-12-04), the [Chat Completions API reference](https://platform.minimaxi.com/docs/api-reference/text-chat-openai.md) (effort enum, output ceilings, stream usage, `image_url`) and the tool-config pages for both entries (api.minimax.cn / api.minimax.io) — checked 2026-12-03/04 |
| VA Token Plan (9 presets) | Volcengine Ark [Coding Plan overview](https://docs.volcengine.com/docs/ark/coding-plan-personal-plan-overview) (supported-models table), [feature release](https://docs.volcengine.com/docs/ark/coding-plan-personal-feature-release) (roster rotation, checked through the 2026-11-25 entry), the [deep-thinking guide](https://docs.volcengine.com/docs/ark/deep-thinking) (per-model effort tables), the tool-config pages for the OpenAI-compatible base URL, the [Base URL and authentication](https://docs.volcengine.com/docs/ark/base-url-and-authentication) page (control-plane AK/SK signing; quota wired 2026-12-04 through `GetCodingPlanUsage` with the V4 signer pinned against SDK-captured signatures) and the [IAM API key doc](https://docs.volcengine.com/docs/iam/api-access-key-management?lang=zh) (console key steps) — checked 2026-12-03/04 |

Two cross-check databases confirm or challenge the pins and are consulted
when a value changes:

- **models.dev** ([`api.json`](https://models.dev/api.json)) — the public
  model database. Its independent `opencode-go` subscription entry matches
  CLAT's post-audit gateway pins exactly (including the decimal 384,000
  DeepSeek outputs and the 1,048,576 Kimi contexts), and its first-party
  entries agree with the direct GLM/Qwen/Grok/GPT/Claude pins. Known
  benign divergences (first-party capability ceilings versus
  official-document figures CLAT follows): DeepSeek context 1,048,576
  versus the documented 1M, and Kimi coding-plan outputs — recorded in the
  local research reference, not acted on.
- **cc-switch** ([github.com/farion1231/cc-switch](https://github.com/farion1231/cc-switch))
  — the provider-switcher maintainers hand-verify per-address model
  metadata. Two observations recorded from it: GPT-shaped models sourced
  from chat subscriptions are effectively window-capped at 272,000 tokens
  on many relays (the gateway's own GPT-6 Luna pricing has a 272,000
  context breakpoint), and its official Go preset uses the
  `opencode.ai/zen/go/v1` alias of the same gateway. Its per-address
  caps (for example GLM at 272K on unrelated relays) describe those
  relays, not the OpenCode gateway.

The full per-preset comparison table against both databases lives in the
local-only research note `docs/research/oc-model-parameter-reference.md`
(plain-text pointer; local research notes are not linked from public docs).

## Adding a provider

A new provider should normally implement a `ModelFactory` and `Model` adapter,
then register it through the Provider registry. Keep vendor request/response
types inside the adapter. Do not add vendor matches to `Run`, frontends, or
session projections.

Before adding a preset, verify model id, endpoint, request path, context window,
output limit, reasoning parameters, usage shape, and authentication semantics.
The preset application path and editor must continue to share one catalog
entry so displayed and executed values cannot drift.
