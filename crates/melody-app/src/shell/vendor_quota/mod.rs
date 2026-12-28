//! 云厂商实时配额只读拉取，严格对齐 Kettu `vendor-usage/` 与 `opencode/provider-usage.ts`：
//! - 本地登录态 + 厂商公开只读 HTTP 接口（Codex、Kimi Code、Kiro、MiniMax Code、
//!   Factory Droid、Cline、Codebuddy Code、Devin、Cursor）；
//! - 本机 CLI 子进程 / stdio JSON-RPC（Antigravity、GitHub Copilot、Grok）；
//! - OpenCode 已保存 API Key 对应的厂商余额/配额接口（DeepSeek、Moonshot、OpenRouter、
//!   GLM/Z.ai、OpenCode Go、Kimi Code Plan、MiniMax Coding Plan）。
//!
//! 凭据仅在内存中用于单次只读请求，禁止重定向、禁止非白名单源站、不落盘、不写入任何日志。

pub mod cli;
pub mod opencode;
pub mod stored;

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui_kit::{rgb, Hsla};
use serde_json::Value;

pub(crate) const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const MAX_HTTP_BYTES: u64 = 128 * 1024;
pub(crate) const MAX_CODEBUDDY_BYTES: u64 = 256 * 1024;

/// 对齐 Kettu `tokens.css:408-410` / `1384-1386` 的配额阈值颜色。
pub fn limit_color(used_percent: f32, is_dark: bool) -> Hsla {
    if used_percent >= 95.0 {
        rgb(if is_dark { 0xe5605a } else { 0xdc3f3a }).into()
    } else if used_percent >= 80.0 {
        rgb(if is_dark { 0xd4a017 } else { 0xe5a000 }).into()
    } else {
        rgb(if is_dark { 0x3987e5 } else { 0x2a78d6 }).into()
    }
}

/// 单个限额窗口（如「5 小时」「7 天」「每周」「每月」）。
#[derive(Clone, Debug, PartialEq)]
pub struct QuotaWindow {
    /// 简短中文窗口名（如 `"5 小时"` / `"7 天"` / `"每月"`）。
    pub label: String,
    /// 可选模型组或子限额限定名（如 `"Gemini Models"` / `"代码评审"`）。
    pub scope: Option<String>,
    /// 已用百分比（`0.0..=100.0`）。
    pub used_percent: f32,
    /// 可选数量详情（如 `"120 / 500 credits"`）。
    pub amount_hint: Option<String>,
    /// 可选重置时间描述（如 `"49 分钟后"` / `"6 天 18 小时后"`）。
    pub reset_hint: Option<String>,
}

/// 单个余额/额度钱包项（如 DeepSeek 余额、Kimi Extra usage、Kiro Bonus credits）。
#[derive(Clone, Debug, PartialEq)]
pub struct QuotaBalance {
    /// 标签（如 `"余额"` / `"Extra usage"` / `"Bonus credits"`）。
    pub label: String,
    /// 数值。
    pub amount: f64,
    /// 单位或币种（如 `"USD"` / `"CNY"` / `"credits"`）。
    pub currency: String,
    /// 可选过期时间提示（如 `"12 天后"`）。
    pub expires_hint: Option<String>,
}

impl QuotaBalance {
    pub fn formatted_value(&self) -> String {
        match self.currency.as_str() {
            "USD" => format!("${:.2}", self.amount),
            "CNY" => format!("¥{:.2}", self.amount),
            "credits" => {
                if (self.amount - self.amount.round()).abs() < 0.05 {
                    format!("{:.0} credits", self.amount)
                } else {
                    format!("{:.2} credits", self.amount)
                }
            }
            other => format!("{:.2} {other}", self.amount),
        }
    }
}

/// 单个云厂商配额卡片。
#[derive(Clone, Debug, PartialEq)]
pub struct VendorQuotaCard {
    /// 稳定标识（如 `"codex"` / `"antigravity"` / `"kimi"` / `"opencode:deepseek"`）。
    pub id: String,
    /// 卡片标题（如 `"Codex"` / `"Antigravity"` / `"Kimi Code"` / `"DeepSeek"`）。
    pub title: String,
    /// 副标题 / 套餐名（如 `"ChatGPT Pro 200"` / `"Gemini Models"` / `"OpenCode 提供商"`）。
    pub subtitle: String,
    /// 窗口列表（从长周期到短周期排列；双环取前 2 个：外环长周期，内环短周期）。
    pub windows: Vec<QuotaWindow>,
    /// 余额/钱包列表。
    pub balances: Vec<QuotaBalance>,
    /// 抓取时间戳（Unix ms）。
    pub fetched_at_ms: i64,
    /// 最近一次读取错误（有值且 `windows` 与 `balances` 为空时展示错误说明）。
    pub error: Option<String>,
}

impl VendorQuotaCard {
    pub fn has_data(&self) -> bool {
        !self.windows.is_empty() || !self.balances.is_empty()
    }
}

/// 并行读取的所有云厂商配额快照（严格对齐 Kettu 13 个内置来源）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VendorQuotaSnapshot {
    pub cards: Vec<VendorQuotaCard>,
    pub last_updated_ms: Option<i64>,
}

impl VendorQuotaSnapshot {
    /// 按卡片 `id` 合并新快照：本次成功拉到数据的来源覆盖旧值，本次失败/瞬态丢失但旧值有数据的来源保留旧值，
    /// 避免网络抖动时卡片闪空。
    pub fn merge_from(&mut self, incoming: VendorQuotaSnapshot) {
        let mut by_id: HashMap<String, VendorQuotaCard> =
            self.cards.drain(..).map(|c| (c.id.clone(), c)).collect();
        let mut next = Vec::with_capacity(incoming.cards.len().max(by_id.len()));
        for card in incoming.cards {
            let id = card.id.clone();
            if card.has_data() {
                by_id.remove(&id);
                next.push(card);
            } else if let Some(prev) = by_id.remove(&id) {
                if prev.has_data() {
                    next.push(prev);
                } else {
                    next.push(card);
                }
            } else {
                next.push(card);
            }
        }
        // 保留旧的有数据但本次未返回的卡片（例如 CLI 瞬态超时）。
        for (_, prev) in by_id {
            if prev.has_data() {
                next.push(prev);
            }
        }
        // 保持确定排序：按内置优先级顺序，其余按 id 字典序。
        next.sort_by_key(|c| (card_order(&c.id), c.id.clone()));
        self.cards = next;
        self.last_updated_ms = incoming.last_updated_ms;
    }

    /// 挑选最适合作为 Icon Rail 双环主显示的卡片与前两个窗口 `(外环长周期, 内环短周期)`。
    pub fn primary_ring_card(&self) -> Option<(&VendorQuotaCard, Vec<&QuotaWindow>)> {
        for card in &self.cards {
            if !card.windows.is_empty() && card.windows.iter().any(|w| w.used_percent > 0.5) {
                let picked = pick_ring_windows(card);
                if !picked.is_empty() {
                    return Some((card, picked));
                }
            }
        }
        for card in &self.cards {
            if !card.windows.is_empty() {
                let picked = pick_ring_windows(card);
                if !picked.is_empty() {
                    return Some((card, picked));
                }
            }
        }
        None
    }

    /// 返回全部可展示的卡片（用于点击弹出层）。
    pub fn cards(&self) -> Vec<&VendorQuotaCard> {
        self.cards.iter().collect()
    }
}

fn card_order(id: &str) -> u8 {
    match id {
        "codex" => 0,
        "antigravity" => 1,
        "kimi" => 2,
        "kiro" => 3,
        "minimax" => 4,
        "cursor" => 5,
        "copilot" => 6,
        "grok" => 7,
        "codebuddy" => 8,
        "devin" => 9,
        "cline" => 10,
        "droid" => 11,
        s if s.starts_with("opencode:") => 20,
        _ => 30,
    }
}

/// 为同心双环挑选最多 2 个窗口（外环长周期、内环短周期）。
/// 多分组卡片（如 Antigravity）优先选第一个有消耗的分组，否则选第一组。
fn pick_ring_windows(card: &VendorQuotaCard) -> Vec<&QuotaWindow> {
    if card.windows.len() <= 2 {
        return card.windows.iter().collect();
    }
    if let Some(used_scope) = card
        .windows
        .iter()
        .find(|w| w.used_percent > 0.5 && w.scope.is_some())
        .and_then(|w| w.scope.as_deref())
    {
        let group: Vec<&QuotaWindow> = card
            .windows
            .iter()
            .filter(|w| w.scope.as_deref() == Some(used_scope))
            .take(2)
            .collect();
        if !group.is_empty() {
            return group;
        }
    }
    card.windows.iter().take(2).collect()
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub(crate) fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

pub(crate) fn env_trimmed(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// JSON 数值（同时兼容 number 与数字字符串）。
pub(crate) fn json_f64(value: Option<&Value>) -> Option<f64> {
    let v = value?;
    if let Some(n) = v.as_f64() {
        return n.is_finite().then_some(n);
    }
    if let Some(s) = v.as_str() {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            if let Ok(n) = trimmed.parse::<f64>() {
                return n.is_finite().then_some(n);
            }
        }
    }
    None
}

/// 将 Unix 秒、Unix 毫秒或 ISO/RFC3339 时间戳解析为 Unix 毫秒。
pub(crate) fn json_time_ms(value: Option<&Value>) -> Option<i64> {
    let v = value?;
    if let Some(n) = json_f64(Some(v)) {
        if n <= 0.0 {
            return None;
        }
        return Some(if n < 1e12 {
            (n * 1000.0) as i64
        } else {
            n as i64
        });
    }
    let s = v.as_str()?.trim();
    if s.is_empty() {
        return None;
    }
    parse_iso_datetime_ms(s)
}

/// Howard Hinnant `days_from_civil`（无外部 chrono 依赖），将年月日转为自 1970-01-01 起的 UTC 天数。
pub(crate) fn days_from_civil(y: i64, m: u32, d: u32) -> Option<i64> {
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y_adj = if m <= 2 { y - 1 } else { y };
    let era = y_adj.div_euclid(400);
    let yoe = y_adj.rem_euclid(400) as u64;
    let mp = if m > 2 { m - 3 } else { m + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + (d - 1) as u64;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe as i64 - 719_468)
}

/// 轻量解析 RFC3339 / ISO8601 时间戳（支持 `Z`、小数秒以及 `+HH:MM` / `-HH:MM` 偏移）。
pub(crate) fn parse_iso_datetime_ms(s: &str) -> Option<i64> {
    let s = s.trim();
    let (date_part, rest) = s.split_once(['T', 't', ' '])?;
    let mut dp = date_part.split('-');
    let y: i64 = dp.next()?.parse().ok()?;
    let m: u32 = dp.next()?.parse().ok()?;
    let d: u32 = dp.next()?.parse().ok()?;
    let days = days_from_civil(y, m, d)?;

    let (time_part, offset_secs): (&str, i64) =
        if let Some(stripped) = rest.strip_suffix(['Z', 'z']) {
            (stripped, 0)
        } else if let Some(pos) = rest.rfind(['+', '-']) {
            if pos > 0 {
                let (t, off) = rest.split_at(pos);
                let sign = if off.starts_with('-') { -1i64 } else { 1i64 };
                let off_digits = &off[1..];
                let (oh, om) = if let Some((h, mm)) = off_digits.split_once(':') {
                    (h.parse::<i64>().ok()?, mm.parse::<i64>().ok()?)
                } else if off_digits.len() == 4 {
                    (
                        off_digits[..2].parse::<i64>().ok()?,
                        off_digits[2..].parse::<i64>().ok()?,
                    )
                } else {
                    return None;
                };
                (t, sign * (oh * 3600 + om * 60))
            } else {
                (rest, 0)
            }
        } else {
            (rest, 0)
        };

    let time_main = time_part.split('.').next()?;
    let mut tp = time_main.split(':');
    let hh: i64 = tp.next()?.parse().ok()?;
    let mm: i64 = tp.next()?.parse().ok()?;
    let ss: i64 = tp.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    if hh > 23 || mm > 59 || ss > 59 {
        return None;
    }
    let epoch_secs = days * 86_400 + hh * 3_600 + mm * 60 + ss - offset_secs;
    Some(epoch_secs * 1000)
}

/// 格式化倒计时（如 `49 分钟后`、`6 天 18 小时后`）。
pub(crate) fn format_reset_delta_ms(target_ms: i64, now_ms: i64) -> Option<String> {
    let delta = (target_ms - now_ms) / 1000;
    if delta <= 0 {
        return Some("即将重置".to_string());
    }
    let mins = delta / 60;
    let hours = mins / 60;
    let days = hours / 24;
    if days > 0 {
        let rem_h = hours % 24;
        if rem_h > 0 {
            Some(format!("{days} 天 {rem_h} 小时后"))
        } else {
            Some(format!("{days} 天后"))
        }
    } else if hours > 0 {
        let rem_m = mins % 60;
        if rem_m > 0 {
            Some(format!("{hours} 小时 {rem_m} 分钟后"))
        } else {
            Some(format!("{hours} 小时后"))
        }
    } else {
        Some(format!("{} 分钟后", mins.max(1)))
    }
}

pub(crate) fn format_amount(used: f64, total: f64, unit: &str) -> String {
    let fmt = |v: f64| {
        if (v - v.round()).abs() < 0.05 {
            format!("{v:.0}")
        } else {
            format!("{v:.2}")
        }
    };
    if unit == "USD" {
        format!("${} / ${}", fmt(used), fmt(total))
    } else {
        format!("{} / {} {unit}", fmt(used), fmt(total))
    }
}

pub(crate) fn window_rank(label: &str) -> i32 {
    match label {
        "年度" | "Annual" => 365 * 24,
        "每月" | "Monthly" | "Kilo Pass" => 30 * 24,
        "7 天" | "每周" | "Weekly" => 7 * 24,
        "每日" | "Daily" => 24,
        "5 小时" | "5-hour" => 5,
        "1 小时" | "Hourly" => 1,
        _ => 0,
    }
}

pub(crate) fn sort_windows_long_first(windows: &mut [QuotaWindow]) {
    windows.sort_by_key(|w| std::cmp::Reverse(window_rank(&w.label)));
}

pub(crate) fn find_binary(name: &str, extra_rel: &[&str]) -> Option<PathBuf> {
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    let home = home_dir()?;
    for rel in extra_rel {
        let candidate = home.join(rel);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    for prefix in ["/opt/homebrew/bin", "/usr/local/bin"] {
        let candidate = PathBuf::from(prefix).join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// 严格校验 `url` 为 `https://` 且命中白名单 origin；禁止重定向并限制响应体积。
pub(crate) fn ask_vendor_json(
    origins: &[&str],
    url: &str,
    method: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
    max_bytes: u64,
) -> Result<Value, u16> {
    if !url.starts_with("https://") {
        return Err(0);
    }
    let allowed = origins
        .iter()
        .any(|origin| url == *origin || url.starts_with(&format!("{origin}/")));
    if !allowed {
        return Err(0);
    }
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(HTTP_TIMEOUT))
        .max_redirects(0)
        .build()
        .new_agent();

    let resp = if method == "POST" {
        let mut req = agent.post(url).header("accept", "application/json");
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        req.send(body.unwrap_or("{}"))
    } else {
        let mut req = agent.get(url).header("accept", "application/json");
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        req.call()
    };

    let mut resp = match resp {
        Ok(r) => r,
        Err(ureq::Error::StatusCode(code)) => return Err(code),
        Err(_) => return Err(0),
    };
    let text = resp
        .body_mut()
        .with_config()
        .limit(max_bytes)
        .read_to_string()
        .map_err(|_| 0u16)?;
    serde_json::from_str::<Value>(&text).map_err(|_| 0u16)
}

/// 并行拉取全部 Kettu 对齐的云厂商实时配额（仅供后台线程调用）。
pub fn fetch_all_vendor_quotas() -> VendorQuotaSnapshot {
    let mut handles: Vec<std::thread::JoinHandle<Option<VendorQuotaCard>>> = vec![
        std::thread::spawn(stored::fetch_codex_quota),
        std::thread::spawn(cli::fetch_antigravity_quota),
        std::thread::spawn(stored::fetch_kimi_code_quota),
        std::thread::spawn(stored::fetch_kiro_quota),
        std::thread::spawn(stored::fetch_minimax_code_quota),
        std::thread::spawn(stored::fetch_cursor_quota),
        std::thread::spawn(cli::fetch_copilot_quota),
        std::thread::spawn(cli::fetch_grok_quota),
        std::thread::spawn(stored::fetch_codebuddy_quota),
        std::thread::spawn(stored::fetch_devin_quota),
        std::thread::spawn(stored::fetch_cline_quota),
        std::thread::spawn(stored::fetch_droid_quota),
    ];
    let opencode_handle = std::thread::spawn(opencode::fetch_opencode_provider_quotas);

    let mut cards = Vec::new();
    for handle in handles.drain(..) {
        if let Ok(Some(card)) = handle.join() {
            cards.push(card);
        }
    }
    if let Ok(extra) = opencode_handle.join() {
        cards.extend(extra);
    }
    cards.sort_by_key(|c| (card_order(&c.id), c.id.clone()));

    VendorQuotaSnapshot {
        cards,
        last_updated_ms: Some(now_ms()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_preserves_last_good_card_on_failure() {
        let mut snap = VendorQuotaSnapshot {
            cards: vec![VendorQuotaCard {
                id: "codex".into(),
                title: "Codex".into(),
                subtitle: "ChatGPT Pro 200".into(),
                windows: vec![QuotaWindow {
                    label: "7 天".into(),
                    scope: None,
                    used_percent: 15.0,
                    amount_hint: None,
                    reset_hint: None,
                }],
                balances: Vec::new(),
                fetched_at_ms: 1,
                error: None,
            }],
            last_updated_ms: Some(1),
        };
        let incoming = VendorQuotaSnapshot {
            cards: vec![VendorQuotaCard {
                id: "codex".into(),
                title: "Codex".into(),
                subtitle: "读取失败".into(),
                windows: Vec::new(),
                balances: Vec::new(),
                fetched_at_ms: 2,
                error: Some("timeout".into()),
            }],
            last_updated_ms: Some(2),
        };
        snap.merge_from(incoming);
        assert_eq!(snap.cards.len(), 1);
        assert_eq!(snap.cards[0].windows.len(), 1);
        assert!((snap.cards[0].windows[0].used_percent - 15.0).abs() < 0.01);
    }

    #[test]
    fn primary_ring_card_prefers_card_with_active_usage() {
        let empty_codex = VendorQuotaCard {
            id: "codex".into(),
            title: "Codex".into(),
            subtitle: "ChatGPT Plus".into(),
            windows: vec![QuotaWindow {
                label: "5 小时".into(),
                scope: None,
                used_percent: 0.0,
                amount_hint: None,
                reset_hint: None,
            }],
            balances: Vec::new(),
            fetched_at_ms: 0,
            error: None,
        };
        let used_agy = VendorQuotaCard {
            id: "antigravity".into(),
            title: "Antigravity".into(),
            subtitle: "Gemini Models".into(),
            windows: vec![
                QuotaWindow {
                    label: "每周".into(),
                    scope: Some("Gemini Models".into()),
                    used_percent: 12.0,
                    amount_hint: None,
                    reset_hint: None,
                },
                QuotaWindow {
                    label: "5 小时".into(),
                    scope: Some("Gemini Models".into()),
                    used_percent: 48.0,
                    amount_hint: None,
                    reset_hint: None,
                },
            ],
            balances: Vec::new(),
            fetched_at_ms: 0,
            error: None,
        };
        let snap = VendorQuotaSnapshot {
            cards: vec![empty_codex, used_agy],
            last_updated_ms: None,
        };
        let Some((card, wins)) = snap.primary_ring_card() else {
            panic!("expected primary ring card");
        };
        assert_eq!(card.id, "antigravity");
        assert_eq!(wins.len(), 2);
    }

    #[test]
    fn parses_iso_datetime_with_offset() {
        let Some(z) = parse_iso_datetime_ms("2026-12-28T09:16:00Z") else {
            panic!("expected zulu parse");
        };
        let Some(plus8) = parse_iso_datetime_ms("2026-12-28T17:16:00+08:00") else {
            panic!("expected offset parse");
        };
        assert_eq!(z, plus8);
    }
}
