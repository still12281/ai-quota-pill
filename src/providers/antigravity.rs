use crate::http_client::loopback_post_json;
use crate::models::{DataSourceBadge, ProviderKind, ProviderSnapshot, QuotaWindow};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::time::SystemTime;

const QUOTA_ENDPOINT_PATH: &str =
    "/exa.language_server_pb.LanguageServerService/RetrieveUserQuotaSummary";

#[derive(Deserialize)]
struct HubFile {
    pid: Option<u32>,
    #[serde(rename = "httpsPort")]
    https_port: Option<u16>,
    #[serde(rename = "httpPort")]
    http_port: Option<u16>,
    #[serde(rename = "csrfToken")]
    csrf_token: Option<String>,
}

#[derive(Deserialize)]
struct QuotaSummaryEnvelope {
    response: Option<QuotaSummaryResponse>,
    groups: Option<Vec<QuotaGroup>>,
}

#[derive(Deserialize)]
struct QuotaSummaryResponse {
    groups: Option<Vec<QuotaGroup>>,
}

#[derive(Deserialize)]
struct QuotaGroup {
    #[serde(rename = "displayName")]
    display_name: Option<String>,
    description: Option<String>,
    buckets: Option<Vec<QuotaBucket>>,
}

#[derive(Deserialize)]
struct QuotaBucket {
    #[serde(rename = "bucketId")]
    bucket_id: Option<String>,
    window: Option<String>,
    #[serde(rename = "remainingFraction")]
    remaining_fraction: Option<f64>,
    #[serde(rename = "resetTime")]
    reset_time: Option<String>,
}

fn daemon_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").map(|p| {
        PathBuf::from(p)
            .join(".gemini")
            .join("antigravity")
            .join("daemon")
    })
}

fn short_group_name(display_name: Option<&str>, description: Option<&str>, idx: usize) -> String {
    if let Some(dn) = display_name {
        let low = dn.to_ascii_lowercase();
        if low.contains("gemini") {
            return "Gemini".to_string();
        }
        if low.contains("claude") || low.contains("anthropic") || low.contains("third") || low.contains("3p") {
            return "第三方模型".to_string();
        }
        if !dn.trim().is_empty() {
            return dn.trim().to_string();
        }
    }
    if let Some(desc) = description {
        if desc.to_ascii_lowercase().contains("claude") {
            return "Claude(AGY)".to_string();
        }
        if desc.to_ascii_lowercase().contains("gemini") {
            return "Gemini".to_string();
        }
    }
    format!("模型组 {}", idx + 1)
}

fn format_bucket_window(window: Option<&str>, bucket_id: Option<&str>) -> (&'static str, &'static str, Option<u32>, bool) {
    let w = window.unwrap_or("").to_ascii_lowercase();
    let id = bucket_id.unwrap_or("").to_ascii_lowercase();
    if w.contains("5h") || id.contains("5h") {
        ("5 小时", "5h", Some(300), true)
    } else if w.contains("week") || id.contains("weekly") || w.contains("7d") {
        ("7 天", "7d", Some(10080), false)
    } else if w.contains("day") || w.contains("24h") {
        ("24 小时", "24h", Some(1440), false)
    } else {
        ("周期", "win", None, false)
    }
}

fn parse_quota_summary(body: &str) -> Result<Vec<QuotaWindow>, String> {
    let env: QuotaSummaryEnvelope =
        serde_json::from_str(body).map_err(|e| format!("Antigravity JSON error: {e}"))?;
    let groups = env
        .response
        .and_then(|r| r.groups)
        .or(env.groups)
        .unwrap_or_default();

    let mut windows = Vec::new();
    for (idx, group) in groups.into_iter().enumerate() {
        let gname = short_group_name(
            group.display_name.as_deref(),
            group.description.as_deref(),
            idx,
        );
        let mut group_buckets = group.buckets.unwrap_or_default();
        // Sort 5h before weekly within each group for clean visual hierarchy
        group_buckets.sort_by_key(|b| {
            let (_, _, _, is_5h) =
                format_bucket_window(b.window.as_deref(), b.bucket_id.as_deref());
            if is_5h {
                0
            } else {
                1
            }
        });

        for b in group_buckets {
            let Some(rem) = b.remaining_fraction else {
                continue;
            };
            let used_percent = ((1.0 - rem).clamp(0.0, 1.0) * 100.0) as f32;
            let (win_cn, short_lbl, win_mins, _) =
                format_bucket_window(b.window.as_deref(), b.bucket_id.as_deref());
            let resets_at_unix = b
                .reset_time
                .as_deref()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.timestamp());

            let label = format!("{} · {}", gname, win_cn);
            let id = b
                .bucket_id
                .unwrap_or_else(|| format!("agy-{}-{}", idx, short_lbl));

            windows.push(QuotaWindow {
                id,
                label,
                short_label: short_lbl.to_string(),
                used_percent,
                resets_at_unix,
                window_minutes: win_mins,
                group: Some(gname.clone()),
            });
        }
    }

    if windows.is_empty() {
        return Err("Antigravity returned empty quota buckets".to_string());
    }
    Ok(windows)
}

/// Plan B: prioritize primary Gemini 5h window on the collapsed pill.
fn pick_pill_percent(windows: &[QuotaWindow]) -> Option<f32> {
    windows
        .iter()
        .find(|w| w.id.eq_ignore_ascii_case("gemini-5h"))
        .or_else(|| windows.iter().find(|w| w.short_label == "5h"))
        .or_else(|| windows.first())
        .map(|w| w.used_percent)
}

pub fn fetch_antigravity(
    live_pids: &HashSet<u32>,
    running: bool,
    enabled: bool,
) -> ProviderSnapshot {
    let mut snap = ProviderSnapshot::idle(ProviderKind::Antigravity, enabled);
    snap.running = running;
    if !running || !enabled {
        return snap;
    }

    let Some(dir) = daemon_dir() else {
        snap.status_note = Some("未找到用户目录".to_string());
        return snap;
    };
    if !dir.exists() {
        snap.status_note = Some("未找到 daemon 目录".to_string());
        return snap;
    }

    let mut candidates: Vec<(bool, SystemTime, HubFile)> = Vec::new();
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let fname = entry.file_name().to_string_lossy().to_string();
            if !fname.starts_with("hub_") || !fname.ends_with(".json") {
                continue;
            }
            let mtime = entry
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            if let Ok(text) = fs::read_to_string(&path) {
                if let Ok(hub) = serde_json::from_str::<HubFile>(&text) {
                    let pid_alive = hub.pid.map(|p| live_pids.contains(&p)).unwrap_or(false);
                    candidates.push((pid_alive, mtime, hub));
                }
            }
        }
    }

    // Alive PIDs first, then newest mtime first
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));

    for (_, _, hub) in candidates.into_iter().take(5) {
        let csrf = hub.csrf_token.unwrap_or_default();
        let headers = [
            ("Content-Type", "application/json"),
            ("Connect-Protocol-Version", "1"),
            ("X-Codeium-Csrf-Token", csrf.as_str()),
        ];

        // Strictly loopback-only (127.0.0.1), no proxy, no external host ever
        let mut endpoints: Vec<(bool, u16)> = Vec::new();
        if let Some(p) = hub.https_port.filter(|&p| p > 0) {
            endpoints.push((true, p));
        }
        if let Some(p) = hub.http_port.filter(|&p| p > 0) {
            endpoints.push((false, p));
        }

        for (use_https, port) in endpoints {
            if let Ok(resp) = loopback_post_json(
                use_https,
                port,
                QUOTA_ENDPOINT_PATH,
                &headers,
                b"{}",
                2500,
            ) {
                if resp.status_code == 200 {
                    if let Ok(windows) = parse_quota_summary(&resp.body) {
                        snap.pill_percent = pick_pill_percent(&windows);
                        snap.windows = windows;
                        snap.source = DataSourceBadge::LocalLoopback;
                        snap.updated_at_unix = Some(Utc::now().timestamp());
                        snap.status_note = Some(format!("127.0.0.1:{}", port));
                        return snap;
                    }
                }
            }
        }
    }

    snap.source = DataSourceBadge::Unavailable;
    snap.status_note = Some("本机回环未响应 (无可用 hub)".to_string());
    snap
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_antigravity_summary_and_plan_b() {
        let sample = r#"{
            "response": {
                "groups": [
                    {
                        "displayName": "Gemini Models",
                        "buckets": [
                            {
                                "bucketId": "gemini-weekly",
                                "window": "weekly",
                                "remainingFraction": 0.29,
                                "resetTime": "2026-12-03T07:08:23Z"
                            },
                            {
                                "bucketId": "gemini-5h",
                                "window": "5h",
                                "remainingFraction": 0.92,
                                "resetTime": "2026-12-01T07:03:21Z"
                            }
                        ]
                    },
                    {
                        "displayName": "Third Party",
                        "description": "Models within this group: Claude Opus 5.5",
                        "buckets": [
                            { "bucketId": "3p-5h", "window": "5h", "remainingFraction": 1.0 }
                        ]
                    }
                ]
            }
        }"#;
        let windows = parse_quota_summary(sample).unwrap();
        assert_eq!(windows.len(), 3);
        assert_eq!(windows[0].id, "gemini-5h");
        let pct = pick_pill_percent(&windows).unwrap();
        assert!((pct - 8.0).abs() < 0.01);
    }
}
