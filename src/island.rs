use std::cell::RefCell;
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::{
    SHQueryUserNotificationState, QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowW, GetClassNameW, GetForegroundWindow, GetSystemMetrics,
    GetWindowLongW, GetWindowRect, IsIconic, IsWindow, IsWindowVisible, GWL_STYLE,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WS_CAPTION,
};

#[derive(Debug, Clone, Copy)]
pub struct IslandTarget {
    pub rect: RECT,
    pub from_backdrop: bool,
}

// UTF-16 code units for "DynamicIslandBackdrop" (21 chars) for zero-allocation matching
const BACKDROP_CLASS_UTF16: &[u16] = &[
    b'D' as u16, b'y' as u16, b'n' as u16, b'a' as u16, b'm' as u16, b'i' as u16, b'c' as u16,
    b'I' as u16, b's' as u16, b'l' as u16, b'a' as u16, b'n' as u16, b'd' as u16, b'B' as u16,
    b'a' as u16, b'c' as u16, b'k' as u16, b'd' as u16, b'r' as u16, b'o' as u16, b'p' as u16,
];

const RESCAN_INTERVAL: Duration = Duration::from_millis(1500);

struct BackdropCache {
    hwnds: Vec<HWND>,
    last_enum: Option<Instant>,
}

impl BackdropCache {
    const fn new() -> Self {
        Self {
            hwnds: Vec::new(),
            last_enum: None,
        }
    }
}

thread_local! {
    static BACKDROP_CACHE: RefCell<BackdropCache> = const { RefCell::new(BackdropCache::new()) };
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn get_class_name(hwnd: HWND) -> String {
    unsafe {
        let mut buf = [0u16; 128];
        let len = GetClassNameW(hwnd, &mut buf);
        if len > 0 {
            String::from_utf16_lossy(&buf[..len as usize])
        } else {
            String::new()
        }
    }
}

unsafe extern "system" fn enum_collect_backdrops_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let list = &mut *(lparam.0 as *mut Vec<HWND>);
    let mut buf = [0u16; 32];
    let len = GetClassNameW(hwnd, &mut buf) as usize;
    if len == BACKDROP_CLASS_UTF16.len() && &buf[..len] == BACKDROP_CLASS_UTF16 {
        list.push(hwnd);
    }
    BOOL(1)
}

fn union_visible_rects(hwnds: &[HWND]) -> Option<RECT> {
    let mut found = false;
    let mut union = RECT::default();
    unsafe {
        for &hwnd in hwnds {
            if !IsWindow(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() {
                continue;
            }
            let mut rc = RECT::default();
            if GetWindowRect(hwnd, &mut rc).is_ok() {
                let w = rc.right - rc.left;
                let h = rc.bottom - rc.top;
                if w > 8 && h > 8 {
                    if !found {
                        union = rc;
                        found = true;
                    } else {
                        union.left = union.left.min(rc.left);
                        union.top = union.top.min(rc.top);
                        union.right = union.right.max(rc.right);
                        union.bottom = union.bottom.max(rc.bottom);
                    }
                }
            }
        }
    }
    if found {
        Some(union)
    } else {
        None
    }
}

/// Locate the live Windhawk Dynamic Island visual silhouette with cached `DynamicIslandBackdrop` HWNDs.
/// Fast path queries `IsWindowVisible` + `GetWindowRect` on at most 2 cached HWNDs (< 0.01ms, zero alloc),
/// only refreshing the HWND list via `EnumWindows` when handles become invalid or every 1.5s.
pub fn find_dynamic_island() -> Option<IslandTarget> {
    let now = Instant::now();
    let backdrop_rect = BACKDROP_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();

        // Purge any destroyed HWNDs
        let had_invalid = {
            let before = cache.hwnds.len();
            cache
                .hwnds
                .retain(|&h| !h.0.is_null() && unsafe { IsWindow(h).as_bool() });
            cache.hwnds.len() != before
        };

        let due_rescan = had_invalid
            || cache
                .last_enum
                .map(|t| now.duration_since(t) >= RESCAN_INTERVAL)
                .unwrap_or(true);

        if due_rescan {
            cache.hwnds.clear();
            unsafe {
                let _ = EnumWindows(
                    Some(enum_collect_backdrops_proc),
                    LPARAM(&mut cache.hwnds as *mut Vec<HWND> as isize),
                );
            }
            cache.last_enum = Some(now);
        }

        union_visible_rects(&cache.hwnds)
    });

    if let Some(rect) = backdrop_rect {
        return Some(IslandTarget {
            rect,
            from_backdrop: true,
        });
    }

    // Fallback: check the main island window class when backdrop material is disabled
    unsafe {
        let cls = to_wide_null("Windhawk.DynamicIslandForWindows");
        let Ok(hwnd) = FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null()) else {
            return None;
        };
        if hwnd.0.is_null() || !IsWindowVisible(hwnd).as_bool() {
            return None;
        }
        let mut rc = RECT::default();
        if GetWindowRect(hwnd, &mut rc).is_err() {
            return None;
        }
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        if w <= 16 || h <= 16 {
            return None;
        }

        // Windhawk v1.4.0 uses a fixed ~936x364 transparent stage with kRenderPadX=28, kRenderPadY=22.
        if w > 640 && h > 220 {
            let cx = (rc.left + rc.right) / 2;
            let est_w = 220;
            let est_h = 38;
            let top = rc.top + 22;
            return Some(IslandTarget {
                rect: RECT {
                    left: cx - est_w / 2,
                    top,
                    right: cx + est_w / 2,
                    bottom: top + est_h,
                },
                from_backdrop: false,
            });
        }

        let pad_x = if w > 80 { 28 } else { 0 };
        let pad_y = if h > 60 { 22 } else { 0 };
        Some(IslandTarget {
            rect: RECT {
                left: rc.left + pad_x,
                top: rc.top + pad_y,
                right: rc.right - pad_x,
                bottom: rc.bottom - pad_y,
            },
            from_backdrop: false,
        })
    }
}

pub fn get_primary_work_area() -> RECT {
    unsafe {
        let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            mi.rcWork
        } else {
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1040,
            }
        }
    }
}

pub fn get_monitor_work_area_for_point(x: i32, y: i32) -> RECT {
    unsafe {
        let hmon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            mi.rcWork
        } else {
            get_primary_work_area()
        }
    }
}

pub fn get_dpi_scale_for_point(x: i32, y: i32) -> f32 {
    unsafe {
        let hmon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut dpi_x = 96u32;
        let mut dpi_y = 96u32;
        if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok() && dpi_x >= 72
        {
            (dpi_x as f32 / 96.0).clamp(0.75, 3.0)
        } else {
            1.0
        }
    }
}

pub fn clamp_to_virtual_screen(x: i32, y: i32, w: i32, h: i32) -> (i32, i32) {
    unsafe {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if vw <= 0 || vh <= 0 {
            return (x, y);
        }
        let max_x = (vx + vw - w).max(vx);
        let max_y = (vy + vh - h).max(vy);
        (x.clamp(vx, max_x), y.clamp(vy, max_y))
    }
}

/// Detect fullscreen games, fullscreen videos, and presentation mode.
pub fn is_fullscreen_app_active(own_hwnds: &[HWND]) -> bool {
    unsafe {
        if let Ok(state) = SHQueryUserNotificationState() {
            if state == QUNS_BUSY
                || state == QUNS_RUNNING_D3D_FULL_SCREEN
                || state == QUNS_PRESENTATION_MODE
            {
                return true;
            }
        }

        let fg = GetForegroundWindow();
        if fg.0.is_null() || own_hwnds.contains(&fg) {
            return false;
        }
        if !IsWindowVisible(fg).as_bool() || IsIconic(fg).as_bool() {
            return false;
        }

        let cls = get_class_name(fg);
        if matches!(
            cls.as_str(),
            "Progman"
                | "WorkerW"
                | "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "Windhawk.DynamicIslandForWindows"
                | "DynamicIslandBackdrop"
        ) {
            return false;
        }

        let mut rc = RECT::default();
        if GetWindowRect(fg, &mut rc).is_err() {
            return false;
        }
        let hmon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
            return false;
        }
        let mon = mi.rcMonitor;
        let covers_monitor = rc.left <= mon.left + 2
            && rc.top <= mon.top + 2
            && rc.right >= mon.right - 2
            && rc.bottom >= mon.bottom - 2;
        if !covers_monitor {
            return false;
        }

        let style = GetWindowLongW(fg, GWL_STYLE) as u32;
        let has_caption = (style & WS_CAPTION.0) == WS_CAPTION.0;
        !has_caption || rc.bottom >= mon.bottom
    }
}
