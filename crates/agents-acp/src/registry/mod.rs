//! 内置 Agent 预设注册表与自定义 ACP Agent。
//!
//! 目标不是「列一堆名字」，而是让 UI 能直接拿来做三件事：
//! 1. **启动**：`AgentPreset::launch_command()` 给出可执行的程序 + 参数；
//! 2. **检测**：`AgentPreset::resolved_program()` 在本机 PATH 上找命令，
//!    找不到就是「未安装」，找到了再跑 `--version` 就是「版本不符/正常」；
//! 3. **说明**：`website` / `docs_url` / `distribution.summary()` 给设置页做
//!    「怎么装」的可复制提示。
//!
//! 预设里的命令是**默认值**，不是硬编码：用户可以改命令、参数、环境变量
//! （`CustomAgentSpec`），也可以在预设之上覆写（`register_custom` 同 id 覆盖，
//! 用于「我把 claude 装在了自定义路径」这种场景）。
//!
//! # 与 docs/01 / Kettu 的关系
//!
//! docs/01 列出 19 个内置 Agent，之后补到 27 个；本表再对齐 Kettu 目录里
//! 50 个内置 harness 中有明确 ACP 启动命令/包的条目，总数 55 个，保证 id
//! 唯一、命令互不相同。启动命令与包名均来自各项目公开的 ACP 入口或 Kettu
//! 源码，`docs_url` 指向官方仓库/文档 —— 命令对不上时用户能一眼查证并就地改。

mod distribution;

use std::collections::{BTreeMap, HashMap};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use distribution::{Distribution, DistributionKind};

use crate::error::{AcpError, AcpResult};
use crate::process::LaunchCommand;

/// 一条可执行的「获取/安装」命令（程序 + 参数）。
///
/// 只做结构化表达，不拼 shell：真正执行请直接用 `program` / `args` 调
/// [`std::process::Command`]，避免包名里的引号、空格被二次解释。
/// [`Self::display`] 只用于界面展示与复制。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallCommand {
    /// 程序名（`npx` / `uvx` / 可执行文件名）。
    pub program: String,
    /// 参数。
    pub args: Vec<String>,
}

impl InstallCommand {
    /// 构造一条命令。
    pub fn new(
        program: impl Into<String>,
        args: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            program: program.into(),
            args: args.into_iter().map(Into::into).collect(),
        }
    }

    /// 一行展示（空格分隔，不做 shell 转义）。
    pub fn display(&self) -> String {
        let mut parts = Vec::with_capacity(self.args.len() + 1);
        parts.push(self.program.clone());
        parts.extend(self.args.iter().cloned());
        parts.join(" ")
    }
}

/// 一个内置（或内置被覆写后）的 Agent 预设。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentPreset {
    /// 稳定 id（数据库 `sessions.agent_id` 存的就是它）。
    pub id: String,
    /// 展示名。
    pub name: String,
    /// 一句话描述。
    pub description: String,
    /// 启动命令（空串表示「由 distribution 推导」）。
    #[serde(default)]
    pub command: String,
    /// 启动参数。
    #[serde(default)]
    pub args: Vec<String>,
    /// 额外环境变量。
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// 分发方式。
    pub distribution: Distribution,
    /// 官网。
    #[serde(default)]
    pub website: String,
    /// 文档/仓库地址。
    #[serde(default)]
    pub docs_url: String,
}

impl AgentPreset {
    /// 启动命令：显式 `command` 优先，否则按 distribution 推导（npx/uvx）。
    pub fn launch_command(&self) -> LaunchCommand {
        let mut command = if self.command.trim().is_empty() {
            self.distribution.launch_command()
        } else {
            LaunchCommand::new(self.command.clone(), self.args.clone())
        };
        for (key, value) in &self.env {
            command.env.insert(key.clone(), value.clone());
        }
        // 显式 command 时 distribution 的 args 不再叠加：两者同时存在时，
        // `command` + `args` 就是完整命令行，叠加会重复参数。
        command
    }

    /// 用于「是否已安装」检测的程序名：显式 command 优先，否则是分发包名。
    pub fn program_name(&self) -> &str {
        if self.command.trim().is_empty() {
            self.distribution.package.as_str()
        } else {
            self.command.as_str()
        }
    }

    /// 指定版本的受管安装目录（`<root>/<id>/<version>`）。
    ///
    /// 只有「npx + 已知入口名 + 没有显式 command」的预设支持受管安装；其它
    /// 分发仍走原启动路径。
    pub fn managed_install_dir_for(&self, root: &Path, version: &str) -> Option<PathBuf> {
        if self.distribution.kind != DistributionKind::Npx || !self.command.trim().is_empty() {
            return None;
        }
        self.distribution.bin.as_deref()?;
        Some(root.join(&self.id).join(version))
    }

    /// 注册表 pin 的版本的安装目录；没有 pin 时返回 `None`。
    pub fn managed_install_dir(&self, root: &Path) -> Option<PathBuf> {
        let version = self.distribution.version.as_deref()?;
        self.managed_install_dir_for(root, version)
    }

    /// 已完整安装（二进制存在）的版本列表，按版本从旧到新排序。
    ///
    /// 更新会装进新版本目录、旧目录保留；启动时取最高版本，回滚只需删掉
    /// 新目录。
    pub fn managed_versions(&self, root: &Path) -> Vec<String> {
        if self.distribution.kind != DistributionKind::Npx || !self.command.trim().is_empty() {
            return Vec::new();
        }
        let Some(bin) = self.distribution.bin.as_deref() else {
            return Vec::new();
        };
        let Ok(entries) = std::fs::read_dir(root.join(&self.id)) else {
            return Vec::new();
        };
        let mut versions: Vec<String> = entries
            .flatten()
            .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
            .filter(|entry| managed_bin_path(&entry.path(), bin).is_file())
            .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
            .collect();
        versions.sort_by(|left, right| version_cmp(left, right));
        versions
    }

    /// 受管安装的最高版本（安装不完整时返回 `None`）。
    pub fn managed_version(&self, root: &Path) -> Option<String> {
        self.managed_versions(root).pop()
    }

    /// 最高版本受管安装的可执行文件路径（`node_modules/.bin/<bin>`）。
    pub fn managed_bin(&self, root: &Path) -> Option<PathBuf> {
        let version = self.managed_version(root)?;
        let bin = self.distribution.bin.as_deref()?;
        Some(managed_bin_path(&root.join(&self.id).join(version), bin))
    }

    /// 把启动命令改写成受管安装里的可执行文件；未安装时原样返回。
    ///
    /// 只对 npx 预设生效（`managed_install_dir` 的前置条件），自定义 Agent 的
    /// 显式 command 不受影响。
    pub fn with_managed_launch(mut self, root: &Path) -> Self {
        if let Some(bin) = self.managed_bin(root) {
            if bin.is_file() {
                self.command = bin.to_string_lossy().into_owned();
                self.args = self.distribution.args.clone();
                self.env
                    .entry("MELODY_MANAGED_AGENT".to_string())
                    .or_insert_with(|| "1".to_string());
            }
        }
        self
    }

    /// 在本机 PATH 上解析程序路径。命令里带路径分隔符时直接看文件是否存在。
    pub fn resolved_program(&self) -> Option<PathBuf> {
        resolve_program(self.program_name())
    }

    /// 是否已安装（能在 PATH 上找到启动程序）。
    ///
    /// 注意：`npx` / `uvx` 只说明「启动器在」，不代表包已经下载过。真正的
    /// 「版本不符」判定要靠 `--version` 探测或 `initialize` 握手，见 docs/07 §3.1。
    pub fn is_installed(&self) -> bool {
        if self.command.trim().is_empty() {
            // 没有显式 command 时按分发方式判断启动器：npx/uvx 包本身不是
            // PATH 上的可执行文件。
            return match self.distribution.kind {
                DistributionKind::Npx => resolve_program("npx").is_some(),
                DistributionKind::Uvx => resolve_program("uvx").is_some(),
                DistributionKind::Binary => self.resolved_program().is_some(),
            };
        }
        self.resolved_program().is_some()
    }

    /// 跑一次 `--version` 探测版本：取输出的首个非空行，失败返回 `None`。
    ///
    /// - 程序不在 PATH 上 → 直接 `None`（不白起一个进程）；
    /// - 超过 `timeout` 仍在跑 → 杀进程并 `None`，不会拖住 UI；
    /// - 退出码非 0 → `None`（打印了什么都不算探测成功）；
    /// - 优先读 stdout，stdout 为空时退回 stderr（部分 CLI 把版本写到 stderr）。
    ///
    /// 注意：`npx` / `uvx` 预设探测到的是**启动器**的版本（`npx --version`），
    /// 不是包的版本；包的真实版本要等 `initialize` 握手，见 docs/07 §3.1。
    pub fn detect_version(&self, timeout: Duration) -> Option<String> {
        let program = self.resolved_program()?;
        let mut command = std::process::Command::new(program);
        command
            .env("PATH", search_path())
            .args(self.version_probe_args())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        for (key, value) in &self.env {
            command.env(key, value);
        }
        let mut child = command.spawn().ok()?;
        let deadline = std::time::Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    if std::time::Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return None;
                    }
                    // 20ms 足够细，又不会让探测线程空转。
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        };
        if !status.success() {
            return None;
        }
        let output = child.wait_with_output().ok()?;
        first_non_empty_line(&output.stdout).or_else(|| first_non_empty_line(&output.stderr))
    }

    /// 按分发方式给出「怎么获取这个 Agent」的可执行命令。
    ///
    /// - `npx`：`npx -y <package>[@version] <distribution args…>`（首次运行会下载）；
    /// - `uvx`：`uvx <package>[@version] <distribution args…>`；
    /// - `binary`：直接返回程序名与分发参数 —— 原生二进制没有通用安装器，
    ///   界面应配合 [`Self::website`] / [`Self::docs_url`] 提示用户自行下载安装。
    ///
    /// 包名为空（未知/不支持的分发）时返回 `None`：宁可让 UI 显示「无法安装」，
    /// 也不拼一条注定失败的命令。
    pub fn install_command(&self) -> Option<InstallCommand> {
        let distribution = &self.distribution;
        let package = distribution.package.trim();
        if package.is_empty() {
            return None;
        }
        let pinned = match &distribution.version {
            Some(version) => format!("{package}@{version}"),
            None => package.to_string(),
        };
        let command = match distribution.kind {
            DistributionKind::Npx => {
                let mut args = vec!["-y".to_string(), pinned];
                args.extend(distribution.args.iter().cloned());
                InstallCommand::new("npx", args)
            }
            DistributionKind::Uvx => {
                let mut args = vec![pinned];
                args.extend(distribution.args.iter().cloned());
                InstallCommand::new("uvx", args)
            }
            DistributionKind::Binary => {
                InstallCommand::new(package, distribution.args.iter().cloned())
            }
        };
        Some(command)
    }

    /// 面向界面的能力/依赖摘要（中文，逐条去重）。
    ///
    /// 只从**已声明的元数据**推导：分发方式（npx/uvx/binary）、包名、版本锁定、
    /// 环境变量键名。不猜 MCP、多模态、模型列表这类预设里没有声明的能力。
    pub fn capabilities_summary(&self) -> Vec<String> {
        let mut summary = vec!["stdio ACP（子进程 JSON-RPC）".to_string()];
        match self.distribution.kind {
            DistributionKind::Npx => {
                push_unique(&mut summary, "需要 Node.js（npx 启动）".to_string());
                push_unique(
                    &mut summary,
                    format!(
                        "首次运行需要联网下载 npm 包 `{}`",
                        self.distribution.package
                    ),
                );
            }
            DistributionKind::Uvx => {
                push_unique(&mut summary, "需要 Python（uvx 启动）".to_string());
                push_unique(
                    &mut summary,
                    format!(
                        "首次运行需要联网下载 Python 包 `{}`",
                        self.distribution.package
                    ),
                );
            }
            DistributionKind::Binary => {
                push_unique(
                    &mut summary,
                    format!("直接执行本地二进制 `{}`", self.program_name()),
                );
            }
        }
        if let Some(version) = &self.distribution.version {
            push_unique(&mut summary, format!("锁定版本 {version}"));
        }
        if !self.env.is_empty() {
            let mut keys: Vec<&str> = self.env.keys().map(String::as_str).collect();
            keys.sort_unstable();
            // 只列键名，绝不把值（可能是 token）带进摘要。
            push_unique(&mut summary, format!("需要环境变量：{}", keys.join("、")));
        }
        summary
    }

    /// 探测版本用的参数（几乎所有 CLI 都支持 `--version`）。
    pub fn version_probe_args(&self) -> Vec<String> {
        vec!["--version".to_string()]
    }

    /// 一行展示「怎么装」。
    pub fn install_hint(&self) -> String {
        self.distribution.summary()
    }
}

/// 自定义 ACP Agent 的输入（来自 `custom_agents` 表或设置页表单）。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CustomAgentSpec {
    /// 稳定 id。
    pub id: String,
    /// 展示名。
    pub name: String,
    /// 描述。
    #[serde(default)]
    pub description: String,
    /// 启动命令。
    #[serde(default)]
    pub command: String,
    /// 启动参数。
    #[serde(default)]
    pub args: Vec<String>,
    /// 环境变量。
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// 分发描述（可选；没有就按 binary 处理）。
    #[serde(default)]
    pub distribution: Option<Distribution>,
    /// 官网。
    #[serde(default)]
    pub website: String,
    /// 文档地址。
    #[serde(default)]
    pub docs_url: String,
}

impl CustomAgentSpec {
    /// 从设置页/数据库的 JSON 解析。未知字段忽略。
    pub fn from_json(value: &Value) -> AcpResult<Self> {
        let object = value
            .as_object()
            .ok_or_else(|| AcpError::registry("自定义 Agent 必须是 JSON 对象"))?;
        let text = |key: &str| {
            object
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let args = object
            .get("args")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let env = object
            .get("env")
            .and_then(Value::as_object)
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(|(key, value)| {
                        value.as_str().map(|text| (key.clone(), text.to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let distribution = object
            .get("distribution")
            .filter(|value| !value.is_null())
            .map(Distribution::from_json)
            .transpose()?;
        Ok(Self {
            id: text("id"),
            name: text("name"),
            description: text("description"),
            command: text("command"),
            args,
            env,
            distribution,
            website: text("website"),
            docs_url: text("docs_url"),
        })
    }

    /// 校验并转成预设。
    ///
    /// 规则：id 只允许 `a-z0-9` 与 `._-`（它要进数据库主键与 URL query）；
    /// 名称非空；`command` 与 `distribution` 至少有一个 —— 否则这个 Agent 根本
    /// 起不来，保存它只会让用户在新建会话时报一个看不懂的错。
    pub fn into_preset(self) -> AcpResult<AgentPreset> {
        validate_agent_id(&self.id)?;
        if self.name.trim().is_empty() {
            return Err(AcpError::registry("自定义 Agent 的 `name` 不能为空"));
        }
        let command = self.command.trim().to_string();
        let distribution = match (self.distribution, command.is_empty()) {
            (Some(distribution), _) => distribution,
            (None, false) => Distribution::binary(command.clone()).with_args(self.args.clone()),
            (None, true) => {
                return Err(AcpError::registry(
                    "自定义 Agent 必须提供 `command` 或 `distribution`",
                ))
            }
        };
        Ok(AgentPreset {
            id: self.id,
            name: self.name,
            description: self.description,
            command,
            args: self.args,
            env: self.env,
            distribution,
            website: self.website,
            docs_url: self.docs_url,
        })
    }
}

/// 校验 Agent id（小写字母/数字开头，允许 `._-`，长度 ≤ 64）。
pub fn validate_agent_id(id: &str) -> AcpResult<()> {
    if id.is_empty() {
        return Err(AcpError::registry("Agent id 不能为空"));
    }
    if id.len() > 64 {
        return Err(AcpError::registry(format!("Agent id 超过 64 字节：`{id}`")));
    }
    let mut characters = id.chars();
    let Some(first) = characters.next() else {
        return Err(AcpError::registry("Agent id 不能为空"));
    };
    if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
        return Err(AcpError::registry(format!(
            "Agent id 必须以小写字母或数字开头：`{id}`"
        )));
    }
    if !id.chars().all(|character| {
        character.is_ascii_lowercase() || character.is_ascii_digit() || "._-".contains(character)
    }) {
        return Err(AcpError::registry(format!(
            "Agent id 只允许小写字母、数字与 `._-`：`{id}`"
        )));
    }
    Ok(())
}

/// Agent 预设注册表。
#[derive(Clone, Debug, Default)]
pub struct AgentRegistry {
    presets: Vec<AgentPreset>,
    index: HashMap<String, usize>,
}

impl AgentRegistry {
    /// 内置 55 个预设。
    pub fn builtin() -> Self {
        let mut registry = Self::default();
        for preset in builtin_presets() {
            // 内置清单在测试里保证 id 唯一；这里仍用防御式写法，避免未来
            // 手工加条目时 panic（红线：零 unwrap/expect）。
            if !registry.index.contains_key(&preset.id) {
                registry
                    .index
                    .insert(preset.id.clone(), registry.presets.len());
                registry.presets.push(preset);
            }
        }
        registry
    }

    /// 注册/覆写一个自定义 Agent。
    pub fn register_custom(&mut self, spec: CustomAgentSpec) -> AcpResult<&AgentPreset> {
        let preset = spec.into_preset()?;
        let id = preset.id.clone();
        match self.index.get(&id).copied() {
            Some(position) => {
                self.presets[position] = preset;
            }
            None => {
                self.index.insert(id.clone(), self.presets.len());
                self.presets.push(preset);
            }
        }
        self.resolve(&id)
            .ok_or_else(|| AcpError::registry(format!("注册后仍找不到 Agent `{id}`")))
    }

    /// 按 id 查（大小写不敏感：UI 里手输 id 时不该被大小写卡住）。
    pub fn resolve(&self, id: &str) -> Option<&AgentPreset> {
        let trimmed = id.trim();
        if let Some(position) = self.index.get(trimmed) {
            return self.presets.get(*position);
        }
        self.presets
            .iter()
            .find(|preset| preset.id.eq_ignore_ascii_case(trimmed))
    }

    /// 按 id 查，找不到返回 `Unsupported`（调用方通常直接透传给 UI）。
    pub fn require(&self, id: &str) -> AcpResult<&AgentPreset> {
        self.resolve(id).ok_or_else(|| AcpError::Unsupported {
            feature: format!("未知 Agent `{id}`"),
        })
    }

    /// 全部预设（保持注册顺序：内置在前，自定义在后）。
    pub fn list(&self) -> &[AgentPreset] {
        &self.presets
    }

    /// 预设数量。
    pub fn len(&self) -> usize {
        self.presets.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.presets.is_empty()
    }

    /// 删除一个自定义 Agent（内置条目只允许被覆写，不允许删除）。
    pub fn remove(&mut self, id: &str) -> bool {
        let Some(position) = self.index.remove(id) else {
            return false;
        };
        self.presets.remove(position);
        // 后面的下标全部前移一位，重建索引（条目少，O(n) 足够）。
        self.index.clear();
        for (index, preset) in self.presets.iter().enumerate() {
            self.index.insert(preset.id.clone(), index);
        }
        true
    }

    /// 全部 id（测试与 UI 的快照用）。
    pub fn ids(&self) -> Vec<String> {
        self.presets
            .iter()
            .map(|preset| preset.id.clone())
            .collect()
    }
}

/// 探测与启动 Agent 时使用的 `PATH`。
///
/// macOS 从 Finder / LaunchServices 启动 `.app` 时，进程继承的 `PATH` 只有
/// `/usr/bin:/bin:/usr/sbin:/sbin`：`claude` / `codex` / `opencode` 全都
/// 探测不到，`npx` / `node` 也拉不起来。这里在当前 `PATH` 之后按固定顺序补上
/// 用户级可执行目录（已存在的条目去重），既保留用户自己配的顺序，又让 GUI
/// 启动与终端启动看到同一批命令。Windows 不动 `PATH`。
pub fn search_path() -> OsString {
    let current = std::env::var_os("PATH").unwrap_or_default();
    if cfg!(windows) {
        return current;
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    augmented_path(
        &current,
        home.as_deref(),
        &default_search_dirs(home.as_deref()),
    )
}

/// `search_path` 的纯函数部分：当前值在前、补充分隔在后，整体去重。
fn augmented_path(current: &OsStr, _home: Option<&Path>, extra: &[PathBuf]) -> OsString {
    let mut dirs: Vec<PathBuf> = Vec::new();
    for dir in std::env::split_paths(current) {
        if !dir.as_os_str().is_empty() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    for dir in extra {
        if !dirs.contains(dir) {
            dirs.push(dir.clone());
        }
    }
    std::env::join_paths(&dirs).unwrap_or_else(|_| current.to_os_string())
}

/// GUI 启动时容易缺失的用户级目录（顺序即优先级）。
fn default_search_dirs(home: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = vec![
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/opt/homebrew/sbin"),
        PathBuf::from("/usr/local/bin"),
    ];
    let Some(home) = home else {
        return dirs;
    };
    for suffix in [
        ".local/bin",
        ".opencode/bin",
        ".cargo/bin",
        ".volta/bin",
        ".npm-global/bin",
        ".bun/bin",
        "bin",
    ] {
        dirs.push(home.join(suffix));
    }
    // nvm 当前默认 node：`$NVM_DIR/alias/default` 里写着版本号。
    let nvm_dir = std::env::var_os("NVM_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".nvm"));
    if let Ok(version) = std::fs::read_to_string(nvm_dir.join("alias/default")) {
        let version = version.trim();
        if !version.is_empty() {
            let bin = nvm_dir.join("versions/node").join(version).join("bin");
            if bin.is_dir() {
                dirs.push(bin);
            }
        }
    }
    dirs
}

/// 在 PATH 上解析程序（`which` 的无依赖实现）。
///
/// - 含路径分隔符：只判断该文件是否存在且可执行；
/// - 纯名字：按 `PATH` 顺序找，Windows 额外补 `.exe` / `.cmd` / `.bat`。
pub fn resolve_program(program: &str) -> Option<PathBuf> {
    let program = program.trim();
    if program.is_empty() {
        return None;
    }
    let candidate = Path::new(program);
    if program.contains('/') || program.contains('\\') {
        return if is_executable_file(candidate) {
            Some(candidate.to_path_buf())
        } else {
            None
        };
    }
    let path = search_path();
    let extensions: Vec<String> = if cfg!(windows) {
        let mut values: Vec<String> = std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".to_string())
            .split(';')
            .map(|value| value.trim().to_ascii_lowercase())
            .filter(|value| !value.is_empty())
            .collect();
        if values.is_empty() {
            values = vec![".exe".to_string(), ".cmd".to_string(), ".bat".to_string()];
        }
        values
    } else {
        Vec::new()
    };
    for directory in std::env::split_paths(&path) {
        let direct = directory.join(program);
        if is_executable_file(&direct) {
            return Some(direct);
        }
        for extension in &extensions {
            let with_extension = directory.join(format!("{program}{extension}"));
            if is_executable_file(&with_extension) {
                return Some(with_extension);
            }
        }
    }
    None
}

/// 输出字节里的首个非空行（按 UTF-8 有损解码，版本号不会是二进制）。
fn first_non_empty_line(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_string)
}

/// 追加一条摘要，已存在则跳过（保证 `capabilities_summary` 不含重复项）。
fn push_unique(items: &mut Vec<String>, item: String) {
    if !items.contains(&item) {
        items.push(item);
    }
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    metadata.is_file() && has_execute_bit(&metadata)
}

/// 是否带任一执行位（Windows 没有 POSIX 权限位，文件存在即视为可执行）。
#[cfg(unix)]
fn has_execute_bit(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn has_execute_bit(_metadata: &std::fs::Metadata) -> bool {
    true
}

/// 内置预设清单。
///
/// 排序：先按 docs/01 的出现顺序，再补真实存在的其它 ACP 入口，末尾按 Kettu 目录补齐。
fn builtin_presets() -> Vec<AgentPreset> {
    let mut presets = Vec::with_capacity(64);

    presets.push(preset(
        "claude-code",
        "Claude Code",
        "Anthropic 官方编码 Agent，经 `claude-agent-acp` 适配器接入 ACP",
        "",
        &[],
        Distribution::npx("@agentclientprotocol/claude-agent-acp")
            .with_version("0.117.0")
            .with_bin("claude-agent-acp"),
        "https://claude.com/product/claude-code",
        "https://github.com/agentclientprotocol/claude-agent-acp",
    ));
    presets.push(preset(
        "codex",
        "Codex CLI",
        "OpenAI Codex 命令行 Agent，经 `codex-acp` 适配器接入 ACP",
        "",
        &[],
        Distribution::npx("@agentclientprotocol/codex-acp")
            .with_version("2.13.0")
            .with_bin("codex-acp"),
        "https://openai.com/codex",
        "https://github.com/agentclientprotocol/codex-acp",
    ));
    presets.push(preset(
        "gemini",
        "Gemini CLI",
        "Google Gemini CLI，原生支持 `--experimental-acp`",
        "gemini",
        &["--experimental-acp"],
        Distribution::binary("gemini"),
        "https://github.com/google-gemini/gemini-cli",
        "https://github.com/google-gemini/gemini-cli/blob/main/docs/cli/acp.md",
    ));
    presets.push(preset(
        "opencode",
        "OpenCode",
        "SST OpenCode，`opencode acp` 启动 ACP 服务",
        "opencode",
        &["acp"],
        Distribution::binary("opencode"),
        "https://opencode.ai",
        "https://opencode.ai/docs/acp/",
    ));
    presets.push(preset(
        "cursor",
        "Cursor Agent",
        "Cursor CLI（`cursor-agent`）的 ACP 模式",
        "cursor-agent",
        &["acp"],
        Distribution::binary("cursor-agent"),
        "https://cursor.com",
        "https://cursor.com/cli",
    ));
    presets.push(preset(
        "cline",
        "Cline",
        "Cline 的无头 CLI，带 ACP 入口",
        "",
        &[],
        Distribution::npx("cline")
            .with_version("3.0.76")
            .with_bin("cline")
            .with_args(["--acp"]),
        "https://cline.bot",
        "https://github.com/cline/cline",
    ));
    presets.push(preset(
        "roo",
        "Roo Code",
        "Roo Code 的无头 CLI，带 ACP 入口",
        "roo",
        &["acp"],
        Distribution::binary("roo"),
        "https://roocode.com",
        "https://github.com/RooCodeInc/Roo-Code",
    ));
    presets.push(preset(
        "kiro",
        "Kiro CLI",
        "AWS Kiro 的命令行 Agent，`kiro-cli acp`",
        "kiro-cli",
        &["acp"],
        Distribution::binary("kiro-cli"),
        "https://kiro.dev",
        "https://kiro.dev/docs/cli/",
    ));
    presets.push(preset(
        "qwen",
        "Qwen Code",
        "通义千问 Qwen Code（Gemini CLI 分支）",
        "qwen",
        &["--experimental-acp"],
        Distribution::binary("qwen"),
        "https://github.com/QwenLM/qwen-code",
        "https://github.com/QwenLM/qwen-code",
    ));
    presets.push(preset(
        "goose",
        "Goose",
        "Block Goose 本地 Agent，`goose acp`",
        "goose",
        &["acp"],
        Distribution::binary("goose"),
        "https://block.github.io/goose/",
        "https://github.com/block/goose",
    ));
    presets.push(preset(
        "crush",
        "Crush",
        "Charm Crush 终端 Agent，`crush acp`",
        "crush",
        &["acp"],
        Distribution::binary("crush"),
        "https://charm.sh/crush",
        "https://github.com/charmbracelet/crush",
    ));
    presets.push(preset(
        "amp",
        "Amp",
        "Sourcegraph Amp 编码 Agent",
        "amp",
        &["--acp"],
        Distribution::binary("amp"),
        "https://ampcode.com",
        "https://ampcode.com/manual",
    ));
    presets.push(preset(
        "droid",
        "Droid",
        "Factory AI Droid CLI，`droid acp`",
        "droid",
        &["acp"],
        Distribution::binary("droid"),
        "https://factory.ai",
        "https://docs.factory.ai",
    ));
    presets.push(preset(
        "copilot",
        "Copilot CLI",
        "GitHub Copilot 命令行 Agent",
        "copilot",
        &["--acp"],
        Distribution::binary("copilot"),
        "https://github.com/features/copilot",
        "https://docs.github.com/copilot",
    ));
    presets.push(preset(
        "kimi",
        "Kimi Code",
        "Moonshot Kimi Code CLI，`kimi acp`",
        "kimi",
        &["acp"],
        Distribution::binary("kimi"),
        "https://www.kimi.com",
        "https://github.com/MoonshotAI/kimi-cli",
    ));
    presets.push(preset(
        "minimax",
        "MiniMax Code",
        "MiniMax Code CLI，`minimax acp`",
        "minimax",
        &["acp"],
        Distribution::binary("minimax"),
        "https://www.minimaxi.com",
        "https://platform.minimaxi.com",
    ));
    // `pi` 自身只有交互式 TUI 与 `--mode rpc`，没有 ACP 入口；`pi acp` 会把
    // `acp` 当成一条用户消息把 TUI 拉起来，然后等 60 秒什么也不回。ACP 由独立
    // 适配器 `pi-acp` 提供，所以这里直接起适配器（它再拉起本机的 `pi`）。
    presets.push(preset(
        "pi",
        "Pi",
        "Pi 编码 Agent，经 `pi-acp` 适配器接入 ACP",
        "",
        &[],
        Distribution::npx("pi-acp")
            .with_version("0.0.36")
            .with_bin("pi-acp"),
        "https://pi.dev",
        "https://www.npmjs.com/package/pi-acp",
    ));
    presets.push(preset(
        "grok",
        "Grok CLI",
        "xAI Grok 命令行 Agent",
        "grok",
        &["acp"],
        Distribution::binary("grok"),
        "https://x.ai",
        "https://docs.x.ai",
    ));
    presets.push(preset(
        "qoder",
        "Qoder",
        "阿里巴巴 Qoder 命令行 Agent",
        "qoder",
        &["acp"],
        Distribution::binary("qoder"),
        "https://qoder.com",
        "https://docs.qoder.com",
    ));
    presets.push(preset(
        "antigravity",
        "Google Antigravity",
        "Google Antigravity Agent",
        "antigravity",
        &["acp"],
        Distribution::binary("antigravity"),
        "https://antigravity.google",
        "https://antigravity.google/docs",
    ));
    presets.push(preset(
        "zcode",
        "ZCode",
        "ZCode 编码 Agent",
        "zcode",
        &["acp"],
        Distribution::binary("zcode"),
        "https://zcode.ai",
        "https://zcode.ai/docs",
    ));
    presets.push(preset(
        "trae",
        "TRAE CLI",
        "字节跳动 TRAE 命令行 Agent",
        "trae",
        &["acp"],
        Distribution::binary("trae"),
        "https://www.trae.ai",
        "https://docs.trae.ai",
    ));
    presets.push(preset(
        "command-code",
        "Command Code",
        "Command Code 编码 Agent",
        "command-code",
        &["acp"],
        Distribution::binary("command-code"),
        "https://commandcode.ai",
        "https://commandcode.ai/docs",
    ));
    presets.push(preset(
        "openclaw",
        "OpenClaw",
        "OpenClaw Agent",
        "openclaw",
        &["acp"],
        Distribution::binary("openclaw"),
        "https://openclaw.ai",
        "https://docs.openclaw.ai",
    ));
    presets.push(preset(
        "hermes",
        "Hermes",
        "Nous Research Hermes 命令行 Agent",
        "hermes",
        &["acp"],
        Distribution::binary("hermes"),
        "https://nousresearch.com",
        "https://github.com/NousResearch/Hermes",
    ));
    presets.push(preset(
        "deepseek-harness",
        "DeepSeek Harness",
        "DeepSeek 编码 Harness",
        "deepseek",
        &["--acp"],
        Distribution::binary("deepseek"),
        "https://www.deepseek.com",
        "https://platform.deepseek.com",
    ));
    presets.push(preset(
        "openhands",
        "OpenHands",
        "All Hands AI OpenHands（Python 包，经 uvx 启动）",
        "uvx",
        &["--from", "openhands-ai", "openhands", "acp"],
        Distribution::uvx("openhands-ai").with_args(["--from", "openhands-ai", "openhands"]),
        "https://www.all-hands.dev",
        "https://docs.all-hands.dev",
    ));

    // 以下按 Kettu 内置 harness 目录补齐（此前缺少的 ACP 入口）；启动命令、包名、
    // 参数与环境变量均取自 Kettu `agent-host/agents/*.ts` 的定义，不额外发明。

    presets.push(with_env(
        preset(
            "auggie",
            "Auggie CLI",
            "Augment Code Auggie CLI，经 npm 包 `@augmentcode/auggie --acp` 接入 ACP",
            "",
            &[],
            Distribution::npx("@augmentcode/auggie")
                .with_bin("auggie")
                .with_args(["--acp"]),
            "https://www.augmentcode.com",
            "https://docs.augmentcode.com/cli/setup-auggie/install-auggie-cli",
        ),
        &[("AUGMENT_DISABLE_AUTO_UPDATE", "1")],
    ));
    presets.push(preset(
        "codebuddy",
        "Codebuddy Code",
        "腾讯 Codebuddy Code CLI，经 npm 包 `@tencent-ai/codebuddy-code --acp` 接入 ACP",
        "",
        &[],
        Distribution::npx("@tencent-ai/codebuddy-code")
            .with_bin("codebuddy")
            .with_args(["--acp"]),
        "https://cnb.cool/codebuddy/codebuddy-code",
        "https://cnb.cool/codebuddy/codebuddy-code",
    ));
    presets.push(preset(
        "deepagents",
        "DeepAgents",
        "DeepAgents ACP 适配器（npm 包 `deepagents-acp`）",
        "",
        &[],
        Distribution::npx("deepagents-acp").with_bin("deepagents-acp"),
        "https://www.npmjs.com/package/deepagents-acp",
        "https://www.npmjs.com/package/deepagents-acp",
    ));
    presets.push(preset(
        "dimcode",
        "DimCode",
        "DimCode 编码 Agent，经 npm 包 `dimcode acp` 接入 ACP",
        "",
        &[],
        Distribution::npx("dimcode")
            .with_bin("dimcode")
            .with_args(["acp"]),
        "https://www.npmjs.com/package/dimcode",
        "https://www.npmjs.com/package/dimcode",
    ));
    presets.push(preset(
        "dirac",
        "Dirac",
        "Dirac 编码 Agent，经 npm 包 `dirac-cli --acp` 接入 ACP",
        "",
        &[],
        Distribution::npx("dirac-cli")
            .with_bin("dirac")
            .with_args(["--acp"]),
        "https://dirac.run",
        "https://dirac.run",
    ));
    presets.push(preset(
        "glm",
        "GLM Agent",
        "GLM Agent ACP 适配器（npm 包 `glm-acp-agent`）",
        "",
        &[],
        Distribution::npx("glm-acp-agent").with_bin("glm-acp-agent"),
        "https://www.npmjs.com/package/glm-acp-agent",
        "https://www.npmjs.com/package/glm-acp-agent",
    ));
    presets.push(preset(
        "nova",
        "Nova",
        "Nova 编码 Agent，经 npm 包 `@compass-ai/nova acp` 接入 ACP",
        "",
        &[],
        Distribution::npx("@compass-ai/nova")
            .with_bin("nova")
            .with_args(["acp"]),
        "https://www.npmjs.com/package/@compass-ai/nova",
        "https://www.npmjs.com/package/@compass-ai/nova",
    ));
    presets.push(preset(
        "qoder-cn",
        "Qoder CN",
        "阿里巴巴 Qoder 中国版 CLI，经 npm 包 `@qodercn-ai/qoderclicn --acp` 接入 ACP",
        "",
        &[],
        Distribution::npx("@qodercn-ai/qoderclicn")
            .with_bin("qoderclicn")
            .with_args(["--acp"]),
        "https://docs.qoder.cn",
        "https://docs.qoder.cn/cli/installation",
    ));
    presets.push(preset(
        "sigit",
        "siGit Code",
        "siGit Code ACP 适配器（npm 包 `@smbcloud/sigit`）",
        "",
        &[],
        Distribution::npx("@smbcloud/sigit").with_bin("sigit"),
        "https://www.npmjs.com/package/@smbcloud/sigit",
        "https://www.npmjs.com/package/@smbcloud/sigit",
    ));
    presets.push(preset(
        "autohand",
        "Autohand Code",
        "Autohand Code ACP 适配器（npm 包 `@autohandai/autohand-acp`）",
        "",
        &[],
        Distribution::npx("@autohandai/autohand-acp").with_bin("autohand-acp"),
        "https://www.npmjs.com/package/@autohandai/autohand-acp",
        "https://www.npmjs.com/package/@autohandai/autohand-acp",
    ));
    presets.push(preset(
        "bob",
        "Bob",
        "IBM Bob CLI，经 npm 包 `@ibm/bob acp` 接入 ACP",
        "",
        &[],
        Distribution::npx("@ibm/bob")
            .with_bin("bob")
            .with_args(["acp"]),
        "https://bob.ibm.com",
        "https://bob.ibm.com/docs/shell/getting-started/install-and-setup",
    ));
    presets.push(preset(
        "kilo",
        "Kilo Code",
        "Kilo Code CLI，`kilo acp`",
        "kilo",
        &["acp"],
        Distribution::binary("kilo"),
        "https://kilo.ai",
        "https://kilo.ai/docs/code-with-ai/platforms/cli",
    ));
    presets.push(preset(
        "omp",
        "OMP",
        "OMP 编码 Agent，`omp acp`",
        "omp",
        &["acp"],
        Distribution::binary("omp"),
        "https://omp.sh",
        "https://omp.sh",
    ));
    presets.push(with_env(
        preset(
            "muse",
            "Muse Code",
            "Meta Muse Code，`muse acp`（需开启实验性 ACP 开关）",
            "muse",
            &["acp"],
            Distribution::binary("muse"),
            "https://dev.meta.ai/docs",
            "https://dev.meta.ai/docs",
        ),
        &[("MUSE_EXPERIMENTAL_ACP", "on")],
    ));
    presets.push(preset(
        "codewhale",
        "CodeWhale",
        "CodeWhale 编码 Agent，`codewhale serve --acp`",
        "codewhale",
        &["serve", "--acp"],
        Distribution::binary("codewhale"),
        "https://codewhale.net",
        "https://codewhale.net",
    ));
    presets.push(preset(
        "kimchi",
        "Kimchi",
        "Kimchi 编码 Agent，`kimchi --mode acp`",
        "kimchi",
        &["--mode", "acp"],
        Distribution::binary("kimchi"),
        "https://kimchi.dev",
        "https://kimchi.dev",
    ));
    presets.push(preset(
        "devin",
        "Devin",
        "Devin CLI，`devin acp`",
        "devin",
        &["acp"],
        Distribution::binary("devin"),
        "https://docs.devin.ai/cli",
        "https://docs.devin.ai/cli",
    ));
    presets.push(preset(
        "cortex-code",
        "Cortex Code",
        "Snowflake Cortex Code CLI，`cortex acp serve`",
        "cortex",
        &["acp", "serve"],
        Distribution::binary("cortex"),
        "https://docs.snowflake.com/en/user-guide/cortex-code/cortex-code-cli",
        "https://docs.snowflake.com/en/user-guide/cortex-code/cortex-code-cli",
    ));
    presets.push(preset(
        "corust-agent",
        "Corust Agent",
        "Corust Agent，`corust-agent-acp`",
        "corust-agent-acp",
        &[],
        Distribution::binary("corust-agent-acp"),
        "https://corust.ai",
        "https://corust.ai",
    ));
    presets.push(preset(
        "crow-cli",
        "crow-cli",
        "crow-cli 编码 Agent，`crow-cli acp`",
        "crow-cli",
        &["acp"],
        Distribution::binary("crow-cli"),
        "https://github.com/crow-cli/crow-cli",
        "https://github.com/crow-cli/crow-cli",
    ));
    presets.push(preset(
        "junie",
        "Junie",
        "JetBrains Junie，`junie --acp=true`",
        "junie",
        &["--acp=true"],
        Distribution::binary("junie"),
        "https://junie.jetbrains.com",
        "https://junie.jetbrains.com",
    ));
    presets.push(preset(
        "mistral-vibe",
        "Mistral Vibe",
        "Mistral Vibe，经 `vibe-acp` 适配器接入 ACP",
        "vibe-acp",
        &[],
        Distribution::binary("vibe-acp"),
        "https://github.com/mistralai/mistral-vibe",
        "https://github.com/mistralai/mistral-vibe",
    ));
    presets.push(preset(
        "poolside",
        "Poolside",
        "Poolside CLI，`pool acp`",
        "pool",
        &["acp"],
        Distribution::binary("pool"),
        "https://poolside.ai",
        "https://poolside.ai",
    ));
    presets.push(preset(
        "stakpak",
        "Stakpak",
        "Stakpak 编码 Agent，`stakpak acp`",
        "stakpak",
        &["acp"],
        Distribution::binary("stakpak"),
        "https://stakpak.dev",
        "https://stakpak.dev",
    ));
    presets.push(with_env(
        preset(
            "vtcode",
            "VT Code",
            "VT Code 编码 Agent，`vtcode acp`（需开启 ACP 桥接）",
            "vtcode",
            &["acp"],
            Distribution::binary("vtcode"),
            "https://github.com/vinhnx/VTCode",
            "https://github.com/vinhnx/VTCode",
        ),
        &[("VT_ACP_ENABLED", "1")],
    ));
    presets.push(with_env(
        preset(
            "fast-agent",
            "fast-agent",
            "fast-agent（Python 包，经 uvx 启动）",
            "uvx",
            &["fast-agent-acp", "-x"],
            Distribution::uvx("fast-agent-acp").with_args(["-x"]),
            "https://docs.astral.sh/uv/",
            "https://docs.astral.sh/uv/",
        ),
        &[("FAST_AGENT_MODEL", "codexplan")],
    ));
    presets.push(preset(
        "minion",
        "Minion Code",
        "Minion Code（Python 包，经 uvx 启动）",
        "uvx",
        &[
            "--from",
            "minion-code",
            "--with",
            "agent-client-protocol<1",
            "minion-code",
            "acp",
        ],
        Distribution::uvx("minion-code").with_args(["--with", "agent-client-protocol<1"]),
        "https://docs.astral.sh/uv/",
        "https://docs.astral.sh/uv/",
    ));
    presets.push(with_env(
        preset(
            "deveco",
            "DevEco Code",
            "华为 DevEco Code，`deveco acp`",
            "deveco",
            &["acp"],
            Distribution::binary("deveco"),
            "https://www.npmjs.com/package/@deveco/deveco-code",
            "https://www.npmjs.com/package/@deveco/deveco-code",
        ),
        &[("DEVECO_DISABLE_AUTOUPDATE", "1")],
    ));

    presets
}

// 预设是一张声明式清单：8 个字段正好对应 `AgentPreset` 的必填项，
// 拆成结构体只会让 55 条内置条目更难读。
#[allow(clippy::too_many_arguments)]
fn preset(
    id: &str,
    name: &str,
    description: &str,
    command: &str,
    args: &[&str],
    distribution: Distribution,
    website: &str,
    docs_url: &str,
) -> AgentPreset {
    AgentPreset {
        id: id.to_string(),
        name: name.to_string(),
        description: description.to_string(),
        command: command.to_string(),
        args: args.iter().map(|arg| arg.to_string()).collect(),
        env: BTreeMap::new(),
        distribution,
        website: website.to_string(),
        docs_url: docs_url.to_string(),
    }
}

/// 给一条预设追加环境变量（如关闭自动更新、开启实验性 ACP 开关）。
fn with_env(mut preset: AgentPreset, env: &[(&str, &str)]) -> AgentPreset {
    for (key, value) in env {
        preset.env.insert((*key).to_string(), (*value).to_string());
    }
    preset
}

/// 版本目录下的可执行文件路径。
fn managed_bin_path(dir: &Path, bin: &str) -> PathBuf {
    let name = if cfg!(windows) {
        format!("{bin}.cmd")
    } else {
        bin.to_string()
    };
    dir.join("node_modules").join(".bin").join(name)
}

/// 比较两个版本号（`npm view` 返回的语义化版本）。
///
/// 先按核心数字段逐段比较（`0.10.0 > 0.9.0`，不能按字符串比）；核心相同
/// 时发布版高于预发布版，同为预发布则按后缀字典序。
pub fn version_cmp(left: &str, right: &str) -> std::cmp::Ordering {
    let (left_core, left_pre) = split_version(left);
    let (right_core, right_pre) = split_version(right);
    for index in 0..left_core.len().max(right_core.len()) {
        let left_part = left_core.get(index).copied().unwrap_or(0);
        let right_part = right_core.get(index).copied().unwrap_or(0);
        match left_part.cmp(&right_part) {
            std::cmp::Ordering::Equal => {}
            other => return other,
        }
    }
    match (left_pre, right_pre) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (Some(_), None) => std::cmp::Ordering::Less,
        (Some(left), Some(right)) => left.cmp(right),
    }
}

/// `latest` 是否严格新于 `current`。
pub fn version_is_newer(latest: &str, current: &str) -> bool {
    version_cmp(latest, current) == std::cmp::Ordering::Greater
}

fn split_version(version: &str) -> (Vec<u64>, Option<&str>) {
    let version = version.trim();
    let (core, pre) = match version.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (version, None),
    };
    let core = core.split('+').next().unwrap_or(core);
    let parts = core
        .split('.')
        .map(|part| part.parse::<u64>().unwrap_or(0))
        .collect();
    (parts, pre)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn augmented_path_keeps_order_and_dedups() -> AcpResult<()> {
        // 用平台的路径分隔符拼，Windows 上不会把整串当成一个目录。
        let separator = if cfg!(windows) { ";" } else { ":" };
        let current = OsString::from(format!("/usr/bin{separator}/bin{separator}/usr/bin"));
        let extra = vec![
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/bin"),
            PathBuf::from("/opt/homebrew/bin"),
        ];
        let joined = augmented_path(&current, None, &extra);
        let dirs: Vec<PathBuf> = std::env::split_paths(&joined).collect();
        assert_eq!(
            dirs,
            vec![
                PathBuf::from("/usr/bin"),
                PathBuf::from("/bin"),
                PathBuf::from("/opt/homebrew/bin"),
            ]
        );
        Ok(())
    }

    #[test]
    fn builtin_registry_covers_kettu_catalog() -> AcpResult<()> {
        let registry = AgentRegistry::builtin();
        assert_eq!(
            registry.len(),
            55,
            "内置预设应与 Kettu 目录对齐（27 旧 + 28 新），实际 {}",
            registry.len()
        );
        let mut ids = std::collections::HashSet::new();
        for preset in registry.list() {
            validate_agent_id(&preset.id)?;
            assert!(ids.insert(preset.id.clone()), "id 重复：{}", preset.id);
            assert!(!preset.name.trim().is_empty());
            assert!(
                !preset.description.trim().is_empty(),
                "`{}` 缺少描述",
                preset.id
            );
            assert!(
                !preset.launch_command().program.trim().is_empty(),
                "`{}` 缺少启动命令",
                preset.id
            );
            assert!(
                !preset.website.trim().is_empty(),
                "`{}` 缺少官网",
                preset.id
            );
            assert!(
                !preset.docs_url.trim().is_empty(),
                "`{}` 缺少文档",
                preset.id
            );
        }
        Ok(())
    }

    #[test]
    fn kettu_harnesses_resolve_grounded_launch_commands() {
        struct ExpectedLaunch {
            id: &'static str,
            program: &'static str,
            args: &'static [&'static str],
            env: &'static [(&'static str, &'static str)],
        }

        let registry = AgentRegistry::builtin();
        let expected = [
            ExpectedLaunch {
                id: "auggie",
                program: "npx",
                args: &["-y", "@augmentcode/auggie", "--acp"],
                env: &[("AUGMENT_DISABLE_AUTO_UPDATE", "1")],
            },
            ExpectedLaunch {
                id: "codebuddy",
                program: "npx",
                args: &["-y", "@tencent-ai/codebuddy-code", "--acp"],
                env: &[],
            },
            ExpectedLaunch {
                id: "deepagents",
                program: "npx",
                args: &["-y", "deepagents-acp"],
                env: &[],
            },
            ExpectedLaunch {
                id: "dimcode",
                program: "npx",
                args: &["-y", "dimcode", "acp"],
                env: &[],
            },
            ExpectedLaunch {
                id: "dirac",
                program: "npx",
                args: &["-y", "dirac-cli", "--acp"],
                env: &[],
            },
            ExpectedLaunch {
                id: "glm",
                program: "npx",
                args: &["-y", "glm-acp-agent"],
                env: &[],
            },
            ExpectedLaunch {
                id: "nova",
                program: "npx",
                args: &["-y", "@compass-ai/nova", "acp"],
                env: &[],
            },
            ExpectedLaunch {
                id: "qoder-cn",
                program: "npx",
                args: &["-y", "@qodercn-ai/qoderclicn", "--acp"],
                env: &[],
            },
            ExpectedLaunch {
                id: "sigit",
                program: "npx",
                args: &["-y", "@smbcloud/sigit"],
                env: &[],
            },
            ExpectedLaunch {
                id: "autohand",
                program: "npx",
                args: &["-y", "@autohandai/autohand-acp"],
                env: &[],
            },
            ExpectedLaunch {
                id: "bob",
                program: "npx",
                args: &["-y", "@ibm/bob", "acp"],
                env: &[],
            },
            ExpectedLaunch {
                id: "kilo",
                program: "kilo",
                args: &["acp"],
                env: &[],
            },
            ExpectedLaunch {
                id: "omp",
                program: "omp",
                args: &["acp"],
                env: &[],
            },
            ExpectedLaunch {
                id: "muse",
                program: "muse",
                args: &["acp"],
                env: &[("MUSE_EXPERIMENTAL_ACP", "on")],
            },
            ExpectedLaunch {
                id: "codewhale",
                program: "codewhale",
                args: &["serve", "--acp"],
                env: &[],
            },
            ExpectedLaunch {
                id: "kimchi",
                program: "kimchi",
                args: &["--mode", "acp"],
                env: &[],
            },
            ExpectedLaunch {
                id: "devin",
                program: "devin",
                args: &["acp"],
                env: &[],
            },
            ExpectedLaunch {
                id: "cortex-code",
                program: "cortex",
                args: &["acp", "serve"],
                env: &[],
            },
            ExpectedLaunch {
                id: "corust-agent",
                program: "corust-agent-acp",
                args: &[],
                env: &[],
            },
            ExpectedLaunch {
                id: "crow-cli",
                program: "crow-cli",
                args: &["acp"],
                env: &[],
            },
            ExpectedLaunch {
                id: "junie",
                program: "junie",
                args: &["--acp=true"],
                env: &[],
            },
            ExpectedLaunch {
                id: "mistral-vibe",
                program: "vibe-acp",
                args: &[],
                env: &[],
            },
            ExpectedLaunch {
                id: "poolside",
                program: "pool",
                args: &["acp"],
                env: &[],
            },
            ExpectedLaunch {
                id: "stakpak",
                program: "stakpak",
                args: &["acp"],
                env: &[],
            },
            ExpectedLaunch {
                id: "vtcode",
                program: "vtcode",
                args: &["acp"],
                env: &[("VT_ACP_ENABLED", "1")],
            },
            ExpectedLaunch {
                id: "fast-agent",
                program: "uvx",
                args: &["fast-agent-acp", "-x"],
                env: &[("FAST_AGENT_MODEL", "codexplan")],
            },
            ExpectedLaunch {
                id: "minion",
                program: "uvx",
                args: &[
                    "--from",
                    "minion-code",
                    "--with",
                    "agent-client-protocol<1",
                    "minion-code",
                    "acp",
                ],
                env: &[],
            },
            ExpectedLaunch {
                id: "deveco",
                program: "deveco",
                args: &["acp"],
                env: &[("DEVECO_DISABLE_AUTOUPDATE", "1")],
            },
        ];

        for expected in expected {
            let Some(preset) = registry.resolve(expected.id) else {
                panic!("缺少 Kettu 预设 `{}`", expected.id);
            };
            let launch = preset.launch_command();
            assert_eq!(
                launch.program, expected.program,
                "`{}` 的启动程序不符",
                expected.id
            );
            let expected_args: Vec<String> =
                expected.args.iter().map(|arg| arg.to_string()).collect();
            assert_eq!(
                launch.args, expected_args,
                "`{}` 的启动参数不符",
                expected.id
            );
            for &(key, value) in expected.env {
                assert_eq!(
                    launch.env.get(key).map(String::as_str),
                    Some(value),
                    "`{}` 的环境变量 `{key}` 不符",
                    expected.id
                );
            }
        }
    }

    #[test]
    fn builtin_commands_are_not_reskinned() {
        let registry = AgentRegistry::builtin();
        let mut commands = std::collections::HashSet::new();
        for preset in registry.list() {
            let command = preset.launch_command();
            let signature = format!("{} {:?}", command.program, command.args);
            assert!(
                commands.insert(signature.clone()),
                "两条预设的命令行完全相同（换皮凑数）：{signature}"
            );
        }
    }

    #[test]
    fn custom_agent_overrides_builtin_and_removal_restores_nothing() -> AcpResult<()> {
        let mut registry = AgentRegistry::builtin();
        let before = registry.len();
        let spec = CustomAgentSpec {
            id: "claude-code".to_string(),
            name: "公司内网 Claude".to_string(),
            command: "/opt/claude/bin/claude-acp".to_string(),
            args: vec!["--profile".to_string(), "corp".to_string()],
            ..CustomAgentSpec::default()
        };
        let preset = registry.register_custom(spec)?;
        assert_eq!(preset.command, "/opt/claude/bin/claude-acp");
        assert_eq!(registry.len(), before);
        let launch = registry.require("claude-code")?.launch_command();
        assert_eq!(launch.program, "/opt/claude/bin/claude-acp");
        assert_eq!(launch.args, vec!["--profile", "corp"]);
        assert!(registry.remove("claude-code"));
        assert!(registry.resolve("claude-code").is_none());
        Ok(())
    }

    #[test]
    fn custom_agent_roundtrip_from_json() -> AcpResult<()> {
        let value = serde_json::json!({
            "id": "corp-agent",
            "name": "公司 Agent",
            "description": "内网 ACP",
            "args": ["--acp"],
            "env": { "CORP_TOKEN": "x" },
            "distribution": { "type": "npx", "package": "@corp/agent" },
            "unknown_field": 1
        });
        let spec = CustomAgentSpec::from_json(&value)?;
        let preset = spec.into_preset()?;
        assert_eq!(preset.id, "corp-agent");
        assert_eq!(preset.env.get("CORP_TOKEN").map(String::as_str), Some("x"));
        assert_eq!(preset.distribution.kind, DistributionKind::Npx);
        Ok(())
    }

    #[test]
    fn rejects_custom_agent_without_command() {
        let spec = CustomAgentSpec {
            id: "empty".to_string(),
            name: "空".to_string(),
            ..CustomAgentSpec::default()
        };
        assert!(spec.into_preset().is_err());
    }

    #[test]
    fn rejects_bad_ids() {
        for id in ["", "Claude", "1 bad id", "-lead", &"x".repeat(65)] {
            assert!(validate_agent_id(id).is_err(), "应拒绝 id `{id}`");
        }
        assert!(validate_agent_id("claude-code_2.0").is_ok());
    }

    /// 临时目录（不引 tempfile：acp 的 dev 依赖里没有它）。
    ///
    /// 只有 unix 的「可执行文件」用例会用到：Windows 没有 POSIX 执行位，
    /// `is_installed` 的分支走不到这里。
    #[cfg(unix)]
    fn temp_dir(tag: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("melody-acp-{tag}-{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    /// 写一个可执行的 shell 脚本（unix 才需要 chmod）。
    #[cfg(unix)]
    fn write_executable(
        directory: &Path,
        name: &str,
        body: &str,
    ) -> Result<PathBuf, Box<dyn std::error::Error>> {
        use std::os::unix::fs::PermissionsExt;

        let path = directory.join(name);
        std::fs::write(&path, body)?;
        let mut permissions = std::fs::metadata(&path)?.permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&path, permissions)?;
        Ok(path)
    }

    /// 一个 command 显式、distribution 为 binary 的预设。
    #[cfg(unix)]
    fn command_preset(command: &str) -> AgentPreset {
        AgentPreset {
            id: "fake".to_string(),
            name: "Fake".to_string(),
            description: String::new(),
            command: command.to_string(),
            args: Vec::new(),
            env: BTreeMap::new(),
            distribution: Distribution::binary(command),
            website: String::new(),
            docs_url: String::new(),
        }
    }

    /// 一个没有显式 command、完全由 distribution 推导的预设。
    fn distribution_preset(distribution: Distribution) -> AgentPreset {
        AgentPreset {
            id: "fake".to_string(),
            name: "Fake".to_string(),
            description: String::new(),
            command: String::new(),
            args: Vec::new(),
            env: BTreeMap::new(),
            distribution,
            website: String::new(),
            docs_url: String::new(),
        }
    }

    #[cfg(unix)]
    #[test]
    fn is_installed_accepts_executable_paths_and_rejects_missing_programs(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = temp_dir("installed")?;
        let script = write_executable(&dir, "fake-agent", "#!/bin/sh\nexit 0\n")?;
        let mut preset = command_preset(&script.to_string_lossy());
        assert!(preset.is_installed(), "可执行的绝对路径应算已安装");

        preset.command = dir.join("missing-agent").to_string_lossy().into_owned();
        assert!(!preset.is_installed(), "不存在的路径必须算未安装");

        let mut unknown = command_preset("melody-acp-not-on-path-xyz");
        unknown.distribution = Distribution::binary("melody-acp-not-on-path-xyz");
        assert!(!unknown.is_installed(), "PATH 上找不到的名字必须算未安装");

        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn detect_version_takes_first_line_and_gives_up_on_failure(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = temp_dir("version")?;
        let script = write_executable(
            &dir,
            "fake-agent",
            "#!/bin/sh\necho 'fake-agent 9.9.9'\necho 'noise line'\n",
        )?;
        let preset = command_preset(&script.to_string_lossy());
        assert_eq!(
            preset.detect_version(Duration::from_secs(5)).as_deref(),
            Some("fake-agent 9.9.9")
        );

        let failing = write_executable(&dir, "failing-agent", "#!/bin/sh\nexit 3\n")?;
        assert_eq!(
            command_preset(&failing.to_string_lossy()).detect_version(Duration::from_secs(5)),
            None,
            "非 0 退出码必须算探测失败"
        );

        // `exec` 让 sleep 顶替 shell，超时被杀时不会留下孤儿子进程。
        let slow = write_executable(&dir, "slow-agent", "#!/bin/sh\nexec sleep 5\n")?;
        let started = std::time::Instant::now();
        assert_eq!(
            command_preset(&slow.to_string_lossy()).detect_version(Duration::from_millis(150)),
            None,
            "超时必须返回 None"
        );
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "超时探测必须真的掐断子进程"
        );

        assert_eq!(
            command_preset("/definitely/not/installed/agent")
                .detect_version(Duration::from_secs(1)),
            None,
            "未安装时不该起进程"
        );

        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }

    #[test]
    fn install_commands_cover_all_three_distribution_kinds(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let npx = distribution_preset(Distribution::npx("@scope/agent").with_version("1.2.3"));
        let command = npx.install_command().ok_or("npx 必须给出安装命令")?;
        assert_eq!(command.program, "npx");
        assert_eq!(command.args, vec!["-y", "@scope/agent@1.2.3"]);
        assert_eq!(command.display(), "npx -y @scope/agent@1.2.3");

        let uvx = distribution_preset(
            Distribution::uvx("openhands-ai")
                .with_version("0.9.0")
                .with_args(["--from", "openhands-ai"]),
        );
        let command = uvx.install_command().ok_or("uvx 必须给出安装命令")?;
        assert_eq!(command.program, "uvx");
        assert_eq!(
            command.args,
            vec!["openhands-ai@0.9.0", "--from", "openhands-ai"]
        );

        let binary =
            distribution_preset(Distribution::binary("gemini").with_args(["--experimental-acp"]));
        let command = binary.install_command().ok_or("binary 必须给出真实命令")?;
        assert_eq!(command.program, "gemini");
        assert_eq!(command.args, vec!["--experimental-acp"]);

        let empty = distribution_preset(Distribution::binary("   "));
        assert!(
            empty.install_command().is_none(),
            "没有包名时不能编造安装命令"
        );
        Ok(())
    }

    #[test]
    fn capabilities_summary_is_truthful_and_deduplicated() {
        for preset in AgentRegistry::builtin().list() {
            let summary = preset.capabilities_summary();
            assert!(!summary.is_empty(), "`{}` 的能力摘要不能为空", preset.id);
            let mut seen = std::collections::HashSet::new();
            for item in &summary {
                assert!(
                    seen.insert(item.clone()),
                    "`{}` 摘要重复：{item}",
                    preset.id
                );
            }
            assert!(
                summary.iter().any(|item| item.contains("stdio ACP")),
                "所有预设都走 stdio ACP"
            );
        }

        let npx = distribution_preset(Distribution::npx("@scope/agent"));
        let summary = npx.capabilities_summary();
        assert!(summary.iter().any(|item| item.contains("需要 Node.js")));
        assert!(summary.iter().any(|item| item.contains("需要联网")));
        assert!(!summary.iter().any(|item| item.contains("需要 Python")));

        let uvx = distribution_preset(Distribution::uvx("openhands-ai"));
        let summary = uvx.capabilities_summary();
        assert!(summary.iter().any(|item| item.contains("需要 Python")));
        assert!(!summary.iter().any(|item| item.contains("需要 Node.js")));

        let binary = distribution_preset(Distribution::binary("gemini"));
        let summary = binary.capabilities_summary();
        assert!(summary
            .iter()
            .any(|item| item.contains("直接执行本地二进制")));
        assert!(!summary.iter().any(|item| item.contains("需要联网")));

        let mut with_env = distribution_preset(Distribution::binary("corp-agent"));
        with_env
            .env
            .insert("CORP_TOKEN".to_string(), "secret-value".to_string());
        with_env
            .env
            .insert("CORP_REGION".to_string(), "cn".to_string());
        let summary = with_env.capabilities_summary();
        assert!(
            summary
                .iter()
                .any(|item| item == "需要环境变量：CORP_REGION、CORP_TOKEN"),
            "环境变量要按键名排序列出：{summary:?}"
        );
        assert!(
            !summary.iter().any(|item| item.contains("secret-value")),
            "摘要绝不能泄露环境变量的值"
        );
    }
}
