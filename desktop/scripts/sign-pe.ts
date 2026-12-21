// Tauri bundle.windows.signCommand 钩子：打包 Windows 安装器时由 Tauri
// 经 bun 直接调用（不依赖 bash，规避 Windows WSL bash.exe 撞车与 CRLF 风险）。
// 参数 %1 为待签名的 PE 路径（主程序 clat-desktop.exe、NSIS 插件/卸载器与最终安装器）。
// 有 Certum 凭据（CI 正式发布腿）时调用 ssign 使用 SimplySign 云端证书签名；
// 无凭据环境（本地测试安装包、未配置 env 的桌面手跑）直接跳过，保持测试产物无签名。
//
// CERTUM_OTP 必须是完整 otpauth:// URI：Certum 用 SHA256 计码，裸 base32
// secret 会让 ssign 按默认 SHA1 算码而登录失败（2026-12-21 本地实测教训）。
// 凭据来自 release.yml 的 certum-signing 环境（required reviewer 批准注入），
// 绝不写入仓库或日志。
import { createHash } from 'node:crypto';
import { existsSync, lstatSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { basename, dirname, join } from 'node:path';

function sha256(path: string): string {
  return createHash('sha256').update(readFileSync(path)).digest('hex');
}

// 正常路径下 clat-backend.exe 已先在 CLI 步骤签名并被 Tauri should_sign 跳过；
// 若异常路径下被重签导致字节变化，必须同步刷新同目录 backend.json，避免启动拒启。
function syncBackendManifest(file: string): void {
  if (basename(file).toLowerCase() !== 'clat-backend.exe') return;
  const manifestPath = join(dirname(file), 'backend.json');
  if (!existsSync(manifestPath) || !lstatSync(manifestPath).isFile()) return;
  const manifest = JSON.parse(readFileSync(manifestPath, 'utf8')) as Record<string, unknown>;
  const nextSha = sha256(file);
  const nextSize = statSync(file).size;
  if (manifest.sha256 === nextSha && manifest.size === nextSize) return;
  manifest.sha256 = nextSha;
  manifest.size = nextSize;
  writeFileSync(manifestPath, JSON.stringify(manifest, null, 2) + '\n');
}

const file = process.argv[2];
if (!file) {
  console.error('sign-pe: missing PE file path');
  process.exit(1);
}

const email = process.env.CERTUM_EMAIL?.trim() ?? '';
const otp = process.env.CERTUM_OTP?.trim() ?? '';
if (!email || !otp) {
  console.log(`sign-pe: Certum credentials not configured; leaving ${basename(file)} unsigned`);
  process.exit(0);
}

const result = Bun.spawnSync(['ssign', '--email', email, file], {
  env: process.env,
  stdin: 'inherit',
  stdout: 'inherit',
  stderr: 'inherit',
});
if (result.exitCode !== 0) {
  if (!result.exitCode && result.signalCode) {
    console.error(`sign-pe: ssign terminated by signal ${result.signalCode}`);
  }
  process.exit(result.exitCode ?? 1);
}

syncBackendManifest(file);
