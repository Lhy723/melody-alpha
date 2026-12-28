//! 读取 OpenCode 保存的各提供商 API Key（`~/.local/share/opencode/auth.json`），
//! 在内存中向 Kettu `opencode/provider-usage.ts` 列出的全部 13 个公开只读余额/配额端点查询。

use std::path::PathBuf;

use serde_json::Value;

use super::stored::{parse_kimi_code_usage, parse_minimax_remains};
use super::{
    ask_vendor_json, env_trimmed, format_reset_delta_ms, home_dir, json_f64, json_time_ms, now_ms,
    QuotaBalance, QuotaWindow, VendorQuotaCard, MAX_HTTP_BYTES,
};

fn opencode_auth_path() -> Option<PathBuf> {
    let data_home = env_trimmed("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|h| h.join(".local/share")))?;
    let path = data_home.join("opencode/auth.json");
    path.is_file().then_some(path)
}

fn extract_key(entry: &Value) -> Option<String> {
    if let Some(s) = entry.as_str() {
        let trimmed = s.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_string());
    }
    entry
        .get("key")
        .or_else(|| entry.get("apiKey"))
        .or_else(|| entry.get("access"))
        .or_else(|| entry.get("token"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn fetch_deepseek(key: &str, fetched_at_ms: i64) -> Option<VendorQuotaCard> {
    let bearer = format!("Bearer {key}");
    let body = ask_vendor_json(
        &["https://api.deepseek.com"],
        "https://api.deepseek.com/user/balance",
        "GET",
        &[("authorization", &bearer)],
        None,
        MAX_HTTP_BYTES,
    )
    .ok()?;
    let infos = body.get("balance_infos")?.as_array()?;
    let mut balances = Vec::new();
    for info in infos {
        let Some(amount) = json_f64(info.get("total_balance")) else {
            continue;
        };
        let Some(currency) = info.get("currency").and_then(Value::as_str) else {
            continue;
        };
        balances.push(QuotaBalance {
            label: "余额".to_string(),
            amount,
            currency: currency.to_string(),
            expires_hint: None,
        });
    }
    if balances.is_empty() {
        return None;
    }
    Some(VendorQuotaCard {
        id: "opencode:deepseek".to_string(),
        title: "DeepSeek".to_string(),
        subtitle: "OpenCode 提供商".to_string(),
        windows: Vec::new(),
        balances,
        fetched_at_ms,
        error: None,
    })
}

fn fetch_moonshot(
    id: &str,
    title: &str,
    origin: &str,
    currency: &str,
    key: &str,
    fetched_at_ms: i64,
) -> Option<VendorQuotaCard> {
    let bearer = format!("Bearer {key}");
    let url = format!("{origin}/v1/users/me/balance");
    let body = ask_vendor_json(
        &[origin],
        &url,
        "GET",
        &[("authorization", &bearer)],
        None,
        MAX_HTTP_BYTES,
    )
    .ok()?;
    if json_f64(body.get("code")).is_some_and(|c| c as i64 != 0) {
        return None;
    }
    let amount = json_f64(body.get("data").and_then(|d| d.get("available_balance")))?;
    Some(VendorQuotaCard {
        id: id.to_string(),
        title: title.to_string(),
        subtitle: "OpenCode 提供商".to_string(),
        windows: Vec::new(),
        balances: vec![QuotaBalance {
            label: "余额".to_string(),
            amount,
            currency: currency.to_string(),
            expires_hint: None,
        }],
        fetched_at_ms,
        error: None,
    })
}

fn fetch_openrouter(key: &str, fetched_at_ms: i64) -> Option<VendorQuotaCard> {
    let bearer = format!("Bearer {key}");
    let body = ask_vendor_json(
        &["https://openrouter.ai"],
        "https://openrouter.ai/api/v1/credits",
        "GET",
        &[("authorization", &bearer)],
        None,
        MAX_HTTP_BYTES,
    )
    .ok()?;
    let data = body.get("data")?;
    let total = json_f64(data.get("total_credits"))?;
    let used = json_f64(data.get("total_usage"))?;
    Some(VendorQuotaCard {
        id: "opencode:openrouter".to_string(),
        title: "OpenRouter".to_string(),
        subtitle: "OpenCode 提供商".to_string(),
        windows: Vec::new(),
        balances: vec![QuotaBalance {
            label: "余额".to_string(),
            amount: total - used,
            currency: "USD".to_string(),
            expires_hint: None,
        }],
        fetched_at_ms,
        error: None,
    })
}

fn fetch_glm(
    id: &str,
    title: &str,
    origin: &str,
    key: &str,
    fetched_at_ms: i64,
) -> Option<VendorQuotaCard> {
    // 对齐 Kettu：Z.ai / GLM 的 authorization 直接传 key，不加 Bearer 前缀。
    let url = format!("{origin}/api/monitor/usage/quota/limit");
    let body = ask_vendor_json(
        &[origin],
        &url,
        "GET",
        &[("authorization", key)],
        None,
        MAX_HTTP_BYTES,
    )
    .ok()?;
    if body.get("success").and_then(Value::as_bool) == Some(false) {
        return None;
    }
    if json_f64(body.get("code")).is_some_and(|c| c as i64 != 200) {
        return None;
    }
    let items = body.get("data")?.get("limits")?.as_array()?;
    let mut windows = Vec::new();
    for row in items {
        let Some(pct) = json_f64(row.get("percentage")) else {
            continue;
        };
        let kind = row.get("type").and_then(Value::as_str).unwrap_or("");
        let unit = json_f64(row.get("unit")).map(|v| v as i64);
        let label = match (kind, unit) {
            ("TIME_LIMIT", _) => "工具调用",
            ("TOKENS_LIMIT", Some(3)) => "5 小时",
            ("TOKENS_LIMIT", Some(6)) => "每周",
            ("TOKENS_LIMIT", _) => "Tokens",
            _ => "用量",
        };
        let reset_hint = json_time_ms(row.get("nextResetTime"))
            .and_then(|ts| format_reset_delta_ms(ts, fetched_at_ms));
        windows.push(QuotaWindow {
            label: label.to_string(),
            scope: None,
            used_percent: pct.clamp(0.0, 100.0) as f32,
            amount_hint: None,
            reset_hint,
        });
    }
    if windows.is_empty() {
        return None;
    }
    Some(VendorQuotaCard {
        id: id.to_string(),
        title: title.to_string(),
        subtitle: "OpenCode 提供商".to_string(),
        windows,
        balances: Vec::new(),
        fetched_at_ms,
        error: None,
    })
}

fn fetch_opencode_go(key: &str, fetched_at_ms: i64) -> Option<VendorQuotaCard> {
    let bearer = format!("Bearer {key}");
    let body = ask_vendor_json(
        &["https://opencode.ai"],
        "https://opencode.ai/zen/go/v1/usage",
        "GET",
        &[("authorization", &bearer), ("user-agent", "opencode/2.5.1")],
        None,
        MAX_HTTP_BYTES,
    )
    .ok()?;
    let usage = body.get("usage").unwrap_or(&body);
    let mut windows = Vec::new();
    for (k, alt, label) in [
        ("monthly", "monthlyUsage", "每月"),
        ("weekly", "weeklyUsage", "每周"),
        ("rolling", "rollingUsage", "滚动"),
    ] {
        let Some(meter) = usage.get(k).or_else(|| usage.get(alt)) else {
            continue;
        };
        let Some(pct) = json_f64(meter.get("percent")) else {
            continue;
        };
        let reset_hint = json_time_ms(meter.get("resetsAt"))
            .and_then(|ts| format_reset_delta_ms(ts, fetched_at_ms));
        windows.push(QuotaWindow {
            label: label.to_string(),
            scope: None,
            used_percent: pct.clamp(0.0, 100.0) as f32,
            amount_hint: None,
            reset_hint,
        });
    }
    if windows.is_empty() {
        return None;
    }
    Some(VendorQuotaCard {
        id: "opencode:opencode-go".to_string(),
        title: "OpenCode Go".to_string(),
        subtitle: "OpenCode 提供商".to_string(),
        windows,
        balances: Vec::new(),
        fetched_at_ms,
        error: None,
    })
}

fn fetch_one(provider_id: String, key: String, fetched_at_ms: i64) -> Option<VendorQuotaCard> {
    match provider_id.as_str() {
        "opencode-go" => fetch_opencode_go(&key, fetched_at_ms),
        "deepseek" => fetch_deepseek(&key, fetched_at_ms),
        "moonshotai" => fetch_moonshot(
            "opencode:moonshotai",
            "Moonshot",
            "https://api.moonshot.ai",
            "USD",
            &key,
            fetched_at_ms,
        ),
        "moonshotai-cn" => fetch_moonshot(
            "opencode:moonshotai-cn",
            "Moonshot (中国)",
            "https://api.moonshot.cn",
            "CNY",
            &key,
            fetched_at_ms,
        ),
        "openrouter" => fetch_openrouter(&key, fetched_at_ms),
        "zai" | "zai-coding-plan" => fetch_glm(
            &format!("opencode:{provider_id}"),
            "Z.ai",
            "https://api.z.ai",
            &key,
            fetched_at_ms,
        ),
        "zhipuai" | "zhipuai-coding-plan" => fetch_glm(
            &format!("opencode:{provider_id}"),
            "智谱 GLM",
            "https://open.bigmodel.cn",
            &key,
            fetched_at_ms,
        ),
        "kimi-code-plan-global" => {
            let bearer = format!("Bearer {key}");
            let body = ask_vendor_json(
                &["https://api.kimi.ai"],
                "https://api.kimi.ai/coding/v1/usages",
                "GET",
                &[("authorization", &bearer)],
                None,
                MAX_HTTP_BYTES,
            )
            .ok()?;
            parse_kimi_code_usage(
                &body,
                fetched_at_ms,
                "opencode:kimi-code-plan-global",
                "Kimi Code Plan",
                "Global · OpenCode",
            )
        }
        "kimi-code-plan-cn" => {
            let bearer = format!("Bearer {key}");
            let body = ask_vendor_json(
                &["https://api.kimi.com"],
                "https://api.kimi.com/coding/v1/usages",
                "GET",
                &[("authorization", &bearer)],
                None,
                MAX_HTTP_BYTES,
            )
            .ok()?;
            parse_kimi_code_usage(
                &body,
                fetched_at_ms,
                "opencode:kimi-code-plan-cn",
                "Kimi Code Plan",
                "中国区 · OpenCode",
            )
        }
        "minimax-coding-plan" => {
            let bearer = format!("Bearer {key}");
            let body = ask_vendor_json(
                &["https://api.minimax.io"],
                "https://api.minimax.io/v1/token_plan/remains",
                "GET",
                &[("authorization", &bearer)],
                None,
                MAX_HTTP_BYTES,
            )
            .ok()?;
            parse_minimax_remains(
                &body,
                fetched_at_ms,
                "opencode:minimax-coding-plan",
                "MiniMax Coding",
                "Global · OpenCode",
            )
        }
        "minimax-cn-coding-plan" => {
            let bearer = format!("Bearer {key}");
            let body = ask_vendor_json(
                &["https://api.minimaxi.com"],
                "https://api.minimaxi.com/v1/token_plan/remains",
                "GET",
                &[("authorization", &bearer)],
                None,
                MAX_HTTP_BYTES,
            )
            .ok()?;
            parse_minimax_remains(
                &body,
                fetched_at_ms,
                "opencode:minimax-cn-coding-plan",
                "MiniMax Coding",
                "中国区 · OpenCode",
            )
        }
        _ => None,
    }
}

/// 并行读取 `~/.local/share/opencode/auth.json` 中所有受支持提供商的余额/配额。
pub fn fetch_opencode_provider_quotas() -> Vec<VendorQuotaCard> {
    let Some(path) = opencode_auth_path() else {
        return Vec::new();
    };
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    let supported = [
        "opencode-go",
        "deepseek",
        "moonshotai",
        "moonshotai-cn",
        "openrouter",
        "zai",
        "zai-coding-plan",
        "zhipuai",
        "zhipuai-coding-plan",
        "kimi-code-plan-global",
        "kimi-code-plan-cn",
        "minimax-coding-plan",
        "minimax-cn-coding-plan",
    ];
    let fetched_at_ms = now_ms();
    let mut handles = Vec::new();
    for provider_id in supported {
        let Some(key) = map.get(provider_id).and_then(extract_key) else {
            continue;
        };
        let pid = provider_id.to_string();
        handles.push(std::thread::spawn(move || {
            fetch_one(pid, key, fetched_at_ms)
        }));
    }
    let mut out = Vec::new();
    for h in handles {
        if let Ok(Some(card)) = h.join() {
            out.push(card);
        }
    }
    out
}
