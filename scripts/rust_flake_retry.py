"""CI 判定路径专用的已知锁窗口偶发族定向重试包装器。

本地剥皮（`--full` / fast）保持严格直跑 `rust_test_ports.py`，偶发必须在被调查处可见。
仅 CI 判定路径（远程 CI 与 Linux 盒子）调用本脚本：
1. 在 `--` 之前注入 `--no-fail-fast`，一次拿全所有失败测试；
2. 解析 libtest 输出（`---- <name> stdout ----` 段与 `failures:` 名单）；
3. 仅当全部失败均来自已知两族锁窗口签名、且无编译失败/进程异常崩溃/计数截断时，
   对命中测试做一次有界 `--exact` 重跑；
4. 重跑通过则打印可 grep 的 `FLAKY-RETRIED` 横幅并返回 0；签名之外的任何失败或
   重跑仍失败均保持红。
"""
import re
import subprocess
import sys

from rust_test_ports import prepare

# 两族已知锁窗口签名（必须逐字保持，见 docs/audit/ci-case-register.md）：
# 2026-12-20 判别实验已证实被拒时锁仍由本进程持有，属已知测试收尾竞态族。
LOCK_WINDOW_SIGNATURES = (
    "another CLAT process holds this storage root",
    "already has an active writer",
)

_SECTION = re.compile(r"^---- (.+) stdout ----$")
_RESULT = re.compile(r"^test result: ")
_FAILED_COUNT = re.compile(r"^test result: FAILED\. \d+ passed; (\d+) failed;")
_ABNORMAL_EXIT = re.compile(
    r"process didn't exit successfully:.*(?:\(signal:|\(exit (?:status|code): (?!101\b))"
)


def classify_failures(output):
    """将 cargo test 输出中的失败测试拆分为 (lock_window, other) 两类。

    失败名单来自每个测试二进制的 `failures:` 汇总段；仅当对应测试的
    `---- <name> stdout ----` 段落中出现已知签名时才归入 lock_window。
    缺少可读输出段的失败一律归入 other（严格不重试）。
    """
    sections = {}
    current = None
    in_failures_summary = False
    failed = []
    for line in output.splitlines():
        section = _SECTION.match(line)
        if section:
            current = section.group(1)
            sections[current] = []
            in_failures_summary = False
            continue
        if line == "failures:":
            in_failures_summary = True
            current = None
            continue
        if _RESULT.match(line) or line.startswith("---- "):
            in_failures_summary = False
            current = None
            continue
        if in_failures_summary:
            name = line.strip()
            if name and not name.startswith("..."):
                failed.append(name)
            continue
        if current is not None:
            sections[current].append(line)
    lock, other = [], []
    for name in dict.fromkeys(failed):
        text = "\n".join(sections.get(name, []))
        if any(signature in text for signature in LOCK_WINDOW_SIGNATURES):
            lock.append(name)
        else:
            other.append(name)
    return lock, other


def has_unretryable_errors(output, parsed_failure_count):
    """检测编译失败、测试进程信号崩溃或 libtest 汇总计数不匹配，防止吞掉非用例级失败。"""
    reported_failed = 0
    for line in output.splitlines():
        if line.startswith("error: could not compile"):
            return "compilation error present"
        if _ABNORMAL_EXIT.search(line):
            return "test binary crashed or aborted abnormally"
        match = _FAILED_COUNT.match(line)
        if match:
            reported_failed += int(match.group(1))
    if reported_failed and reported_failed != parsed_failure_count:
        return (
            f"reported {reported_failed} failed test(s) but parsed "
            f"{parsed_failure_count} named failure(s)"
        )
    return None


def verdict_command(argv):
    """将 `--ci cargo test OPTIONS --` 组装为注入 `--no-fail-fast` 且过端口守卫的命令。"""
    if argv[:1] != ["--ci"] or argv[1:3] != ["cargo", "test"] or argv[-1] != "--":
        raise SystemExit(
            "usage: rust_flake_retry.py --ci cargo test OPTIONS --"
        )
    return prepare(argv[1:-1] + ["--no-fail-fast", "--"], ci=True)


def build_retry_command(command, tests):
    """为以 `--` 结尾的 `cargo test` 命令追加 `--exact` 精准重跑名单。"""
    if command[-1] != "--":
        raise SystemExit("retry needs a command ending in `--`")
    return command + ["--exact", *tests]


def _stream(command):
    """实时透传子进程输出并捕获完整文本（固定 UTF-8 容错解码，兼容 Windows/C locale）。"""
    captured = []
    process = subprocess.Popen(
        command,
        text=True,
        encoding="utf-8",
        errors="replace",
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
    )
    assert process.stdout is not None
    for line in process.stdout:
        sys.stdout.write(line)
        sys.stdout.flush()
        captured.append(line)
    return process.wait(), "".join(captured)


def run_with_retry(argv, runner=_stream):
    """执行 CI 判定测试与最多一次已知锁窗口签名定向重试，返回最终退出码。"""
    command = verdict_command(argv)
    code, output = runner(command)
    if code == 0:
        return 0
    lock, other = classify_failures(output)
    unretryable = has_unretryable_errors(output, len(lock) + len(other))
    if unretryable:
        print(f"\n[flake-retry] unretryable failure ({unretryable}); staying red.")
        return code
    if other:
        print(
            f"\n[flake-retry] {len(other)} non-lock-window failure(s) stay red: "
            + ", ".join(other[:10])
        )
        return code
    if not lock:
        print("\n[flake-retry] no named test failures to retry; staying red.")
        return code
    print(
        f"\n[flake-retry] {len(lock)} lock-window failure(s); one bounded --exact "
        f"re-run: {', '.join(lock)}"
    )
    retry_code, _ = runner(build_retry_command(command, lock))
    if retry_code != 0:
        print("\n[flake-retry] retry still red — real failure, not a flake.")
        return retry_code
    print(
        f"\nFLAKY-RETRIED ({len(lock)}): {', '.join(lock)}\n"
        "已知锁窗口族偶发通过重试；测试位仍需换装（docs/audit/ci-case-register.md）。"
    )
    return 0


def main():
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    raise SystemExit(run_with_retry(sys.argv[1:]))


if __name__ == "__main__":
    main()
