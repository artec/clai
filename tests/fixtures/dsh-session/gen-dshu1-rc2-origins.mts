// Pinned upstream: deepseek-harness dsh-v0.3.0-rc.2 = 3c8592f5417a5cb74e52832ac656260f3a3b58ee
// Run from that checkout (worktree) with its own node_modules:
//   DSH_ROOT=/tmp/dsh-rc2 ./node_modules/.bin/tsx ../clat/tests/fixtures/dsh-session/gen-dshu1-rc2-origins.mts
// DSHU-1 (2026-12-16): mint two V4 fixtures whose headers carry the new
// origin values (`side` via /side fork, `rewind` via the experimental rewind
// fork) so CLAT can pin read-side acceptance + byte-exact round-trip.
// Native header builder + released physical codec + checksummed zstd framing;
// fixed ids/timestamps keep regeneration byte-exact (compare hashes twice).
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { pathToFileURL } from 'node:url'
import { constants, zstdCompressSync } from 'node:zlib'

const pin = '3c8592f5417a5cb74e52832ac656260f3a3b58ee'
const root = process.env.DSH_ROOT ?? process.cwd()
assert.equal(execFileSync('git', ['rev-parse', 'HEAD'], { cwd: root, encoding: 'utf8' }).trim(), pin)
assert.equal(execFileSync('git', ['status', '--porcelain', 'packages', 'vendor'], { cwd: root, encoding: 'utf8' }).trim(), '', 'upstream sources must be clean')
const load = (path: string): Promise<any> => import(pathToFileURL(join(root, path)).href)

const { buildSessionHeader } = await load('packages/core/session/src/validation.ts')
const { sessionFormatCatalog: codec } = await load('packages/session/session-format-catalog/src/index.ts')
const { createUserMessage, createAssistantMessage } = await load('packages/llm/llm/src/message.ts')

assert.equal(codec.currentVersion, 4)
const epoch = Date.UTC(2026, 11, 16)
const checksum = { params: { [constants.ZSTD_c_checksumFlag]: 1 } }
const fixedId = (message: any, id: string): any => ({ ...message, id })

function save(file: string, header: any, events: any[]): void {
  const inheritedEventCount = 0
  // The exact validation + encode calls JsonlSessionPersistence.makeCurrentWriter
  // performs (toHeaderLine → catalog.encodeCurrentHeader/Event).
  const headerLine = codec.encodeCurrentHeader(header, inheritedEventCount)
  const rows = events.map(event => codec.encodeCurrentEvent(event))
  const bytes = Buffer.concat([
    zstdCompressSync(Buffer.from(JSON.stringify(headerLine) + '\n'), checksum),
    zstdCompressSync(Buffer.from(rows.map(row => JSON.stringify(row)).join('\n') + '\n'), checksum),
  ])
  writeFileSync(join(import.meta.dirname, file), bytes)
  console.log(file, createHash('sha256').update(bytes).digest('hex'))
}

// One ordinary conversation body both children share (turn 1 completed).
// Wire shapes follow the rc.2 write points exactly: `user/message` events
// carry the message object itself (agent.ts:449-458 / session-store README
// — role/content/source at the payload top level), `assistant/message`
// wraps {turn, step, message, stream} (agent.ts:487+). seq/time are stamped
// exactly as Session.append does (monotonic from 0, epoch-based), and the
// surface append rides the top-level `surfaceOp: 'append'` row key — all
// three confirmed against the committed v4-top-level-0.2.2 golden bytes.
const body = (turn: number): any[] => {
  const rows: any[] = []
  let seq = 0
  const stamp = (type: string, data: any, extra: Record<string, unknown> = {}): void => {
    rows.push({ type, seq: seq++, time: epoch + turn * 100 + seq, data, ...extra })
  }
  stamp('turn/start', { turn })
  stamp('step/start', { turn, step: 1 })
  stamp('user/message',
    fixedId(createUserMessage({
      source: { kind: 'user' },
      content: [{ type: 'text', text: 'check the file' }],
    }), `018f2a64-9d3f-7cde-8123-9a4f2b6c1${turn}01`),
    { surfaceOp: 'append' })
  stamp('assistant/message', {
    turn,
    step: 1,
    message: fixedId(createAssistantMessage({
      source: { kind: 'model', provider: 'mock', model: 'mock' },
      content: [{ type: 'text', text: 'checked' }],
    }), `018f2a64-9d3f-7cde-8123-9a4f2b6c1${turn}02`),
    stream: [],
  }, { surfaceOp: 'append' })
  stamp('step/end', { turn, step: 1 })
  stamp('turn/end', { turn, reason: 'completed' })
  return rows
}

// side: a /side fork child — origin 'side', parentSession names the source.
// delegationDepth: 0 — a side child is an ordinary session (the released V4
// header codec requires the field; buildSessionHeader only writes it when
// supplied, so pass it explicitly).
const sideHeader = buildSessionHeader('018f2a64-9d3f-7cde-8123-9a4f2b6c2a01' as any, {
  cwd: '/Users/deng/Documents/GitHub/clat',
  createdAt: epoch,
  origin: 'side',
  parentSession: '018f2a64-9d3f-7cde-8123-9a4f2b6c0901' as any,
  delegationDepth: 0,
})
assert.equal(sideHeader.origin, 'side')
save('v4-side-origin-0.3.0-rc2.jsonl.zstd', sideHeader, body(1))

// rewind: a rewind child — origin 'rewind', parentSession names the archived source.
const rewindHeader = buildSessionHeader('018f2a64-9d3f-7cde-8123-9a4f2b6c2b01' as any, {
  cwd: '/Users/deng/Documents/GitHub/clat',
  createdAt: epoch,
  origin: 'rewind',
  parentSession: '018f2a64-9d3f-7cde-8123-9a4f2b6c0902' as any,
  delegationDepth: 0,
})
assert.equal(rewindHeader.origin, 'rewind')
save('v4-rewind-origin-0.3.0-rc2.jsonl.zstd', rewindHeader, body(2))
