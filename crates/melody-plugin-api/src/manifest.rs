//! 插件清单（`plugin.toml`）的数据结构与校验。
//!
//! 清单是插件与宿主之间唯一可信的静态契约：`id` / `entry` 决定文件布局，
//! `permissions` 决定能力边界，`exports` 决定能力总线上的工具，`settings`
//! 决定设置页。任何字段都必须先通过 [`PluginManifest::validate`]，宿主才可以
//! 把它注册进总线或渲染进 UI。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{
    permission::PermissionSpec,
    settings::{SettingField, SettingsError, SettingsSchema},
};

/// 插件清单文件名。
pub const MANIFEST_FILE_NAME: &str = "plugin.toml";
/// 默认入口文件名。
pub const DEFAULT_ENTRY_FILE_NAME: &str = "plugin.wasm";
/// 清单文件大小上限（防止把超大文件当清单读入内存）。
pub const MAX_MANIFEST_BYTES: usize = 256 * 1024;
/// 插件 id 长度上限。
pub const MAX_PLUGIN_ID_LEN: usize = 64;
/// 插件名长度上限。
pub const MAX_PLUGIN_NAME_LEN: usize = 128;
/// 插件描述长度上限。
pub const MAX_DESCRIPTION_LEN: usize = 4096;
/// 入口相对路径长度上限。
pub const MAX_ENTRY_PATH_LEN: usize = 512;
/// 单个插件导出的能力数量上限。
pub const MAX_CAPABILITIES: usize = 256;
/// 能力方法名长度上限。
pub const MAX_METHOD_LEN: usize = 128;
/// 能力标题/描述长度上限。
pub const MAX_CAPABILITY_TITLE_LEN: usize = 128;
/// 能力描述长度上限。
pub const MAX_CAPABILITY_DESCRIPTION_LEN: usize = 4096;
/// 导航顺序的合法区间。
pub const NAVIGATION_ORDER_RANGE: std::ops::RangeInclusive<i32> = 0..=10_000;
/// 旁路进程逻辑名长度上限。
pub const MAX_SIDECAR_KEY_LEN: usize = 64;

/// 自定义图标文件允许的扩展名（小写）。
pub const CUSTOM_ICON_EXTENSIONS: [&str; 2] = ["svg", "png"];

fn default_version() -> String {
    "0.1.0".to_string()
}

fn default_entry() -> String {
    DEFAULT_ENTRY_FILE_NAME.to_string()
}

/// 左侧 Icon Rail 的挂载信息。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NavigationSpec {
    /// 图标：语义图标名（映射到 `gpui-kit` 图标集，如 `book-open`），
    /// 或以 `.svg` / `.png` 结尾的**包内相对路径**（如 `assets/icon.svg`）。
    ///
    /// 自定义图标只在插件包目录内解析：路径必须通过
    /// [`is_safe_relative_path`]，且文件真实落在包内、不是符号链接、
    /// 体积不超过宿主上限（128 KiB）。任何一条不满足都只回退到内置
    /// 图标，不会阻断插件加载。
    pub icon: String,
    /// 图标下方/侧栏中的展示文案。
    pub label: String,
    /// 排序权重，越小越靠上。
    pub order: i32,
}

impl Default for NavigationSpec {
    fn default() -> Self {
        Self {
            icon: "puzzle".to_string(),
            label: String::new(),
            order: 100,
        }
    }
}

/// 插件的运行时档位。
///
/// 默认是进程内 WASM 沙箱；`Sidecar` 表示插件把重活交给包内的本地进程，
/// 由宿主按 [`PluginManifest::sidecar_entries`] 拉起并托管生命周期。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeTier {
    /// 进程内 WASM 沙箱（默认）。
    #[default]
    Wasm,
    /// 旁路本地进程。
    Sidecar,
}

/// 插件通过 `[[exports]]` 声明的一个能力。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CapabilitySpec {
    /// 方法名（`<命名空间>.<动作>`，如 `notes.search`）。
    pub method: String,
    /// 展示给用户 / 大模型的短标题。
    pub title: String,
    /// 能力说明。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// 可选 JSON Schema，描述参数结构；必须是一个 JSON 对象。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_schema: Option<serde_json::Value>,
}

impl CapabilitySpec {
    /// 在总线上的全名：`<plugin_id>::<method>`。
    pub fn qualified_name(&self, plugin_id: &str) -> String {
        format!("{plugin_id}::{}", self.method)
    }

    fn validate(&self) -> Result<(), ManifestError> {
        if !is_valid_method_name(&self.method) {
            return Err(ManifestError::InvalidCapability(format!(
                "方法名非法：`{}`",
                self.method
            )));
        }
        if self.title.trim().is_empty() || self.title.chars().count() > MAX_CAPABILITY_TITLE_LEN {
            return Err(ManifestError::InvalidCapability(format!(
                "能力 `{}` 的标题不能为空且不超过 {MAX_CAPABILITY_TITLE_LEN} 字符",
                self.method
            )));
        }
        if self.description.chars().count() > MAX_CAPABILITY_DESCRIPTION_LEN {
            return Err(ManifestError::InvalidCapability(format!(
                "能力 `{}` 的描述过长",
                self.method
            )));
        }
        if let Some(schema) = &self.input_schema {
            if !schema.is_object() {
                return Err(ManifestError::InvalidCapability(format!(
                    "能力 `{}` 的 input_schema 必须是 JSON 对象",
                    self.method
                )));
            }
        }
        Ok(())
    }
}

/// 一个插件的完整清单。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginManifest {
    /// 插件唯一 id（同时是 `plugins/<id>/` 的目录名）。
    pub id: String,
    /// 展示名。
    pub name: String,
    /// 版本号（`MAJOR.MINOR[.PATCH]`，可带 `-pre` / `+build` 后缀）。
    #[serde(default = "default_version")]
    pub version: String,
    /// 一句话描述。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// 包内入口文件相对路径。
    #[serde(default = "default_entry")]
    pub entry: String,
    /// 运行时档位（默认 `wasm`）。
    #[serde(default)]
    pub runtime_tier: RuntimeTier,
    /// 旁路进程入口表：逻辑名 → 包内相对路径。
    ///
    /// 只有 `runtime_tier = "sidecar"` 时才会被宿主使用；无论档位如何，这里
    /// 声明的每个路径都必须通过 [`is_safe_relative_path`]，逻辑名必须匹配
    /// `[a-z0-9_-]+` 且不以 `-` / `_` 开头结尾（`worker` 与 `macos-aarch64`
    /// 都合法，平台键只是一个约定而不是语法要求）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sidecar_entries: BTreeMap<String, String>,
    /// Icon Rail 挂载信息。
    #[serde(default)]
    pub navigation: NavigationSpec,
    /// 权限声明。
    #[serde(default)]
    pub permissions: PermissionSpec,
    /// 导出的能力（`[[exports]]`，兼容旧写法 `[[capabilities]]`）。
    #[serde(default, alias = "capabilities")]
    pub exports: Vec<CapabilitySpec>,
    /// 设置项声明（`[[settings]]`）。
    #[serde(default)]
    pub settings: Vec<SettingField>,
}

impl PluginManifest {
    /// 解析并校验 `plugin.toml`。
    pub fn from_toml(text: &str) -> Result<Self, ManifestError> {
        if text.len() > MAX_MANIFEST_BYTES {
            return Err(ManifestError::TooLarge { size: text.len() });
        }
        let manifest: Self = toml::from_str(text)?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// 序列化为 TOML（主要用于诊断、示例与回写）。
    pub fn to_toml(&self) -> Result<String, ManifestError> {
        Ok(toml::to_string_pretty(self)?)
    }

    /// 校验清单自身的一致性。
    ///
    /// 返回第一个错误即可：插件包只要有一项不合法就不应该被发现流程接受。
    pub fn validate(&self) -> Result<(), ManifestError> {
        if !is_valid_plugin_id(&self.id) {
            return Err(ManifestError::InvalidId(self.id.clone()));
        }
        if self.name.trim().is_empty() || self.name.chars().count() > MAX_PLUGIN_NAME_LEN {
            return Err(ManifestError::InvalidName);
        }
        if !is_valid_version(&self.version) {
            return Err(ManifestError::InvalidVersion(self.version.clone()));
        }
        if self.description.chars().count() > MAX_DESCRIPTION_LEN {
            return Err(ManifestError::DescriptionTooLong);
        }
        if !is_safe_relative_path(&self.entry) {
            return Err(ManifestError::InvalidEntry(self.entry.clone()));
        }
        for (name, path) in &self.sidecar_entries {
            if !is_valid_sidecar_key(name) {
                return Err(ManifestError::InvalidSidecarEntry(format!(
                    "逻辑名非法：`{name}`（要求 [a-z0-9_-]+，且不以 `-` / `_` 开头结尾）"
                )));
            }
            if !is_safe_relative_path(path) {
                return Err(ManifestError::InvalidSidecarEntry(format!(
                    "`{name}` 的路径非法：`{path}`（必须是包内安全相对路径）"
                )));
            }
        }
        self.navigation.validate()?;
        self.permissions
            .validate()
            .map_err(ManifestError::InvalidPermissions)?;
        if self.exports.len() > MAX_CAPABILITIES {
            return Err(ManifestError::InvalidCapability(format!(
                "导出能力数量超过上限 {MAX_CAPABILITIES}"
            )));
        }
        let mut seen = std::collections::BTreeSet::new();
        for capability in &self.exports {
            capability.validate()?;
            if !seen.insert(capability.method.as_str()) {
                return Err(ManifestError::DuplicateCapability(
                    capability.method.clone(),
                ));
            }
        }
        // 复用设置 Schema 的校验，避免清单校验与设置页渲染出现两套规则。
        self.settings_schema()?;
        Ok(())
    }

    /// 由 `[[settings]]` 构造设置 Schema（含默认值与约束校验）。
    pub fn settings_schema(&self) -> Result<SettingsSchema, SettingsError> {
        SettingsSchema::new(self.settings.clone())
    }

    /// 按方法名查找导出能力。
    pub fn capability(&self, method: &str) -> Option<&CapabilitySpec> {
        self.exports
            .iter()
            .find(|capability| capability.method == method)
    }

    /// 全部能力的全名（`<plugin_id>::<method>`），按声明顺序。
    pub fn qualified_capability_names(&self) -> Vec<String> {
        self.exports
            .iter()
            .map(|capability| capability.qualified_name(&self.id))
            .collect()
    }
}

impl NavigationSpec {
    fn validate(&self) -> Result<(), ManifestError> {
        if !NAVIGATION_ORDER_RANGE.contains(&self.order) {
            return Err(ManifestError::InvalidNavigation(format!(
                "order 必须在 {NAVIGATION_ORDER_RANGE:?} 内"
            )));
        }
        if self.label.trim().is_empty() || self.label.chars().count() > 64 {
            return Err(ManifestError::InvalidNavigation(
                "label 不能为空且不超过 64 字符".to_string(),
            ));
        }
        if is_custom_icon_path(&self.icon) {
            // 自定义图标：按包内相对路径校验，拒绝绝对路径、`..`、反斜杠与
            // Windows 盘符歧义（与插件入口同一套规则）。
            if !is_safe_relative_path(&self.icon) {
                return Err(ManifestError::InvalidNavigation(format!(
                    "icon 非法：`{}`（自定义图标必须是包内安全相对路径）",
                    self.icon
                )));
            }
            return Ok(());
        }
        if self.icon.is_empty()
            || self.icon.len() > 64
            || !self
                .icon
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        {
            return Err(ManifestError::InvalidNavigation(format!(
                "icon 非法：`{}`（仅允许小写字母、数字与 -，或以 .svg/.png 结尾的包内相对路径）",
                self.icon
            )));
        }
        Ok(())
    }
}

/// 插件 id 是否合法。
///
/// 规则：小写字母/数字开头结尾，只含小写字母、数字与 `.` `-` `_`，不含 `..`，
/// 长度不超过 [`MAX_PLUGIN_ID_LEN`]。这条规则同时承担路径安全职责：
/// 合法 id 不可能包含路径分隔符或 `..`，因此可以直接拼进
/// `<config_root>/plugins/<id>/`。
pub fn is_valid_plugin_id(id: &str) -> bool {
    if id.is_empty() || id.len() > MAX_PLUGIN_ID_LEN {
        return false;
    }
    let Some(first) = id.chars().next() else {
        return false;
    };
    if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
        return false;
    }
    let Some(last) = id.chars().last() else {
        return false;
    };
    if !last.is_ascii_lowercase() && !last.is_ascii_digit() {
        return false;
    }
    id.chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-' | '_'))
        && !id.contains("..")
}

/// 能力方法名是否合法：`<段>(.<段>)*`，段内允许小写字母、数字、`_`、`-`。
pub fn is_valid_method_name(method: &str) -> bool {
    if method.is_empty() || method.len() > MAX_METHOD_LEN {
        return false;
    }
    method.split('.').all(|segment| {
        !segment.is_empty()
            && segment.len() <= 64
            && !segment.starts_with('-')
            && !segment.ends_with('-')
            && segment
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-'))
    })
}

/// 总线白名单条目是否合法。
pub fn is_valid_bus_rule(rule: &str) -> bool {
    if rule == "*" {
        return true;
    }
    match rule.split_once("::") {
        None => is_valid_plugin_id(rule),
        Some((plugin_id, method)) => {
            is_valid_plugin_id(plugin_id) && (method == "*" || is_valid_method_name(method))
        }
    }
}

/// 旁路进程逻辑名是否合法：`[a-z0-9_-]+`，且不以 `-` / `_` 开头结尾。
///
/// 即长度不超过 [`MAX_SIDECAR_KEY_LEN`]、只含小写字母/数字/`-`/`_`，首尾不能是
/// 分隔符。规则刻意**不要求**出现 `-`：平台键是 `<os>-<arch>` 约定（如
/// `macos-aarch64`），但 `worker`、`daemon` 这类单角色逻辑名同样合法。这条规则
/// 只做「能安全拼进日志/文件名」的基本约束，不承担语义校验。
pub fn is_valid_sidecar_key(key: &str) -> bool {
    if key.is_empty() || key.len() > MAX_SIDECAR_KEY_LEN {
        return false;
    }
    if !key
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_'))
    {
        return false;
    }
    !(key.starts_with('-') || key.starts_with('_') || key.ends_with('-') || key.ends_with('_'))
}

/// 版本号是否形如 `MAJOR.MINOR[.PATCH][-pre][+build]`。
pub fn is_valid_version(version: &str) -> bool {
    if version.is_empty() || version.len() > 64 {
        return false;
    }
    let core = version.split(['-', '+']).next().unwrap_or_default();
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return false;
    }
    parts
        .iter()
        .all(|part| !part.is_empty() && part.len() <= 6 && part.chars().all(|c| c.is_ascii_digit()))
}

/// 是否是包内自定义图标路径（以 `.svg` / `.png` 结尾，大小写不敏感）。
///
/// 这是 [`NavigationSpec::icon`] 两种写法的分界：命中时按包内相对路径解析，
/// 否则按内置语义图标名解析。调用方仍需用 [`is_safe_relative_path`] 校验
/// 路径本身。
pub fn is_custom_icon_path(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    CUSTOM_ICON_EXTENSIONS
        .iter()
        .any(|extension| lower.ends_with(&format!(".{extension}")))
}

/// 是否是「包内安全相对路径」。
///
/// 允许 `bin/plugin.wasm` 这种嵌套路径，但拒绝绝对路径、`..`、空段、反斜杠
/// （反斜杠在 Unix 上是普通字符、在 Windows 上是分隔符，跨平台歧义一律拒绝）
/// 与 NUL。插件入口和设置里的路径授权都复用这条规则。
pub fn is_safe_relative_path(path: &str) -> bool {
    if path.is_empty() || path.len() > MAX_ENTRY_PATH_LEN || path.contains('\0') {
        return false;
    }
    if path.contains('\\') || path.starts_with('/') {
        return false;
    }
    path.split('/').all(|segment| {
        !segment.is_empty()
            && segment != "."
            && segment != ".."
            && segment
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    })
}

/// 清单错误。
#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    /// 清单内容过大。
    #[error("清单内容过大：{size} 字节（上限 {MAX_MANIFEST_BYTES} 字节）")]
    TooLarge {
        /// 实际字节数。
        size: usize,
    },
    /// TOML 解析失败。
    #[error("plugin.toml 解析失败：{0}")]
    Parse(#[from] toml::de::Error),
    /// TOML 序列化失败。
    #[error("plugin.toml 序列化失败：{0}")]
    Encode(#[from] toml::ser::Error),
    /// 插件 id 非法。
    #[error("插件 id 非法：`{0}`（仅小写字母/数字与 . - _，且不允许 `..`）")]
    InvalidId(String),
    /// 插件名非法。
    #[error("插件名不能为空且不超过 {MAX_PLUGIN_NAME_LEN} 字符")]
    InvalidName,
    /// 版本号非法。
    #[error("插件版本号非法：`{0}`（要求 MAJOR.MINOR[.PATCH]）")]
    InvalidVersion(String),
    /// 描述过长。
    #[error("插件描述超过 {MAX_DESCRIPTION_LEN} 字符")]
    DescriptionTooLong,
    /// 入口路径非法。
    #[error("插件入口路径非法：`{0}`（必须是包内相对路径，不允许 .. / 绝对路径 / 反斜杠）")]
    InvalidEntry(String),
    /// 旁路进程声明非法。
    #[error("旁路进程声明非法：{0}")]
    InvalidSidecarEntry(String),
    /// 导航信息非法。
    #[error("导航配置非法：{0}")]
    InvalidNavigation(String),
    /// 权限声明非法。
    #[error("权限声明非法：{0}")]
    InvalidPermissions(String),
    /// 能力声明非法。
    #[error("能力声明非法：{0}")]
    InvalidCapability(String),
    /// 能力重复。
    #[error("能力声明重复：`{0}`")]
    DuplicateCapability(String),
    /// 设置声明非法。
    #[error("设置声明非法：{0}")]
    InvalidSettings(#[from] SettingsError),
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL_MANIFEST: &str = r#"
id = "melody.notes"
name = "本地文档库"
version = "0.1.0"
description = "类 Obsidian 的本地 Markdown 知识库"
entry = "plugin.wasm"

[navigation]
icon = "book-open"
label = "文档库"
order = 100

[permissions]
fs_read = true
fs_write = true
http_domains = ["api.example.com", "*.example.com"]
kv = true
notifications = true
process_exec = false
bus_invoke = ["*"]

[[exports]]
method = "notes.search"
title = "搜索文档"
description = "按关键词搜索本地文档库"

[[exports]]
method = "notes.create"
title = "创建文档"
input_schema = { type = "object" }

[[settings]]
key = "root"
label = "文档目录"
type = "path"
directory = true

[[settings]]
key = "api_key"
label = "API Key"
type = "secret"

[[settings]]
key = "model"
label = "模型"
type = "select"
options = [{ value = "fast", label = "快速" }, { value = "quality", label = "高质量" }]
default = "quality"
"#;

    #[test]
    fn full_manifest_parses_and_validates() -> Result<(), Box<dyn std::error::Error>> {
        let manifest = PluginManifest::from_toml(FULL_MANIFEST)?;
        assert_eq!(manifest.id, "melody.notes");
        assert_eq!(manifest.name, "本地文档库");
        assert_eq!(manifest.version, "0.1.0");
        assert_eq!(manifest.entry, "plugin.wasm");
        assert_eq!(manifest.navigation.icon, "book-open");
        assert_eq!(manifest.navigation.label, "文档库");
        assert_eq!(manifest.navigation.order, 100);
        assert!(manifest.permissions.fs_read);
        assert!(manifest.permissions.allows_any_bus_target());
        assert_eq!(manifest.exports.len(), 2);
        assert_eq!(
            manifest.qualified_capability_names(),
            vec!["melody.notes::notes.search", "melody.notes::notes.create"]
        );
        assert!(manifest.capability("notes.search").is_some());
        assert!(manifest.capability("notes.delete").is_none());

        let schema = manifest.settings_schema()?;
        assert_eq!(schema.fields().len(), 3);
        assert_eq!(
            schema
                .defaults()
                .get("model")
                .and_then(|value| value.as_text()),
            Some("quality")
        );
        Ok(())
    }

    #[test]
    fn minimal_manifest_uses_defaults() -> Result<(), Box<dyn std::error::Error>> {
        let manifest = PluginManifest::from_toml(
            r#"
id = "melody.minimal"
name = "最小插件"

[navigation]
label = "最小"
"#,
        )?;
        assert_eq!(manifest.version, "0.1.0");
        assert_eq!(manifest.entry, "plugin.wasm");
        assert_eq!(manifest.navigation.icon, "puzzle");
        assert_eq!(manifest.navigation.order, 100);
        assert!(manifest.exports.is_empty());
        assert!(manifest.settings.is_empty());
        assert!(!manifest.permissions.fs_read);
        Ok(())
    }

    #[test]
    fn manifest_roundtrips_through_toml() -> Result<(), Box<dyn std::error::Error>> {
        let manifest = PluginManifest::from_toml(FULL_MANIFEST)?;
        let encoded = manifest.to_toml()?;
        let decoded = PluginManifest::from_toml(&encoded)?;
        assert_eq!(decoded, manifest);
        Ok(())
    }

    #[test]
    fn manifest_roundtrips_through_json() -> Result<(), Box<dyn std::error::Error>> {
        let manifest = PluginManifest::from_toml(FULL_MANIFEST)?;
        let json = serde_json::to_string(&manifest)?;
        let decoded: PluginManifest = serde_json::from_str(&json)?;
        assert_eq!(decoded, manifest);
        Ok(())
    }

    #[test]
    fn legacy_capabilities_alias_is_accepted() -> Result<(), Box<dyn std::error::Error>> {
        let manifest = PluginManifest::from_toml(
            r#"
id = "melody.legacy"
name = "旧插件"

[navigation]
label = "旧"

[[capabilities]]
method = "legacy.run"
title = "运行"
"#,
        )?;
        assert_eq!(manifest.exports.len(), 1);
        assert_eq!(manifest.exports[0].method, "legacy.run");
        Ok(())
    }

    #[test]
    fn invalid_ids_are_rejected() {
        for id in [
            "",
            "Melody.Notes",
            "-lead",
            "trail-",
            "with space",
            "a..b",
            "../evil",
            "a/b",
            "有中文",
        ] {
            let toml = format!("id = \"{id}\"\nname = \"X\"\n\n[navigation]\nlabel = \"X\"\n");
            let result = PluginManifest::from_toml(&toml);
            assert!(
                matches!(result, Err(ManifestError::InvalidId(_))),
                "非法 id 必须被拒绝：{id}"
            );
        }
    }

    #[test]
    fn unsafe_entry_paths_are_rejected() {
        for entry in [
            "../evil.wasm",
            "/etc/passwd",
            "bin/../../evil.wasm",
            "bin\\\\evil.wasm",
            "a//b.wasm",
            ".hidden/../x.wasm",
            "",
        ] {
            let toml = format!(
                "id = \"melody.x\"\nname = \"X\"\nentry = \"{entry}\"\n\n[navigation]\nlabel = \"X\"\n"
            );
            let result = PluginManifest::from_toml(&toml);
            assert!(
                matches!(result, Err(ManifestError::InvalidEntry(_))),
                "非法入口必须被拒绝：{entry}"
            );
        }
        assert!(is_safe_relative_path("bin/plugin.wasm"));
        assert!(is_safe_relative_path("plugin.wasm"));
        assert!(!is_safe_relative_path("."));
        assert!(!is_safe_relative_path("./plugin.wasm"));
    }

    #[test]
    fn duplicate_exports_are_rejected() {
        let toml = r#"
id = "melody.x"
name = "X"

[navigation]
label = "X"

[[exports]]
method = "x.run"
title = "运行"

[[exports]]
method = "x.run"
title = "再运行一次"
"#;
        assert!(matches!(
            PluginManifest::from_toml(toml),
            Err(ManifestError::DuplicateCapability(_))
        ));
    }

    #[test]
    fn invalid_methods_and_empty_titles_are_rejected() {
        for (method, title) in [
            ("Run", "运行"),
            ("", "运行"),
            ("a..b", "运行"),
            ("a.", "运行"),
            ("a b", "运行"),
            ("a.b", ""),
        ] {
            let toml = format!(
                "id = \"melody.x\"\nname = \"X\"\n\n[navigation]\nlabel = \"X\"\n\n[[exports]]\nmethod = \"{method}\"\ntitle = \"{title}\"\n"
            );
            assert!(
                PluginManifest::from_toml(&toml).is_err(),
                "非法能力必须被拒绝：{method} / {title}"
            );
        }
        assert!(is_valid_method_name("notes.search"));
        assert!(is_valid_method_name("a.b_c-d2"));
        assert!(!is_valid_method_name("a::b"));
    }

    #[test]
    fn invalid_navigation_is_rejected() {
        for nav in [
            "[navigation]\nlabel = \"\"\n",
            "[navigation]\nicon = \"Book Open\"\nlabel = \"X\"\n",
            "[navigation]\nlabel = \"X\"\norder = -1\n",
            "[navigation]\nlabel = \"X\"\norder = 99999\n",
        ] {
            let toml = format!("id = \"melody.x\"\nname = \"X\"\n\n{nav}");
            assert!(
                PluginManifest::from_toml(&toml).is_err(),
                "非法导航必须被拒绝：{nav}"
            );
        }
    }

    #[test]
    fn custom_icon_paths_are_validated_as_package_relative_paths() {
        // 合法的内置语义名与包内自定义图标路径都必须通过。
        for icon in [
            "book-open",
            "puzzle",
            "icon.svg",
            "assets/icon.png",
            "assets/icons/app.icon.svg",
            "ICON.SVG",
        ] {
            let toml = format!(
                "id = \"melody.x\"\nname = \"X\"\n\n[navigation]\nicon = \"{icon}\"\nlabel = \"X\"\n"
            );
            assert!(
                PluginManifest::from_toml(&toml).is_ok(),
                "合法图标必须通过：{icon}"
            );
            assert_eq!(
                is_custom_icon_path(icon),
                icon.to_ascii_lowercase().ends_with(".svg")
                    || icon.to_ascii_lowercase().ends_with(".png"),
                "自定义图标判定必须只看扩展名：{icon}"
            );
        }

        // 自定义图标路径的越界写法一律拒绝（路径穿越、绝对路径、反斜杠、空段）。
        for icon in [
            "../icon.svg",
            "assets/../../icon.svg",
            "/etc/icon.svg",
            // TOML 基本字符串里的反斜杠需要转义成 `\\`，解析后才是单反斜杠路径。
            "assets\\\\icon.svg",
            "./icon.svg",
            "assets//icon.svg",
            "icon.webp",
        ] {
            let toml = format!(
                "id = \"melody.x\"\nname = \"X\"\n\n[navigation]\nicon = \"{icon}\"\nlabel = \"X\"\n"
            );
            assert!(
                matches!(
                    PluginManifest::from_toml(&toml),
                    Err(ManifestError::InvalidNavigation(_))
                ),
                "非法图标必须被拒绝：{icon}"
            );
        }

        // 内置语义名仍然受 64 字符长度与字符集约束。
        let long_name = "a".repeat(65);
        let toml = format!(
            "id = \"melody.x\"\nname = \"X\"\n\n[navigation]\nicon = \"{long_name}\"\nlabel = \"X\"\n"
        );
        assert!(matches!(
            PluginManifest::from_toml(&toml),
            Err(ManifestError::InvalidNavigation(_))
        ));
    }

    #[test]
    fn invalid_permissions_are_rejected() {
        for permissions in [
            "[permissions]\nhttp_domains = [\"https://evil.com\"]\n",
            "[permissions]\nhttp_domains = [\"evil.com/path\"]\n",
            "[permissions]\nbus_invoke = [\"../evil\"]\n",
            "[permissions]\nbus_invoke = [\"melody.notes::bad method\"]\n",
        ] {
            let toml = format!(
                "id = \"melody.x\"\nname = \"X\"\n\n[navigation]\nlabel = \"X\"\n\n{permissions}"
            );
            assert!(
                matches!(
                    PluginManifest::from_toml(&toml),
                    Err(ManifestError::InvalidPermissions(_))
                ),
                "非法权限必须被拒绝：{permissions}"
            );
        }
    }

    #[test]
    fn invalid_versions_are_rejected() {
        for version in ["1", "1.", "1.a", "v1.0", "1.0.0.0", ""] {
            let toml = format!(
                "id = \"melody.x\"\nname = \"X\"\nversion = \"{version}\"\n\n[navigation]\nlabel = \"X\"\n"
            );
            assert!(
                matches!(
                    PluginManifest::from_toml(&toml),
                    Err(ManifestError::InvalidVersion(_))
                ),
                "非法版本必须被拒绝：{version}"
            );
        }
        assert!(is_valid_version("0.1.0"));
        assert!(is_valid_version("1.2"));
        assert!(is_valid_version("1.2.3-beta.1"));
        assert!(is_valid_version("1.2.3+build.5"));
    }

    #[test]
    fn oversized_manifest_is_rejected_before_parsing() {
        let huge = "x".repeat(MAX_MANIFEST_BYTES + 1);
        assert!(matches!(
            PluginManifest::from_toml(&huge),
            Err(ManifestError::TooLarge { .. })
        ));
    }

    #[test]
    fn missing_required_fields_fail_to_parse() {
        assert!(PluginManifest::from_toml("id = \"melody.x\"\n").is_err());
        assert!(PluginManifest::from_toml("name = \"X\"\n").is_err());
    }

    #[test]
    fn input_schema_must_be_json_object() {
        let toml = r#"
id = "melody.x"
name = "X"

[navigation]
label = "X"

[[exports]]
method = "x.run"
title = "运行"
input_schema = "not-an-object"
"#;
        assert!(matches!(
            PluginManifest::from_toml(toml),
            Err(ManifestError::InvalidCapability(_))
        ));
    }

    const SIDECAR_MANIFEST: &str = r#"
id = "melody.sidecar"
name = "旁路插件"
version = "0.3.0"
runtime_tier = "sidecar"

[navigation]
label = "旁路"

[sidecar_entries]
worker-http = "bin/worker"
helper-cpu = "bin/helper.exe"
"#;

    #[test]
    fn runtime_tier_and_sidecar_entries_roundtrip() -> Result<(), Box<dyn std::error::Error>> {
        let manifest = PluginManifest::from_toml(SIDECAR_MANIFEST)?;
        assert_eq!(manifest.runtime_tier, RuntimeTier::Sidecar);
        assert_eq!(manifest.sidecar_entries.len(), 2);
        assert_eq!(
            manifest
                .sidecar_entries
                .get("worker-http")
                .map(String::as_str),
            Some("bin/worker")
        );

        // TOML 往返。
        let encoded = manifest.to_toml()?;
        assert!(encoded.contains("runtime_tier = \"sidecar\""));
        let decoded = PluginManifest::from_toml(&encoded)?;
        assert_eq!(decoded, manifest);

        // JSON 往返。
        let json = serde_json::to_string(&manifest)?;
        assert!(json.contains("\"runtime_tier\":\"sidecar\""));
        let decoded: PluginManifest = serde_json::from_str(&json)?;
        assert_eq!(decoded, manifest);
        Ok(())
    }

    #[test]
    fn legacy_manifest_without_runtime_fields_uses_defaults(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let manifest = PluginManifest::from_toml(FULL_MANIFEST)?;
        assert_eq!(manifest.runtime_tier, RuntimeTier::Wasm);
        assert!(manifest.sidecar_entries.is_empty());
        // 空表不参与序列化，旧清单回写不会凭空多出一段。
        let encoded = manifest.to_toml()?;
        assert!(!encoded.contains("[sidecar_entries]"));

        // 旧 JSON（完全没有这两个字段）同样可解析。
        let legacy_json = r#"{
            "id": "melody.legacy",
            "name": "旧插件",
            "entry": "plugin.wasm",
            "navigation": {"icon": "puzzle", "label": "旧", "order": 100}
        }"#;
        let decoded: PluginManifest = serde_json::from_str(legacy_json)?;
        assert_eq!(decoded.runtime_tier, RuntimeTier::Wasm);
        assert!(decoded.sidecar_entries.is_empty());
        decoded.validate()?;
        Ok(())
    }

    #[test]
    fn invalid_sidecar_entries_are_rejected() {
        for (entry, path) in [
            ("Worker", "bin/worker"),
            ("worker_", "bin/worker"),
            ("_worker", "bin/worker"),
            ("worker-", "bin/worker"),
            ("-worker", "bin/worker"),
            ("worker http", "bin/worker"),
            ("worker-http", "../worker"),
            ("worker-http", "/usr/bin/worker"),
            ("worker-http", "bin\\\\worker"),
            ("worker-http", ""),
        ] {
            let toml = format!(
                "id = \"melody.x\"\nname = \"X\"\n\n[navigation]\nlabel = \"X\"\n\n[sidecar_entries]\n\"{entry}\" = \"{path}\"\n"
            );
            assert!(
                matches!(
                    PluginManifest::from_toml(&toml),
                    Err(ManifestError::InvalidSidecarEntry(_))
                ),
                "非法旁路声明必须被拒绝：{entry} = {path}"
            );
        }

        // 逻辑名规则本身：不要求含 `-`，裸键（`worker`）与平台键都合法。
        for ok in [
            "worker",
            "daemon",
            "macos-aarch64",
            "windows-x86_64",
            "worker-http",
            "daemon-gpu-0",
            "a--b",
            "a_b-c1",
        ] {
            assert!(is_valid_sidecar_key(ok), "必须接受：{ok}");
        }
        for bad in [
            "",
            "-worker",
            "worker-",
            "_worker",
            "worker_",
            "Worker-Http",
            "worker.http",
            "a b-c",
            "../x",
        ] {
            assert!(!is_valid_sidecar_key(bad), "必须拒绝：{bad}");
        }
        assert!(!is_valid_sidecar_key(&format!(
            "{}-x",
            "a".repeat(MAX_SIDECAR_KEY_LEN)
        )));
    }

    #[test]
    fn runtime_tier_serializes_as_snake_case() -> Result<(), serde_json::Error> {
        assert_eq!(RuntimeTier::default(), RuntimeTier::Wasm);
        assert_eq!(serde_json::to_string(&RuntimeTier::Wasm)?, "\"wasm\"");
        assert_eq!(serde_json::to_string(&RuntimeTier::Sidecar)?, "\"sidecar\"");
        assert!(serde_json::from_str::<RuntimeTier>("\"process\"").is_err());
        Ok(())
    }
}
