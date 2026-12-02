#!/usr/bin/env bash
#
# 一键构建并安装两份示范插件（本地文档库 + 联动助手）到 <config_root>/plugins/。
#
# 用法：
#   ./scripts/build-example-plugins.sh                     # release 构建 + 安装到默认配置目录
#   ./scripts/build-example-plugins.sh --debug             # debug 构建（编译更快、产物更大）
#   ./scripts/build-example-plugins.sh --config-dir DIR    # 装到指定配置根目录
#   ./scripts/build-example-plugins.sh --build-only        # 只构建，不安装
#
# 配置根目录的解析优先级（与宿主 `ConfigStore::for_platform` 保持一致）：
#   1. --config-dir DIR
#   2. 环境变量 MELODY_CONFIG_DIR
#   3. macOS: ~/Library/Application Support/melody-alpha
#      Windows: %APPDATA%\Melody\melody-alpha\config
#      Linux:   ~/.config/melody-alpha
#
# 产物布局（每个插件一个包目录，宿主扫描 <config_root>/plugins/*/plugin.toml）：
#   <config_root>/plugins/<plugin-id>/plugin.toml
#   <config_root>/plugins/<plugin-id>/plugin.wasm
#
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
MANIFEST="${REPO_ROOT}/plugins/Cargo.toml"
WASM_TARGET="wasm32-unknown-unknown"

PROFILE="release"
INSTALL=1
CONFIG_DIR=""

for arg in "$@"; do
    case "${arg}" in
        --debug)
            PROFILE="debug"
            ;;
        --release)
            PROFILE="release"
            ;;
        --build-only)
            INSTALL=0
            ;;
        --config-dir)
            CONFIG_DIR="__NEXT__"
            ;;
        -h|--help)
            sed -n '2,30p' "${BASH_SOURCE[0]}"
            exit 0
            ;;
        *)
            if [ "${CONFIG_DIR}" = "__NEXT__" ]; then
                CONFIG_DIR="${arg}"
            else
                echo "未知参数：${arg}（--help 查看用法）" >&2
                exit 2
            fi
            ;;
    esac
done

if [ "${CONFIG_DIR}" = "__NEXT__" ]; then
    echo "--config-dir 需要一个目录参数" >&2
    exit 2
fi

if [ -z "${CONFIG_DIR}" ]; then
    if [ -n "${MELODY_CONFIG_DIR:-}" ]; then
        CONFIG_DIR="${MELODY_CONFIG_DIR}"
    elif [ "$(uname -s)" = "Darwin" ]; then
        CONFIG_DIR="${HOME}/Library/Application Support/melody-alpha"
    elif [ "$(uname -s)" = "MINGW64_NT-10.0" ] || [ "$(uname -s)" = "MSYS_NT-10.0" ] || [ "${OS:-}" = "Windows_NT" ]; then
        CONFIG_DIR="${APPDATA:-${HOME}/AppData/Roaming}/Melody/melody-alpha/config"
    else
        CONFIG_DIR="${XDG_CONFIG_HOME:-${HOME}/.config}/melody-alpha"
    fi
fi

echo "==> 仓库：${REPO_ROOT}"
echo "==> 配置目录：${CONFIG_DIR}"
echo "==> 构建 profile：${PROFILE}"

# ---------------------------------------------------------------------------
# 1. 确保 wasm32 目标已安装
# ---------------------------------------------------------------------------
if ! rustup target list --installed 2>/dev/null | grep -qx "${WASM_TARGET}"; then
    echo "==> 安装 Rust 目标 ${WASM_TARGET}"
    rustup target add "${WASM_TARGET}"
fi

# ---------------------------------------------------------------------------
# 2. 构建插件工作区（与宿主工作区完全分离，见 plugins/Cargo.toml）
# ---------------------------------------------------------------------------
# 显式固定 CARGO_TARGET_DIR：避免用户/CI 预设的全局 target 目录与本脚本的产物
# 混在一起（也避免与外层 cargo 抢同一把锁）。
export CARGO_TARGET_DIR="${REPO_ROOT}/plugins/target"

if [ "${PROFILE}" = "debug" ]; then
    cargo build --manifest-path "${MANIFEST}" --target "${WASM_TARGET}"
else
    cargo build --manifest-path "${MANIFEST}" --release --target "${WASM_TARGET}"
fi

OUT_DIR="${CARGO_TARGET_DIR}/${WASM_TARGET}/${PROFILE}"

# ---------------------------------------------------------------------------
# 3. 安装到 <config_root>/plugins/<plugin-id>/
# ---------------------------------------------------------------------------
# 源目录 → 构建产物名。plugin.toml 里的 id 决定安装目录名（宿主要求两者一致），
# 这里直接从清单里读，避免脚本和清单各写一份 id。
install_plugin() {
    local source_dir="$1"
    local wasm_file="$2"
    local toml_path="${REPO_ROOT}/plugins/${source_dir}/plugin.toml"
    local wasm_path="${OUT_DIR}/${wasm_file}"

    if [ ! -f "${toml_path}" ]; then
        echo "缺少插件清单：${toml_path}" >&2
        return 1
    fi
    if [ ! -f "${wasm_path}" ]; then
        echo "缺少插件产物：${wasm_path}（先跑一次构建）" >&2
        return 1
    fi

    local plugin_id
    plugin_id="$(sed -n 's/^id[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' "${toml_path}" | head -n1)"
    if [ -z "${plugin_id}" ]; then
        echo "无法从 ${toml_path} 解析 plugin id" >&2
        return 1
    fi

    local target_dir="${CONFIG_DIR}/plugins/${plugin_id}"
    mkdir -p "${target_dir}"
    cp "${toml_path}" "${target_dir}/plugin.toml"
    cp "${wasm_path}" "${target_dir}/plugin.wasm"

    local bytes
    bytes="$(wc -c < "${target_dir}/plugin.wasm" | tr -d ' ')"
    echo "==> 已安装 ${plugin_id} → ${target_dir}（plugin.wasm ${bytes} bytes）"
}

if [ "${INSTALL}" -eq 1 ]; then
    install_plugin "example-notes" "example_notes.wasm"
    install_plugin "example-assistant" "example_assistant.wasm"
    echo
    echo "完成。打开 Melody Alpha →「设置 → 插件」启用两个插件；"
    echo "首次使用「本地文档库」时，请在插件设置里选择一个文档目录（它就是 fs 授权根）。"
else
    echo "==> 仅构建（--build-only），产物目录：${OUT_DIR}"
fi
