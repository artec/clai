"""CI 锁窗口定向重试包装器的契约测试（无需 cargo，且绝不探测 2691 宿主端口）。"""
import contextlib
import io
import unittest

import rust_flake_retry


def failing_run(panics):
    """构造标准 libtest 失败输出（单二进制失败汇总 + 后续 doc-test 绿段）。"""
    lines = ["     Running unittests src/lib.rs (target/debug/deps/clat_core-abc)", ""]
    names = list(panics)
    lines.append(f"running {len(names) + 1} tests")
    for name in names:
        lines.append(f"test {name} ... FAILED")
    lines.append("test session::tests::fine ... ok")
    lines += ["", "failures:", ""]
    for name, panic in panics.items():
        lines += [
            f"---- {name} stdout ----",
            "",
            f"thread '{name}' panicked at src/x.rs:1:2:",
            panic,
            "",
        ]
    lines += ["failures:"]
    lines += [f"    {name}" for name in names]
    lines += [
        "",
        "test result: FAILED. 1 passed; %d failed; 0 ignored;" % len(names),
        "",
        "   Doc-tests clat-core",
        "",
        "running 1 test",
        "test src/lib.rs - (line 10) ... ok",
        "",
        "test result: ok. 1 passed; 0 failed; 0 ignored;",
    ]
    return "\n".join(lines)


class ClassifyFailures(unittest.TestCase):
    def test_lock_window_signature_splits_from_other_failures(self):
        output = failing_run(
            {
                "exec::tests::b": (
                    'Err: "another CLAT process holds this storage root; close it first"'
                )
            }
        )
        output += "\n" + failing_run({"serve::tests::real": "assertion failed"})
        lock, other = rust_flake_retry.classify_failures(output)
        self.assertEqual(lock, ["exec::tests::b"])
        self.assertEqual(other, ["serve::tests::real"])

    def test_write_lease_signature_is_lock_window(self):
        output = failing_run(
            {
                "session::run_journal::tests::t": (
                    'Conflict("session \\"s1\\" already has an active writer")'
                )
            }
        )
        lock, other = rust_flake_retry.classify_failures(output)
        self.assertEqual(lock, ["session::run_journal::tests::t"])
        self.assertEqual(other, [])

    def test_failed_test_without_readable_section_stays_other(self):
        output = "\n".join(
            [
                "     Running unittests src/lib.rs (target/debug/deps/clat_core-abc)",
                "",
                "running 1 test",
                "test exec::tests::gone ... FAILED",
                "",
                "failures:",
                "",
                "failures:",
                "    exec::tests::gone",
                "",
                "test result: FAILED. 0 passed; 1 failed; 0 ignored;",
            ]
        )
        lock, other = rust_flake_retry.classify_failures(output)
        self.assertEqual(lock, [])
        self.assertEqual(other, ["exec::tests::gone"])

    def test_signature_in_a_passing_section_is_not_a_failure(self):
        output = failing_run({"a::real": "assertion failed"})
        output = output.replace(
            "test session::tests::fine ... ok",
            "test session::tests::fine ... ok\n"
            "---- session::tests::fine stdout ----\n"
            "log: another CLAT process holds this storage root (recovered)",
        )
        lock, other = rust_flake_retry.classify_failures(output)
        self.assertEqual(lock, [])
        self.assertEqual(other, ["a::real"])

    def test_signatures_stay_verbatim(self):
        self.assertEqual(
            rust_flake_retry.LOCK_WINDOW_SIGNATURES,
            (
                "another CLAT process holds this storage root",
                "already has an active writer",
            ),
        )


class NoPortProbe(unittest.TestCase):
    """真实的 prepare() 会探测 2691 端口并在 CI 模式被占时拒绝——单测必须 mock。"""

    def setUp(self):
        self._prepare = rust_flake_retry.prepare
        rust_flake_retry.prepare = lambda command, ci: command

    def tearDown(self):
        rust_flake_retry.prepare = self._prepare


class Commands(NoPortProbe):
    def test_verdict_command_inserts_no_fail_fast_before_filter_separator(self):
        command = rust_flake_retry.verdict_command(
            ["--ci", "cargo", "test", "--all-targets", "--all-features", "--"]
        )
        self.assertEqual(
            command,
            [
                "cargo",
                "test",
                "--all-targets",
                "--all-features",
                "--no-fail-fast",
                "--",
            ],
        )

    def test_verdict_command_rejects_other_shapes(self):
        for argv in (
            [],
            ["cargo", "test", "--"],
            ["--ci", "cargo", "build", "--"],
            ["--ci", "cargo", "test", "--all-targets"],
        ):
            with self.assertRaises(SystemExit):
                rust_flake_retry.verdict_command(argv)

    def test_retry_command_appends_exact_names(self):
        command = rust_flake_retry.build_retry_command(
            ["cargo", "test", "--all-targets", "--"], ["a::b", "c::d"]
        )
        self.assertEqual(
            command, ["cargo", "test", "--all-targets", "--", "--exact", "a::b", "c::d"]
        )


class VerdictFlow(NoPortProbe):
    def calls(self, results):
        runs = []

        def runner(command):
            runs.append(command)
            code, output = results[len(runs) - 1]
            return code, output

        return runs, runner

    def test_green_run_never_retries(self):
        runs, runner = self.calls([(0, "")])
        self.assertEqual(
            rust_flake_retry.run_with_retry(
                ["--ci", "cargo", "test", "--all-targets", "--"], runner
            ),
            0,
        )
        self.assertEqual(len(runs), 1)

    def test_lock_window_failure_retries_once_and_emits_banner(self):
        flaky = failing_run(
            {"exec::tests::b": 'Err: "another CLAT process holds this storage root"'}
        )
        runs, runner = self.calls([(101, flaky), (0, "test result: ok. 1 passed")])
        captured = io.StringIO()
        with contextlib.redirect_stdout(captured):
            code = rust_flake_retry.run_with_retry(
                ["--ci", "cargo", "test", "--all-targets", "--"], runner
            )
        self.assertEqual(code, 0)
        self.assertEqual(len(runs), 2)
        self.assertIn("--exact", runs[1])
        self.assertIn("exec::tests::b", runs[1])
        self.assertIn("FLAKY-RETRIED (1): exec::tests::b", captured.getvalue())

    def test_other_failure_stays_red_without_retry(self):
        real = failing_run({"serve::tests::real": "assertion failed"})
        runs, runner = self.calls([(101, real)])
        self.assertEqual(
            rust_flake_retry.run_with_retry(
                ["--ci", "cargo", "test", "--all-targets", "--"], runner
            ),
            101,
        )
        self.assertEqual(len(runs), 1)

    def test_retry_still_red_returns_retry_code(self):
        flaky = failing_run(
            {"exec::tests::b": 'Err: "another CLAT process holds this storage root"'}
        )
        runs, runner = self.calls([(101, flaky), (101, flaky)])
        self.assertEqual(
            rust_flake_retry.run_with_retry(
                ["--ci", "cargo", "test", "--all-targets", "--"], runner
            ),
            101,
        )
        self.assertEqual(len(runs), 2)

    def test_compile_error_or_binary_crash_beside_lock_window_never_retries(self):
        flaky = failing_run(
            {"exec::tests::b": 'Err: "another CLAT process holds this storage root"'}
        )
        for extra in (
            "\nerror: could not compile `clat` (test \"serve_lifecycle\") due to 1 previous error",
            "\nerror: test failed, to rerun pass `--test serve_lifecycle`\n"
            "Caused by:\n  process didn't exit successfully: `target/debug/deps/serve_lifecycle` (signal: 11, SIGSEGV)",
            "\ntest result: FAILED. 0 passed; 2 failed; 0 ignored;",
        ):
            with self.subTest(extra=extra.strip()[:40]):
                runs, runner = self.calls([(101, flaky + extra)])
                code = rust_flake_retry.run_with_retry(
                    ["--ci", "cargo", "test", "--all-targets", "--"], runner
                )
                self.assertEqual(code, 101)
                self.assertEqual(len(runs), 1)


if __name__ == "__main__":
    unittest.main()
