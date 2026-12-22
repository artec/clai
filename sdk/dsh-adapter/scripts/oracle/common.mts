import { createHash } from 'node:crypto'
import { execFileSync } from 'node:child_process'
import { mkdir, writeFile } from 'node:fs/promises'
import { dirname, join, resolve } from 'node:path'
import { pathToFileURL } from 'node:url'

export const PINNED_REVISION = 'd347e70390'
// DSHU-2 (2026-12-22): session-jsonl re-pinned to dsh-v0.3.0-rc.4. All four
// contract faces (session-format src, known-event-types, gateway wire,
// lease.ts) have zero source diff rc.2→rc.4, so the golden payload must stay
// byte-identical; only the pin fields move. The other three faces stay on
// PINNED_REVISION until the owner rules on their substantive diffs (W2.2).
export const SESSION_JSONL_PINNED_REVISION = '22a53e17f6b4c38096bfa655da76c46f2f9887b3'
export const harnessRoot = resolve(
  process.env.DSH_ROOT ?? join(import.meta.dirname, '..', '..', '..', '..', '..', 'deepseek-harness'),
)

export function assertPinnedRevision(expected = PINNED_REVISION): string {
  const revision = execFileSync('git', ['rev-parse', 'HEAD'], {
    cwd: harnessRoot,
    encoding: 'utf8',
  }).trim()
  if (!revision.startsWith(expected)) {
    throw new Error(`DSH revision ${revision} does not match pinned ${expected}`)
  }
  return revision
}

export function generatedAt(revision: string): string {
  return execFileSync('git', ['show', '-s', '--format=%cI', revision], {
    cwd: harnessRoot,
    encoding: 'utf8',
  }).trim()
}

export async function importHarness(relative: string): Promise<any> {
  return import(pathToFileURL(join(harnessRoot, relative)).href)
}

export function oracleEnvelope(sections: Record<string, unknown>, pinnedRevision = PINNED_REVISION): Record<string, unknown> {
  const revision = assertPinnedRevision(pinnedRevision)
  return {
    pinnedRevision: pinnedRevision.slice(0, 10),
    pinnedCommit: revision,
    generatedAt: generatedAt(revision),
    toolVersions: { node: process.versions.node },
    sections,
  }
}

export function stableJson(value: unknown): string {
  return `${JSON.stringify(value, null, 2)}\n`
}

export async function writeOracle(defaultName: string, sections: Record<string, unknown>, pinnedRevision?: string): Promise<void> {
  const outputArg = process.argv.indexOf('--output')
  const output = outputArg >= 0
    ? process.argv[outputArg + 1]
    : join(import.meta.dirname, '..', '..', '..', '..', 'tests', 'fixtures', 'dsh-oracle', defaultName)
  if (!output) throw new Error('--output requires a path')
  await mkdir(dirname(resolve(output)), { recursive: true })
  await writeFile(resolve(output), stableJson(oracleEnvelope(sections, pinnedRevision)), 'utf8')
}

export function errorShape(error: unknown): { name: string; message: string } {
  const value = error instanceof Error ? error : new Error(String(error))
  return { name: value.name, message: value.message }
}

export function sha256(value: string | Buffer): string {
  return createHash('sha256').update(value).digest('hex')
}
