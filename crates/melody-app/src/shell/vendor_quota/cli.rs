//! 基于本机 CLI 子进程 / stdio JSON-RPC 的云厂商配额读取器，
//! 严格对齐 Kettu `antigravity-usage.ts`、`vendor-usage/copilot.ts`、`vendor-usage/grok.ts`。

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::{
    find_binary, format_amount, format_reset_delta_ms, json_f64, json_time_ms, now_ms,
    parse_iso_datetime_ms, QuotaWindow, VendorQuotaCard,
};

const AGY_TIMEOUT: Duration = Duration::from_secs(20);
const COPILOT_TIMEOUT: Duration = Duration::from_secs(20);
const GROK_TIMEOUT: Duration = Duration::from_secs(12);

// ─────────────────────────────────────────────────────────────────────────────
// 1. Antigravity (`antigravity-usage.ts`)
// ─────────────────────────────────────────────────────────────────────────────

pub fn parse_antigravity_usage(val: &Value, fetched_at_ms: i64) -> Option<VendorQuotaCard> {
    let groups = val.get("command")?.get("data")?.get("groups")?.as_array()?;
    let mut windows = Vec::new();
    for group in groups {
        let group_name = group
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("Antigravity");
        let Some(buckets) = group.get("buckets").and_then(Value::as_array) else {
            continue;
        };
        let mut group_pairs = Vec::new();
        for bucket in buckets {
            let remaining = json_f64(bucket.get("remaining_fraction"))?;
            let used = ((1.0 - remaining) * 100.0).clamp(0.0, 100.0) as f32;
            let raw_win = bucket.get("window").and_then(Value::as_str).unwrap_or("");
            let (rank, label) = match raw_win {
                "weekly" | "week" | "7d" => (7 * 24, "每周".to_string()),
                "daily" | "day" | "1d" => (24, "每日".to_string()),
                "5h" => (5, "5 小时".to_string()),
                other if !other.is_empty() => (1, other.to_string()),
                _ => (0, "限额".to_string()),
            };
            let reset_hint = bucket
                .get("reset_time")
                .and_then(Value::as_str)
                .and_then(parse_iso_datetime_ms)
                .and_then(|ts| format_reset_delta_ms(ts, fetched_at_ms));
            group_pairs.push((
                rank,
                QuotaWindow {
                    label,
                    scope: Some(group_name.to_string()),
                    used_percent: used,
                    amount_hint: None,
                    reset_hint,
                },
            ));
        }
        group_pairs.sort_by_key(|a| std::cmp::Reverse(a.0));
        windows.extend(group_pairs.into_iter().map(|(_, w)| w));
    }
    if windows.is_empty() {
        return None;
    }
    let subtitle = windows
        .iter()
        .find(|w| w.used_percent > 0.5)
        .or_else(|| windows.first())
        .and_then(|w| w.scope.clone())
        .unwrap_or_else(|| "Google AI".to_string());
    Some(VendorQuotaCard {
        id: "antigravity".to_string(),
        title: "Antigravity".to_string(),
        subtitle,
        windows,
        balances: Vec::new(),
        fetched_at_ms,
        error: None,
    })
}

fn run_with_timeout(
    program: &std::path::Path,
    args: &[&str],
    envs: &[(&str, &str)],
    timeout: Duration,
) -> Option<(bool, String, String)> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().ok()?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(80));
            }
            Err(_) => return None,
        }
    }
    let out = child.wait_with_output().ok()?;
    Some((
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    ))
}

pub fn fetch_antigravity_quota() -> Option<VendorQuotaCard> {
    let agy = find_binary(
        "agy",
        &[".local/bin/agy", ".cargo/bin/agy", ".nvm/current/bin/agy"],
    )?;
    // 对齐 Kettu `antigravity-usage.ts`：静默禁用自动更新器。
    let env_disable = [("AGY_CLI_DISABLE_AUTO_UPDATE", "true")];
    let fetched_at_ms = now_ms();
    if let Some((ok, stdout, stderr)) =
        run_with_timeout(&agy, &["usage", "--json"], &env_disable, AGY_TIMEOUT)
    {
        if ok {
            if let Ok(json) = serde_json::from_str::<Value>(&stdout) {
                if let Some(card) = parse_antigravity_usage(&json, fetched_at_ms) {
                    return Some(card);
                }
            }
        } else {
            let combined = format!("{stdout}\n{stderr}").to_ascii_lowercase();
            let unsupported = combined.contains("unknown subcommand")
                || combined.contains("unknown command")
                || combined.contains("unexpected argument")
                || combined.contains("unrecognized");
            if unsupported {
                // 旧版 agy (< 1.5.22) 回退 `-p /usage --output-format json`。
                if let Some((fb_ok, fb_out, _)) = run_with_timeout(
                    &agy,
                    &["-p", "/usage", "--output-format", "json"],
                    &env_disable,
                    AGY_TIMEOUT,
                ) {
                    if fb_ok {
                        if let Ok(json) = serde_json::from_str::<Value>(&fb_out) {
                            return parse_antigravity_usage(&json, fetched_at_ms);
                        }
                    }
                }
            }
        }
    }
    None
}

// ─────────────────────────────────────────────────────────────────────────────
// 2. GitHub Copilot (`vendor-usage/copilot.ts` + `stdio-rpc.ts`)
// ─────────────────────────────────────────────────────────────────────────────

pub fn parse_copilot_quota(
    val: &Value,
    plan: Option<&str>,
    fetched_at_ms: i64,
) -> Option<VendorQuotaCard> {
    let quota = val
        .get("quotaSnapshots")
        .or_else(|| val.get("quota_snapshots"))
        .or_else(|| val.get("quota"))
        .unwrap_or(val);
    let premium = quota
        .get("premium_interactions")
        .or_else(|| quota.get("premiumRequests"));
    let credits = quota.get("ai_credits").or_else(|| quota.get("aiCredits"));

    let is_unlimited = |snap: &Value| -> bool {
        snap.get("isUnlimitedEntitlement")
            .or_else(|| snap.get("unlimited"))
            .and_then(Value::as_bool)
            == Some(true)
            || json_f64(
                snap.get("entitlementRequests")
                    .or_else(|| snap.get("entitlement")),
            )
            .is_some_and(|n| n < 0.0)
    };

    let (selected, unit) = match (premium, credits) {
        (Some(p), Some(c)) if is_unlimited(p) => (c, "credits"),
        (Some(p), _) => (p, "requests"),
        (None, Some(c)) => (c, "credits"),
        (None, None) => return None,
    };
    if is_unlimited(selected) {
        return None;
    }

    let resets_ms = json_time_ms(
        selected
            .get("resetDate")
            .or_else(|| selected.get("reset_date"))
            .or_else(|| selected.get("quota_reset_at"))
            .or_else(|| val.get("quota_reset_date_utc"))
            .or_else(|| val.get("quota_reset_date"))
            .or_else(|| val.get("resetDate")),
    );
    let reset_hint = resets_ms.and_then(|ts| format_reset_delta_ms(ts, fetched_at_ms));
    let total = json_f64(
        selected
            .get("entitlementRequests")
            .or_else(|| selected.get("entitlement"))
            .or_else(|| selected.get("total"))
            .or_else(|| selected.get("limit")),
    );
    let rem_pct = json_f64(
        selected
            .get("remainingPercentage")
            .or_else(|| selected.get("percent_remaining")),
    );
    let used = json_f64(
        selected
            .get("usedRequests")
            .or_else(|| selected.get("used"))
            .or_else(|| selected.get("consumed")),
    )
    .or_else(|| {
        let t = total?;
        if let Some(r) = json_f64(
            selected
                .get("quota_remaining")
                .or_else(|| selected.get("remaining")),
        ) {
            Some((t - r).max(0.0))
        } else {
            rem_pct.map(|rp| (t * (1.0 - rp / 100.0)).round().clamp(0.0, t))
        }
    });

    let win = if let (Some(u), Some(t)) = (used, total) {
        if t <= 0.0 {
            return None;
        }
        QuotaWindow {
            label: "每月".to_string(),
            scope: None,
            used_percent: ((u / t) * 100.0).clamp(0.0, 100.0) as f32,
            amount_hint: Some(format_amount(u, t, unit)),
            reset_hint,
        }
    } else {
        let rp = rem_pct?;
        QuotaWindow {
            label: "每月".to_string(),
            scope: None,
            used_percent: (100.0 - rp).clamp(0.0, 100.0) as f32,
            amount_hint: None,
            reset_hint,
        }
    };

    Some(VendorQuotaCard {
        id: "copilot".to_string(),
        title: "GitHub Copilot".to_string(),
        subtitle: plan.unwrap_or("Copilot").to_string(),
        windows: vec![win],
        balances: Vec::new(),
        fetched_at_ms,
        error: None,
    })
}

fn copilot_format_plan(auth: &Value) -> Option<String> {
    let user = auth.get("authInfo")?.get("copilotUser")?;
    let raw_plan = user
        .get("copilot_plan")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let raw_sku = user
        .get("access_type_sku")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    if raw_plan.is_empty() && raw_sku.is_empty() {
        return None;
    }
    let name = if raw_plan == "free"
        || raw_plan == "free_limited"
        || raw_sku.contains("copilot_free")
    {
        "Copilot Free"
    } else if raw_plan == "pro_plus"
        || raw_plan == "individual_pro_plus"
        || raw_sku.contains("pro_plus")
    {
        "Copilot Pro+"
    } else if raw_plan == "individual" || raw_plan == "pro" || raw_sku.contains("individual_pro") {
        "Copilot Pro"
    } else if raw_plan == "business" || raw_sku.contains("business") {
        "Copilot Business"
    } else if raw_plan == "enterprise" || raw_sku.contains("enterprise") {
        "Copilot Enterprise"
    } else {
        return Some(format!("Copilot {raw_plan}"));
    };
    Some(name.to_string())
}

fn stdio_rpc_send(stdin: &mut impl Write, id: u64, method: &str, params: &Value) -> Option<()> {
    let body = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    })
    .to_string();
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    stdin.write_all(header.as_bytes()).ok()?;
    stdin.write_all(body.as_bytes()).ok()?;
    stdin.flush().ok()
}

fn stdio_rpc_read(reader: &mut BufReader<impl Read>, want_id: u64) -> Option<Value> {
    loop {
        let mut content_len: Option<usize> = None;
        loop {
            let mut line = String::new();
            let n = reader.read_line(&mut line).ok()?;
            if n == 0 {
                return None;
            }
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if trimmed.is_empty() {
                break;
            }
            if let Some(rest) = trimmed.to_ascii_lowercase().strip_prefix("content-length:") {
                content_len = rest.trim().parse::<usize>().ok();
            }
        }
        let len = content_len?;
        if len > 2 * 1024 * 1024 {
            return None;
        }
        let mut buf = vec![0u8; len];
        reader.read_exact(&mut buf).ok()?;
        let msg: Value = serde_json::from_slice(&buf).ok()?;
        if msg.get("id").and_then(Value::as_u64) == Some(want_id) {
            return Some(msg);
        }
    }
}

pub fn fetch_copilot_quota() -> Option<VendorQuotaCard> {
    let bin = find_binary("copilot", &[".local/bin/copilot"])?;
    let mut child = Command::new(bin)
        .args(["--headless", "--no-auto-update", "--stdio"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    let stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let connect_params = json!({
            "clientInfo": { "editorName": "Melody Alpha" },
            "supportedTaskKinds": ["agent"]
        });
        let _ = stdio_rpc_send(&mut stdin, 1, "connect", &connect_params);
        let c1 = stdio_rpc_read(&mut reader, 1);
        if c1.as_ref().and_then(|m| m.get("error")).is_some() {
            let _ = stdio_rpc_send(&mut stdin, 2, "connect", &json!({}));
            let _ = stdio_rpc_read(&mut reader, 2);
        }
        let _ = stdio_rpc_send(&mut stdin, 3, "account.getCurrentAuth", &json!({}));
        let auth = stdio_rpc_read(&mut reader, 3);
        let _ = stdio_rpc_send(&mut stdin, 4, "account.getQuota", &json!({}));
        let quota = stdio_rpc_read(&mut reader, 4);
        let _ = tx.send((auth, quota));
    });
    let res = rx.recv_timeout(COPILOT_TIMEOUT).ok();
    let _ = child.kill();
    let _ = child.wait();
    let (auth_msg, quota_msg) = res?;
    let auth_res = auth_msg.as_ref().and_then(|m| m.get("result"));
    let plan = auth_res.and_then(copilot_format_plan);
    let fetched_at_ms = now_ms();
    if let Some(q_res) = quota_msg.as_ref().and_then(|m| m.get("result")) {
        if let Some(card) = parse_copilot_quota(q_res, plan.as_deref(), fetched_at_ms) {
            return Some(card);
        }
    }
    let user = auth_res?.get("authInfo")?.get("copilotUser")?;
    parse_copilot_quota(user, plan.as_deref(), fetched_at_ms)
}

// ─────────────────────────────────────────────────────────────────────────────
// 3. Grok (`vendor-usage/grok.ts`)
// ─────────────────────────────────────────────────────────────────────────────

pub fn parse_grok_usage_json(val: &Value, fetched_at_ms: i64) -> Option<VendorQuotaCard> {
    let root = val.as_object()?;
    if root.get("managedByTeam").and_then(Value::as_bool) == Some(true)
        || root.get("managed_by_team").and_then(Value::as_bool) == Some(true)
    {
        return None;
    }
    // 兼容 x.ai/billing 风格 `{ config: { currentPeriod, creditUsagePercent } }`。
    if let Some(config) = root.get("config").and_then(Value::as_object) {
        if let Some(period) = config.get("currentPeriod") {
            let kind = period
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let label = if kind.contains("month") {
                "每月"
            } else if kind.contains("day") && !kind.contains("7") {
                "每日"
            } else if kind.contains("5") && kind.contains("hour") {
                "5 小时"
            } else {
                "每周"
            };
            let used = if config.contains_key("creditUsagePercent") {
                json_f64(config.get("creditUsagePercent"))?
            } else {
                0.0
            };
            let reset_hint =
                json_time_ms(period.get("end").or_else(|| config.get("billingPeriodEnd")))
                    .and_then(|ts| format_reset_delta_ms(ts, fetched_at_ms));
            let tier = root
                .get("subscription_tier")
                .and_then(Value::as_str)
                .unwrap_or("Grok");
            return Some(VendorQuotaCard {
                id: "grok".to_string(),
                title: "Grok".to_string(),
                subtitle: tier.to_string(),
                windows: vec![QuotaWindow {
                    label: label.to_string(),
                    scope: None,
                    used_percent: used.clamp(0.0, 100.0) as f32,
                    amount_hint: None,
                    reset_hint,
                }],
                balances: Vec::new(),
                fetched_at_ms,
                error: None,
            });
        }
    }

    let nested = root
        .get("planUsage")
        .or_else(|| root.get("plan_usage"))
        .or_else(|| root.get("usage"))
        .or_else(|| root.get("data"))
        .unwrap_or(val);
    let mut windows = Vec::new();
    let list = nested
        .get("limits")
        .or_else(|| nested.get("windows"))
        .or_else(|| root.get("limits"))
        .or_else(|| root.get("windows"))
        .and_then(Value::as_array);
    if let Some(items) = list {
        for item in items {
            let used = json_f64(
                item.get("usedPercent")
                    .or_else(|| item.get("used_percent"))
                    .or_else(|| item.get("percentUsed"))
                    .or_else(|| item.get("used")),
            )
            .or_else(|| {
                json_f64(
                    item.get("remainingPercent")
                        .or_else(|| item.get("remaining_percent")),
                )
                .map(|r| 100.0 - r)
            });
            let Some(u) = used else { continue };
            let kind = item
                .get("window")
                .or_else(|| item.get("period"))
                .or_else(|| item.get("label"))
                .and_then(Value::as_str)
                .unwrap_or("monthly")
                .to_ascii_lowercase();
            let label = if kind.contains("month") {
                "每月"
            } else if kind.contains("week") || kind.contains("7") {
                "每周"
            } else if kind.contains("day") {
                "每日"
            } else if kind.contains("5") && kind.contains("hour") {
                "5 小时"
            } else {
                "限额"
            };
            let reset_hint = json_time_ms(
                item.get("resetsAt")
                    .or_else(|| item.get("resets_at"))
                    .or_else(|| item.get("nextReset")),
            )
            .and_then(|ts| format_reset_delta_ms(ts, fetched_at_ms));
            windows.push(QuotaWindow {
                label: label.to_string(),
                scope: None,
                used_percent: u.clamp(0.0, 100.0) as f32,
                amount_hint: None,
                reset_hint,
            });
        }
    }
    if windows.is_empty() {
        return None;
    }
    let tier = root
        .get("plan")
        .or_else(|| root.get("subscriptionTier"))
        .or_else(|| root.get("tier"))
        .and_then(Value::as_str)
        .unwrap_or("Grok");
    Some(VendorQuotaCard {
        id: "grok".to_string(),
        title: "Grok".to_string(),
        subtitle: tier.to_string(),
        windows,
        balances: Vec::new(),
        fetched_at_ms,
        error: None,
    })
}

pub fn fetch_grok_quota() -> Option<VendorQuotaCard> {
    let bin = find_binary("grok", &[".local/bin/grok", ".grok/bin/grok"])?;
    let (ok, stdout, _) = run_with_timeout(&bin, &["usage", "--json"], &[], GROK_TIMEOUT)?;
    if !ok {
        return None;
    }
    let trimmed = stdout.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let json: Value = serde_json::from_str(trimmed).ok()?;
    parse_grok_usage_json(&json, now_ms())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_antigravity_usage_remaining_fraction_to_used_percent() {
        let payload = json!({
            "status": "SUCCESS",
            "command": {
                "name": "usage",
                "data": {
                    "groups": [{
                        "name": "Gemini Models",
                        "buckets": [
                            { "window": "5h", "remaining_fraction": 0.52, "reset_time": "2026-12-28T10:05:42Z" },
                            { "window": "weekly", "remaining_fraction": 0.88, "reset_time": "2027-01-04T03:50:51Z" }
                        ]
                    }]
                }
            }
        });
        let Some(now) = parse_iso_datetime_ms("2026-12-28T09:16:00Z") else {
            panic!("expected valid rfc3339 timestamp");
        };
        let Some(card) = parse_antigravity_usage(&payload, now) else {
            panic!("expected valid antigravity quota card");
        };
        assert_eq!(card.id, "antigravity");
        assert_eq!(card.subtitle, "Gemini Models");
        assert_eq!(card.windows[0].label, "每周");
        assert!((card.windows[0].used_percent - 12.0).abs() < 0.1);
        assert_eq!(card.windows[1].label, "5 小时");
        assert!((card.windows[1].used_percent - 48.0).abs() < 0.1);
        assert_eq!(card.windows[1].reset_hint.as_deref(), Some("49 分钟后"));
    }

    #[test]
    fn parses_copilot_premium_requests_quota() {
        let payload = json!({
            "quotaSnapshots": {
                "premiumRequests": {
                    "entitlementRequests": 300,
                    "usedRequests": 45,
                    "resetDate": "2027-01-01T00:00:00Z"
                }
            }
        });
        let Some(card) = parse_copilot_quota(&payload, Some("Copilot Pro"), 1_798_446_000_000)
        else {
            panic!("expected copilot card");
        };
        assert_eq!(card.subtitle, "Copilot Pro");
        assert!((card.windows[0].used_percent - 15.0).abs() < 0.1);
        assert_eq!(
            card.windows[0].amount_hint.as_deref(),
            Some("45 / 300 requests")
        );
    }
}
