use crate::config::{is_autostart_enabled, AppConfig, DockMode, IslandHiddenBehavior};
use std::ffi::c_void;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos,
    PostMessageW, SetForegroundWindow, TrackPopupMenu, HICON, ICONINFO, MF_CHECKED, MF_GRAYED,
    MF_SEPARATOR, MF_STRING, MF_UNCHECKED, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON,
    WM_APP, WM_NULL,
};

pub const WM_TRAY_ICON: u32 = WM_APP + 101;
pub const TRAY_ICON_ID: u32 = 1;

pub const CMD_DOCK_FREE: usize = 1001;
pub const CMD_DOCK_LEFT: usize = 1002;
pub const CMD_DOCK_RIGHT: usize = 1003;
pub const CMD_HIDDEN_FALLBACK: usize = 1010;
pub const CMD_HIDDEN_FOLLOW: usize = 1011;
pub const CMD_TOGGLE_CODEX: usize = 1020;
pub const CMD_TOGGLE_ANTIGRAVITY: usize = 1021;
pub const CMD_TOGGLE_CLAUDE: usize = 1022;
pub const CMD_TOGGLE_FULLSCREEN: usize = 1030;
pub const CMD_TOGGLE_AUTOSTART: usize = 1031;
pub const CMD_REFRESH_NOW: usize = 1040;
pub const CMD_EXIT: usize = 1099;

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Generate a crisp 32x32 anti-aliased quota-ring icon in memory (no external .ico file needed).
fn create_procedural_tray_icon() -> Option<HICON> {
    const SIZE: i32 = 32;
    unsafe {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: SIZE,
                biHeight: -SIZE, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits_ptr: *mut c_void = std::ptr::null_mut();
        let color_bmp: HBITMAP =
            CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0).ok()?;
        if bits_ptr.is_null() {
            let _ = DeleteObject(color_bmp);
            return None;
        }

        let pixels = std::slice::from_raw_parts_mut(bits_ptr as *mut u32, (SIZE * SIZE) as usize);
        let cx = 15.5f32;
        let cy = 15.5f32;

        for y in 0..SIZE {
            for x in 0..SIZE {
                let dx = x as f32 - cx;
                let dy = y as f32 - cy;
                let dist = (dx * dx + dy * dy).sqrt();

                // Dark graphite circular pill badge
                let bg_cov = (14.5 - dist).clamp(0.0, 1.0);
                // Crisp outer subtle border
                let rim_cov = ((1.2 - (dist - 13.8).abs()).clamp(0.0, 1.0)) * 0.45;
                // Luminous teal/blue quota ring arc (75% sweep)
                let ring_dist = (dist - 9.2).abs();
                let angle = dy.atan2(dx); // -PI..PI
                let arc_cov = if angle > -2.35 {
                    (2.3 - ring_dist).clamp(0.0, 1.0)
                } else {
                    (2.3 - ring_dist).clamp(0.0, 1.0) * 0.22
                };

                let mut r = 18.0f32;
                let mut g = 20.0f32;
                let mut b = 26.0f32;
                let a = bg_cov;

                if rim_cov > 0.0 {
                    r = r * (1.0 - rim_cov) + 190.0 * rim_cov;
                    g = g * (1.0 - rim_cov) + 205.0 * rim_cov;
                    b = b * (1.0 - rim_cov) + 230.0 * rim_cov;
                }

                if arc_cov > 0.0 {
                    // Gradient from emerald-teal to luminous sky-blue
                    let t = ((angle + std::f32::consts::PI) / (2.0 * std::f32::consts::PI))
                        .clamp(0.0, 1.0);
                    let ar = 48.0 * (1.0 - t) + 100.0 * t;
                    let ag = 220.0 * (1.0 - t) + 178.0 * t;
                    let ab = 175.0 * (1.0 - t) + 255.0 * t;
                    r = r * (1.0 - arc_cov) + ar * arc_cov;
                    g = g * (1.0 - arc_cov) + ag * arc_cov;
                    b = b * (1.0 - arc_cov) + ab * arc_cov;
                }

                let a8 = (a * 255.0).round().clamp(0.0, 255.0) as u32;
                let r8 = (r * a).round().clamp(0.0, 255.0) as u32;
                let g8 = (g * a).round().clamp(0.0, 255.0) as u32;
                let b8 = (b * a).round().clamp(0.0, 255.0) as u32;
                pixels[(y * SIZE + x) as usize] = (a8 << 24) | (r8 << 16) | (g8 << 8) | b8;
            }
        }

        let mask_bmp = CreateBitmap(SIZE, SIZE, 1, 1, None);
        let ii = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let icon = CreateIconIndirect(&ii).ok();
        let _ = DeleteObject(color_bmp);
        let _ = DeleteObject(mask_bmp);
        icon
    }
}

pub struct TrayIcon {
    hwnd: HWND,
    hicon: Option<HICON>,
    added: bool,
}

impl TrayIcon {
    pub fn new(hwnd: HWND) -> Self {
        let hicon = create_procedural_tray_icon();
        let mut tray = Self {
            hwnd,
            hicon,
            added: false,
        };
        tray.add("AI Quota Pill · 本地 AI 额度胶囊");
        tray
    }

    fn make_nid(&self, tip: &str) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_MESSAGE | NIF_TIP | if self.hicon.is_some() { NIF_ICON } else { Default::default() },
            uCallbackMessage: WM_TRAY_ICON,
            hIcon: self.hicon.unwrap_or_default(),
            ..Default::default()
        };
        let wide: Vec<u16> = tip.encode_utf16().take(127).collect();
        for (i, ch) in wide.into_iter().enumerate() {
            nid.szTip[i] = ch;
        }
        nid
    }

    fn add(&mut self, tip: &str) {
        unsafe {
            let nid = self.make_nid(tip);
            self.added = Shell_NotifyIconW(NIM_ADD, &nid).as_bool();
        }
    }

    pub fn update_tooltip(&self, tip: &str) {
        if !self.added {
            return;
        }
        unsafe {
            let nid = self.make_nid(tip);
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        unsafe {
            if self.added {
                let nid = NOTIFYICONDATAW {
                    cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                    hWnd: self.hwnd,
                    uID: TRAY_ICON_ID,
                    ..Default::default()
                };
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            if let Some(icon) = self.hicon {
                let _ = DestroyIcon(icon);
            }
        }
    }
}

pub fn show_context_menu(hwnd: HWND, cfg: &AppConfig) {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };

        let add_item = |id: usize, text: &str, checked: bool, disabled: bool| {
            let w = to_wide_null(text);
            let mut flags = MF_STRING;
            if checked {
                flags |= MF_CHECKED;
            } else {
                flags |= MF_UNCHECKED;
            }
            if disabled {
                flags |= MF_GRAYED;
            }
            let _ = AppendMenuW(menu, flags, id, PCWSTR(w.as_ptr()));
        };
        let add_sep = || {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        };

        add_item(0, "AI Quota Pill v0.1.0", false, true);
        add_sep();

        add_item(
            CMD_DOCK_FREE,
            "自由位置（鼠标按住拖拽）",
            cfg.dock_mode == DockMode::Free,
            false,
        );
        add_item(
            CMD_DOCK_LEFT,
            "吸附灵动岛左侧",
            cfg.dock_mode == DockMode::IslandLeft,
            false,
        );
        add_item(
            CMD_DOCK_RIGHT,
            "吸附灵动岛右侧",
            cfg.dock_mode == DockMode::IslandRight,
            false,
        );
        add_sep();

        add_item(
            CMD_HIDDEN_FALLBACK,
            "灵动岛隐藏时：回退顶部位置",
            cfg.island_hidden_behavior == IslandHiddenBehavior::FallbackTop,
            false,
        );
        add_item(
            CMD_HIDDEN_FOLLOW,
            "灵动岛隐藏时：跟随隐藏",
            cfg.island_hidden_behavior == IslandHiddenBehavior::FollowHide,
            false,
        );
        add_sep();

        add_item(CMD_TOGGLE_CODEX, "监控 Codex", cfg.enable_codex, false);
        add_item(
            CMD_TOGGLE_ANTIGRAVITY,
            "监控 Antigravity（纯本机回环）",
            cfg.enable_antigravity,
            false,
        );
        add_item(
            CMD_TOGGLE_CLAUDE,
            "监控 Claude（纯本地只读）",
            cfg.enable_claude,
            false,
        );
        add_sep();

        add_item(
            CMD_TOGGLE_FULLSCREEN,
            "全屏应用/游戏/视频时自动隐藏",
            cfg.hide_on_fullscreen,
            false,
        );
        add_item(
            CMD_TOGGLE_AUTOSTART,
            "开机自动启动",
            is_autostart_enabled(),
            false,
        );
        add_item(CMD_REFRESH_NOW, "立即刷新额度", false, false);
        add_sep();
        add_item(CMD_EXIT, "退出 AI Quota Pill", false, false);

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        );
        let _ = PostMessageW(hwnd, WM_NULL, windows::Win32::Foundation::WPARAM(0), windows::Win32::Foundation::LPARAM(0));
        let _ = DestroyMenu(menu);
    }
}
