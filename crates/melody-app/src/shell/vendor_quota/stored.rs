//! 基于本地已保存登录态（Stored Sign-In）的 9 个云厂商配额读取器，
//! 严格对齐 Kettu `src/agent-host/vendor-usage/{codex,kimi-code,kiro,minimax-code,droid,cline,codebuddy,devin,cursor}.ts`。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::{
    ask_vendor_json, days_from_civil, env_trimmed, format_amount, format_reset_delta_ms, home_dir,
    json_f64, json_time_ms, now_ms, parse_iso_datetime_ms, sort_windows_long_first, QuotaBalance,
    QuotaWindow, VendorQuotaCard, HTTP_TIMEOUT, MAX_CODEBUDDY_BYTES, MAX_HTTP_BYTES,
};

// ─────────────────────────────────────────────────────────────────────────────
// 1. Codex (`vendor-usage/codex.ts`)
// ─────────────────────────────────────────────────────────────────────────────

const CODEX_ORIGIN: &str = "https://chatgpt.com";
const CODEX_USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";
const CODEX_USER_AGENT: &str = "codex_cli_rs/0.170.0";

fn format_window_secs(secs: f64) -> String {
    let mins = (secs / 60.0).round() as i64;
    if mins <= 0 {
        return "限额".to_string();
    }
    if mins % (24 * 60) == 0 {
        format!("{} 天", mins / (24 * 60))
    } else if mins % 60 == 0 {
        format!("{} 小时", mins / 60)
    } else {
        format!("{mins} 分钟")
    }
}

fn chatgpt_plan_label(raw: Option<&str>) -> String {
    let Some(norm) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return "ChatGPT".to_string();
    };
    let name = match norm.to_ascii_lowercase().as_str() {
        "free" => "Free",
        "go" => "Go",
        "plus" => "Plus",
        "pro" => "Pro 200",
        "prolite" => "Pro 100",
        "promax" => "Pro 500",
        "team" => "Business",
        "business" | "enterprise" | "ent26" | "hc" => "Enterprise",
        "edu" => "Edu",
        "education" => "Education",
        "edu_plus" => "Edu Plus",
        "edu_pro" => "Edu Pro",
        _ => return format!("ChatGPT {norm}"),
    };
    format!("ChatGPT {name}")
}

fn base64url_decode(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity((input.len() * 3) / 4);
    let mut buf = 0u32;
    let mut bits = 0u32;
    for b in input.bytes() {
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            b'=' => break,
            _ => continue,
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    Some(out)
}

fn decode_jwt_account_id(jwt: &str) -> Option<String> {
    let payload_b64 = jwt.split('.').nth(1)?;
    let decoded = base64url_decode(payload_b64)?;
    let val: Value = serde_json::from_slice(&decoded).ok()?;
    val.get("https://api.openai.com/auth")?
        .get("chatgpt_account_id")?
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn codex_auth_path() -> Option<PathBuf> {
    if let Some(dir) = env_trimmed("CODEX_HOME") {
        let p = PathBuf::from(dir).join("auth.json");
        if p.is_file() {
            return Some(p);
        }
    }
    let p = home_dir()?.join(".codex").join("auth.json");
    p.is_file().then_some(p)
}

pub fn parse_codex_wham_usage(val: &Value, fetched_at_ms: i64) -> Option<VendorQuotaCard> {
    let plan = val
        .get("plan_type")
        .or_else(|| val.get("planType"))
        .and_then(Value::as_str);
    let rate_limit = val.get("rate_limit").or_else(|| val.get("rateLimit"));

    let parse_win = |raw: &Value, scope: Option<String>| -> Option<(i64, QuotaWindow)> {
        let used = json_f64(raw.get("used_percent").or_else(|| raw.get("usedPercent")))? as f32;
        let secs = json_f64(
            raw.get("limit_window_seconds")
                .or_else(|| raw.get("limitWindowSeconds")),
        )
        .or_else(|| {
            json_f64(
                raw.get("window_duration_mins")
                    .or_else(|| raw.get("windowDurationMins")),
            )
            .map(|m| m * 60.0)
        })
        .unwrap_or(0.0);
        let label = if secs > 0.0 {
            format_window_secs(secs)
        } else {
            "限额".to_string()
        };
        let reset_ms = json_time_ms(
            raw.get("reset_at")
                .or_else(|| raw.get("resets_at"))
                .or_else(|| raw.get("resetsAt")),
        )
        .or_else(|| {
            json_f64(
                raw.get("reset_after_seconds")
                    .or_else(|| raw.get("resetAfterSeconds")),
            )
            .filter(|s| *s > 0.0)
            .map(|s| fetched_at_ms + (s * 1000.0) as i64)
        });
        let reset_hint = reset_ms.and_then(|ts| format_reset_delta_ms(ts, fetched_at_ms));
        Some((
            secs as i64,
            QuotaWindow {
                label,
                scope,
                used_percent: used.clamp(0.0, 100.0),
                amount_hint: None,
                reset_hint,
            },
        ))
    };

    let mut pairs = Vec::new();
    if let Some(rl) = rate_limit {
        if let Some(p) = rl
            .get("primary_window")
            .or_else(|| rl.get("primaryWindow"))
            .and_then(|w| parse_win(w, None))
        {
            pairs.push(p);
        }
        if let Some(s) = rl
            .get("secondary_window")
            .or_else(|| rl.get("secondaryWindow"))
            .and_then(|w| parse_win(w, None))
        {
            pairs.push(s);
        }
    }
    pairs.sort_by_key(|a| std::cmp::Reverse(a.0));
    let mut windows: Vec<QuotaWindow> = pairs.into_iter().map(|(_, w)| w).collect();

    if let Some(additional) = val.get("additional_rate_limits").and_then(Value::as_array) {
        for entry in additional {
            let scope = entry
                .get("limit_name")
                .or_else(|| entry.get("limitName"))
                .or_else(|| entry.get("metered_feature"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            let Some(entry_rl) = entry.get("rate_limit").or_else(|| entry.get("rateLimit")) else {
                continue;
            };
            let mut sub = Vec::new();
            if let Some(p) = entry_rl
                .get("primary_window")
                .or_else(|| entry_rl.get("primaryWindow"))
                .and_then(|w| parse_win(w, scope.clone()))
            {
                sub.push(p);
            }
            if let Some(s) = entry_rl
                .get("secondary_window")
                .or_else(|| entry_rl.get("secondaryWindow"))
                .and_then(|w| parse_win(w, scope.clone()))
            {
                sub.push(s);
            }
            sub.sort_by_key(|a| std::cmp::Reverse(a.0));
            windows.extend(sub.into_iter().map(|(_, w)| w));
        }
    }

    let mut balances = Vec::new();
    if let Some(credits) = val.get("credits") {
        let has_credits = credits
            .get("has_credits")
            .or_else(|| credits.get("hasCredits"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if has_credits {
            if let Some(bal) = json_f64(credits.get("balance")) {
                if bal > 0.0 {
                    balances.push(QuotaBalance {
                        label: "Credits".to_string(),
                        amount: bal,
                        currency: "USD".to_string(),
                        expires_hint: None,
                    });
                }
            }
        }
    }

    if windows.is_empty() && balances.is_empty() {
        return None;
    }
    Some(VendorQuotaCard {
        id: "codex".to_string(),
        title: "Codex".to_string(),
        subtitle: chatgpt_plan_label(plan),
        windows,
        balances,
        fetched_at_ms,
        error: None,
    })
}

pub fn fetch_codex_quota() -> Option<VendorQuotaCard> {
    let auth_path = codex_auth_path()?;
    let raw_auth = std::fs::read_to_string(&auth_path).ok()?;
    let auth_json: Value = serde_json::from_str(&raw_auth).ok()?;
    let tokens = auth_json.get("tokens")?;
    let access_token = tokens
        .get("access_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let account_id = tokens
        .get("account_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| {
            tokens
                .get("id_token")
                .and_then(Value::as_str)
                .and_then(decode_jwt_account_id)
        })?;

    let fetched_at_ms = now_ms();
    let bearer = format!("Bearer {access_token}");
    match ask_vendor_json(
        &[CODEX_ORIGIN],
        CODEX_USAGE_URL,
        "GET",
        &[
            ("authorization", &bearer),
            ("chatgpt-account-id", &account_id),
            ("originator", "codex_cli_rs"),
            ("user-agent", CODEX_USER_AGENT),
        ],
        None,
        MAX_HTTP_BYTES,
    ) {
        Ok(json) => parse_codex_wham_usage(&json, fetched_at_ms),
        Err(status) => Some(VendorQuotaCard {
            id: "codex".to_string(),
            title: "Codex".to_string(),
            subtitle: "读取失败".to_string(),
            windows: Vec::new(),
            balances: Vec::new(),
            fetched_at_ms,
            error: Some(if status > 0 {
                format!("Codex 配额请求失败（HTTP {status}）")
            } else {
                "Codex 配额请求失败".to_string()
            }),
        }),
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 2. Kimi Code (`vendor-usage/kimi-code.ts`)
// ─────────────────────────────────────────────────────────────────────────────

const KIMI_MAINLAND_ORIGIN: &str = "https://api.kimi.com";
const KIMI_GLOBAL_ORIGIN: &str = "https://api.kimi.ai";

fn kimi_global_credential_filename() -> String {
    let payload =
        r#"{"oauthHost":"https://auth.kimi.ai","baseUrl":"https://api.kimi.ai/coding/v1"}"#;
    let mut hasher = Sha256::new();
    hasher.update(payload.as_bytes());
    let digest = hasher.finalize();
    let hex: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!("kimi-code-env-{hex}.json")
}

pub fn parse_kimi_code_usage(
    val: &Value,
    fetched_at_ms: i64,
    id: &str,
    title: &str,
    subtitle: &str,
) -> Option<VendorQuotaCard> {
    let root = val.as_object()?;
    let mut by_id: HashMap<String, QuotaWindow> = HashMap::new();

    let counted = |entry: &Value| -> Option<f32> {
        let total = json_f64(entry.get("limit"))?;
        if total <= 0.0 {
            return None;
        }
        let used = json_f64(entry.get("used"))
            .or_else(|| json_f64(entry.get("remaining")).map(|r| total - r))?;
        Some(((used / total) * 100.0).clamp(0.0, 100.0) as f32)
    };

    if let Some(items) = root.get("limits").and_then(Value::as_array) {
        for item in items {
            let Some(detail) = item.get("detail") else {
                continue;
            };
            let Some(used) = counted(detail) else {
                continue;
            };
            let window = item.get("window");
            let duration = json_f64(window.and_then(|w| w.get("duration")));
            let unit = window
                .and_then(|w| w.get("timeUnit"))
                .and_then(Value::as_str);
            let five_hour = duration == Some(300.0) && unit == Some("TIME_UNIT_MINUTE");
            let key = if five_hour {
                "five_hour".to_string()
            } else {
                format!("kimi_{}", duration.map(|d| d as i64).unwrap_or(0))
            };
            let reset_hint = json_time_ms(detail.get("resetTime"))
                .and_then(|ts| format_reset_delta_ms(ts, fetched_at_ms));
            by_id.insert(
                key,
                QuotaWindow {
                    label: if five_hour { "5 小时" } else { "用量" }.to_string(),
                    scope: None,
                    used_percent: used,
                    amount_hint: None,
                    reset_hint,
                },
            );
        }
    }

    let mut shared = Vec::new();
    if let Some(usages) = root.get("usages").and_then(Value::as_object) {
        const SHARES: &[(&str, &str, &str, &str)] = &[
            ("limit_5h", "limit5h", "five_hour", "5 小时"),
            ("limit_7d", "limit7d", "seven_day", "每周"),
            ("limit_month_total", "limitMonthTotal", "monthly", "每月"),
            ("limit_month_code", "limitMonthCode", "monthly", "每月"),
        ];
        for (snake, camel, key, label) in SHARES {
            if shared.iter().any(|k| k == key) {
                continue;
            }
            let Some(entry) = usages.get(*snake).or_else(|| usages.get(*camel)) else {
                continue;
            };
            let Some(ratio) = json_f64(entry.get("used_ratio").or_else(|| entry.get("usedRatio")))
            else {
                continue;
            };
            let reset_hint = json_time_ms(
                entry
                    .get("reset_time")
                    .or_else(|| entry.get("resetTime"))
                    .or_else(|| entry.get("resetAt"))
                    .or_else(|| entry.get("reset_at")),
            )
            .and_then(|ts| format_reset_delta_ms(ts, fetched_at_ms));
            shared.push((*key).to_string());
            by_id.insert(
                (*key).to_string(),
                QuotaWindow {
                    label: (*label).to_string(),
                    scope: None,
                    used_percent: ((ratio * 100.0).clamp(0.0, 100.0)) as f32,
                    amount_hint: None,
                    reset_hint,
                },
            );
        }
    }

    if shared.is_empty() {
        if let Some(weekly) = root.get("usage") {
            if let Some(used) = counted(weekly) {
                let reset_hint = json_time_ms(weekly.get("resetTime"))
                    .and_then(|ts| format_reset_delta_ms(ts, fetched_at_ms));
                by_id.insert(
                    "seven_day".to_string(),
                    QuotaWindow {
                        label: "每周".to_string(),
                        scope: None,
                        used_percent: used,
                        amount_hint: None,
                        reset_hint,
                    },
                );
            }
        }
    }

    let mut balances = Vec::new();
    if let Some(wallet) = root
        .get("boosterWallet")
        .or_else(|| root.get("booster_wallet"))
    {
        if let Some(funds) = wallet.get("balance") {
            if funds.get("type").and_then(Value::as_str) == Some("BOOSTER") {
                if let Some(total) = json_f64(funds.get("amount")).filter(|v| *v > 0.0) {
                    let _ = total;
                    let left = json_f64(funds.get("amountLeft")).unwrap_or(0.0);
                    let currency = wallet
                        .get("monthlyChargeLimit")
                        .and_then(|v| v.get("currency"))
                        .or_else(|| wallet.get("monthlyUsed").and_then(|v| v.get("currency")))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("USD");
                    balances.push(QuotaBalance {
                        label: "Extra usage".to_string(),
                        amount: (left / 1e6).round() / 100.0,
                        currency: currency.to_string(),
                        expires_hint: None,
                    });
                }
            }
        }
    }

    let mut windows: Vec<QuotaWindow> = by_id.into_values().collect();
    sort_windows_long_first(&mut windows);
    if windows.is_empty() && balances.is_empty() {
        return None;
    }
    Some(VendorQuotaCard {
        id: id.to_string(),
        title: title.to_string(),
        subtitle: subtitle.to_string(),
        windows,
        balances,
        fetched_at_ms,
        error: None,
    })
}

pub fn fetch_kimi_code_quota() -> Option<VendorQuotaCard> {
    let base = env_trimmed("KIMI_CODE_HOME")
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|h| h.join(".kimi-code")))?;
    let creds_dir = base.join("credentials");
    if !creds_dir.is_dir() {
        return None;
    }
    let env_host = env_trimmed("KIMI_CODE_OAUTH_HOST")
        .or_else(|| env_trimmed("KIMI_OAUTH_HOST"))
        .map(|s| s.trim_end_matches('/').to_ascii_lowercase());
    let marker = std::fs::read_to_string(base.join("region"))
        .ok()
        .map(|s| s.trim().to_ascii_lowercase());
    let prefer_global = env_host.as_deref() == Some("https://auth.kimi.ai")
        || (env_host.is_none() && marker.as_deref() == Some("global"));

    let global_file = kimi_global_credential_filename();
    let candidates = if prefer_global {
        [
            (KIMI_GLOBAL_ORIGIN, global_file.as_str(), "Global"),
            (KIMI_MAINLAND_ORIGIN, "kimi-code.json", "中国区"),
        ]
    } else {
        [
            (KIMI_MAINLAND_ORIGIN, "kimi-code.json", "中国区"),
            (KIMI_GLOBAL_ORIGIN, global_file.as_str(), "Global"),
        ]
    };

    let fetched_at_ms = now_ms();
    for (origin, filename, region_label) in candidates {
        let path = creds_dir.join(filename);
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(token_json) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let Some(access) = token_json
            .get("access_token")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if let Some(exp_secs) = json_f64(token_json.get("expires_at")) {
            if exp_secs > 0.0 && (exp_secs * 1000.0) as i64 <= fetched_at_ms {
                return Some(VendorQuotaCard {
                    id: "kimi".to_string(),
                    title: "Kimi Code".to_string(),
                    subtitle: region_label.to_string(),
                    windows: Vec::new(),
                    balances: Vec::new(),
                    fetched_at_ms,
                    error: Some("Kimi Code 登录已过期，运行一次 kimi 自动续期".to_string()),
                });
            }
        }
        let bearer = format!("Bearer {access}");
        let url = format!("{origin}/coding/v1/usages");
        match ask_vendor_json(
            &[KIMI_MAINLAND_ORIGIN, KIMI_GLOBAL_ORIGIN],
            &url,
            "GET",
            &[("authorization", &bearer)],
            None,
            MAX_HTTP_BYTES,
        ) {
            Ok(json) => {
                if let Some(card) =
                    parse_kimi_code_usage(&json, fetched_at_ms, "kimi", "Kimi Code", region_label)
                {
                    return Some(card);
                }
            }
            Err(status) => {
                return Some(VendorQuotaCard {
                    id: "kimi".to_string(),
                    title: "Kimi Code".to_string(),
                    subtitle: region_label.to_string(),
                    windows: Vec::new(),
                    balances: Vec::new(),
                    fetched_at_ms,
                    error: Some(if status > 0 {
                        format!("Kimi Code 配额请求失败（HTTP {status}）")
                    } else {
                        "Kimi Code 配额请求失败".to_string()
                    }),
                });
            }
        }
    }
    None
}

// ─────────────────────────────────────────────────────────────────────────────
// 3. Kiro (`vendor-usage/kiro.ts`, read-only SQLite)
// ─────────────────────────────────────────────────────────────────────────────

fn is_valid_aws_region(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    if parts.len() < 3 || parts.len() > 4 {
        return false;
    }
    parts[0].len() == 2
        && parts[0].bytes().all(|b| b.is_ascii_lowercase())
        && parts[parts.len() - 1].len() <= 2
        && !parts[parts.len() - 1].is_empty()
        && parts[parts.len() - 1].bytes().all(|b| b.is_ascii_digit())
        && parts[1..parts.len() - 1]
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_lowercase()))
}

fn parse_kiro_profile_arn(arn: &str) -> Option<String> {
    if !arn.starts_with("arn:aws") || !arn.contains(":codewhisperer:") || !arn.contains(":profile/")
    {
        return None;
    }
    let after = arn.split(":codewhisperer:").nth(1)?;
    let region = after.split(':').next()?;
    is_valid_aws_region(region).then(|| region.to_string())
}

fn kiro_db_paths() -> Vec<PathBuf> {
    if let Some(moved) = env_trimmed("KIRO_TEST_DB_PATH") {
        return vec![PathBuf::from(moved)];
    }
    let Some(home) = home_dir() else {
        return Vec::new();
    };
    vec![
        home.join("Library/Application Support/kiro-cli/data.sqlite3"),
        home.join(".local/share/kiro-cli/data.sqlite3"),
    ]
}

fn read_kiro_sqlite_value(conn: &Connection, table: &str, key: &str) -> Option<String> {
    let exists: bool = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [table],
            |_| Ok(true),
        )
        .unwrap_or(false);
    if !exists {
        return None;
    }
    let sql = match table {
        "auth_kv" => "SELECT value FROM auth_kv WHERE key = ?1",
        "state" => "SELECT value FROM state WHERE key = ?1",
        _ => return None,
    };
    let raw: rusqlite::types::Value = conn.query_row(sql, [key], |row| row.get(0)).ok()?;
    let text = match raw {
        rusqlite::types::Value::Text(s) => s,
        rusqlite::types::Value::Blob(b) => String::from_utf8(b).ok()?,
        _ => return None,
    };
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

pub fn parse_kiro_usage(val: &Value, fetched_at_ms: i64) -> Option<VendorQuotaCard> {
    let list = val.get("usageBreakdownList")?.as_array()?;
    let credits = list
        .iter()
        .find(|e| e.get("resourceType").and_then(Value::as_str) == Some("CREDIT"))?;
    let used = json_f64(
        credits
            .get("currentUsageWithPrecision")
            .or_else(|| credits.get("currentUsage")),
    )?;
    let total = json_f64(
        credits
            .get("usageLimitWithPrecision")
            .or_else(|| credits.get("usageLimit")),
    )?;

    let mut windows = Vec::new();
    if total > 0.0 {
        let reset_hint = json_time_ms(
            credits
                .get("nextDateReset")
                .or_else(|| val.get("nextDateReset")),
        )
        .and_then(|ts| format_reset_delta_ms(ts, fetched_at_ms));
        windows.push(QuotaWindow {
            label: "每月".to_string(),
            scope: None,
            used_percent: ((used / total) * 100.0).clamp(0.0, 100.0) as f32,
            amount_hint: Some(format_amount(used, total, "credits")),
            reset_hint,
        });
    }

    let mut balances = vec![QuotaBalance {
        label: "Balance".to_string(),
        amount: (total - used).max(0.0),
        currency: "credits".to_string(),
        expires_hint: None,
    }];
    if let Some(bonuses) = credits.get("bonuses").and_then(Value::as_array) {
        for bonus in bonuses {
            if let Some(status) = bonus.get("status").and_then(Value::as_str) {
                if status != "ACTIVE" {
                    continue;
                }
            }
            let Some(btotal) = json_f64(
                bonus
                    .get("usageLimitWithPrecision")
                    .or_else(|| bonus.get("usageLimit")),
            ) else {
                continue;
            };
            let bused = json_f64(
                bonus
                    .get("currentUsageWithPrecision")
                    .or_else(|| bonus.get("currentUsage")),
            )
            .unwrap_or(0.0);
            let left = btotal - bused;
            let expires_ms = json_time_ms(bonus.get("expiresAt"));
            if left <= 0.0 || expires_ms.is_some_and(|ts| ts <= fetched_at_ms) {
                continue;
            }
            let name = bonus
                .get("displayName")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Bonus credits");
            balances.push(QuotaBalance {
                label: name.chars().take(40).collect(),
                amount: left,
                currency: "credits".to_string(),
                expires_hint: expires_ms.and_then(|ts| format_reset_delta_ms(ts, fetched_at_ms)),
            });
        }
    }
    if val
        .get("overageConfiguration")
        .and_then(|o| o.get("overageStatus"))
        .and_then(Value::as_str)
        == Some("ENABLED")
    {
        let currency = credits
            .get("currency")
            .and_then(Value::as_str)
            .unwrap_or("USD");
        balances.push(QuotaBalance {
            label: "按量超额".to_string(),
            amount: json_f64(credits.get("overageCharges")).unwrap_or(0.0),
            currency: currency.to_string(),
            expires_hint: None,
        });
    }

    let plan = val
        .get("subscriptionInfo")
        .and_then(|s| s.get("subscriptionTitle"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("AWS CodeWhisperer");
    Some(VendorQuotaCard {
        id: "kiro".to_string(),
        title: "Kiro".to_string(),
        subtitle: plan.to_string(),
        windows,
        balances,
        fetched_at_ms,
        error: None,
    })
}

pub fn fetch_kiro_quota() -> Option<VendorQuotaCard> {
    let fetched_at_ms = now_ms();
    let mut found_token: Option<(String, Option<String>, Option<String>)> = None;
    let mut profile_raw: Option<String> = None;
    let mut saw_expired = false;

    for db_path in kiro_db_paths() {
        if !db_path.is_file() {
            continue;
        }
        let Ok(conn) = Connection::open_with_flags(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        ) else {
            continue;
        };
        let _ = conn.busy_timeout(Duration::from_millis(250));
        profile_raw = read_kiro_sqlite_value(&conn, "state", "api.codewhisperer.profile");
        for key in ["kirocli:social:token", "kirocli:odic:token"] {
            let Some(raw) = read_kiro_sqlite_value(&conn, "auth_kv", key) else {
                continue;
            };
            let Ok(tok) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            let Some(access) = tok
                .get("access_token")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if json_time_ms(tok.get("expires_at")).is_some_and(|ts| ts <= fetched_at_ms) {
                saw_expired = true;
                continue;
            }
            let arn = tok
                .get("profile_arn")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            let region = tok
                .get("region")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            found_token = Some((access.to_string(), arn, region));
            break;
        }
        if found_token.is_some() {
            break;
        }
    }

    let (access, tok_arn, tok_region) = match found_token {
        Some(v) => v,
        None if saw_expired => {
            return Some(VendorQuotaCard {
                id: "kiro".to_string(),
                title: "Kiro".to_string(),
                subtitle: "登录已过期".to_string(),
                windows: Vec::new(),
                balances: Vec::new(),
                fetched_at_ms,
                error: Some("Kiro 登录已过期，请重新登录 kiro-cli".to_string()),
            });
        }
        None => return None,
    };

    let profile_arn = tok_arn.or_else(|| {
        profile_raw
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
            .and_then(|v| {
                v.get("arn")
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
            })
    });
    let region = profile_arn
        .as_deref()
        .and_then(parse_kiro_profile_arn)
        .or_else(|| tok_region.filter(|r| is_valid_aws_region(r)))
        .unwrap_or_else(|| "us-east-1".to_string());
    if !is_valid_aws_region(&region) {
        return None;
    }
    let origin = format!("https://q.{region}.amazonaws.com");
    let url = format!("{origin}/");
    let bearer = format!("Bearer {access}");
    let mut body = json!({
        "origin": "AI_EDITOR",
        "resourceType": "AGENTIC_REQUEST",
        "isEmailRequired": false,
    });
    if let Some(arn) = profile_arn {
        if let Some(obj) = body.as_object_mut() {
            obj.insert("profileArn".to_string(), Value::String(arn));
        }
    }
    let body_str = body.to_string();
    match ask_vendor_json(
        &[origin.as_str()],
        &url,
        "POST",
        &[
            ("authorization", &bearer),
            ("content-type", "application/x-amz-json-1.0"),
            ("x-amz-target", "AmazonCodeWhispererService.GetUsageLimits"),
        ],
        Some(&body_str),
        MAX_HTTP_BYTES,
    ) {
        Ok(json) => parse_kiro_usage(&json, fetched_at_ms),
        Err(status) => Some(VendorQuotaCard {
            id: "kiro".to_string(),
            title: "Kiro".to_string(),
            subtitle: "读取失败".to_string(),
            windows: Vec::new(),
            balances: Vec::new(),
            fetched_at_ms,
            error: Some(if status > 0 {
                format!("Kiro 配额请求失败（HTTP {status}）")
            } else {
                "Kiro 配额请求失败".to_string()
            }),
        }),
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 4. MiniMax Code (`vendor-usage/minimax-code.ts`)
// ─────────────────────────────────────────────────────────────────────────────

const MINIMAX_ORIGINS: &[&str] = &[
    "https://api.minimaxi.com",
    "https://api.minimax.io",
    "https://www.minimaxi.com",
    "https://platform.minimax.io",
];

fn minimax_region_of_url(raw: &str) -> Option<&'static str> {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("minimax.io") {
        Some("en")
    } else if lower.contains("minimaxi.com") || lower.contains("minimax.cn") {
        Some("cn")
    } else {
        None
    }
}

fn minimax_extract_yaml_config(
    text: &str,
) -> (Option<String>, Option<&'static str>, Option<&'static str>) {
    let mut section = "";
    let mut api_key: Option<String> = None;
    let mut api_region: Option<&'static str> = None;
    let mut cfg_region: Option<&'static str> = None;
    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = raw_line.len() - raw_line.trim_start().len();
        if indent == 0 {
            if let Some(val) = trimmed.strip_prefix("region:") {
                let v = val.trim().trim_matches(['"', '\'']).to_ascii_lowercase();
                cfg_region = match v.as_str() {
                    "cn" => Some("cn"),
                    "en" | "global" => Some("en"),
                    _ => cfg_region,
                };
            }
            section = if trimmed.starts_with("minimax_api:") {
                "minimax_api"
            } else {
                ""
            };
        } else if section == "minimax_api" {
            if let Some(val) = trimmed.strip_prefix("apiKey:") {
                let v = val.trim().trim_matches(['"', '\'']);
                if !v.is_empty() {
                    api_key = Some(v.to_string());
                }
            } else if let Some(val) = trimmed.strip_prefix("baseURL:") {
                let v = val.trim().trim_matches(['"', '\'']);
                api_region = minimax_region_of_url(v).or(api_region);
            }
        }
    }
    (api_key, api_region, cfg_region)
}

pub fn parse_minimax_remains(
    val: &Value,
    fetched_at_ms: i64,
    id: &str,
    title: &str,
    subtitle: &str,
) -> Option<VendorQuotaCard> {
    if let Some(code) = json_f64(val.get("base_resp").and_then(|b| b.get("status_code"))) {
        if code as i64 != 0 {
            return None;
        }
    }
    let rows = val.get("model_remains")?.as_array()?;
    let pool = rows
        .iter()
        .find(|r| r.get("model_name").and_then(Value::as_str) == Some("general"))
        .or_else(|| {
            rows.iter().find(|r| {
                r.get("model_name")
                    .and_then(Value::as_str)
                    .map(|n| !n.to_ascii_lowercase().contains("video"))
                    .unwrap_or(true)
            })
        })?;

    let rem_pct = |prefix: &str| -> Option<f32> {
        if json_f64(pool.get(format!("{prefix}_status"))).map(|v| v as i64) == Some(3) {
            return None;
        }
        if let Some(direct) = json_f64(pool.get(format!("{prefix}_remaining_percent"))) {
            return Some(direct.clamp(0.0, 100.0) as f32);
        }
        let total = json_f64(pool.get(format!("{prefix}_total_count")))?;
        let rem = json_f64(pool.get(format!("{prefix}_usage_count")))?;
        (total > 0.0).then(|| ((rem / total) * 100.0).clamp(0.0, 100.0) as f32)
    };

    let mut windows = Vec::new();
    if let Some(rem) = rem_pct("current_weekly") {
        windows.push(QuotaWindow {
            label: "每周".to_string(),
            scope: None,
            used_percent: (100.0 - rem).clamp(0.0, 100.0),
            amount_hint: None,
            reset_hint: json_time_ms(pool.get("weekly_end_time"))
                .and_then(|ts| format_reset_delta_ms(ts, fetched_at_ms)),
        });
    }
    if let Some(rem) = rem_pct("current_interval") {
        windows.push(QuotaWindow {
            label: "5 小时".to_string(),
            scope: None,
            used_percent: (100.0 - rem).clamp(0.0, 100.0),
            amount_hint: None,
            reset_hint: json_time_ms(pool.get("end_time"))
                .and_then(|ts| format_reset_delta_ms(ts, fetched_at_ms)),
        });
    }
    if windows.is_empty() {
        return None;
    }
    Some(VendorQuotaCard {
        id: id.to_string(),
        title: title.to_string(),
        subtitle: subtitle.to_string(),
        windows,
        balances: Vec::new(),
        fetched_at_ms,
        error: None,
    })
}

pub fn fetch_minimax_code_quota() -> Option<VendorQuotaCard> {
    let data_dir = env_trimmed("MINIMAX_DATA_DIR")
        .or_else(|| env_trimmed("MAVIS_DATA_DIR"))
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|h| h.join(".minimax")))?;
    if !data_dir.is_dir() {
        return None;
    }
    let env_region =
        env_trimmed("MAVIS_REGION").and_then(|r| match r.to_ascii_lowercase().as_str() {
            "cn" => Some("cn"),
            "en" | "global" => Some("en"),
            _ => None,
        });
    let (api_key, api_region, cfg_region) = std::fs::read_to_string(data_dir.join("config.yaml"))
        .ok()
        .map(|t| minimax_extract_yaml_config(&t))
        .unwrap_or((None, None, None));
    let fetched_at_ms = now_ms();

    if let Some(key) = api_key {
        let region = api_region.or(env_region).or(cfg_region).unwrap_or("cn");
        let origin = if region == "en" {
            "https://api.minimax.io"
        } else {
            "https://api.minimaxi.com"
        };
        let url = format!("{origin}/v1/token_plan/remains");
        let bearer = format!("Bearer {key}");
        let resp = ask_vendor_json(
            MINIMAX_ORIGINS,
            &url,
            "GET",
            &[("authorization", &bearer)],
            None,
            MAX_HTTP_BYTES,
        )
        .ok()?;
        return parse_minimax_remains(
            &resp,
            fetched_at_ms,
            "minimax",
            "MiniMax Code",
            if region == "en" {
                "Global"
            } else {
                "中国区"
            },
        );
    }

    let regions: &[&str] = match env_region {
        Some("en") => &["en"],
        Some("cn") => &["cn"],
        _ => &["cn", "en"],
    };
    for region in regions {
        let runtime_file = data_dir
            .join("cli-auth/prod")
            .join(region)
            .join("local-runtime.auth.json");
        let token = std::fs::read_to_string(&runtime_file)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| {
                v.get("auth")
                    .and_then(|a| a.get("accessToken"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            })
            .or_else(|| {
                let ns_dir = data_dir.join("auth/prod").join(region).join("mcode-public");
                if let Ok(state) = std::fs::read_to_string(ns_dir.join("auth-state.json")) {
                    if let Ok(sv) = serde_json::from_str::<Value>(&state) {
                        if sv.get("status").and_then(Value::as_str) == Some("anonymous") {
                            return None;
                        }
                    }
                }
                let raw = std::fs::read_to_string(ns_dir.join("auth.json")).ok()?;
                let root: Value = serde_json::from_str(&raw).ok()?;
                if root.get("schemaVersion").and_then(Value::as_i64) != Some(1) {
                    return None;
                }
                let records = root.get("records")?.as_object()?;
                let prefix = format!("com.minimax.mcode.oauth.prod.{region}\0");
                records
                    .iter()
                    .filter(|(k, _)| k.starts_with(&prefix))
                    .max_by_key(|(_, v)| json_f64(v.get("generation")).unwrap_or(0.0) as i64)
                    .and_then(|(_, v)| {
                        v.get("accessToken")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                    })
            });
        let Some(token) = token else { continue };
        let origin = if *region == "en" {
            "https://platform.minimax.io"
        } else {
            "https://www.minimaxi.com"
        };
        let url = format!(
            "{origin}/v1/api/openplatform/coding_plan/remains?business=Agent&device_platform=mcode"
        );
        let bearer = format!("Bearer {token}");
        if let Ok(resp) = ask_vendor_json(
            MINIMAX_ORIGINS,
            &url,
            "GET",
            &[("authorization", &bearer)],
            None,
            MAX_HTTP_BYTES,
        ) {
            if let Some(card) = parse_minimax_remains(
                &resp,
                fetched_at_ms,
                "minimax",
                "MiniMax Code",
                if *region == "en" {
                    "Global"
                } else {
                    "中国区"
                },
            ) {
                return Some(card);
            }
        }
    }
    None
}

// ─────────────────────────────────────────────────────────────────────────────
// 5. Factory Droid (`vendor-usage/droid.ts`)
// ─────────────────────────────────────────────────────────────────────────────

const FACTORY_ORIGIN: &str = "https://api.factory.ai";

pub fn parse_factory_limits(val: &Value, fetched_at_ms: i64) -> Option<VendorQuotaCard> {
    let standard = val.get("limits").and_then(|l| l.get("standard"));
    let mut windows = Vec::new();
    for (key, label) in [
        ("monthly", "每月"),
        ("weekly", "每周"),
        ("fiveHour", "5 小时"),
    ] {
        let Some(w) = standard.and_then(|s| s.get(key)) else {
            continue;
        };
        let Some(used) = json_f64(w.get("usedPercent")) else {
            continue;
        };
        windows.push(QuotaWindow {
            label: label.to_string(),
            scope: None,
            used_percent: used.clamp(0.0, 100.0) as f32,
            amount_hint: None,
            reset_hint: json_time_ms(w.get("windowEnd"))
                .and_then(|ts| format_reset_delta_ms(ts, fetched_at_ms)),
        });
    }
    let mut balances = Vec::new();
    if let Some(cents) = json_f64(val.get("extraUsageBalanceCents")) {
        if cents > 0.0 || val.get("extraUsageAllowed").and_then(Value::as_bool) == Some(true) {
            balances.push(QuotaBalance {
                label: "Extra usage".to_string(),
                amount: cents / 100.0,
                currency: "USD".to_string(),
                expires_hint: None,
            });
        }
    }
    if windows.is_empty() && balances.is_empty() {
        return None;
    }
    Some(VendorQuotaCard {
        id: "droid".to_string(),
        title: "Factory Droid".to_string(),
        subtitle: "FACTORY_API_KEY".to_string(),
        windows,
        balances,
        fetched_at_ms,
        error: None,
    })
}

pub fn fetch_droid_quota() -> Option<VendorQuotaCard> {
    let key = env_trimmed("FACTORY_API_KEY")?;
    let bearer = format!("Bearer {key}");
    let fetched_at_ms = now_ms();
    let json = ask_vendor_json(
        &[FACTORY_ORIGIN],
        "https://api.factory.ai/api/billing/limits",
        "GET",
        &[("authorization", &bearer)],
        None,
        MAX_HTTP_BYTES,
    )
    .ok()?;
    parse_factory_limits(&json, fetched_at_ms)
}

// ─────────────────────────────────────────────────────────────────────────────
// 6. Cline (`vendor-usage/cline.ts`)
// ─────────────────────────────────────────────────────────────────────────────

const CLINE_ORIGIN: &str = "https://api.cline.bot";

fn cline_unwrap(val: &Value) -> Option<&Value> {
    if let Some(ok) = val.get("success").and_then(Value::as_bool) {
        if !ok {
            return None;
        }
        return val.get("data");
    }
    Some(val)
}

pub fn fetch_cline_quota() -> Option<VendorQuotaCard> {
    let file = env_trimmed("CLINE_PROVIDER_SETTINGS_PATH")
        .map(PathBuf::from)
        .or_else(|| {
            let data_dir = env_trimmed("CLINE_DATA_DIR")
                .map(PathBuf::from)
                .or_else(|| {
                    env_trimmed("CLINE_DIR")
                        .map(|d| PathBuf::from(d).join("data"))
                        .or_else(|| home_dir().map(|h| h.join(".cline/data")))
                })?;
            Some(data_dir.join("settings/providers.json"))
        })?;
    let raw = std::fs::read_to_string(&file).ok()?;
    let json: Value = serde_json::from_str(&raw).ok()?;
    let auth = json
        .get("providers")?
        .get("cline")?
        .get("settings")?
        .get("auth")?;
    let tok = auth
        .get("accessToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let fetched_at_ms = now_ms();
    if json_f64(auth.get("expiresAt")).is_some_and(|e| e > 0.0 && e as i64 <= fetched_at_ms) {
        return Some(VendorQuotaCard {
            id: "cline".to_string(),
            title: "Cline".to_string(),
            subtitle: "登录已过期".to_string(),
            windows: Vec::new(),
            balances: Vec::new(),
            fetched_at_ms,
            error: Some("Cline 登录已过期，请重新登录".to_string()),
        });
    }
    let prefixed = if tok.to_ascii_lowercase().starts_with("workos:") {
        tok.to_string()
    } else {
        format!("workos:{tok}")
    };
    let bearer = format!("Bearer {prefixed}");
    let me = ask_vendor_json(
        &[CLINE_ORIGIN],
        "https://api.cline.bot/api/v1/users/me",
        "GET",
        &[("authorization", &bearer)],
        None,
        MAX_HTTP_BYTES,
    )
    .ok()?;
    let id = cline_unwrap(&me)?
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let bal_url = format!("https://api.cline.bot/api/v1/users/{id}/balance");
    let mut balances = Vec::new();
    if let Ok(bal_resp) = ask_vendor_json(
        &[CLINE_ORIGIN],
        &bal_url,
        "GET",
        &[("authorization", &bearer)],
        None,
        MAX_HTTP_BYTES,
    ) {
        if let Some(micros) = cline_unwrap(&bal_resp).and_then(|d| json_f64(d.get("balance"))) {
            if micros >= 0.0 {
                balances.push(QuotaBalance {
                    label: "预付余额".to_string(),
                    amount: micros / 1e6,
                    currency: "USD".to_string(),
                    expires_hint: None,
                });
            }
        }
    }
    let mut tier: Option<String> = None;
    if let Ok(plan_resp) = ask_vendor_json(
        &[CLINE_ORIGIN],
        "https://api.cline.bot/api/v1/users/me/plan",
        "GET",
        &[("authorization", &bearer)],
        None,
        MAX_HTTP_BYTES,
    ) {
        if let Some(plan) = cline_unwrap(&plan_resp).and_then(|d| d.get("plan")) {
            tier = plan
                .get("displayName")
                .or_else(|| plan.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
        }
    }
    if balances.is_empty() && tier.is_none() {
        return None;
    }
    Some(VendorQuotaCard {
        id: "cline".to_string(),
        title: "Cline".to_string(),
        subtitle: tier.unwrap_or_else(|| "Cline 账号".to_string()),
        windows: Vec::new(),
        balances,
        fetched_at_ms,
        error: None,
    })
}

// ─────────────────────────────────────────────────────────────────────────────
// 7. Codebuddy Code (`vendor-usage/codebuddy.ts`)
// ─────────────────────────────────────────────────────────────────────────────

const CODEBUDDY_ALLOWED_SUFFIXES: &[&str] = &[
    "codebuddy.cn",
    "codebuddy.ai",
    "workbuddy.cn",
    "copilot.tencent.com",
    "copilot-staging.tencent.com",
    "staging-copilot.tencent.com",
    "staging-codebuddy.tencent.com",
    "copilot.qq.com",
    "copilot-staging.qq.com",
];

fn codebuddy_origin(domain: &str) -> Option<String> {
    let host = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty()
        || host.contains("..")
        || host.starts_with('.')
        || host.starts_with('-')
        || host.ends_with('-')
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return None;
    }
    CODEBUDDY_ALLOWED_SUFFIXES
        .iter()
        .any(|suf| host == *suf || host.ends_with(&format!(".{suf}")))
        .then(|| format!("https://{host}"))
}

fn parse_beijing_time_ms(val: Option<&Value>) -> Option<i64> {
    let v = val?;
    if let Some(n) = json_f64(Some(v)) {
        return (n > 0.0).then_some(if n < 1e12 {
            (n * 1000.0) as i64
        } else {
            n as i64
        });
    }
    let s = v.as_str()?.trim();
    if s.len() == 19 && s.as_bytes()[10] == b' ' {
        let y: i64 = s[0..4].parse().ok()?;
        let m: u32 = s[5..7].parse().ok()?;
        let d: u32 = s[8..10].parse().ok()?;
        let hh: i64 = s[11..13].parse().ok()?;
        let mm: i64 = s[14..16].parse().ok()?;
        let ss: i64 = s[17..19].parse().ok()?;
        let days = days_from_civil(y, m, d)?;
        return Some((days * 86_400 + hh * 3_600 + mm * 60 + ss - 8 * 3_600) * 1000);
    }
    parse_iso_datetime_ms(s)
}

fn codebuddy_auth_file() -> Option<PathBuf> {
    if let Some(override_path) = env_trimmed("CODEBUDDY_AUTH_FILE_PATH") {
        let p = PathBuf::from(override_path.trim_matches('"'));
        return p.is_absolute().then_some(p);
    }
    Some(
        home_dir()?
            .join("Library/Application Support/CodeBuddyExtension/Data/Public/auth/Tencent-Cloud.coding-copilot.info"),
    )
}

pub fn fetch_codebuddy_quota() -> Option<VendorQuotaCard> {
    if env_trimmed("CODEBUDDY_CREDENTIALS_IN_MEMORY").as_deref() == Some("1")
        || env_trimmed("CODEBUDDY_API_KEY").is_some()
        || env_trimmed("CODEBUDDY_AUTH_TOKEN").is_some()
    {
        return None;
    }
    let auth_file = codebuddy_auth_file()?;
    let logout_marker = PathBuf::from(format!("{}.logged-out", auth_file.display()));
    if logout_marker.exists() || !auth_file.is_file() {
        return None;
    }
    let raw = std::fs::read_to_string(&auth_file).ok()?;
    let root: Value = serde_json::from_str(&raw).ok()?;
    if root.get("$wbEncrypted").is_some() {
        return None;
    }
    let auth = root.get("auth")?;
    let account = root.get("account")?;
    if auth
        .get("accessToken")
        .and_then(Value::as_object)
        .is_some_and(|o| o.contains_key("$wbEncrypted"))
    {
        return None;
    }
    let access_token = auth
        .get("accessToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let uid = account.get("uid").and_then(|v| {
        v.as_str()
            .map(ToString::to_string)
            .or_else(|| v.as_i64().map(|n| n.to_string()))
    })?;
    let domain = auth
        .get("domain")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let origin = codebuddy_origin(domain)?;
    let enterprise_id = account
        .get("enterpriseId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let fetched_at_ms = now_ms();
    let bearer = format!("Bearer {access_token}");
    let mut headers = vec![
        ("authorization", bearer.as_str()),
        ("content-type", "application/json"),
        ("accept-language", "zh-CN"),
        ("x-user-id", uid.as_str()),
        ("x-product", "SaaS"),
        ("x-domain", domain),
    ];
    if let Some(eid) = enterprise_id {
        headers.push(("x-enterprise-id", eid));
        headers.push(("x-tenant-id", eid));
    }

    let path = if enterprise_id.is_some() {
        "/v2/billing/meter/get-enterprise-user-usage"
    } else {
        "/billing/meter/get-user-resource-summary"
    };
    let url = format!("{origin}{path}");
    let resp = ask_vendor_json(
        &[origin.as_str()],
        &url,
        "POST",
        &headers,
        Some("{}"),
        MAX_CODEBUDDY_BYTES,
    )
    .ok()?;
    if json_f64(resp.get("code")).is_some_and(|c| c as i64 != 0) {
        return None;
    }
    let data = resp.get("data")?;

    if enterprise_id.is_some() {
        let limit = json_f64(data.get("limit_num").or_else(|| data.get("limitNum")))?;
        let used = json_f64(data.get("used_num").or_else(|| data.get("credit")))
            .unwrap_or(0.0)
            .max(0.0);
        if limit < 0.0 {
            return Some(VendorQuotaCard {
                id: "codebuddy".to_string(),
                title: "Codebuddy Code".to_string(),
                subtitle: "企业不限额".to_string(),
                windows: vec![QuotaWindow {
                    label: "不限额".to_string(),
                    scope: None,
                    used_percent: 0.0,
                    amount_hint: None,
                    reset_hint: None,
                }],
                balances: Vec::new(),
                fetched_at_ms,
                error: None,
            });
        }
        let rem = (limit - used).max(0.0);
        let cycle_end = parse_beijing_time_ms(
            data.get("cycleEndTime")
                .or_else(|| data.get("cycle_end_time")),
        );
        let mut windows = Vec::new();
        if limit > 0.0 {
            windows.push(QuotaWindow {
                label: "每月".to_string(),
                scope: None,
                used_percent: ((used / limit) * 100.0).clamp(0.0, 100.0) as f32,
                amount_hint: Some(format_amount(used, limit, "credits")),
                reset_hint: cycle_end.and_then(|ts| format_reset_delta_ms(ts, fetched_at_ms)),
            });
        }
        return Some(VendorQuotaCard {
            id: "codebuddy".to_string(),
            title: "Codebuddy Code".to_string(),
            subtitle: "企业版".to_string(),
            windows,
            balances: vec![QuotaBalance {
                label: "Balance".to_string(),
                amount: rem,
                currency: "credits".to_string(),
                expires_hint: None,
            }],
            fetched_at_ms,
            error: None,
        });
    }

    let mut total = 0.0;
    let mut remaining = 0.0;
    let mut used = 0.0;
    if let Some(pkgs) = data.get("Packages").and_then(Value::as_array) {
        for pkg in pkgs {
            let pt = json_f64(pkg.get("CycleTotalCapacity"))
                .unwrap_or(0.0)
                .max(0.0);
            let pr = json_f64(pkg.get("CycleRemainCapacity"))
                .unwrap_or(0.0)
                .max(0.0);
            let pu = json_f64(pkg.get("CycleUsedCapacity"))
                .map(|v| v.max(0.0))
                .unwrap_or_else(|| (pt - pr).max(0.0));
            total += pt;
            remaining += pr;
            used += pu;
        }
    }
    let plan = data
        .get("SubscriptionPackageName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Codebuddy");
    let mut windows = Vec::new();
    if total > 0.0 {
        windows.push(QuotaWindow {
            label: "每月".to_string(),
            scope: None,
            used_percent: ((used / total) * 100.0).clamp(0.0, 100.0) as f32,
            amount_hint: Some(format_amount(used, total, "credits")),
            reset_hint: None,
        });
    }
    Some(VendorQuotaCard {
        id: "codebuddy".to_string(),
        title: "Codebuddy Code".to_string(),
        subtitle: plan.to_string(),
        windows,
        balances: vec![QuotaBalance {
            label: "Balance".to_string(),
            amount: remaining,
            currency: "credits".to_string(),
            expires_hint: None,
        }],
        fetched_at_ms,
        error: None,
    })
}

// ─────────────────────────────────────────────────────────────────────────────
// 8. Devin (`vendor-usage/devin.ts`)
// ─────────────────────────────────────────────────────────────────────────────

const DEVIN_ORIGIN: &str = "https://server.codeium.com";

pub fn parse_devin_status(val: &Value, fetched_at_ms: i64) -> Option<VendorQuotaCard> {
    let status = val.get("userStatus")?;
    let plan = status.get("planStatus")?;
    let info = plan.get("planInfo");
    let quota_plan = info
        .and_then(|i| i.get("billingStrategy"))
        .and_then(Value::as_str)
        == Some("BILLING_STRATEGY_QUOTA");
    let mut windows = Vec::new();
    for (label, left_key, reset_key, hidden_key) in [
        (
            "每周",
            "weeklyQuotaRemainingPercent",
            "weeklyQuotaResetAtUnix",
            "hideWeeklyQuota",
        ),
        (
            "每日",
            "dailyQuotaRemainingPercent",
            "dailyQuotaResetAtUnix",
            "hideDailyQuota",
        ),
    ] {
        if info
            .and_then(|i| i.get(hidden_key))
            .and_then(Value::as_bool)
            == Some(true)
        {
            continue;
        }
        let resets_ms = json_time_ms(plan.get(reset_key));
        let rem = json_f64(plan.get(left_key));
        if rem.is_none() && !(quota_plan && resets_ms.is_some()) {
            continue;
        }
        windows.push(QuotaWindow {
            label: label.to_string(),
            scope: None,
            used_percent: (100.0 - rem.unwrap_or(0.0)).clamp(0.0, 100.0) as f32,
            amount_hint: None,
            reset_hint: resets_ms.and_then(|ts| format_reset_delta_ms(ts, fetched_at_ms)),
        });
    }
    let mut balances = Vec::new();
    if let Some(micros) = json_f64(plan.get("overageBalanceMicros")) {
        if micros > 0.0 {
            balances.push(QuotaBalance {
                label: "Extra usage".to_string(),
                amount: micros / 1e6,
                currency: "USD".to_string(),
                expires_hint: None,
            });
        }
    }
    let tier = info
        .and_then(|i| i.get("planName"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Devin");
    if windows.is_empty() && balances.is_empty() {
        return None;
    }
    Some(VendorQuotaCard {
        id: "devin".to_string(),
        title: "Devin".to_string(),
        subtitle: tier.to_string(),
        windows,
        balances,
        fetched_at_ms,
        error: None,
    })
}

pub fn fetch_devin_quota() -> Option<VendorQuotaCard> {
    let data_home = env_trimmed("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|h| h.join(".local/share")))?;
    let creds_path = data_home.join("devin/credentials.toml");
    let raw = std::fs::read_to_string(&creds_path).ok()?;
    let parsed: toml::Value = toml::from_str(&raw).ok()?;
    let key = parsed
        .get("windsurf_api_key")
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let server = env_trimmed("WINDSURF_API_SERVER_URL")
        .or_else(|| {
            parsed
                .get("api_server_url")
                .and_then(toml::Value::as_str)
                .map(ToString::to_string)
        })
        .unwrap_or_else(|| DEVIN_ORIGIN.to_string())
        .trim_end_matches('/')
        .to_string();
    if server != DEVIN_ORIGIN {
        return None;
    }
    let body = json!({
        "metadata": {
            "ideName": "devin-cli",
            "ideVersion": "3000.11.228",
            "extensionName": "devin-cli",
            "extensionVersion": "3000.11.228",
            "apiKey": key,
            "locale": "en",
            "os": std::env::consts::OS,
        }
    })
    .to_string();
    let fetched_at_ms = now_ms();
    let resp = ask_vendor_json(
        &[DEVIN_ORIGIN],
        "https://server.codeium.com/exa.seat_management_pb.SeatManagementService/GetUserStatus",
        "POST",
        &[
            ("content-type", "application/json"),
            ("connect-protocol-version", "1"),
        ],
        Some(&body),
        MAX_HTTP_BYTES,
    )
    .ok()?;
    parse_devin_status(&resp, fetched_at_ms)
}

// ─────────────────────────────────────────────────────────────────────────────
// 9. Cursor (`vendor-usage/cursor.ts`)
// ─────────────────────────────────────────────────────────────────────────────

const CURSOR_ORIGIN: &str = "https://api2.cursor.sh";
const CURSOR_KEYCHAIN_BACKOFF: Duration = Duration::from_secs(10 * 60);
static CURSOR_KEYCHAIN_REFUSED_AT: Mutex<Option<Instant>> = Mutex::new(None);

fn read_cursor_keychain() -> Option<String> {
    if let Ok(guard) = CURSOR_KEYCHAIN_REFUSED_AT.lock() {
        if let Some(at) = *guard {
            if at.elapsed() < CURSOR_KEYCHAIN_BACKOFF {
                return None;
            }
        }
    }
    let mut child = Command::new("/usr/bin/security")
        .args([
            "find-generic-password",
            "-s",
            "cursor-access-token",
            "-a",
            "cursor-user",
            "-w",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + HTTP_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(_) => return None,
        }
    }
    let out = child.wait_with_output().ok()?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).to_ascii_lowercase();
        if stderr.contains("denied")
            || stderr.contains("canceled")
            || stderr.contains("not allowed")
        {
            if let Ok(mut guard) = CURSOR_KEYCHAIN_REFUSED_AT.lock() {
                *guard = Some(Instant::now());
            }
        }
        return None;
    }
    let secret = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!secret.is_empty()).then_some(secret)
}

fn cursor_token() -> Option<String> {
    let dir = home_dir()?.join(".cursor");
    // 仅当本机存在 ~/.cursor 目录时才探测钥匙串，避免对未安装用户触发无谓的系统查询。
    if !dir.is_dir() {
        return None;
    }
    let store = env_trimmed("AGENT_CLI_CREDENTIAL_STORE");
    let use_os_store = store.as_deref() != Some("file") && store.as_deref() != Some("memory");
    let auth_path: PathBuf = dir.join("auth.json");
    if let Ok(raw) = std::fs::read_to_string(&auth_path) {
        if let Ok(json) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) {
            if json.get("signedOut").and_then(Value::as_bool) == Some(true) {
                return None;
            }
            if let Some(tok) = json
                .get("accessToken")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(tok.to_string());
            }
        }
    }
    if use_os_store {
        return read_cursor_keychain();
    }
    None
}

pub fn parse_cursor_usage(
    usage: &Value,
    plan: Option<&Value>,
    fetched_at_ms: i64,
) -> Option<VendorQuotaCard> {
    let pools = usage.get("planUsage")?;
    let info = plan.and_then(|p| p.get("planInfo"));
    let period = info
        .and_then(|i| i.get("includedUsagePeriod"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let label = if period.to_ascii_lowercase().contains("week") {
        "每周"
    } else {
        "每月"
    };
    let reset_hint = json_time_ms(
        info.and_then(|i| i.get("includedUsageResetsAt"))
            .or_else(|| usage.get("billingCycleEnd")),
    )
    .and_then(|ts| format_reset_delta_ms(ts, fetched_at_ms));
    let total = if pools.get("totalPercentUsed").is_none() {
        0.0
    } else {
        json_f64(pools.get("totalPercentUsed"))?
    };
    let mut windows = vec![QuotaWindow {
        label: label.to_string(),
        scope: None,
        used_percent: total.clamp(0.0, 100.0) as f32,
        amount_hint: None,
        reset_hint: reset_hint.clone(),
    }];
    if plan
        .and_then(|p| p.get("isMerged"))
        .and_then(Value::as_bool)
        != Some(true)
    {
        if let Some(auto) = pools
            .get("autoPercentUsed")
            .map(|v| json_f64(Some(v)))
            .unwrap_or(Some(0.0))
        {
            windows.push(QuotaWindow {
                label: "Auto".to_string(),
                scope: None,
                used_percent: auto.clamp(0.0, 100.0) as f32,
                amount_hint: None,
                reset_hint: reset_hint.clone(),
            });
        }
        if let Some(other) = pools
            .get("apiPercentUsed")
            .map(|v| json_f64(Some(v)))
            .unwrap_or(Some(0.0))
        {
            windows.push(QuotaWindow {
                label: "其他模型".to_string(),
                scope: None,
                used_percent: other.clamp(0.0, 100.0) as f32,
                amount_hint: None,
                reset_hint,
            });
        }
    }
    let mut balances = Vec::new();
    if let Some(spend) = usage.get("spendLimitUsage") {
        let mut lefts = Vec::new();
        for (lim_k, rem_k) in [
            ("individualLimit", "individualRemaining"),
            ("pooledLimit", "pooledRemaining"),
        ] {
            if json_f64(spend.get(lim_k)).unwrap_or(0.0) > 0.0 {
                lefts.push(json_f64(spend.get(rem_k)).unwrap_or(0.0));
            }
        }
        if let Some(min_left) = lefts.into_iter().reduce(f64::min).filter(|v| *v > 0.0) {
            balances.push(QuotaBalance {
                label: "On-demand 剩余".to_string(),
                amount: min_left / 100.0,
                currency: "USD".to_string(),
                expires_hint: None,
            });
        }
    }
    let tier = info
        .and_then(|i| i.get("planName"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Cursor");
    Some(VendorQuotaCard {
        id: "cursor".to_string(),
        title: "Cursor".to_string(),
        subtitle: tier.to_string(),
        windows,
        balances,
        fetched_at_ms,
        error: None,
    })
}

pub fn fetch_cursor_quota() -> Option<VendorQuotaCard> {
    let token = cursor_token()?;
    let bearer = format!("Bearer {token}");
    let headers = [
        ("authorization", bearer.as_str()),
        ("content-type", "application/json"),
        ("connect-protocol-version", "1"),
    ];
    let fetched_at_ms = now_ms();
    let usage = ask_vendor_json(
        &[CURSOR_ORIGIN],
        "https://api2.cursor.sh/aiserver.v1.DashboardService/GetCurrentPeriodUsage",
        "POST",
        &headers,
        Some("{}"),
        MAX_HTTP_BYTES,
    )
    .ok()?;
    let plan = ask_vendor_json(
        &[CURSOR_ORIGIN],
        "https://api2.cursor.sh/aiserver.v1.DashboardService/GetPlanInfo",
        "POST",
        &headers,
        Some("{}"),
        MAX_HTTP_BYTES,
    )
    .ok();
    parse_cursor_usage(&usage, plan.as_ref(), fetched_at_ms)
}

#[allow(dead_code)]
fn _path_exists(p: &Path) -> bool {
    p.exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_codex_wham_usage_long_window_first_and_credits() {
        let payload = json!({
            "plan_type": "pro",
            "rate_limit": {
                "primary_window": {
                    "used_percent": 26,
                    "limit_window_seconds": 18000,
                    "reset_after_seconds": 3600
                },
                "secondary_window": {
                    "used_percent": 11,
                    "limit_window_seconds": 604800,
                    "reset_after_seconds": 86400
                }
            },
            "credits": { "has_credits": true, "balance": "12.50" }
        });
        let Some(card) = parse_codex_wham_usage(&payload, 1_700_000_000_000) else {
            panic!("expected valid codex quota card");
        };
        assert_eq!(card.id, "codex");
        assert_eq!(card.subtitle, "ChatGPT Pro 200");
        assert_eq!(card.windows[0].label, "7 天");
        assert_eq!(card.windows[1].label, "5 小时");
        assert_eq!(card.balances.len(), 1);
        assert_eq!(card.balances[0].formatted_value(), "$12.50");
    }

    #[test]
    fn parses_kimi_code_shares_and_booster_wallet() {
        let payload = json!({
            "usages": {
                "limit_5h": { "used_ratio": 0.35, "reset_time": "2026-12-28T12:00:00Z" },
                "limit_7d": { "used_ratio": 0.18, "reset_time": "2027-01-04T00:00:00Z" }
            },
            "boosterWallet": {
                "balance": { "type": "BOOSTER", "amount": 1000000000, "amountLeft": 550000000 },
                "monthlyChargeLimit": { "currency": "USD" }
            }
        });
        let Some(card) =
            parse_kimi_code_usage(&payload, 1_798_446_000_000, "kimi", "Kimi Code", "中国区")
        else {
            panic!("expected kimi card");
        };
        assert_eq!(card.windows[0].label, "每周");
        assert!((card.windows[0].used_percent - 18.0).abs() < 0.1);
        assert_eq!(card.windows[1].label, "5 小时");
        assert!((card.windows[1].used_percent - 35.0).abs() < 0.1);
        assert_eq!(card.balances[0].formatted_value(), "$5.50");
    }

    #[test]
    fn parses_kiro_credits_and_bonus() {
        let payload = json!({
            "subscriptionInfo": { "subscriptionTitle": "KIRO PRO" },
            "usageBreakdownList": [{
                "resourceType": "CREDIT",
                "currentUsageWithPrecision": 120.5,
                "usageLimitWithPrecision": 500.0,
                "bonuses": [{
                    "status": "ACTIVE",
                    "displayName": "Welcome",
                    "usageLimitWithPrecision": 100.0,
                    "currentUsageWithPrecision": 20.0
                }]
            }]
        });
        let Some(card) = parse_kiro_usage(&payload, 1_700_000_000_000) else {
            panic!("expected kiro card");
        };
        assert_eq!(card.subtitle, "KIRO PRO");
        assert!((card.windows[0].used_percent - 24.1).abs() < 0.1);
        assert_eq!(card.balances.len(), 2);
        assert!((card.balances[1].amount - 80.0).abs() < 0.1);
    }

    #[test]
    fn parses_minimax_remains() {
        let payload = json!({
            "base_resp": { "status_code": 0 },
            "model_remains": [{
                "model_name": "general",
                "current_interval_remaining_percent": 72,
                "current_weekly_remaining_percent": 90
            }]
        });
        let Some(card) = parse_minimax_remains(
            &payload,
            1_700_000_000_000,
            "minimax",
            "MiniMax Code",
            "中国区",
        ) else {
            panic!("expected minimax card");
        };
        assert_eq!(card.windows[0].label, "每周");
        assert!((card.windows[0].used_percent - 10.0).abs() < 0.1);
        assert_eq!(card.windows[1].label, "5 小时");
        assert!((card.windows[1].used_percent - 28.0).abs() < 0.1);
    }

    #[test]
    fn parses_cursor_merged_and_unmerged_usage() {
        let usage = json!({
            "planUsage": { "totalPercentUsed": 42.5, "autoPercentUsed": 20.0, "apiPercentUsed": 60.0 },
            "spendLimitUsage": { "individualLimit": 5000, "individualRemaining": 3250 }
        });
        let plan = json!({
            "isMerged": false,
            "planInfo": { "planName": "Pro", "includedUsagePeriod": "monthly" }
        });
        let Some(card) = parse_cursor_usage(&usage, Some(&plan), 1_700_000_000_000) else {
            panic!("expected cursor card");
        };
        assert_eq!(card.windows.len(), 3);
        assert_eq!(card.balances[0].formatted_value(), "$32.50");
    }

    #[test]
    fn codebuddy_domain_allowlist_enforced() {
        assert_eq!(
            codebuddy_origin("copilot.tencent.com").as_deref(),
            Some("https://copilot.tencent.com")
        );
        assert_eq!(codebuddy_origin("evil.example.com"), None);
        assert_eq!(codebuddy_origin("codebuddy.cn.evil.com"), None);
    }
}
