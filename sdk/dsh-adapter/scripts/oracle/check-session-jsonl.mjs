import { checkOracle } from './check-common.mjs'
// DSHU-1: re-pinned to dsh-v0.3.0-rc.2 (range encoding moved into the
// released codec's encodeCurrentEvent; v4 origin codec in v3-to-v4).
await checkOracle(
  'gen-session-jsonl.mts',
  'packages/session/session-persistence-jsonl/src/format.ts',
  ['export function eventLines', 'export function eventLine', 'sessionFormatCatalog.encodeCurrentEvent'],
  '3c8592f541',
)
await checkOracle(
  'gen-session-jsonl.mts',
  'packages/session/session-format-v3-to-v4/src/codec.ts',
  ['splitV4Origin', 'encodeHeader'],
  '3c8592f541',
)
