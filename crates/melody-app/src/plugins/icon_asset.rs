//! 插件图标的统一渲染入口。
//!
//! 插件图标有三种来源，全部收敛到 [`render_plugin_icon`]：
//!
//! 1. **内置语义图标**：`navigation.icon` / 市场条目的 `icon` 是
//!    `gpui-kit` 图标名（如 `book-open`），走 [`icon_for_name`]；
//! 2. **包内自定义图标**：插件在包里放 `.svg` / `.png`，扫描阶段已经把
//!    真实路径校验进 [`melody_core::plugin::DiscoveredPlugin::custom_icon_path`]
//!    （非符号链接、落在包内、≤ 128 KiB）；
//! 3. **市场远程图标**：索引里的 `icon_url` 在后台线程下载并缓存到临时目录，
//!    渲染线程只查内存状态，永远不会为一张图标卡住。
//!
//! 任何一条路径失败都自动回退到来源自带的语义图标：图标是装饰，不能成为
//! 白屏或阻塞渲染的理由。颜色一律由调用方从主题调色板传入，本文件不出现
//! 任何硬编码色值。

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex, MutexGuard, OnceLock,
    },
};

use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::*;
use melody_core::plugin::{load_remote_icon, MarketplaceEntry, PluginIconFormat, RemoteIconError};

use crate::plugins::renderer::icon_for_name;

/// PNG 图标的圆角半径（像素）。
const RASTER_ICON_CORNER_RADIUS: Pixels = px(2.);

/// 一张插件图标的来源。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PluginIconSource {
    /// 内置语义图标名（映射到 `gpui-kit` 图标集）。
    Builtin(String),
    /// 包内本地图标；渲染失败时回退 `fallback` 语义图标。
    Local {
        /// 已校验的包内文件路径。
        path: PathBuf,
        /// 回退用的语义图标名。
        fallback: String,
    },
    /// 市场远程图标；加载中 / 失败时回退 `fallback` 语义图标。
    Remote {
        /// 图标地址（`https://` / 本机回环 `http://` / `file://`）。
        url: String,
        /// 回退用的语义图标名。
        fallback: String,
    },
}

impl PluginIconSource {
    /// 已安装插件的图标来源：优先用扫描阶段校验过的包内自定义图标。
    pub fn for_plugin(icon: &str, custom_icon_path: Option<&Path>) -> Self {
        match custom_icon_path {
            Some(path) => Self::Local {
                path: path.to_path_buf(),
                fallback: icon.to_string(),
            },
            None => Self::Builtin(icon.to_string()),
        }
    }

    /// 市场条目的图标来源：`icon_url` 非空时走远程下载，否则用语义图标。
    pub fn for_marketplace(entry: &MarketplaceEntry) -> Self {
        let fallback = if entry.icon.trim().is_empty() {
            "puzzle".to_string()
        } else {
            entry.icon.clone()
        };
        if entry.icon_url.trim().is_empty() {
            Self::Builtin(fallback)
        } else {
            Self::Remote {
                url: entry.icon_url.clone(),
                fallback,
            }
        }
    }
}

/// 渲染一张插件图标。
///
/// `tint` 同时用作内置图标的文字色与单色 SVG 的着色（GPUI 的 SVG 元素必须
/// 显式给色才会绘制）；PNG 保留原色，不做着色。
pub fn render_plugin_icon(source: &PluginIconSource, size: Pixels, tint: Hsla) -> AnyElement {
    match source {
        PluginIconSource::Builtin(name) => builtin_icon(name, size, tint),
        PluginIconSource::Local { path, fallback } => {
            render_icon_file(path, size, tint).unwrap_or_else(|| builtin_icon(fallback, size, tint))
        }
        PluginIconSource::Remote { url, fallback } => match ensure_remote_icon(url) {
            Some(path) => render_icon_file(&path, size, tint)
                .unwrap_or_else(|| builtin_icon(fallback, size, tint)),
            None => builtin_icon(fallback, size, tint),
        },
    }
}

/// 内置语义图标。
fn builtin_icon(name: &str, size: Pixels, tint: Hsla) -> AnyElement {
    Icon::new(icon_for_name(name))
        .with_size(size)
        .text_color(tint)
        .into_any_element()
}

/// 按扩展名渲染包内 / 缓存里的图标文件。
///
/// 返回 `None` 表示这张图用不了（扩展名不认识），由调用方回退到语义图标。
fn render_icon_file(path: &Path, size: Pixels, tint: Hsla) -> Option<AnyElement> {
    // 路径在扫描 / 下载阶段已经校验过存在性；这里只按扩展名分派，避免在
    // 渲染线程反复 stat 文件。
    let extension = path.extension()?.to_string_lossy().to_ascii_lowercase();
    match extension.as_str() {
        "svg" => Some(
            svg()
                .external_path(path.to_string_lossy().to_string())
                .size(size)
                .text_color(tint)
                .into_any_element(),
        ),
        "png" => Some(
            img(path.to_path_buf())
                .size(size)
                .object_fit(ObjectFit::Contain)
                .rounded(RASTER_ICON_CORNER_RADIUS)
                .into_any_element(),
        ),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// 远程图标缓存
// ---------------------------------------------------------------------------

/// 远程图标在内存里的状态。
#[derive(Clone, Debug)]
enum RemoteIconState {
    /// 后台线程正在下载。
    Pending,
    /// 已落到临时缓存目录。
    Ready(PathBuf),
    /// 下载或校验失败（回退语义图标，不再重试）。
    Failed,
}

/// 远程图标状态表（按 URL 去重）。
static REMOTE_ICONS: OnceLock<Mutex<HashMap<String, RemoteIconState>>> = OnceLock::new();
/// 状态代次：每次下载结束（成功或失败）自增，供插件中心决定是否重绘。
static REMOTE_ICON_REVISION: AtomicU64 = AtomicU64::new(0);
/// 临时文件名序号：同一内容并发下载时避免共用同一个 `.tmp`。
static ICON_CACHE_SEQ: AtomicU64 = AtomicU64::new(0);

fn remote_icons() -> &'static Mutex<HashMap<String, RemoteIconState>> {
    REMOTE_ICONS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 取状态表锁；锁中毒时恢复内部数据继续用（图标缓存不值得 panic）。
fn lock_remote_icons() -> MutexGuard<'static, HashMap<String, RemoteIconState>> {
    remote_icons()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 远程图标状态代次。
pub fn remote_icon_revision() -> u64 {
    REMOTE_ICON_REVISION.load(Ordering::Relaxed)
}

/// 是否还有远程图标正在后台下载。
pub fn remote_icons_pending() -> bool {
    lock_remote_icons()
        .values()
        .any(|state| matches!(state, RemoteIconState::Pending))
}

/// 查询（必要时启动）一张远程图标的本地缓存。
///
/// 只做内存查表：未命中时插入 `Pending` 并起一个后台线程，立刻返回 `None`。
/// 渲染线程永远不会等待网络。
fn ensure_remote_icon(url: &str) -> Option<PathBuf> {
    let mut icons = lock_remote_icons();
    match icons.get(url) {
        Some(RemoteIconState::Ready(path)) => Some(path.clone()),
        Some(RemoteIconState::Pending | RemoteIconState::Failed) => None,
        None => {
            icons.insert(url.to_string(), RemoteIconState::Pending);
            drop(icons);
            spawn_remote_icon_download(url.to_string());
            None
        }
    }
}

/// 后台下载并缓存一张远程图标。
fn spawn_remote_icon_download(url: String) {
    // 闭包只拿 key；`url` 留给线程启动失败的分支记录状态。
    let key = url.clone();
    let spawned = std::thread::Builder::new()
        .name("melody-plugin-icon".to_string())
        .spawn(move || {
            let state = match load_remote_icon(&key).and_then(write_icon_cache) {
                Ok(path) => RemoteIconState::Ready(path),
                Err(error) => {
                    tracing::warn!(%error, %key, "插件市场图标不可用，回退内置图标");
                    RemoteIconState::Failed
                }
            };
            lock_remote_icons().insert(key, state);
            REMOTE_ICON_REVISION.fetch_add(1, Ordering::Relaxed);
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, %url, "插件市场图标下载线程启动失败");
        lock_remote_icons().insert(url, RemoteIconState::Failed);
        REMOTE_ICON_REVISION.fetch_add(1, Ordering::Relaxed);
    }
}

/// 把下载到的图标写进临时缓存目录（原子替换，避免渲染线程读到半截文件）。
fn write_icon_cache(payload: (Vec<u8>, PluginIconFormat)) -> Result<PathBuf, RemoteIconError> {
    let (bytes, format) = payload;
    let dir = icon_cache_dir();
    std::fs::create_dir_all(&dir)
        .map_err(|error| RemoteIconError::ReadFile(format!("{}：{error}", dir.display())))?;
    // 文件名用内容的稳定哈希：同一张图跨帧、跨窗口只落一份缓存。
    let stem = format!("plugin-icon-{:016x}", fnv1a(&bytes));
    let path = dir.join(format!("{stem}.{}", format.extension()));
    let seq = ICON_CACHE_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!("{stem}.{seq}.tmp"));
    std::fs::write(&tmp, &bytes)
        .map_err(|error| RemoteIconError::ReadFile(format!("{}：{error}", tmp.display())))?;
    std::fs::rename(&tmp, &path)
        .map_err(|error| RemoteIconError::ReadFile(format!("{}：{error}", path.display())))?;
    Ok(path)
}

/// 图标缓存目录（临时目录，随系统清理）。
fn icon_cache_dir() -> PathBuf {
    std::env::temp_dir().join("melody-alpha-icon-cache")
}

/// FNV-1a 64 位哈希：稳定、无依赖，只用于本地缓存文件名。
///
/// 常量用十进制书写：渲染层源码守卫禁止十六进制字面量（避免与硬编码色值混淆）。
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 14_695_981_039_346_656_037;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(1_099_511_628_211);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::{fnv1a, PluginIconSource};
    use melody_core::plugin::MarketplaceEntry;
    use std::path::PathBuf;

    #[test]
    fn plugin_icon_source_prefers_custom_path_and_keeps_fallback() {
        let custom = PathBuf::from("/tmp/plugins/melody.notes/assets/icon.svg");
        assert_eq!(
            PluginIconSource::for_plugin("assets/icon.svg", Some(&custom)),
            PluginIconSource::Local {
                path: custom,
                fallback: "assets/icon.svg".to_string(),
            }
        );
        assert_eq!(
            PluginIconSource::for_plugin("book-open", None),
            PluginIconSource::Builtin("book-open".to_string())
        );
    }

    #[test]
    fn marketplace_icon_source_uses_url_when_present() {
        let mut entry = MarketplaceEntry {
            icon: "book-open".to_string(),
            ..MarketplaceEntry::default()
        };
        assert_eq!(
            PluginIconSource::for_marketplace(&entry),
            PluginIconSource::Builtin("book-open".to_string())
        );

        entry.icon_url = "https://example.com/icon.png".to_string();
        assert_eq!(
            PluginIconSource::for_marketplace(&entry),
            PluginIconSource::Remote {
                url: "https://example.com/icon.png".to_string(),
                fallback: "book-open".to_string(),
            }
        );

        // 索引没写 icon 时回退到 puzzle，而不是空图标。
        entry.icon.clear();
        assert_eq!(
            PluginIconSource::for_marketplace(&entry),
            PluginIconSource::Remote {
                url: "https://example.com/icon.png".to_string(),
                fallback: "puzzle".to_string(),
            }
        );
    }

    #[test]
    fn fnv1a_is_stable_and_content_addressed() {
        // 固定值防止以后换成别的哈希导致缓存文件失效。
        assert_eq!(fnv1a(b""), 14_695_981_039_346_656_037);
        assert_eq!(fnv1a(b"a"), 12_638_187_200_555_641_996);
        assert_ne!(fnv1a(b"icon-a"), fnv1a(b"icon-b"));
    }
}
