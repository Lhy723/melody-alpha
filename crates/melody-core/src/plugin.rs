//! 插件发现、设置持久化与跨插件能力总线。
//!
//! 本模块是 PL-1 的宿主侧底座，**完全不依赖 WASM**：
//! - [`scan_plugins`] 扫描 `<config_root>/plugins/`，只接受「`plugin.toml` 合法 +
//!   入口文件存在且位于包内」的插件包，其余进入 [`PluginScanResult::rejected`]；
//! - [`PluginsSettings`] 挂在 [`crate::AppConfig`] 上，记录启用/禁用与用户授权目录，
//!   `#[serde(default)]` 保证旧版配置无痛升级；
//! - [`PluginSettingsStore`] 负责 `<config_root>/plugins/<id>/settings.json` 的
//!   原子读写与默认值合并；
//! - [`CapabilityBus`] 是线程安全的能力注册表：权限白名单、调用深度上限
//!   （[`MAX_CALL_DEPTH`]）与工具发现都在这里收口。

use std::{
    cell::Cell,
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{ErrorKind, Write},
    path::{Component, Path, PathBuf},
    sync::{mpsc, Arc, Mutex},
    time::{Duration, Instant},
};

use melody_plugin_api::{
    is_custom_icon_path, is_safe_relative_path, is_valid_plugin_id, CapabilitySpec, PermissionSpec,
    PluginManifest, SettingField, SettingsValues,
};
use serde::{Deserialize, Serialize};

use crate::config::ConfigStore;

/// 配置根目录下的插件目录名。
pub const PLUGINS_DIR_NAME: &str = "plugins";
/// 插件清单文件名（与协议 crate 保持一致）。
pub const PLUGIN_MANIFEST_FILE_NAME: &str = melody_plugin_api::MANIFEST_FILE_NAME;
/// 每个插件独立的设置文件名。
pub const PLUGIN_SETTINGS_FILE_NAME: &str = "settings.json";
/// 插件设置原子写盘使用的临时文件名。
pub const PLUGIN_SETTINGS_TMP_FILE_NAME: &str = "settings.json.tmp";
/// 单个插件入口文件大小上限（64 MiB）。
pub const MAX_PLUGIN_ENTRY_BYTES: u64 = 64 * 1024 * 1024;
/// 单个插件自定义图标文件大小上限（128 KiB）。
///
/// 包内本地图标和市场远程图标共用同一上限：图标只是 16–32px 的展示物，
/// 超过这个体积说明文件类型或来源有问题，直接回退内置图标最安全。
pub const MAX_PLUGIN_ICON_BYTES: u64 = 128 * 1024;
/// 市场图标下载超时（8 秒，覆盖连接 + 读取）。
pub const PLUGIN_ICON_FETCH_TIMEOUT: Duration = Duration::from_secs(8);
/// 单插件设置文件大小上限（512 KiB）。
pub const MAX_PLUGIN_SETTINGS_BYTES: usize = 512 * 1024;
/// 能力调用深度上限，用于切断 `A → B → A` 的无限递归。
pub const MAX_CALL_DEPTH: usize = 8;
/// 宿主自身的调用方标识。
///
/// 以 `@` 开头，**不是合法的插件 id**，因此插件无法冒充宿主绕过白名单。
pub const HOST_CALLER_ID: &str = "@host";
/// 授权路径字符串长度上限。
pub const MAX_AUTHORIZED_PATH_LEN: usize = 4096;

// ---------------------------------------------------------------------------
// 插件发现
// ---------------------------------------------------------------------------

/// 磁盘上的一个合法插件包。
#[derive(Debug, Clone, PartialEq)]
pub struct DiscoveredPlugin {
    /// 已通过校验的清单。
    pub manifest: PluginManifest,
    /// 插件包目录（`<config_root>/plugins/<id>/`）。
    pub package_dir: PathBuf,
    /// 入口文件的绝对/规范化路径。
    pub entry_path: PathBuf,
    /// 入口文件字节数。
    pub entry_bytes: u64,
    /// 已校验的包内自定义图标路径（`.svg` / `.png`）。
    ///
    /// 只有同时满足「清单声明的是自定义图标路径、文件真实落在包目录内、
    /// 不是符号链接、体积不超过 [`MAX_PLUGIN_ICON_BYTES`]」时才是 `Some`；
    /// 任何一条不满足都只记录 warning 并回退内置语义图标，**不会**阻断
    /// 插件加载。
    pub custom_icon_path: Option<PathBuf>,
}

impl DiscoveredPlugin {
    /// 插件 id。
    pub fn id(&self) -> &str {
        &self.manifest.id
    }
}

/// 被拒绝的插件目录（保留原因，供「插件管理」页显示诊断）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedPlugin {
    /// 目录名。
    pub dir_name: String,
    /// 目录路径。
    pub package_dir: PathBuf,
    /// 拒绝原因。
    pub reason: String,
}

/// 一次扫描的结果。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PluginScanResult {
    /// 合法插件（按 id 排序）。
    pub plugins: Vec<DiscoveredPlugin>,
    /// 被拒绝的目录（按目录名排序）。
    pub rejected: Vec<RejectedPlugin>,
}

impl PluginScanResult {
    /// 按 id 查找插件。
    pub fn find(&self, plugin_id: &str) -> Option<&DiscoveredPlugin> {
        self.plugins
            .iter()
            .find(|plugin| plugin.manifest.id == plugin_id)
    }

    /// 全部合法插件 id。
    pub fn ids(&self) -> Vec<&str> {
        self.plugins
            .iter()
            .map(|plugin| plugin.manifest.id.as_str())
            .collect()
    }

    /// 按 Icon Rail 顺序（`navigation.order` 升序，同序按 id）排列的插件。
    pub fn sorted_for_navigation(&self) -> Vec<&DiscoveredPlugin> {
        let mut plugins: Vec<&DiscoveredPlugin> = self.plugins.iter().collect();
        plugins.sort_by(|left, right| {
            left.manifest
                .navigation
                .order
                .cmp(&right.manifest.navigation.order)
                .then_with(|| left.manifest.id.cmp(&right.manifest.id))
        });
        plugins
    }
}

/// `<config_root>/plugins/` 路径。
pub fn plugins_dir(config_root: &Path) -> PathBuf {
    config_root.join(PLUGINS_DIR_NAME)
}

/// 扫描 `<config_root>/plugins/` 下的全部插件包。
///
/// 目录不存在、无权限等 I/O 问题不会 panic：记录日志后返回已发现的部分。
/// 单个插件包损坏只影响它自己，绝不会中断整次扫描。
pub fn scan_plugins(config_root: &Path) -> PluginScanResult {
    let root = plugins_dir(config_root);
    let mut result = PluginScanResult::default();

    let entries = match fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return result,
        Err(error) => {
            tracing::warn!(%error, path = %root.display(), "读取插件目录失败");
            return result;
        }
    };

    for entry in entries {
        let Ok(entry) = entry else {
            continue;
        };
        let package_dir = entry.path();
        let dir_name = entry.file_name().to_string_lossy().to_string();
        // 点开头的目录是宿主自己的临时工作区（`.staging-*` / `.backup-*`），
        // 不是插件包：静默跳过，绝不能出现在「未通过校验」列表里吓到用户。
        if dir_name.starts_with('.') {
            continue;
        }
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(error) => {
                tracing::warn!(%error, path = %package_dir.display(), "读取插件目录项失败");
                continue;
            }
        };
        // 不跟随符号链接：插件包必须是用户配置目录内的真实目录。
        if file_type.is_symlink() {
            result.rejected.push(RejectedPlugin {
                dir_name,
                package_dir,
                reason: "插件目录不能是符号链接".to_string(),
            });
            continue;
        }
        if !file_type.is_dir() {
            continue;
        }
        match load_plugin_package(&package_dir) {
            Ok(plugin) => result.plugins.push(plugin),
            Err(error) => {
                tracing::warn!(%error, path = %package_dir.display(), "插件包未通过校验");
                result.rejected.push(RejectedPlugin {
                    dir_name,
                    package_dir,
                    reason: error.to_string(),
                });
            }
        }
    }

    result
        .plugins
        .sort_by(|left, right| left.manifest.id.cmp(&right.manifest.id));
    result
        .rejected
        .sort_by(|left, right| left.dir_name.cmp(&right.dir_name));
    result
}

/// 当前平台的旁路进程入口键：`<os>-<arch>`（如 `macos-aarch64`）。
///
/// 只认 macOS / Windows / Linux 三个操作系统与 `aarch64` / `x86_64` 两个架构；
/// 其它目标返回 `None`，由调用方回退 `manifest.entry`。用 `cfg!` 而不是运行时
/// 探测，保证交叉编译时键与**产物目标**一致，而不是与构建机一致。
pub fn sidecar_platform_key() -> Option<String> {
    let os = if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        return None;
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else if cfg!(target_arch = "x86_64") {
        "x86_64"
    } else {
        return None;
    };
    Some(format!("{os}-{arch}"))
}

/// 解析运行时档位对应的入口相对路径。
///
/// - `Wasm`（默认）：与 PL-1 完全一致，只认 `entry`；
/// - `Sidecar`：优先命中 `sidecar_entries` 里的 `<os>-<arch>` 平台键，未命中
///   （或当前平台不在支持列表里）时回退 `entry`。回退是**有意的降级**：只发布
///   单平台二进制的插件在其它平台会尝试 `entry`，失败后以可诊断的方式进入
///   `Faulted`，而不是静默什么都不做。
///
/// 返回 `(相对路径, 命中的平台键)`；`None` 表示走的是 `entry` 或 WASM 档位。
fn resolve_entry_relative(manifest: &PluginManifest) -> (&str, Option<&str>) {
    if manifest.runtime_tier != melody_plugin_api::RuntimeTier::Sidecar {
        return (manifest.entry.as_str(), None);
    }
    let Some(platform_key) = sidecar_platform_key() else {
        tracing::debug!(
            plugin = %manifest.id,
            entry = %manifest.entry,
            "当前平台不在旁路入口支持列表内，回退 manifest.entry"
        );
        return (manifest.entry.as_str(), None);
    };
    match manifest.sidecar_entries.get_key_value(&platform_key) {
        Some((key, path)) => (path.as_str(), Some(key.as_str())),
        None => {
            tracing::debug!(
                plugin = %manifest.id,
                platform_key = %platform_key,
                entry = %manifest.entry,
                "清单缺少当前平台的旁路入口键，回退 manifest.entry"
            );
            (manifest.entry.as_str(), None)
        }
    }
}

/// 加载并校验单个插件包。
pub fn load_plugin_package(package_dir: &Path) -> Result<DiscoveredPlugin, PluginError> {
    let dir_name = package_dir
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .ok_or_else(|| PluginError::InvalidPluginId(package_dir.display().to_string()))?;
    if !is_valid_plugin_id(&dir_name) {
        return Err(PluginError::InvalidPluginId(dir_name));
    }

    let manifest_path = package_dir.join(PLUGIN_MANIFEST_FILE_NAME);
    let manifest_metadata = fs::symlink_metadata(&manifest_path).map_err(|source| {
        if source.kind() == ErrorKind::NotFound {
            PluginError::MissingManifest {
                path: manifest_path.clone(),
            }
        } else {
            PluginError::ReadManifest {
                path: manifest_path.clone(),
                source,
            }
        }
    })?;
    if manifest_metadata.file_type().is_symlink() || !manifest_metadata.is_file() {
        return Err(PluginError::InvalidManifestFile {
            path: manifest_path,
        });
    }
    let text = fs::read_to_string(&manifest_path).map_err(|source| PluginError::ReadManifest {
        path: manifest_path.clone(),
        source,
    })?;
    let manifest = PluginManifest::from_toml(&text).map_err(|source| PluginError::Manifest {
        path: manifest_path,
        source: Box::new(source),
    })?;

    if manifest.id != dir_name {
        return Err(PluginError::IdDirMismatch {
            id: manifest.id,
            dir: dir_name,
        });
    }

    // 档位决定「入口」是 WASM 模块还是旁路进程二进制；WASM 档位的行为与
    // PL-1 完全一致（只看 `entry`）。
    let (entry_relative, platform_key) = {
        let (relative, key) = resolve_entry_relative(&manifest);
        (relative.to_string(), key.map(str::to_string))
    };
    if !is_safe_relative_path(&entry_relative) {
        return Err(PluginError::UnsafeEntry {
            entry: entry_relative,
        });
    }
    if let Some(key) = platform_key {
        tracing::debug!(
            plugin = %manifest.id,
            platform_key = %key,
            entry = %entry_relative,
            "插件使用旁路进程入口"
        );
    }

    let entry_path = package_dir.join(&entry_relative);
    let entry_metadata =
        fs::symlink_metadata(&entry_path).map_err(|source| PluginError::MissingEntry {
            path: entry_path.clone(),
            source,
        })?;
    if entry_metadata.file_type().is_symlink() {
        return Err(PluginError::UnsafeEntry {
            entry: manifest.entry,
        });
    }
    if !entry_metadata.is_file() {
        return Err(PluginError::MissingEntry {
            path: entry_path,
            source: std::io::Error::new(ErrorKind::NotFound, "入口不是普通文件"),
        });
    }
    let entry_bytes = entry_metadata.len();
    if entry_bytes == 0 {
        return Err(PluginError::EmptyEntry { path: entry_path });
    }
    if entry_bytes > MAX_PLUGIN_ENTRY_BYTES {
        return Err(PluginError::EntryTooLarge {
            path: entry_path,
            size: entry_bytes,
        });
    }

    // 纵深防御：即使前面的相对路径校验被绕过，也再次确认入口文件真实落在包内
    // （这一步会解析符号链接，堵住「包内 symlink 指向包外」的绕过方式）。
    let canonical_dir =
        fs::canonicalize(package_dir).map_err(|source| PluginError::ReadManifest {
            path: package_dir.to_path_buf(),
            source,
        })?;
    let canonical_entry =
        fs::canonicalize(&entry_path).map_err(|source| PluginError::MissingEntry {
            path: entry_path.clone(),
            source,
        })?;
    if !canonical_entry.starts_with(&canonical_dir) {
        return Err(PluginError::PathTraversal {
            path: canonical_entry,
        });
    }

    // 自定义图标是可选装饰：任何问题都只回退内置图标，绝不阻断插件加载。
    let custom_icon_path = resolve_custom_icon(&manifest, &canonical_dir);

    Ok(DiscoveredPlugin {
        manifest,
        package_dir: package_dir.to_path_buf(),
        entry_path: canonical_entry,
        entry_bytes,
        custom_icon_path,
    })
}

/// 解析并校验清单声明的自定义图标。
///
/// 没有声明自定义图标、或图标不可用时返回 `None`（后者记录 warning）：
/// 图标只是展示细节，不能成为插件加载失败的理由。
fn resolve_custom_icon(manifest: &PluginManifest, canonical_dir: &Path) -> Option<PathBuf> {
    if !is_custom_icon_path(&manifest.navigation.icon) {
        return None;
    }
    match validate_custom_icon(canonical_dir, &manifest.navigation.icon) {
        Ok(path) => Some(path),
        Err(error) => {
            tracing::warn!(
                plugin = %manifest.id,
                icon = %manifest.navigation.icon,
                %error,
                "插件自定义图标不可用，已回退内置图标"
            );
            None
        }
    }
}

/// 校验一个自定义图标的真实文件。
///
/// 安全边界：
/// - 清单层已用 [`is_safe_relative_path`] 拒绝 `..` / 绝对路径 / 反斜杠；
/// - 这里拒绝符号链接，并用 canonical 路径二次确认最终文件落在包目录内
///   （堵住「包内目录是符号链接指向包外」的绕过）；
/// - 空文件与超过 [`MAX_PLUGIN_ICON_BYTES`] 的文件同样视为不可用。
fn validate_custom_icon(canonical_dir: &Path, icon: &str) -> Result<PathBuf, PluginIconError> {
    if !is_safe_relative_path(icon) {
        return Err(PluginIconError::UnsafePath(icon.to_string()));
    }
    let path = canonical_dir.join(icon);
    let metadata = fs::symlink_metadata(&path).map_err(|source| PluginIconError::Missing {
        path: path.clone(),
        source,
    })?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(PluginIconError::NotRegularFile { path });
    }
    let size = metadata.len();
    if size == 0 {
        return Err(PluginIconError::Empty { path });
    }
    if size > MAX_PLUGIN_ICON_BYTES {
        return Err(PluginIconError::TooLarge { path, size });
    }
    let canonical_icon = fs::canonicalize(&path).map_err(|source| PluginIconError::Missing {
        path: path.clone(),
        source,
    })?;
    if !canonical_icon.starts_with(canonical_dir) {
        return Err(PluginIconError::PathTraversal {
            path: canonical_icon,
        });
    }
    Ok(canonical_icon)
}

/// 自定义图标不可用的原因。
///
/// 这些错误不会让插件加载失败：宿主记录 warning 后回退内置语义图标。
#[derive(Debug, thiserror::Error)]
pub enum PluginIconError {
    /// 路径不是包内安全相对路径。
    #[error("自定义图标路径非法：`{0}`")]
    UnsafePath(String),
    /// 文件缺失或不可读。
    #[error("自定义图标缺失或不可读：{path}")]
    Missing {
        /// 路径。
        path: PathBuf,
        /// 底层 I/O 错误。
        #[source]
        source: std::io::Error,
    },
    /// 不是普通文件（可能是符号链接）。
    #[error("自定义图标不是普通文件（可能是符号链接）：{path}")]
    NotRegularFile {
        /// 路径。
        path: PathBuf,
    },
    /// 空文件。
    #[error("自定义图标为空：{path}")]
    Empty {
        /// 路径。
        path: PathBuf,
    },
    /// 超过体积上限。
    #[error("自定义图标过大：{path}（{size} 字节，上限 {MAX_PLUGIN_ICON_BYTES}）")]
    TooLarge {
        /// 路径。
        path: PathBuf,
        /// 实际字节数。
        size: u64,
    },
    /// canonical 路径落在插件包目录之外。
    #[error("自定义图标超出插件包目录：{path}")]
    PathTraversal {
        /// 越界的真实路径。
        path: PathBuf,
    },
}

/// 插件相关错误。
#[derive(Debug, thiserror::Error)]
pub enum PluginError {
    /// 插件 id 非法。
    #[error("插件 id 非法：`{0}`")]
    InvalidPluginId(String),
    /// 缺少 `plugin.toml`。
    #[error("缺少插件清单：{path}")]
    MissingManifest {
        /// 期望路径。
        path: PathBuf,
    },
    /// 清单文件不是普通文件。
    #[error("插件清单不是普通文件（可能是符号链接）：{path}")]
    InvalidManifestFile {
        /// 路径。
        path: PathBuf,
    },
    /// 读取清单失败。
    #[error("读取插件清单失败：{path}")]
    ReadManifest {
        /// 路径。
        path: PathBuf,
        /// 底层 I/O 错误。
        #[source]
        source: std::io::Error,
    },
    /// 清单内容非法。
    #[error("插件清单非法：{path}：{source}")]
    Manifest {
        /// 路径。
        path: PathBuf,
        /// 协议层错误。
        #[source]
        source: Box<melody_plugin_api::ManifestError>,
    },
    /// 清单 id 与目录名不一致。
    #[error("插件清单 id `{id}` 与目录名 `{dir}` 不一致")]
    IdDirMismatch {
        /// 清单 id。
        id: String,
        /// 目录名。
        dir: String,
    },
    /// 入口路径非法。
    #[error("插件入口路径非法：`{entry}`")]
    UnsafeEntry {
        /// 清单声明的入口。
        entry: String,
    },
    /// 入口文件缺失。
    #[error("插件入口文件缺失或不可读：{path}")]
    MissingEntry {
        /// 路径。
        path: PathBuf,
        /// 底层 I/O 错误。
        #[source]
        source: std::io::Error,
    },
    /// 入口文件为空。
    #[error("插件入口文件为空：{path}")]
    EmptyEntry {
        /// 路径。
        path: PathBuf,
    },
    /// 入口文件过大。
    #[error("插件入口文件过大：{path}（{size} 字节，上限 {MAX_PLUGIN_ENTRY_BYTES}）")]
    EntryTooLarge {
        /// 路径。
        path: PathBuf,
        /// 字节数。
        size: u64,
    },
    /// 入口真实路径越出插件包。
    #[error("插件包路径越界：{path}")]
    PathTraversal {
        /// 越界路径。
        path: PathBuf,
    },
    /// 读取设置失败。
    #[error("读取插件设置失败：{path}")]
    ReadSettings {
        /// 路径。
        path: PathBuf,
        /// 底层 I/O 错误。
        #[source]
        source: std::io::Error,
    },
    /// 设置文件过大。
    #[error("插件设置文件过大：{size} 字节（上限 {MAX_PLUGIN_SETTINGS_BYTES}）")]
    SettingsTooLarge {
        /// 字节数。
        size: usize,
    },
    /// 解析设置失败。
    #[error("解析插件设置失败：{path}")]
    ParseSettings {
        /// 路径。
        path: PathBuf,
        /// 底层 JSON 错误。
        #[source]
        source: serde_json::Error,
    },
    /// 写入设置失败。
    #[error("写入插件设置失败：{path}")]
    WriteSettings {
        /// 路径。
        path: PathBuf,
        /// 底层 I/O 错误。
        #[source]
        source: std::io::Error,
    },
    /// 设置 Schema 非法。
    #[error("插件设置 Schema 非法：{0}")]
    Settings(#[from] melody_plugin_api::SettingsError),
    /// 授权目录非法。
    #[error("授权目录非法：{path}（必须是绝对路径，`..` 会被归一化）")]
    InvalidAuthorizedDir {
        /// 被拒绝的路径。
        path: PathBuf,
    },
}

// ---------------------------------------------------------------------------
// 启用/禁用与用户授权目录
// ---------------------------------------------------------------------------

/// 插件系统设置，挂在 [`crate::AppConfig::plugins`] 上。
///
/// 语义：
/// - 已安装插件**默认禁用**（最小权限）；用户必须在插件管理页显式启用；
/// - `disabled` 优先于 `enabled`，`normalize` 会消除矛盾；
/// - `authorized_dirs` 是按插件 id 归档的用户授权目录（来自 `Path` 设置项或
///   手动授权），`fs` 能力的所有访问都必须先经过这些根目录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginsSettings {
    /// 显式启用的插件 id。
    pub enabled: Vec<String>,
    /// 显式禁用的插件 id。
    pub disabled: Vec<String>,
    /// 用户授权目录（插件 id → 目录列表）。
    pub authorized_dirs: BTreeMap<String, Vec<PathBuf>>,
    /// 插件市场索引地址（`https://` / `http://127.0.0.1` / `file://`）。
    ///
    /// 旧版配置没有这个键，`#[serde(default = ..)]` 会补上官方默认源；
    /// 用户清空后同样回退默认源（见 [`PluginsSettings::marketplace_url`]）。
    #[serde(default = "default_marketplace_url")]
    pub marketplace_url: String,
    /// 用户自定义的 Icon Rail 插件展示顺序（插件 id 列表，前 → 后 = 上 → 下）。
    ///
    /// 空列表表示沿用默认顺序：`navigation.order` → id 字典序。旧版配置没有
    /// 这个键，`#[serde(default)]` 补齐空列表后行为与旧版本完全一致。
    #[serde(default)]
    pub rail_order: Vec<String>,
    /// 从 Icon Rail 常驻区**取消固定**的插件 id 黑名单。
    ///
    /// 用黑名单而不是白名单：新安装 / 新启用的插件默认出现在 Rail 上，
    /// 旧配置（没有这个键）也天然是「全部固定」。
    #[serde(default)]
    pub rail_unpinned: Vec<String>,
}

impl Default for PluginsSettings {
    fn default() -> Self {
        Self {
            enabled: Vec::new(),
            disabled: Vec::new(),
            authorized_dirs: BTreeMap::new(),
            marketplace_url: default_marketplace_url(),
            rail_order: Vec::new(),
            rail_unpinned: Vec::new(),
        }
    }
}

impl PluginsSettings {
    /// 插件是否启用。
    pub fn is_enabled(&self, plugin_id: &str) -> bool {
        self.enabled.iter().any(|id| id == plugin_id)
            && !self.disabled.iter().any(|id| id == plugin_id)
    }

    /// 启用/禁用一个插件；非法 id 返回错误。
    pub fn set_enabled(&mut self, plugin_id: &str, enabled: bool) -> Result<(), PluginError> {
        if !is_valid_plugin_id(plugin_id) {
            return Err(PluginError::InvalidPluginId(plugin_id.to_string()));
        }
        if enabled {
            if !self.enabled.iter().any(|id| id == plugin_id) {
                self.enabled.push(plugin_id.to_string());
            }
            self.disabled.retain(|id| id != plugin_id);
        } else {
            if !self.disabled.iter().any(|id| id == plugin_id) {
                self.disabled.push(plugin_id.to_string());
            }
            self.enabled.retain(|id| id != plugin_id);
        }
        self.normalize();
        Ok(())
    }

    /// 确保插件已启用（安装后首次启用）。
    pub fn enable(&mut self, plugin_id: &str) -> Result<(), PluginError> {
        self.set_enabled(plugin_id, true)
    }

    /// 确保插件已禁用。
    pub fn disable(&mut self, plugin_id: &str) -> Result<(), PluginError> {
        self.set_enabled(plugin_id, false)
    }

    /// 插件是否固定显示在 Icon Rail 常驻区。
    ///
    /// 语义是「不在取消固定黑名单里」：新安装 / 新启用的插件默认固定，
    /// 旧版配置（没有 `rail_unpinned` 键）也天然全部固定。
    pub fn is_rail_pinned(&self, plugin_id: &str) -> bool {
        !self.rail_unpinned.iter().any(|id| id == plugin_id)
    }

    /// 切换插件在 Icon Rail 上的固定状态；非法 id 返回错误。
    ///
    /// 幂等：重复固定 / 重复取消固定都不会产生重复条目。
    pub fn set_rail_pinned(&mut self, plugin_id: &str, pinned: bool) -> Result<(), PluginError> {
        if !is_valid_plugin_id(plugin_id) {
            return Err(PluginError::InvalidPluginId(plugin_id.to_string()));
        }
        if pinned {
            self.rail_unpinned.retain(|id| id != plugin_id);
        } else if !self.rail_unpinned.iter().any(|id| id == plugin_id) {
            self.rail_unpinned.push(plugin_id.to_string());
        }
        Ok(())
    }

    /// 把 `dragged_id` 移动到 `target_id` 的前 / 后，并写回完整展示顺序。
    ///
    /// `ordered_enabled_ids` 是**当前有效**的已启用插件序列（已经按
    /// [`Self::sort_rail_plugins`] 排好）。写入的 `rail_order` 是这份序列的
    /// 一次重排：既不会重复，也不会缺失任何已启用插件——避免「只维护固定
    /// 子集」导致的顺序碎片。
    ///
    /// 返回是否真的改变了配置；无效 id、拖到自己、目标不存在或顺序未变化
    /// 都返回 `false` 且不动配置。
    pub fn move_rail_plugin(
        &mut self,
        ordered_enabled_ids: &[String],
        dragged_id: &str,
        target_id: &str,
        insert_after: bool,
    ) -> bool {
        if dragged_id == target_id
            || !is_valid_plugin_id(dragged_id)
            || !is_valid_plugin_id(target_id)
        {
            return false;
        }
        if !ordered_enabled_ids.iter().any(|id| id == dragged_id) {
            return false;
        }
        // 先得到「移除被拖拽项」后的序列；顺手去重，防止上游传入脏数据。
        let mut order: Vec<String> = Vec::with_capacity(ordered_enabled_ids.len());
        for id in ordered_enabled_ids {
            if id != dragged_id && !order.iter().any(|existing| existing == id) {
                order.push(id.clone());
            }
        }
        let Some(target_index) = order.iter().position(|id| id == target_id) else {
            return false;
        };
        let insert_at = if insert_after {
            target_index + 1
        } else {
            target_index
        };
        order.insert(insert_at, dragged_id.to_string());
        if order == self.rail_order {
            return false;
        }
        self.rail_order = order;
        true
    }

    /// 按用户顺序排列任意条目集合。
    ///
    /// 排序规则：`rail_order` 里出现过的条目按名次升序排在前面；没有名次的
    /// 条目按 `default_order_of`（即 `navigation.order`）升序、再按 id 字典序
    /// 追加到末尾。稳定排序：默认序相同的条目保持传入顺序。
    pub fn sort_rail_plugins<T>(
        &self,
        items: Vec<T>,
        id_of: impl Fn(&T) -> &str,
        default_order_of: impl Fn(&T) -> i32,
    ) -> Vec<T> {
        let rank: BTreeMap<&str, usize> = self
            .rail_order
            .iter()
            .enumerate()
            .map(|(index, id)| (id.as_str(), index))
            .collect();
        let mut items = items;
        items.sort_by(
            |left, right| match (rank.get(id_of(left)), rank.get(id_of(right))) {
                (Some(left_rank), Some(right_rank)) => left_rank.cmp(right_rank),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => default_order_of(left)
                    .cmp(&default_order_of(right))
                    .then_with(|| id_of(left).cmp(id_of(right))),
            },
        );
        items
    }

    /// 某个插件的授权目录。
    pub fn authorized_dirs_for(&self, plugin_id: &str) -> &[PathBuf] {
        self.authorized_dirs
            .get(plugin_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// 授予某个插件一个目录。
    pub fn grant_dir(&mut self, plugin_id: &str, dir: &Path) -> Result<(), PluginError> {
        if !is_valid_plugin_id(plugin_id) {
            return Err(PluginError::InvalidPluginId(plugin_id.to_string()));
        }
        let Some(normalized) = normalize_authorized_dir(dir) else {
            return Err(PluginError::InvalidAuthorizedDir {
                path: dir.to_path_buf(),
            });
        };
        let entry = self
            .authorized_dirs
            .entry(plugin_id.to_string())
            .or_default();
        if !entry.contains(&normalized) {
            entry.push(normalized);
            entry.sort();
        }
        Ok(())
    }

    /// 撤销某个插件的一个目录；返回是否真的删除了记录。
    pub fn revoke_dir(&mut self, plugin_id: &str, dir: &Path) -> bool {
        let Some(normalized) = normalize_authorized_dir(dir) else {
            return false;
        };
        let Some(entry) = self.authorized_dirs.get_mut(plugin_id) else {
            return false;
        };
        let before = entry.len();
        entry.retain(|existing| existing != &normalized);
        let removed = entry.len() != before;
        if entry.is_empty() {
            self.authorized_dirs.remove(plugin_id);
        }
        removed
    }

    /// 把插件当前 `Path` 设置值同步为 `fs` 授权根目录。
    ///
    /// 只增不减：用户此前手动授予/历史授权的目录保留，撤销请走 [`Self::revoke_dir`]。
    pub fn sync_path_roots(
        &mut self,
        manifest: &PluginManifest,
        values: &SettingsValues,
    ) -> Result<(), PluginError> {
        if !is_valid_plugin_id(&manifest.id) {
            return Err(PluginError::InvalidPluginId(manifest.id.clone()));
        }
        for root in path_setting_roots(manifest, values) {
            self.grant_dir(&manifest.id, &root)?;
        }
        Ok(())
    }

    /// 插件市场索引地址：空串与旧版默认源都解析为官方默认源。
    ///
    /// 这里只做「读」的兜底，绝不校验/改写用户填写的值：非法地址由插件
    /// 中心在拉取时给出明确错误，而不是被静默改回默认源。旧默认源
    /// （[`LEGACY_DEFAULT_MARKETPLACE_URL`]）会被透明迁移到
    /// [`DEFAULT_MARKETPLACE_URL`]，用户自定义的第三方源原样返回。
    pub fn marketplace_url(&self) -> &str {
        let trimmed = self.marketplace_url.trim();
        if trimmed.is_empty() || trimmed == LEGACY_DEFAULT_MARKETPLACE_URL {
            DEFAULT_MARKETPLACE_URL
        } else {
            trimmed
        }
    }

    /// 设置市场索引地址（空串表示恢复默认源），并校验协议。
    pub fn set_marketplace_url(&mut self, url: &str) -> Result<(), MarketplaceUrlError> {
        let trimmed = url.trim();
        if trimmed.is_empty() {
            self.marketplace_url = default_marketplace_url();
            return Ok(());
        }
        validate_marketplace_url(trimmed)?;
        self.marketplace_url = trimmed.to_string();
        Ok(())
    }

    /// 去掉非法 id、重复项、矛盾状态与无效路径，并排序保证落盘稳定。
    pub fn normalize(&mut self) {
        self.enabled.retain(|id| is_valid_plugin_id(id));
        self.disabled.retain(|id| is_valid_plugin_id(id));
        let enabled: BTreeSet<String> = self.enabled.drain(..).collect();
        let disabled: BTreeSet<String> = self.disabled.drain(..).collect();
        // 禁用优先：同时出现在两个列表里说明配置被手工改坏，按禁用处理。
        self.enabled = enabled.difference(&disabled).cloned().collect();
        self.disabled = disabled.into_iter().collect();

        let mut authorized: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
        for (plugin_id, dirs) in std::mem::take(&mut self.authorized_dirs) {
            if !is_valid_plugin_id(&plugin_id) {
                continue;
            }
            let mut normalized: Vec<PathBuf> = dirs
                .into_iter()
                .filter_map(|dir| normalize_authorized_dir(&dir))
                .collect();
            normalized.sort();
            normalized.dedup();
            if !normalized.is_empty() {
                authorized.insert(plugin_id, normalized);
            }
        }
        self.authorized_dirs = authorized;

        // Icon Rail 的展示顺序与取消固定黑名单：去重（保留首次出现）并过滤
        // 非法 id。允许保留当前未启用的历史 id（用户先排好顺序、后启用插件
        // 仍能命中名次），排序时只对实际条目查名次，多余的 id 无害。
        self.rail_order = dedup_valid_plugin_ids(std::mem::take(&mut self.rail_order));
        self.rail_unpinned = dedup_valid_plugin_ids(std::mem::take(&mut self.rail_unpinned));

        // 旧默认源平滑迁移到官方新仓库；自定义第三方源保持原样。
        let marketplace_url = self.marketplace_url.trim().to_string();
        if marketplace_url.is_empty() || marketplace_url == LEGACY_DEFAULT_MARKETPLACE_URL {
            self.marketplace_url = DEFAULT_MARKETPLACE_URL.to_string();
        } else {
            self.marketplace_url = marketplace_url;
        }
    }

    /// 彻底忘掉一个插件：清理启停状态与授权目录。
    ///
    /// 卸载插件时调用（宿主删除目录之前），返回是否真的删除了记录。
    /// 插件 id 非法时直接返回 `false`，绝不碰配置。
    pub fn forget_plugin(&mut self, plugin_id: &str) -> bool {
        if !is_valid_plugin_id(plugin_id) {
            return false;
        }
        let enabled = self.enabled.len();
        self.enabled.retain(|id| id != plugin_id);
        let disabled = self.disabled.len();
        self.disabled.retain(|id| id != plugin_id);
        let authorized = self.authorized_dirs.remove(plugin_id).is_some();
        let rail_order = self.rail_order.len();
        self.rail_order.retain(|id| id != plugin_id);
        let rail_unpinned = self.rail_unpinned.len();
        self.rail_unpinned.retain(|id| id != plugin_id);
        self.enabled.len() != enabled
            || self.disabled.len() != disabled
            || authorized
            || self.rail_order.len() != rail_order
            || self.rail_unpinned.len() != rail_unpinned
    }
}

/// 过滤非法插件 id，并按首次出现顺序去重。
fn dedup_valid_plugin_ids(ids: Vec<String>) -> Vec<String> {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut deduped: Vec<String> = Vec::with_capacity(ids.len());
    for id in ids {
        if is_valid_plugin_id(&id) && seen.insert(id.clone()) {
            deduped.push(id);
        }
    }
    deduped
}

fn normalize_authorized_dir(dir: &Path) -> Option<PathBuf> {
    if !dir.is_absolute() {
        return None;
    }
    lexical_normalize(dir)
}

/// 从插件设置值中提取全部非空 `Path` 字段，作为 `fs` 授权根目录。
///
/// 协议约定 `SettingField::Path` 既是「设置项」也是「授权根」：PL-2 的设置页
/// 在字段变化后调用 [`PluginsSettings::sync_path_roots`] 即可把新目录写入
/// `config.json` 的 `plugins.authorized_dirs`。
pub fn path_setting_roots(manifest: &PluginManifest, values: &SettingsValues) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = manifest
        .settings
        .iter()
        .filter_map(|field| match field {
            SettingField::Path { key, .. } => values
                .get(key)
                .and_then(|value| value.as_text())
                .and_then(|text| {
                    let trimmed = text.trim();
                    if trimmed.is_empty() {
                        None
                    } else {
                        normalize_authorized_dir(Path::new(trimmed))
                    }
                }),
            _ => None,
        })
        .collect();
    roots.sort();
    roots.dedup();
    roots
}

// ---------------------------------------------------------------------------
// 插件市场索引（面向未来官方仓库的静态 JSON 协议）
// ---------------------------------------------------------------------------

/// 插件市场索引的官方默认源（与官方插件仓库 `Lhy723/melody-alpha-plugins` 对齐）。
///
/// 仓库尚未上线时 `raw.githubusercontent.com` 会返回 404：此时插件中心展示
/// 「市场仓库尚未上线」的引导卡，绝不伪造可下载数据。
pub const DEFAULT_MARKETPLACE_URL: &str =
    "https://raw.githubusercontent.com/Lhy723/melody-alpha-plugins/main/index.json";

/// 历史默认源（`Lhy723/melody-plugins`）。
///
/// 旧版配置里保存的默认源会在读取 / 归一化时**自动迁移**到
/// [`DEFAULT_MARKETPLACE_URL`]；用户自定义的第三方源原样保留。
pub const LEGACY_DEFAULT_MARKETPLACE_URL: &str =
    "https://raw.githubusercontent.com/Lhy723/melody-plugins/main/index.json";
/// 宿主当前支持的索引协议版本（更高的版本会被明确拒绝）。
pub const MARKETPLACE_SCHEMA_VERSION: u32 = 1;
/// 索引响应体大小上限（2 MiB）。
pub const MAX_MARKETPLACE_INDEX_BYTES: usize = 2 * 1024 * 1024;
/// README 响应体大小上限（512 KiB）。
///
/// README 只是说明文字：超过这个体量视为异常仓库文件，按「读取失败」处理，
/// 不把整块内容读进内存，更不交给渲染线程解析。
pub const MAX_README_BYTES: usize = 512 * 1024;
/// 索引拉取超时（8 秒，覆盖连接 + 读取）。
pub const MARKETPLACE_FETCH_TIMEOUT: Duration = Duration::from_secs(8);

/// 官方默认源的地址字符串（`#[serde(default = ..)]` 需要一个函数路径）。
fn default_marketplace_url() -> String {
    DEFAULT_MARKETPLACE_URL.to_string()
}

/// 市场索引的根：一份静态 JSON（未来由 GitHub 仓库直接托管）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MarketplaceIndex {
    /// 协议版本，高于 [`MARKETPLACE_SCHEMA_VERSION`] 时宿主拒绝解析。
    pub schema_version: u32,
    /// 索引更新时间（ISO-8601 字符串，纯展示）。
    pub updated_at: String,
    /// 全部上架插件。
    pub plugins: Vec<MarketplaceEntry>,
}

/// 市场里的一个插件条目（纯数据，不含任何可执行内容）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MarketplaceEntry {
    /// 插件 id（与 `plugin.toml` 的 `id` 一致）。
    pub id: String,
    /// 展示名。
    pub name: String,
    /// 最新版本。
    pub version: String,
    /// 作者。
    pub author: String,
    /// 一句话简介。
    pub description: String,
    /// 语义图标名（与 `navigation.icon` 同一套命名）。
    pub icon: String,
    /// 可选远程图标地址（`https://` / 本机回环 `http://` / `file://`）。
    ///
    /// 图标只是展示增强：地址不合法、下载失败或超过
    /// [`MAX_PLUGIN_ICON_BYTES`] 时，界面自动回退到 [`Self::icon`] 的语义图标。
    pub icon_url: String,
    /// 分类（见 [`MarketplaceCategory`]）。
    pub category: String,
    /// 检索标签。
    pub tags: Vec<String>,
    /// 权限声明（与插件清单同构，界面直接复用权限徽章）。
    pub permissions: PermissionSpec,
    /// 运行档位（`wasm` / `sidecar`）。旧索引没有这个字段时按 `wasm` 处理。
    ///
    /// 市场详情页据此展示「WASM 沙箱」或「原生可信运行档」的信任提示：档位
    /// 决定权限是**被宿主拦截**还是**仅作运行声明**，必须在安装前讲清楚。
    #[serde(default)]
    pub runtime_tier: melody_plugin_api::RuntimeTier,
    /// 项目主页（可空）。
    pub homepage: String,
    /// 仓库 README 的原始文件地址（可空；旧索引没有这个字段时向后兼容）。
    ///
    /// 为空时宿主会从 [`Self::homepage`] 的 GitHub 仓库地址推导
    /// `main` / `master` 两个候选，见 [`derive_readme_candidates`]。
    #[serde(default)]
    pub readme_url: String,
    /// 安装包下载地址（可空；仓库未上线时为空）。
    pub download_url: String,
    /// 安装包 SHA-256（可空，仅在提供 `download_url` 时校验）。
    pub sha256: String,
    /// 宿主最低版本要求（可空）。
    pub min_host_version: String,
}

impl MarketplaceIndex {
    /// 丢弃 id 非法的条目、按 id 去重（保留首个），并补全缺失的协议版本。
    ///
    /// 索引来自网络，属于不可信输入：任何一条脏数据都只影响它自己，
    /// 不会让整份索引不可用。
    pub fn normalize(&mut self) {
        if self.schema_version == 0 {
            self.schema_version = MARKETPLACE_SCHEMA_VERSION;
        }
        let mut seen: BTreeSet<String> = BTreeSet::new();
        self.plugins
            .retain(|entry| is_valid_plugin_id(&entry.id) && seen.insert(entry.id.clone()));
        // 远程图标是可选展示增强：地址不合法只清空该字段（回退语义图标），
        // 不牵连整个条目。校验规则与市场索引地址完全一致。
        for entry in &mut self.plugins {
            entry.icon_url = entry.icon_url.trim().to_string();
            if !entry.icon_url.is_empty() && validate_marketplace_url(&entry.icon_url).is_err() {
                entry.icon_url.clear();
            }
        }
    }

    /// 按 id 查找条目。
    pub fn find(&self, plugin_id: &str) -> Option<&MarketplaceEntry> {
        self.plugins.iter().find(|entry| entry.id == plugin_id)
    }
}

/// 市场分类（索引里的 `category` 是自由字符串，这里只定义筛选胶囊里固定
/// 展示的几个；其余分类归入「全部」）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarketplaceCategory {
    /// 全部。
    All,
    /// 知识管理。
    Knowledge,
    /// 效率工具。
    Productivity,
    /// AI 助手。
    Assistant,
    /// 开发者。
    Developer,
}

impl MarketplaceCategory {
    /// 胶囊按钮上的文案。
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Knowledge => "知识管理",
            Self::Productivity => "效率工具",
            Self::Assistant => "AI 助手",
            Self::Developer => "开发者",
        }
    }

    /// 稳定 id（组件 id / 测试）。
    pub fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Knowledge => "knowledge",
            Self::Productivity => "productivity",
            Self::Assistant => "assistant",
            Self::Developer => "developer",
        }
    }

    /// 筛选胶囊的固定顺序。
    pub const ALL: [Self; 5] = [
        Self::All,
        Self::Knowledge,
        Self::Productivity,
        Self::Assistant,
        Self::Developer,
    ];

    /// 某个索引条目的 `category` 是否命中本分类。
    ///
    /// 中英文都认：仓库既可能写 `knowledge`，也可能写 `知识管理`；
    /// `All` 永远命中。
    pub fn matches(self, category: &str) -> bool {
        let aliases: &[&str] = match self {
            Self::All => return true,
            Self::Knowledge => &["knowledge", "notes", "知识管理"],
            Self::Productivity => &["productivity", "效率工具"],
            Self::Assistant => &["assistant", "ai", "ai 助手"],
            Self::Developer => &["developer", "dev", "开发者"],
        };
        let category = category.trim().to_lowercase();
        aliases.iter().any(|alias| *alias == category)
    }
}

/// 市场条目相对本地安装态的对比结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarketplaceInstallState {
    /// 本地没有安装。
    NotInstalled,
    /// 已安装且版本不低于市场版本。
    Installed,
    /// 已安装，但市场上有更新版本。
    UpdateAvailable {
        /// 本地版本。
        installed: String,
        /// 市场版本。
        available: String,
    },
}

impl MarketplaceInstallState {
    /// 徽章文案。
    pub fn label(&self) -> &'static str {
        match self {
            Self::NotInstalled => "未安装",
            Self::Installed => "已安装",
            Self::UpdateAvailable { .. } => "可更新",
        }
    }

    /// 稳定 id（组件 id / 测试）。
    pub fn key(&self) -> &'static str {
        match self {
            Self::NotInstalled => "not-installed",
            Self::Installed => "installed",
            Self::UpdateAvailable { .. } => "update-available",
        }
    }
}

/// 计算市场条目相对本地版本的安装态。
///
/// `installed_version` 为本地清单里的版本号；`None` 表示本地没有该插件。
/// 版本号按「点分数字 + 预发布后缀」比较，本地更旧才算「可更新」。
pub fn install_state_for(
    entry: &MarketplaceEntry,
    installed_version: Option<&str>,
) -> MarketplaceInstallState {
    let Some(installed) = installed_version else {
        return MarketplaceInstallState::NotInstalled;
    };
    if compare_versions(&entry.version, installed) == Ordering::Greater {
        MarketplaceInstallState::UpdateAvailable {
            installed: installed.to_string(),
            available: entry.version.clone(),
        }
    } else {
        MarketplaceInstallState::Installed
    }
}

/// 比较两个版本号：数字段逐段比较，`-` 之后是预发布标记（低于正式版）。
///
/// 解析失败时退化成字符串比较，保证「无法解析」也不会误判成可更新。
pub fn compare_versions(left: &str, right: &str) -> Ordering {
    fn core_and_pre(version: &str) -> (Vec<u64>, Option<String>) {
        let version = version.trim();
        let (core, pre) = match version.split_once('-') {
            Some((core, pre)) => (core, Some(pre.to_string())),
            None => (version, None),
        };
        let numbers = core
            .split('.')
            .map(|part| part.trim().parse::<u64>().unwrap_or_default())
            .collect::<Vec<u64>>();
        (numbers, pre)
    }

    let (left_core, left_pre) = core_and_pre(left);
    let (right_core, right_pre) = core_and_pre(right);
    if left_core.is_empty() || right_core.is_empty() {
        return left.cmp(right);
    }
    for index in 0..left_core.len().max(right_core.len()) {
        let left_part = left_core.get(index).copied().unwrap_or_default();
        let right_part = right_core.get(index).copied().unwrap_or_default();
        match left_part.cmp(&right_part) {
            Ordering::Equal => continue,
            other => return other,
        }
    }
    // 数字段相同：正式版高于同号的预发布版（`1.0.0` > `1.0.0-beta`）。
    match (left_pre, right_pre) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(left), Some(right)) => left.cmp(&right),
    }
}

/// 市场索引地址被拒绝的原因。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MarketplaceUrlError {
    /// 空地址。
    #[error("市场索引地址不能为空")]
    Empty,
    /// 协议不受支持（含公网明文 `http://` 与 `javascript:` 等）。
    #[error(
        "市场索引地址协议不受支持：`{0}`（只允许 https://、http://127.0.0.1、http://localhost 或 file://）"
    )]
    UnsupportedScheme(String),
    /// 缺少主机名。
    #[error("市场索引地址缺少主机名：`{0}`")]
    MissingHost(String),
    /// `file://` 不是绝对路径。
    #[error("file:// 索引地址必须是绝对路径：`{0}`")]
    RelativeFilePath(String),
}

const FILE_URL_SCHEME: &str = "file://";

/// 校验市场索引地址：只允许 `https://`、本机回环明文 `http://` 与 `file://`。
///
/// 拒绝 `javascript:` 等伪协议和任何公网明文 `http://`：索引内容会被渲染成
/// 可点击入口，明文传输等于让中间人决定用户装什么。
pub fn validate_marketplace_url(url: &str) -> Result<&str, MarketplaceUrlError> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err(MarketplaceUrlError::Empty);
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("https://") {
        if host_of(rest).is_empty() {
            return Err(MarketplaceUrlError::MissingHost(trimmed.to_string()));
        }
        return Ok(trimmed);
    }
    if let Some(rest) = lower.strip_prefix("http://") {
        let host = host_of(rest);
        if host.is_empty() {
            return Err(MarketplaceUrlError::MissingHost(trimmed.to_string()));
        }
        if host == "127.0.0.1" || host == "localhost" {
            return Ok(trimmed);
        }
        return Err(MarketplaceUrlError::UnsupportedScheme(trimmed.to_string()));
    }
    if let Some(rest) = file_url_rest(trimmed) {
        return match parse_file_url_path(rest) {
            Some(_) => Ok(trimmed),
            None => Err(MarketplaceUrlError::RelativeFilePath(trimmed.to_string())),
        };
    }
    Err(MarketplaceUrlError::UnsupportedScheme(trimmed.to_string()))
}

/// 剥掉 `file://` 前缀（大小写不敏感），返回保留原始大小写的路径部分。
pub(crate) fn file_url_rest(url: &str) -> Option<&str> {
    let scheme_end = FILE_URL_SCHEME.len();
    let scheme = url.get(..scheme_end)?;
    if !scheme.eq_ignore_ascii_case(FILE_URL_SCHEME) {
        return None;
    }
    url.get(scheme_end..)
}

/// 解析 `file://` 之后的路径部分，返回可交给 `fs` 的绝对路径。
///
/// 兼容三种写法：
/// - RFC 8089 三斜杠 Windows：`/C:/Users/demo/index.json` → `C:/Users/demo/index.json`
///   （`/C:\Users\...` 同理）；
/// - 无三斜杠 Windows 绝对路径：`C:/Users/demo/index.json` / `C:\Users\...`；
/// - Unix 绝对路径：`/tmp/index.json`。
///
/// 相对路径（`relative/index.json`）与空路径返回 `None`：市场地址只接受绝对路径。
pub(crate) fn parse_file_url_path(rest: &str) -> Option<PathBuf> {
    let without_leading_slash = rest.strip_prefix('/').unwrap_or(rest);
    let path = if cfg!(windows) && has_windows_drive_prefix(without_leading_slash) {
        // Windows 的三斜杠写法需要去掉盘符前多出来的 '/'。
        Path::new(without_leading_slash)
    } else if rest.starts_with('/') {
        Path::new(rest)
    } else {
        return None;
    };

    // 例如 C:relative.json 只有盘符，没有根目录，仍是相对路径。
    path.is_absolute().then(|| path.to_path_buf())
}

fn has_windows_drive_prefix(value: &str) -> bool {
    matches!(value.as_bytes(), [drive, b':', ..] if drive.is_ascii_alphabetic())
}

/// 取出 `scheme://host[:port]/...` 里的主机名（不含端口）。
fn host_of(after_scheme: &str) -> &str {
    let host = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    host.split(':').next().unwrap_or_default()
}

/// 插件市场索引的加载错误。
///
/// 全部变体都带可展示的中文说明：插件中心直接把 `to_string()` 画在引导卡上，
/// 用户据此判断「仓库没上线 / 网络不通 / 源写错了」。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MarketplaceError {
    /// 地址非法。
    #[error(transparent)]
    Url(#[from] MarketplaceUrlError),
    /// 本地文件读取失败。
    #[error("读取本地市场索引失败：{0}")]
    ReadFile(String),
    /// 网络请求失败（含 404 / 超时 / DNS）。
    #[error("拉取插件市场索引失败：{0}")]
    Network(String),
    /// 响应体超过上限。
    #[error("插件市场索引超过 {MAX_MARKETPLACE_INDEX_BYTES} 字节上限")]
    TooLarge,
    /// JSON 解析失败。
    #[error("插件市场索引格式非法：{0}")]
    Parse(String),
    /// 协议版本高于宿主支持的上限。
    #[error("插件市场索引版本 {found} 高于宿主支持的版本 {supported}，请升级 Melody Alpha")]
    UnsupportedSchema {
        /// 索引声明的版本。
        found: u32,
        /// 宿主支持的最高版本。
        supported: u32,
    },
}

/// 解析索引字节流（含大小上限与协议版本校验）。
pub fn parse_marketplace_index(bytes: &[u8]) -> Result<MarketplaceIndex, MarketplaceError> {
    if bytes.len() > MAX_MARKETPLACE_INDEX_BYTES {
        return Err(MarketplaceError::TooLarge);
    }
    let mut index: MarketplaceIndex = serde_json::from_slice(bytes)
        .map_err(|error| MarketplaceError::Parse(error.to_string()))?;
    if index.schema_version > MARKETPLACE_SCHEMA_VERSION {
        return Err(MarketplaceError::UnsupportedSchema {
            found: index.schema_version,
            supported: MARKETPLACE_SCHEMA_VERSION,
        });
    }
    index.normalize();
    Ok(index)
}

/// 拉取并解析市场索引（**阻塞**，必须在后台线程 / 后台执行器里调用）。
///
/// - `file://`：直接读本地 JSON（离线调试索引格式）；
/// - `https://` / 本机回环 `http://`：8 秒超时，响应体上限 2 MiB。
///
/// GPUI 渲染线程绝不能直接调用它：插件中心走
/// [`spawn_marketplace_fetch`] 或 `cx.background_executor()`。
pub fn load_marketplace_index(url: &str) -> Result<MarketplaceIndex, MarketplaceError> {
    let url = validate_marketplace_url(url)?;
    if let Some(rest) = file_url_rest(url) {
        // `rest` 来自原始 `url`（不是 lowercase）：Windows 路径大小写必须保留。
        let path = parse_file_url_path(rest)
            .ok_or_else(|| MarketplaceUrlError::RelativeFilePath(url.to_string()))?;
        let metadata = fs::metadata(&path)
            .map_err(|error| MarketplaceError::ReadFile(format!("{}：{error}", path.display())))?;
        if metadata.len() > MAX_MARKETPLACE_INDEX_BYTES as u64 {
            return Err(MarketplaceError::TooLarge);
        }
        let bytes = fs::read(&path)
            .map_err(|error| MarketplaceError::ReadFile(format!("{}：{error}", path.display())))?;
        return parse_marketplace_index(&bytes);
    }

    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(MARKETPLACE_FETCH_TIMEOUT))
        .build()
        .new_agent();
    let mut response = agent
        .get(url)
        .call()
        .map_err(|error| MarketplaceError::Network(describe_network_error(&error)))?;
    let bytes = match response
        .body_mut()
        .with_config()
        .limit(MAX_MARKETPLACE_INDEX_BYTES as u64 + 1)
        .read_to_vec()
    {
        Ok(bytes) => bytes,
        // 传输层自己在超限时中断读取：直接映射成「索引过大」，不把整块 body
        // 读进内存，也不把英文的底层错误漏到界面上。
        Err(ureq::Error::BodyExceedsLimit(_)) => return Err(MarketplaceError::TooLarge),
        Err(error) => {
            return Err(MarketplaceError::Network(describe_network_error(&error)));
        }
    };
    if bytes.len() > MAX_MARKETPLACE_INDEX_BYTES {
        return Err(MarketplaceError::TooLarge);
    }
    parse_marketplace_index(&bytes)
}

// ---------------------------------------------------------------------------
// 插件图标（市场远程图标）
// ---------------------------------------------------------------------------

/// 图标文件的真实格式（由内容魔数判定，不信任 URL / 扩展名）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginIconFormat {
    /// SVG 文本。
    Svg,
    /// PNG 二进制。
    Png,
}

impl PluginIconFormat {
    /// 缓存文件使用的扩展名。
    pub fn extension(self) -> &'static str {
        match self {
            Self::Svg => "svg",
            Self::Png => "png",
        }
    }
}

/// 按内容魔数识别图标格式。
///
/// 只认真正的 PNG 签名和以 `<svg` 开头的 SVG 文本：市场地址可能返回
/// HTML 错误页或任意二进制，绝不能把它当图标写进缓存目录。
pub fn sniff_icon_format(bytes: &[u8]) -> Option<PluginIconFormat> {
    const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    if bytes.starts_with(&PNG_SIGNATURE) {
        return Some(PluginIconFormat::Png);
    }
    // SVG 是文本格式：允许 BOM、XML 声明、注释与 DOCTYPE 出现在 `<svg>` 之前。
    let head = &bytes[..bytes.len().min(2048)];
    let text = std::str::from_utf8(head).ok()?;
    let trimmed = text.trim_start_matches('\u{feff}').trim_start();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("<svg") || (lower.starts_with("<?xml") && lower.contains("<svg")) {
        return Some(PluginIconFormat::Svg);
    }
    None
}

/// 远程图标加载错误。
///
/// 全部变体都只影响「图标是否显示」：调用方记录 warning 后回退语义图标。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RemoteIconError {
    /// 地址非法。
    #[error(transparent)]
    Url(#[from] MarketplaceUrlError),
    /// 本地文件读取失败。
    #[error("读取本地图标失败：{0}")]
    ReadFile(String),
    /// 网络请求失败（含 404 / 超时 / DNS）。
    #[error("下载远程图标失败：{0}")]
    Network(String),
    /// 回应体超过上限。
    #[error("远程图标超过 {MAX_PLUGIN_ICON_BYTES} 字节上限")]
    TooLarge,
    /// 空文件。
    #[error("远程图标为空")]
    Empty,
    /// 内容既不是 SVG 也不是 PNG。
    #[error("远程图标内容不是有效的 SVG / PNG")]
    UnsupportedFormat,
}

/// 加载一个远程图标（**阻塞**，必须在后台线程里调用）。
///
/// 支持 `https://`、本机回环 `http://` 与 `file://`（与市场索引同一套
/// [`validate_marketplace_url`] 规则）：8 秒超时、回应体上限 128 KiB，
/// 返回 `(字节, 真实格式)` 由调用方写入图标缓存。
pub fn load_remote_icon(url: &str) -> Result<(Vec<u8>, PluginIconFormat), RemoteIconError> {
    let url = validate_marketplace_url(url)?;
    let bytes = if let Some(rest) = file_url_rest(url) {
        let path = parse_file_url_path(rest)
            .ok_or_else(|| MarketplaceUrlError::RelativeFilePath(url.to_string()))?;
        let metadata = fs::metadata(&path)
            .map_err(|error| RemoteIconError::ReadFile(format!("{}：{error}", path.display())))?;
        if metadata.len() > MAX_PLUGIN_ICON_BYTES {
            return Err(RemoteIconError::TooLarge);
        }
        fs::read(&path)
            .map_err(|error| RemoteIconError::ReadFile(format!("{}：{error}", path.display())))?
    } else {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(PLUGIN_ICON_FETCH_TIMEOUT))
            .build()
            .new_agent();
        let mut response = agent
            .get(url)
            .call()
            .map_err(|error| RemoteIconError::Network(describe_network_error(&error)))?;
        match response
            .body_mut()
            .with_config()
            .limit(MAX_PLUGIN_ICON_BYTES + 1)
            .read_to_vec()
        {
            Ok(bytes) => bytes,
            Err(ureq::Error::BodyExceedsLimit(_)) => return Err(RemoteIconError::TooLarge),
            Err(error) => {
                return Err(RemoteIconError::Network(describe_network_error(&error)));
            }
        }
    };
    if bytes.len() as u64 > MAX_PLUGIN_ICON_BYTES {
        return Err(RemoteIconError::TooLarge);
    }
    if bytes.is_empty() {
        return Err(RemoteIconError::Empty);
    }
    let format = sniff_icon_format(&bytes).ok_or(RemoteIconError::UnsupportedFormat)?;
    Ok((bytes, format))
}

/// 拉取索引的**非阻塞**入口：立刻返回接收端，结果由后台线程写入。
///
/// 线程启动失败时接收端也会收到一条明确错误，调用方不会永远等下去。
pub fn spawn_marketplace_fetch(
    url: impl Into<String>,
) -> mpsc::Receiver<Result<MarketplaceIndex, MarketplaceError>> {
    let (sender, receiver) = mpsc::channel();
    let url = url.into();
    let thread_sender = sender.clone();
    let spawned = std::thread::Builder::new()
        .name("melody-marketplace-index".to_string())
        .spawn(move || {
            let _ = thread_sender.send(load_marketplace_index(&url));
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "插件市场索引拉取线程启动失败");
        let _ = sender.send(Err(MarketplaceError::Network(format!(
            "后台线程启动失败：{error}"
        ))));
    }
    receiver
}

/// 把 `ureq` 的错误压成一句中文：状态码错误保留 HTTP 语义，其余带上原文。
fn describe_network_error(error: &ureq::Error) -> String {
    match error {
        ureq::Error::StatusCode(code) if *code == 404 => {
            "索引地址返回 404（市场仓库尚未上线或路径已变更）".to_string()
        }
        ureq::Error::StatusCode(code) => format!("索引地址返回 HTTP {code}"),
        ureq::Error::Timeout(_) => format!(
            "请求超时（上限 {} 秒）",
            MARKETPLACE_FETCH_TIMEOUT.as_secs()
        ),
        other => other.to_string(),
    }
}

// ---------------------------------------------------------------------------
// 插件 README（详情页懒加载）
// ---------------------------------------------------------------------------

/// README 候选地址全部返回 404 时的统一错误（用于 `load_readme` 收口文案）。
const README_NOT_FOUND: &str = "该分支下没有 README.md";

/// 推导一个市场条目的 README 候选地址（按优先级排序、去重）。
///
/// - `readme_url` 必须通过 [`validate_marketplace_url`]（`https://`、本机回环
///   `http://` 或 `file://`），非法地址直接忽略，绝不发起请求；
/// - `homepage` 恰好是 `https://github.com/<owner>/<repo>` 时，追加
///   `raw.githubusercontent.com/<owner>/<repo>/{main,master}/README.md`；
/// - 两者都不可用时返回空列表，详情页展示「该插件未提供仓库说明」。
///
/// 纯函数，不做任何 I/O：README 拉取只在用户点开详情页时由
/// [`spawn_readme_fetch`] 在后台线程触发。
pub fn derive_readme_candidates(entry: &MarketplaceEntry) -> Vec<String> {
    let mut candidates = Vec::new();
    let readme = entry.readme_url.trim();
    if !readme.is_empty() && validate_marketplace_url(readme).is_ok() {
        candidates.push(readme.to_string());
    }
    if let Some(repo) = github_repo_slug(&entry.homepage) {
        for branch in ["main", "master"] {
            let url = format!("https://raw.githubusercontent.com/{repo}/{branch}/README.md");
            if !candidates.iter().any(|candidate| candidate == &url) {
                candidates.push(url);
            }
        }
    }
    candidates
}

/// 从 `https://github.com/<owner>/<repo>` 提取 `owner/repo`。
///
/// 只接受恰好两段路径（允许末尾 `/` 与 `.git` 后缀）；带子路径、查询串或
/// 锚点的地址一律拒绝，避免拼出指向错误仓库的 README。
fn github_repo_slug(homepage: &str) -> Option<String> {
    let rest = homepage.trim().strip_prefix("https://github.com/")?;
    let path = rest.split(['?', '#']).next().unwrap_or(rest);
    let mut segments = path.trim_matches('/').split('/');
    let owner = segments.next().unwrap_or_default();
    let repo = segments.next().unwrap_or_default().trim_end_matches(".git");
    if owner.is_empty() || repo.is_empty() || segments.next().is_some() {
        return None;
    }
    Some(format!("{owner}/{repo}"))
}

/// 顺序尝试候选地址，返回第一份成功读取的 README 文本（**阻塞**）。
///
/// - 白名单与索引拉取共用 [`validate_marketplace_url`]：只允许 `https://`、
///   本机回环 `http://` 与 `file://`；
/// - 8 秒超时、响应体上限 [`MAX_README_BYTES`]；非 UTF-8 字节按替换符降级，
///   不因为一个坏字节就把整篇说明丢掉；
/// - 全部候选失败时返回最后一条中文错误；全部 404 时给出「仓库里没有
///   README.md」的明确结论。
///
/// 只在用户点开插件详情页时由 [`spawn_readme_fetch`] 的后台线程调用，
/// **绝不能**出现在 GPUI 渲染线程上。
pub fn load_readme(candidates: &[String]) -> Result<String, String> {
    if candidates.is_empty() {
        return Err("该插件未提供仓库说明（README）地址".to_string());
    }
    let mut last_error = String::new();
    let mut all_missing = true;
    for candidate in candidates {
        match fetch_readme(candidate) {
            Ok(text) => return Ok(text),
            Err(error) => {
                all_missing &= error == README_NOT_FOUND;
                last_error = error;
            }
        }
    }
    if all_missing {
        return Err("该插件的仓库里没有 README.md（已尝试 main / master 分支）".to_string());
    }
    Err(last_error)
}

/// 拉取单个 README 地址（`file://` 直接读本地文件，其余走 `ureq`）。
fn fetch_readme(url: &str) -> Result<String, String> {
    let url = validate_marketplace_url(url).map_err(|error| error.to_string())?;
    if let Some(rest) = file_url_rest(url) {
        let path =
            parse_file_url_path(rest).ok_or_else(|| format!("README 地址必须是绝对路径：{url}"))?;
        let metadata = fs::metadata(&path).map_err(|error| format!("读取 README 失败：{error}"))?;
        if metadata.len() > MAX_README_BYTES as u64 {
            return Err(readme_too_large_message());
        }
        let bytes = fs::read(&path).map_err(|error| format!("读取 README 失败：{error}"))?;
        return Ok(String::from_utf8_lossy(&bytes).into_owned());
    }

    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(MARKETPLACE_FETCH_TIMEOUT))
        .build()
        .new_agent();
    let mut response = agent
        .get(url)
        .call()
        .map_err(|error| describe_readme_network_error(&error))?;
    let bytes = match response
        .body_mut()
        .with_config()
        .limit(MAX_README_BYTES as u64 + 1)
        .read_to_vec()
    {
        Ok(bytes) => bytes,
        Err(ureq::Error::BodyExceedsLimit(_)) => return Err(readme_too_large_message()),
        Err(error) => return Err(describe_readme_network_error(&error)),
    };
    if bytes.len() > MAX_README_BYTES {
        return Err(readme_too_large_message());
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn readme_too_large_message() -> String {
    format!("README 超过 {} KiB 上限", MAX_README_BYTES / 1024)
}

/// 把 `ureq` 的 README 错误压成一句中文（404 是「这个分支没有 README」，
/// 而不是「市场仓库没上线」）。
fn describe_readme_network_error(error: &ureq::Error) -> String {
    match error {
        ureq::Error::StatusCode(code) if *code == 404 => README_NOT_FOUND.to_string(),
        ureq::Error::StatusCode(code) => format!("仓库说明地址返回 HTTP {code}"),
        ureq::Error::Timeout(_) => format!(
            "请求超时（上限 {} 秒）",
            MARKETPLACE_FETCH_TIMEOUT.as_secs()
        ),
        other => other.to_string(),
    }
}

/// 拉取 README 的**非阻塞**入口：立刻返回接收端，结果由后台线程写入。
///
/// 线程启动失败时接收端也会收到一条中文错误，详情页不会永远停在加载态。
pub fn spawn_readme_fetch(candidates: Vec<String>) -> mpsc::Receiver<Result<String, String>> {
    let (sender, receiver) = mpsc::channel();
    let thread_sender = sender.clone();
    let spawned = std::thread::Builder::new()
        .name("melody-plugin-readme".to_string())
        .spawn(move || {
            let _ = thread_sender.send(load_readme(&candidates));
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "插件 README 拉取线程启动失败");
        let _ = sender.send(Err(format!("后台线程启动失败：{error}")));
    }
    receiver
}

// ---------------------------------------------------------------------------
// 每插件设置持久化
// ---------------------------------------------------------------------------

/// `<config_root>/plugins/<id>/settings.json` 的读写入口。
#[derive(Debug, Clone)]
pub struct PluginSettingsStore {
    config_root: PathBuf,
}

impl PluginSettingsStore {
    /// 以配置根目录构造。
    pub fn new(config_root: impl Into<PathBuf>) -> Self {
        Self {
            config_root: config_root.into(),
        }
    }

    /// 从 [`ConfigStore`] 构造（保证与 `config.json` 同根）。
    pub fn for_config(store: &ConfigStore) -> Self {
        Self::new(store.root())
    }

    /// 配置根目录。
    pub fn config_root(&self) -> &Path {
        &self.config_root
    }

    /// 插件包目录。
    pub fn plugin_dir(&self, plugin_id: &str) -> Result<PathBuf, PluginError> {
        if !is_valid_plugin_id(plugin_id) {
            return Err(PluginError::InvalidPluginId(plugin_id.to_string()));
        }
        Ok(plugins_dir(&self.config_root).join(plugin_id))
    }

    /// 插件设置文件路径。
    pub fn settings_path(&self, plugin_id: &str) -> Result<PathBuf, PluginError> {
        Ok(self.plugin_dir(plugin_id)?.join(PLUGIN_SETTINGS_FILE_NAME))
    }

    /// 严格读取：文件不存在返回默认值；损坏/超大返回错误。
    pub fn read(&self, manifest: &PluginManifest) -> Result<SettingsValues, PluginError> {
        let schema = manifest.settings_schema()?;
        let path = self.settings_path(&manifest.id)?;
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(schema.defaults()),
            Err(source) => return Err(PluginError::ReadSettings { path, source }),
        };
        if text.len() > MAX_PLUGIN_SETTINGS_BYTES {
            return Err(PluginError::SettingsTooLarge { size: text.len() });
        }
        let saved: SettingsValues =
            serde_json::from_str(&text).map_err(|source| PluginError::ParseSettings {
                path: path.clone(),
                source,
            })?;
        Ok(schema.merge(&saved))
    }

    /// 宽松读取：任何失败都回退默认值并记录日志，绝不阻断宿主启动。
    pub fn load(&self, manifest: &PluginManifest) -> SettingsValues {
        match self.read(manifest) {
            Ok(values) => values,
            Err(error) => {
                tracing::warn!(%error, plugin = %manifest.id, "插件设置读取失败，已回退默认值");
                manifest
                    .settings_schema()
                    .map(|schema| schema.defaults())
                    .unwrap_or_default()
            }
        }
    }

    /// 归一化后原子写盘（`.tmp` + `fsync` + `rename`），返回真正落盘的值。
    pub fn save(
        &self,
        manifest: &PluginManifest,
        values: &SettingsValues,
    ) -> Result<SettingsValues, PluginError> {
        let schema = manifest.settings_schema()?;
        let normalized = schema.merge(values);
        let path = self.settings_path(&manifest.id)?;
        let mut json = serde_json::to_vec_pretty(&normalized).map_err(|source| {
            PluginError::WriteSettings {
                path: path.clone(),
                source: std::io::Error::new(ErrorKind::InvalidData, source),
            }
        })?;
        json.push(b'\n');
        write_atomic(&path, &json)?;
        tracing::debug!(path = %path.display(), plugin = %manifest.id, "插件设置已原子写入");
        Ok(normalized)
    }

    /// 删除设置文件并返回默认值。
    pub fn reset(&self, manifest: &PluginManifest) -> Result<SettingsValues, PluginError> {
        let path = self.settings_path(&manifest.id)?;
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(source) => return Err(PluginError::WriteSettings { path, source }),
        }
        let _ = fs::remove_file(
            self.plugin_dir(&manifest.id)?
                .join(PLUGIN_SETTINGS_TMP_FILE_NAME),
        );
        manifest
            .settings_schema()
            .map(|schema| schema.defaults())
            .map_err(PluginError::from)
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), PluginError> {
    let Some(parent) = path.parent() else {
        return Err(PluginError::WriteSettings {
            path: path.to_path_buf(),
            source: std::io::Error::new(ErrorKind::InvalidInput, "设置文件缺少父目录"),
        });
    };
    fs::create_dir_all(parent).map_err(|source| PluginError::WriteSettings {
        path: parent.to_path_buf(),
        source,
    })?;
    let tmp_path = parent.join(PLUGIN_SETTINGS_TMP_FILE_NAME);
    let write_result = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(source) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(PluginError::WriteSettings {
            path: tmp_path,
            source,
        });
    }
    if let Err(source) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(PluginError::WriteSettings {
            path: path.to_path_buf(),
            source,
        });
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 路径授权（防穿越）
// ---------------------------------------------------------------------------

/// 路径授权错误。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PathError {
    /// 路径超长。
    #[error("路径长度超过上限 {0}")]
    TooLong(usize),
    /// 含 NUL。
    #[error("路径包含 NUL 字符")]
    Nul,
    /// 含反斜杠（跨平台歧义）。
    #[error("路径不能包含反斜杠：{0}")]
    Backslash(String),
    /// 绝对路径。
    #[error("路径必须是相对路径：{0}")]
    Absolute(String),
    /// `..` 越界。
    #[error("路径包含越界的 `..`：{0}")]
    ParentTraversal(String),
    /// 越出授权根目录。
    #[error("路径越出授权目录：{0}")]
    Outside(String),
    /// 授权根目录不可用。
    #[error("授权目录不可用：{0}")]
    RootUnavailable(String),
}

/// 把插件请求的相对路径归一化为安全的相对路径。
///
/// 空串表示授权根目录本身；`.` 段被忽略；任何 `..`、绝对路径、盘符、反斜杠
/// 与 NUL 一律拒绝。
pub fn sanitize_relative_path(requested: &str) -> Result<PathBuf, PathError> {
    if requested.len() > MAX_AUTHORIZED_PATH_LEN {
        return Err(PathError::TooLong(requested.len()));
    }
    if requested.contains('\0') {
        return Err(PathError::Nul);
    }
    if requested.contains('\\') {
        return Err(PathError::Backslash(requested.to_string()));
    }
    let mut normalized = PathBuf::new();
    for component in Path::new(requested).components() {
        match component {
            Component::Normal(part) => normalized.push(part),
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(PathError::ParentTraversal(requested.to_string()));
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(PathError::Absolute(requested.to_string()));
            }
        }
    }
    Ok(normalized)
}

/// 把插件请求的路径解析到授权根目录内，并做符号链接逃逸检查。
///
/// 这是 `host:fs` 桥接的唯一入口：先做字面归一化（拒绝 `..`），再对「已存在的
/// 最近祖先」做 `canonicalize`，确保符号链接也不会把访问带出授权目录。
pub fn resolve_authorized_path(root: &Path, requested: &str) -> Result<PathBuf, PathError> {
    let relative = sanitize_relative_path(requested)?;
    let root_normalized = lexical_normalize(root)
        .ok_or_else(|| PathError::RootUnavailable(root.display().to_string()))?;
    let candidate = root_normalized.join(&relative);
    if !candidate.starts_with(&root_normalized) {
        return Err(PathError::Outside(candidate.display().to_string()));
    }

    let canonical_root = fs::canonicalize(&root_normalized)
        .map_err(|_| PathError::RootUnavailable(root_normalized.display().to_string()))?;
    // `candidate` 可能尚不存在（插件准备新建文件）；对最近的存在祖先做检查即可。
    let existing = candidate
        .ancestors()
        .find(|ancestor| ancestor.exists())
        .ok_or_else(|| PathError::RootUnavailable(root_normalized.display().to_string()))?;
    let canonical_existing = fs::canonicalize(existing)
        .map_err(|_| PathError::RootUnavailable(existing.display().to_string()))?;
    if !canonical_existing.starts_with(&canonical_root) {
        return Err(PathError::Outside(candidate.display().to_string()));
    }
    Ok(candidate)
}

/// 字面判断 `candidate` 是否落在 `root` 内（会折叠 `.` 与 `..`）。
pub fn is_path_within(root: &Path, candidate: &Path) -> bool {
    let Some(root) = lexical_normalize(root) else {
        return false;
    };
    let Some(candidate) = lexical_normalize(candidate) else {
        return false;
    };
    candidate.starts_with(root)
}

fn lexical_normalize(path: &Path) -> Option<PathBuf> {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    return None;
                }
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    Some(normalized)
}

// ---------------------------------------------------------------------------
// 跨插件能力总线
// ---------------------------------------------------------------------------

/// 一次能力调用的上下文。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityRequest<'a> {
    /// 调用方（插件 id 或 [`HOST_CALLER_ID`]）。
    pub caller_id: &'a str,
    /// 目标插件 id。
    pub plugin_id: &'a str,
    /// 目标插件展示名。
    pub plugin_name: &'a str,
    /// 目标方法名（清单里的原始写法，如 `notes.search`）。
    pub method: &'a str,
    /// 参数 JSON 字符串。
    pub params_json: &'a str,
    /// 当前调用深度（最外层为 1）。
    pub depth: usize,
}

/// 能力执行器。
///
/// PL-1 用闭包在测试与内置后端中实现；PL-3 由 Wasmtime 后端实现（把调用转发
/// 进沙箱并做超时/崩溃隔离）。
pub trait CapabilityHandler: Send + Sync {
    /// 执行一次能力调用。
    fn invoke(&self, request: &CapabilityRequest<'_>) -> Result<String, BusError>;
}

impl<F> CapabilityHandler for F
where
    F: Fn(&CapabilityRequest<'_>) -> Result<String, BusError> + Send + Sync,
{
    fn invoke(&self, request: &CapabilityRequest<'_>) -> Result<String, BusError> {
        self(request)
    }
}

/// 工具发现返回的一条能力描述（可直接转成大模型工具定义）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportedCapability {
    /// 所属插件 id。
    pub plugin_id: String,
    /// 所属插件名。
    pub plugin_name: String,
    /// 方法名。
    pub method: String,
    /// 总线全名：`<plugin_id>::<method>`。
    pub qualified_name: String,
    /// 标题。
    pub title: String,
    /// 描述。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// 参数 JSON Schema。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_schema: Option<serde_json::Value>,
}

impl ExportedCapability {
    fn new(plugin_id: &str, plugin_name: &str, spec: &CapabilitySpec) -> Self {
        Self {
            plugin_id: plugin_id.to_string(),
            plugin_name: plugin_name.to_string(),
            method: spec.method.clone(),
            qualified_name: spec.qualified_name(plugin_id),
            title: spec.title.clone(),
            description: spec.description.clone(),
            input_schema: spec.input_schema.clone(),
        }
    }
}

/// 能力总线错误。
#[derive(Debug, thiserror::Error)]
pub enum BusError {
    /// 互斥锁已中毒（某个持有者 panic）。
    #[error("能力总线锁已中毒")]
    LockPoisoned,
    /// 调用方插件未运行。
    #[error("调用方插件未运行：{0}")]
    CallerNotRunning(String),
    /// 目标插件未运行。
    #[error("目标插件未运行：{0}")]
    TargetNotRunning(String),
    /// 目标能力不存在。
    #[error("能力不存在：`{target}::{method}`")]
    CapabilityNotFound {
        /// 目标插件 id。
        target: String,
        /// 方法名。
        method: String,
    },
    /// 短名解析不到任何能力。
    #[error("未找到能力：`{0}`")]
    UnknownCapability(String),
    /// 短名在多个插件间有歧义。
    #[error("能力短名有歧义：`{name}` → {candidates:?}")]
    AmbiguousCapability {
        /// 请求的短名。
        name: String,
        /// 候选全名。
        candidates: Vec<String>,
    },
    /// 权限白名单拒绝。
    #[error("调用方 `{caller}` 无权调用 `{target}::{method}`")]
    PermissionDenied {
        /// 调用方。
        caller: String,
        /// 目标插件。
        target: String,
        /// 目标方法。
        method: String,
    },
    /// 调用深度超限。
    #[error("能力调用深度超过上限 {MAX_CALL_DEPTH}（疑似递归循环）")]
    DepthExceeded,
    /// 执行器失败。
    #[error("能力执行失败：{0}")]
    HandlerFailed(String),
    /// 注册时清单非法。
    #[error("插件清单非法：{0}")]
    InvalidManifest(String),
}

struct RegisteredPlugin {
    name: String,
    permissions: PermissionSpec,
    capabilities: Vec<CapabilitySpec>,
    handler: Arc<dyn CapabilityHandler>,
}

#[derive(Default)]
struct BusState {
    plugins: BTreeMap<String, RegisteredPlugin>,
}

/// 线程安全的跨插件能力总线。
///
/// - 注册/注销以插件为单位，注册即代表「运行中」；
/// - 调用时先校验调用方与目标状态、白名单与深度，再释放锁去执行 handler，
///   因此 handler 内部可以安全地再次调用 `invoke`（A → B → A 由深度上限截断）；
/// - 宿主以 [`HOST_CALLER_ID`] 调用时跳过白名单（宿主本身是权限来源）。
#[derive(Default)]
pub struct CapabilityBus {
    state: Mutex<BusState>,
}

impl CapabilityBus {
    /// 新建空总线。
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, BusState>, BusError> {
        self.state.lock().map_err(|_| BusError::LockPoisoned)
    }

    /// 注册（或重新注册）一个运行中的插件及其全部导出能力。
    pub fn register_plugin(
        &self,
        manifest: &PluginManifest,
        handler: Arc<dyn CapabilityHandler>,
    ) -> Result<(), BusError> {
        manifest
            .validate()
            .map_err(|error| BusError::InvalidManifest(error.to_string()))?;
        let capability_count = manifest.exports.len();
        {
            let mut state = self.lock()?;
            state.plugins.insert(
                manifest.id.clone(),
                RegisteredPlugin {
                    name: manifest.name.clone(),
                    permissions: manifest.permissions.clone(),
                    capabilities: manifest.exports.clone(),
                    handler,
                },
            );
        }
        tracing::info!(
            plugin = %manifest.id,
            capabilities = capability_count,
            "插件能力已注册"
        );
        Ok(())
    }

    /// 注销插件（停用/卸载/崩溃后调用），返回是否曾经注册过。
    pub fn unregister_plugin(&self, plugin_id: &str) -> Result<bool, BusError> {
        let removed = self.lock()?.plugins.remove(plugin_id).is_some();
        if removed {
            tracing::info!(plugin = %plugin_id, "插件能力已注销");
        }
        Ok(removed)
    }

    /// 插件是否处于运行（已注册）状态。
    pub fn is_running(&self, plugin_id: &str) -> Result<bool, BusError> {
        Ok(self.lock()?.plugins.contains_key(plugin_id))
    }

    /// 当前运行中的插件数量。
    pub fn running_plugin_count(&self) -> Result<usize, BusError> {
        Ok(self.lock()?.plugins.len())
    }

    /// 工具发现：列出全部运行中插件导出的能力。
    ///
    /// 按 `qualified_name` 排序；锁中毒时记录错误并返回空列表（遵循规范签名
    /// `list_capabilities() -> Vec<ExportedCapability>`，不让发现流程崩溃）。
    pub fn list_capabilities(&self) -> Vec<ExportedCapability> {
        let state = match self.state.lock() {
            Ok(state) => state,
            Err(error) => {
                tracing::error!(%error, "能力总线锁中毒，工具发现返回空列表");
                return Vec::new();
            }
        };
        let mut capabilities: Vec<ExportedCapability> = state
            .plugins
            .iter()
            .flat_map(|(plugin_id, plugin)| {
                plugin
                    .capabilities
                    .iter()
                    .map(move |spec| ExportedCapability::new(plugin_id, &plugin.name, spec))
            })
            .collect();
        capabilities.sort_by(|left, right| left.qualified_name.cmp(&right.qualified_name));
        capabilities
    }

    /// 某个插件导出的能力。
    pub fn capabilities_of(&self, plugin_id: &str) -> Vec<ExportedCapability> {
        self.list_capabilities()
            .into_iter()
            .filter(|capability| capability.plugin_id == plugin_id)
            .collect()
    }

    /// 调用指定插件的指定能力。
    ///
    /// `method` 必须是清单里声明的方法名（如 `notes.search`）。
    pub fn invoke(
        &self,
        caller_id: &str,
        target_plugin: &str,
        method: &str,
        params_json: &str,
    ) -> Result<String, BusError> {
        let guard = DepthGuard::enter()?;
        let started = Instant::now();
        let result = self.invoke_inner(caller_id, target_plugin, method, params_json, guard.depth);
        let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
        match &result {
            Ok(output) => tracing::debug!(
                caller = %caller_id,
                target = %target_plugin,
                method = %method,
                depth = guard.depth,
                elapsed_us,
                output_bytes = output.len(),
                "能力调用完成"
            ),
            Err(error) => tracing::warn!(
                caller = %caller_id,
                target = %target_plugin,
                method = %method,
                depth = guard.depth,
                elapsed_us,
                %error,
                "能力调用失败"
            ),
        }
        result
    }

    fn invoke_inner(
        &self,
        caller_id: &str,
        target_plugin: &str,
        method: &str,
        params_json: &str,
        depth: usize,
    ) -> Result<String, BusError> {
        let (handler, plugin_name) = {
            let state = self.lock()?;
            let Some(target) = state.plugins.get(target_plugin) else {
                return Err(BusError::TargetNotRunning(target_plugin.to_string()));
            };
            if caller_id != HOST_CALLER_ID {
                let Some(caller) = state.plugins.get(caller_id) else {
                    return Err(BusError::CallerNotRunning(caller_id.to_string()));
                };
                if !caller.permissions.allows_bus_target(target_plugin, method) {
                    return Err(BusError::PermissionDenied {
                        caller: caller_id.to_string(),
                        target: target_plugin.to_string(),
                        method: method.to_string(),
                    });
                }
            }
            if !target
                .capabilities
                .iter()
                .any(|capability| capability.method == method)
            {
                return Err(BusError::CapabilityNotFound {
                    target: target_plugin.to_string(),
                    method: method.to_string(),
                });
            }
            (Arc::clone(&target.handler), target.name.clone())
        };

        let request = CapabilityRequest {
            caller_id,
            plugin_id: target_plugin,
            plugin_name: &plugin_name,
            method,
            params_json,
            depth,
        };
        handler.invoke(&request)
    }

    /// 用短名调用：既接受 `melody.notes::notes.search`，也接受唯一的 `notes.search`。
    pub fn invoke_short(
        &self,
        caller_id: &str,
        name: &str,
        params_json: &str,
    ) -> Result<String, BusError> {
        if let Some((plugin_id, method)) = name.split_once("::") {
            return self.invoke(caller_id, plugin_id, method, params_json);
        }
        let (plugin_id, method) = self.resolve_short_name(name)?;
        self.invoke(caller_id, &plugin_id, &method, params_json)
    }

    /// 用全名（`<plugin_id>::<method>`）调用。
    pub fn invoke_qualified(
        &self,
        caller_id: &str,
        qualified_name: &str,
        params_json: &str,
    ) -> Result<String, BusError> {
        match qualified_name.split_once("::") {
            Some((plugin_id, method)) => self.invoke(caller_id, plugin_id, method, params_json),
            None => self.invoke_short(caller_id, qualified_name, params_json),
        }
    }

    fn resolve_short_name(&self, name: &str) -> Result<(String, String), BusError> {
        let state = self.lock()?;
        let exact: Vec<(String, String)> = state
            .plugins
            .iter()
            .flat_map(|(plugin_id, plugin)| {
                plugin
                    .capabilities
                    .iter()
                    .filter(|capability| capability.method == name)
                    .map(move |capability| (plugin_id.clone(), capability.method.clone()))
            })
            .collect();
        let candidates = if exact.is_empty() {
            // 再尝试「方法名后缀」：`search` 命中唯一一个 `notes.search`。
            let suffix = format!(".{name}");
            state
                .plugins
                .iter()
                .flat_map(|(plugin_id, plugin)| {
                    plugin
                        .capabilities
                        .iter()
                        .filter(|capability| capability.method.ends_with(&suffix))
                        .map(move |capability| (plugin_id.clone(), capability.method.clone()))
                })
                .collect::<Vec<_>>()
        } else {
            exact
        };

        match candidates.len() {
            0 => Err(BusError::UnknownCapability(name.to_string())),
            1 => candidates
                .into_iter()
                .next()
                .ok_or_else(|| BusError::UnknownCapability(name.to_string())),
            _ => Err(BusError::AmbiguousCapability {
                name: name.to_string(),
                candidates: candidates
                    .iter()
                    .map(|(plugin_id, method)| format!("{plugin_id}::{method}"))
                    .collect(),
            }),
        }
    }
}

thread_local! {
    static CALL_DEPTH: Cell<usize> = const { Cell::new(0) };
}

/// 线程局部调用深度守卫。
///
/// 能力调用是同步的（Wasmtime 后端同样同步执行），同一线程上的 A → B → A
/// 会逐层递增；handler 若把调用甩到另一线程，等价于开启一条新的调用链，
/// 这是刻意行为：新线程没有可继承的同步栈上下文。
struct DepthGuard {
    depth: usize,
}

impl DepthGuard {
    fn enter() -> Result<Self, BusError> {
        CALL_DEPTH.with(|cell| {
            let depth = cell.get().saturating_add(1);
            if depth > MAX_CALL_DEPTH {
                return Err(BusError::DepthExceeded);
            }
            cell.set(depth);
            Ok(Self { depth })
        })
    }
}

impl Drop for DepthGuard {
    fn drop(&mut self) {
        CALL_DEPTH.with(|cell| cell.set(cell.get().saturating_sub(1)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use melody_plugin_api::{NavigationSpec, SettingValue};
    use tempfile::TempDir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    // ----------------------------- 测试辅助 -----------------------------

    fn minimal_manifest(id: &str) -> String {
        format!("id = \"{id}\"\nname = \"插件 {id}\"\n\n[navigation]\nlabel = \"{id}\"\n")
    }

    /// 带自定义图标的清单。
    fn manifest_with_icon(id: &str, icon: &str) -> String {
        format!(
            "id = \"{id}\"\nname = \"插件 {id}\"\n\n[navigation]\nicon = \"{icon}\"\nlabel = \"{id}\"\n"
        )
    }

    fn write_package(
        root: &Path,
        dir: &str,
        manifest_text: &str,
        entry_name: &str,
        entry_bytes: &[u8],
    ) -> std::io::Result<PathBuf> {
        let package = plugins_dir(root).join(dir);
        fs::create_dir_all(&package)?;
        fs::write(package.join(PLUGIN_MANIFEST_FILE_NAME), manifest_text)?;
        if !entry_name.is_empty() {
            fs::write(package.join(entry_name), entry_bytes)?;
        }
        Ok(package)
    }

    fn bus_manifest(id: &str, methods: &[&str]) -> PluginManifest {
        PluginManifest {
            id: id.to_string(),
            name: format!("插件 {id}"),
            version: "0.1.0".to_string(),
            description: String::new(),
            entry: melody_plugin_api::DEFAULT_ENTRY_FILE_NAME.to_string(),
            runtime_tier: melody_plugin_api::RuntimeTier::Wasm,
            sidecar_entries: BTreeMap::new(),
            navigation: NavigationSpec {
                icon: "puzzle".to_string(),
                label: id.to_string(),
                order: 100,
            },
            permissions: PermissionSpec::default(),
            exports: methods
                .iter()
                .map(|method| CapabilitySpec {
                    method: (*method).to_string(),
                    title: (*method).to_string(),
                    description: String::new(),
                    input_schema: None,
                })
                .collect(),
            settings: Vec::new(),
        }
    }

    fn bus_manifest_with_rules(id: &str, methods: &[&str], bus_rules: &[&str]) -> PluginManifest {
        let mut manifest = bus_manifest(id, methods);
        manifest.permissions.bus_invoke =
            bus_rules.iter().map(|rule| (*rule).to_string()).collect();
        manifest
    }

    fn echo_handler() -> Arc<dyn CapabilityHandler> {
        let handler = |request: &CapabilityRequest<'_>| -> Result<String, BusError> {
            Ok(format!("{}:{}", request.method, request.params_json))
        };
        Arc::new(handler)
    }

    fn settings_manifest() -> Result<PluginManifest, melody_plugin_api::ManifestError> {
        PluginManifest::from_toml(
            r#"
id = "melody.settings"
name = "设置插件"

[navigation]
label = "设置"

[[settings]]
key = "root"
label = "文档目录"
type = "path"
directory = true

[[settings]]
key = "limit"
label = "条数上限"
type = "number"
min = 1
max = 100
step = 1
default = 10

[[settings]]
key = "title"
label = "标题"
type = "text"
default = "默认标题"

[[settings]]
key = "mode"
label = "模式"
type = "select"
options = [{ value = "a", label = "A" }, { value = "b", label = "B" }]
default = "a"

[[settings]]
key = "notify"
label = "通知"
type = "bool"
default = true
"#,
        )
    }

    // ----------------------------- 插件发现 -----------------------------

    #[test]
    fn scan_discovers_valid_plugins_sorted_by_id() -> TestResult {
        let dir = TempDir::new()?;
        let root = dir.path();
        write_package(
            root,
            "melody.notes",
            &minimal_manifest("melody.notes"),
            "plugin.wasm",
            b"\0asm-notes",
        )?;
        write_package(
            root,
            "melody.assistant",
            &minimal_manifest("melody.assistant"),
            "plugin.wasm",
            b"\0asm-assistant",
        )?;

        let result = scan_plugins(root);
        assert!(result.rejected.is_empty(), "不应有被拒绝的插件");
        assert_eq!(result.ids(), vec!["melody.assistant", "melody.notes"]);

        let notes = result.find("melody.notes").ok_or("缺少 melody.notes")?;
        assert_eq!(notes.id(), "melody.notes");
        assert_eq!(notes.entry_bytes, 10);
        assert!(notes.entry_path.is_absolute());
        assert!(notes.entry_path.ends_with("plugin.wasm"));
        assert!(notes.package_dir.ends_with("melody.notes"));
        Ok(())
    }

    #[test]
    fn scan_ignores_missing_plugins_dir() -> TestResult {
        let dir = TempDir::new()?;
        let result = scan_plugins(&dir.path().join("does-not-exist"));
        assert!(result.plugins.is_empty());
        assert!(result.rejected.is_empty());
        Ok(())
    }

    #[test]
    fn scan_rejects_broken_packages_and_keeps_valid_ones() -> TestResult {
        let dir = TempDir::new()?;
        let root = dir.path();

        // 合法插件：必须留下来。
        write_package(
            root,
            "melody.good",
            &minimal_manifest("melody.good"),
            "plugin.wasm",
            b"\0asm",
        )?;
        // 缺少清单。
        fs::create_dir_all(plugins_dir(root).join("melody.nomanifest"))?;
        // 清单存在但入口缺失。
        write_package(
            root,
            "melody.noentry",
            &minimal_manifest("melody.noentry"),
            "",
            b"",
        )?;
        // 入口越界（清单校验阶段就会被拒绝）。
        write_package(
            root,
            "melody.escape",
            "id = \"melody.escape\"\nname = \"逃逸\"\nentry = \"../evil.wasm\"\n\n[navigation]\nlabel = \"逃逸\"\n",
            "plugin.wasm",
            b"\0asm",
        )?;
        // 目录名与清单 id 不一致。
        write_package(
            root,
            "melody.dir",
            &minimal_manifest("melody.other"),
            "plugin.wasm",
            b"\0asm",
        )?;
        // 入口是空文件。
        write_package(
            root,
            "melody.empty",
            &minimal_manifest("melody.empty"),
            "plugin.wasm",
            b"",
        )?;
        // 普通文件不是插件目录。
        fs::write(plugins_dir(root).join("notes.txt"), b"not a plugin")?;

        let result = scan_plugins(root);
        assert_eq!(result.ids(), vec!["melody.good"]);
        assert_eq!(result.rejected.len(), 5);

        let reasons: Vec<&str> = result
            .rejected
            .iter()
            .map(|rejected| rejected.reason.as_str())
            .collect();
        assert!(
            reasons.iter().any(|reason| reason.contains("缺少插件清单")),
            "必须报告缺少清单：{reasons:?}"
        );
        assert!(
            reasons.iter().any(|reason| reason.contains("入口文件缺失")),
            "必须报告入口缺失：{reasons:?}"
        );
        assert!(
            reasons.iter().any(|reason| reason.contains("入口路径非法")),
            "必须报告入口越界：{reasons:?}"
        );
        assert!(
            reasons.iter().any(|reason| reason.contains("不一致")),
            "必须报告 id 与目录不一致：{reasons:?}"
        );
        assert!(
            reasons.iter().any(|reason| reason.contains("为空")),
            "必须报告空入口：{reasons:?}"
        );
        Ok(())
    }

    #[test]
    fn load_plugin_package_rejects_invalid_dir_name() {
        let dir = TempDir::new().unwrap_or_else(|error| panic!("临时目录创建失败：{error}"));
        let package = plugins_dir(dir.path()).join("Bad Name");
        let result = fs::create_dir_all(&package);
        assert!(result.is_ok());
        assert!(matches!(
            load_plugin_package(&package),
            Err(PluginError::InvalidPluginId(_))
        ));
    }

    // --------------------- 旁路进程入口（Sidecar） ---------------------

    /// 构造一份 `runtime_tier = "sidecar"` 的清单（`entry` 用默认值）。
    fn sidecar_manifest(id: &str, entries: &[(&str, &str)]) -> String {
        let mut text = format!(
            "id = \"{id}\"\nname = \"旁路 {id}\"\nversion = \"0.1.0\"\nruntime_tier = \"sidecar\"\n\n[navigation]\nlabel = \"{id}\"\n\n[sidecar_entries]\n"
        );
        for (key, path) in entries {
            text.push_str(&format!("\"{key}\" = \"{path}\"\n"));
        }
        text
    }

    #[test]
    fn load_plugin_package_prefers_the_platform_sidecar_entry() -> TestResult {
        // 当前目标不在 macOS / Windows / Linux 之内时没有平台键，跳过（回退另有用例）。
        let Some(platform_key) = sidecar_platform_key() else {
            return Ok(());
        };
        let dir = TempDir::new()?;
        let manifest = sidecar_manifest(
            "melody.sidecar",
            &[
                (platform_key.as_str(), "bin/worker"),
                ("fake-platform", "bin/other"),
            ],
        );
        // 只写旁路入口、不写 `plugin.wasm`：命中平台键时不应该再要求 `entry` 存在。
        let package = write_package(dir.path(), "melody.sidecar", &manifest, "", b"")?;
        fs::create_dir_all(package.join("bin"))?;
        fs::write(package.join("bin").join("worker"), b"sidecar-binary")?;
        fs::write(package.join("bin").join("other"), b"other")?;

        let loaded = load_plugin_package(&package)?;
        assert_eq!(
            loaded.manifest.runtime_tier,
            melody_plugin_api::RuntimeTier::Sidecar
        );
        assert!(
            loaded.entry_path.ends_with(Path::new("bin").join("worker")),
            "必须选中平台键对应的入口：{}",
            loaded.entry_path.display()
        );
        assert_eq!(loaded.entry_bytes, 14, "入口字节数必须来自选中的二进制");
        Ok(())
    }

    #[test]
    fn load_plugin_package_falls_back_to_entry_when_the_platform_key_is_missing() -> TestResult {
        let dir = TempDir::new()?;
        // 只有别的平台键：当前平台必须回退 `entry`。
        let manifest = sidecar_manifest("melody.sidecar", &[("fake-platform", "bin/other")]);
        let package = write_package(
            dir.path(),
            "melody.sidecar",
            &manifest,
            "plugin.wasm",
            b"\0asm",
        )?;
        fs::create_dir_all(package.join("bin"))?;
        fs::write(package.join("bin").join("other"), b"other")?;

        let loaded = load_plugin_package(&package)?;
        assert!(
            loaded.entry_path.ends_with("plugin.wasm"),
            "缺少平台键时必须回退 manifest.entry：{}",
            loaded.entry_path.display()
        );
        assert_eq!(loaded.entry_bytes, 4);
        Ok(())
    }

    #[test]
    fn sidecar_without_platform_key_or_existing_entry_is_rejected() -> TestResult {
        let dir = TempDir::new()?;
        let manifest = sidecar_manifest("melody.sidecar", &[("fake-platform", "bin/other")]);
        // 回退入口 `plugin.wasm` 不存在：错误必须是可诊断的 MissingEntry。
        let package = write_package(dir.path(), "melody.sidecar", &manifest, "", b"")?;
        assert!(matches!(
            load_plugin_package(&package),
            Err(PluginError::MissingEntry { .. })
        ));
        Ok(())
    }

    #[test]
    fn sidecar_entries_with_unsafe_paths_are_rejected_by_the_manifest() -> TestResult {
        let dir = TempDir::new()?;
        for unsafe_path in ["../worker", "/usr/bin/worker", "bin\\\\worker"] {
            let manifest = sidecar_manifest("melody.sidecar", &[("worker", unsafe_path)]);
            let package = write_package(
                dir.path(),
                "melody.sidecar",
                &manifest,
                "plugin.wasm",
                b"\0asm",
            )?;
            assert!(
                matches!(
                    load_plugin_package(&package),
                    Err(PluginError::Manifest { .. })
                ),
                "非法旁路路径必须被拒绝：{unsafe_path}"
            );
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn sidecar_entry_symlink_is_rejected() -> TestResult {
        use std::os::unix::fs::symlink;

        let Some(platform_key) = sidecar_platform_key() else {
            return Ok(());
        };
        let dir = TempDir::new()?;
        let outside = dir.path().join("outside-worker");
        fs::write(&outside, b"outside")?;
        let manifest = sidecar_manifest("melody.sidecar", &[(platform_key.as_str(), "bin/worker")]);
        let package = write_package(dir.path(), "melody.sidecar", &manifest, "", b"")?;
        fs::create_dir_all(package.join("bin"))?;
        symlink(&outside, package.join("bin").join("worker"))?;

        assert!(matches!(
            load_plugin_package(&package),
            Err(PluginError::UnsafeEntry { .. })
        ));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn sidecar_entry_cannot_escape_the_package_through_a_directory_symlink() -> TestResult {
        use std::os::unix::fs::symlink;

        let Some(platform_key) = sidecar_platform_key() else {
            return Ok(());
        };
        let dir = TempDir::new()?;
        let outside = TempDir::new()?;
        fs::write(outside.path().join("worker"), b"outside")?;
        let manifest = sidecar_manifest("melody.sidecar", &[(platform_key.as_str(), "bin/worker")]);
        let package = write_package(dir.path(), "melody.sidecar", &manifest, "", b"")?;
        // 包内 `bin` 是指向包外的目录符号链接：路径字符串合法、入口本身不是
        // symlink，只有 canonicalize 才能发现真实文件越界。
        symlink(outside.path(), package.join("bin"))?;

        assert!(matches!(
            load_plugin_package(&package),
            Err(PluginError::PathTraversal { .. })
        ));
        Ok(())
    }

    // --------------------- 自定义插件图标 ---------------------

    #[test]
    fn load_plugin_package_records_valid_custom_icon() -> TestResult {
        let dir = TempDir::new()?;
        let package = write_package(
            dir.path(),
            "melody.icons",
            &manifest_with_icon("melody.icons", "assets/icon.svg"),
            "plugin.wasm",
            b"\0asm",
        )?;
        fs::create_dir_all(package.join("assets"))?;
        let icon = package.join("assets/icon.svg");
        fs::write(&icon, b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>")?;

        let loaded = load_plugin_package(&package)?;
        assert_eq!(
            loaded.custom_icon_path,
            Some(fs::canonicalize(&icon)?),
            "合法的包内 SVG 必须记录成可渲染的规范化路径"
        );

        // PNG 同样被接受。
        let png = package.join("assets/icon.png");
        fs::write(&png, [0x89u8, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a])?;
        fs::write(
            package.join(PLUGIN_MANIFEST_FILE_NAME),
            manifest_with_icon("melody.icons", "assets/icon.png"),
        )?;
        let loaded = load_plugin_package(&package)?;
        assert_eq!(loaded.custom_icon_path, Some(fs::canonicalize(&png)?));
        Ok(())
    }

    #[test]
    fn load_plugin_package_falls_back_when_icon_is_missing() -> TestResult {
        let dir = TempDir::new()?;
        let package = write_package(
            dir.path(),
            "melody.icons",
            &manifest_with_icon("melody.icons", "assets/missing.svg"),
            "plugin.wasm",
            b"\0asm",
        )?;

        let loaded = load_plugin_package(&package)?;
        assert!(
            loaded.custom_icon_path.is_none(),
            "图标缺失只能回退内置图标，不能阻断插件加载"
        );
        Ok(())
    }

    #[test]
    fn load_plugin_package_falls_back_when_icon_is_too_large() -> TestResult {
        let dir = TempDir::new()?;
        let package = write_package(
            dir.path(),
            "melody.icons",
            &manifest_with_icon("melody.icons", "icon.png"),
            "plugin.wasm",
            b"\0asm",
        )?;
        fs::write(
            package.join("icon.png"),
            vec![0x89u8; (MAX_PLUGIN_ICON_BYTES + 1) as usize],
        )?;

        let loaded = load_plugin_package(&package)?;
        assert!(
            loaded.custom_icon_path.is_none(),
            "超过 128 KiB 的图标必须回退内置图标"
        );

        // 恰好等于上限则可用。
        fs::write(
            package.join("icon.png"),
            vec![0x89u8; MAX_PLUGIN_ICON_BYTES as usize],
        )?;
        let loaded = load_plugin_package(&package)?;
        assert!(
            loaded.custom_icon_path.is_some(),
            "恰好 128 KiB 的图标仍在上限之内"
        );
        Ok(())
    }

    #[test]
    fn load_plugin_package_falls_back_when_icon_is_empty() -> TestResult {
        let dir = TempDir::new()?;
        let package = write_package(
            dir.path(),
            "melody.icons",
            &manifest_with_icon("melody.icons", "icon.svg"),
            "plugin.wasm",
            b"\0asm",
        )?;
        fs::write(package.join("icon.svg"), b"")?;

        let loaded = load_plugin_package(&package)?;
        assert!(
            loaded.custom_icon_path.is_none(),
            "空图标文件必须回退内置图标"
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn load_plugin_package_falls_back_when_icon_is_symlink() -> TestResult {
        use std::os::unix::fs::symlink;

        let dir = TempDir::new()?;
        let package = write_package(
            dir.path(),
            "melody.icons",
            &manifest_with_icon("melody.icons", "icon.svg"),
            "plugin.wasm",
            b"\0asm",
        )?;
        let outside = dir.path().join("outside.svg");
        fs::write(&outside, b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>")?;
        symlink(&outside, package.join("icon.svg"))?;

        let loaded = load_plugin_package(&package)?;
        assert!(
            loaded.custom_icon_path.is_none(),
            "符号链接图标必须回退，不能读取包外文件"
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn load_plugin_package_falls_back_when_icon_dir_escapes_package() -> TestResult {
        use std::os::unix::fs::symlink;

        let dir = TempDir::new()?;
        let outside_dir = TempDir::new()?;
        let package = write_package(
            dir.path(),
            "melody.icons",
            &manifest_with_icon("melody.icons", "assets/icon.svg"),
            "plugin.wasm",
            b"\0asm",
        )?;
        fs::write(
            outside_dir.path().join("icon.svg"),
            b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
        )?;
        // 包内 `assets` 是指向包外的目录符号链接：manifest 层路径合法，
        // 但 canonical 校验必须发现真实文件越界并回退。
        symlink(outside_dir.path(), package.join("assets"))?;

        let loaded = load_plugin_package(&package)?;
        assert!(
            loaded.custom_icon_path.is_none(),
            "目录符号链接指向包外时必须回退内置图标"
        );
        Ok(())
    }

    #[test]
    fn marketplace_index_clears_unsafe_icon_urls() -> TestResult {
        // `file:///tmp/...` 只在 Unix 上是绝对路径；Windows 需要盘符。
        // 用临时目录拼出本平台合法的本地图标地址，两个平台都走到「保留」分支。
        let local_icon_dir = TempDir::new()?;
        let local_icon_url = format!(
            "file://{}",
            local_icon_dir.path().join("icon.svg").display()
        );
        let mut index = MarketplaceIndex {
            plugins: vec![
                MarketplaceEntry {
                    id: "melody.secure".to_string(),
                    icon_url: " https://example.com/icon.png ".to_string(),
                    ..MarketplaceEntry::default()
                },
                MarketplaceEntry {
                    id: "melody.loopback".to_string(),
                    icon_url: "http://127.0.0.1:8080/icon.svg".to_string(),
                    ..MarketplaceEntry::default()
                },
                MarketplaceEntry {
                    id: "melody.file".to_string(),
                    icon_url: local_icon_url.clone(),
                    ..MarketplaceEntry::default()
                },
                MarketplaceEntry {
                    id: "melody.cleartext".to_string(),
                    icon_url: "http://example.com/icon.png".to_string(),
                    ..MarketplaceEntry::default()
                },
                MarketplaceEntry {
                    id: "melody.script".to_string(),
                    icon_url: "javascript:alert(1)".to_string(),
                    ..MarketplaceEntry::default()
                },
            ],
            ..MarketplaceIndex::default()
        };
        index.normalize();

        assert_eq!(index.plugins[0].icon_url, "https://example.com/icon.png");
        assert_eq!(index.plugins[1].icon_url, "http://127.0.0.1:8080/icon.svg");
        assert_eq!(index.plugins[2].icon_url, local_icon_url);
        assert!(
            index.plugins[3].icon_url.is_empty(),
            "公网明文 http 图标必须被清空"
        );
        assert!(index.plugins[4].icon_url.is_empty(), "伪协议图标必须被清空");
        Ok(())
    }

    #[test]
    fn sniff_icon_format_detects_svg_and_png() {
        assert_eq!(
            sniff_icon_format(b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>"),
            Some(PluginIconFormat::Svg)
        );
        assert_eq!(
            sniff_icon_format(b"\xef\xbb\xbf<?xml version=\"1.0\"?><svg></svg>"),
            Some(PluginIconFormat::Svg)
        );
        assert_eq!(
            sniff_icon_format(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0]),
            Some(PluginIconFormat::Png)
        );
        assert_eq!(sniff_icon_format(b"<html>404</html>"), None);
        assert_eq!(sniff_icon_format(b""), None);
        assert_eq!(sniff_icon_format(&[0xff, 0xfe, 0x00]), None);
    }

    #[test]
    fn load_remote_icon_reads_file_url_and_enforces_limits() -> TestResult {
        let dir = TempDir::new()?;

        let png = dir.path().join("icon.png");
        let png_bytes = [0x89u8, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3];
        fs::write(&png, png_bytes)?;
        let (bytes, format) = load_remote_icon(&format!("file://{}", png.display()))?;
        assert_eq!(format, PluginIconFormat::Png);
        assert_eq!(bytes, png_bytes);

        let svg = dir.path().join("icon.svg");
        fs::write(&svg, b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>")?;
        let (_, format) = load_remote_icon(&format!("file://{}", svg.display()))?;
        assert_eq!(format, PluginIconFormat::Svg);

        // 超过 128 KiB：拒绝，且不把内容读进内存。
        let big = dir.path().join("big.svg");
        fs::write(&big, vec![b'a'; (MAX_PLUGIN_ICON_BYTES + 1) as usize])?;
        assert!(matches!(
            load_remote_icon(&format!("file://{}", big.display())),
            Err(RemoteIconError::TooLarge)
        ));

        // HTML 错误页不是图标。
        let html = dir.path().join("index.html");
        fs::write(&html, b"<html><body>not found</body></html>")?;
        assert!(matches!(
            load_remote_icon(&format!("file://{}", html.display())),
            Err(RemoteIconError::UnsupportedFormat)
        ));
        Ok(())
    }

    // ----------------------- 启用/禁用与配置持久化 -----------------------

    #[test]
    fn plugins_settings_enable_disable_and_authorize() -> TestResult {
        let mut settings = PluginsSettings::default();
        assert!(
            !settings.is_enabled("melody.notes"),
            "默认必须禁用，等用户显式授权"
        );

        settings.enable("melody.notes")?;
        assert!(settings.is_enabled("melody.notes"));
        settings.disable("melody.notes")?;
        assert!(!settings.is_enabled("melody.notes"));
        assert!(settings.disabled.contains(&"melody.notes".to_string()));

        settings.enable("melody.notes")?;
        assert!(settings.is_enabled("melody.notes"));
        assert!(settings.disabled.is_empty(), "启用必须清掉禁用记录");

        assert!(settings.enable("../evil").is_err());
        assert!(settings.disable("a/b").is_err());

        let dir = TempDir::new()?;
        settings.grant_dir("melody.notes", dir.path())?;
        settings.grant_dir("melody.notes", dir.path())?;
        assert_eq!(settings.authorized_dirs_for("melody.notes").len(), 1);
        assert!(settings
            .grant_dir("melody.notes", Path::new("relative/dir"))
            .is_err());
        assert!(settings.revoke_dir("melody.notes", dir.path()));
        assert!(settings.authorized_dirs_for("melody.notes").is_empty());
        Ok(())
    }

    #[test]
    fn plugins_settings_normalize_drops_junk_and_contradictions() -> TestResult {
        let dir = TempDir::new()?;
        let absolute = dir.path().join("ok");
        let with_parent = dir
            .path()
            .join("..")
            .join(dir.path().file_name().ok_or("临时目录缺少文件名")?)
            .join("ok");

        let mut settings = PluginsSettings {
            enabled: vec![
                "melody.a".to_string(),
                "melody.a".to_string(),
                "../bad".to_string(),
                "melody.b".to_string(),
            ],
            disabled: vec!["melody.b".to_string(), "melody.b".to_string()],
            authorized_dirs: BTreeMap::from([
                ("melody.a".to_string(), vec![with_parent, absolute.clone()]),
                ("..bad".to_string(), vec![dir.path().to_path_buf()]),
                ("melody.c".to_string(), vec![PathBuf::from("relative")]),
            ]),
            ..PluginsSettings::default()
        };
        settings.normalize();

        assert_eq!(settings.enabled, vec!["melody.a".to_string()]);
        assert_eq!(settings.disabled, vec!["melody.b".to_string()]);
        assert!(!settings.is_enabled("melody.b"));
        assert_eq!(settings.authorized_dirs_for("melody.a"), &[absolute]);
        assert!(settings.authorized_dirs_for("melody.c").is_empty());
        assert!(!settings.authorized_dirs.contains_key("..bad"));
        Ok(())
    }

    // ----------------------- Icon Rail 固定与排序 -----------------------

    #[test]
    fn rail_pin_and_order_defaults_are_backward_compatible() -> TestResult {
        // 旧版配置完全没有 rail_order / rail_unpinned 两个键。
        let legacy: PluginsSettings = serde_json::from_str(r#"{"enabled":["melody.notes"]}"#)?;
        assert!(legacy.rail_order.is_empty());
        assert!(legacy.rail_unpinned.is_empty());
        assert!(
            legacy.is_rail_pinned("melody.notes"),
            "已启用插件默认全部固定"
        );
        assert!(legacy.is_rail_pinned("melody.any"));

        // 完整往返：两个新字段能落盘也能读回。
        let settings = PluginsSettings {
            rail_order: vec!["melody.b".to_string(), "melody.a".to_string()],
            rail_unpinned: vec!["melody.c".to_string()],
            ..PluginsSettings::default()
        };
        let json = serde_json::to_string(&settings)?;
        let parsed: PluginsSettings = serde_json::from_str(&json)?;
        assert_eq!(parsed, settings);
        assert!(!parsed.is_rail_pinned("melody.c"));
        Ok(())
    }

    #[test]
    fn sort_rail_plugins_merges_explicit_order_and_defaults() {
        // (id, navigation.order)；默认顺序故意与 id 字典序相反，便于断言。
        fn items() -> Vec<(String, i32)> {
            vec![
                ("melody.zeta".to_string(), 300),
                ("melody.alpha".to_string(), 100),
                ("melody.beta".to_string(), 200),
                ("melody.gamma".to_string(), 400),
            ]
        }
        // 具名函数而不是带显式参数标注的闭包：`impl Fn(&T) -> &str` 要求
        // 高阶生命周期，标注过参数类型的闭包会被固定成单一生命周期。
        fn id_of(item: &(String, i32)) -> &str {
            item.0.as_str()
        }
        fn order_of(item: &(String, i32)) -> i32 {
            item.1
        }

        // 没有自定义顺序：navigation.order 升序。
        let settings = PluginsSettings::default();
        let sorted: Vec<String> = settings
            .sort_rail_plugins(items(), id_of, order_of)
            .into_iter()
            .map(|item| item.0)
            .collect();
        assert_eq!(
            sorted,
            vec!["melody.alpha", "melody.beta", "melody.zeta", "melody.gamma"]
        );

        // 部分自定义：rail_order 里出现的排前面，其余按默认序追加。
        let settings = PluginsSettings {
            rail_order: vec!["melody.gamma".to_string(), "melody.beta".to_string()],
            ..PluginsSettings::default()
        };
        let sorted: Vec<String> = settings
            .sort_rail_plugins(items(), id_of, order_of)
            .into_iter()
            .map(|item| item.0)
            .collect();
        assert_eq!(
            sorted,
            vec!["melody.gamma", "melody.beta", "melody.alpha", "melody.zeta"]
        );

        // rail_order 里包含未安装 / 未启用的历史 id：对实际条目无影响。
        let settings = PluginsSettings {
            rail_order: vec![
                "melody.gone".to_string(),
                "melody.zeta".to_string(),
                "melody.beta".to_string(),
            ],
            ..PluginsSettings::default()
        };
        let sorted: Vec<String> = settings
            .sort_rail_plugins(items(), id_of, order_of)
            .into_iter()
            .map(|item| item.0)
            .collect();
        assert_eq!(
            sorted,
            vec!["melody.zeta", "melody.beta", "melody.alpha", "melody.gamma"]
        );
    }

    #[test]
    fn set_rail_pinned_is_idempotent_and_validates_ids() -> TestResult {
        let mut settings = PluginsSettings::default();
        assert!(settings.is_rail_pinned("melody.notes"));

        settings.set_rail_pinned("melody.notes", false)?;
        assert!(!settings.is_rail_pinned("melody.notes"));
        assert_eq!(settings.rail_unpinned, vec!["melody.notes".to_string()]);

        // 重复取消固定不会产生重复条目。
        settings.set_rail_pinned("melody.notes", false)?;
        assert_eq!(settings.rail_unpinned.len(), 1);

        settings.set_rail_pinned("melody.notes", true)?;
        assert!(settings.is_rail_pinned("melody.notes"));
        assert!(settings.rail_unpinned.is_empty());

        // 非法 id：报错且不改配置。
        assert!(settings.set_rail_pinned("../evil", false).is_err());
        assert!(settings.rail_unpinned.is_empty());
        Ok(())
    }

    #[test]
    fn move_rail_plugin_reorders_every_enabled_plugin() {
        let order: Vec<String> = ["melody.a", "melody.b", "melody.c", "melody.d"]
            .iter()
            .map(|id| id.to_string())
            .collect();
        let ids = |settings: &PluginsSettings| settings.rail_order.clone();

        // 下移：把 a 拖到 c 下方。
        let mut settings = PluginsSettings::default();
        assert!(settings.move_rail_plugin(&order, "melody.a", "melody.c", true));
        assert_eq!(
            ids(&settings),
            vec!["melody.b", "melody.c", "melody.a", "melody.d"]
        );

        // 上移：把 d 拖到 b 上方。
        let mut settings = PluginsSettings::default();
        assert!(settings.move_rail_plugin(&order, "melody.d", "melody.b", false));
        assert_eq!(
            ids(&settings),
            vec!["melody.a", "melody.d", "melody.b", "melody.c"]
        );

        // 边界：拖到首位上方 / 末位下方。
        let mut settings = PluginsSettings::default();
        assert!(settings.move_rail_plugin(&order, "melody.d", "melody.a", false));
        assert_eq!(
            ids(&settings),
            vec!["melody.d", "melody.a", "melody.b", "melody.c"]
        );
        let mut settings = PluginsSettings::default();
        assert!(settings.move_rail_plugin(&order, "melody.a", "melody.d", true));
        assert_eq!(
            ids(&settings),
            vec!["melody.b", "melody.c", "melody.d", "melody.a"]
        );

        // 无效输入：不改配置。
        let mut settings = PluginsSettings::default();
        assert!(!settings.move_rail_plugin(&order, "melody.a", "melody.a", false));
        assert!(!settings.move_rail_plugin(&order, "melody.a", "melody.missing", false));
        assert!(!settings.move_rail_plugin(&order, "../evil", "melody.b", false));
        assert!(!settings.move_rail_plugin(&order, "melody.b", "../evil", true));
        assert!(!settings.move_rail_plugin(&order, "melody.not-enabled", "melody.b", true));
        assert!(settings.rail_order.is_empty());

        // 顺序未变化：返回 false，不写配置。
        let mut settings = PluginsSettings {
            rail_order: order.clone(),
            ..PluginsSettings::default()
        };
        assert!(!settings.move_rail_plugin(&order, "melody.b", "melody.a", true));
        assert_eq!(settings.rail_order, order);
    }

    #[test]
    fn normalize_and_forget_clean_rail_records() {
        let mut settings = PluginsSettings {
            rail_order: vec![
                "melody.b".to_string(),
                "melody.b".to_string(),
                "melody.a".to_string(),
                "../bad".to_string(),
            ],
            rail_unpinned: vec![
                "melody.c".to_string(),
                "melody.c".to_string(),
                "bad id".to_string(),
            ],
            ..PluginsSettings::default()
        };
        settings.normalize();
        assert_eq!(
            settings.rail_order,
            vec!["melody.b".to_string(), "melody.a".to_string()],
            "去重保留首次出现，同时过滤非法 id"
        );
        assert_eq!(settings.rail_unpinned, vec!["melody.c".to_string()]);

        // 卸载插件：顺序与黑名单里的记录一并清掉。
        assert!(settings.forget_plugin("melody.b"));
        assert!(!settings.rail_order.contains(&"melody.b".to_string()));
        assert!(settings.forget_plugin("melody.c"));
        assert!(settings.rail_unpinned.is_empty());
        // 再忘一次：没有任何记录可删。
        assert!(!settings.forget_plugin("melody.b"));
        assert!(!settings.forget_plugin("../bad"));
    }

    #[test]
    fn app_config_persists_plugins_and_reads_legacy_config() -> TestResult {
        let dir = TempDir::new()?;
        let store = ConfigStore::new(dir.path());

        // 旧版配置完全没有 plugins 字段。
        fs::write(
            store.config_path(),
            br#"{"version":1,"layout":{"sidebar_width":300.0}}"#,
        )?;
        let legacy = store.read()?;
        assert_eq!(legacy.plugins, PluginsSettings::default());
        assert!(!legacy.plugins.is_enabled("melody.notes"));

        let mut config = legacy;
        config.plugins.enable("melody.notes")?;
        config.plugins.grant_dir("melody.notes", dir.path())?;
        store.save(&config)?;

        let loaded = store.read()?;
        assert!(loaded.plugins.is_enabled("melody.notes"));
        assert_eq!(loaded.plugins.authorized_dirs_for("melody.notes").len(), 1);
        let raw = fs::read_to_string(store.config_path())?;
        assert!(raw.contains("\"plugins\""), "配置必须落盘 plugins 段");

        // 手工改坏：同一个插件同时出现在启用与禁用列表 → 禁用优先。
        fs::write(
            store.config_path(),
            br#"{"plugins":{"enabled":["melody.notes"],"disabled":["melody.notes","melody.other"]}}"#,
        )?;
        let normalized = store.read()?;
        assert!(!normalized.plugins.is_enabled("melody.notes"));
        assert_eq!(
            normalized.plugins.disabled,
            vec!["melody.notes".to_string(), "melody.other".to_string()]
        );
        Ok(())
    }

    #[test]
    fn path_settings_become_authorized_roots() -> TestResult {
        let dir = TempDir::new()?;
        let manifest = settings_manifest()?;
        let mut values = manifest
            .settings_schema()
            .map_err(|error| error.to_string())?
            .defaults();
        values.insert("root", SettingValue::Text(dir.path().display().to_string()));

        let roots = path_setting_roots(&manifest, &values);
        assert_eq!(roots, vec![dir.path().to_path_buf()]);

        let mut settings = PluginsSettings::default();
        settings.sync_path_roots(&manifest, &values)?;
        assert_eq!(settings.authorized_dirs_for(&manifest.id), roots.as_slice());
        Ok(())
    }

    // -------------------------- 每插件设置持久化 --------------------------

    #[test]
    fn plugin_settings_defaults_roundtrip_and_write_is_atomic() -> TestResult {
        let dir = TempDir::new()?;
        let manifest = settings_manifest()?;
        let store = PluginSettingsStore::new(dir.path());

        let defaults = store.read(&manifest)?;
        assert_eq!(defaults.get("limit"), Some(&SettingValue::Number(10.0)));
        assert_eq!(
            defaults.get("title"),
            Some(&SettingValue::Text("默认标题".to_string()))
        );
        assert_eq!(defaults.get("notify"), Some(&SettingValue::Bool(true)));
        assert_eq!(
            defaults.get("mode"),
            Some(&SettingValue::Text("a".to_string()))
        );

        let mut values = defaults.clone();
        values.insert("title", SettingValue::Text("自定义标题".to_string()));
        values.insert("limit", SettingValue::Number(999.0));
        values.insert("unknown_key", SettingValue::Bool(true));

        let saved = store.save(&manifest, &values)?;
        assert_eq!(
            saved.get("title").and_then(SettingValue::as_text),
            Some("自定义标题")
        );
        assert_eq!(
            saved.get("limit"),
            Some(&SettingValue::Number(100.0)),
            "保存前必须钳制越界值"
        );
        assert_eq!(saved.get("unknown_key"), None, "未知键不得落盘");

        let path = store.settings_path(&manifest.id)?;
        assert!(path.exists());
        assert!(path.starts_with(plugins_dir(dir.path()).join(&manifest.id)));
        assert!(
            !store
                .plugin_dir(&manifest.id)?
                .join(PLUGIN_SETTINGS_TMP_FILE_NAME)
                .exists(),
            "原子写盘不得留下 .tmp"
        );

        let reloaded = store.read(&manifest)?;
        assert_eq!(reloaded, saved);

        // 部分设置文件：缺失字段回退默认值。
        fs::write(&path, r#"{"title":"部分","limit":5}"#.as_bytes())?;
        let merged = store.read(&manifest)?;
        assert_eq!(
            merged.get("title").and_then(SettingValue::as_text),
            Some("部分")
        );
        assert_eq!(merged.get("limit"), Some(&SettingValue::Number(5.0)));
        assert_eq!(merged.get("notify"), Some(&SettingValue::Bool(true)));

        // reset 删除文件并回到默认值。
        let reset = store.reset(&manifest)?;
        assert_eq!(reset, defaults);
        assert!(!path.exists());
        Ok(())
    }

    #[test]
    fn corrupt_settings_fall_back_to_defaults_on_load() -> TestResult {
        let dir = TempDir::new()?;
        let manifest = settings_manifest()?;
        let store = PluginSettingsStore::new(dir.path());
        let defaults = store.read(&manifest)?;

        fs::create_dir_all(store.plugin_dir(&manifest.id)?)?;
        fs::write(store.settings_path(&manifest.id)?, b"{ this is not json")?;
        assert!(matches!(
            store.read(&manifest),
            Err(PluginError::ParseSettings { .. })
        ));

        // `load` 是宿主启动路径：必须优雅降级。
        assert_eq!(store.load(&manifest), defaults);
        Ok(())
    }

    #[test]
    fn plugin_settings_paths_are_scoped_and_validated() -> TestResult {
        let dir = TempDir::new()?;
        let store = PluginSettingsStore::new(dir.path());
        let path = store.settings_path("melody.notes")?;
        assert!(path.ends_with("plugins/melody.notes/settings.json"));

        for bad in ["../evil", "melody/../evil", "a/b", "", "Melody.Notes"] {
            assert!(
                matches!(
                    store.settings_path(bad),
                    Err(PluginError::InvalidPluginId(_))
                ),
                "非法插件 id 必须被拒绝：{bad}"
            );
        }
        Ok(())
    }

    // --------------------------- 路径防穿越 ---------------------------

    #[test]
    fn sanitize_relative_path_rejects_traversal() -> TestResult {
        assert_eq!(sanitize_relative_path("")?, PathBuf::new());
        assert_eq!(sanitize_relative_path(".")?, PathBuf::new());
        assert_eq!(
            sanitize_relative_path("notes/a.md")?,
            PathBuf::from("notes/a.md")
        );
        assert_eq!(
            sanitize_relative_path("./notes/./a.md")?,
            PathBuf::from("notes/a.md")
        );

        for bad in [
            "../etc/passwd",
            "notes/../../secret",
            "/etc/passwd",
            "a\\b",
            "a\0b",
        ] {
            assert!(
                sanitize_relative_path(bad).is_err(),
                "越界路径必须被拒绝：{bad:?}"
            );
        }
        let too_long = "a".repeat(MAX_AUTHORIZED_PATH_LEN + 1);
        assert!(matches!(
            sanitize_relative_path(&too_long),
            Err(PathError::TooLong(_))
        ));
        Ok(())
    }

    #[test]
    fn resolve_authorized_path_stays_inside_root() -> TestResult {
        let dir = TempDir::new()?;
        let root = dir.path();

        assert_eq!(resolve_authorized_path(root, "")?, root);
        assert_eq!(
            resolve_authorized_path(root, "notes/a.md")?,
            root.join("notes/a.md")
        );
        assert!(matches!(
            resolve_authorized_path(root, "../outside.md"),
            Err(PathError::ParentTraversal(_))
        ));
        assert!(matches!(
            resolve_authorized_path(root, "/etc/passwd"),
            Err(PathError::Absolute(_))
        ));
        assert!(matches!(
            resolve_authorized_path(&root.join("missing-root"), "a.md"),
            Err(PathError::RootUnavailable(_))
        ));

        assert!(is_path_within(root, &root.join("a/b")));
        assert!(!is_path_within(root, &root.join("../a")));
        assert!(!is_path_within(root, Path::new("/etc")));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn resolve_authorized_path_rejects_symlink_escape() -> TestResult {
        use std::os::unix::fs::symlink;

        let dir = TempDir::new()?;
        let root = dir.path().join("allowed");
        let outside = dir.path().join("outside");
        fs::create_dir_all(&root)?;
        fs::create_dir_all(&outside)?;
        fs::write(outside.join("secret.txt"), b"top secret")?;
        symlink(&outside, root.join("link"))?;

        assert!(matches!(
            resolve_authorized_path(&root, "link/secret.txt"),
            Err(PathError::Outside(_))
        ));
        assert!(matches!(
            resolve_authorized_path(&root, "link"),
            Err(PathError::Outside(_))
        ));
        Ok(())
    }

    // --------------------------- 能力总线 ---------------------------

    #[test]
    fn bus_registers_lists_and_unregisters() -> TestResult {
        let bus = CapabilityBus::new();
        bus.register_plugin(
            &bus_manifest("melody.notes", &["notes.search", "notes.create"]),
            echo_handler(),
        )?;
        bus.register_plugin(
            &bus_manifest("melody.assistant", &["assistant.chat"]),
            echo_handler(),
        )?;

        assert!(bus.is_running("melody.notes")?);
        assert_eq!(bus.running_plugin_count()?, 2);

        let capabilities = bus.list_capabilities();
        let names: Vec<&str> = capabilities
            .iter()
            .map(|capability| capability.qualified_name.as_str())
            .collect();
        assert_eq!(
            names,
            vec![
                "melody.assistant::assistant.chat",
                "melody.notes::notes.create",
                "melody.notes::notes.search"
            ]
        );
        assert_eq!(capabilities[0].plugin_name, "插件 melody.assistant");
        assert_eq!(capabilities[0].title, "assistant.chat");
        assert_eq!(bus.capabilities_of("melody.notes").len(), 2);

        assert!(bus.unregister_plugin("melody.notes")?);
        assert!(!bus.unregister_plugin("melody.notes")?);
        assert!(!bus.is_running("melody.notes")?);
        assert_eq!(bus.list_capabilities().len(), 1);

        assert!(matches!(
            bus.invoke(HOST_CALLER_ID, "melody.notes", "notes.search", "{}"),
            Err(BusError::TargetNotRunning(_))
        ));
        Ok(())
    }

    #[test]
    fn bus_enforces_permissions_and_caller_state() -> TestResult {
        let bus = CapabilityBus::new();
        bus.register_plugin(
            &bus_manifest_with_rules("melody.assistant", &["assistant.chat"], &["melody.notes"]),
            echo_handler(),
        )?;
        bus.register_plugin(
            &bus_manifest("melody.notes", &["notes.search"]),
            echo_handler(),
        )?;
        bus.register_plugin(
            &bus_manifest("melody.secrets", &["secrets.read"]),
            echo_handler(),
        )?;

        let allowed = bus.invoke("melody.assistant", "melody.notes", "notes.search", "{}")?;
        assert_eq!(allowed, "notes.search:{}");

        assert!(matches!(
            bus.invoke("melody.assistant", "melody.secrets", "secrets.read", "{}"),
            Err(BusError::PermissionDenied { .. })
        ));
        // 宿主不受插件白名单约束（宿主本身是权限授予方）。
        assert!(bus
            .invoke(HOST_CALLER_ID, "melody.secrets", "secrets.read", "{}")
            .is_ok());
        // 未注册的调用方没有权限来源。
        assert!(matches!(
            bus.invoke("melody.ghost", "melody.notes", "notes.search", "{}"),
            Err(BusError::CallerNotRunning(_))
        ));
        // 能力未声明。
        assert!(matches!(
            bus.invoke(HOST_CALLER_ID, "melody.notes", "notes.delete", "{}"),
            Err(BusError::CapabilityNotFound { .. })
        ));
        Ok(())
    }

    #[test]
    fn bus_supports_exact_short_and_qualified_invocation() -> TestResult {
        let bus = CapabilityBus::new();
        bus.register_plugin(
            &bus_manifest("melody.notes", &["notes.search"]),
            echo_handler(),
        )?;

        assert_eq!(
            bus.invoke_short(HOST_CALLER_ID, "notes.search", "q")?,
            "notes.search:q"
        );
        assert_eq!(
            bus.invoke_short(HOST_CALLER_ID, "search", "q")?,
            "notes.search:q"
        );
        assert_eq!(
            bus.invoke_qualified(HOST_CALLER_ID, "melody.notes::notes.search", "q")?,
            "notes.search:q"
        );

        bus.register_plugin(
            &bus_manifest("melody.docs", &["notes.search"]),
            echo_handler(),
        )?;
        assert!(matches!(
            bus.invoke_short(HOST_CALLER_ID, "notes.search", "q"),
            Err(BusError::AmbiguousCapability { .. })
        ));
        assert!(matches!(
            bus.invoke_short(HOST_CALLER_ID, "missing.method", "q"),
            Err(BusError::UnknownCapability(_))
        ));
        // 全名调用不受同名影响。
        assert_eq!(
            bus.invoke_qualified(HOST_CALLER_ID, "melody.notes::notes.search", "q")?,
            "notes.search:q"
        );
        Ok(())
    }

    #[test]
    fn bus_depth_limit_breaks_cycles_and_resets() -> TestResult {
        let bus = Arc::new(CapabilityBus::new());

        let weak_a = Arc::downgrade(&bus);
        let handler_a: Arc<dyn CapabilityHandler> =
            Arc::new(move |request: &CapabilityRequest<'_>| {
                let bus = weak_a
                    .upgrade()
                    .ok_or_else(|| BusError::HandlerFailed("能力总线已释放".to_string()))?;
                bus.invoke("melody.a", "melody.b", "b.ping", request.params_json)
            });
        let weak_b = Arc::downgrade(&bus);
        let handler_b: Arc<dyn CapabilityHandler> =
            Arc::new(move |request: &CapabilityRequest<'_>| {
                let bus = weak_b
                    .upgrade()
                    .ok_or_else(|| BusError::HandlerFailed("能力总线已释放".to_string()))?;
                bus.invoke("melody.b", "melody.a", "a.ping", request.params_json)
            });

        bus.register_plugin(
            &bus_manifest_with_rules("melody.a", &["a.ping"], &["*"]),
            handler_a,
        )?;
        bus.register_plugin(
            &bus_manifest_with_rules("melody.b", &["b.ping"], &["*"]),
            handler_b,
        )?;
        bus.register_plugin(&bus_manifest("melody.echo", &["echo.run"]), echo_handler())?;

        assert!(matches!(
            bus.invoke(HOST_CALLER_ID, "melody.a", "a.ping", "{}"),
            Err(BusError::DepthExceeded)
        ));

        // 错误路径必须把线程局部深度计数归零，否则后续调用会被误伤。
        assert_eq!(
            bus.invoke(HOST_CALLER_ID, "melody.echo", "echo.run", "ok")?,
            "echo.run:ok"
        );
        Ok(())
    }

    #[test]
    fn bus_propagates_handler_errors_and_isolates_plugins() -> TestResult {
        let bus = CapabilityBus::new();
        let failing: Arc<dyn CapabilityHandler> = Arc::new(|_: &CapabilityRequest<'_>| {
            Err(BusError::HandlerFailed("插件崩溃".to_string()))
        });
        bus.register_plugin(&bus_manifest("melody.bad", &["bad.run"]), failing)?;
        bus.register_plugin(&bus_manifest("melody.good", &["good.run"]), echo_handler())?;

        assert!(matches!(
            bus.invoke(HOST_CALLER_ID, "melody.bad", "bad.run", "{}"),
            Err(BusError::HandlerFailed(_))
        ));
        assert_eq!(
            bus.invoke(HOST_CALLER_ID, "melody.good", "good.run", "{}")?,
            "good.run:{}"
        );
        Ok(())
    }

    #[test]
    fn bus_rejects_invalid_manifest_registration() {
        let bus = CapabilityBus::new();
        let mut invalid = bus_manifest("melody.bad", &["bad.run"]);
        invalid.navigation.label = String::new();
        assert!(matches!(
            bus.register_plugin(&invalid, echo_handler()),
            Err(BusError::InvalidManifest(_))
        ));
        assert_eq!(bus.running_plugin_count().unwrap_or(0), 0);
    }

    #[test]
    fn bus_is_thread_safe() -> TestResult {
        let bus = Arc::new(CapabilityBus::new());
        bus.register_plugin(&bus_manifest("melody.echo", &["echo.run"]), echo_handler())?;

        let mut handles = Vec::new();
        for worker in 0..4 {
            let bus = Arc::clone(&bus);
            handles.push(std::thread::spawn(move || -> Result<usize, BusError> {
                let mut total = 0;
                for iteration in 0..25 {
                    let params = format!("{worker}-{iteration}");
                    total += bus
                        .invoke(HOST_CALLER_ID, "melody.echo", "echo.run", &params)?
                        .len();
                }
                Ok(total)
            }));
        }
        for handle in handles {
            let total = handle.join().map_err(|_| "工作线程 panic")??;
            assert!(total > 0);
        }
        assert_eq!(bus.running_plugin_count()?, 1);
        Ok(())
    }

    // ----------------------------- 插件市场索引 -----------------------------

    fn sample_index() -> MarketplaceIndex {
        MarketplaceIndex {
            schema_version: MARKETPLACE_SCHEMA_VERSION,
            updated_at: "2026-01-01T00:00:00Z".to_string(),
            plugins: vec![MarketplaceEntry {
                id: "melody.notes".to_string(),
                name: "本地文档库".to_string(),
                version: "1.2.0".to_string(),
                author: "Melody".to_string(),
                description: "纯本地 Markdown 文档库".to_string(),
                icon: "book-open".to_string(),
                icon_url: "https://example.com/notes.svg".to_string(),
                category: "knowledge".to_string(),
                tags: vec!["markdown".to_string(), "笔记".to_string()],
                runtime_tier: Default::default(),
                permissions: PermissionSpec {
                    fs_read: true,
                    fs_write: true,
                    ..PermissionSpec::default()
                },
                homepage: "https://github.com/Lhy723/melody-alpha-plugins".to_string(),
                readme_url: String::new(),
                download_url:
                    "https://github.com/Lhy723/melody-alpha-plugins/releases/notes-1.2.0.zip"
                        .to_string(),
                sha256: "a".repeat(64),
                min_host_version: "0.1.0".to_string(),
            }],
        }
    }

    #[test]
    fn marketplace_index_round_trips_through_json() -> TestResult {
        let index = sample_index();
        let json = serde_json::to_string_pretty(&index)?;
        let parsed: MarketplaceIndex = serde_json::from_str(&json)?;
        assert_eq!(parsed, index);
        // 缺省字段全部有默认值（旧索引 / 手写索引不会解析失败）。
        let minimal: MarketplaceIndex = serde_json::from_str(r#"{"plugins":[]}"#)?;
        assert_eq!(minimal.schema_version, 0);
        assert!(minimal.plugins.is_empty());
        let entry: MarketplaceEntry = serde_json::from_str(r#"{"id":"melody.plain"}"#)?;
        assert_eq!(entry.id, "melody.plain");
        assert!(!entry.permissions.fs_read);
        Ok(())
    }

    #[test]
    fn marketplace_index_normalizes_untrusted_entries() -> TestResult {
        let mut index = MarketplaceIndex {
            schema_version: 0,
            updated_at: String::new(),
            plugins: vec![
                sample_index().plugins.remove(0),
                // 重复 id：只保留首个。
                MarketplaceEntry {
                    id: "melody.notes".to_string(),
                    version: "9.9.9".to_string(),
                    ..MarketplaceEntry::default()
                },
                // 非法 id：直接丢弃（远程索引不可信）。
                MarketplaceEntry {
                    id: "../escape".to_string(),
                    ..MarketplaceEntry::default()
                },
            ],
        };
        index.normalize();
        assert_eq!(index.schema_version, MARKETPLACE_SCHEMA_VERSION);
        assert_eq!(index.plugins.len(), 1);
        assert_eq!(index.plugins[0].version, "1.2.0");
        assert!(index.find("melody.notes").is_some());
        assert!(index.find("../escape").is_none());
        Ok(())
    }

    #[test]
    fn marketplace_install_state_compares_local_and_remote_versions() {
        let mut entry = sample_index().plugins.remove(0);
        assert_eq!(
            install_state_for(&entry, None),
            MarketplaceInstallState::NotInstalled
        );
        assert_eq!(
            install_state_for(&entry, Some("1.2.0")),
            MarketplaceInstallState::Installed
        );
        assert_eq!(
            install_state_for(&entry, Some("1.3.0")),
            MarketplaceInstallState::Installed,
            "本地比市场新时不算「可更新」"
        );
        assert_eq!(
            install_state_for(&entry, Some("1.1.9")),
            MarketplaceInstallState::UpdateAvailable {
                installed: "1.1.9".to_string(),
                available: "1.2.0".to_string(),
            }
        );
        // 两条状态的徽章文案与 key 各不相同。
        assert_eq!(MarketplaceInstallState::NotInstalled.label(), "未安装");
        assert_eq!(MarketplaceInstallState::Installed.key(), "installed");
        assert_ne!(
            MarketplaceInstallState::Installed.key(),
            MarketplaceInstallState::UpdateAvailable {
                installed: String::new(),
                available: String::new(),
            }
            .key()
        );

        // 版本比较：数字段优先，正式版高于同号预发布版，位数不同按补零。
        assert_eq!(compare_versions("1.2.0", "1.1.9"), Ordering::Greater);
        assert_eq!(compare_versions("1.0", "1.0.0"), Ordering::Equal);
        assert_eq!(compare_versions("1.0.0-beta", "1.0.0"), Ordering::Less);
        assert_eq!(compare_versions("2.0.0", "10.0.0"), Ordering::Less);
        entry.version = "2.0".to_string();
        assert_eq!(
            install_state_for(&entry, Some("2.0.0-rc1")),
            MarketplaceInstallState::UpdateAvailable {
                installed: "2.0.0-rc1".to_string(),
                available: "2.0".to_string(),
            }
        );
    }

    const LOCAL_MARKETPLACE_TEST_URL: &str = if cfg!(windows) {
        "file:///C:/Users/demo/index.json"
    } else {
        "file:///tmp/index.json"
    };

    #[test]
    fn marketplace_url_validation_rejects_unsafe_schemes() {
        for allowed in [
            DEFAULT_MARKETPLACE_URL,
            "https://example.com/index.json",
            "http://127.0.0.1:8765/index.json",
            "http://localhost/index.json",
            LOCAL_MARKETPLACE_TEST_URL,
        ] {
            assert_eq!(
                validate_marketplace_url(allowed),
                Ok(allowed),
                "应当允许：{allowed}"
            );
        }
        for rejected in [
            "",
            "   ",
            "javascript:alert(1)",
            "http://example.com/index.json",
            "ftp://example.com/index.json",
            "file://relative/index.json",
            "file://C:relative.json",
            "file://C:",
            "file://",
            "https://",
        ] {
            assert!(
                validate_marketplace_url(rejected).is_err(),
                "应当拒绝：{rejected}"
            );
        }
        assert!(matches!(
            validate_marketplace_url("javascript:alert(1)"),
            Err(MarketplaceUrlError::UnsupportedScheme(_))
        ));

        // 配置层：空串恢复默认源，非法地址不会被写进配置。
        let mut settings = PluginsSettings::default();
        assert_eq!(settings.marketplace_url(), DEFAULT_MARKETPLACE_URL);
        settings
            .set_marketplace_url(LOCAL_MARKETPLACE_TEST_URL)
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(settings.marketplace_url, LOCAL_MARKETPLACE_TEST_URL);
        assert!(settings.set_marketplace_url("javascript:alert(1)").is_err());
        assert_eq!(settings.marketplace_url, LOCAL_MARKETPLACE_TEST_URL);
        settings
            .set_marketplace_url("   ")
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(settings.marketplace_url(), DEFAULT_MARKETPLACE_URL);
    }

    #[test]
    fn parse_file_url_path_normalizes_native_absolute_paths() {
        if cfg!(windows) {
            for (input, expected) in [
                ("/C:/a/b.json", "C:/a/b.json"),
                (r"/C:\a\b.json", r"C:\a\b.json"),
                ("C:/Users/demo/index.json", "C:/Users/demo/index.json"),
                (r"C:\Users\demo\index.json", r"C:\Users\demo\index.json"),
            ] {
                assert_eq!(parse_file_url_path(input), Some(PathBuf::from(expected)));
            }
            assert_eq!(parse_file_url_path("/C:relative.json"), None);
        } else {
            assert_eq!(
                parse_file_url_path("/tmp/index.json"),
                Some(PathBuf::from("/tmp/index.json"))
            );
            assert_eq!(parse_file_url_path("C:/Users/demo/index.json"), None);
        }
        for relative in ["", "relative/index.json", "C:relative.json", "C:"] {
            assert_eq!(parse_file_url_path(relative), None);
        }
    }

    #[test]
    fn legacy_config_picks_up_the_default_marketplace_url() -> TestResult {
        // 旧版 `config.json` 没有 `plugins.marketplace_url` 键：必须零破坏迁移。
        let settings: PluginsSettings = serde_json::from_str(r#"{"enabled":["melody.notes"]}"#)?;
        assert_eq!(settings.marketplace_url(), DEFAULT_MARKETPLACE_URL);
        assert!(settings.is_enabled("melody.notes"));
        // 显式写空串同样回退默认源（用户点了「清空」也不会把市场弄没了）。
        let cleared: PluginsSettings = serde_json::from_str(r#"{"marketplace_url":""}"#)?;
        assert_eq!(cleared.marketplace_url(), DEFAULT_MARKETPLACE_URL);
        // 自定义源原样保留。
        let custom: PluginsSettings = serde_json::from_value(
            serde_json::json!({"marketplace_url": LOCAL_MARKETPLACE_TEST_URL}),
        )?;
        assert_eq!(custom.marketplace_url(), LOCAL_MARKETPLACE_TEST_URL);
        Ok(())
    }

    #[test]
    fn marketplace_default_source_matches_official_plugins_repo() {
        assert_eq!(
            DEFAULT_MARKETPLACE_URL,
            "https://raw.githubusercontent.com/Lhy723/melody-alpha-plugins/main/index.json"
        );
        assert_eq!(
            DEFAULT_MARKETPLACE_URL,
            PluginsSettings::default().marketplace_url()
        );

        // 旧版默认源：读取时解析成新源，归一化时直接把字段迁移过去。
        let mut legacy = PluginsSettings {
            marketplace_url: LEGACY_DEFAULT_MARKETPLACE_URL.to_string(),
            ..PluginsSettings::default()
        };
        assert_eq!(legacy.marketplace_url(), DEFAULT_MARKETPLACE_URL);
        legacy.normalize();
        assert_eq!(legacy.marketplace_url, DEFAULT_MARKETPLACE_URL);

        // 旧配置（含旧默认源）从 JSON 读入后同样迁移。
        let from_json: PluginsSettings = serde_json::from_value(serde_json::json!({
            "marketplace_url": LEGACY_DEFAULT_MARKETPLACE_URL,
        }))
        .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(from_json.marketplace_url(), DEFAULT_MARKETPLACE_URL);

        // 用户自定义的第三方源绝不改写。
        let mut custom = PluginsSettings {
            marketplace_url: "https://example.com/index.json".to_string(),
            ..PluginsSettings::default()
        };
        custom.normalize();
        assert_eq!(custom.marketplace_url, "https://example.com/index.json");
    }

    #[test]
    fn forget_plugin_clears_enable_state_and_authorized_dirs() -> TestResult {
        let dir = TempDir::new()?;
        let mut settings = PluginsSettings::default();
        settings.enable("melody.notes")?;
        settings.grant_dir("melody.notes", dir.path())?;
        settings.disable("melody.other")?;

        assert!(settings.forget_plugin("melody.notes"));
        assert!(!settings.is_enabled("melody.notes"));
        assert!(settings.authorized_dirs_for("melody.notes").is_empty());
        assert!(!settings.enabled.contains(&"melody.notes".to_string()));
        assert!(!settings.forget_plugin("../evil"), "非法 id 必须被拒绝");
        Ok(())
    }

    #[test]
    fn scan_ignores_hidden_work_directories() -> TestResult {
        let dir = TempDir::new()?;
        let root = dir.path();
        write_package(
            root,
            "melody.good",
            &minimal_manifest("melody.good"),
            "plugin.wasm",
            b"\0asm",
        )?;
        // 安装引擎的暂存 / 备份目录点开头：扫描必须完全无视它们。
        fs::create_dir_all(plugins_dir(root).join(".staging-melody.good-123"))?;
        fs::create_dir_all(plugins_dir(root).join(".backup-melody.good"))?;

        let result = scan_plugins(root);
        assert_eq!(result.ids(), vec!["melody.good"]);
        assert!(
            result.rejected.is_empty(),
            "点开头的工作目录不应出现在拒绝列表：{:?}",
            result.rejected
        );
        Ok(())
    }

    #[test]
    fn file_url_marketplace_index_loads_from_disk() -> TestResult {
        let dir = TempDir::new()?;
        let path = dir.path().join("index.json");
        fs::write(&path, serde_json::to_vec_pretty(&sample_index())?)?;

        let url = format!("file://{}", path.display());
        let index = load_marketplace_index(&url)?;
        assert_eq!(index, sample_index());
        assert_eq!(index.schema_version, MARKETPLACE_SCHEMA_VERSION);

        if cfg!(windows) {
            let url_with_drive_root = format!("file:///{}", path.display());
            assert_eq!(
                load_marketplace_index(&url_with_drive_root)?,
                sample_index()
            );
        }

        // 后台入口必须立刻返回并把结果写回接收端（渲染线程绝不阻塞）。
        let received =
            spawn_marketplace_fetch(url.clone()).recv_timeout(Duration::from_secs(8))??;
        assert_eq!(received.plugins.len(), 1);

        // 文件缺失 / JSON 损坏 / 协议非法都要给出可展示的中文错误。
        let missing = load_marketplace_index(&format!(
            "file://{}",
            dir.path().join("missing.json").display()
        ));
        assert!(matches!(missing, Err(MarketplaceError::ReadFile(_))));
        fs::write(&path, b"not json")?;
        assert!(matches!(
            load_marketplace_index(&url),
            Err(MarketplaceError::Parse(_))
        ));
        assert!(matches!(
            load_marketplace_index("https://"),
            Err(MarketplaceError::Url(_))
        ));
        Ok(())
    }

    #[test]
    fn marketplace_index_rejects_oversized_and_newer_schemas() {
        let oversized = vec![b' '; MAX_MARKETPLACE_INDEX_BYTES + 1];
        assert_eq!(
            parse_marketplace_index(&oversized),
            Err(MarketplaceError::TooLarge)
        );

        let newer = serde_json::json!({
            "schema_version": MARKETPLACE_SCHEMA_VERSION + 1,
            "plugins": [],
        });
        assert!(matches!(
            parse_marketplace_index(newer.to_string().as_bytes()),
            Err(MarketplaceError::UnsupportedSchema { .. })
        ));

        // `schema_version` 缺省视为当前版本，条目被 normalize 后可用。
        let minimal = serde_json::json!({ "plugins": [{ "id": "melody.notes" }] });
        let index = parse_marketplace_index(minimal.to_string().as_bytes())
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(index.schema_version, MARKETPLACE_SCHEMA_VERSION);
        assert_eq!(index.plugins.len(), 1);
    }

    /// 起一个只服务一次请求的本地 HTTP 服务，返回 `(url, 服务线程)`。
    ///
    /// 用来验证 `ureq` 的实际接线（状态码映射、响应体上限、UTF-8 JSON 解析），
    /// 同时顺带覆盖「本机回环 `http://` 允许」这条协议白名单。
    fn serve_once(
        status_line: &str,
        body: Vec<u8>,
    ) -> std::io::Result<(String, std::thread::JoinHandle<()>)> {
        use std::io::{BufRead, BufReader, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let status_line = status_line.to_string();
        let handle = std::thread::spawn(move || {
            let Ok((stream, _)) = listener.accept() else {
                return;
            };
            let mut reader = BufReader::new(match stream.try_clone() {
                Ok(clone) => clone,
                Err(_) => return,
            });
            // 读掉请求头（空行结束），否则客户端会等不到响应。
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or_default() > 0 {
                if line == "\r\n" {
                    break;
                }
                line.clear();
            }
            let mut stream = stream;
            let header = format!(
                "{status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(&body);
            let _ = stream.flush();
        });
        Ok((format!("http://127.0.0.1:{port}/index.json"), handle))
    }

    #[test]
    fn marketplace_index_loads_over_loopback_http_and_maps_404() -> TestResult {
        let body = serde_json::to_vec(&sample_index())?;
        let (url, server) = serve_once("HTTP/1.1 200 OK", body)?;
        let index = load_marketplace_index(&url)?;
        assert_eq!(index.plugins.len(), 1);
        assert_eq!(index.plugins[0].id, "melody.notes");
        let _ = server.join();

        // 404 → 明确的中文原因（市场仓库未上线），而不是裸 HTTP 错误。
        let (url, server) = serve_once("HTTP/1.1 404 Not Found", b"not found".to_vec())?;
        let error = load_marketplace_index(&url).err();
        let message = error.map(|error| error.to_string()).unwrap_or_default();
        assert!(
            message.contains("404"),
            "404 必须被翻译成可展示的中文原因：{message}"
        );
        let _ = server.join();

        // 响应体超过 2 MiB 上限 → TooLarge（不把整块 body 读进内存）。
        let oversized = vec![b' '; MAX_MARKETPLACE_INDEX_BYTES + 16];
        let (url, server) = serve_once("HTTP/1.1 200 OK", oversized)?;
        assert_eq!(
            load_marketplace_index(&url),
            Err(MarketplaceError::TooLarge),
            "超过 2 MiB 的响应必须以「索引过大」被拒绝"
        );
        let _ = server.join();
        Ok(())
    }

    #[test]
    fn marketplace_categories_match_chinese_and_english_labels() {
        assert!(MarketplaceCategory::All.matches("anything"));
        assert!(MarketplaceCategory::Knowledge.matches("knowledge"));
        assert!(MarketplaceCategory::Knowledge.matches("知识管理"));
        assert!(MarketplaceCategory::Productivity.matches("productivity"));
        assert!(MarketplaceCategory::Assistant.matches("AI"));
        assert!(MarketplaceCategory::Assistant.matches("ai 助手"));
        assert!(MarketplaceCategory::Developer.matches("开发者"));
        assert!(!MarketplaceCategory::Developer.matches("knowledge"));
        let labels: BTreeSet<&str> = MarketplaceCategory::ALL
            .iter()
            .map(|category| category.label())
            .collect();
        let keys: BTreeSet<&str> = MarketplaceCategory::ALL
            .iter()
            .map(|category| category.key())
            .collect();
        assert_eq!(labels.len(), MarketplaceCategory::ALL.len());
        assert_eq!(keys.len(), MarketplaceCategory::ALL.len());
    }

    // ----------------------------- 插件 README -----------------------------

    #[test]
    fn readme_candidates_prefer_readme_url_then_github_homepage() {
        // 显式 readme_url 永远排第一，且不会重复推导同一条地址。
        let entry = MarketplaceEntry {
            readme_url:
                "https://raw.githubusercontent.com/Lhy723/melody-plugin-notes/main/README.md"
                    .to_string(),
            homepage: "https://github.com/Lhy723/melody-plugin-notes".to_string(),
            ..MarketplaceEntry::default()
        };
        assert_eq!(
            derive_readme_candidates(&entry),
            vec![
                "https://raw.githubusercontent.com/Lhy723/melody-plugin-notes/main/README.md"
                    .to_string(),
                "https://raw.githubusercontent.com/Lhy723/melody-plugin-notes/master/README.md"
                    .to_string(),
            ]
        );

        // 没有 readme_url 时从 GitHub 主页推导 main + master 两个候选。
        let entry = MarketplaceEntry {
            homepage: "https://github.com/Lhy723/melody-plugin-notes/".to_string(),
            ..MarketplaceEntry::default()
        };
        assert_eq!(
            derive_readme_candidates(&entry),
            vec![
                "https://raw.githubusercontent.com/Lhy723/melody-plugin-notes/main/README.md"
                    .to_string(),
                "https://raw.githubusercontent.com/Lhy723/melody-plugin-notes/master/README.md"
                    .to_string(),
            ]
        );

        // `.git` 后缀 / 查询串能正确剥离。
        let entry = MarketplaceEntry {
            homepage: "https://github.com/Lhy723/melody-plugin-notes.git?tab=readme".to_string(),
            ..MarketplaceEntry::default()
        };
        assert_eq!(derive_readme_candidates(&entry).len(), 2);
    }

    #[test]
    fn readme_candidates_reject_untrusted_or_ambiguous_sources() {
        // 非法 readme_url（公网明文 http）被忽略，不能出现在候选里。
        let entry = MarketplaceEntry {
            readme_url: "http://example.com/README.md".to_string(),
            homepage: "https://github.com/Lhy723/melody-plugin-notes".to_string(),
            ..MarketplaceEntry::default()
        };
        let candidates = derive_readme_candidates(&entry);
        assert_eq!(candidates.len(), 2);
        assert!(candidates
            .iter()
            .all(|url| url.starts_with("https://raw.githubusercontent.com/")));

        // 带子路径 / 非 GitHub 主页 / 空主页都不推导。
        for homepage in [
            "https://github.com/Lhy723/melody-plugin-notes/tree/main",
            "https://gitlab.com/Lhy723/melody-plugin-notes",
            "https://github.com/Lhy723",
            "",
        ] {
            let entry = MarketplaceEntry {
                homepage: homepage.to_string(),
                ..MarketplaceEntry::default()
            };
            assert!(
                derive_readme_candidates(&entry).is_empty(),
                "不该从 {homepage} 推导 README"
            );
        }

        // 没有任何可用地址时返回空列表（详情页据此展示「未提供仓库说明」）。
        assert!(derive_readme_candidates(&MarketplaceEntry::default()).is_empty());
    }

    #[test]
    fn readme_candidates_keep_file_urls_for_local_debugging() -> TestResult {
        let dir = TempDir::new()?;
        let path = dir.path().join("README.md");
        fs::write(&path, "# 本地说明")?;
        let url = format!("file://{}", path.display());
        let entry = MarketplaceEntry {
            readme_url: url.clone(),
            ..MarketplaceEntry::default()
        };
        assert_eq!(derive_readme_candidates(&entry), vec![url.clone()]);

        // `file://` 候选直接读本地文件，按顺序回退到第一个存在的。
        let missing = format!("file://{}", dir.path().join("MISSING.md").display());
        assert_eq!(
            load_readme(&[missing, url]).as_deref(),
            Ok("# 本地说明"),
            "第一个候选不存在时应继续尝试下一个"
        );
        Ok(())
    }

    #[test]
    fn readme_loading_enforces_size_limit_and_empty_candidates() -> TestResult {
        assert_eq!(
            load_readme(&[]),
            Err("该插件未提供仓库说明（README）地址".to_string())
        );

        let dir = TempDir::new()?;
        let path = dir.path().join("README.md");
        fs::write(&path, vec![b'a'; MAX_README_BYTES + 1])?;
        let url = format!("file://{}", path.display());
        assert_eq!(
            load_readme(&[url]),
            Err(format!("README 超过 {} KiB 上限", MAX_README_BYTES / 1024))
        );
        Ok(())
    }
}
