#!/usr/bin/env bash
#
# 采集 macOS `.app` 的体积与空闲常驻内存基线（Release 构建验收用）：
#   1. 打印 bundle 体积（KB / MB）与可执行文件精确字节数
#   2. `open -n` 启动应用，等 `SETTLE_SECONDS` 让内存进入稳态
#   3. 采样 5 次 RSS（间隔 4s）取中位数，并读取 Activity Monitor 口径的
#      `phys_footprint` / 峰值 / 线程数 / 空闲 CPU
#
# 为什么同时看 RSS 和 phys_footprint：
#   - RSS 包含被 Metal / WindowServer 共享、可回收的脏页，跨次运行抖动可达 ±30MB；
#   - phys_footprint 是「内存」面板口径，更稳定，适合做版本间对比。
#
# 用法：
#   ./scripts/measure-macos-app.sh                          # 默认 target/bundle/Melody Alpha.app
#   ./scripts/measure-macos-app.sh "path/to/App.app"        # 指定 bundle
#   ./scripts/measure-macos-app.sh --settle 30 ...          # 延长稳态等待
#
set -euo pipefail

SETTLE_SECONDS=15
DEFAULT_APP="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/target/bundle/Melody Alpha.app"
APP_PATH="${DEFAULT_APP}"

while [[ $# -gt 0 ]]; do
    case "$1" in
        --settle)
            SETTLE_SECONDS="${2:?--settle 需要秒数}"
            shift 2
            ;;
        -h | --help)
            sed -n '2,20p' "$0"
            exit 0
            ;;
        *)
            APP_PATH="$1"
            shift
            ;;
    esac
done

if [[ "$(uname -s)" != "Darwin" ]]; then
    echo "错误：该脚本只能在 macOS 上运行。" >&2
    exit 1
fi
if [[ ! -d "${APP_PATH}" ]]; then
    echo "错误：找不到 bundle ${APP_PATH}（先运行 ./scripts/bundle-macos.sh）" >&2
    exit 1
fi

APP_PATH="$(cd "$(dirname "${APP_PATH}")" && pwd)/$(basename "${APP_PATH}")"
EXEC_PATH="${APP_PATH}/Contents/MacOS/melody-app"
EXEC_PATTERN="${EXEC_PATH}"

kill_app() {
    pkill -9 -f "${EXEC_PATTERN}" 2>/dev/null || true
    for _ in $(seq 1 25); do
        pgrep -f "${EXEC_PATTERN}" >/dev/null 2>&1 || return 0
        sleep 0.2
    done
    echo "警告：旧进程未完全退出，测量结果可能偏低。" >&2
}

kill_app
sleep 1

BUNDLE_KB="$(du -sk "${APP_PATH}" | cut -f1)"
BINARY_BYTES="$(stat -f%z "${EXEC_PATH}")"
echo "==> 体积"
echo "    bundle: $(awk -v kb="${BUNDLE_KB}" 'BEGIN {printf "%.1f MB (%d KB)", kb/1024, kb}')"
echo "    executable: ${BINARY_BYTES} bytes ($(awk -v b="${BINARY_BYTES}" 'BEGIN {printf "%.1f MB", b/1048576}'))"

echo "==> 启动并等待 ${SETTLE_SECONDS}s 进入稳态"
open -n "${APP_PATH}"
sleep "${SETTLE_SECONDS}"
PID="$(pgrep -f "${EXEC_PATTERN}" | sort -n | tail -1)"
if [[ -z "${PID}" ]]; then
    echo "错误：应用未启动（${APP_PATH}）" >&2
    exit 1
fi

RSS_SAMPLES=()
for _ in 1 2 3 4 5; do
    RSS_SAMPLES+=("$(ps -o rss= -p "${PID}" | tr -d ' ')")
    sleep 4
done

FOOTPRINT_LINE="$(footprint "${PID}" 2>/dev/null | awk '/phys_footprint:/ {print $2" "$3; exit}' || true)"
PEAK_LINE="$(footprint "${PID}" 2>/dev/null | awk '/phys_footprint_peak:/ {print $2" "$3; exit}' || true)"
THREADS="$(ps -M -p "${PID}" 2>/dev/null | tail -n +2 | wc -l | tr -d ' ')"
IDLE_CPU="$(top -l 2 -s 3 -stats cpu -pid "${PID}" 2>/dev/null | tail -1 | tr -d ' ' || true)"

echo "==> 空闲常驻内存（pid=${PID}，RSS 5 次采样）"
echo "    rss_samples_KB: ${RSS_SAMPLES[*]}"
printf '%s\n' "${RSS_SAMPLES[@]}" | sort -n | awk '{a[NR]=$1} END {printf "    rss_median: %.1f MB\n", a[int((NR+1)/2)]/1024}'
echo "    phys_footprint: ${FOOTPRINT_LINE:-n/a}"
echo "    phys_footprint_peak: ${PEAK_LINE:-n/a}"
echo "    threads: ${THREADS:-n/a}"
echo "    idle_cpu: ${IDLE_CPU:-n/a}"

kill_app
echo "==> 已退出被测应用"
