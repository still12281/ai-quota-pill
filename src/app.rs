use crate::backdrop::AcrylicBackdrop;
use crate::config::{
    is_autostart_enabled, set_autostart, AppConfig, DockMode, IslandHiddenBehavior,
};
use crate::island::{
    clamp_to_virtual_screen, find_dynamic_island, get_dpi_scale_for_point,
    get_monitor_work_area_for_point, get_primary_work_area, is_fullscreen_app_active,
};
use crate::models::AppSnapshot;
use crate::providers::{spawn_poller, SharedPollerState};
use crate::renderer::{
    compute_layout, compute_pill_width_dp, CardAction, LayoutGeometry, PillRenderer, PILL_HEIGHT_DP,
};
use crate::tray::{
    dismiss_popup_menu, find_active_popup_menu_rect, show_context_menu, MenuOrigin, TrayIcon,
    CMD_DOCK_FREE, CMD_DOCK_LEFT, CMD_DOCK_RIGHT, CMD_EXIT, CMD_HIDDEN_FALLBACK, CMD_HIDDEN_FOLLOW,
    CMD_REFRESH_NOW, CMD_TOGGLE_ANTIGRAVITY, CMD_TOGGLE_AUTOSTART, CMD_TOGGLE_CLAUDE,
    CMD_TOGGLE_CODEX, CMD_TOGGLE_FULLSCREEN, CMD_TOGGLE_MANUAL_HIDE, WM_TRAY_ICON,
};
use std::cell::RefCell;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, ReleaseCapture, SetCapture, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT,
    MOD_CONTROL, MOD_NOREPEAT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    KillTimer, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassExW, SetTimer,
    SetWindowPos, ShowWindow, TranslateMessage, HWND_TOPMOST, IDC_ARROW, MA_NOACTIVATE, MSG,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, WM_APP, WM_COMMAND,
    WM_DESTROY, WM_HOTKEY, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE,
    WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

const OVERLAY_CLASS: &str = "AiQuotaPill.OverlayWindow";
const MENU_HOST_CLASS: &str = "AiQuotaPill.MenuHost";
const WM_QUOTA_UPDATED: u32 = WM_APP + 201;
const TIMER_TICK_ID: usize = 1;
const HOTKEY_TOGGLE_HIDE_ID: i32 = 1;

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct AppState {
    hwnd: HWND,
    menu_host_hwnd: HWND,
    cfg: AppConfig,
    shared: Arc<SharedPollerState>,
    snapshot: AppSnapshot,
    renderer: PillRenderer,
    pill_backdrop: AcrylicBackdrop,
    card_backdrop: AcrylicBackdrop,
    tray: TrayIcon,

    // Smooth animated anchor position of the collapsed pill (top-left in physical screen px)
    cur_pill_x: f32,
    cur_pill_y: f32,
    pos_initialized: bool,
    collapsed_island_ref_h: i32,

    // Hover / expand animation state
    expand_t: f32,
    hover_raw: bool,
    hover_enter_at: Option<Instant>,
    hover_leave_at: Option<Instant>,
    want_expanded: bool,
    hovered_action: Option<CardAction>,
    last_card_clock_repaint: Instant,

    // Popup context menu auto-dismiss state
    menu_open: bool,
    menu_outside_since: Option<Instant>,

    // Drag state
    dragging: bool,
    drag_moved: bool,
    drag_start_cursor: POINT,
    drag_start_pill: POINT,

    // Visibility & timer pacing
    visible: bool,
    manually_hidden: bool,
    fullscreen_hidden: bool,
    last_fullscreen_check: Instant,
    last_frame_time: Instant,
    timer_ms: u32,
    dirty: bool,
    last_geom: Option<LayoutGeometry>,
    last_win_x: i32,
    last_win_y: i32,
}

thread_local! {
    static APP: RefCell<Option<AppState>> = const { RefCell::new(None) };
}

impl AppState {
    fn set_timer_rate(&mut self, ms: u32) {
        if self.timer_ms != ms {
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_TICK_ID);
                let _ = SetTimer(self.hwnd, TIMER_TICK_ID, ms, None);
            }
            self.timer_ms = ms;
        }
    }

    fn hide_all(&mut self) {
        if self.visible {
            self.pill_backdrop.hide();
            self.card_backdrop.hide();
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.visible = false;
            self.expand_t = 0.0;
            self.want_expanded = false;
            self.hover_raw = false;
            self.hovered_action = None;
        }
    }

    fn update_tray_tooltip(&self) {
        let vis = self.snapshot.visible_providers();
        if vis.is_empty() {
            self.tray
                .update_tooltip("AI Quota Pill · 当前无运行中的 AI 工具");
        } else {
            let parts: Vec<String> = vis
                .iter()
                .map(|p| format!("{} {}", p.kind.display_name(), p.pill_display_text()))
                .collect();
            self.tray
                .update_tooltip(&format!("AI Quota Pill · {}", parts.join(" | ")));
        }
    }

    fn default_top_position(&self, pill_w_px: i32, _pill_h_px: i32, scale: f32) -> (i32, i32) {
        let work = get_primary_work_area();
        let center_x = (work.left + work.right) / 2;
        let x = center_x + (140.0 * scale).round() as i32;
        let y = work.top + (10.0 * scale).round() as i32;
        clamp_to_virtual_screen(x, y, pill_w_px, (PILL_HEIGHT_DP * scale).round() as i32)
    }

    /// Magnetic snap-back: when user drags the pill close to Windhawk Dynamic Island's left/right edge
    /// and releases, automatically re-dock to that side.
    fn try_magnetic_redock(&mut self) -> bool {
        let Some(island) = find_dynamic_island() else {
            return false;
        };
        let irc = island.rect;
        let scale = get_dpi_scale_for_point((irc.left + irc.right) / 2, irc.top);
        let pill_w_px = self
            .last_geom
            .map(|g| g.pill_local_px.right - g.pill_local_px.left)
            .unwrap_or((compute_pill_width_dp(&self.snapshot) * scale).round() as i32);

        let pill_left = self.cur_pill_x.round() as i32;
        let pill_right = pill_left + pill_w_px;
        let pill_top = self.cur_pill_y.round() as i32;

        let snap_x = (48.0 * scale).round() as i32;
        let snap_y = (56.0 * scale).round() as i32;
        if (pill_top - irc.top).abs() > snap_y {
            return false;
        }

        let dist_left = (pill_right - irc.left).abs();
        let dist_right = (pill_left - irc.right).abs();

        if dist_left <= snap_x && dist_left <= dist_right {
            self.cfg.dock_mode = DockMode::IslandLeft;
            let _ = self.cfg.save();
            return true;
        }
        if dist_right <= snap_x {
            self.cfg.dock_mode = DockMode::IslandRight;
            let _ = self.cfg.save();
            return true;
        }
        false
    }

    fn collapse_card_immediately(&mut self) {
        self.want_expanded = false;
        self.hover_raw = false;
        self.hover_enter_at = None;
        self.hover_leave_at = None;
        self.hovered_action = None;
        if self.expand_t > 0.001 {
            self.expand_t = 0.0;
            self.card_backdrop.hide();
            self.dirty = true;
        }
    }

    fn tick(&mut self) {
        let now = Instant::now();
        let dt = now
            .duration_since(self.last_frame_time)
            .as_secs_f32()
            .clamp(0.001, 0.1);
        self.last_frame_time = now;

        // 0. While context menu is open, auto-dismiss if cursor moves well outside the menu
        if self.menu_open {
            let mut cursor = POINT::default();
            if unsafe { GetCursorPos(&mut cursor).is_ok() } {
                if let Some(mrc) = find_active_popup_menu_rect() {
                    let margin = 64;
                    let near_menu = cursor.x >= mrc.left - margin
                        && cursor.x <= mrc.right + margin
                        && cursor.y >= mrc.top - margin
                        && cursor.y <= mrc.bottom + margin;
                    if near_menu {
                        self.menu_outside_since = None;
                    } else if let Some(since) = self.menu_outside_since {
                        if now.duration_since(since).as_millis() >= 240 {
                            self.menu_outside_since = None;
                            dismiss_popup_menu();
                        }
                    } else {
                        self.menu_outside_since = Some(now);
                    }
                }
            }
            self.set_timer_rate(40);
            return;
        }

        // 1. Hide completely when user manually toggled hide or no enabled AI client is running
        if self.manually_hidden || self.snapshot.visible_providers().is_empty() {
            self.hide_all();
            self.set_timer_rate(400);
            return;
        }

        // 2. Periodic fullscreen detection (every 350ms)
        if self.cfg.hide_on_fullscreen {
            if now.duration_since(self.last_fullscreen_check).as_millis() >= 350 {
                let own = [
                    self.hwnd,
                    self.pill_backdrop.hwnd(),
                    self.card_backdrop.hwnd(),
                ];
                self.fullscreen_hidden = is_fullscreen_app_active(&own);
                self.last_fullscreen_check = now;
            }
            if self.fullscreen_hidden {
                self.hide_all();
                self.set_timer_rate(350);
                return;
            }
        } else {
            self.fullscreen_hidden = false;
        }

        // 3. Resolve target pill position & monitor DPI
        let probe_x = if self.pos_initialized {
            self.cur_pill_x.round() as i32
        } else {
            self.cfg.free_x.unwrap_or(960)
        };
        let probe_y = if self.pos_initialized {
            self.cur_pill_y.round() as i32
        } else {
            self.cfg.free_y.unwrap_or(10)
        };
        let mut scale = get_dpi_scale_for_point(probe_x, probe_y);
        let pill_w_dp = compute_pill_width_dp(&self.snapshot);
        let mut pill_w_px = (pill_w_dp * scale).round() as i32;
        let mut pill_h_px = (PILL_HEIGHT_DP * scale).round() as i32;

        let mut target_x: i32;
        let mut target_y: i32;
        let mut tracking_island = false;

        if self.dragging {
            target_x = self.cur_pill_x.round() as i32;
            target_y = self.cur_pill_y.round() as i32;
        } else {
            match self.cfg.dock_mode {
                DockMode::Free => {
                    let (fx, fy) = match (self.cfg.free_x, self.cfg.free_y) {
                        (Some(x), Some(y)) => clamp_to_virtual_screen(x, y, pill_w_px, pill_h_px),
                        _ => self.default_top_position(pill_w_px, pill_h_px, scale),
                    };
                    target_x = fx;
                    target_y = fy;
                }
                DockMode::IslandLeft | DockMode::IslandRight => {
                    if let Some(island) = find_dynamic_island() {
                        tracking_island = true;
                        let irc = island.rect;
                        let island_cx = (irc.left + irc.right) / 2;
                        let island_top = irc.top;
                        scale = get_dpi_scale_for_point(island_cx, island_top);
                        pill_w_px = (pill_w_dp * scale).round() as i32;
                        pill_h_px = (PILL_HEIGHT_DP * scale).round() as i32;

                        let island_h = irc.bottom - irc.top;
                        if island_h > 16 && island_h <= (62.0 * scale).round() as i32 {
                            self.collapsed_island_ref_h = island_h;
                        }
                        let ref_h = if self.collapsed_island_ref_h > 0 {
                            self.collapsed_island_ref_h.min(island_h)
                        } else {
                            island_h.min((44.0 * scale).round() as i32)
                        };

                        let gap = (self.cfg.dock_gap_px.max(2) as f32 * scale).round() as i32;
                        target_x = if self.cfg.dock_mode == DockMode::IslandLeft {
                            irc.left - gap - pill_w_px
                        } else {
                            irc.right + gap
                        };
                        target_y = irc.top + (ref_h - pill_h_px) / 2;

                        let work = get_monitor_work_area_for_point(island_cx, island_top);
                        target_x = target_x
                            .clamp(work.left + 4, (work.right - pill_w_px - 4).max(work.left));
                        target_y = target_y
                            .clamp(work.top + 2, (work.bottom - pill_h_px - 4).max(work.top));
                    } else {
                        match self.cfg.island_hidden_behavior {
                            IslandHiddenBehavior::FollowHide => {
                                self.hide_all();
                                self.set_timer_rate(120);
                                return;
                            }
                            IslandHiddenBehavior::FallbackTop => {
                                let (fx, fy) = match (self.cfg.free_x, self.cfg.free_y) {
                                    (Some(x), Some(y)) => {
                                        clamp_to_virtual_screen(x, y, pill_w_px, pill_h_px)
                                    }
                                    _ => self.default_top_position(pill_w_px, pill_h_px, scale),
                                };
                                target_x = fx;
                                target_y = fy;
                            }
                        }
                    }
                }
            }
        }

        // 4. Smooth exponential interpolation for buttery high-refresh docking avoidance
        let mut animating_pos = false;
        if !self.pos_initialized || self.dragging {
            self.cur_pill_x = target_x as f32;
            self.cur_pill_y = target_y as f32;
            self.pos_initialized = true;
            self.dirty = true;
        } else {
            let dx = target_x as f32 - self.cur_pill_x;
            let dy = target_y as f32 - self.cur_pill_y;
            if dx.abs() > 0.35 || dy.abs() > 0.35 {
                let alpha = 1.0 - (-dt * 24.0).exp();
                self.cur_pill_x += dx * alpha;
                self.cur_pill_y += dy * alpha;
                animating_pos = true;
                self.dirty = true;
            } else if (self.cur_pill_x - target_x as f32).abs() > 0.01
                || (self.cur_pill_y - target_y as f32).abs() > 0.01
            {
                self.cur_pill_x = target_x as f32;
                self.cur_pill_y = target_y as f32;
                self.dirty = true;
            }
        }

        // 5. Hover hit-test & interactive footer button hover state
        let mut cursor = POINT::default();
        let cursor_ok = unsafe { GetCursorPos(&mut cursor).is_ok() };
        let mut new_hovered_action = None;
        let inside = if !self.dragging && cursor_ok && self.visible {
            if let Some(ref g) = self.last_geom {
                let lx = cursor.x - self.last_win_x;
                let ly = cursor.y - self.last_win_y;
                let in_pill = lx >= g.pill_local_px.left - 2
                    && lx <= g.pill_local_px.right + 2
                    && ly >= g.pill_local_px.top - 2
                    && ly <= g.pill_local_px.bottom + 8;
                let in_card = self.expand_t > 0.05
                    && lx >= g.card_local_px.left - 2
                    && lx <= g.card_local_px.right + 2
                    && ly >= g.pill_local_px.bottom - 2
                    && ly <= g.card_local_px.bottom + 4;
                if in_card && self.expand_t > 0.75 {
                    new_hovered_action = g.actions_local_px.hit_test(lx, ly);
                }
                in_pill || in_card
            } else {
                false
            }
        } else {
            false
        };

        if new_hovered_action != self.hovered_action {
            self.hovered_action = new_hovered_action;
            self.dirty = true;
        }

        if inside != self.hover_raw {
            self.hover_raw = inside;
            self.dirty = true;
            if inside {
                self.hover_enter_at = Some(now);
                self.hover_leave_at = None;
            } else {
                self.hover_leave_at = Some(now);
                self.hover_enter_at = None;
            }
        }

        let prev_want_expanded = self.want_expanded;
        if self.dragging {
            self.want_expanded = false;
        } else if self.hover_raw {
            if let Some(t0) = self.hover_enter_at {
                if now.duration_since(t0).as_millis() >= 85 {
                    self.want_expanded = true;
                }
            }
        } else if let Some(t0) = self.hover_leave_at {
            if now.duration_since(t0).as_millis() >= 220 {
                self.want_expanded = false;
            }
        }

        // Trigger instant local/loopback refresh when the card opens so numbers are always fresh
        if self.want_expanded && !prev_want_expanded {
            self.shared.trigger_fast_local_refresh();
            self.last_card_clock_repaint = now;
        }

        // While card is open, repaint once per second to keep "X秒前刷新" and countdown live
        if self.expand_t > 0.5 && now.duration_since(self.last_card_clock_repaint).as_millis() >= 1000
        {
            self.last_card_clock_repaint = now;
            self.dirty = true;
        }

        let target_expand = if self.want_expanded { 1.0 } else { 0.0 };
        let mut animating_expand = false;
        let ediff = target_expand - self.expand_t;
        if ediff.abs() > 0.005 {
            let speed = if self.want_expanded { 18.0 } else { 22.0 };
            self.expand_t += ediff * (1.0 - (-dt * speed).exp());
            animating_expand = true;
            self.dirty = true;
        } else if (self.expand_t - target_expand).abs() > 0.0001 {
            self.expand_t = target_expand;
            self.dirty = true;
        }

        // 6. Compute geometry and keep card within monitor bounds
        let pill_x_px = self.cur_pill_x.round() as i32;
        let pill_y_px = self.cur_pill_y.round() as i32;
        let work = get_monitor_work_area_for_point(pill_x_px + pill_w_px / 2, pill_y_px);
        let card_w_px = (crate::renderer::CARD_WIDTH_DP * scale).round() as i32;
        let align_right = (pill_x_px + card_w_px) > (work.right - 8);

        let geom = compute_layout(&self.snapshot, scale, self.expand_t, align_right);
        let win_x = pill_x_px - geom.pill_local_px.left;
        let win_y = pill_y_px - geom.pill_local_px.top;

        let need_render = self.dirty
            || !self.visible
            || win_x != self.last_win_x
            || win_y != self.last_win_y
            || self
                .last_geom
                .map(|g| g.total_w_px != geom.total_w_px || g.total_h_px != geom.total_h_px)
                .unwrap_or(true);

        if need_render {
            if !self.visible {
                unsafe {
                    let _ = SetWindowPos(
                        self.hwnd,
                        HWND_TOPMOST,
                        win_x,
                        win_y,
                        geom.total_w_px,
                        geom.total_h_px,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                }
                self.visible = true;
            }

            let _ = self.renderer.render_to_layered_window(
                self.hwnd,
                win_x,
                win_y,
                &geom,
                &self.snapshot,
                self.cfg.dock_mode,
                self.expand_t,
                self.hover_raw || self.expand_t > 0.05,
                self.hovered_action,
            );

            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                );
            }

            self.pill_backdrop.sync_behind(
                self.hwnd,
                win_x + geom.pill_local_px.left,
                win_y + geom.pill_local_px.top,
                geom.pill_local_px.right - geom.pill_local_px.left,
                geom.pill_local_px.bottom - geom.pill_local_px.top,
                geom.pill_radius_px,
            );

            if self.expand_t > 0.03 && geom.card_local_px.bottom > geom.card_local_px.top + 4 {
                self.card_backdrop.sync_behind(
                    self.hwnd,
                    win_x + geom.card_local_px.left,
                    win_y + geom.card_local_px.top,
                    geom.card_local_px.right - geom.card_local_px.left,
                    geom.card_local_px.bottom - geom.card_local_px.top,
                    geom.card_radius_px,
                );
            } else {
                self.card_backdrop.hide();
            }

            self.last_geom = Some(geom);
            self.last_win_x = win_x;
            self.last_win_y = win_y;
            self.dirty = false;
        }

        // 7. Adaptive timer pacing (idle dock sleeps at 50ms checking cached HWNDs; wakes to 8ms / ~120Hz on 1px change)
        let hover_pending = self.hover_enter_at.is_some() || self.hover_leave_at.is_some();
        let next_ms = if animating_pos || animating_expand || self.dragging {
            8
        } else if self.hover_raw || hover_pending {
            24
        } else if tracking_island {
            50
        } else if self.cfg.dock_mode != DockMode::Free {
            160
        } else {
            200
        };
        self.set_timer_rate(next_ms);
    }

    fn handle_command(&mut self, cmd: usize) -> bool {
        let mut cfg_changed = false;
        match cmd {
            CMD_DOCK_FREE => {
                self.cfg.dock_mode = DockMode::Free;
                if self.pos_initialized {
                    self.cfg.free_x = Some(self.cur_pill_x.round() as i32);
                    self.cfg.free_y = Some(self.cur_pill_y.round() as i32);
                }
                cfg_changed = true;
            }
            CMD_DOCK_LEFT => {
                self.cfg.dock_mode = DockMode::IslandLeft;
                cfg_changed = true;
            }
            CMD_DOCK_RIGHT => {
                self.cfg.dock_mode = DockMode::IslandRight;
                cfg_changed = true;
            }
            CMD_HIDDEN_FALLBACK => {
                self.cfg.island_hidden_behavior = IslandHiddenBehavior::FallbackTop;
                cfg_changed = true;
            }
            CMD_HIDDEN_FOLLOW => {
                self.cfg.island_hidden_behavior = IslandHiddenBehavior::FollowHide;
                cfg_changed = true;
            }
            CMD_TOGGLE_CODEX => {
                self.cfg.enable_codex = !self.cfg.enable_codex;
                cfg_changed = true;
            }
            CMD_TOGGLE_ANTIGRAVITY => {
                self.cfg.enable_antigravity = !self.cfg.enable_antigravity;
                cfg_changed = true;
            }
            CMD_TOGGLE_CLAUDE => {
                self.cfg.enable_claude = !self.cfg.enable_claude;
                cfg_changed = true;
            }
            CMD_TOGGLE_FULLSCREEN => {
                self.cfg.hide_on_fullscreen = !self.cfg.hide_on_fullscreen;
                cfg_changed = true;
            }
            CMD_TOGGLE_AUTOSTART => {
                let currently = is_autostart_enabled();
                let _ = set_autostart(!currently);
            }
            CMD_TOGGLE_MANUAL_HIDE => {
                self.manually_hidden = !self.manually_hidden;
                if self.manually_hidden {
                    self.hide_all();
                } else {
                    self.dirty = true;
                    self.tick();
                }
            }
            CMD_REFRESH_NOW => {
                self.shared.trigger_refresh();
            }
            CMD_EXIT => {
                self.shared.stop.store(true, Ordering::SeqCst);
                return true;
            }
            _ => {}
        }

        if cfg_changed {
            let _ = self.cfg.save();
            self.shared.update_config(self.cfg.clone());
            self.dirty = true;
            self.tick();
        }
        false
    }
}

unsafe extern "system" fn menu_host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_COMMAND {
        let main_hwnd = APP.with(|cell| {
            cell.try_borrow()
                .ok()
                .and_then(|g| g.as_ref().map(|a| a.hwnd))
        });
        if let Some(mh) = main_hwnd {
            let _ = PostMessageW(mh, WM_COMMAND, wparam, lparam);
        }
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn open_popup_menu(origin: MenuOrigin) {
    let menu_ctx = APP.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            if let Some(ref mut app) = *guard {
                // Immediately collapse the hover card so it never lingers behind the context menu
                app.collapse_card_immediately();
                if app.visible && app.dirty {
                    app.tick();
                }
                app.menu_open = true;
                app.menu_outside_since = None;
                app.set_timer_rate(40);
                return Some((app.menu_host_hwnd, app.cfg.clone(), app.manually_hidden));
            }
        }
        None
    });

    if let Some((host, cfg, manually_hidden)) = menu_ctx {
        show_context_menu(host, &cfg, manually_hidden, origin);
        APP.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                if let Some(ref mut app) = *guard {
                    app.menu_open = false;
                    app.menu_outside_since = None;
                    app.dirty = true;
                    app.tick();
                }
            }
        });
    }
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_TIMER => {
            APP.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(ref mut app) = *guard {
                        app.tick();
                    }
                }
            });
            return LRESULT(0);
        }
        WM_QUOTA_UPDATED => {
            APP.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(ref mut app) = *guard {
                        app.snapshot = app.shared.latest_snapshot();
                        app.update_tray_tooltip();
                        app.dirty = true;
                        app.tick();
                    }
                }
            });
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            APP.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(ref mut app) = *guard {
                        let mut pt = POINT::default();
                        let _ = GetCursorPos(&mut pt);
                        let lx = pt.x - app.last_win_x;
                        let ly = pt.y - app.last_win_y;

                        // Check interactive card footer buttons first
                        if app.expand_t > 0.75 {
                            if let Some(ref g) = app.last_geom {
                                if let Some(action) = g.actions_local_px.hit_test(lx, ly) {
                                    match action {
                                        CardAction::DockLeft => {
                                            app.handle_command(CMD_DOCK_LEFT);
                                        }
                                        CardAction::DockRight => {
                                            app.handle_command(CMD_DOCK_RIGHT);
                                        }
                                        CardAction::RefreshNow => {
                                            app.handle_command(CMD_REFRESH_NOW);
                                        }
                                    }
                                    return;
                                }
                            }
                        }

                        // Only begin dragging from the top pill area
                        let on_pill = app
                            .last_geom
                            .map(|g| {
                                lx >= g.pill_local_px.left
                                    && lx <= g.pill_local_px.right
                                    && ly >= g.pill_local_px.top
                                    && ly <= g.pill_local_px.bottom
                            })
                            .unwrap_or(true);
                        if on_pill {
                            app.dragging = true;
                            app.drag_moved = false;
                            app.want_expanded = false;
                            app.drag_start_cursor = pt;
                            app.drag_start_pill = POINT {
                                x: app.cur_pill_x.round() as i32,
                                y: app.cur_pill_y.round() as i32,
                            };
                            SetCapture(hwnd);
                        }
                    }
                }
            });
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            APP.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(ref mut app) = *guard {
                        if app.dragging {
                            let mut pt = POINT::default();
                            if GetCursorPos(&mut pt).is_ok() {
                                let dx = pt.x - app.drag_start_cursor.x;
                                let dy = pt.y - app.drag_start_cursor.y;
                                if dx.abs() > 5 || dy.abs() > 5 {
                                    app.drag_moved = true;
                                    if app.cfg.dock_mode != DockMode::Free {
                                        app.cfg.dock_mode = DockMode::Free;
                                    }
                                }
                                if app.drag_moved {
                                    let w = app
                                        .last_geom
                                        .map(|g| g.pill_local_px.right - g.pill_local_px.left)
                                        .unwrap_or(140);
                                    let h = app
                                        .last_geom
                                        .map(|g| g.pill_local_px.bottom - g.pill_local_px.top)
                                        .unwrap_or(36);
                                    let (nx, ny) = clamp_to_virtual_screen(
                                        app.drag_start_pill.x + dx,
                                        app.drag_start_pill.y + dy,
                                        w,
                                        h,
                                    );
                                    app.cur_pill_x = nx as f32;
                                    app.cur_pill_y = ny as f32;
                                    app.dirty = true;
                                    app.tick();
                                }
                            }
                        } else {
                            app.tick();
                        }
                    }
                }
            });
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let mut should_release = false;
            APP.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(ref mut app) = *guard {
                        if app.dragging {
                            should_release = true;
                            app.dragging = false;
                            if app.drag_moved {
                                // Magnetic snap-back if dropped near Windhawk Dynamic Island edge
                                if !app.try_magnetic_redock() {
                                    app.cfg.free_x = Some(app.cur_pill_x.round() as i32);
                                    app.cfg.free_y = Some(app.cur_pill_y.round() as i32);
                                    let _ = app.cfg.save();
                                }
                            }
                            app.dirty = true;
                            app.tick();
                        }
                    }
                }
            });
            if should_release {
                let _ = ReleaseCapture();
            }
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            open_popup_menu(MenuOrigin::Pill);
            return LRESULT(0);
        }
        WM_TRAY_ICON => {
            let mouse_msg = (lparam.0 & 0xFFFF) as u32;
            if mouse_msg == WM_RBUTTONUP {
                open_popup_menu(MenuOrigin::Tray);
            } else if mouse_msg == WM_LBUTTONUP {
                APP.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(ref mut app) = *guard {
                            app.handle_command(CMD_TOGGLE_MANUAL_HIDE);
                        }
                    }
                });
            }
            return LRESULT(0);
        }
        WM_HOTKEY => {
            if wparam.0 as i32 == HOTKEY_TOGGLE_HIDE_ID {
                APP.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(ref mut app) = *guard {
                            app.handle_command(CMD_TOGGLE_MANUAL_HIDE);
                        }
                    }
                });
            }
            return LRESULT(0);
        }
        WM_COMMAND => {
            let cmd = (wparam.0 & 0xFFFF) as usize;
            let should_destroy = APP.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(ref mut app) = *guard {
                        return app.handle_command(cmd);
                    }
                }
                false
            });
            if should_destroy {
                let _ = DestroyWindow(hwnd);
            }
            return LRESULT(0);
        }
        WM_DESTROY => {
            let _ = UnregisterHotKey(hwnd, HOTKEY_TOGGLE_HIDE_ID);
            let _ = KillTimer(hwnd, TIMER_TICK_ID);
            let menu_host = APP.with(|cell| {
                cell.try_borrow_mut()
                    .ok()
                    .and_then(|mut g| g.take().map(|a| a.menu_host_hwnd))
            });
            if let Some(mh) = menu_host {
                if !mh.0.is_null() {
                    let _ = DestroyWindow(mh);
                }
            }
            PostQuitMessage(0);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

pub fn run_gui(smoke_test_ms: Option<u64>) -> Result<(), String> {
    unsafe {
        let hinst =
            GetModuleHandleW(PCWSTR::null()).map_err(|e| format!("GetModuleHandleW: {e}"))?;
        let cls_w = to_wide_null(OVERLAY_CLASS);
        let title_w = to_wide_null("AI Quota Pill");

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(overlay_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(cls_w.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);

        let ex_style = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST;
        let hwnd = CreateWindowExW(
            ex_style,
            PCWSTR(cls_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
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
        .map_err(|e| format!("CreateWindowExW(overlay): {e}"))?;

        let menu_cls_w = to_wide_null(MENU_HOST_CLASS);
        let menu_wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(menu_host_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(menu_cls_w.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassExW(&menu_wc);

        // Hidden activatable host window (without WS_EX_NOACTIVATE) so Win32 context menu
        // dismisses immediately on any outside click, focus change, or Esc key.
        let menu_host_hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            PCWSTR(menu_cls_w.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            hinst,
            None,
        )
        .map_err(|e| format!("CreateWindowExW(menu_host): {e}"))?;

        // Global quick hide/show hotkey: Ctrl + Alt + Q
        let _ = RegisterHotKey(
            hwnd,
            HOTKEY_TOGGLE_HIDE_ID,
            HOT_KEY_MODIFIERS(MOD_CONTROL.0 | MOD_ALT.0 | MOD_NOREPEAT.0),
            b'Q' as u32,
        );

        let cfg = AppConfig::load();
        let shared = SharedPollerState::new(cfg.clone());
        let renderer = PillRenderer::new()?;
        let pill_backdrop = AcrylicBackdrop::create()?;
        let card_backdrop = AcrylicBackdrop::create()?;
        let tray = TrayIcon::new(hwnd);

        let initial_snap = shared.latest_snapshot();
        let state = AppState {
            hwnd,
            menu_host_hwnd,
            cfg,
            shared: shared.clone(),
            snapshot: initial_snap,
            renderer,
            pill_backdrop,
            card_backdrop,
            tray,
            cur_pill_x: 0.0,
            cur_pill_y: 0.0,
            pos_initialized: false,
            collapsed_island_ref_h: 0,
            expand_t: 0.0,
            hover_raw: false,
            hover_enter_at: None,
            hover_leave_at: None,
            want_expanded: false,
            hovered_action: None,
            last_card_clock_repaint: Instant::now(),
            menu_open: false,
            menu_outside_since: None,
            dragging: false,
            drag_moved: false,
            drag_start_cursor: POINT::default(),
            drag_start_pill: POINT::default(),
            visible: false,
            manually_hidden: false,
            fullscreen_hidden: false,
            last_fullscreen_check: Instant::now(),
            last_frame_time: Instant::now(),
            timer_ms: 0,
            dirty: true,
            last_geom: None,
            last_win_x: 0,
            last_win_y: 0,
        };

        APP.with(|cell| {
            *cell.borrow_mut() = Some(state);
        });

        let hwnd_raw = hwnd.0 as isize;
        let poller = spawn_poller(shared.clone(), move || {
            let h = HWND(hwnd_raw as *mut std::ffi::c_void);
            let _ = PostMessageW(h, WM_QUOTA_UPDATED, WPARAM(0), LPARAM(0));
        });

        APP.with(|cell| {
            if let Some(ref mut app) = *cell.borrow_mut() {
                app.set_timer_rate(33);
                app.tick();
            }
        });

        if let Some(ms) = smoke_test_ms {
            let shared_stop = shared.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(ms));
                shared_stop.stop.store(true, Ordering::SeqCst);
                let h = HWND(hwnd_raw as *mut std::ffi::c_void);
                let _ = PostMessageW(h, WM_COMMAND, WPARAM(CMD_EXIT), LPARAM(0));
            });
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        shared.stop.store(true, Ordering::SeqCst);
        let _ = poller.join();
        Ok(())
    }
}
