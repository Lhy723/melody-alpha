//! 按插件 id 隔离的键值持久化存储（`host:kv`）。
//!
//! 落盘位置：`<config_root>/plugin-data/<plugin-id>/kv.json`。
//!
//! 为什么不在插件包目录（`<config_root>/plugins/<id>/`）里存：
//! - 插件包是**可替换产物**，用户重装 / 覆盖升级时不应该把数据一起冲掉；
//! - 包目录只放 `plugin.toml` + `plugin.wasm` + `settings.json`，语义清晰。
//!
//! 写盘沿用宿主一贯的原子写策略（`.tmp` + `fsync` + `rename`），
//! 崩溃时最多丢最后一次写入，不会留下半截 JSON。

use std::{
    collections::BTreeMap,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    sync::Mutex,
};

use crate::error::HostApiError;

/// 插件数据根目录名（在 `config_root` 下）。
pub const PLUGIN_DATA_DIR_NAME: &str = "plugin-data";
/// 每个插件的键值文件名。
pub const KV_FILE_NAME: &str = "kv.json";
/// 原子写的临时文件名。
pub const KV_TMP_FILE_NAME: &str = "kv.json.tmp";
/// 单个键的长度上限。
pub const MAX_KV_KEY_LEN: usize = 128;
/// 单个值的字节上限（256 KiB）。
pub const MAX_KV_VALUE_BYTES: usize = 256 * 1024;
/// 单插件键数量上限。
pub const MAX_KV_ENTRIES: usize = 512;

/// 单个插件的键值表。
type KvTable = BTreeMap<String, String>;
/// 内存缓存：插件 id → 键值表。
type KvCache = BTreeMap<String, KvTable>;

/// 线程安全的按插件隔离键值存储。
///
/// 内存里缓存每个插件的表（懒加载），每次写操作立刻原子落盘。
#[derive(Debug)]
pub struct KvStore {
    root: PathBuf,
    cache: Mutex<KvCache>,
}

impl KvStore {
    /// 以 `config_root` 为根构造（数据落在 `<config_root>/plugin-data/`）。
    pub fn new(config_root: impl Into<PathBuf>) -> Self {
        Self {
            root: config_root.into().join(PLUGIN_DATA_DIR_NAME),
            cache: Mutex::new(BTreeMap::new()),
        }
    }

    /// 数据根目录。
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 某个插件的 `kv.json` 路径。
    pub fn file_path(&self, plugin_id: &str) -> Result<PathBuf, HostApiError> {
        Ok(self.plugin_dir(plugin_id)?.join(KV_FILE_NAME))
    }

    fn plugin_dir(&self, plugin_id: &str) -> Result<PathBuf, HostApiError> {
        validate_plugin_segment(plugin_id)?;
        Ok(self.root.join(plugin_id))
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, KvCache>, HostApiError> {
        self.cache.lock().map_err(|_| HostApiError::LockPoisoned)
    }

    /// 读取一个键。
    pub fn get(&self, plugin_id: &str, key: &str) -> Result<Option<String>, HostApiError> {
        validate_key(key)?;
        let mut cache = self.lock()?;
        let table = self.table_locked(&mut cache, plugin_id)?;
        Ok(table.get(key).cloned())
    }

    /// 写入一个键（立即原子落盘）。
    pub fn set(&self, plugin_id: &str, key: &str, value: &str) -> Result<(), HostApiError> {
        validate_key(key)?;
        if value.len() > MAX_KV_VALUE_BYTES {
            return Err(HostApiError::Kv(format!(
                "值长度 {} 超过上限 {MAX_KV_VALUE_BYTES} 字节",
                value.len()
            )));
        }
        // 快照在锁内取、落盘在锁外做：磁盘 I/O 不占临界区。
        let snapshot = {
            let mut cache = self.lock()?;
            let table = self.table_locked(&mut cache, plugin_id)?;
            if !table.contains_key(key) && table.len() >= MAX_KV_ENTRIES {
                return Err(HostApiError::Kv(format!("键数量已达上限 {MAX_KV_ENTRIES}")));
            }
            table.insert(key.to_string(), value.to_string());
            table.clone()
        };
        self.persist(plugin_id, &snapshot)
    }

    /// 删除一个键；返回是否真的删掉了。
    pub fn remove(&self, plugin_id: &str, key: &str) -> Result<bool, HostApiError> {
        validate_key(key)?;
        let (removed, snapshot) = {
            let mut cache = self.lock()?;
            let table = self.table_locked(&mut cache, plugin_id)?;
            let removed = table.remove(key).is_some();
            (removed, table.clone())
        };
        if removed {
            self.persist(plugin_id, &snapshot)?;
        }
        Ok(removed)
    }

    /// 全部键（按字典序）。
    pub fn keys(&self, plugin_id: &str) -> Result<Vec<String>, HostApiError> {
        let mut cache = self.lock()?;
        let table = self.table_locked(&mut cache, plugin_id)?;
        Ok(table.keys().cloned().collect())
    }

    /// 键数量。
    pub fn len(&self, plugin_id: &str) -> Result<usize, HostApiError> {
        let mut cache = self.lock()?;
        let table = self.table_locked(&mut cache, plugin_id)?;
        Ok(table.len())
    }

    /// 是否为空。
    pub fn is_empty(&self, plugin_id: &str) -> Result<bool, HostApiError> {
        Ok(self.len(plugin_id)? == 0)
    }

    /// 清空某个插件的全部数据（测试 / 卸载清理用）。
    pub fn clear(&self, plugin_id: &str) -> Result<(), HostApiError> {
        {
            let mut cache = self.lock()?;
            self.table_locked(&mut cache, plugin_id)?;
            cache.insert(plugin_id.to_string(), BTreeMap::new());
        }
        let path = self.file_path(plugin_id)?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(HostApiError::Kv(format!(
                "删除 {} 失败：{error}",
                path.display()
            ))),
        }
    }

    fn table_locked<'a>(
        &self,
        cache: &'a mut KvCache,
        plugin_id: &str,
    ) -> Result<&'a mut KvTable, HostApiError> {
        if !cache.contains_key(plugin_id) {
            let table = self.load(plugin_id)?;
            cache.insert(plugin_id.to_string(), table);
        }
        cache
            .get_mut(plugin_id)
            .ok_or_else(|| HostApiError::Kv(format!("插件 `{plugin_id}` 的键值表不可用")))
    }

    fn load(&self, plugin_id: &str) -> Result<KvTable, HostApiError> {
        let path = self.file_path(plugin_id)?;
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(BTreeMap::new())
            }
            Err(error) => {
                return Err(HostApiError::Kv(format!(
                    "读取 {} 失败：{error}",
                    path.display()
                )))
            }
        };
        if text.trim().is_empty() {
            return Ok(BTreeMap::new());
        }
        serde_json::from_str::<BTreeMap<String, String>>(&text)
            .map_err(|error| HostApiError::Kv(format!("{} 不是合法 JSON：{error}", path.display())))
    }

    fn persist(&self, plugin_id: &str, table: &KvTable) -> Result<(), HostApiError> {
        let path = self.file_path(plugin_id)?;
        let bytes = serde_json::to_vec_pretty(table)
            .map_err(|error| HostApiError::Kv(format!("序列化失败：{error}")))?;
        write_atomic(&path, &bytes)
    }
}

/// 插件的键值表快照（诊断 / 测试用）。
pub fn snapshot(
    store: &KvStore,
    plugin_id: &str,
) -> Result<BTreeMap<String, String>, HostApiError> {
    let mut cache = store.lock()?;
    Ok(store.table_locked(&mut cache, plugin_id)?.clone())
}

fn validate_plugin_segment(plugin_id: &str) -> Result<(), HostApiError> {
    let invalid = plugin_id.is_empty()
        || plugin_id.len() > 128
        || plugin_id == "."
        || plugin_id == ".."
        || plugin_id.contains('/')
        || plugin_id.contains('\\')
        || plugin_id.contains('\0');
    if invalid {
        return Err(HostApiError::Kv(format!(
            "插件 id `{plugin_id}` 不能用作数据目录名"
        )));
    }
    Ok(())
}

fn validate_key(key: &str) -> Result<(), HostApiError> {
    if key.is_empty() {
        return Err(HostApiError::Kv("键不能为空".to_string()));
    }
    if key.len() > MAX_KV_KEY_LEN {
        return Err(HostApiError::Kv(format!(
            "键长度 {} 超过上限 {MAX_KV_KEY_LEN}",
            key.len()
        )));
    }
    Ok(())
}

/// 原子写：`.tmp` + `fsync` + `rename`。
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), HostApiError> {
    let Some(parent) = path.parent() else {
        return Err(HostApiError::Kv(format!("{} 缺少父目录", path.display())));
    };
    fs::create_dir_all(parent)
        .map_err(|error| HostApiError::Kv(format!("创建 {} 失败：{error}", parent.display())))?;
    let tmp_path = parent.join(KV_TMP_FILE_NAME);
    let write_result = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(HostApiError::Kv(format!(
            "写入 {} 失败：{error}",
            tmp_path.display()
        )));
    }
    if let Err(error) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(HostApiError::Kv(format!(
            "替换 {} 失败：{error}",
            path.display()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn kv_is_scoped_per_plugin_and_persists() -> TestResult {
        let dir = TempDir::new()?;
        let store = KvStore::new(dir.path());
        store.set("melody.a", "token", "alpha")?;
        store.set("melody.b", "token", "beta")?;
        assert_eq!(store.get("melody.a", "token")?.as_deref(), Some("alpha"));
        assert_eq!(store.get("melody.b", "token")?.as_deref(), Some("beta"));
        // 未写过的插件是空的，不会读到别人的数据。
        assert_eq!(store.get("melody.c", "token")?, None);

        // 落盘 → 新实例（模拟重启）能读回。
        let reopened = KvStore::new(dir.path());
        assert_eq!(reopened.get("melody.a", "token")?.as_deref(), Some("alpha"));
        assert_eq!(reopened.keys("melody.b")?, vec!["token".to_string()]);
        assert_eq!(
            reopened.file_path("melody.a")?,
            dir.path()
                .join(PLUGIN_DATA_DIR_NAME)
                .join("melody.a")
                .join(KV_FILE_NAME)
        );
        Ok(())
    }

    #[test]
    fn kv_rejects_bad_keys_and_oversized_values() -> TestResult {
        let dir = TempDir::new()?;
        let store = KvStore::new(dir.path());
        assert!(store.set("melody.a", "", "x").is_err());
        assert!(store
            .set("melody.a", &"k".repeat(MAX_KV_KEY_LEN + 1), "x")
            .is_err());
        let big = "v".repeat(MAX_KV_VALUE_BYTES + 1);
        assert!(store.set("melody.a", "big", &big).is_err());
        // 插件 id 不能当路径用（防目录穿越）。
        for bad in ["", ".", "..", "a/b", "a\\b", "a\0b"] {
            assert!(store.get(bad, "k").is_err(), "`{bad}` 必须被拒绝");
        }
        Ok(())
    }

    #[test]
    fn kv_remove_and_clear() -> TestResult {
        let dir = TempDir::new()?;
        let store = KvStore::new(dir.path());
        store.set("melody.a", "a", "1")?;
        store.set("melody.a", "b", "2")?;
        assert!(store.remove("melody.a", "a")?);
        assert!(!store.remove("melody.a", "a")?);
        assert_eq!(store.keys("melody.a")?, vec!["b".to_string()]);
        store.clear("melody.a")?;
        assert!(store.is_empty("melody.a")?);
        assert_eq!(store.len("melody.a")?, 0);
        Ok(())
    }

    #[test]
    fn corrupt_kv_file_is_reported_not_panicking() -> TestResult {
        let dir = TempDir::new()?;
        let store = KvStore::new(dir.path());
        let path = store.file_path("melody.a")?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, b"{ not json")?;
        let error = store.get("melody.a", "k");
        assert!(error.is_err());
        Ok(())
    }
}
