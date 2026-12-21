#!/usr/bin/env bash
# 本地与 CI 共享门禁——逐面镜像 .github/workflows/ci.yml 的 Linux 并行面。
# 纪律（AGENTS.md 工程约束）：ci.yml 步骤变更时同批改本脚本，两处
# diverge 即 bug。目标：本地/盒子全绿 ⇒ CI Linux 并行面全绿。
#
# Windows 腿无法本地复刻；涉平台语义（文件锁 / 进程树 / TCP 时序 /
# 低核满载竞争）的改动加跑 scripts/ci-box.sh（Linux 容器复刻）。
# 残余不可收敛项归档于 docs/research/ci-parity.md。
#
# 面注册表（固定执行顺序）：
#   selection_contract, fmt, clippy, xwin(仅 --full), rustdoc,
#   test, wasm_net, adapter, dsh_web, market_flavor, pwa_web, plg3, gated
#
# 用法：
#   scripts/gates.sh [FILTER ...]         # 默认快速反馈：相关 Rust 测试（非交付门禁）
#   scripts/gates.sh --plan               # 查看本次自动选择，零编译
#   scripts/gates.sh --full               # 全量镜像（含 xwin，不做偶发重试）
#   scripts/gates.sh --ci                 # CI/容器完整 Linux 面（不含 xwin；启用
#                                         #   line-tables-only 与已知锁窗口定向重试）
#   scripts/gates.sh --ci --face A,B      # 按注册顺序只执行给定面子集（远程并行 job
#                                         #   与快速盒共用入口；与 --fast/--precommit/
#                                         #   --rust-only 互斥）
#   scripts/gates.sh --full --face A,B    # 本地逐面复现（严格直跑，不重试）
#   scripts/gates.sh --stress N           # 全量后把 Test + Gated 复跑 N 遍
#                                         #   （网络 / 并发 / 时序敏感改动用）
#   scripts/gates.sh --rust-only          # 跳过 node 五面（无 node 环境时；
#                                         #   注意这不是完整的 CI 镜像）
#   scripts/gates.sh --precommit          # 提交前快面：fmt → 整树 clippy → xwin clippy
#                                         #   → 目录校验（触及 locales/presets 时补跑
#                                         #   预设判官）；不跑测试，分层仍按 TS-1
#
# DSH 互锁与 official-cohort 两条外部 checkout 测试默认跳过，避免兄弟
# 目录 pull 后把未钉靶的本机状态混入 CLAT 门禁。显式 opt-in：
#   DSH_CHECKOUT=/absolute/path/to/deepseek-harness scripts/gates.sh --full
set -euo pipefail
export CLAT_LANG=en
# Cargo default-members are both product crates (clat-core + clat), not the
# optional WASI example plugins. All full/CI commands retain that same scope.
cd "$(dirname "$0")/.."

ALL_FACES=(
    selection_contract
    fmt
    clippy
    xwin
    rustdoc
    test
    wasm_net
    adapter
    dsh_web
    market_flavor
    pwa_web
    plg3
    gated
)

stress=0
rust_only=0
mode=fast
explicit_fast=0
explicit_precommit=0
explicit_full=0
explicit_ci=0
face_spec=""
filters=()
while [ $# -gt 0 ]; do
    case "$1" in
        --full) mode=full; explicit_full=1; shift ;;
        --ci) mode=ci; explicit_ci=1; shift ;;
        --fast) mode=fast; explicit_fast=1; shift ;;
        --precommit) mode=precommit; explicit_precommit=1; shift ;;
        --stress) stress="${2:?--stress needs a repeat count}"; mode=full; explicit_full=1; shift 2 ;;
        --rust-only) rust_only=1; mode=full; shift ;;
        --face)
            if [ $# -lt 2 ] || [ -z "$2" ]; then
                echo "--face requires a comma-separated face list" >&2
                exit 2
            fi
            face_spec="${face_spec:+${face_spec},}$2"
            shift 2
            ;;
        --face=*)
            val="${1#--face=}"
            if [ -z "$val" ]; then
                echo "--face requires a comma-separated face list" >&2
                exit 2
            fi
            face_spec="${face_spec:+${face_spec},}$val"
            shift
            ;;
        --plan) filters+=("--plan"); shift ;;
        --*) echo "unknown flag: $1" >&2; exit 2 ;;
        *) filters+=("$1"); shift ;;
    esac
done

# 互斥与参数合法性检查（在任何外部调用之前尽快失败）。
if [ -n "$face_spec" ]; then
    if [ "$explicit_fast" -eq 1 ] || [ "$explicit_precommit" -eq 1 ] || [ "$rust_only" -eq 1 ]; then
        echo "--face cannot be combined with --fast, --precommit, or --rust-only" >&2
        exit 2
    fi
    if [ "$explicit_ci" -eq 1 ] && [ "$explicit_full" -eq 1 ]; then
        echo "--ci and --full cannot be combined" >&2
        exit 2
    fi
    if [ "$explicit_ci" -eq 0 ] && [ "$explicit_full" -eq 0 ]; then
        mode=full
    fi
fi

is_known_face() {
    local candidate="$1"
    local item
    for item in "${ALL_FACES[@]}"; do
        if [ "$item" = "$candidate" ]; then
            return 0
        fi
    done
    return 1
}

requested_csv=""
if [ -n "$face_spec" ]; then
    # 拒绝尾逗号/首逗号/连续逗号造成的空面名。
    case ",$face_spec," in
        *,,*)
            echo "--face contains an empty face name: $face_spec" >&2
            exit 2
            ;;
    esac
    old_ifs="$IFS"
    IFS=','
    # shellcheck disable=SC2206
    parsed_faces=($face_spec)
    IFS="$old_ifs"
    for face in "${parsed_faces[@]}"; do
        if ! is_known_face "$face"; then
            echo "unknown face: $face (valid: ${ALL_FACES[*]})" >&2
            exit 2
        fi
        if [ "$mode" = ci ] && [ "$face" = xwin ]; then
            echo "--face xwin is only available with --full (local Windows static check)" >&2
            exit 2
        fi
    done
    requested_csv=",$face_spec,"
fi

python3 scripts/check-test-waits.py

if [ "$mode" = fast ]; then
    exec python3 scripts/test-fast.py ${filters[@]+"${filters[@]}"}
fi
if [ "${#filters[@]}" -ne 0 ]; then
    echo "test filters/--plan require --fast" >&2; exit 2
fi
[[ "$stress" =~ ^[0-9]+$ ]] || { echo "--stress must be a non-negative integer" >&2; exit 2; }

if [ "$mode" = ci ]; then
    # CI 判定路径（远程 + 盒子）裁剪测试 profile 调试信息：仅保留行号表，
    # 不影响 panic 文件/行号元数据，大幅缩短大型测试二进制链接时间。
    export CARGO_PROFILE_TEST_DEBUG=line-tables-only
fi

rust_tests() {
    if [ "$mode" = ci ]; then
        python3 scripts/rust_flake_retry.py --ci cargo test "$@" --
    else
        python3 scripts/rust_test_ports.py cargo test "$@" --
    fi
}

step() { printf '\n\033[1m== %s\033[0m\n' "$1"; }

if [ "$mode" = precommit ]; then
    step "Format (cargo fmt --all -- --check)"
    cargo fmt --all -- --check
    step "Clippy (cargo clippy --all-targets --all-features -- -D warnings)"
    cargo clippy --all-targets --all-features -- -D warnings
    step "Windows static face (cargo xwin clippy --target x86_64-pc-windows-msvc --all-targets)"
    if ! cargo xwin --version >/dev/null 2>&1; then
        echo "cargo-xwin 缺席：cargo install cargo-xwin && rustup target add x86_64-pc-windows-msvc" >&2
        exit 1
    fi
    cargo xwin clippy --target x86_64-pc-windows-msvc --all-targets -- -D warnings
    step "Locale catalogs (i18n-check + installers --check)"
    bun scripts/i18n-check.ts
    bun scripts/i18n-installers.ts --check
    if git status --porcelain -- locales src/presets.rs src/presets | grep -q .; then
        step "Preset catalog oracle (every_builtin_preset)"
        cargo test -p clat-core --lib every_builtin_preset -- --quiet
    else
        echo "presets/locales untouched — preset oracle skipped"
    fi
    printf '\n\033[1m提交前面板全绿（不替代测试分层与发布盒）\033[0m\n'
    exit 0
fi

require_npm() {
    command -v npm >/dev/null || {
        echo "npm 不在 PATH：装 node 22，或用 --rust-only（非完整镜像）" >&2
        exit 1
    }
}

# 幂等前置准备：支持独立并行 runner / 快速盒单面执行 dsh_web、plg3、gated，
# 全量顺序执行时因前序面已产出构建结果而零额外开销。
ensure_adapter_built() {
    require_npm
    if [ ! -f sdk/dsh-adapter/dist/src/demo.js ] || [ ! -f sdk/dsh-adapter/dist/src/index.js ]; then
        step "Prepare dsh-adapter build (prerequisite)"
        (cd sdk/dsh-adapter && npm ci && npm run build)
    fi
}

ensure_official_web_installed() {
    ensure_adapter_built
    if [ ! -d sdk/dsh-adapter/examples/official-web/node_modules/@deepseek-ai/dsh-tools ] \
        || [ ! -d sdk/dsh-adapter/examples/official-web/node_modules/@deepseek-ai/dsh-web-fetch-http ]; then
        step "Prepare official-web recipe dependencies (prerequisite)"
        (cd sdk/dsh-adapter/examples/official-web && npm ci --ignore-scripts)
    fi
}

gated_tests() {
    local gated_filters=(--skip visual_snapshot_)
    if [[ -z "${CLAT_ACP_DSH_FIXTURE+x}${CLAT_ACP_DSH_BUN+x}" ]]; then
        echo "Skipping external ACP SDK interoperability fixture (neither input is configured)."
        gated_filters+=(--skip acp_interop_dsh_sdk_fixture)
    fi
    # Native CUA acceptance needs a real desktop and explicitly selected processes.
    if [[ -z "${CLAT_CUA_TEST_PIDS+x}" ]]; then
        gated_filters+=(--skip cua_live_macos_splitter_does_not_abort_tree_read)
    fi
    if [[ -z "${CLAT_CUA_FINDER_PID+x}" ]]; then
        gated_filters+=(--skip cua_live_macos_finder_action_value_is_optional)
    fi
    # These ignored tests drive a real ailiao Hub. Without the fixture they
    # unwrap missing CLAT_TEST_HUB / CLAT_TEST_FINISH and fail the gate.
    if [[ -z "${CLAT_TEST_HUB+x}" || -z "${CLAT_TEST_FINISH+x}" ]]; then
        echo "Skipping ATLink live Hub fixtures (CLAT_TEST_HUB and CLAT_TEST_FINISH are unset)."
        gated_filters+=(
            --skip attachment_live_hub
            --skip away_live_hub
            --skip history_live_hub
            --skip memory_live_hub
            --skip publication_periods_hub
            --skip publication_live_hub
        )
    fi
    cargo test --lib -- --ignored "${gated_filters[@]}"
}

run_face() {
    case "$1" in
        selection_contract)
            step "Test selection contract"
            python3 -m unittest discover -s scripts -p test_test_fast.py -q
            python3 -m unittest discover -s scripts -p test_check_test_waits.py -q
            python3 -m unittest discover -s scripts -p test_rust_test_ports.py -q
            python3 -m unittest discover -s scripts -p test_rust_flake_retry.py -q
            python3 -m unittest discover -s scripts -p test_ci_box_sources.py -q
            python3 -m unittest discover -s scripts -p test_ci_windows.py -q
            python3 -m unittest discover -s scripts/harness2/tests -q
            bun install --cwd desktop --frozen-lockfile --ignore-scripts
            bun desktop/node_modules/typescript/bin/tsc --project desktop/tsconfig.json
            bun scripts/i18n-check.ts
            bun scripts/i18n-installers.ts --check
            bun test ./scripts/i18n-check.test.ts ./scripts/i18n-installers.test.ts ./scripts/ci-plan.test.ts
            bun test ./desktop/scripts --timeout 60000
            ;;
        fmt)
            step "Format (cargo fmt --all -- --check)"
            cargo fmt --all -- --check
            ;;
        clippy)
            step "Clippy (cargo clippy --all-targets --all-features -- -D warnings)"
            cargo clippy --all-targets --all-features -- -D warnings
            ;;
        xwin)
            # Windows 静态面（仅 --full 本地可用，缺件硬失败）。
            step "Windows static face (cargo xwin clippy --target x86_64-pc-windows-msvc --all-targets)"
            if ! cargo xwin --version >/dev/null 2>&1; then
                echo "cargo-xwin 缺席：cargo install cargo-xwin && rustup target add x86_64-pc-windows-msvc" >&2
                exit 1
            fi
            cargo xwin clippy --target x86_64-pc-windows-msvc --all-targets -- -D warnings
            ;;
        rustdoc)
            step "Rustdoc (RUSTDOCFLAGS=-D warnings cargo doc --no-deps --all-features)"
            RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features
            ;;
        test)
            step "Test (cargo test --all-targets --all-features)"
            rust_tests --all-targets --all-features
            ;;
        wasm_net)
            step "Shared WASM network backend invariants"
            cargo test -p clat-wasm-net --lib
            ;;
        adapter)
            require_npm
            step "Adapter build and tests (npm test includes the build)"
            (cd sdk/dsh-adapter && npm ci && npm test)
            ;;
        dsh_web)
            ensure_adapter_built
            step "Pinned official DSH web quartet (no public network fixtures)"
            (cd sdk/dsh-adapter/examples/official-web && npm ci --ignore-scripts && npm test)
            ;;
        market_flavor)
            ensure_official_web_installed
            step "WASM flavor and v2 market release contracts"
            node --test market/scripts/*.test.mjs sdk/dsh-wasm-flavor/*.test.mjs
            ;;
        pwa_web)
            require_npm
            step "PWA next-turn and steering recovery contracts"
            node --test web/tests/*.test.cjs
            ;;
        plg3)
            ensure_official_web_installed
            step "PLG-3 isolated JS component experiment (originals unchanged)"
            (cd sdk/dsh-wasm-spike && npm ci --ignore-scripts && npm test)
            ;;
        gated)
            if [ "$rust_only" -eq 0 ]; then
                ensure_official_web_installed
            fi
            step "Gated tests (cargo test --lib -- --ignored)"
            gated_tests
            ;;
        *)
            echo "internal error: unhandled face $1" >&2
            exit 2
            ;;
    esac
}

# 按注册顺序构造本次要执行的面列表（自动去重并保序）。
selected_faces=()
for face in "${ALL_FACES[@]}"; do
    if [ -n "$requested_csv" ]; then
        case "$requested_csv" in
            *,"$face",*) selected_faces+=("$face") ;;
        esac
    else
        if [ "$mode" = ci ] && [ "$face" = xwin ]; then
            continue
        fi
        if [ "$rust_only" -eq 1 ]; then
            case "$face" in
                adapter|dsh_web|market_flavor|pwa_web|plg3) continue ;;
            esac
        fi
        selected_faces+=("$face")
    fi
done

if [ "$rust_only" -eq 1 ]; then
    echo "--rust-only：跳过 npm 测试——这不是完整的 CI 镜像"
fi

for face in "${selected_faces[@]}"; do
    run_face "$face"
done

face_selected() {
    local target="$1"
    local item
    for item in "${selected_faces[@]}"; do
        if [ "$item" = "$target" ]; then
            return 0
        fi
    done
    return 1
}

i=1
while [ "$i" -le "$stress" ]; do
    if face_selected test; then
        step "Stress $i/$stress — Test (时序敏感复跑)"
        rust_tests --all-targets --all-features
    fi
    if face_selected gated; then
        step "Stress $i/$stress — Gated"
        gated_tests
    fi
    i=$((i + 1))
done

if [ -n "$requested_csv" ]; then
    printf '\n\033[1m指定门禁面通过：%s\033[0m\n' "${selected_faces[*]}"
elif [ "$rust_only" -eq 0 ]; then
    printf '\n\033[1m门禁通过（固定口覆盖及跳过计数见 Test 步骤；有跳过须补验）\033[0m\n'
else
    printf '\n\033[1mRust 门禁全绿（未验证 adapter，不是完整交付）\033[0m\n'
fi
