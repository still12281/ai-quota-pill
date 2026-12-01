//! Native Windows 11 Acrylic backdrop window matching Windhawk Dynamic Island.
//! Uses an unowned WS_POPUP window (without WS_EX_LAYERED) with SetWindowCompositionAttribute
//! and CreateRoundRectRgn so DWM acrylic blur clips cleanly to the pill / expanded card silhouette.

use std::ffi::c_void;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateRoundRectRgn, DeleteObject, GetStockObject, SetWindowRgn, BLACK_BRUSH, HBRUSH,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassExW, SetWindowPos, ShowWindow,
    HTTRANSPARENT, MA_NOACTIVATE, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, WM_ERASEBKGND,
    WM_MOUSEACTIVATE, WM_NCHITTEST, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

const BACKDROP_CLASS: &str = "AiQuotaPill.AcrylicBackdrop";

const WCA_TRANSITIONS_FORCEDISABLED: i32 = 3;
const WCA_ACCENT_POLICY: i32 = 19;
const ACCENT_DISABLED: i32 = 0;
const ACCENT_ENABLE_ACRYLICBLURBEHIND: i32 = 4;

#[repr(C)]
struct AccentPolicy {
    accent_state: i32,
    accent_flags: u32,
    gradient_color: u32, // AABBGGRR
    animation_id: i32,
}

#[repr(C)]
struct WindowCompositionAttribData {
    attrib: i32,
    data: *mut c_void,
    size: usize,
}

type SetWindowCompositionAttributeFn =
    unsafe extern "system" fn(HWND, *mut WindowCompositionAttribData) -> BOOL;

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn resolve_set_wca() -> Option<SetWindowCompositionAttributeFn> {
    unsafe {
        let user32_name = to_wide_null("user32.dll");
        let hmod = GetModuleHandleW(PCWSTR(user32_name.as_ptr())).ok()?;
        let proc = GetProcAddress(
            hmod,
            windows::core::PCSTR(b"SetWindowCompositionAttribute\0".as_ptr()),
        )?;
        Some(std::mem::transmute(proc))
    }
}

unsafe extern "system" fn backdrop_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_ERASEBKGND => LRESULT(1),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub struct AcrylicBackdrop {
    hwnd: HWND,
    set_wca: Option<SetWindowCompositionAttributeFn>,
    visible: bool,
    last_x: i32,
    last_y: i32,
    last_w: i32,
    last_h: i32,
    last_radius: i32,
    accent_applied: bool,
}

impl AcrylicBackdrop {
    pub fn create() -> Result<Self, String> {
        unsafe {
            let hinst =
                GetModuleHandleW(PCWSTR::null()).map_err(|e| format!("GetModuleHandleW: {e}"))?;
            let cls_w = to_wide_null(BACKDROP_CLASS);

            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(backdrop_wnd_proc),
                hInstance: hinst.into(),
                hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
                lpszClassName: PCWSTR(cls_w.as_ptr()),
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);

            // Unowned popup without WS_EX_LAYERED so DWM Acrylic works cleanly behind our layered overlay
            let ex_style =
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_TOPMOST;
            let hwnd = CreateWindowExW(
                ex_style,
                PCWSTR(cls_w.as_ptr()),
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                16,
                16,
                None,
                None,
                hinst,
                None,
            )
            .map_err(|e| format!("CreateWindowExW(backdrop): {e}"))?;

            let set_wca = resolve_set_wca();
            if let Some(f) = set_wca {
                let mut disable: BOOL = BOOL(1);
                let mut data = WindowCompositionAttribData {
                    attrib: WCA_TRANSITIONS_FORCEDISABLED,
                    data: &mut disable as *mut BOOL as *mut c_void,
                    size: std::mem::size_of::<BOOL>(),
                };
                let _ = f(hwnd, &mut data);
            }

            Ok(Self {
                hwnd,
                set_wca,
                visible: false,
                last_x: i32::MIN,
                last_y: i32::MIN,
                last_w: 0,
                last_h: 0,
                last_radius: -1,
                accent_applied: false,
            })
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    fn apply_acrylic(&mut self) {
        if self.accent_applied {
            return;
        }
        if let Some(f) = self.set_wca {
            unsafe {
                // Dark graphite acrylic tint matching Windhawk Dynamic Island (#08080A, ~62% tint alpha)
                // Format: 0xAABBGGRR
                let mut policy = AccentPolicy {
                    accent_state: ACCENT_ENABLE_ACRYLICBLURBEHIND,
                    accent_flags: 0x10, // clip to window region
                    gradient_color: 0x9E_0C_0A_0A,
                    animation_id: 0,
                };
                let mut data = WindowCompositionAttribData {
                    attrib: WCA_ACCENT_POLICY,
                    data: &mut policy as *mut AccentPolicy as *mut c_void,
                    size: std::mem::size_of::<AccentPolicy>(),
                };
                let _ = f(self.hwnd, &mut data);
                self.accent_applied = true;
            }
        }
    }

    fn clear_acrylic(&mut self) {
        if !self.accent_applied {
            return;
        }
        if let Some(f) = self.set_wca {
            unsafe {
                let mut policy = AccentPolicy {
                    accent_state: ACCENT_DISABLED,
                    accent_flags: 0,
                    gradient_color: 0,
                    animation_id: 0,
                };
                let mut data = WindowCompositionAttribData {
                    attrib: WCA_ACCENT_POLICY,
                    data: &mut policy as *mut AccentPolicy as *mut c_void,
                    size: std::mem::size_of::<AccentPolicy>(),
                };
                let _ = f(self.hwnd, &mut data);
            }
        }
        self.accent_applied = false;
    }

    /// Keep the acrylic backdrop tightly clipped and placed directly behind `overlay_hwnd`.
    pub fn sync_behind(
        &mut self,
        overlay_hwnd: HWND,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        radius: i32,
    ) {
        if w <= 2 || h <= 2 {
            self.hide();
            return;
        }
        let geom_changed =
            !self.visible || self.last_x != x || self.last_y != y || self.last_w != w || self.last_h != h;
        let rgn_changed = self.last_w != w || self.last_h != h || self.last_radius != radius;

        unsafe {
            if rgn_changed {
                let diam = (radius.max(0) * 2).min(w).min(h);
                let rgn = CreateRoundRectRgn(0, 0, w + 1, h + 1, diam, diam);
                if !rgn.is_invalid() && SetWindowRgn(self.hwnd, rgn, false) == 0 {
                    let _ = DeleteObject(rgn);
                }
                self.last_radius = radius;
            }

            if geom_changed || !self.accent_applied {
                self.apply_acrylic();
                let _ = SetWindowPos(
                    self.hwnd,
                    overlay_hwnd,
                    x,
                    y,
                    w,
                    h,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
                self.last_x = x;
                self.last_y = y;
                self.last_w = w;
                self.last_h = h;
                self.visible = true;
            }
        }
    }

    pub fn hide(&mut self) {
        if self.visible {
            self.clear_acrylic();
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.visible = false;
        }
    }
}

impl Drop for AcrylicBackdrop {
    fn drop(&mut self) {
        self.clear_acrylic();
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}
