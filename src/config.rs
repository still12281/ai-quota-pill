use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DockMode {
    Free,
    IslandLeft,
    IslandRight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IslandHiddenBehavior {
    FallbackTop,
    FollowHide,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub dock_mode: DockMode,
    pub island_hidden_behavior: IslandHiddenBehavior,
    pub free_x: Option<i32>,
    pub free_y: Option<i32>,
    pub dock_gap_px: i32,
    pub enable_codex: bool,
    pub enable_antigravity: bool,
    pub enable_claude: bool,
    pub hide_on_fullscreen: bool,
    pub codex_refresh_secs: u64,
    pub antigravity_refresh_secs: u64,
    pub claude_refresh_secs: u64,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            dock_mode: DockMode::IslandRight,
            island_hidden_behavior: IslandHiddenBehavior::FallbackTop,
            free_x: None,
            free_y: None,
            dock_gap_px: 8,
            enable_codex: true,
            enable_antigravity: true,
            enable_claude: true,
            hide_on_fullscreen: true,
            codex_refresh_secs: 240,
            antigravity_refresh_secs: 30,
            claude_refresh_secs: 15,
        }
    }
}

impl AppConfig {
    pub fn config_path() -> PathBuf {
        if let Ok(appdata) = std::env::var("APPDATA") {
            PathBuf::from(appdata)
                .join("ai-quota-pill")
                .join("config.json")
        } else {
            PathBuf::from("ai-quota-pill.config.json")
        }
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        match fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create_dir_all failed: {e}"))?;
        }
        let json =
            serde_json::to_string_pretty(self).map_err(|e| format!("serialize failed: {e}"))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json.as_bytes()).map_err(|e| format!("write tmp failed: {e}"))?;
        let _ = fs::remove_file(&path);
        fs::rename(&tmp, &path).map_err(|e| format!("rename config failed: {e}"))?;
        Ok(())
    }
}

const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const AUTOSTART_VALUE_NAME: &str = "AiQuotaPill";

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn is_autostart_enabled() -> bool {
    unsafe {
        let subkey = to_wide_null(RUN_SUBKEY);
        let value_name = to_wide_null(AUTOSTART_VALUE_NAME);
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let mut data_len: u32 = 0;
        let exists = RegQueryValueExW(
            hkey,
            PCWSTR(value_name.as_ptr()),
            None,
            None,
            None,
            Some(&mut data_len),
        )
        .is_ok()
            && data_len > 2;
        let _ = RegCloseKey(hkey);
        exists
    }
}

pub fn set_autostart(enable: bool) -> Result<(), String> {
    unsafe {
        let subkey = to_wide_null(RUN_SUBKEY);
        let value_name = to_wide_null(AUTOSTART_VALUE_NAME);
        let mut hkey = HKEY::default();
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        )
        .ok()
        .map_err(|e| format!("RegOpenKeyExW failed: {e}"))?;

        let result = if enable {
            let exe = std::env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?;
            let cmd = format!("\"{}\"", exe.display());
            let wide = to_wide_null(&cmd);
            let bytes =
                std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
            RegSetValueExW(
                hkey,
                PCWSTR(value_name.as_ptr()),
                0,
                REG_SZ,
                Some(bytes),
            )
            .ok()
            .map_err(|e| format!("RegSetValueExW failed: {e}"))
        } else {
            let _ = RegDeleteValueW(hkey, PCWSTR(value_name.as_ptr()));
            Ok(())
        };

        let _ = RegCloseKey(hkey);
        let _ = PWSTR::null();
        result
    }
}
