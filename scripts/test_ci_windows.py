"""CI 拓扑、Windows 并行腿、Linux 分面注册表与 gates.sh 同步契约测试。"""
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parent.parent


def read_text(rel_path):
    return (ROOT / rel_path).read_text().replace("\r\n", "\n")


def job_section(workflow, job_name):
    """提取 ci.yml 中指定顶层 job 块文本。"""
    marker = f"\n  {job_name}:\n"
    self_part = workflow.split(marker, 1)[1]
    match = re.search(r"\n  [a-z][a-z0-9_-]*:\n", self_part)
    return self_part[: match.start()] if match else self_part


class WindowsGateTests(unittest.TestCase):
    def test_windows_splits_clippy_and_test_with_single_command_test_steps(self):
        workflow = read_text(".github/workflows/ci.yml")
        clippy_job = job_section(workflow, "windows-clippy")
        test_job = job_section(workflow, "windows-test")

        # 两腿均受 plan 门控并检出同级 atlink。
        for section, flag in (
            (clippy_job, "windows_clippy"),
            (test_job, "windows_test"),
        ):
            self.assertIn("needs: desktop-plan", section)
            self.assertIn(f"needs.desktop-plan.outputs.{flag} == 'true'", section)
            self.assertIn("bash scripts/checkout-atlink.sh", section)

        self.assertIn("install.ps1", clippy_job)
        self.assertIn(
            "run: cargo clippy --all-targets --all-features -- -D warnings", clippy_job
        )

        # Windows 测试腿启用 line-tables-only，且两条测试命令必须是独立单命令步，
        # 避免后续成功掩盖前序失败。
        self.assertIn("CARGO_PROFILE_TEST_DEBUG: line-tables-only", test_job)
        test_runs = re.findall(r"^        run: ([^\n]+)$", test_job, re.M)
        cargo_steps = [
            cmd for cmd in test_runs if "cargo test" in cmd
        ]
        self.assertEqual(
            cargo_steps,
            [
                "python scripts/rust_flake_retry.py --ci cargo test --all-targets --all-features '--'",
                "cargo test -p clat-wasm-net --lib",
            ],
        )
        blocks = re.findall(r"^        run: \|\n((?:          [^\n]*\n)*)", test_job, re.M)
        for block in blocks:
            self.assertNotIn("cargo test", block)


class LinuxSplitAndParityTests(unittest.TestCase):
    def test_linux_jobs_parallelize_all_ci_faces_with_plan_gating_and_safety_valve(self):
        workflow = read_text(".github/workflows/ci.yml")

        # 安全阀：每周定时全量兜底，且不被普通 push 并发取消。
        self.assertIn("\n  schedule:\n", workflow)
        self.assertIn("github.event_name != 'schedule'", workflow)

        # plan job 保留 desktop-plan 键名并串接 ci-plan.ts。
        plan_job = job_section(workflow, "desktop-plan")
        self.assertIn("bun desktop/scripts/check-plan.ts", plan_job)
        self.assertIn("bun scripts/ci-plan.ts", plan_job)

        # 4 个 Linux 并行 job 均受 plan 门控、有明确超时且通过共享 gates.sh --ci --face 执行。
        linux_jobs = ("linux-lint", "linux-test", "linux-gated", "linux-web")
        for name in linux_jobs:
            section = job_section(workflow, name)
            self.assertIn("needs: desktop-plan", section)
            self.assertIn("bash scripts/checkout-atlink.sh", section)
            self.assertIn("scripts/gates.sh --ci --face", section)
            minutes = int(re.search(r"timeout-minutes: (\d+)", section).group(1))
            self.assertGreaterEqual(minutes, 15)
            self.assertLessEqual(minutes, 30)

        # 只有 linux-lint 跑 rustdoc，因此保留 target/doc 缓存前清理；测试腿设 line-tables-only。
        self.assertIn("rm -rf -- target/doc", job_section(workflow, "linux-lint"))
        for name in ("linux-test", "linux-gated", "linux-web"):
            self.assertIn("CARGO_PROFILE_TEST_DEBUG: line-tables-only", job_section(workflow, name))

        # performance 腿依然保持独立锚点与 atlink 检出。
        performance = job_section(workflow, "plugin-performance")
        self.assertIn("bash scripts/checkout-atlink.sh", performance)

    def test_gates_face_registry_matches_ci_plan_exactly(self):
        gates = read_text("scripts/gates.sh")
        ci_plan = read_text("scripts/ci-plan.ts")

        gates_block = re.search(r"ALL_FACES=\(([^)]+)\)", gates, re.S).group(1)
        gates_faces = gates_block.split()
        expected_all = [
            "selection_contract",
            "fmt",
            "clippy",
            "xwin",
            "rustdoc",
            "test",
            "wasm_net",
            "adapter",
            "dsh_web",
            "market_flavor",
            "pwa_web",
            "plg3",
            "gated",
        ]
        self.assertEqual(gates_faces, expected_all)

        # ci-plan.ts 定义的 4 组面并集必须与 gates.sh --ci 默认面集合严格相等（除 xwin）。
        plan_faces = []
        for const_name in ("LINT_FACES", "TEST_FACES", "WEB_FACES", "GATED_FACES"):
            match = re.search(
                rf"export const {const_name} = \[([^\]]+)\]", ci_plan
            )
            self.assertIsNotNone(match, f"missing {const_name} in scripts/ci-plan.ts")
            plan_faces.extend(re.findall(r"'([^']+)'", match.group(1)))
        ci_default_faces = [face for face in gates_faces if face != "xwin"]
        self.assertEqual(plan_faces, ci_default_faces)

        # 本地 --full 绝不得调用重试脚本，只有 --ci 调用 rust_flake_retry.py。
        self.assertIn("python3 scripts/rust_flake_retry.py --ci cargo test", gates)
        self.assertIn("python3 scripts/rust_test_ports.py cargo test", gates)
        self.assertIn("export CARGO_PROFILE_TEST_DEBUG=line-tables-only", gates)


class GatesFaceCliTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        (self.root / "scripts").mkdir()
        shutil.copyfile(ROOT / "scripts/gates.sh", self.root / "scripts/gates.sh")
        (self.root / "scripts/check-test-waits.py").write_text("import sys; sys.exit(0)\n")

    def run_gates(self, *args):
        return subprocess.run(
            ["/bin/bash", "scripts/gates.sh", *args],
            cwd=self.root,
            capture_output=True,
            text=True,
            timeout=10,
        )

    def test_face_conflicts_and_invalid_values_exit_with_code_2(self):
        bad_cases = [
            ("--fast", "--face", "fmt"),
            ("--face", "fmt", "--fast"),
            ("--precommit", "--face", "fmt"),
            ("--rust-only", "--face", "fmt"),
            ("--ci", "--face", "xwin"),
            ("--face", ""),
            ("--face", "fmt,"),
            ("--face", ",fmt"),
            ("--face", "fmt,,clippy"),
            ("--face", "nonexistent_face"),
        ]
        for args in bad_cases:
            with self.subTest(args=args):
                res = self.run_gates(*args)
                self.assertEqual(res.returncode, 2, res.stderr)

    def test_face_runs_in_registered_order_and_isolates_ci_retry_and_debug_profile(self):
        # 构造隔离 PATH 下的 cargo stub 与轻量 python 入口桩，验证真实调度顺序与模式分流。
        bin_dir = self.root / "bin"
        bin_dir.mkdir()
        cargo_stub = bin_dir / "cargo"
        cargo_stub.write_text(
            "#!/bin/sh\n"
            'echo "CARGO:$* DEBUG=${CARGO_PROFILE_TEST_DEBUG:-unset}"\n'
        )
        cargo_stub.chmod(0o755)
        (self.root / "scripts/rust_test_ports.py").write_text(
            'import os, sys; print("PORTS:" + " ".join(sys.argv[1:]) + " DEBUG=" + os.environ.get("CARGO_PROFILE_TEST_DEBUG", "unset"))\n'
        )
        (self.root / "scripts/rust_flake_retry.py").write_text(
            'import os, sys; print("RETRY:" + " ".join(sys.argv[1:]) + " DEBUG=" + os.environ.get("CARGO_PROFILE_TEST_DEBUG", "unset"))\n'
        )
        env = {"PATH": f"{bin_dir}:/usr/bin:/bin", "HOME": str(self.root)}

        # 1. 乱序传入 --face clippy,fmt，必须按注册顺序先 fmt 后 clippy。
        order_res = subprocess.run(
            ["/bin/bash", "scripts/gates.sh", "--full", "--face", "clippy,fmt"],
            cwd=self.root,
            env=env,
            capture_output=True,
            text=True,
            timeout=10,
        )
        self.assertEqual(order_res.returncode, 0, order_res.stderr)
        fmt_pos = order_res.stdout.index("CARGO:fmt --all -- --check")
        clippy_pos = order_res.stdout.index("CARGO:clippy --all-targets --all-features -- -D warnings")
        self.assertLess(fmt_pos, clippy_pos, "faces must execute in registered order")

        # 2. 本地 --full --face test 走 rust_test_ports.py（不重试），不强设 line-tables-only。
        full_res = subprocess.run(
            ["/bin/bash", "scripts/gates.sh", "--full", "--face", "test"],
            cwd=self.root,
            env=env,
            capture_output=True,
            text=True,
            timeout=10,
        )
        self.assertEqual(full_res.returncode, 0, full_res.stderr)
        self.assertIn("PORTS:cargo test --all-targets --all-features -- DEBUG=unset", full_res.stdout)
        self.assertNotIn("RETRY:", full_res.stdout)

        # 3. CI 判定路径 --ci --face test 走 rust_flake_retry.py --ci 且设置 line-tables-only。
        ci_res = subprocess.run(
            ["/bin/bash", "scripts/gates.sh", "--ci", "--face", "test"],
            cwd=self.root,
            env=env,
            capture_output=True,
            text=True,
            timeout=10,
        )
        self.assertEqual(ci_res.returncode, 0, ci_res.stderr)
        self.assertIn(
            "RETRY:--ci cargo test --all-targets --all-features -- DEBUG=line-tables-only",
            ci_res.stdout,
        )
        self.assertNotIn("PORTS:", ci_res.stdout)


if __name__ == "__main__":
    unittest.main()
