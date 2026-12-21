import { expect, test } from 'bun:test';
import { createHash } from 'node:crypto';
import { chmodSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, join } from 'node:path';

// 直接驱动 Tauri signCommand 钩子脚本本体（bun scripts/sign-pe.ts %1）。
// PATH 里放假 ssign：无凭据时绝不能被调用；有凭据时参数必须逐字正确；
// 异常路径下重签 clat-backend.exe 时必须同步刷新同目录 backend.json。
const script = join(import.meta.dir, 'sign-pe.ts');

function fakeSsign(dir: string, logic: string): string {
  mkdirSync(dir, { recursive: true });
  const bin = join(dir, process.platform === 'win32' ? 'ssign.cmd' : 'ssign');
  if (process.platform === 'win32') {
    writeFileSync(bin, `@echo off\r\n${logic}\r\n`);
  } else {
    writeFileSync(bin, `#!/usr/bin/env bash\n${logic}\n`);
    chmodSync(bin, 0o755);
  }
  return `${dir}${delimiter}${process.env.PATH ?? ''}`;
}

function run(pathEnv: string, args: string[], credentials: Record<string, string>) {
  const env: Record<string, string | undefined> = { ...process.env, PATH: pathEnv };
  delete env.CERTUM_OTP;
  delete env.CERTUM_EMAIL;
  return Bun.spawnSync([process.execPath, script, ...args], { env: { ...env, ...credentials } });
}

test('fails closed when no target PE path is passed', () => {
  const result = run(process.env.PATH ?? '', [], {});
  expect(result.exitCode).toBe(1);
  expect(result.stderr.toString()).toContain('missing PE file path');
});

test('skips signing without Certum credentials even when ssign is on PATH', () => {
  const dir = join(tmpdir(), `sign-pe-skip-${Date.now()}`);
  const target = join(dir, 'pe-target.exe');
  const path = fakeSsign(
    dir,
    process.platform === 'win32' ? `type nul > "${join(dir, 'called')}"` : `touch '${join(dir, 'called')}'`,
  );
  try {
    writeFileSync(target, 'unsigned-pe');
    const result = run(path, [target], {});
    expect(result.exitCode).toBe(0);
    expect(result.stdout.toString()).toContain('unsigned');
    expect(existsSync(join(dir, 'called'))).toBe(false);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('signs through ssign with the account email and the exact target path', () => {
  const dir = join(tmpdir(), `sign-pe-call-${Date.now()}`);
  const target = join(dir, 'pe-target.exe');
  const argsFile = join(dir, 'args');
  const path = fakeSsign(
    dir,
    process.platform === 'win32'
      ? `echo %1 %2 %3 > "${argsFile}"`
      : `printf '%s\\n' "$@" > '${argsFile}'`,
  );
  try {
    writeFileSync(target, 'unsigned-pe');
    const result = run(path, [target], {
      CERTUM_EMAIL: 'deng@artec.com',
      CERTUM_OTP: 'otpauth://totp/x?secret=stub',
    });
    expect(result.exitCode).toBe(0);
    if (process.platform === 'win32') {
      expect(readFileSync(argsFile, 'utf8')).toContain('--email deng@artec.com');
      expect(readFileSync(argsFile, 'utf8')).toContain(target);
    } else {
      expect(readFileSync(argsFile, 'utf8').trim().split('\n')).toEqual([
        '--email',
        'deng@artec.com',
        target,
      ]);
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('refreshes sibling backend.json when clat-backend.exe bytes change during re-signing', () => {
  const dir = join(tmpdir(), `sign-pe-backend-${Date.now()}`);
  const resources = join(dir, 'resources');
  mkdirSync(resources, { recursive: true });
  const backend = join(resources, 'clat-backend.exe');
  const manifestPath = join(resources, 'backend.json');
  // 模拟 ssign 原地改写 PE 字节（追加签名块）。
  const path = fakeSsign(
    dir,
    process.platform === 'win32'
      ? `echo signed-trailer>>"%~3"`
      : `printf 'signed-trailer' >> "$3"`,
  );
  try {
    writeFileSync(backend, 'initial-pe');
    const initialSha = createHash('sha256').update('initial-pe').digest('hex');
    writeFileSync(
      manifestPath,
      JSON.stringify({ version: '2.5.5', target: 'x86_64-pc-windows-msvc', sha256: initialSha, size: 10, official: true }, null, 2) + '\n',
    );
    const result = run(path, [backend], {
      CERTUM_EMAIL: 'deng@artec.com',
      CERTUM_OTP: 'otpauth://totp/x?secret=stub',
    });
    expect(result.exitCode).toBe(0);
    const expectedBytes = readFileSync(backend);
    const expectedSha = createHash('sha256').update(expectedBytes).digest('hex');
    const updated = JSON.parse(readFileSync(manifestPath, 'utf8')) as {
      version: string;
      sha256: string;
      size: number;
      official: boolean;
    };
    expect(updated.version).toBe('2.5.5');
    expect(updated.official).toBe(true);
    expect(updated.sha256).toBe(expectedSha);
    expect(updated.size).toBe(expectedBytes.length);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
