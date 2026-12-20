/**
 * CI 路径→面选择引擎（遵循 desktop/scripts/check-plan.ts 的既有模式）。
 *
 * 原则：保守加宽（宁多跑不漏跑）。
 * - push 使用 event.before（跨该 push 全部提交），PR 使用 pull_request.base.sha；
 * - schedule、workflow_dispatch、tag push、缺失/全零/非法 SHA 或 git diff 失败一律加宽到全部面；
 * - 任何未知路径一律加宽到全部面。
 */
import { appendFileSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';

export const ROOT = resolve(import.meta.dir, '..');

/** CI Linux 侧全部门禁面（与 scripts/gates.sh --ci 注册顺序严格一致）。 */
export const LINT_FACES = ['selection_contract', 'fmt', 'clippy', 'rustdoc'] as const;
export const TEST_FACES = ['test', 'wasm_net'] as const;
export const GATED_FACES = ['gated'] as const;
export const WEB_FACES = ['adapter', 'dsh_web', 'market_flavor', 'pwa_web', 'plg3'] as const;
export const ALL_CI_FACES = [
  ...LINT_FACES,
  ...TEST_FACES,
  ...WEB_FACES,
  ...GATED_FACES,
] as const;

export type CiFace = (typeof ALL_CI_FACES)[number];

export interface CiPlan {
  lint_faces: string;
  lint_needs_rust: boolean;
  linux_test: boolean;
  linux_gated: boolean;
  web_faces: string;
  web_needs_rust: boolean;
  windows_clippy: boolean;
  windows_test: boolean;
}

export type ChangeEvent = {
  before?: string;
  pull_request?: { base?: { sha?: string } };
};
export type Diff = (base: string, head: string) => string[] | undefined;

const RUST_LINT_FACES: readonly CiFace[] = ['fmt', 'clippy', 'rustdoc'];
const JS_SDK_PREFIXES = ['sdk/dsh-adapter/', 'sdk/dsh-wasm-flavor/', 'sdk/dsh-wasm-spike/'];
const DESKTOP_TOOLING_RE =
  /^(desktop\/(scripts\/|ui\/|icons\/|package\.json$|bun\.lock$|tsconfig\.json$))/;
const NO_FACE_RE =
  /^(docs\/|README(?:\.[^/]+)?$|LICENSE$|AGENTS\.md$|\.agents\/|\.claude\/|\.github\/ISSUE_TEMPLATE\/|\.gitignore$|\.editorconfig$|web\/e2e\/)/;

function fullPlan(): CiPlan {
  return {
    lint_faces: LINT_FACES.join(','),
    lint_needs_rust: true,
    linux_test: true,
    linux_gated: true,
    web_faces: WEB_FACES.join(','),
    web_needs_rust: true,
    windows_clippy: true,
    windows_test: true,
  };
}

function planFromSelection(faces: Set<CiFace>, windowsClippy: boolean, windowsTest: boolean): CiPlan {
  const lint = LINT_FACES.filter(face => faces.has(face));
  const web = WEB_FACES.filter(face => faces.has(face));
  return {
    lint_faces: lint.join(','),
    lint_needs_rust: lint.some(face => RUST_LINT_FACES.includes(face)),
    linux_test: TEST_FACES.some(face => faces.has(face)),
    linux_gated: faces.has('gated'),
    web_faces: web.join(','),
    web_needs_rust: web.includes('plg3'),
    windows_clippy: windowsClippy,
    windows_test: windowsTest,
  };
}

/** 按单一保守选择表把改动路径映射为需要执行的 CI 面与 Windows 腿。 */
export function planForPaths(paths: string[] | undefined): CiPlan {
  if (!paths) return fullPlan();
  const faces = new Set<CiFace>();
  let windowsClippy = false;
  let windowsTest = false;

  for (const path of paths) {
    if (NO_FACE_RE.test(path)) {
      continue;
    }
    if (path.startsWith('locales/') || path.startsWith('scripts/i18n-')) {
      for (const face of [...LINT_FACES, ...TEST_FACES, ...GATED_FACES]) faces.add(face);
      windowsClippy = true;
      windowsTest = true;
    } else if (path.startsWith('web/')) {
      faces.add('pwa_web');
    } else if (JS_SDK_PREFIXES.some(prefix => path.startsWith(prefix))) {
      for (const face of ['adapter', 'dsh_web', 'market_flavor', 'plg3'] as const) {
        faces.add(face);
      }
    } else if (path.startsWith('market/')) {
      faces.add('market_flavor');
    } else if (DESKTOP_TOOLING_RE.test(path)) {
      faces.add('selection_contract');
    } else {
      // Rust 源码、Cargo 配置、工作流、脚本、原生桌面构建输入及一切未知路径：一律加宽全量。
      return fullPlan();
    }
  }
  return planFromSelection(faces, windowsClippy, windowsTest);
}

export function gitChangedPaths(base: string, head: string, root = ROOT): string[] | undefined {
  const result = Bun.spawnSync(
    ['git', 'diff', '--no-renames', '--name-only', '-z', base, head, '--'],
    { cwd: root, stdin: 'ignore', stdout: 'pipe', stderr: 'pipe', timeout: 30000 },
  );
  return result.success ? result.stdout.toString().split('\0').filter(Boolean) : undefined;
}

export function pathsForEvent(
  eventName: string,
  event: ChangeEvent | undefined,
  head: string,
  ref = '',
  diff: Diff = gitChangedPaths,
): string[] | undefined {
  // 定时全量兜底、手动触发、tag 推送与未知事件永远全量。
  if (eventName !== 'push' && eventName !== 'pull_request') return undefined;
  if (ref.startsWith('refs/tags/')) return undefined;
  const base = eventName === 'pull_request' ? event?.pull_request?.base?.sha : event?.before;
  const sha = /^(?:[a-f0-9]{40}|[a-f0-9]{64})$/;
  if (!base || !sha.test(base) || !sha.test(head) || /^0+$/.test(base)) return undefined;
  try {
    return diff(base, head);
  } catch {
    return undefined;
  }
}

export function formatOutputs(plan: CiPlan): string {
  return Object.entries(plan)
    .map(([key, value]) => `${key}=${value}\n`)
    .join('');
}

if (import.meta.main) {
  let event: ChangeEvent | undefined;
  try {
    event = JSON.parse(readFileSync(process.env.GITHUB_EVENT_PATH!, 'utf8'));
  } catch {
    // 无有效事件载荷时保守全量。
  }
  const eventName = process.env.GITHUB_EVENT_NAME ?? '';
  const head = process.env.GITHUB_SHA ?? '';
  const ref = process.env.GITHUB_REF ?? '';
  const paths = pathsForEvent(eventName, event, head, ref);
  const plan = planForPaths(paths);
  const scope = paths ? `${paths.length} changed path(s)` : `full checks (${eventName || 'unknown'})`;
  const summary =
    `CI plan [${scope}]: lint=${plan.lint_faces || 'skip'} (rust=${plan.lint_needs_rust}), ` +
    `linux_test=${plan.linux_test}, linux_gated=${plan.linux_gated}, ` +
    `web=${plan.web_faces || 'skip'} (rust=${plan.web_needs_rust}), ` +
    `windows_clippy=${plan.windows_clippy}, windows_test=${plan.windows_test}`;
  console.log(summary);
  if (process.env.GITHUB_OUTPUT) appendFileSync(process.env.GITHUB_OUTPUT, formatOutputs(plan));
  if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, summary + '\n');
}
