#!/usr/bin/env bash
# Product workspace membership is shared with native CI through gates --ci.
# Linux CI 盒子——在容器里**完整复刻** ci.yml 的 Linux 面，收敛两层
# 本地复刻不了的环境差异（决议档案 docs/research/ci-parity.md）：
#   1. macOS ↔ Linux 平台语义（flock 文件锁、进程树、TCP 栈行为）
#   2. 低核满载竞争——本地多核低载下 connect 分段竞态那类测试几乎
#      必绿，runner 少核满载下必现概率大增（2026-09-07 两轮 CI 红）
#
# 两种用法：
#   - 定案盒（默认，发版/合入前最终 Linux 判定）：
#       scripts/ci-box.sh
#     默认 --cpus=2 全量运行 scripts/gates.sh --ci，模拟低核满载竞争。
#   - 快速盒（本地迭代与逐面复现远程红面）：
#       scripts/ci-box.sh --cpus "$(sysctl -n hw.ncpu 2>/dev/null || nproc)" --faces test,wasm_net
#     放开本机全部 CPU 并透传 --faces A,B 到容器内 scripts/gates.sh --ci --face A,B。
#
# 形态：
#   - scripts/ci-box/Dockerfile：官方 rust:<rust-toolchain.toml 钉版>-
#     bookworm + python3 + node 22 + Bun 1.3.14 + 非 root 用户 ci（root 会绕过 chmod
#     只读目录制造假红；GitHub runner 是非特权用户——2026-09-07 首跑
#     实证后定形）
#   - 仓库只读挂载，源码拷进容器可写层跑（不污染工作区）；cargo
#     registry / npm cache / target 缓存在 named volume（二次起跑快）
#   - Windows 腿仍无法本地复刻（历史用 cargo xwin check 另行）
set -euo pipefail
cd "$(dirname "$0")/.."

cpus=2
faces=""
while [ $# -gt 0 ]; do
    case "$1" in
        --cpus) cpus="${2:?--cpus needs a count}"; shift 2 ;;
        --faces|--face)
            if [ $# -lt 2 ] || [ -z "$2" ]; then
                echo "--faces requires a comma-separated face list" >&2
                exit 2
            fi
            faces="${faces:+${faces},}$2"
            shift 2
            ;;
        --faces=*|--face=*)
            val="${1#*=}"
            if [ -z "$val" ]; then
                echo "--faces requires a comma-separated face list" >&2
                exit 2
            fi
            faces="${faces:+${faces},}$val"
            shift
            ;;
        *) echo "unknown flag: $1" >&2; exit 2 ;;
    esac
done

toolchain=$(sed -n 's/^channel = "\(.*\)"$/\1/p' rust-toolchain.toml)
[ -n "$toolchain" ] || { echo "cannot read channel from rust-toolchain.toml" >&2; exit 1; }

image=clat-ci-box:${toolchain}
# ATLINK_SRC 可覆盖 atlink 检出（默认同级 ../atlink）。远程 CI 按
# atlink.rev 钉靶 checkout；同级检出被在途工作占用（越钉/未提交）时，
# 用钉靶 worktree 覆盖可让盒与远程同源，避免把半成品灌进判定。
atlink_src="${ATLINK_SRC:-$PWD/../atlink}"
if [ ! -f "$atlink_src/crates/atlink-client/Cargo.toml" ]; then
    echo "clat-core 依赖同级 atlink 检出：$atlink_src" >&2
    exit 1
fi
face_label="${faces:-all (ci default)}"
# 链接期内存护栏（ci.yml 桌面腿 CARGO_BUILD_JOBS 同款先例）：每个巨型
# 测试二进制 rustc/ld 峰值约 2–3GB；--cpus>2 时 cargo 默认按核数并发
# 构建，多个链同时进行会打爆本地 Docker VM 内存上限（7.75GB，SIGKILL
# ld，2026-12-22 release-box-r3 实证）。构建并发钳到 2，测试执行并发
# 仍随 --cpus。环境变量 CARGO_BUILD_JOBS 可显式覆盖。
build_jobs="${CARGO_BUILD_JOBS:-2}"
echo "== Linux CI 盒子：${image}（rust:${toolchain}-bookworm 基座），--cpus=${cpus}，build-jobs=${build_jobs}，faces=${face_label}"
docker build -q -f scripts/ci-box/Dockerfile --build-arg CHANNEL="$toolchain" -t "$image" scripts/ci-box >/dev/null

python3 scripts/ci-box/source-files.py | docker run --rm -i --cpus "$cpus" \
    -v "$PWD":/src:ro \
    -v "$atlink_src":/atlink:ro \
    -v clat-ci-box-cargo:/cargo-cache \
    -v clat-ci-box-npm:/npm-cache \
    -v clat-ci-box-target:/target \
    -e CARGO_HOME=/cargo-cache \
    -e CARGO_BUILD_JOBS="$build_jobs" \
    -e CLAT_LANG=en \
    -e CARGO_TERM_COLOR=always \
    -e npm_config_cache=/npm-cache \
    -e CI_BOX_FACES="$faces" \
    -w /work \
    "$image" \
    bash -c '
        set -euo pipefail
        # NUL 文件清单来自宿主 Git：包含当前未忽略的新文件，排除历史
        # ignored 快照/构建产物；tracked deletion 不复活，名字不按行拆。
        (cd /src && tar --null --no-recursion -T - -cf -) | tar -xf -
        export CARGO_TARGET_DIR=/target
        # 锁一致性探针（2026-12-25 v2.5.9 五腿秒红教训）：gates 的 cargo
        # 命令不带 --locked，Cargo.lock 与 atlink 钉靶失配时会被容器内
        # 静默改写而照样绿；release 的 --locked 命令则当场拒。盒按钉靶
        # 挂载 atlink，这里先对账，失配即红并指向 scripts/atlink.sh。
        if ! cargo metadata --locked --format-version 1 >/dev/null 2>/tmp/lock-probe.err; then
            echo "锁一致性探针失败：Cargo.lock 与钉靶 atlink 失配（release --locked 同款错误）：" >&2
            cat /tmp/lock-probe.err >&2
            echo "处置：atlink 批已完成则 scripts/atlink.sh adopt；未完成则 scripts/atlink.sh realign 后重生成 lock。" >&2
            exit 1
        fi
        if [ -n "${CI_BOX_FACES:-}" ]; then
            scripts/gates.sh --ci --face "$CI_BOX_FACES"
        else
            scripts/gates.sh --ci
        fi
    '
