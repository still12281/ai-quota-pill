use crate::http_client::https_get_with_system_proxy;
use crate::models::{DataSourceBadge, ProviderKind, ProviderSnapshot, QuotaWindow};
use chrono::Utc;
use serde::Deserialize;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

#[derive(Debug, Default)]
pub struct CodexState {
    backoff_until: Option<Instant>,
    backoff_level: u32,
}

#[derive(Deserialize)]
struct AuthFile {
    tokens: Option<AuthTokens>,
}

#[derive(Deserialize)]
struct AuthTokens {
    access_token: Option<String>,
    account_id: Option<String>,
}

#[derive(Deserialize)]
struct WhamUsageResponse {
    plan_type: Option<String>,
    rate_limit: Option<WhamRateLimit>,
}

#[derive(Deserialize)]
struct WhamRateLimit {
    primary_window: Option<WhamWindow>,
    secondary_window: Option<WhamWindow>,
}

#[derive(Deserialize)]
struct WhamWindow {
    used_percent: Option<f64>,
    limit_window_seconds: Option<u64>,
    reset_at: Option<i64>,
}

#[derive(Deserialize)]
struct SessionEventLine {
    #[serde(rename = "type")]
    event_type: Option<String>,
    payload: Option<SessionPayload>,
}

#[derive(Deserialize)]
struct SessionPayload {
    #[serde(rename = "type")]
    payload_type: Option<String>,
    rate_limits: Option<SessionRateLimits>,
}

#[derive(Deserialize)]
struct SessionRateLimits {
    primary: Option<SessionWindow>,
    secondary: Option<SessionWindow>,
    plan_type: Option<String>,
}

#[derive(Deserialize)]
struct SessionWindow {
    used_percent: Option<f64>,
    window_minutes: Option<u32>,
    resets_at: Option<i64>,
}

fn user_profile_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").map(PathBuf::from)
}

fn window_label_from_minutes(mins: Option<u32>, is_primary: bool) -> (String, String) {
    match mins {
        Some(m) if m >= 1440 => {
            let days = (m + 719) / 1440;
            (format!("{} 天窗口", days), format!("{}d", days))
        }
        Some(m) if m >= 60 => {
            let hours = (m + 29) / 60;
            (format!("{} 小时窗口", hours), format!("{}h", hours))
        }
        Some(m) => (format!("{} 分钟窗口", m), format!("{}m", m)),
        None => {
            if is_primary {
                ("5 小时窗口".to_string(), "5h".to_string())
            } else {
                ("7 天窗口".to_string(), "7d".to_string())
            }
        }
    }
}

fn capitalize_plan(plan: Option<String>) -> Option<String> {
    let p = plan?;
    let t = p.trim();
    if t.is_empty() {
        return None;
    }
    let mut chars = t.chars();
    let first = chars.next()?.to_uppercase().to_string();
    Some(format!("{}{}", first, chars.as_str()))
}

fn parse_wham_response(body: &str) -> Result<(Option<String>, Vec<QuotaWindow>), String> {
    let parsed: WhamUsageResponse =
        serde_json::from_str(body).map_err(|e| format!("JSON parse error: {e}"))?;
    let mut windows = Vec::new();
    if let Some(rl) = parsed.rate_limit {
        if let Some(pw) = rl.primary_window {
            if let Some(pct) = pw.used_percent {
                let mins = pw.limit_window_seconds.map(|s| (s / 60) as u32);
                let (label, short_label) = window_label_from_minutes(mins, true);
                windows.push(QuotaWindow {
                    id: "codex-primary".to_string(),
                    label,
                    short_label,
                    used_percent: (pct as f32).clamp(0.0, 100.0),
                    resets_at_unix: pw.reset_at,
                    window_minutes: mins,
                    group: None,
                });
            }
        }
        if let Some(sw) = rl.secondary_window {
            if let Some(pct) = sw.used_percent {
                let mins = sw.limit_window_seconds.map(|s| (s / 60) as u32);
                let (label, short_label) = window_label_from_minutes(mins, false);
                windows.push(QuotaWindow {
                    id: "codex-secondary".to_string(),
                    label,
                    short_label,
                    used_percent: (pct as f32).clamp(0.0, 100.0),
                    resets_at_unix: sw.reset_at,
                    window_minutes: mins,
                    group: None,
                });
            }
        }
    }
    if windows.is_empty() {
        return Err("wham/usage returned no rate_limit windows".to_string());
    }
    Ok((capitalize_plan(parsed.plan_type), windows))
}

fn read_tail_utf8(path: &Path, max_bytes: u64) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let start = len.saturating_sub(max_bytes);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::with_capacity((len - start) as usize);
    file.read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn collect_jsonl_files(dir: &Path, out: &mut Vec<(PathBuf, SystemTime)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_jsonl_files(&path, out);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("jsonl"))
            .unwrap_or(false)
        {
            let mtime = entry
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            out.push((path, mtime));
        }
    }
}

fn parse_session_rate_limits_from_text(text: &str) -> Option<(Option<String>, Vec<QuotaWindow>)> {
    for line in text.lines().rev() {
        if !line.contains("\"token_count\"") || !line.contains("\"rate_limits\"") {
            continue;
        }
        let Ok(evt) = serde_json::from_str::<SessionEventLine>(line) else {
            continue;
        };
        if evt.event_type.as_deref() != Some("event_msg") {
            continue;
        }
        let Some(payload) = evt.payload else {
            continue;
        };
        if payload.payload_type.as_deref() != Some("token_count") {
            continue;
        }
        let Some(rl) = payload.rate_limits else {
            continue;
        };

        let mut windows = Vec::new();
        if let Some(pw) = rl.primary {
            if let Some(pct) = pw.used_percent {
                let (label, short_label) = window_label_from_minutes(pw.window_minutes, true);
                windows.push(QuotaWindow {
                    id: "codex-primary".to_string(),
                    label,
                    short_label,
                    used_percent: (pct as f32).clamp(0.0, 100.0),
                    resets_at_unix: pw.resets_at,
                    window_minutes: pw.window_minutes,
                    group: None,
                });
            }
        }
        if let Some(sw) = rl.secondary {
            if let Some(pct) = sw.used_percent {
                let (label, short_label) = window_label_from_minutes(sw.window_minutes, false);
                windows.push(QuotaWindow {
                    id: "codex-secondary".to_string(),
                    label,
                    short_label,
                    used_percent: (pct as f32).clamp(0.0, 100.0),
                    resets_at_unix: sw.resets_at,
                    window_minutes: sw.window_minutes,
                    group: None,
                });
            }
        }
        if !windows.is_empty() {
            return Some((capitalize_plan(rl.plan_type), windows));
        }
    }
    None
}

fn read_local_session_fallback() -> Option<(Option<String>, Vec<QuotaWindow>, Option<i64>)> {
    let sessions_dir = user_profile_dir()?.join(".codex").join("sessions");
    if !sessions_dir.exists() {
        return None;
    }
    let mut files = Vec::new();
    collect_jsonl_files(&sessions_dir, &mut files);
    files.sort_by(|a, b| b.1.cmp(&a.1));

    for (path, mtime) in files.into_iter().take(15) {
        // Try fast 512KB tail first, then 2MB if needed
        for max_bytes in [512 * 1024u64, 2 * 1024 * 1024u64] {
            if let Some(tail) = read_tail_utf8(&path, max_bytes) {
                if let Some((plan, windows)) = parse_session_rate_limits_from_text(&tail) {
                    let ts = mtime
                        .duration_since(SystemTime::UNIX_EPOCH)
                        .ok()
                        .map(|d| d.as_secs() as i64);
                    return Some((plan, windows, ts));
                }
            }
        }
    }
    None
}

/// Plan B: prioritize 5-hour primary window on the collapsed pill.
fn pick_pill_percent(windows: &[QuotaWindow]) -> Option<f32> {
    windows
        .iter()
        .find(|w| w.id == "codex-primary" || w.short_label == "5h")
        .or_else(|| windows.first())
        .map(|w| w.used_percent)
}

pub fn fetch_codex(state: &mut CodexState, running: bool, enabled: bool) -> ProviderSnapshot {
    let mut snap = ProviderSnapshot::idle(ProviderKind::Codex, enabled);
    snap.running = running;
    if !running || !enabled {
        return snap;
    }

    let now = Instant::now();
    let mut fallback_reason: Option<String> = None;

    let in_backoff = state.backoff_until.map(|u| now < u).unwrap_or(false);
    if in_backoff {
        let secs_left = state
            .backoff_until
            .map(|u| u.saturating_duration_since(now).as_secs())
            .unwrap_or(0);
        fallback_reason = Some(format!("429 限流退避中 ({}s) · 本地日志", secs_left));
    } else if let Some(auth_path) = user_profile_dir().map(|p| p.join(".codex").join("auth.json")) {
        // Strictly read-only access to auth.json; never mutate or refresh credentials
        if let Ok(content) = fs::read_to_string(&auth_path) {
            if let Ok(auth) = serde_json::from_str::<AuthFile>(&content) {
                if let Some(tokens) = auth.tokens {
                    if let Some(access_token) = tokens.access_token.filter(|s| !s.is_empty()) {
                        let bearer = format!("Bearer {}", access_token);
                        let mut headers: Vec<(&str, &str)> = vec![
                            ("Authorization", &bearer),
                            ("Accept", "application/json"),
                        ];
                        let acct_owned = tokens.account_id.unwrap_or_default();
                        if !acct_owned.is_empty() {
                            headers.push(("ChatGPT-Account-Id", &acct_owned));
                        }

                        match https_get_with_system_proxy(
                            "chatgpt.com",
                            "/backend-api/wham/usage",
                            &headers,
                            8000,
                        ) {
                            Ok(resp) if resp.status_code == 200 => {
                                match parse_wham_response(&resp.body) {
                                    Ok((plan, windows)) => {
                                        state.backoff_level = 0;
                                        state.backoff_until = None;
                                        snap.plan_badge = plan;
                                        snap.pill_percent = pick_pill_percent(&windows);
                                        snap.windows = windows;
                                        snap.source = DataSourceBadge::LiveApi;
                                        snap.updated_at_unix = Some(Utc::now().timestamp());
                                        return snap;
                                    }
                                    Err(_) => {
                                        fallback_reason =
                                            Some("接口解析异常 · 已降级本地日志".to_string());
                                    }
                                }
                            }
                            Ok(resp) if resp.status_code == 429 => {
                                let delay_secs =
                                    (60u64 << state.backoff_level.min(4)).min(900);
                                state.backoff_level = state.backoff_level.saturating_add(1);
                                state.backoff_until = Some(now + Duration::from_secs(delay_secs));
                                fallback_reason =
                                    Some(format!("遇 429 退避 {}s · 本地日志", delay_secs));
                            }
                            Ok(resp) => {
                                fallback_reason = Some(format!(
                                    "接口 HTTP {} · 已降级本地日志",
                                    resp.status_code
                                ));
                            }
                            Err(_) => {
                                fallback_reason =
                                    Some("网络不可用 · 已降级本地日志".to_string());
                            }
                        }
                    } else {
                        fallback_reason = Some("缺少只读访问令牌 · 本地日志".to_string());
                    }
                }
            }
        } else {
            fallback_reason = Some("未找到 auth.json · 本地日志".to_string());
        }
    }

    // Automatic local fallback from ~/.codex/sessions/**/*.jsonl
    if let Some((plan, windows, mtime_unix)) = read_local_session_fallback() {
        snap.plan_badge = plan;
        snap.pill_percent = pick_pill_percent(&windows);
        snap.windows = windows;
        snap.source = DataSourceBadge::LocalFallback;
        snap.updated_at_unix = mtime_unix.or_else(|| Some(Utc::now().timestamp()));
        snap.status_note = fallback_reason;
    } else {
        snap.source = DataSourceBadge::Unavailable;
        snap.status_note = fallback_reason.or_else(|| Some("暂无本地会话配额记录".to_string()));
    }

    snap
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_wham_and_plan_b() {
        let sample = r#"{
            "plan_type": "plus",
            "rate_limit": {
                "primary_window": { "used_percent": 13, "limit_window_seconds": 18000, "reset_at": 1796108756 },
                "secondary_window": { "used_percent": 74, "limit_window_seconds": 604800, "reset_at": 1796097212 }
            }
        }"#;
        let (plan, windows) = parse_wham_response(sample).unwrap();
        assert_eq!(plan.as_deref(), Some("Plus"));
        assert_eq!(windows.len(), 2);
        // Plan B prioritizes 5h primary window (13%) over 7d secondary (74%)
        assert_eq!(pick_pill_percent(&windows), Some(13.0));
    }

    #[test]
    fn test_parse_jsonl_fallback() {
        let line = r#"{"type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":12.0,"window_minutes":300,"resets_at":1796066106},"secondary":{"used_percent":74.0,"window_minutes":10080,"resets_at":1796097212},"plan_type":"plus"}}}"#;
        let (plan, windows) = parse_session_rate_limits_from_text(line).unwrap();
        assert_eq!(plan.as_deref(), Some("Plus"));
        assert_eq!(windows.len(), 2);
        assert_eq!(pick_pill_percent(&windows), Some(12.0));
    }
}
