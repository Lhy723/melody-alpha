#!/usr/bin/env bash
#
# 一键产出可真机测试的 Melody Alpha.app：
#   1. cargo build（默认 release，可用 --debug 快速调试）
#   2. 组装 Contents/{MacOS,Resources} 目录结构
#   3. 生成规范 Info.plist（含 CFBundleIdentifier 与 SUFeedURL 占位键）
#   4. 生成 AppIcon.icns 并附带 Mock Appcast
#   5. codesign --force --deep --sign - 完成本地 ad-hoc 签名
#      （UNUserNotificationCenter 要求应用至少完成 ad-hoc 签名）
#
# 用法：
#   ./scripts/bundle-macos.sh              # release 构建
#   ./scripts/bundle-macos.sh --debug      # debug 构建（编译更快，体积更大）
#   ./scripts/bundle-macos.sh --skip-build # 复用已有构建产物
#   ./scripts/bundle-macos.sh --velopack   # 启用 Velopack 生产更新后端（发版使用）
#
set -euo pipefail

APP_NAME="Melody Alpha"
BUNDLE_ID="dev.melody.alpha"
EXECUTABLE_NAME="melody-app"
BRIDGE_EXECUTABLE_NAME="melody-mcp-bridge"
BUNDLE_VERSION="1"
MIN_MACOS_VERSION="13.0"
# 更新服务元数据：Velopack 后端直接读 GitHub Releases；此处保留 Sparkle 兼容占位键。
SU_FEED_URL="https://github.com/Lhy723/melody-alpha/releases/latest"
SU_PUBLIC_ED_KEY="REPLACE_WITH_EDDSA_PUBLIC_KEY"

PROFILE="release"
SKIP_BUILD=0
USE_VELOPACK=0

for arg in "$@"; do
    case "${arg}" in
        --debug)
            PROFILE="debug"
            ;;
        --release)
            PROFILE="release"
            ;;
        --skip-build)
            SKIP_BUILD=1
            ;;
        --velopack)
            USE_VELOPACK=1
            ;;
        -h | --help)
            sed -n '2,17p' "$0"
            exit 0
            ;;
        *)
            echo "未知参数：${arg}（可用：--debug / --release / --skip-build / --velopack）" >&2
            exit 2
            ;;
    esac
done

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
TARGET_DIR="${ROOT_DIR}/target"
BUNDLE_DIR="${TARGET_DIR}/bundle"
APP_DIR="${BUNDLE_DIR}/${APP_NAME}.app"
CONTENTS_DIR="${APP_DIR}/Contents"
MACOS_DIR="${CONTENTS_DIR}/MacOS"
RESOURCES_DIR="${CONTENTS_DIR}/Resources"

if [[ "$(uname -s)" != "Darwin" ]]; then
    echo "错误：bundle-macos.sh 只能在 macOS 上运行。" >&2
    exit 1
fi

SHORT_VERSION="$(sed -n 's/^version = "\(.*\)"$/\1/p' "${ROOT_DIR}/Cargo.toml" | head -n 1)"
if [[ -z "${SHORT_VERSION}" ]]; then
    SHORT_VERSION="0.0.0"
fi

if [[ "${SKIP_BUILD}" -eq 0 ]]; then
    BUILD_FEATURES=()
    if [[ "${USE_VELOPACK}" -eq 1 ]]; then
        BUILD_FEATURES=(--features melody-app/updater-velopack)
        echo "==> 构建 melody-app 与 melody-mcp-bridge（${PROFILE}，启用 Velopack）"
    else
        echo "==> 构建 melody-app 与 melody-mcp-bridge（${PROFILE}）"
    fi
    if [[ "${PROFILE}" == "release" ]]; then
        cargo build --release -p melody-app -p melody-mcp-bridge "${BUILD_FEATURES[@]}"
    else
        cargo build -p melody-app -p melody-mcp-bridge "${BUILD_FEATURES[@]}"
    fi
fi

BIN_PATH="${TARGET_DIR}/${PROFILE}/${EXECUTABLE_NAME}"
BRIDGE_BIN_PATH="${TARGET_DIR}/${PROFILE}/${BRIDGE_EXECUTABLE_NAME}"
if [[ ! -x "${BIN_PATH}" ]]; then
    echo "错误：找不到可执行文件 ${BIN_PATH}（先去掉 --skip-build 重新构建）" >&2
    exit 1
fi
if [[ ! -x "${BRIDGE_BIN_PATH}" ]]; then
    echo "错误：找不到 MCP 桥可执行文件 ${BRIDGE_BIN_PATH}（先去掉 --skip-build 重新构建）" >&2
    exit 1
fi

echo "==> 组装 ${APP_NAME}.app"
rm -rf "${APP_DIR}"
mkdir -p "${MACOS_DIR}" "${RESOURCES_DIR}"
cp "${BIN_PATH}" "${MACOS_DIR}/${EXECUTABLE_NAME}"
cp "${BRIDGE_BIN_PATH}" "${MACOS_DIR}/${BRIDGE_EXECUTABLE_NAME}"
chmod +x "${MACOS_DIR}/${EXECUTABLE_NAME}" "${MACOS_DIR}/${BRIDGE_EXECUTABLE_NAME}"

# Mock 更新 Feed：packaged .app 里也能通过「关于 → 检查更新」演示完整状态机。
if [[ -f "${ROOT_DIR}/assets/mock-appcast.json" ]]; then
    cp "${ROOT_DIR}/assets/mock-appcast.json" "${RESOURCES_DIR}/mock-appcast.json"
fi

echo "==> 生成 Info.plist"
cat >"${CONTENTS_DIR}/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>zh_CN</string>
    <key>CFBundleExecutable</key>
    <string>${EXECUTABLE_NAME}</string>
    <key>CFBundleIdentifier</key>
    <string>${BUNDLE_ID}</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>${APP_NAME}</string>
    <key>CFBundleDisplayName</key>
    <string>${APP_NAME}</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>${SHORT_VERSION}</string>
    <key>CFBundleVersion</key>
    <string>${BUNDLE_VERSION}</string>
    <key>CFBundleIconFile</key>
    <string>AppIcon</string>
    <key>LSMinimumSystemVersion</key>
    <string>${MIN_MACOS_VERSION}</string>
    <key>LSApplicationCategoryType</key>
    <string>public.app-category.productivity</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSPrincipalClass</key>
    <string>NSApplication</string>
    <key>NSSupportsAutomaticGraphicsSwitching</key>
    <true/>
    <key>NSHumanReadableCopyright</key>
    <string>Copyright © 2026 Melody Alpha. MIT License.</string>
    <key>SUFeedURL</key>
    <string>${SU_FEED_URL}</string>
    <key>SUPublicEDKey</key>
    <string>${SU_PUBLIC_ED_KEY}</string>
    <key>SUEnableAutomaticChecks</key>
    <true/>
</dict>
</plist>
PLIST

# 应用图标：assets/icons/app-icon.png → AppIcon.icns
ICON_SOURCE="${ROOT_DIR}/assets/icons/app-icon.png"
if [[ -f "${ICON_SOURCE}" ]]; then
    echo "==> 生成 AppIcon.icns"
    ICONSET_DIR="$(mktemp -d)/AppIcon.iconset"
    mkdir -p "${ICONSET_DIR}"
    for size in 16 32 128 256 512; do
        double=$((size * 2))
        sips -z "${size}" "${size}" "${ICON_SOURCE}" --out "${ICONSET_DIR}/icon_${size}x${size}.png" >/dev/null
        sips -z "${double}" "${double}" "${ICON_SOURCE}" --out "${ICONSET_DIR}/icon_${size}x${size}@2x.png" >/dev/null
    done
    if iconutil -c icns "${ICONSET_DIR}" -o "${RESOURCES_DIR}/AppIcon.icns" >/dev/null; then
        echo "    AppIcon.icns 已生成"
    else
        echo "    警告：iconutil 生成 .icns 失败，继续使用默认图标" >&2
    fi
    rm -rf "$(dirname "${ICONSET_DIR}")"
fi

echo "==> ad-hoc 签名（先签 MCP 桥，再签整个 .app）"
codesign --force --sign - "${MACOS_DIR}/${BRIDGE_EXECUTABLE_NAME}"
codesign --force --deep --sign - "${APP_DIR}"
codesign --verify --strict --verbose=2 "${MACOS_DIR}/${BRIDGE_EXECUTABLE_NAME}"
codesign --verify --deep --strict --verbose=2 "${APP_DIR}"

echo "==> 校验 Info.plist 关键键值"
PLIST_BUDDY="/usr/libexec/PlistBuddy"
for key in CFBundleIdentifier CFBundleName CFBundleShortVersionString SUFeedURL; do
    value="$("${PLIST_BUDDY}" -c "Print :${key}" "${CONTENTS_DIR}/Info.plist")"
    echo "    ${key} = ${value}"
done

APP_SIZE="$(du -sh "${APP_DIR}" | cut -f1)"
APP_SIZE_KB="$(du -sk "${APP_DIR}" | cut -f1)"
APP_BIN_BYTES="$(stat -f%z "${MACOS_DIR}/${EXECUTABLE_NAME}")"
BRIDGE_BIN_BYTES="$(stat -f%z "${MACOS_DIR}/${BRIDGE_EXECUTABLE_NAME}")"
echo
echo "✅ 打包完成：${APP_DIR}（${APP_SIZE} / ${APP_SIZE_KB} KB，${PROFILE} 构建）"
echo "   可执行文件：${APP_BIN_BYTES} bytes"
echo "   MCP 桥：${BRIDGE_BIN_BYTES} bytes"
echo "   体积与空闲内存基线：./scripts/measure-macos-app.sh"
echo "   启动命令：open \"${APP_DIR}\""
echo "   注意：首次启动请在「系统设置 → 隐私与安全性」允许本机 ad-hoc 签名的应用。"
