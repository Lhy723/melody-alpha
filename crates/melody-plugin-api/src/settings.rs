//! 统一设置 Schema：插件声明设置项，宿主按声明渲染并持久化。
//!
//! 设计要点：
//! - [`SettingField`] 用带 `type` 标签的枚举表达六种字段类型，`plugin.toml` 里
//!   写成 `[[settings]]` + `type = "..."`，既扁平又不依赖 `serde(flatten)` 的
//!   中间表示细节；
//! - [`SettingsValues`] 落盘格式就是一张「键 → 标量」的 JSON 表，可人工编辑；
//! - [`SettingsSchema`] 负责默认值、类型校验与越界钳制：插件改坏 `settings.json`
//!   或用户手工填入非法值时，宿主只会回退到默认值，绝不让脏数据进入插件。

use std::collections::BTreeMap;

use serde::{
    de::{self, Visitor},
    Deserialize, Deserializer, Serialize, Serializer,
};

/// 单个插件的设置字段数量上限。
pub const MAX_SETTINGS_FIELDS: usize = 64;
/// 设置键长度上限。
pub const MAX_SETTING_KEY_LEN: usize = 64;
/// 设置项标签长度上限。
pub const MAX_SETTING_LABEL_LEN: usize = 128;
/// 设置项描述长度上限。
pub const MAX_SETTING_DESCRIPTION_LEN: usize = 1024;
/// 普通文本设置值长度上限。
pub const MAX_SETTING_TEXT_LEN: usize = 4096;
/// 密钥类设置值长度上限（比普通文本宽松，容纳长 API Key / 私钥）。
pub const MAX_SETTING_SECRET_LEN: usize = 8192;
/// `Select` 字段的选项数量上限。
pub const MAX_SELECT_OPTIONS: usize = 64;
/// 路径类设置值长度上限。
pub const MAX_SETTING_PATH_LEN: usize = 4096;

/// 设置值：落盘 JSON 里的标量。
///
/// 用自定义 `Deserialize` 而不是 `#[serde(untagged)]`，是为了让 TOML
/// 里写成整数的默认值（如 `default = 100`）也能落到 [`SettingValue::Number`]，
/// 不会因为 `f64` 只接受浮点字面量而解析失败。
#[derive(Debug, Clone, PartialEq)]
pub enum SettingValue {
    /// 布尔值（开关）。
    Bool(bool),
    /// 数值（滑块/数字输入）。
    Number(f64),
    /// 文本（普通文本、密钥、下拉选项值、路径都归一到文本）。
    Text(String),
}

impl SettingValue {
    /// 类型名，用于错误提示与 UI 渲染。
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Bool(_) => "bool",
            Self::Number(_) => "number",
            Self::Text(_) => "text",
        }
    }

    /// 取布尔值。
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            Self::Number(_) | Self::Text(_) => None,
        }
    }

    /// 取数值。
    pub fn as_number(&self) -> Option<f64> {
        match self {
            Self::Number(value) => Some(*value),
            Self::Bool(_) | Self::Text(_) => None,
        }
    }

    /// 取文本。
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(value) => Some(value.as_str()),
            Self::Bool(_) | Self::Number(_) => None,
        }
    }
}

impl Serialize for SettingValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Bool(value) => serializer.serialize_bool(*value),
            Self::Number(value) => serializer.serialize_f64(*value),
            Self::Text(value) => serializer.serialize_str(value),
        }
    }
}

impl<'de> Deserialize<'de> for SettingValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ValueVisitor;

        impl Visitor<'_> for ValueVisitor {
            type Value = SettingValue;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("布尔、数字或字符串")
            }

            fn visit_bool<E: de::Error>(self, value: bool) -> Result<Self::Value, E> {
                Ok(SettingValue::Bool(value))
            }

            fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
                Ok(SettingValue::Number(value as f64))
            }

            fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(SettingValue::Number(value as f64))
            }

            fn visit_f64<E: de::Error>(self, value: f64) -> Result<Self::Value, E> {
                Ok(SettingValue::Number(value))
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(SettingValue::Text(value.to_string()))
            }

            fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
                Ok(SettingValue::Text(value))
            }
        }

        deserializer.deserialize_any(ValueVisitor)
    }
}

/// 一个插件设置表的完整快照（键 → 标量）。
///
/// `BTreeMap` 保证序列化顺序稳定，方便 diff 与人工编辑。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SettingsValues(BTreeMap<String, SettingValue>);

impl SettingsValues {
    /// 空表。
    pub fn new() -> Self {
        Self(BTreeMap::new())
    }

    /// 读取某个键。
    pub fn get(&self, key: &str) -> Option<&SettingValue> {
        self.0.get(key)
    }

    /// 写入某个键，返回被替换的旧值。
    pub fn insert(&mut self, key: impl Into<String>, value: SettingValue) -> Option<SettingValue> {
        self.0.insert(key.into(), value)
    }

    /// 删除某个键。
    pub fn remove(&mut self, key: &str) -> Option<SettingValue> {
        self.0.remove(key)
    }

    /// 键值对迭代器（按键排序）。
    pub fn iter(&self) -> impl Iterator<Item = (&String, &SettingValue)> {
        self.0.iter()
    }

    /// 字段数量。
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// 是否为空表。
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// 底层映射。
    pub fn as_map(&self) -> &BTreeMap<String, SettingValue> {
        &self.0
    }

    /// 取出底层映射。
    pub fn into_map(self) -> BTreeMap<String, SettingValue> {
        self.0
    }
}

impl From<BTreeMap<String, SettingValue>> for SettingsValues {
    fn from(map: BTreeMap<String, SettingValue>) -> Self {
        Self(map)
    }
}

impl FromIterator<(String, SettingValue)> for SettingsValues {
    fn from_iter<I: IntoIterator<Item = (String, SettingValue)>>(iter: I) -> Self {
        Self(iter.into_iter().collect())
    }
}

/// 下拉选项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectOption {
    /// 落盘/回传给插件的值。
    pub value: String,
    /// 展示给用户的文案。
    pub label: String,
}

impl SelectOption {
    /// 新建一个选项。
    pub fn new(value: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            label: label.into(),
        }
    }
}

/// 插件声明的一个设置项。
///
/// `type` 是序列化标签，对应 `plugin.toml` 的 `type = "bool" | "text" |
/// "secret" | "select" | "path" | "number"`。每个变体都自带 `key` / `label`
/// 等公共字段，避免依赖 `serde(flatten)` 在不同格式上的行为差异。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SettingField {
    /// 开关。
    Bool {
        /// 设置键。
        key: String,
        /// 展示文案。
        label: String,
        /// 辅助说明。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        /// 默认值。
        #[serde(default)]
        default: bool,
    },
    /// 单行文本。
    Text {
        /// 设置键。
        key: String,
        /// 展示文案。
        label: String,
        /// 辅助说明。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        /// 默认值。
        #[serde(default)]
        default: String,
    },
    /// 掩码文本（API Key 等）。
    Secret {
        /// 设置键。
        key: String,
        /// 展示文案。
        label: String,
        /// 辅助说明。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        /// 默认值。
        #[serde(default)]
        default: String,
    },
    /// 下拉选择。
    Select {
        /// 设置键。
        key: String,
        /// 展示文案。
        label: String,
        /// 辅助说明。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        /// 候选值（至少一个）。
        options: Vec<SelectOption>,
        /// 默认值；缺省时取第一个选项。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<String>,
    },
    /// 本机路径（同时作为该插件的 `fs` 授权根目录）。
    Path {
        /// 设置键。
        key: String,
        /// 展示文案。
        label: String,
        /// 辅助说明。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        /// 是否只能选择目录。
        #[serde(default)]
        directory: bool,
        /// 默认值；空串表示「未设置」。
        #[serde(default)]
        default: String,
    },
    /// 数值滑块。
    Number {
        /// 设置键。
        key: String,
        /// 展示文案。
        label: String,
        /// 辅助说明。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        /// 下限。
        min: f64,
        /// 上限。
        max: f64,
        /// 步进。
        #[serde(default = "default_step")]
        step: f64,
        /// 默认值；缺省时取 `min`。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<f64>,
    },
}

fn default_step() -> f64 {
    1.0
}

impl SettingField {
    /// 设置键。
    pub fn key(&self) -> &str {
        match self {
            Self::Bool { key, .. }
            | Self::Text { key, .. }
            | Self::Secret { key, .. }
            | Self::Select { key, .. }
            | Self::Path { key, .. }
            | Self::Number { key, .. } => key,
        }
    }

    /// 展示文案。
    pub fn label(&self) -> &str {
        match self {
            Self::Bool { label, .. }
            | Self::Text { label, .. }
            | Self::Secret { label, .. }
            | Self::Select { label, .. }
            | Self::Path { label, .. }
            | Self::Number { label, .. } => label,
        }
    }

    /// 辅助说明。
    pub fn description(&self) -> Option<&str> {
        match self {
            Self::Bool { description, .. }
            | Self::Text { description, .. }
            | Self::Secret { description, .. }
            | Self::Select { description, .. }
            | Self::Path { description, .. }
            | Self::Number { description, .. } => description.as_deref(),
        }
    }

    /// 是否掩码展示。
    pub fn is_secret(&self) -> bool {
        matches!(self, Self::Secret { .. })
    }

    /// 下拉选项（非 `Select` 返回空切片）。
    pub fn options(&self) -> &[SelectOption] {
        match self {
            Self::Select { options, .. } => options,
            _ => &[],
        }
    }

    /// 数值范围（非 `Number` 返回 `None`）。
    pub fn number_range(&self) -> Option<(f64, f64, f64)> {
        match self {
            Self::Number { min, max, step, .. } => Some((*min, *max, *step)),
            _ => None,
        }
    }

    /// 路径字段是否只接受目录。
    pub fn path_is_directory(&self) -> bool {
        match self {
            Self::Path { directory, .. } => *directory,
            _ => true,
        }
    }

    /// 默认值（类型与字段一致）。
    pub fn default_value(&self) -> SettingValue {
        match self {
            Self::Bool { default, .. } => SettingValue::Bool(*default),
            Self::Text { default, .. } | Self::Secret { default, .. } => {
                SettingValue::Text(default.clone())
            }
            Self::Select {
                options, default, ..
            } => SettingValue::Text(
                default
                    .clone()
                    .or_else(|| options.first().map(|option| option.value.clone()))
                    .unwrap_or_default(),
            ),
            Self::Path { default, .. } => SettingValue::Text(default.clone()),
            Self::Number { min, default, .. } => SettingValue::Number(default.unwrap_or(*min)),
        }
    }

    /// 值类型名（用于错误提示）。
    pub fn value_type_name(&self) -> &'static str {
        match self {
            Self::Bool { .. } => "bool",
            Self::Text { .. } | Self::Secret { .. } | Self::Select { .. } | Self::Path { .. } => {
                "text"
            }
            Self::Number { .. } => "number",
        }
    }

    /// 校验并归一化一个值；非法时返回 `None`。
    pub fn coerce(&self, value: &SettingValue) -> Option<SettingValue> {
        match self {
            Self::Bool { .. } => match value {
                SettingValue::Bool(_) => Some(value.clone()),
                SettingValue::Number(_) | SettingValue::Text(_) => None,
            },
            Self::Text { .. } => match value {
                SettingValue::Text(text)
                    if text.len() <= MAX_SETTING_TEXT_LEN && !text.contains('\0') =>
                {
                    Some(SettingValue::Text(text.clone()))
                }
                SettingValue::Bool(_) | SettingValue::Number(_) | SettingValue::Text(_) => None,
            },
            Self::Secret { .. } => match value {
                SettingValue::Text(text)
                    if text.len() <= MAX_SETTING_SECRET_LEN && !text.contains('\0') =>
                {
                    Some(SettingValue::Text(text.clone()))
                }
                SettingValue::Bool(_) | SettingValue::Number(_) | SettingValue::Text(_) => None,
            },
            Self::Select { options, .. } => match value {
                SettingValue::Text(text) if options.iter().any(|option| option.value == *text) => {
                    Some(SettingValue::Text(text.clone()))
                }
                SettingValue::Bool(_) | SettingValue::Number(_) | SettingValue::Text(_) => None,
            },
            Self::Path { .. } => match value {
                SettingValue::Text(text) => {
                    let trimmed = text.trim();
                    if trimmed.is_empty() {
                        Some(SettingValue::Text(String::new()))
                    } else if is_valid_setting_path(trimmed) {
                        Some(SettingValue::Text(trimmed.to_string()))
                    } else {
                        None
                    }
                }
                SettingValue::Bool(_) | SettingValue::Number(_) => None,
            },
            Self::Number { min, max, .. } => match value {
                SettingValue::Number(number) if number.is_finite() => {
                    Some(SettingValue::Number(number.clamp(*min, *max)))
                }
                SettingValue::Bool(_) | SettingValue::Text(_) | SettingValue::Number(_) => None,
            },
        }
    }

    /// 校验单个字段声明本身是否合法。
    fn validate(&self) -> Result<(), SettingsError> {
        let key = self.key();
        if !is_valid_setting_key(key) {
            return Err(SettingsError::InvalidKey(key.to_string()));
        }
        let label = self.label();
        if label.trim().is_empty() || label.chars().count() > MAX_SETTING_LABEL_LEN {
            return Err(SettingsError::EmptyLabel(key.to_string()));
        }
        if self
            .description()
            .is_some_and(|text| text.chars().count() > MAX_SETTING_DESCRIPTION_LEN)
        {
            return Err(SettingsError::InvalidValue {
                key: key.to_string(),
                reason: "描述过长".to_string(),
            });
        }

        match self {
            Self::Bool { .. } => Ok(()),
            Self::Text { default, .. } => {
                if default.len() > MAX_SETTING_TEXT_LEN {
                    return Err(SettingsError::InvalidDefault {
                        key: key.to_string(),
                        reason: "默认文本超过长度上限".to_string(),
                    });
                }
                Ok(())
            }
            Self::Secret { default, .. } => {
                if default.len() > MAX_SETTING_SECRET_LEN {
                    return Err(SettingsError::InvalidDefault {
                        key: key.to_string(),
                        reason: "默认密钥超过长度上限".to_string(),
                    });
                }
                Ok(())
            }
            Self::Select {
                options, default, ..
            } => {
                if options.is_empty() || options.len() > MAX_SELECT_OPTIONS {
                    return Err(SettingsError::InvalidOptions {
                        key: key.to_string(),
                        reason: format!("选项数量必须在 1..={MAX_SELECT_OPTIONS}"),
                    });
                }
                let mut seen = std::collections::BTreeSet::new();
                for option in options {
                    if option.value.is_empty() || option.value.chars().count() > 128 {
                        return Err(SettingsError::InvalidOptions {
                            key: key.to_string(),
                            reason: "选项 value 不能为空且长度不超过 128".to_string(),
                        });
                    }
                    if option.label.trim().is_empty() {
                        return Err(SettingsError::InvalidOptions {
                            key: key.to_string(),
                            reason: "选项 label 不能为空".to_string(),
                        });
                    }
                    if !seen.insert(option.value.as_str()) {
                        return Err(SettingsError::InvalidOptions {
                            key: key.to_string(),
                            reason: format!("选项 value 重复：{}", option.value),
                        });
                    }
                }
                if let Some(default) = default {
                    if !options.iter().any(|option| option.value == *default) {
                        return Err(SettingsError::InvalidDefault {
                            key: key.to_string(),
                            reason: format!("默认值 `{default}` 不在选项列表中"),
                        });
                    }
                }
                Ok(())
            }
            Self::Path { default, .. } => {
                if !default.is_empty() && !is_valid_setting_path(default) {
                    return Err(SettingsError::InvalidDefault {
                        key: key.to_string(),
                        reason: "路径必须是绝对路径且不含 `..`".to_string(),
                    });
                }
                Ok(())
            }
            Self::Number {
                min,
                max,
                step,
                default,
                ..
            } => {
                if !min.is_finite() || !max.is_finite() || min >= max {
                    return Err(SettingsError::InvalidNumber {
                        key: key.to_string(),
                        reason: "必须满足有限且 min < max".to_string(),
                    });
                }
                if !step.is_finite() || *step <= 0.0 {
                    return Err(SettingsError::InvalidNumber {
                        key: key.to_string(),
                        reason: "step 必须是有限正数".to_string(),
                    });
                }
                if let Some(default) = default {
                    if !default.is_finite() || *default < *min || *default > *max {
                        return Err(SettingsError::InvalidDefault {
                            key: key.to_string(),
                            reason: "默认值必须是范围内有限数".to_string(),
                        });
                    }
                }
                Ok(())
            }
        }
    }
}

/// 设置键是否合法：小写字母/数字开头，只含小写字母、数字与 `.` `-` `_`。
pub fn is_valid_setting_key(key: &str) -> bool {
    if key.is_empty() || key.len() > MAX_SETTING_KEY_LEN {
        return false;
    }
    let Some(first) = key.chars().next() else {
        return false;
    };
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    key.chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-' | '_'))
        && !key.contains("..")
        && !key.ends_with('.')
}

/// 路径类设置值是否合法：绝对路径、无 `..`、无 NUL、长度受限。
///
/// 这里只做字面校验；真正的「是否落在授权目录内」由宿主在桥接 `fs` 能力时
/// 再按授权根目录做一次解析（见 `melody-core` 的 `resolve_authorized_path`）。
pub fn is_valid_setting_path(value: &str) -> bool {
    if value.is_empty() || value.len() > MAX_SETTING_PATH_LEN || value.contains('\0') {
        return false;
    }
    let path = std::path::Path::new(value);
    if !path.is_absolute() {
        return false;
    }
    path.components()
        .all(|component| !matches!(component, std::path::Component::ParentDir))
}

/// 设置 Schema 的错误。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SettingsError {
    /// 字段数量超限。
    #[error("设置字段过多：{count}（上限 {MAX_SETTINGS_FIELDS}）")]
    TooManyFields {
        /// 实际数量。
        count: usize,
    },
    /// 设置键非法。
    #[error("设置键非法：`{0}`")]
    InvalidKey(String),
    /// 设置键重复。
    #[error("设置键重复：`{0}`")]
    DuplicateKey(String),
    /// 标签为空。
    #[error("设置项 `{0}` 的标签不能为空")]
    EmptyLabel(String),
    /// 下拉选项非法。
    #[error("设置项 `{key}` 的下拉选项非法：{reason}")]
    InvalidOptions {
        /// 设置键。
        key: String,
        /// 原因。
        reason: String,
    },
    /// 默认值非法。
    #[error("设置项 `{key}` 的默认值非法：{reason}")]
    InvalidDefault {
        /// 设置键。
        key: String,
        /// 原因。
        reason: String,
    },
    /// 数值范围非法。
    #[error("设置项 `{key}` 的数值范围非法：{reason}")]
    InvalidNumber {
        /// 设置键。
        key: String,
        /// 原因。
        reason: String,
    },
    /// 未知设置键。
    #[error("设置项 `{0}` 未在 schema 中声明")]
    UnknownKey(String),
    /// 值类型不匹配。
    #[error("设置项 `{key}` 的值类型不匹配（期望 {expected}）")]
    TypeMismatch {
        /// 设置键。
        key: String,
        /// 期望类型。
        expected: &'static str,
    },
    /// 值非法。
    #[error("设置项 `{key}` 的值非法：{reason}")]
    InvalidValue {
        /// 设置键。
        key: String,
        /// 原因。
        reason: String,
    },
}

/// 一个插件声明设置项的有序集合。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SettingsSchema {
    fields: Vec<SettingField>,
}

impl SettingsSchema {
    /// 校验并构造 Schema。
    pub fn new(fields: Vec<SettingField>) -> Result<Self, SettingsError> {
        if fields.len() > MAX_SETTINGS_FIELDS {
            return Err(SettingsError::TooManyFields {
                count: fields.len(),
            });
        }
        let mut seen = std::collections::BTreeSet::new();
        for field in &fields {
            field.validate()?;
            if !seen.insert(field.key().to_string()) {
                return Err(SettingsError::DuplicateKey(field.key().to_string()));
            }
        }
        Ok(Self { fields })
    }

    /// 空 Schema。
    pub fn empty() -> Self {
        Self { fields: Vec::new() }
    }

    /// 字段列表。
    pub fn fields(&self) -> &[SettingField] {
        &self.fields
    }

    /// 按设置键查找字段。
    pub fn field(&self, key: &str) -> Option<&SettingField> {
        self.fields.iter().find(|field| field.key() == key)
    }

    /// 是否没有任何字段。
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    /// 全部默认值。
    pub fn defaults(&self) -> SettingsValues {
        self.fields
            .iter()
            .map(|field| (field.key().to_string(), field.default_value()))
            .collect()
    }

    /// 用已保存的值覆盖默认值，丢弃未知键与非法值。
    ///
    /// 这是「默认值合并」的唯一入口：不会因为 `settings.json` 里出现历史键或
    /// 手工填错的类型而让整张设置表失效。
    pub fn merge(&self, saved: &SettingsValues) -> SettingsValues {
        let mut merged = self.defaults();
        for (key, value) in saved.iter() {
            if let Some(field) = self.field(key) {
                if let Some(coerced) = field.coerce(value) {
                    merged.insert(key.clone(), coerced);
                }
            }
        }
        merged
    }

    /// 严格校验单个值（用于写入前的显式检查）。
    pub fn validate_value(
        &self,
        key: &str,
        value: &SettingValue,
    ) -> Result<SettingValue, SettingsError> {
        let field = self
            .field(key)
            .ok_or_else(|| SettingsError::UnknownKey(key.to_string()))?;
        if value.type_name() != field.value_type_name() {
            return Err(SettingsError::TypeMismatch {
                key: key.to_string(),
                expected: field.value_type_name(),
            });
        }
        field
            .coerce(value)
            .ok_or_else(|| SettingsError::InvalidValue {
                key: key.to_string(),
                reason: "值未通过字段约束".to_string(),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_schema() -> Result<SettingsSchema, SettingsError> {
        SettingsSchema::new(vec![
            SettingField::Bool {
                key: "notifications".to_string(),
                label: "启用通知".to_string(),
                description: None,
                default: true,
            },
            SettingField::Text {
                key: "title".to_string(),
                label: "标题".to_string(),
                description: Some("窗口标题".to_string()),
                default: "未命名".to_string(),
            },
            SettingField::Secret {
                key: "api_key".to_string(),
                label: "API Key".to_string(),
                description: None,
                default: String::new(),
            },
            SettingField::Select {
                key: "model".to_string(),
                label: "模型".to_string(),
                description: None,
                options: vec![
                    SelectOption::new("fast", "快速"),
                    SelectOption::new("quality", "高质量"),
                ],
                default: Some("quality".to_string()),
            },
            SettingField::Path {
                key: "root".to_string(),
                label: "文档目录".to_string(),
                description: None,
                directory: true,
                default: String::new(),
            },
            SettingField::Number {
                key: "limit".to_string(),
                label: "条数上限".to_string(),
                description: None,
                min: 1.0,
                max: 100.0,
                step: 1.0,
                default: Some(20.0),
            },
        ])
    }

    #[test]
    fn schema_defaults_cover_every_field() -> Result<(), Box<dyn std::error::Error>> {
        let schema = sample_schema()?;
        let defaults = schema.defaults();
        assert_eq!(defaults.len(), 6);
        assert_eq!(
            defaults.get("notifications"),
            Some(&SettingValue::Bool(true))
        );
        assert_eq!(
            defaults.get("title"),
            Some(&SettingValue::Text("未命名".to_string()))
        );
        assert_eq!(
            defaults.get("model"),
            Some(&SettingValue::Text("quality".to_string()))
        );
        assert_eq!(defaults.get("limit"), Some(&SettingValue::Number(20.0)));
        Ok(())
    }

    #[test]
    fn merge_keeps_valid_values_and_drops_junk() -> Result<(), Box<dyn std::error::Error>> {
        let schema = sample_schema()?;
        let saved = SettingsValues::from_iter([
            (
                "title".to_string(),
                SettingValue::Text("我的库".to_string()),
            ),
            // 类型错误：退回默认值。
            (
                "notifications".to_string(),
                SettingValue::Text("yes".to_string()),
            ),
            // 未知键：直接丢弃。
            ("legacy".to_string(), SettingValue::Bool(true)),
            // 越界：钳制到上限。
            ("limit".to_string(), SettingValue::Number(999.0)),
            // 不在选项内：退回默认值。
            ("model".to_string(), SettingValue::Text("turbo".to_string())),
        ]);
        let merged = schema.merge(&saved);

        assert_eq!(
            merged.get("title"),
            Some(&SettingValue::Text("我的库".to_string()))
        );
        assert_eq!(merged.get("notifications"), Some(&SettingValue::Bool(true)));
        assert_eq!(merged.get("legacy"), None);
        assert_eq!(merged.get("limit"), Some(&SettingValue::Number(100.0)));
        assert_eq!(
            merged.get("model"),
            Some(&SettingValue::Text("quality".to_string()))
        );
        Ok(())
    }

    #[test]
    fn path_values_must_be_absolute_and_free_of_parent_traversal(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let schema = sample_schema()?;
        let field = schema.field("root").ok_or("缺少 root 字段")?;

        // 用平台临时目录构造绝对路径，macOS/Windows 都能通过。
        let absolute = std::env::temp_dir().join("melody-settings").join("docs");
        let absolute_text = absolute.display().to_string();
        assert_eq!(
            field.coerce(&SettingValue::Text(absolute_text.clone())),
            Some(SettingValue::Text(absolute_text))
        );
        assert_eq!(
            field.coerce(&SettingValue::Text("../etc".to_string())),
            None,
            "相对路径必须被拒绝"
        );
        let traversal = std::env::temp_dir()
            .join("..")
            .join("etc")
            .display()
            .to_string();
        assert_eq!(
            field.coerce(&SettingValue::Text(traversal)),
            None,
            "含 ../ 的路径必须被拒绝"
        );
        assert_eq!(
            field.coerce(&SettingValue::Text(String::new())),
            Some(SettingValue::Text(String::new())),
            "空串表示未设置，必须允许"
        );
        Ok(())
    }

    #[test]
    fn select_rejects_unknown_option_and_duplicate_options() {
        let duplicate = SettingsSchema::new(vec![SettingField::Select {
            key: "mode".to_string(),
            label: "模式".to_string(),
            description: None,
            options: vec![SelectOption::new("a", "A"), SelectOption::new("a", "A2")],
            default: None,
        }]);
        assert!(matches!(
            duplicate,
            Err(SettingsError::InvalidOptions { .. })
        ));

        let bad_default = SettingsSchema::new(vec![SettingField::Select {
            key: "mode".to_string(),
            label: "模式".to_string(),
            description: None,
            options: vec![SelectOption::new("a", "A")],
            default: Some("b".to_string()),
        }]);
        assert!(matches!(
            bad_default,
            Err(SettingsError::InvalidDefault { .. })
        ));
    }

    #[test]
    fn number_ranges_are_validated_and_clamped() -> Result<(), Box<dyn std::error::Error>> {
        let bad = SettingsSchema::new(vec![SettingField::Number {
            key: "n".to_string(),
            label: "N".to_string(),
            description: None,
            min: 10.0,
            max: 1.0,
            step: 1.0,
            default: None,
        }]);
        assert!(matches!(bad, Err(SettingsError::InvalidNumber { .. })));

        let bad_step = SettingsSchema::new(vec![SettingField::Number {
            key: "n".to_string(),
            label: "N".to_string(),
            description: None,
            min: 0.0,
            max: 1.0,
            step: 0.0,
            default: None,
        }]);
        assert!(matches!(bad_step, Err(SettingsError::InvalidNumber { .. })));

        let schema = sample_schema()?;
        let field = schema.field("limit").ok_or("缺少 limit 字段")?;
        assert_eq!(
            field.coerce(&SettingValue::Number(-5.0)),
            Some(SettingValue::Number(1.0))
        );
        assert_eq!(
            field.coerce(&SettingValue::Number(f64::NAN)),
            None,
            "NaN 必须被拒绝"
        );
        Ok(())
    }

    #[test]
    fn duplicate_and_invalid_keys_are_rejected() {
        let duplicate = SettingsSchema::new(vec![
            SettingField::Bool {
                key: "same".to_string(),
                label: "A".to_string(),
                description: None,
                default: false,
            },
            SettingField::Bool {
                key: "same".to_string(),
                label: "B".to_string(),
                description: None,
                default: false,
            },
        ]);
        assert!(matches!(duplicate, Err(SettingsError::DuplicateKey(_))));

        for key in ["", "Upper", "with space", "..", "a..b", "-lead"] {
            let result = SettingsSchema::new(vec![SettingField::Text {
                key: key.to_string(),
                label: "X".to_string(),
                description: None,
                default: String::new(),
            }]);
            assert!(
                matches!(result, Err(SettingsError::InvalidKey(_))),
                "非法键必须被拒绝：{key}"
            );
        }
    }

    #[test]
    fn strict_validation_reports_type_mismatch() -> Result<(), Box<dyn std::error::Error>> {
        let schema = sample_schema()?;
        let mismatch = schema.validate_value("limit", &SettingValue::Text("10".to_string()));
        assert!(matches!(mismatch, Err(SettingsError::TypeMismatch { .. })));
        let unknown = schema.validate_value("missing", &SettingValue::Bool(true));
        assert!(matches!(unknown, Err(SettingsError::UnknownKey(_))));
        let ok = schema.validate_value("limit", &SettingValue::Number(1000.0))?;
        assert_eq!(ok, SettingValue::Number(100.0));
        Ok(())
    }

    #[test]
    fn settings_values_keep_insertion_order_deterministic() {
        let mut values = SettingsValues::new();
        values.insert("b", SettingValue::Bool(true));
        values.insert("a", SettingValue::Number(1.0));
        let keys: Vec<&String> = values.iter().map(|(key, _)| key).collect();
        assert_eq!(keys, vec!["a", "b"]);
    }

    #[test]
    fn setting_value_serde_accepts_bool_number_and_text() -> Result<(), serde_json::Error> {
        let bool_value: SettingValue = serde_json::from_str("true")?;
        assert_eq!(bool_value, SettingValue::Bool(true));

        let number: SettingValue = serde_json::from_str("42")?;
        assert_eq!(number, SettingValue::Number(42.0));

        let float: SettingValue = serde_json::from_str("0.5")?;
        assert_eq!(float, SettingValue::Number(0.5));

        let text: SettingValue = serde_json::from_str("\"hi\"")?;
        assert_eq!(text, SettingValue::Text("hi".to_string()));

        assert_eq!(serde_json::to_string(&SettingValue::Bool(false))?, "false");
        assert_eq!(serde_json::to_string(&SettingValue::Number(2.0))?, "2.0");
        Ok(())
    }
}
