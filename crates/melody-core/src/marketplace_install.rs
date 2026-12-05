//! 插件市场一键安装 / 更新 / 卸载引擎。
//!
//! 这一层只做纯 Rust 的文件与网络操作，完全不依赖 GPUI；插件中心通过
//! [`spawn_marketplace_install`] 在后台线程执行，渲染线程永远不会被下载或解压
//! 阻塞。
//!
//! 安全约束（市场索引与安装包都属于**不可信输入**）：
//!
//! - 下载超时 [`MARKETPLACE_DOWNLOAD_TIMEOUT`]、归档上限
//!   [`MAX_PLUGIN_ARCHIVE_BYTES`]（32 MiB）、解压总字节上限
//!   [`MAX_PLUGIN_UNPACKED_BYTES`]（64 MiB）、条目上限
//!   [`MAX_PLUGIN_ARCHIVE_ENTRIES`]（64 个）；
//! - `sha256` 非空时必须是 64 位十六进制，并与下载字节的大小写不敏感摘要比对；
//! - 解压前逐条校验路径：拒绝绝对路径、`..` / `.` 段、反斜杠、NUL、盘符与
//!   符号链接，杜绝 Zip-Slip / Zip-Bomb；
//! - 先解压到 `<config_root>/plugins/.staging-<id>-<nonce>/`（点开头，扫描时
//!   自动忽略），校验清单与入口文件真实落在包内后，再原子替换正式目录；
//! - 更新时把已有的 `settings.json` 复制进暂存目录，用户设置不会被覆盖。

use std::{
    collections::BTreeSet,
    fs,
    io::{Cursor, ErrorKind, Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use melody_plugin_api::{is_safe_relative_path, is_valid_plugin_id, PluginManifest, RuntimeTier};
use sha2::{Digest, Sha256};
use zip::ZipArchive;

use crate::plugin::{
    file_url_rest, parse_file_url_path, plugins_dir, sidecar_platform_key,
    validate_marketplace_url, MarketplaceEntry, MarketplaceUrlError, MAX_PLUGIN_ENTRY_BYTES,
    MAX_PLUGIN_SETTINGS_BYTES, PLUGIN_MANIFEST_FILE_NAME, PLUGIN_SETTINGS_FILE_NAME,
};

/// 单个插件安装包（下载 / 落盘）大小上限：32 MiB。
pub const MAX_PLUGIN_ARCHIVE_BYTES: u64 = 32 * 1024 * 1024;
/// 安装包内允许的最大条目数：64 个。
pub const MAX_PLUGIN_ARCHIVE_ENTRIES: usize = 64;
/// 解压后总字节上限：64 MiB（防 Zip-Bomb）。
pub const MAX_PLUGIN_UNPACKED_BYTES: u64 = 64 * 1024 * 1024;
/// 安装包下载超时（30 秒，覆盖连接 + 读取）。
pub const MARKETPLACE_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30);

/// 下载安装包时单次流式读取的字节数。
pub const MARKETPLACE_DOWNLOAD_CHUNK_BYTES: usize = 32 * 1024;
/// 下载进度上报的最小间隔（节流，避免把界面事件通道刷爆）。
pub const MARKETPLACE_PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

/// 暂存目录名自增序号，保证同一进程内并发安装不会撞名。
static STAGING_SEQUENCE: AtomicU64 = AtomicU64::new(0);

const STAGING_PREFIX: &str = ".staging-";
const BACKUP_PREFIX: &str = ".backup-";

/// 一次安装 / 更新所处的阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallPhase {
    /// 正在下载安装包。
    Downloading,
    /// 正在校验 SHA-256。
    Verifying,
    /// 正在解压到暂存目录。
    Extracting,
    /// 正在原子替换正式目录（激活新版本）。
    Activating,
}

/// 安装 / 更新的进度快照。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InstallProgress {
    /// 当前阶段。
    pub phase: InstallPhase,
    /// 已下载字节数（非下载阶段为 0）。
    pub downloaded_bytes: u64,
    /// 安装包总字节数：响应头 `Content-Length` 或本地文件大小；未知为 `None`。
    pub total_bytes: Option<u64>,
    /// 下载百分比（0–100）；总字节未知时为 `None`。
    pub percent: Option<f32>,
}

impl InstallProgress {
    /// 只标记阶段（字节进度归零）。
    pub fn at_phase(phase: InstallPhase) -> Self {
        Self {
            phase,
            downloaded_bytes: 0,
            total_bytes: None,
            percent: None,
        }
    }

    /// 下载阶段的进度快照；`total_bytes` 已知时顺带算出百分比。
    pub fn downloading(downloaded_bytes: u64, total_bytes: Option<u64>) -> Self {
        let percent = total_bytes
            .filter(|total| *total > 0)
            .map(|total| (downloaded_bytes as f32 / total as f32 * 100.).clamp(0., 100.));
        Self {
            phase: InstallPhase::Downloading,
            downloaded_bytes,
            total_bytes,
            percent,
        }
    }
}

/// 后台安装线程通过通道上报的事件。
#[derive(Debug)]
pub enum InstallEvent {
    /// 阶段 / 下载进度更新。
    Progress(InstallProgress),
    /// 安装结束（成功或失败）；写完这一条后通道即关闭。
    Finished(Result<MarketplaceInstallOutcome, MarketplaceInstallError>),
}

/// 一次成功安装 / 更新的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarketplaceInstallOutcome {
    /// 插件 id。
    pub plugin_id: String,
    /// 新安装的版本（来自包内 `plugin.toml`，不是索引声明）。
    pub version: String,
    /// 是否替换了已存在的插件目录（即这是一次更新）。
    pub replaced: bool,
    /// 是否保留了用户已有的 `settings.json`。
    pub preserved_settings: bool,
}

/// 安装 / 更新 / 卸载失败的原因（全部可直接展示给用户）。
#[derive(Debug, thiserror::Error)]
pub enum MarketplaceInstallError {
    /// 插件 id 非法。
    #[error("插件 id 非法：`{0}`")]
    InvalidPluginId(String),
    /// 市场条目没有下载地址。
    #[error("插件 `{0}` 的索引条目缺少下载地址，暂时无法安装")]
    MissingDownloadUrl(String),
    /// 下载地址协议不受支持。
    #[error(transparent)]
    Url(#[from] MarketplaceUrlError),
    /// `sha256` 字段格式非法。
    #[error("插件安装包 SHA-256 非法：`{0}`（必须是 64 位十六进制）")]
    InvalidSha256(String),
    /// 下载失败（网络 / 404 / 超时 / 本地文件）。
    #[error("下载插件安装包失败：{0}")]
    Download(String),
    /// 归档超过 32 MiB。
    #[error("插件安装包超过 {MAX_PLUGIN_ARCHIVE_BYTES} 字节上限")]
    ArchiveTooLarge,
    /// SHA-256 比对失败。
    #[error("插件安装包 SHA-256 不匹配：期望 {expected}，实际 {actual}")]
    Sha256Mismatch {
        /// 索引声明的摘要。
        expected: String,
        /// 实际下载字节的摘要。
        actual: String,
    },
    /// ZIP 结构非法。
    #[error("插件安装包不是合法的 ZIP：{0}")]
    InvalidArchive(String),
    /// 条目数量超限。
    #[error("插件安装包条目过多（上限 {MAX_PLUGIN_ARCHIVE_ENTRIES} 个）")]
    TooManyEntries,
    /// 解压总字节超限。
    #[error("插件安装包解压后超过 {MAX_PLUGIN_UNPACKED_BYTES} 字节上限")]
    UnpackedTooLarge,
    /// 包内路径不安全（Zip-Slip / 绝对路径 / 反斜杠 / NUL / 符号链接）。
    #[error("插件安装包包含不安全路径：`{0}`")]
    UnsafeArchivePath(String),
    /// 包内缺少 `plugin.toml`。
    #[error("插件安装包缺少 plugin.toml")]
    MissingManifest,
    /// 清单解析失败。
    #[error("插件清单非法：{0}")]
    Manifest(String),
    /// 包内清单 id 与索引不一致。
    #[error("插件清单 id `{found}` 与市场条目 id `{expected}` 不一致")]
    ManifestIdMismatch {
        /// 市场条目声明的 id。
        expected: String,
        /// 包内清单里的 id。
        found: String,
    },
    /// 入口路径非法。
    #[error("插件入口路径非法：`{0}`")]
    UnsafeEntry(String),
    /// 入口文件缺失或为空。
    #[error("插件入口文件缺失或为空：{0}")]
    MissingEntry(String),
    /// 入口文件过大。
    #[error("插件入口文件过大：{size} 字节（上限 {MAX_PLUGIN_ENTRY_BYTES}）")]
    EntryTooLarge {
        /// 实际字节数。
        size: u64,
    },
    /// 旁路插件（`runtime_tier = "sidecar"`）入口缺失或非法。
    ///
    /// 单独一个变体，避免「只带 `bin/worker`、不带 `plugin.wasm`」的包被误诊成
    /// 「插件入口文件缺失」而让用户以为是 WASM 入口没打进去。
    #[error("旁路插件入口缺失或非法：{0}")]
    SidecarEntry(String),
    /// 本地文件操作失败。
    #[error("插件安装写入失败：{0}")]
    Io(String),
    /// 卸载失败。
    #[error("卸载插件失败：{0}")]
    Uninstall(String),
    /// 后台安装线程启动失败。
    #[error("插件安装后台线程启动失败：{0}")]
    Thread(String),
}

fn io_error(action: &str, path: &Path, source: std::io::Error) -> MarketplaceInstallError {
    MarketplaceInstallError::Io(format!("{action} {}：{source}", path.display()))
}

// ---------------------------------------------------------------------------
// 公开入口
// ---------------------------------------------------------------------------

/// 从市场条目安装 / 更新一个插件（**阻塞**，必须在后台线程调用）。
///
/// 流程：校验 id / 下载地址 / SHA-256 → 下载（30s、32 MiB）→ 校验摘要 →
/// 解压到点开头的暂存目录（Zip-Slip / Zip-Bomb 防线）→ 校验清单与入口 →
/// 保留用户 `settings.json` → 原子替换 `<config_root>/plugins/<id>/`。
///
/// 失败时正式目录保持原样；任何情况下都不会留下半成品。
pub fn install_marketplace_plugin(
    config_root: &Path,
    entry: &MarketplaceEntry,
) -> Result<MarketplaceInstallOutcome, MarketplaceInstallError> {
    install_marketplace_plugin_with_progress(config_root, entry, &mut |_| {})
}

/// [`install_marketplace_plugin`] 的带进度版本：每进入一个阶段 / 每过一段下载
/// 时间就回调一次 [`InstallProgress`]。回调运行在调用方线程上，绝不能做重活。
fn install_marketplace_plugin_with_progress(
    config_root: &Path,
    entry: &MarketplaceEntry,
    report: &mut dyn FnMut(InstallProgress),
) -> Result<MarketplaceInstallOutcome, MarketplaceInstallError> {
    if !is_valid_plugin_id(&entry.id) {
        return Err(MarketplaceInstallError::InvalidPluginId(entry.id.clone()));
    }
    if entry.download_url.trim().is_empty() {
        return Err(MarketplaceInstallError::MissingDownloadUrl(
            entry.id.clone(),
        ));
    }
    let url = validate_marketplace_url(&entry.download_url)?;
    let expected_sha256 = normalize_sha256(&entry.sha256)?;

    let archive = download_archive(url, report)?;
    if archive.is_empty() {
        return Err(MarketplaceInstallError::InvalidArchive(
            "安装包内容为空".to_string(),
        ));
    }
    report(InstallProgress::at_phase(InstallPhase::Verifying));
    if let Some(expected) = expected_sha256 {
        let actual = sha256_hex(&archive);
        if !actual.eq_ignore_ascii_case(&expected) {
            return Err(MarketplaceInstallError::Sha256Mismatch { expected, actual });
        }
    }

    let root = plugins_dir(config_root);
    fs::create_dir_all(&root).map_err(|error| io_error("创建插件目录失败：", &root, error))?;
    let staging = root.join(format!("{STAGING_PREFIX}{}-{}", entry.id, unique_nonce()));
    if let Err(error) = fs::create_dir(&staging) {
        return Err(io_error("创建暂存目录失败：", &staging, error));
    }

    let result = install_into_staging(&archive, &root, &staging, entry, report);
    if result.is_err() {
        // 失败时清掉暂存目录；正式目录由 place_package 负责回滚。
        let _ = fs::remove_dir_all(&staging);
    }
    result
}

/// 安装 / 更新的**非阻塞**入口：立刻返回接收端，结果由后台线程写入。
///
/// 线程启动失败时接收端也会收到一条明确错误，调用方不会永远等下去。
pub fn spawn_marketplace_install(
    config_root: impl Into<PathBuf>,
    entry: MarketplaceEntry,
) -> mpsc::Receiver<Result<MarketplaceInstallOutcome, MarketplaceInstallError>> {
    let (sender, receiver) = mpsc::channel();
    let config_root = config_root.into();
    let thread_sender = sender.clone();
    let spawned = std::thread::Builder::new()
        .name("melody-marketplace-install".to_string())
        .spawn(move || {
            let _ = thread_sender.send(install_marketplace_plugin(&config_root, &entry));
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "插件安装线程启动失败");
        let _ = sender.send(Err(MarketplaceInstallError::Thread(error.to_string())));
    }
    receiver
}

/// 带实时进度上报的**非阻塞**安装入口。
///
/// 后台线程依次写入 [`InstallEvent::Progress`]（下载节流上报，随后
/// `Verifying` / `Extracting` / `Activating`），最后写入唯一一条
/// [`InstallEvent::Finished`] 并关闭通道。线程启动失败时同样会收到一条
/// `Finished(Err(Thread))`，界面不会永远停在「正在安装」。
pub fn spawn_marketplace_install_with_progress(
    config_root: impl Into<PathBuf>,
    entry: MarketplaceEntry,
) -> mpsc::Receiver<InstallEvent> {
    let (sender, receiver) = mpsc::channel();
    let config_root = config_root.into();
    let thread_sender = sender.clone();
    let spawned = std::thread::Builder::new()
        .name("melody-marketplace-install".to_string())
        .spawn(move || {
            let mut report = |progress: InstallProgress| {
                let _ = thread_sender.send(InstallEvent::Progress(progress));
            };
            let result =
                install_marketplace_plugin_with_progress(&config_root, &entry, &mut report);
            let _ = thread_sender.send(InstallEvent::Finished(result));
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "插件安装线程启动失败");
        let _ = sender.send(InstallEvent::Finished(Err(
            MarketplaceInstallError::Thread(error.to_string()),
        )));
    }
    receiver
}

/// 删除 `<config_root>/plugins/<plugin_id>/`（**阻塞**，调用方必须先停用并
/// 卸载运行中的 WASM 实例，释放文件句柄）。
///
/// 只接受合法插件 id、只删除插件目录的**直接子目录**；符号链接与越界路径
/// 一律拒绝。返回被删除的目录路径。
pub fn uninstall_plugin(
    config_root: &Path,
    plugin_id: &str,
) -> Result<PathBuf, MarketplaceInstallError> {
    if !is_valid_plugin_id(plugin_id) {
        return Err(MarketplaceInstallError::InvalidPluginId(
            plugin_id.to_string(),
        ));
    }
    let root = plugins_dir(config_root);
    let target = root.join(plugin_id);
    let metadata = match fs::symlink_metadata(&target) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Err(MarketplaceInstallError::Uninstall(format!(
                "插件目录不存在：{}",
                target.display()
            )));
        }
        Err(error) => return Err(io_error("读取插件目录失败：", &target, error)),
    };
    if metadata.file_type().is_symlink() {
        return Err(MarketplaceInstallError::Uninstall(format!(
            "插件目录不能是符号链接：{}",
            target.display()
        )));
    }
    if !metadata.is_dir() {
        return Err(MarketplaceInstallError::Uninstall(format!(
            "插件路径不是目录：{}",
            target.display()
        )));
    }

    // 纵深防御：真实路径必须是 plugins 根目录的直接子目录。
    let canonical_root =
        fs::canonicalize(&root).map_err(|error| io_error("解析插件根目录失败：", &root, error))?;
    let canonical_target = fs::canonicalize(&target)
        .map_err(|error| io_error("解析插件目录失败：", &target, error))?;
    if canonical_target.parent() != Some(canonical_root.as_path()) {
        return Err(MarketplaceInstallError::Uninstall(format!(
            "插件目录越界，拒绝删除：{}",
            canonical_target.display()
        )));
    }

    fs::remove_dir_all(&canonical_target)
        .map_err(|error| io_error("删除插件目录失败：", &canonical_target, error))?;
    Ok(target)
}

// ---------------------------------------------------------------------------
// 安装实现
// ---------------------------------------------------------------------------

fn install_into_staging(
    archive_bytes: &[u8],
    root: &Path,
    staging: &Path,
    entry: &MarketplaceEntry,
    report: &mut dyn FnMut(InstallProgress),
) -> Result<MarketplaceInstallOutcome, MarketplaceInstallError> {
    report(InstallProgress::at_phase(InstallPhase::Extracting));
    let mut archive = ZipArchive::new(Cursor::new(archive_bytes))
        .map_err(|error| MarketplaceInstallError::InvalidArchive(error.to_string()))?;
    let members = plan_archive(&mut archive, &entry.id)?;
    extract_members(&mut archive, &members, staging)?;
    let version = validate_staged_package(staging, &entry.id)?;

    report(InstallProgress::at_phase(InstallPhase::Activating));
    let target = root.join(&entry.id);
    let preserved_settings = preserve_user_settings(&target, staging);
    let replaced = place_package(root, staging, &entry.id)?;
    Ok(MarketplaceInstallOutcome {
        plugin_id: entry.id.clone(),
        version,
        replaced,
        preserved_settings,
    })
}

/// 归档里的一个条目（已完成路径校验与顶层目录剥离）。
struct ArchiveMember {
    /// 在 ZIP 里的下标。
    index: usize,
    /// 原始条目名（错误信息用）。
    name: String,
    /// 相对插件包根目录的路径；顶层目录条目为空。
    path: PathBuf,
    /// 是否目录条目。
    is_dir: bool,
}

/// 校验全部条目并计算剥离顶层 `<id>/` 之后的相对路径。
fn plan_archive(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    plugin_id: &str,
) -> Result<Vec<ArchiveMember>, MarketplaceInstallError> {
    if archive.len() > MAX_PLUGIN_ARCHIVE_ENTRIES {
        return Err(MarketplaceInstallError::TooManyEntries);
    }

    let mut members = Vec::with_capacity(archive.len());
    let mut declared_total: u64 = 0;
    for index in 0..archive.len() {
        let file = archive
            .by_index(index)
            .map_err(|error| MarketplaceInstallError::InvalidArchive(error.to_string()))?;
        let name = file.name().to_string();
        let is_dir = file.is_dir() || name.ends_with('/');
        let components = archive_path_components(&name)?;

        if !is_dir {
            if let Some(mode) = file.unix_mode() {
                let file_type = mode & 0o170000;
                // 0 表示未设置：按普通文件处理。只接受普通文件与目录。
                if file_type != 0 && file_type != 0o100000 && file_type != 0o040000 {
                    return Err(MarketplaceInstallError::UnsafeArchivePath(name));
                }
            }
            declared_total = declared_total
                .checked_add(file.size())
                .ok_or(MarketplaceInstallError::UnpackedTooLarge)?;
            if declared_total > MAX_PLUGIN_UNPACKED_BYTES {
                return Err(MarketplaceInstallError::UnpackedTooLarge);
            }
        }

        members.push(ArchiveMember {
            index,
            name,
            path: PathBuf::new(),
            is_dir,
        });
        // components 暂存在 members 里会多一个字段；直接在这里算路径更省。
        if let Some(member) = members.last_mut() {
            member.path = join_components(&components);
        }
    }

    let has_root_manifest = members.iter().any(|member| {
        !member.is_dir
            && member.path == Path::new(PLUGIN_MANIFEST_FILE_NAME)
            && member.path.components().count() == 1
    });
    let strip_top_dir = if has_root_manifest {
        false
    } else {
        // 单层同名目录包：所有条目都必须位于 `<id>/` 之下。
        let mut all_under_id = !members.is_empty();
        for member in &members {
            let first = member
                .path
                .components()
                .next()
                .and_then(|component| match component {
                    std::path::Component::Normal(name) => name.to_str(),
                    _ => None,
                });
            if first != Some(plugin_id) {
                all_under_id = false;
                break;
            }
        }
        if !all_under_id {
            return Err(MarketplaceInstallError::MissingManifest);
        }
        true
    };

    if strip_top_dir {
        for member in &mut members {
            let stripped: PathBuf = member
                .path
                .components()
                .skip(1)
                .map(|component| component.as_os_str())
                .collect();
            if stripped.as_os_str().is_empty() && !member.is_dir {
                return Err(MarketplaceInstallError::UnsafeArchivePath(
                    member.name.clone(),
                ));
            }
            member.path = stripped;
        }
    }

    // 剥离后必须有根级 plugin.toml，且不允许重复文件条目。
    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
    let mut root_manifest = false;
    for member in &members {
        if member.is_dir || member.path.as_os_str().is_empty() {
            continue;
        }
        if member.path == Path::new(PLUGIN_MANIFEST_FILE_NAME) {
            root_manifest = true;
        }
        if !seen.insert(member.path.clone()) {
            return Err(MarketplaceInstallError::InvalidArchive(format!(
                "安装包包含重复条目：{}",
                member.path.display()
            )));
        }
    }
    if !root_manifest {
        return Err(MarketplaceInstallError::MissingManifest);
    }
    Ok(members)
}

/// 把 ZIP 条目名拆成安全的相对路径段。
///
/// 拒绝：空名、NUL、反斜杠、绝对路径、Windows 盘符、`:`（NTFS 数据流）、
/// 空段、`.` 与 `..`。目录条目末尾的 `/` 允许。
fn archive_path_components(name: &str) -> Result<Vec<String>, MarketplaceInstallError> {
    let unsafe_name = || MarketplaceInstallError::UnsafeArchivePath(name.to_string());
    if name.is_empty() || name.contains('\0') || name.contains('\\') || name.contains(':') {
        return Err(unsafe_name());
    }
    if name.starts_with('/') {
        return Err(unsafe_name());
    }
    let trimmed = name.strip_suffix('/').unwrap_or(name);
    if trimmed.is_empty() {
        return Err(unsafe_name());
    }
    let mut components = Vec::new();
    for segment in trimmed.split('/') {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.len() > 255
            || segment.ends_with(' ')
        {
            return Err(unsafe_name());
        }
        components.push(segment.to_string());
    }
    Ok(components)
}

fn join_components(components: &[String]) -> PathBuf {
    let mut path = PathBuf::new();
    for component in components {
        path.push(component);
    }
    path
}

/// 把条目内容写到暂存目录，边写边统计真实解压字节（防伪造的头部尺寸）。
fn extract_members(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    members: &[ArchiveMember],
    staging: &Path,
) -> Result<(), MarketplaceInstallError> {
    let mut written: u64 = 0;
    let mut buffer = [0u8; 64 * 1024];

    for member in members {
        if member.is_dir || member.path.as_os_str().is_empty() {
            continue;
        }
        let mut file = archive
            .by_index(member.index)
            .map_err(|error| MarketplaceInstallError::InvalidArchive(error.to_string()))?;
        let target = staging.join(&member.path);
        if !target.starts_with(staging) {
            return Err(MarketplaceInstallError::UnsafeArchivePath(
                member.name.clone(),
            ));
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| io_error("创建插件子目录失败：", parent, error))?;
        }
        let mut output = fs::File::create(&target)
            .map_err(|error| io_error("写入插件文件失败：", &target, error))?;
        loop {
            let read = file
                .read(&mut buffer)
                .map_err(|error| MarketplaceInstallError::InvalidArchive(error.to_string()))?;
            if read == 0 {
                break;
            }
            written = written.saturating_add(read as u64);
            if written > MAX_PLUGIN_UNPACKED_BYTES {
                return Err(MarketplaceInstallError::UnpackedTooLarge);
            }
            output
                .write_all(&buffer[..read])
                .map_err(|error| io_error("写入插件文件失败：", &target, error))?;
        }
        output
            .flush()
            .map_err(|error| io_error("写入插件文件失败：", &target, error))?;
    }
    Ok(())
}

/// 按清单的运行时档位选出要校验的入口相对路径。
///
/// 与 `crate::plugin::load_plugin_package` 的选择规则保持一致：WASM 档只看
/// `entry`；旁路档优先命中当前平台的 `<os>-<arch>` 键，未命中（或当前平台不在
/// 支持列表里）时回退 `entry`。回退失败由入口校验报错，错误文案会点明是旁路
/// 入口问题。
fn select_entry_relative(manifest: &PluginManifest) -> (&str, Option<&str>) {
    if manifest.runtime_tier != RuntimeTier::Sidecar {
        return (manifest.entry.as_str(), None);
    }
    let Some(platform_key) = sidecar_platform_key() else {
        return (manifest.entry.as_str(), None);
    };
    match manifest.sidecar_entries.get_key_value(&platform_key) {
        Some((key, path)) => (path.as_str(), Some(key.as_str())),
        None => (manifest.entry.as_str(), None),
    }
}

/// 校验包内选中的入口文件：普通文件、非符号链接、非空、不超过
/// [`MAX_PLUGIN_ENTRY_BYTES`]，且 canonicalize 后的真实路径落在包内。
///
/// WASM 与旁路两档共用这一份校验（不复制第二套规则）；区别只在错误文案：
/// WASM 档沿用 `UnsafeEntry` / `MissingEntry` / `EntryTooLarge`，旁路档统一报
/// [`MarketplaceInstallError::SidecarEntry`]。
fn validate_package_entry(
    staging: &Path,
    relative: &str,
    tier: RuntimeTier,
) -> Result<(), MarketplaceInstallError> {
    let sidecar = tier == RuntimeTier::Sidecar;
    // 旁路档换成专门的错误变体；WASM 档保留原有变体，行为不变。
    let sidecar_or = |detail: String, wasm: MarketplaceInstallError| {
        if sidecar {
            MarketplaceInstallError::SidecarEntry(detail)
        } else {
            wasm
        }
    };

    if !is_safe_relative_path(relative) {
        return Err(sidecar_or(
            format!("`{relative}` 不是包内安全相对路径"),
            MarketplaceInstallError::UnsafeEntry(relative.to_string()),
        ));
    }

    let entry_path = staging.join(relative);
    let display = entry_path.display().to_string();
    let metadata = fs::symlink_metadata(&entry_path).map_err(|_| {
        sidecar_or(
            format!("`{display}` 不存在"),
            MarketplaceInstallError::MissingEntry(display.clone()),
        )
    })?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(sidecar_or(
            format!("`{display}` 不是普通文件（不允许符号链接）"),
            MarketplaceInstallError::MissingEntry(display),
        ));
    }
    if metadata.len() == 0 {
        return Err(sidecar_or(
            format!("`{display}` 是空文件"),
            MarketplaceInstallError::MissingEntry(display),
        ));
    }
    if metadata.len() > MAX_PLUGIN_ENTRY_BYTES {
        return Err(sidecar_or(
            format!(
                "`{display}` 为 {} 字节，超过 {MAX_PLUGIN_ENTRY_BYTES} 字节上限",
                metadata.len()
            ),
            MarketplaceInstallError::EntryTooLarge {
                size: metadata.len(),
            },
        ));
    }

    // 纵深防御：入口真实路径必须落在包内。
    let canonical_staging = fs::canonicalize(staging)
        .map_err(|error| io_error("解析暂存目录失败：", staging, error))?;
    let canonical_entry = fs::canonicalize(&entry_path)
        .map_err(|error| io_error("解析插件入口失败：", &entry_path, error))?;
    if !canonical_entry.starts_with(&canonical_staging) {
        return Err(sidecar_or(
            format!("`{display}` 的真实路径不在插件包内"),
            MarketplaceInstallError::UnsafeEntry(relative.to_string()),
        ));
    }
    Ok(())
}

/// 校验暂存目录是一份合法插件包，返回清单里的版本号。
fn validate_staged_package(
    staging: &Path,
    plugin_id: &str,
) -> Result<String, MarketplaceInstallError> {
    let manifest_path = staging.join(PLUGIN_MANIFEST_FILE_NAME);
    let metadata = fs::symlink_metadata(&manifest_path).map_err(|error| {
        if error.kind() == ErrorKind::NotFound {
            MarketplaceInstallError::MissingManifest
        } else {
            io_error("读取插件清单失败：", &manifest_path, error)
        }
    })?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(MarketplaceInstallError::MissingManifest);
    }
    let text = fs::read_to_string(&manifest_path)
        .map_err(|error| io_error("读取插件清单失败：", &manifest_path, error))?;
    let manifest = PluginManifest::from_toml(&text)
        .map_err(|error| MarketplaceInstallError::Manifest(error.to_string()))?;
    if manifest.id != plugin_id {
        return Err(MarketplaceInstallError::ManifestIdMismatch {
            expected: plugin_id.to_string(),
            found: manifest.id,
        });
    }

    // 按档位选入口：WASM 只认 `entry`；旁路优先平台键、缺键回退 `entry`。
    // 这样「只带 bin/worker 的旁路包」不会再因为缺 plugin.wasm 被拒。
    let (entry_relative, platform_key) = select_entry_relative(&manifest);
    if let Some(key) = platform_key {
        tracing::debug!(
            plugin = %manifest.id,
            platform_key = %key,
            entry = %entry_relative,
            "按平台键校验旁路插件入口"
        );
    }
    validate_package_entry(staging, entry_relative, manifest.runtime_tier)?;
    Ok(manifest.version)
}

/// 更新时把用户已有的 `settings.json` 复制进暂存目录。
fn preserve_user_settings(target: &Path, staging: &Path) -> bool {
    let settings = target.join(PLUGIN_SETTINGS_FILE_NAME);
    let Ok(metadata) = fs::symlink_metadata(&settings) else {
        return false;
    };
    if metadata.file_type().is_symlink()
        || !metadata.is_file()
        || metadata.len() > MAX_PLUGIN_SETTINGS_BYTES as u64
    {
        return false;
    }
    fs::copy(&settings, staging.join(PLUGIN_SETTINGS_FILE_NAME)).is_ok()
}

/// 原子落位：旧目录先移到 `.backup-<id>`，失败时回滚。
fn place_package(
    root: &Path,
    staging: &Path,
    plugin_id: &str,
) -> Result<bool, MarketplaceInstallError> {
    let target = root.join(plugin_id);
    let backup = root.join(format!("{BACKUP_PREFIX}{plugin_id}"));

    let existed = match fs::symlink_metadata(&target) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                return Err(MarketplaceInstallError::Io(format!(
                    "插件目录不是普通目录，拒绝覆盖：{}",
                    target.display()
                )));
            }
            true
        }
        Err(error) if error.kind() == ErrorKind::NotFound => false,
        Err(error) => return Err(io_error("读取插件目录失败：", &target, error)),
    };

    // 清理上一次崩溃可能留下的备份目录。
    if fs::symlink_metadata(&backup).is_ok() {
        fs::remove_dir_all(&backup)
            .map_err(|error| io_error("清理旧备份目录失败：", &backup, error))?;
    }

    if existed {
        fs::rename(&target, &backup)
            .map_err(|error| io_error("备份旧插件目录失败：", &target, error))?;
        if let Err(error) = fs::rename(staging, &target) {
            // 回滚：旧目录必须回到原位，暂存目录留给调用方清理。
            let _ = fs::rename(&backup, &target);
            return Err(io_error("替换插件目录失败：", &target, error));
        }
        if let Err(error) = fs::remove_dir_all(&backup) {
            // 备份清理失败不影响安装结果，只是留下一个点开头的临时目录。
            tracing::warn!(path = %backup.display(), %error, "清理插件备份目录失败");
        }
    } else if let Err(error) = fs::rename(staging, &target) {
        return Err(io_error("落位插件目录失败：", &target, error));
    }
    Ok(existed)
}

// ---------------------------------------------------------------------------
// 下载与摘要
// ---------------------------------------------------------------------------

fn download_archive(
    url: &str,
    report: &mut dyn FnMut(InstallProgress),
) -> Result<Vec<u8>, MarketplaceInstallError> {
    if let Some(rest) = file_url_rest(url) {
        let path = parse_file_url_path(rest).ok_or_else(|| {
            MarketplaceInstallError::Url(MarketplaceUrlError::RelativeFilePath(url.to_string()))
        })?;
        let metadata = fs::metadata(&path).map_err(|error| {
            MarketplaceInstallError::Download(format!("{}：{error}", path.display()))
        })?;
        let total = metadata.len();
        if total > MAX_PLUGIN_ARCHIVE_BYTES {
            return Err(MarketplaceInstallError::ArchiveTooLarge);
        }
        let mut file = fs::File::open(&path).map_err(|error| {
            MarketplaceInstallError::Download(format!("{}：{error}", path.display()))
        })?;
        report(InstallProgress::downloading(0, Some(total)));
        let mut bytes = Vec::with_capacity(total.min(MAX_PLUGIN_ARCHIVE_BYTES) as usize);
        read_stream(&mut file, Some(total), &mut bytes, report, |error| {
            MarketplaceInstallError::Download(format!("{}：{error}", path.display()))
        })?;
        return Ok(bytes);
    }

    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(MARKETPLACE_DOWNLOAD_TIMEOUT))
        .timeout_recv_body(Some(MARKETPLACE_DOWNLOAD_TIMEOUT))
        .build()
        .new_agent();
    let mut response = agent
        .get(url)
        .call()
        .map_err(|error| MarketplaceInstallError::Download(describe_download_error(&error)))?;
    // `Content-Length` 优先；chunked / close-delimited 响应没有总字节数，界面
    // 会退化成不确定态进度条。
    let total = response.body().content_length();
    if let Some(total) = total {
        if total > MAX_PLUGIN_ARCHIVE_BYTES {
            return Err(MarketplaceInstallError::ArchiveTooLarge);
        }
    }
    report(InstallProgress::downloading(0, total));
    let mut reader = response
        .body_mut()
        .with_config()
        .limit(MAX_PLUGIN_ARCHIVE_BYTES + 1)
        .reader();
    let mut bytes = Vec::new();
    read_stream(&mut reader, total, &mut bytes, report, |error| {
        let error = ureq::Error::from(error);
        MarketplaceInstallError::Download(describe_download_error(&error))
    })?;
    Ok(bytes)
}

/// 分块流式读取安装包：32 KiB 一块，读到超过 32 MiB 立刻拒绝；进度按
/// [`MARKETPLACE_PROGRESS_INTERVAL`] 节流上报，首尾两帧一定会发。
fn read_stream(
    reader: &mut impl Read,
    total_bytes: Option<u64>,
    bytes: &mut Vec<u8>,
    report: &mut dyn FnMut(InstallProgress),
    describe: impl Fn(std::io::Error) -> MarketplaceInstallError,
) -> Result<(), MarketplaceInstallError> {
    let mut buffer = [0u8; MARKETPLACE_DOWNLOAD_CHUNK_BYTES];
    let mut downloaded: u64 = 0;
    let mut last_report = Instant::now();
    loop {
        let read = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) => return Err(describe(error)),
        };
        downloaded = downloaded.saturating_add(read as u64);
        if downloaded > MAX_PLUGIN_ARCHIVE_BYTES {
            return Err(MarketplaceInstallError::ArchiveTooLarge);
        }
        bytes.extend_from_slice(&buffer[..read]);
        if last_report.elapsed() >= MARKETPLACE_PROGRESS_INTERVAL {
            report(InstallProgress::downloading(downloaded, total_bytes));
            last_report = Instant::now();
        }
    }
    report(InstallProgress::downloading(downloaded, total_bytes));
    Ok(())
}

fn describe_download_error(error: &ureq::Error) -> String {
    match error {
        ureq::Error::StatusCode(code) if *code == 404 => {
            "下载地址返回 404（安装包不存在或已被移除）".to_string()
        }
        ureq::Error::StatusCode(code) => format!("下载地址返回 HTTP {code}"),
        ureq::Error::Timeout(_) => format!(
            "下载超时（上限 {} 秒）",
            MARKETPLACE_DOWNLOAD_TIMEOUT.as_secs()
        ),
        other => other.to_string(),
    }
}

/// 校验并归一化索引里的 `sha256`：空串表示不校验，否则必须是 64 位十六进制。
fn normalize_sha256(value: &str) -> Result<Option<String>, MarketplaceInstallError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() != 64 || !trimmed.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(MarketplaceInstallError::InvalidSha256(trimmed.to_string()));
    }
    Ok(Some(trimmed.to_ascii_lowercase()))
}

/// 计算字节的 SHA-256（小写十六进制，无额外依赖）。
fn sha256_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(bytes);
    let mut output = String::with_capacity(64);
    for byte in digest {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

fn unique_nonce() -> String {
    let sequence = STAGING_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    format!("{nanos:x}{sequence:x}")
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead, BufReader},
        net::TcpListener,
        path::Path,
        thread::JoinHandle,
    };

    use melody_plugin_api::RuntimeTier;

    use crate::plugin::{
        load_plugin_package, plugins_dir, sidecar_platform_key, PLUGIN_MANIFEST_FILE_NAME,
    };
    use tempfile::TempDir;
    use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

    use super::{
        install_marketplace_plugin, sha256_hex, spawn_marketplace_install_with_progress,
        uninstall_plugin, InstallEvent, InstallPhase, InstallProgress, MarketplaceEntry,
        MarketplaceInstallError, MAX_PLUGIN_ARCHIVE_ENTRIES,
    };
    // 只有 `#[cfg(unix)]` 的暂存校验用例直接调它，Windows 上避免 unused import。
    #[cfg(unix)]
    use super::validate_staged_package;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const PLUGIN_ID: &str = "melody.notes";

    fn manifest_text(id: &str, version: &str) -> String {
        format!(
            "id = \"{id}\"\nname = \"插件 {id}\"\nversion = \"{version}\"\n\n[navigation]\nlabel = \"{id}\"\n"
        )
    }

    /// 构造一份 `runtime_tier = "sidecar"` 的清单；`entries` 为空时只留空表。
    fn sidecar_manifest_text(id: &str, version: &str, entries: &[(&str, &str)]) -> String {
        let mut text = format!(
            "id = \"{id}\"\nname = \"旁路 {id}\"\nversion = \"{version}\"\nruntime_tier = \"sidecar\"\n\n[navigation]\nlabel = \"{id}\"\n\n[sidecar_entries]\n"
        );
        for (key, path) in entries {
            text.push_str(&format!("\"{key}\" = \"{path}\"\n"));
        }
        text
    }

    fn zip_bytes(entries: &[(&str, &[u8])]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let mut writer = ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .unix_permissions(0o644);
        for (name, data) in entries {
            if name.ends_with('/') {
                writer.add_directory(*name, options)?;
            } else {
                writer.start_file(*name, options)?;
                std::io::Write::write_all(&mut writer, data)?;
            }
        }
        let cursor = writer.finish()?;
        Ok(cursor.into_inner())
    }

    fn write_archive(
        root: &Path,
        name: &str,
        entries: &[(&str, &[u8])],
    ) -> Result<(String, String), Box<dyn std::error::Error>> {
        let bytes = zip_bytes(entries)?;
        let path = root.join(name);
        std::fs::write(&path, &bytes)?;
        Ok((format!("file://{}", path.display()), sha256_hex(&bytes)))
    }

    fn entry(id: &str, url: &str, sha256: Option<&str>) -> MarketplaceEntry {
        MarketplaceEntry {
            id: id.to_string(),
            name: format!("插件 {id}"),
            version: "1.0.0".to_string(),
            download_url: url.to_string(),
            sha256: sha256.unwrap_or_default().to_string(),
            ..MarketplaceEntry::default()
        }
    }

    /// 断言安装失败并取回错误（workspace 开了 `clippy::unwrap_used`）。
    fn install_failure(root: &Path, entry: &MarketplaceEntry) -> MarketplaceInstallError {
        match install_marketplace_plugin(root, entry) {
            Ok(outcome) => panic!("安装必须失败，但成功了：{outcome:?}"),
            Err(error) => error,
        }
    }

    /// 断言暂存目录校验失败并取回错误。
    ///
    /// 仅被 `#[cfg(unix)]` 的符号链接逃逸用例使用，这里必须同条件裁掉，
    /// 否则 Windows 上会成为 dead_code（`-D warnings` 直接失败）。
    #[cfg(unix)]
    fn staging_failure(staging: &Path) -> MarketplaceInstallError {
        match validate_staged_package(staging, PLUGIN_ID) {
            Ok(version) => panic!("校验必须失败，但通过了：{version}"),
            Err(error) => error,
        }
    }

    /// 起一个只服务一次请求的本地 HTTP 服务，返回 `(url, 服务线程)`。
    fn serve_once(body: Vec<u8>) -> std::io::Result<(String, JoinHandle<()>)> {
        use std::io::Write;

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let handle = std::thread::spawn(move || {
            let Ok((stream, _)) = listener.accept() else {
                return;
            };
            let mut reader = BufReader::new(match stream.try_clone() {
                Ok(clone) => clone,
                Err(_) => return,
            });
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or_default() > 0 {
                if line == "\r\n" {
                    break;
                }
                line.clear();
            }
            let mut stream = stream;
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(&body);
            let _ = stream.flush();
        });
        Ok((format!("http://127.0.0.1:{port}/plugin.zip"), handle))
    }

    #[test]
    fn flat_zip_installs_from_file_url_and_loopback_http() -> TestResult {
        let manifest = manifest_text(PLUGIN_ID, "1.0.0");
        let flat: Vec<(&str, &[u8])> = vec![
            (PLUGIN_MANIFEST_FILE_NAME, manifest.as_bytes()),
            ("plugin.wasm", b"\0asm-flat"),
        ];
        let bytes = zip_bytes(&flat)?;

        // 1) file://
        let dir = TempDir::new()?;
        let path = dir.path().join("flat.zip");
        std::fs::write(&path, &bytes)?;
        let file_entry = entry(
            PLUGIN_ID,
            &format!("file://{}", path.display()),
            Some(&sha256_hex(&bytes)),
        );
        let outcome = install_marketplace_plugin(dir.path(), &file_entry)?;
        assert_eq!(outcome.plugin_id, PLUGIN_ID);
        assert_eq!(outcome.version, "1.0.0");
        assert!(!outcome.replaced);
        let loaded = load_plugin_package(&plugins_dir(dir.path()).join(PLUGIN_ID))?;
        assert_eq!(loaded.manifest.id, PLUGIN_ID);

        // 2) 本机回环 http://
        let dir = TempDir::new()?;
        let (url, server) = serve_once(bytes)?;
        let http_entry = entry(PLUGIN_ID, &url, None);
        let outcome = install_marketplace_plugin(dir.path(), &http_entry)?;
        assert_eq!(outcome.version, "1.0.0");
        let _ = server.join();
        let loaded = load_plugin_package(&plugins_dir(dir.path()).join(PLUGIN_ID))?;
        assert_eq!(loaded.manifest.id, PLUGIN_ID);
        Ok(())
    }

    #[test]
    fn single_directory_zip_installs_from_file_url_and_loopback_http() -> TestResult {
        let manifest = manifest_text(PLUGIN_ID, "1.1.0");
        let nested: Vec<(&str, &[u8])> = vec![
            ("melody.notes/", b""),
            ("melody.notes/plugin.toml", manifest.as_bytes()),
            ("melody.notes/plugin.wasm", b"\0asm-nested"),
        ];
        let bytes = zip_bytes(&nested)?;

        let dir = TempDir::new()?;
        let path = dir.path().join("nested.zip");
        std::fs::write(&path, &bytes)?;
        let file_entry = entry(
            PLUGIN_ID,
            &format!("file://{}", path.display()),
            Some(&sha256_hex(&bytes)),
        );
        let outcome = install_marketplace_plugin(dir.path(), &file_entry)?;
        assert_eq!(outcome.version, "1.1.0");
        assert!(plugins_dir(dir.path())
            .join(PLUGIN_ID)
            .join(PLUGIN_MANIFEST_FILE_NAME)
            .is_file());

        let dir = TempDir::new()?;
        let (url, server) = serve_once(bytes)?;
        let http_entry = entry(PLUGIN_ID, &url, None);
        let outcome = install_marketplace_plugin(dir.path(), &http_entry)?;
        assert_eq!(outcome.version, "1.1.0");
        let _ = server.join();
        assert!(plugins_dir(dir.path())
            .join(PLUGIN_ID)
            .join("plugin.wasm")
            .is_file());
        Ok(())
    }

    #[test]
    fn sidecar_package_installs_with_only_the_platform_entry() -> TestResult {
        let Some(platform_key) = sidecar_platform_key() else {
            // 不在 macOS / Windows / Linux 上（理论上不会发生）：跳过平台键用例。
            return Ok(());
        };
        let dir = TempDir::new()?;
        let manifest =
            sidecar_manifest_text(PLUGIN_ID, "2.0.0", &[(platform_key.as_str(), "bin/worker")]);
        let entries: Vec<(&str, &[u8])> = vec![
            (PLUGIN_MANIFEST_FILE_NAME, manifest.as_bytes()),
            ("bin/worker", b"\x7fELF-fake-sidecar"),
        ];
        let (url, sha) = write_archive(dir.path(), "sidecar.zip", &entries)?;
        let outcome = install_marketplace_plugin(dir.path(), &entry(PLUGIN_ID, &url, Some(&sha)))?;

        assert_eq!(outcome.version, "2.0.0");
        let installed = plugins_dir(dir.path()).join(PLUGIN_ID);
        assert!(installed.join("bin").join("worker").is_file());
        // 包里本来就没有 plugin.wasm：安装期不应该再要求它。
        assert!(!installed.join("plugin.wasm").exists());
        let loaded = load_plugin_package(&installed)?;
        assert_eq!(loaded.manifest.runtime_tier, RuntimeTier::Sidecar);
        assert!(loaded.entry_path.ends_with("worker"));
        Ok(())
    }

    #[test]
    fn sidecar_package_falls_back_to_manifest_entry_when_platform_key_missing() -> TestResult {
        let dir = TempDir::new()?;
        // 空 sidecar_entries：当前平台没有键，按规则回退 manifest.entry。
        let manifest = sidecar_manifest_text(PLUGIN_ID, "2.1.0", &[]);
        let entries: Vec<(&str, &[u8])> = vec![
            (PLUGIN_MANIFEST_FILE_NAME, manifest.as_bytes()),
            ("plugin.wasm", b"\0asm-fallback"),
        ];
        let (url, sha) = write_archive(dir.path(), "sidecar-fallback.zip", &entries)?;
        let outcome = install_marketplace_plugin(dir.path(), &entry(PLUGIN_ID, &url, Some(&sha)))?;

        assert_eq!(outcome.version, "2.1.0");
        let installed = plugins_dir(dir.path()).join(PLUGIN_ID);
        assert!(installed.join("plugin.wasm").is_file());
        let loaded = load_plugin_package(&installed)?;
        assert!(loaded.entry_path.ends_with("plugin.wasm"));
        Ok(())
    }

    #[test]
    fn sidecar_package_without_any_entry_is_rejected() -> TestResult {
        let dir = TempDir::new()?;
        // 既没有平台键、也没有 entry 指向的文件：两侧都缺，安装必须拒绝。
        let manifest = sidecar_manifest_text(PLUGIN_ID, "2.2.0", &[]);
        let entries: Vec<(&str, &[u8])> = vec![(PLUGIN_MANIFEST_FILE_NAME, manifest.as_bytes())];
        let (url, sha) = write_archive(dir.path(), "sidecar-empty.zip", &entries)?;
        let error = install_failure(dir.path(), &entry(PLUGIN_ID, &url, Some(&sha)));

        assert!(
            matches!(&error, MarketplaceInstallError::SidecarEntry(detail) if detail.contains("plugin.wasm")),
            "旁路包缺入口应报 SidecarEntry，实际：{error}"
        );
        assert!(
            error.to_string().contains("旁路插件入口缺失或非法"),
            "错误文案应点明旁路入口，实际：{error}"
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn sidecar_entry_escaping_the_package_is_rejected() -> TestResult {
        let Some(platform_key) = sidecar_platform_key() else {
            return Ok(());
        };
        let dir = TempDir::new()?;
        let staging = dir.path().join("staging");
        std::fs::create_dir_all(staging.join("bin"))?;
        let manifest =
            sidecar_manifest_text(PLUGIN_ID, "2.3.0", &[(platform_key.as_str(), "bin/worker")]);
        std::fs::write(staging.join(PLUGIN_MANIFEST_FILE_NAME), manifest)?;

        // 平台键指向的真实文件在包外：包里放一个指向它的符号链接。
        let outside = dir.path().join("outside-binary");
        std::fs::write(&outside, b"\x7fELF-outside")?;
        std::os::unix::fs::symlink(&outside, staging.join("bin").join("worker"))?;

        let error = staging_failure(&staging);
        assert!(
            matches!(error, MarketplaceInstallError::SidecarEntry(_)),
            "平台键指向包外应报 SidecarEntry，实际：{error}"
        );
        Ok(())
    }

    #[test]
    fn update_preserves_user_settings() -> TestResult {
        let dir = TempDir::new()?;
        let root = dir.path();

        let v1_manifest = manifest_text(PLUGIN_ID, "1.0.0");
        let (url, sha) = write_archive(
            root,
            "v1.zip",
            &[
                (PLUGIN_MANIFEST_FILE_NAME, v1_manifest.as_bytes()),
                ("plugin.wasm", b"\0asm-v1"),
            ],
        )?;
        install_marketplace_plugin(root, &entry(PLUGIN_ID, &url, Some(&sha)))?;

        let package = plugins_dir(root).join(PLUGIN_ID);
        let settings = package.join("settings.json");
        std::fs::write(&settings, r#"{"title":"我的配置"}"#.as_bytes())?;

        let v2_manifest = manifest_text(PLUGIN_ID, "1.1.0");
        let (url, sha) = write_archive(
            root,
            "v2.zip",
            &[
                (PLUGIN_MANIFEST_FILE_NAME, v2_manifest.as_bytes()),
                ("plugin.wasm", b"\0asm-v2"),
            ],
        )?;
        let outcome = install_marketplace_plugin(root, &entry(PLUGIN_ID, &url, Some(&sha)))?;
        assert_eq!(outcome.version, "1.1.0");
        assert!(outcome.replaced);
        assert!(outcome.preserved_settings);
        assert_eq!(
            std::fs::read_to_string(&settings)?,
            r#"{"title":"我的配置"}"#
        );
        assert_eq!(std::fs::read(package.join("plugin.wasm"))?, b"\0asm-v2");
        assert_eq!(load_plugin_package(&package)?.manifest.version, "1.1.0");
        Ok(())
    }

    #[test]
    fn rejected_installs_keep_the_existing_package_intact() -> TestResult {
        let dir = TempDir::new()?;
        let root = dir.path();
        let manifest = manifest_text(PLUGIN_ID, "1.0.0");
        let (url, sha) = write_archive(
            root,
            "v1.zip",
            &[
                (PLUGIN_MANIFEST_FILE_NAME, manifest.as_bytes()),
                ("plugin.wasm", b"\0asm-original"),
            ],
        )?;
        install_marketplace_plugin(root, &entry(PLUGIN_ID, &url, Some(&sha)))?;
        let package = plugins_dir(root).join(PLUGIN_ID);
        std::fs::write(package.join("settings.json"), br#"{"keep":true}"#)?;

        let v2_manifest = manifest_text(PLUGIN_ID, "2.0.0");
        let (v2_url, _v2_sha) = write_archive(
            root,
            "v2.zip",
            &[
                (PLUGIN_MANIFEST_FILE_NAME, v2_manifest.as_bytes()),
                ("plugin.wasm", b"\0asm-v2"),
            ],
        )?;

        // SHA-256 不匹配。
        let wrong_sha = "0".repeat(64);
        let error = install_marketplace_plugin(root, &entry(PLUGIN_ID, &v2_url, Some(&wrong_sha)))
            .err()
            .ok_or("SHA-256 不匹配必须被拒绝")?;
        assert!(matches!(
            error,
            MarketplaceInstallError::Sha256Mismatch { .. }
        ));

        // Zip-Slip：`../evil` 必须被拒绝。
        let slip = zip_bytes(&[
            (PLUGIN_MANIFEST_FILE_NAME, v2_manifest.as_bytes()),
            ("plugin.wasm", b"\0asm-v2"),
            ("../evil.txt", b"pwned"),
        ])?;
        let slip_path = root.join("slip.zip");
        std::fs::write(&slip_path, &slip)?;
        let error = install_marketplace_plugin(
            root,
            &entry(
                PLUGIN_ID,
                &format!("file://{}", slip_path.display()),
                Some(&sha256_hex(&slip)),
            ),
        )
        .err()
        .ok_or("Zip-Slip 必须被拒绝")?;
        assert!(matches!(
            error,
            MarketplaceInstallError::UnsafeArchivePath(_)
        ));
        assert!(!plugins_dir(root).join("evil.txt").exists());
        assert!(!root.join("evil.txt").exists());

        // 包内清单 id 与条目不一致。
        let other_manifest = manifest_text("melody.other", "2.0.0");
        let (other_url, other_sha) = write_archive(
            root,
            "other.zip",
            &[
                (PLUGIN_MANIFEST_FILE_NAME, other_manifest.as_bytes()),
                ("plugin.wasm", b"\0asm-other"),
            ],
        )?;
        let error =
            install_marketplace_plugin(root, &entry(PLUGIN_ID, &other_url, Some(&other_sha)))
                .err()
                .ok_or("manifest.id 不匹配必须被拒绝")?;
        assert!(matches!(
            error,
            MarketplaceInstallError::ManifestIdMismatch { .. }
        ));

        // 三次失败之后，原安装包与用户设置必须原封不动。
        assert_eq!(
            std::fs::read(package.join("plugin.wasm"))?,
            b"\0asm-original"
        );
        assert_eq!(
            std::fs::read_to_string(package.join("settings.json"))?,
            r#"{"keep":true}"#
        );
        assert_eq!(load_plugin_package(&package)?.manifest.version, "1.0.0");
        Ok(())
    }

    #[test]
    fn malformed_sha_and_url_are_rejected_before_download() -> TestResult {
        let dir = TempDir::new()?;
        let root = dir.path();
        // `file:///tmp/x.zip` 只在 Unix 上是绝对路径：Windows 会先被判成非法地址，
        // 走不到 SHA 校验分支。这里用临时目录拼出本平台合法的归档地址。
        let archive_url = format!("file://{}", root.join("x.zip").display());
        let error = install_marketplace_plugin(root, &entry(PLUGIN_ID, &archive_url, Some("xyz")))
            .err()
            .ok_or("非法 SHA-256 必须被拒绝")?;
        assert!(matches!(error, MarketplaceInstallError::InvalidSha256(_)));

        let error =
            install_marketplace_plugin(root, &entry(PLUGIN_ID, "javascript:alert(1)", None))
                .err()
                .ok_or("非法协议必须被拒绝")?;
        assert!(matches!(error, MarketplaceInstallError::Url(_)));

        let error = install_marketplace_plugin(root, &entry("../evil", &archive_url, None))
            .err()
            .ok_or("非法插件 id 必须被拒绝")?;
        assert!(matches!(error, MarketplaceInstallError::InvalidPluginId(_)));
        Ok(())
    }

    #[test]
    fn archive_with_too_many_entries_is_rejected() -> TestResult {
        let dir = TempDir::new()?;
        let manifest = manifest_text(PLUGIN_ID, "1.0.0");
        let mut entries: Vec<(String, Vec<u8>)> = vec![
            (PLUGIN_MANIFEST_FILE_NAME.to_string(), manifest.into_bytes()),
            ("plugin.wasm".to_string(), b"\0asm".to_vec()),
        ];
        for index in 0..MAX_PLUGIN_ARCHIVE_ENTRIES {
            entries.push((format!("extra-{index}.txt"), Vec::new()));
        }
        let refs: Vec<(&str, &[u8])> = entries
            .iter()
            .map(|(name, data)| (name.as_str(), data.as_slice()))
            .collect();
        let bytes = zip_bytes(&refs)?;
        let path = dir.path().join("many.zip");
        std::fs::write(&path, &bytes)?;
        let error = install_marketplace_plugin(
            dir.path(),
            &entry(
                PLUGIN_ID,
                &format!("file://{}", path.display()),
                Some(&sha256_hex(&bytes)),
            ),
        )
        .err()
        .ok_or("条目超限必须被拒绝")?;
        assert!(matches!(error, MarketplaceInstallError::TooManyEntries));
        Ok(())
    }

    #[test]
    fn uninstall_plugin_removes_the_package_and_rejects_bad_ids() -> TestResult {
        let dir = TempDir::new()?;
        let root = dir.path();
        let manifest = manifest_text(PLUGIN_ID, "1.0.0");
        let (url, sha) = write_archive(
            root,
            "v1.zip",
            &[
                (PLUGIN_MANIFEST_FILE_NAME, manifest.as_bytes()),
                ("plugin.wasm", b"\0asm"),
            ],
        )?;
        install_marketplace_plugin(root, &entry(PLUGIN_ID, &url, Some(&sha)))?;
        let package = plugins_dir(root).join(PLUGIN_ID);
        assert!(package.is_dir());

        let removed = uninstall_plugin(root, PLUGIN_ID)?;
        assert_eq!(removed, package);
        assert!(!package.exists());

        // 再次卸载：明确错误。
        assert!(matches!(
            uninstall_plugin(root, PLUGIN_ID),
            Err(MarketplaceInstallError::Uninstall(_))
        ));
        for bad in ["", "../evil", "a/b", ".hidden", "UPPER"] {
            assert!(matches!(
                uninstall_plugin(root, bad),
                Err(MarketplaceInstallError::InvalidPluginId(_))
            ));
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn uninstall_refuses_symlinked_package_directories() -> TestResult {
        use std::os::unix::fs::symlink;

        let dir = TempDir::new()?;
        let root = dir.path();
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&outside)?;
        std::fs::create_dir_all(plugins_dir(root))?;
        symlink(&outside, plugins_dir(root).join(PLUGIN_ID))?;

        let error = uninstall_plugin(root, PLUGIN_ID)
            .err()
            .ok_or("符号链接必须被拒绝")?;
        assert!(matches!(error, MarketplaceInstallError::Uninstall(_)));
        assert!(outside.exists());
        Ok(())
    }

    #[test]
    fn install_thread_returns_result_through_channel() -> TestResult {
        let dir = TempDir::new()?;
        let root = dir.path();
        let manifest = manifest_text(PLUGIN_ID, "1.0.0");
        let (url, sha) = write_archive(
            root,
            "v1.zip",
            &[
                (PLUGIN_MANIFEST_FILE_NAME, manifest.as_bytes()),
                ("plugin.wasm", b"\0asm"),
            ],
        )?;
        let outcome = super::spawn_marketplace_install(root, entry(PLUGIN_ID, &url, Some(&sha)))
            .recv_timeout(std::time::Duration::from_secs(10))??;
        assert_eq!(outcome.plugin_id, PLUGIN_ID);
        Ok(())
    }

    /// 收完整个事件流（直到唯一的 `Finished`），带超时防止挂死。
    fn collect_install_events(
        receiver: std::sync::mpsc::Receiver<InstallEvent>,
    ) -> Result<Vec<InstallEvent>, Box<dyn std::error::Error>> {
        let mut events = Vec::new();
        loop {
            let event = receiver.recv_timeout(std::time::Duration::from_secs(10))?;
            let finished = matches!(event, InstallEvent::Finished(_));
            events.push(event);
            if finished {
                break;
            }
        }
        Ok(events)
    }

    #[test]
    fn progress_events_report_known_size_and_phase_order() -> TestResult {
        let dir = TempDir::new()?;
        let root = dir.path();
        let manifest = manifest_text(PLUGIN_ID, "1.2.0");
        let flat: Vec<(&str, &[u8])> = vec![
            (PLUGIN_MANIFEST_FILE_NAME, manifest.as_bytes()),
            ("plugin.wasm", b"\0asm-progress"),
        ];
        let bytes = zip_bytes(&flat)?;
        let path = root.join("progress.zip");
        std::fs::write(&path, &bytes)?;
        let archive_entry = entry(
            PLUGIN_ID,
            &format!("file://{}", path.display()),
            Some(&sha256_hex(&bytes)),
        );

        let events =
            collect_install_events(spawn_marketplace_install_with_progress(root, archive_entry))?;

        // 阶段严格按 下载 → 校验 → 解压 → 激活 推进（同一阶段的多次上报合并）。
        let mut phases = Vec::new();
        for event in &events {
            if let InstallEvent::Progress(progress) = event {
                if phases.last() != Some(&progress.phase) {
                    phases.push(progress.phase);
                }
            }
        }
        assert_eq!(
            phases,
            vec![
                InstallPhase::Downloading,
                InstallPhase::Verifying,
                InstallPhase::Extracting,
                InstallPhase::Activating,
            ]
        );

        // file:// 大小已知：首帧 0 / 总长，末帧应恰好等于总长且百分比 100。
        let downloads: Vec<&InstallProgress> = events
            .iter()
            .filter_map(|event| match event {
                InstallEvent::Progress(progress) if progress.phase == InstallPhase::Downloading => {
                    Some(progress)
                }
                _ => None,
            })
            .collect();
        let first = downloads.first().ok_or("缺少下载进度事件")?;
        assert_eq!(first.downloaded_bytes, 0);
        assert_eq!(first.total_bytes, Some(bytes.len() as u64));
        let last = downloads.last().ok_or("缺少下载完成事件")?;
        assert_eq!(last.downloaded_bytes, bytes.len() as u64);
        assert_eq!(last.total_bytes, Some(bytes.len() as u64));
        assert_eq!(last.percent, Some(100.0));

        // 事件流的最后一条必须是唯一的 Finished(Ok)。
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, InstallEvent::Finished(_)))
                .count(),
            1
        );
        match events.last() {
            Some(InstallEvent::Finished(Ok(outcome))) => {
                assert_eq!(outcome.plugin_id, PLUGIN_ID);
                assert_eq!(outcome.version, "1.2.0");
            }
            other => return Err(format!("事件流结尾必须是成功回执：{other:?}").into()),
        }
        assert!(plugins_dir(root)
            .join(PLUGIN_ID)
            .join(PLUGIN_MANIFEST_FILE_NAME)
            .is_file());
        Ok(())
    }

    #[test]
    fn progress_stream_reports_failure_as_finished_error() -> TestResult {
        let dir = TempDir::new()?;
        let root = dir.path();
        let manifest = manifest_text(PLUGIN_ID, "1.0.0");
        let bytes = zip_bytes(&[
            (PLUGIN_MANIFEST_FILE_NAME, manifest.as_bytes()),
            ("plugin.wasm", b"\0asm"),
        ])?;
        let path = root.join("bad-sha.zip");
        std::fs::write(&path, &bytes)?;
        let archive_entry = entry(
            PLUGIN_ID,
            &format!("file://{}", path.display()),
            Some(&"0".repeat(64)),
        );

        let events =
            collect_install_events(spawn_marketplace_install_with_progress(root, archive_entry))?;
        let downloads = events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    InstallEvent::Progress(InstallProgress {
                        phase: InstallPhase::Downloading,
                        ..
                    })
                )
            })
            .count();
        assert!(downloads > 0, "下载进度必须在失败前上报");
        assert!(events.iter().any(|event| matches!(
            event,
            InstallEvent::Progress(InstallProgress {
                phase: InstallPhase::Verifying,
                ..
            })
        )));
        match events.last() {
            Some(InstallEvent::Finished(Err(MarketplaceInstallError::Sha256Mismatch {
                ..
            }))) => {}
            other => return Err(format!("事件流结尾必须是 SHA-256 失败：{other:?}").into()),
        }
        assert!(!plugins_dir(root).join(PLUGIN_ID).exists());
        Ok(())
    }

    #[test]
    fn install_progress_tracks_percent_and_unknown_totals() {
        let half = InstallProgress::downloading(512, Some(1024));
        assert_eq!(half.phase, InstallPhase::Downloading);
        assert_eq!(half.percent, Some(50.0));

        let unknown = InstallProgress::downloading(512, None);
        assert_eq!(unknown.percent, None);
        assert_eq!(unknown.total_bytes, None);

        let zero = InstallProgress::downloading(0, Some(0));
        assert_eq!(zero.percent, None);

        let extracting = InstallProgress::at_phase(InstallPhase::Extracting);
        assert_eq!(extracting.downloaded_bytes, 0);
        assert_eq!(extracting.percent, None);
    }

    #[test]
    fn sha256_hex_matches_known_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
