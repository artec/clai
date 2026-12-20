import { expect, test } from 'bun:test';
import { mkdirSync, mkdtempSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import {
  ALL_CI_FACES,
  GATED_FACES,
  LINT_FACES,
  ROOT,
  TEST_FACES,
  WEB_FACES,
  formatOutputs,
  gitChangedPaths,
  pathsForEvent,
  planForPaths,
} from './ci-plan';

const FULL = {
  lint_faces: LINT_FACES.join(','),
  lint_needs_rust: true,
  linux_test: true,
  linux_gated: true,
  web_faces: WEB_FACES.join(','),
  web_needs_rust: true,
  windows_clippy: true,
  windows_test: true,
};

const EMPTY = {
  lint_faces: '',
  lint_needs_rust: false,
  linux_test: false,
  linux_gated: false,
  web_faces: '',
  web_needs_rust: false,
  windows_clippy: false,
  windows_test: false,
};

test('doc, metadata, empty diffs and playwright-only edits skip all CI faces', () => {
  expect(
    planForPaths([
      'docs/testing.md',
      'README.md',
      'README.zh.md',
      'LICENSE',
      'AGENTS.md',
      '.agents/skills/example/SKILL.md',
      '.claude/skills/link',
      '.github/ISSUE_TEMPLATE/bug.yml',
      '.gitignore',
      '.editorconfig',
      'web/e2e/tests/app.spec.js',
    ]),
  ).toEqual(EMPTY);
  expect(planForPaths([])).toEqual(EMPTY);
});

test('non-Rust scoped edits run only their owning faces without Rust or Windows', () => {
  expect(planForPaths(['web/app.js', 'web/workbench.css'])).toEqual({
    ...EMPTY,
    web_faces: 'pwa_web',
    web_needs_rust: false,
  });

  expect(planForPaths(['market/scripts/release.test.mjs'])).toEqual({
    ...EMPTY,
    web_faces: 'market_flavor',
    web_needs_rust: false,
  });

  expect(planForPaths(['sdk/dsh-adapter/src/shim.ts', 'sdk/dsh-wasm-spike/test.mjs'])).toEqual({
    ...EMPTY,
    web_faces: 'adapter,dsh_web,market_flavor,plg3',
    web_needs_rust: true,
  });

  expect(
    planForPaths([
      'desktop/scripts/release.ts',
      'desktop/package.json',
      'desktop/bun.lock',
      'desktop/tsconfig.json',
      'desktop/ui/index.html',
    ]),
  ).toEqual({
    ...EMPTY,
    lint_faces: 'selection_contract',
    lint_needs_rust: false,
  });
});

test('locale and i18n script changes run contract plus Rust and Windows without unrelated JS SDKs', () => {
  for (const path of ['locales/zh-Hans.json', 'locales/manifest.json', 'scripts/i18n-check.ts']) {
    expect(planForPaths([path])).toEqual({
      lint_faces: LINT_FACES.join(','),
      lint_needs_rust: true,
      linux_test: true,
      linux_gated: true,
      web_faces: '',
      web_needs_rust: false,
      windows_clippy: true,
      windows_test: true,
    });
  }
});

test('Rust, workspace SDK crates, scripts, workflows, installers and unknown paths widen to full CI', () => {
  for (const path of [
    'src/main.rs',
    'src/fixtures/README.md',
    'crates/core/Cargo.toml',
    'tests/serve_lifecycle.rs',
    'benches/hot.rs',
    'Cargo.toml',
    'Cargo.lock',
    'rust-toolchain.toml',
    'atlink.rev',
    'scripts/gates.sh',
    'scripts/rust_flake_retry.py',
    '.github/workflows/ci.yml',
    '.github/workflows/desktop.yml',
    'sdk/wit-proposals/net-runtime/src/lib.rs',
    'sdk/clat-plugin/src/lib.rs',
    'desktop/src/main.rs',
    'desktop/Cargo.toml',
    'install.ps1',
    'install.sh',
    'unknown-new-top-level-file.txt',
  ]) {
    expect(planForPaths([path])).toEqual(FULL);
  }
  expect(planForPaths(undefined)).toEqual(FULL);
});

test('mixed non-Rust paths union their faces in registered order', () => {
  expect(planForPaths(['web/app.js', 'market/scripts/a.mjs', 'desktop/scripts/check-plan.ts'])).toEqual({
    ...EMPTY,
    lint_faces: 'selection_contract',
    lint_needs_rust: false,
    web_faces: 'market_flavor,pwa_web',
    web_needs_rust: false,
  });
});

test('push spans before..head, PR spans base..head, and safety valves widen to full', () => {
  const before = 'a'.repeat(40);
  const base = 'b'.repeat(40);
  const head = 'c'.repeat(40);
  const calls: string[][] = [];
  const diff = (from: string, to: string) => {
    calls.push([from, to]);
    return ['web/app.js'];
  };

  expect(pathsForEvent('push', { before }, head, 'refs/heads/main', diff)).toEqual(['web/app.js']);
  expect(
    pathsForEvent('pull_request', { before, pull_request: { base: { sha: base } } }, head, 'refs/pull/1/merge', diff),
  ).toEqual(['web/app.js']);
  expect(calls).toEqual([
    [before, head],
    [base, head],
  ]);

  // 安全阀：定时全量、手动、tag 推送、全零/非法 SHA、diff 异常一律加宽为全量。
  expect(planForPaths(pathsForEvent('schedule', { before }, head, 'refs/heads/main', diff))).toEqual(FULL);
  expect(planForPaths(pathsForEvent('workflow_dispatch', { before }, head, 'refs/heads/main', diff))).toEqual(FULL);
  expect(planForPaths(pathsForEvent('push', { before }, head, 'refs/tags/v2.5.6', diff))).toEqual(FULL);
  for (const bad of ['0'.repeat(40), '', '--bad', 'short']) {
    expect(pathsForEvent('push', { before: bad }, head, 'refs/heads/main', diff)).toBeUndefined();
  }
  expect(pathsForEvent('push', { before }, 'invalid-head', 'refs/heads/main', diff)).toBeUndefined();
  expect(pathsForEvent('push', { before }, head, 'refs/heads/main', () => undefined)).toBeUndefined();
  expect(
    pathsForEvent('push', { before }, head, 'refs/heads/main', () => {
      throw new Error('shallow');
    }),
  ).toBeUndefined();
});

test('real git NUL diff captures deletions, renames and unusual filenames without losing paths', () => {
  const root = mkdtempSync(join(tmpdir(), 'clat-ci-plan-'));
  try {
    const git = (...args: string[]) => {
      const res = Bun.spawnSync(['git', ...args], { cwd: root, stdin: 'ignore', stdout: 'pipe', stderr: 'pipe' });
      if (!res.success) throw new Error(res.stderr.toString());
      return res.stdout.toString().trim();
    };
    git('init', '--quiet');
    const oldPath = 'src/带空格 名.rs';
    const movedPath = 'docs/说明.md';
    mkdirSync(join(root, dirname(oldPath)), { recursive: true });
    writeFileSync(join(root, oldPath), 'fn x() {}\n');
    git('add', '.');
    const base = git('write-tree');
    mkdirSync(join(root, dirname(movedPath)), { recursive: true });
    renameSync(join(root, oldPath), join(root, movedPath));
    git('add', '-A');
    const head = git('write-tree');
    const paths = gitChangedPaths(base, head, root)!;
    expect(paths.sort()).toEqual([movedPath, oldPath].sort());
    // 删除 src/ 文件即使改名到了 docs/ 也必须触发全量，绝不按目标路径跳过。
    expect(planForPaths(paths)).toEqual(FULL);
    expect(gitChangedPaths('d'.repeat(40), head, root)).toBeUndefined();
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('CLI handles malformed event JSON by widening to full outputs', async () => {
  const root = mkdtempSync(join(tmpdir(), 'clat-ci-plan-cli-'));
  try {
    const event = join(root, 'event.json');
    const output = join(root, 'output');
    const summary = join(root, 'summary');
    writeFileSync(event, '{ malformed');
    const res = Bun.spawnSync([process.execPath, join(ROOT, 'scripts/ci-plan.ts')], {
      cwd: ROOT,
      stdin: 'ignore',
      stdout: 'pipe',
      stderr: 'pipe',
      env: {
        ...process.env,
        GITHUB_EVENT_PATH: event,
        GITHUB_EVENT_NAME: 'push',
        GITHUB_SHA: 'f'.repeat(40),
        GITHUB_REF: 'refs/heads/main',
        GITHUB_OUTPUT: output,
        GITHUB_STEP_SUMMARY: summary,
      },
    });
    expect(res.exitCode).toBe(0);
    expect(await Bun.file(output).text()).toBe(formatOutputs(FULL));
    expect(await Bun.file(summary).text()).toContain('full checks');
    expect(ALL_CI_FACES).toEqual([...LINT_FACES, ...TEST_FACES, ...WEB_FACES, ...GATED_FACES]);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
