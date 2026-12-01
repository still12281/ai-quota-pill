use crate::http_client::https_get_with_system_proxy;
use crate::models::{DataSourceBadge, ProviderKind, ProviderSnapshot, QuotaWindow};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

#[derive(Debug, Default)]
pub struct CodexState {
    backoff_until: Option<Instant>,
    backoff_level: u32,
    /// Last seen newest session jsonl signature (path, file_size, mtime) for zero-cost change detection
    last_jsonl_sig: Option<(PathBuf, u64, SystemTime)>,
    /// Last time we walked the sessions directory tree to discover newly created rollout files
    last_dir_scan: Option<Instant>,
    /// Timestamp of the latest rate_limits event parsed from local jsonl
    last_jsonl_event_unix: Option<i64>,
    /// Timestamp of the latest live wham/usage calibration
    last_live_unix: Option<i64>,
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
    timestamp: Option<String>,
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

fn collect_jsonl_files(dir: &Path, out: &mut Vec<(PathBuf, u64, SystemTime)>) {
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
            if let Ok(meta) = entry.metadata() {
                let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                out.push((path, meta.len(), mtime));
            }
        }
    }
}

fn parse_session_rate_limits_from_text(
    text: &str,
) -> Option<(Option<String>, Vec<QuotaWindow>, Option<i64>)> {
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
            let evt_ts = evt
                .timestamp
                .as_deref()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.timestamp());
            return Some((capitalize_plan(rl.plan_type), windows, evt_ts));
        }
    }
    None
}

fn find_newest_session_files() -> Vec<(PathBuf, u64, SystemTime)> {
    let Some(sessions_dir) = user_profile_dir().map(|p| p.join(".codex").join("sessions")) else {
        return Vec::new();
    };
    if !sessions_dir.exists() {
        return Vec::new();
    }
    let mut files = Vec::new();
    collect_jsonl_files(&sessions_dir, &mut files);
    files.sort_by(|a, b| b.2.cmp(&a.2));
    files
}

fn read_local_session_fallback() -> Option<(Option<String>, Vec<QuotaWindow>, Option<i64>, (PathBuf, u64, SystemTime))> {
    let files = find_newest_session_files();
    for (path, len, mtime) in files.into_iter().take(15) {
        for max_bytes in [512 * 1024u64, 2 * 1024 * 1024u64] {
            if let Some(tail) = read_tail_utf8(&path, max_bytes) {
                if let Some((plan, windows, evt_ts)) = parse_session_rate_limits_from_text(&tail) {
                    let ts = evt_ts.or_else(|| {
                        mtime
                            .duration_since(SystemTime::UNIX_EPOCH)
                            .ok()
                            .map(|d| d.as_secs() as i64)
                    });
                    return Some((plan, windows, ts, (path, len, mtime)));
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

/// Ultra-lightweight local log watcher: called every ~2s while Codex is running.
/// Fast path performs a single O(1) `fs::metadata()` stat on the last-known session file;
/// only rescans the sessions directory every 20s to pick up brand-new conversation files.
pub fn poll_codex_local_delta(
    state: &mut CodexState,
    running: bool,
    enabled: bool,
) -> Option<ProviderSnapshot> {
    if !running || !enabled {
        return None;
    }

    let now = Instant::now();
    let need_dir_rescan = state.last_jsonl_sig.is_none()
        || state
            .last_dir_scan
            .map(|t| now.duration_since(t) >= Duration::from_secs(20))
            .unwrap_or(true);

    let candidate: (PathBuf, u64, SystemTime) = if !need_dir_rescan {
        let (ref cached_path, cached_len, cached_mtime) = state.last_jsonl_sig.as_ref()?;
        let Ok(meta) = fs::metadata(cached_path) else {
            state.last_dir_scan = None;
            return None;
        };
        let cur_len = meta.len();
        let cur_mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        if cur_len == *cached_len && cur_mtime == *cached_mtime {
            return None;
        }
        (cached_path.clone(), cur_len, cur_mtime)
    } else {
        state.last_dir_scan = Some(now);
        let files = find_newest_session_files();
        let newest = files.into_iter().next()?;
        if state.last_jsonl_sig.as_ref() == Some(&newest) {
            return None;
        }
        newest
    };

    let (path, len, mtime) = candidate;
    state.last_jsonl_sig = Some((path.clone(), len, mtime));

    let tail = read_tail_utf8(&path, 512 * 1024)?;
    let (plan, windows, evt_ts) = parse_session_rate_limits_from_text(&tail)?;
    let ts = evt_ts.unwrap_or_else(|| Utc::now().timestamp());

    // Only supersede live API calibration if this local session event is genuinely newer
    if let Some(live_ts) = state.last_live_unix {
        if ts < live_ts {
            return None;
        }
    }
    if state.last_jsonl_event_unix == Some(ts) {
        return None;
    }
    state.last_jsonl_event_unix = Some(ts);

    let mut snap = ProviderSnapshot::idle(ProviderKind::Codex, enabled);
    snap.running = true;
    snap.plan_badge = plan;
    snap.pill_percent = pick_pill_percent(&windows);
    snap.windows = windows;
    snap.source = DataSourceBadge::LocalLogRealtime;
    snap.updated_at_unix = Some(Utc::now().timestamp());
    snap.status_note = Some("任务会话实时同步 · 零网络限流风险".to_string());
    Some(snap)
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
                                        let now_unix = Utc::now().timestamp();
                                        state.backoff_level = 0;
                                        state.backoff_until = None;
                                        state.last_live_unix = Some(now_unix);
                                        // Snapshot current newest jsonl signature so only *future* writes override
                                        if let Some(newest) = find_newest_session_files().into_iter().next() {
                                            state.last_jsonl_sig = Some(newest);
                                            state.last_dir_scan = Some(now);
                                        }
                                        snap.plan_badge = plan;
                                        snap.pill_percent = pick_pill_percent(&windows);
                                        snap.windows = windows;
                                        snap.source = DataSourceBadge::LiveApi;
                                        snap.updated_at_unix = Some(now_unix);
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
    if let Some((plan, windows, mtime_unix, sig)) = read_local_session_fallback() {
        state.last_jsonl_sig = Some(sig);
        state.last_jsonl_event_unix = mtime_unix;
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
        assert_eq!(pick_pill_percent(&windows), Some(13.0));
    }

    #[test]
    fn test_parse_jsonl_fallback() {
        let line = r#"{"timestamp":"2026-11-30T14:25:10.087Z","type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":12.0,"window_minutes":300,"resets_at":1796066106},"secondary":{"used_percent":74.0,"window_minutes":10080,"resets_at":1796097212},"plan_type":"plus"}}}"#;
        let (plan, windows, ts) = parse_session_rate_limits_from_text(line).unwrap();
        assert_eq!(plan.as_deref(), Some("Plus"));
        assert_eq!(windows.len(), 2);
        assert!(ts.is_some());
        assert_eq!(pick_pill_percent(&windows), Some(12.0));
    }
}
