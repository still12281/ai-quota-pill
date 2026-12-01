//! Claude provider: STRICTLY LOCAL READ-ONLY.
//! Zero network imports, zero OAuth/credential file access, zero remote requests.

use crate::models::{
    format_tokens_compact, DataSourceBadge, ProviderKind, ProviderSnapshot, QuotaWindow,
};
use chrono::{DateTime, Local, Utc};
use serde::Deserialize;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

#[derive(Deserialize)]
struct StatsCache {
    #[serde(rename = "lastComputedDate")]
    last_computed_date: Option<String>,
    #[serde(rename = "dailyActivity")]
    daily_activity: Option<Vec<DailyActivity>>,
    #[serde(rename = "dailyModelTokens")]
    daily_model_tokens: Option<Vec<DailyModelTokens>>,
    #[serde(rename = "modelUsage")]
    model_usage: Option<HashMap<String, ModelUsageEntry>>,
    #[serde(rename = "totalSessions")]
    total_sessions: Option<u64>,
    #[serde(rename = "totalMessages")]
    total_messages: Option<u64>,
}

#[derive(Deserialize)]
struct DailyActivity {
    date: String,
    #[serde(rename = "messageCount")]
    message_count: Option<u64>,
    #[serde(rename = "sessionCount")]
    session_count: Option<u64>,
    #[serde(rename = "toolCallCount")]
    tool_call_count: Option<u64>,
}

#[derive(Deserialize)]
struct DailyModelTokens {
    date: String,
    #[serde(rename = "tokensByModel")]
    tokens_by_model: Option<HashMap<String, u64>>,
}

#[derive(Deserialize)]
struct ModelUsageEntry {
    #[serde(rename = "inputTokens")]
    input_tokens: Option<u64>,
    #[serde(rename = "outputTokens")]
    output_tokens: Option<u64>,
    #[serde(rename = "cacheReadInputTokens")]
    cache_read_input_tokens: Option<u64>,
    #[serde(rename = "cacheCreationInputTokens")]
    cache_creation_input_tokens: Option<u64>,
}

#[derive(Deserialize)]
struct ClaudeProjectLine {
    timestamp: Option<String>,
    message: Option<ClaudeMessage>,
}

#[derive(Deserialize)]
struct ClaudeMessage {
    model: Option<String>,
    usage: Option<ClaudeUsage>,
}

#[derive(Deserialize)]
struct ClaudeUsage {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
    cache_read_input_tokens: Option<u64>,
}

#[derive(Deserialize)]
struct OptionalQuotaCache {
    used_percent: Option<f64>,
    five_hour_used_percent: Option<f64>,
    seven_day_used_percent: Option<f64>,
    resets_at: Option<i64>,
}

fn claude_home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join(".claude"))
}

fn claude_appdata_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join("Claude"))
}

fn scan_recent_project_usage_today(
    projects_dir: &Path,
    today_str: &str,
) -> (u64, u64, Option<String>, Option<i64>) {
    let mut today_tokens: u64 = 0;
    let mut today_msgs: u64 = 0;
    let mut latest_model: Option<String> = None;
    let mut latest_ts: Option<i64> = None;

    let cutoff = SystemTime::now()
        .checked_sub(Duration::from_secs(36 * 3600))
        .unwrap_or(SystemTime::UNIX_EPOCH);

    let mut stack = vec![projects_dir.to_path_buf()];
    let mut visited = 0usize;
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if visited > 200 {
                break;
            }
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if !path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("jsonl"))
                .unwrap_or(false)
            {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            if mtime < cutoff {
                continue;
            }
            visited += 1;

            // Read only reasonably bounded files to keep memory tiny
            if meta.len() > 8 * 1024 * 1024 {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            for line in text.lines() {
                if !line.contains("\"usage\"") {
                    continue;
                }
                let Ok(parsed) = serde_json::from_str::<ClaudeProjectLine>(line) else {
                    continue;
                };
                let Some(ts_str) = parsed.timestamp.as_deref() else {
                    continue;
                };
                let Ok(dt) = DateTime::parse_from_rfc3339(ts_str) else {
                    continue;
                };
                let local_date = dt.with_timezone(&Local).format("%Y-%m-%d").to_string();
                if local_date != today_str {
                    continue;
                }
                let Some(msg) = parsed.message else {
                    continue;
                };
                let Some(usage) = msg.usage else {
                    continue;
                };
                let sum = usage.input_tokens.unwrap_or(0)
                    + usage.output_tokens.unwrap_or(0)
                    + usage.cache_creation_input_tokens.unwrap_or(0)
                    + usage.cache_read_input_tokens.unwrap_or(0);
                today_tokens = today_tokens.saturating_add(sum);
                today_msgs = today_msgs.saturating_add(1);
                let ts_unix = dt.timestamp();
                if latest_ts.map(|cur| ts_unix >= cur).unwrap_or(true) {
                    latest_ts = Some(ts_unix);
                    if msg.model.is_some() {
                        latest_model = msg.model;
                    }
                }
            }
        }
    }

    (today_tokens, today_msgs, latest_model, latest_ts)
}

/// Optional compatibility: if a non-credential local quota cache file ever exists, read its percentages.
fn try_read_optional_local_quota_cache() -> Option<(Vec<QuotaWindow>, Option<i64>)> {
    let mut candidates = Vec::new();
    if let Some(d) = claude_home_dir() {
        candidates.push(d.join("quota-cache.json"));
        candidates.push(d.join("usage-cache.json"));
    }
    if let Some(d) = claude_appdata_dir() {
        candidates.push(d.join("quota-cache.json"));
        candidates.push(d.join("usage-cache.json"));
    }

    for path in candidates {
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(parsed) = serde_json::from_str::<OptionalQuotaCache>(&text) else {
            continue;
        };
        let mut windows = Vec::new();
        if let Some(p5) = parsed.five_hour_used_percent.or(parsed.used_percent) {
            windows.push(QuotaWindow {
                id: "claude-5h".to_string(),
                label: "5 小时窗口 (本地缓存)".to_string(),
                short_label: "5h".to_string(),
                used_percent: (p5 as f32).clamp(0.0, 100.0),
                resets_at_unix: parsed.resets_at,
                window_minutes: Some(300),
                group: None,
            });
        }
        if let Some(p7) = parsed.seven_day_used_percent {
            windows.push(QuotaWindow {
                id: "claude-7d".to_string(),
                label: "7 天窗口 (本地缓存)".to_string(),
                short_label: "7d".to_string(),
                used_percent: (p7 as f32).clamp(0.0, 100.0),
                resets_at_unix: None,
                window_minutes: Some(10080),
                group: None,
            });
        }
        if !windows.is_empty() {
            let mtime = fs::metadata(&path)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64);
            return Some((windows, mtime));
        }
    }
    None
}

pub fn fetch_claude(running: bool, enabled: bool) -> ProviderSnapshot {
    let mut snap = ProviderSnapshot::idle(ProviderKind::Claude, enabled);
    snap.running = running;
    if !running || !enabled {
        return snap;
    }

    snap.source = DataSourceBadge::LocalReadOnly;

    // 1. Optional local quota percentage cache (if present)
    if let Some((windows, mtime)) = try_read_optional_local_quota_cache() {
        snap.pill_percent = windows.first().map(|w| w.used_percent);
        snap.windows = windows;
        snap.updated_at_unix = mtime;
    }

    let today_str = Local::now().format("%Y-%m-%d").to_string();
    let mut today_tokens: u64 = 0;
    let mut today_msgs: u64 = 0;
    let mut total_tokens: u64 = 0;
    let mut total_msgs: u64 = 0;
    let mut total_sessions: u64 = 0;
    let mut last_cache_date: Option<String> = None;
    let mut active_model: Option<String> = None;
    let mut cache_mtime: Option<i64> = None;

    // 2. Read ~/.claude/stats-cache.json (strictly non-credential stats file)
    if let Some(dir) = claude_home_dir() {
        let stats_path = dir.join("stats-cache.json");
        if let Ok(text) = fs::read_to_string(&stats_path) {
            cache_mtime = fs::metadata(&stats_path)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64);

            if let Ok(sc) = serde_json::from_str::<StatsCache>(&text) {
                last_cache_date = sc.last_computed_date;
                total_msgs = sc.total_messages.unwrap_or(0);
                total_sessions = sc.total_sessions.unwrap_or(0);

                if let Some(daily) = sc.daily_activity {
                    if let Some(d) = daily.iter().find(|x| x.date == today_str) {
                        today_msgs = today_msgs.max(d.message_count.unwrap_or(0));
                        let _ = (d.session_count, d.tool_call_count);
                    }
                }
                if let Some(dmt) = sc.daily_model_tokens {
                    if let Some(d) = dmt.iter().find(|x| x.date == today_str) {
                        if let Some(ref map) = d.tokens_by_model {
                            let s: u64 = map.values().copied().sum();
                            today_tokens = today_tokens.max(s);
                        }
                    }
                }
                if let Some(mu) = sc.model_usage {
                    let mut best_model: Option<(String, u64)> = None;
                    for (model, entry) in mu {
                        let sum = entry.input_tokens.unwrap_or(0)
                            + entry.output_tokens.unwrap_or(0)
                            + entry.cache_read_input_tokens.unwrap_or(0)
                            + entry.cache_creation_input_tokens.unwrap_or(0);
                        total_tokens = total_tokens.saturating_add(sum);
                        if best_model.as_ref().map(|(_, v)| sum > *v).unwrap_or(true) {
                            best_model = Some((model, sum));
                        }
                    }
                    active_model = best_model.map(|(m, _)| m);
                }
            }
        }

        // 3. Read today's recent ~/.claude/projects/**/*.jsonl for fresh local token activity
        let projects_dir = dir.join("projects");
        if projects_dir.exists() {
            let (j_tokens, j_msgs, j_model, j_ts) =
                scan_recent_project_usage_today(&projects_dir, &today_str);
            today_tokens = today_tokens.max(j_tokens);
            today_msgs = today_msgs.max(j_msgs);
            if j_model.is_some() {
                active_model = j_model;
            }
            if j_ts.is_some() {
                cache_mtime = j_ts;
            }
        }
    }

    if snap.pill_percent.is_none() {
        snap.pill_text_override = Some(if today_tokens > 0 {
            format_tokens_compact(today_tokens)
        } else {
            "本地".to_string()
        });
    }

    snap.local_metrics.push((
        "今日用量".to_string(),
        if today_tokens > 0 {
            format!("{} tokens ({} 条)", format_tokens_compact(today_tokens), today_msgs)
        } else {
            "今日暂无新会话".to_string()
        },
    ));
    if total_tokens > 0 || total_msgs > 0 {
        snap.local_metrics.push((
            "历史累计".to_string(),
            format!(
                "{} tokens · {} 会话 / {} 消息",
                format_tokens_compact(total_tokens),
                total_sessions,
                total_msgs
            ),
        ));
    }
    if let Some(model) = active_model {
        snap.local_metrics.push(("主力模型".to_string(), model));
    }
    if let Some(date) = last_cache_date {
        snap.local_metrics.push(("缓存日期".to_string(), date));
    }

    snap.updated_at_unix = snap
        .updated_at_unix
        .or(cache_mtime)
        .or_else(|| Some(Utc::now().timestamp()));
    snap.status_note = Some("无本地百分比缓存 · 严格零外连".to_string());
    snap
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_claude_local_read_only_never_panics() {
        // When running=false it returns idle
        let idle = fetch_claude(false, true);
        assert!(!idle.running);
        assert!(!idle.is_visible_in_pill());

        // When running=true it reads local files strictly without any network calls
        let snap = fetch_claude(true, true);
        assert!(snap.running);
        assert_eq!(snap.source, DataSourceBadge::LocalReadOnly);
        assert!(!snap.local_metrics.is_empty());
    }
}
