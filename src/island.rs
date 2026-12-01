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
    GetWindowLongW, GetWindowRect, IsIconic, IsWindowVisible, GWL_STYLE, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WS_CAPTION,
};

#[derive(Debug, Clone, Copy)]
pub struct IslandTarget {
    pub rect: RECT,
    pub from_backdrop: bool,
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

struct BackdropEnumState {
    found: bool,
    union: RECT,
}

unsafe extern "system" fn enum_backdrop_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let state = &mut *(lparam.0 as *mut BackdropEnumState);
    if !IsWindowVisible(hwnd).as_bool() {
        return BOOL(1);
    }
    let cls = get_class_name(hwnd);
    if cls != "DynamicIslandBackdrop" {
        return BOOL(1);
    }
    let mut rc = RECT::default();
    if GetWindowRect(hwnd, &mut rc).is_ok() {
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        if w > 8 && h > 8 {
            if !state.found {
                state.union = rc;
                state.found = true;
            } else {
                state.union.left = state.union.left.min(rc.left);
                state.union.top = state.union.top.min(rc.top);
                state.union.right = state.union.right.max(rc.right);
                state.union.bottom = state.union.bottom.max(rc.bottom);
            }
        }
    }
    BOOL(1)
}

/// Locate the live Windhawk Dynamic Island visual silhouette.
/// Priority 1: Visible `DynamicIslandBackdrop` window(s) (exact pill rect, follows expand/collapse).
/// Priority 2: Fallback to `Windhawk.DynamicIslandForWindows` when backdrop material is off.
pub fn find_dynamic_island() -> Option<IslandTarget> {
    unsafe {
        let mut state = BackdropEnumState {
            found: false,
            union: RECT::default(),
        };
        let _ = EnumWindows(
            Some(enum_backdrop_proc),
            LPARAM(&mut state as *mut BackdropEnumState as isize),
        );
        if state.found {
            return Some(IslandTarget {
                rect: state.union,
                from_backdrop: true,
            });
        }

        // Fallback: check the main island window class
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
        // If we detect the fixed stage (width > 640 and height > 220), estimate a compact top-center pill.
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

        // Legacy dynamic-sized stage: strip kRenderPadX=28, kRenderPadY=22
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
        // Fullscreen borderless/video windows either drop WS_CAPTION or cover the taskbar area
        !has_caption || rc.bottom >= mon.bottom
    }
}
