use chrono::{DateTime, Local, Utc};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProviderKind {
    Codex,
    Antigravity,
    Claude,
}

impl ProviderKind {
    pub fn display_name(self) -> &'static str {
        match self {
            ProviderKind::Codex => "Codex",
            ProviderKind::Antigravity => "Antigravity",
            ProviderKind::Claude => "Claude",
        }
    }

    pub fn brand_rgb(self) -> (f32, f32, f32) {
        match self {
            // OpenAI / Codex crisp light emerald-white
            ProviderKind::Codex => (0.94, 0.96, 0.98),
            // Antigravity luminous sky-indigo
            ProviderKind::Antigravity => (0.38, 0.67, 1.00),
            // Anthropic Claude official warm terracotta (#D97757)
            ProviderKind::Claude => (0.851, 0.467, 0.341),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataSourceBadge {
    LiveApi,
    LocalLogRealtime,
    LocalLoopback,
    LocalFallback,
    LocalReadOnly,
    Unavailable,
}

impl DataSourceBadge {
    pub fn label(self) -> &'static str {
        match self {
            DataSourceBadge::LiveApi => "实时接口",
            DataSourceBadge::LocalLogRealtime => "本地日志实时",
            DataSourceBadge::LocalLoopback => "本机回环",
            DataSourceBadge::LocalFallback => "离线日志兜底",
            DataSourceBadge::LocalReadOnly => "纯本地只读 · 零外连",
            DataSourceBadge::Unavailable => "暂无数据",
        }
    }
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct QuotaWindow {
    pub id: String,
    pub label: String,
    pub short_label: String,
    pub used_percent: f32,
    pub resets_at_unix: Option<i64>,
    pub window_minutes: Option<u32>,
    pub group: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ProviderSnapshot {
    pub kind: ProviderKind,
    pub running: bool,
    pub enabled: bool,
    pub exe_path: Option<PathBuf>,
    pub plan_badge: Option<String>,
    /// Primary compact percentage shown on the collapsed pill (Plan B: prioritize 5h window)
    pub pill_percent: Option<f32>,
    /// Optional override text on the pill when no percentage exists (e.g., Claude local tokens)
    pub pill_text_override: Option<String>,
    pub windows: Vec<QuotaWindow>,
    pub local_metrics: Vec<(String, String)>,
    pub source: DataSourceBadge,
    pub updated_at_unix: Option<i64>,
    pub status_note: Option<String>,
}

impl ProviderSnapshot {
    pub fn idle(kind: ProviderKind, enabled: bool) -> Self {
        Self {
            kind,
            running: false,
            enabled,
            exe_path: None,
            plan_badge: None,
            pill_percent: None,
            pill_text_override: None,
            windows: Vec::new(),
            local_metrics: Vec::new(),
            source: DataSourceBadge::Unavailable,
            updated_at_unix: None,
            status_note: None,
        }
    }

    pub fn is_visible_in_pill(&self) -> bool {
        self.enabled && self.running
    }

    pub fn pill_display_text(&self) -> String {
        if let Some(pct) = self.pill_percent {
            format!("{}%", pct.round().clamp(0.0, 100.0) as i32)
        } else if let Some(ref text) = self.pill_text_override {
            text.clone()
        } else {
            "--".to_string()
        }
    }
}

#[derive(Debug, Clone)]
pub struct AppSnapshot {
    pub providers: [ProviderSnapshot; 3],
    pub last_scan_unix: i64,
}

impl AppSnapshot {
    pub fn new(enable_codex: bool, enable_antigravity: bool, enable_claude: bool) -> Self {
        Self {
            providers: [
                ProviderSnapshot::idle(ProviderKind::Codex, enable_codex),
                ProviderSnapshot::idle(ProviderKind::Antigravity, enable_antigravity),
                ProviderSnapshot::idle(ProviderKind::Claude, enable_claude),
            ],
            last_scan_unix: Utc::now().timestamp(),
        }
    }

    pub fn visible_providers(&self) -> Vec<&ProviderSnapshot> {
        self.providers
            .iter()
            .filter(|p| p.is_visible_in_pill())
            .collect()
    }
}

pub fn format_countdown(resets_at_unix: Option<i64>, now_unix: i64) -> String {
    let Some(reset) = resets_at_unix else {
        return "重置时间未知".to_string();
    };
    let diff = reset - now_unix;
    if diff <= 0 {
        return "即将重置".to_string();
    }
    let mins_total = (diff + 59) / 60;
    let days = mins_total / (24 * 60);
    let hours = (mins_total % (24 * 60)) / 60;
    let mins = mins_total % 60;
    if days > 0 {
        format!("{}天{}小时 后重置", days, hours)
    } else if hours > 0 {
        format!("{}小时{}分 后重置", hours, mins)
    } else {
        format!("{}分钟 后重置", mins.max(1))
    }
}

pub fn format_relative_age(updated_at_unix: Option<i64>, now_unix: i64) -> String {
    let Some(ts) = updated_at_unix else {
        return "尚未刷新".to_string();
    };
    let diff = (now_unix - ts).max(0);
    if diff <= 4 {
        "刚刚刷新".to_string()
    } else if diff < 60 {
        format!("{}秒前刷新", diff)
    } else if diff < 3600 {
        format!("{}分钟前刷新", diff / 60)
    } else {
        format!("{}小时前刷新", diff / 3600)
    }
}

pub fn format_updated_time(updated_at_unix: Option<i64>) -> String {
    let Some(ts) = updated_at_unix else {
        return "未更新".to_string();
    };
    if let Some(dt) = DateTime::<Utc>::from_timestamp(ts, 0) {
        let local: DateTime<Local> = dt.with_timezone(&Local);
        local.format("%H:%M:%S").to_string()
    } else {
        "未更新".to_string()
    }
}

pub fn format_tokens_compact(n: u64) -> String {
    if n >= 1_000_000_000 {
        format!("{:.1}B", n as f64 / 1_000_000_000.0)
    } else if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 10_000 {
        format!("{}K", (n as f64 / 1_000.0).round() as u64)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

pub fn usage_color_rgb(used_percent: f32) -> (f32, f32, f32) {
    if used_percent >= 85.0 {
        // Alert coral-red
        (0.98, 0.36, 0.36)
    } else if used_percent >= 65.0 {
        // Warm amber
        (0.98, 0.72, 0.24)
    } else {
        // Crisp mint-cyan
        (0.26, 0.85, 0.66)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_countdown() {
        let now = 1_700_000_000;
        assert_eq!(format_countdown(Some(now - 10), now), "即将重置");
        assert_eq!(format_countdown(Some(now + 1800), now), "30分钟 后重置");
        assert_eq!(format_countdown(Some(now + 18000), now), "5小时0分 后重置");
        assert_eq!(
            format_countdown(Some(now + 2 * 86400 + 5 * 3600), now),
            "2天5小时 后重置"
        );
    }

    #[test]
    fn test_format_relative_age() {
        let now = 1_700_000_000;
        assert_eq!(format_relative_age(Some(now - 2), now), "刚刚刷新");
        assert_eq!(format_relative_age(Some(now - 25), now), "25秒前刷新");
        assert_eq!(format_relative_age(Some(now - 185), now), "3分钟前刷新");
        assert_eq!(format_relative_age(Some(now - 7200), now), "2小时前刷新");
    }

    #[test]
    fn test_format_tokens_compact() {
        assert_eq!(format_tokens_compact(520), "520");
        assert_eq!(format_tokens_compact(2450), "2.5K");
        assert_eq!(format_tokens_compact(42_300), "42K");
        assert_eq!(format_tokens_compact(1_450_000), "1.4M");
    }
}
