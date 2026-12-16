# DSH session-format interop fixtures

`regen.mjs` regenerates golden bytes using Node's own `node:zlib` zstd and
`JSON.stringify` — the exact primitives deepseek-harness uses at the pinned
revision (`docs/research/dsh-session-compatibility.md`).

```sh
node tests/fixtures/dsh-session/regen.mjs          # → /tmp/clat-interop/
cargo test --lib session::interop                  # consumes them, self-skips otherwise
```

The full DSH-checkout-based fixture set (pinned `99f6f02`, §2.3 of the plan)
supersedes these primitives-only bytes when the Node+DSH toolchain lands.

## B8 golden fixtures (2026-08-22, pinned 0.1.1-rc.2 = `b150a551b8`)

`interrupted-session.jsonl.zstd`, `team-events-session.jsonl.zstd`, and
`plan-mode-approved-session.jsonl.zstd` are committed golden logs produced by
the **real DSH write path** (Cordis `Context` + `SessionStore` +
`JsonlSessionPersistence`, compression zstd). They are consumed by the
always-on main test suite (`src/session/dsh_golden.rs` — no Node dependency):

- interrupted: a mid-stream-cancelled turn whose `assistant/message`
  carries `interrupted: true` (mirrors DSH `agent.ts:352-368`);
- team: the four `team/*` known types riding in required envelopes;
- plan-mode-approved: `plan/mode` active birth followed by CLAT's bounded
  `approved {text,digest}` extension. The generator reads this session back
  through pinned DSH `JsonlSessionPersistence.load` before copying the golden;
  CLAT then consumes the committed bytes in `src/session/dsh_golden.rs`.

Regenerate (dev side; also runs the DSH read leg over a CLAT-produced
interrupted log when `CLAT_CLAT_LOG` is set):

```sh
cd ../deepseek-harness && \
  ./node_modules/.bin/tsx ../clat/tests/fixtures/dsh-session/gen-dsh-fixtures.mts

# reverse leg: first write the CLAT artifact, then
CLAT_CLAT_LOG=/tmp/clat-interop/clat-interrupted.jsonl.zstd \
  ./node_modules/.bin/tsx ../clat/tests/fixtures/dsh-session/gen-dsh-fixtures.mts
```

Verification ledger: `docs/research/dsh-session-compatibility.md` §14.1.

## DV-1 released-v2 golden (2026-09-07, DSH 0.1.3-alpha.1)

`v2-session-0.1.3.jsonl.zstd` is generated through the pinned checkout's
real `SessionStore` → `JsonlSessionPersistence` live path and then opened by
the DSH reader before it is copied here. It pins the required `isSeeded`
header, `request/header` reason `series`, a range-encoded
`sourceEventSeqs: [[1,3]]`, `assistant/attempt`, `assistant/message.stream`,
and all four `AssistantStreamRecord` variants.

```sh
cd ../deepseek-harness && \
  pnpm exec tsx ../clat/tests/fixtures/dsh-session/gen-dv1-fixture.mts
```

The always-on CLAT read leg is
`session::dsh_golden::tests::dsh_013_native_v2_fixture_decodes_the_full_family`.

## DV-5 golden (2026-09-06, provenance shift)

`model-selection-session.jsonl.zstd` carries the three DSH 0.1.2-alpha.4+
v0-required additions (`model/selection`,
`session-log-deepseek/delivery-accepted`,
`subagent/model-selection-policy`, intro commit `822d735356`). The 0.1.3
pinned checkout (`d347e70390`) can no longer produce v0 bytes — its writer
is hard-wired to `SESSION_FORMAT_VERSION = 2` with no version knob — so this
golden is minted by `gen-dv5-fixture.mjs` with the regen.mjs primitives
(frame layout + envelope field order identical to the B8 goldens), with
payload shapes taken from the three DSH 0.1.3 write points. Consumed by the
always-on suite in `src/session/dsh_golden.rs`
(`dsh_012_model_selection_events_admit_and_replay_skips`).

## DSHU-1: V4 `side` / `rewind` origin goldens (2026-12-16, pinned `dsh-v0.3.0-rc.2` = `3c8592f5417a5cb74e52832ac656260f3a3b58ee`)

`v4-side-origin-0.3.0-rc2.jsonl.zstd` and `v4-rewind-origin-0.3.0-rc2.jsonl.zstd`
are minted by `gen-dshu1-rc2-origins.mts` from the pinned checkout's real
`buildSessionHeader` + `sessionFormatCatalog.encodeCurrentHeader` /
`encodeCurrentEvent` with fixed ids/timestamps. Consumed by
`src/session/dsh_golden/rc_030_tests.rs` (read admission, ordinary-session
resume, byte-exact V4 header round-trip including `splitV4Origin` key order,
idempotent `/update` no-op, unknown-origin refusal).

```sh
cd /tmp/dsh-rc2   # git worktree of deepseek-harness at 3c8592f541
DSH_ROOT=/tmp/dsh-rc2 ./node_modules/.bin/tsx \
  ../clat/tests/fixtures/dsh-session/gen-dshu1-rc2-origins.mts
```

Or use the single-face oracle runner (bun):
`DSH_ROOT=/tmp/dsh-rc2 node sdk/dsh-adapter/scripts/oracle/regen.mjs --only session-jsonl`.
