use crate::config::DockMode;
use crate::icons::{load_native_brand_icon, DecodedIcon};
use crate::models::{
    format_countdown, format_relative_age, usage_color_rgb, AppSnapshot, ProviderKind,
    ProviderSnapshot,
};
use chrono::Utc;
use std::f32::consts::PI;
use std::ffi::c_void;
use std::path::PathBuf;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{POINT, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_PIXEL_FORMAT,
    D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1DCRenderTarget, ID2D1Factory, ID2D1SolidColorBrush,
    ID2D1StrokeStyle, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_LARGE,
    D2D1_ARC_SIZE_SMALL, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES,
    D2D1_CAP_STYLE_ROUND, D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_QUADRATIC_BEZIER_SEGMENT, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
    D2D1_STROKE_STYLE_PROPERTIES, D2D1_SWEEP_DIRECTION_CLOCKWISE,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP,
    HDC,
};
use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

pub const PILL_HEIGHT_DP: f32 = 36.0;
pub const PILL_RADIUS_DP: f32 = 18.0;
pub const CARD_GAP_DP: f32 = 6.0;
pub const CARD_WIDTH_DP: f32 = 314.0;
pub const CARD_RADIUS_DP: f32 = 14.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardAction {
    DockLeft,
    DockRight,
    RefreshNow,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CardActionRects {
    pub dock_left: RECT,
    pub dock_right: RECT,
    pub refresh: RECT,
}

impl CardActionRects {
    pub fn hit_test(&self, lx: i32, ly: i32) -> Option<CardAction> {
        let contains = |r: &RECT| lx >= r.left && lx <= r.right && ly >= r.top && ly <= r.bottom;
        if contains(&self.dock_left) {
            Some(CardAction::DockLeft)
        } else if contains(&self.dock_right) {
            Some(CardAction::DockRight)
        } else if contains(&self.refresh) {
            Some(CardAction::RefreshNow)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct LayoutGeometry {
    pub scale: f32,
    pub total_w_px: i32,
    pub total_h_px: i32,
    /// Pill rect in window-local physical pixels
    pub pill_local_px: RECT,
    pub pill_radius_px: i32,
    /// Card rect in window-local physical pixels (valid when expand_t > 0.01)
    pub card_local_px: RECT,
    pub card_radius_px: i32,
    /// Interactive footer action buttons inside the expanded card
    pub actions_local_px: CardActionRects,
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn rgba(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

fn provider_idx(kind: ProviderKind) -> usize {
    match kind {
        ProviderKind::Codex => 0,
        ProviderKind::Antigravity => 1,
        ProviderKind::Claude => 2,
    }
}

fn estimate_item_width_dp(p: &ProviderSnapshot) -> f32 {
    let text = p.pill_display_text();
    // Icon (15) + gap (6) + text + gap (6) + ring (14) + side padding (16)
    let text_w = (text.chars().count() as f32 * 7.6).max(24.0);
    15.0 + 6.0 + text_w + 6.0 + 14.0 + 16.0
}

pub fn compute_pill_width_dp(snapshot: &AppSnapshot) -> f32 {
    let visible = snapshot.visible_providers();
    if visible.is_empty() {
        return 0.0;
    }
    let items_sum: f32 = visible.iter().map(|p| estimate_item_width_dp(p)).sum();
    let dividers = (visible.len().saturating_sub(1) as f32) * 8.0;
    (items_sum + dividers + 12.0).max(90.0)
}

pub fn compute_card_height_dp(snapshot: &AppSnapshot) -> f32 {
    let visible = snapshot.visible_providers();
    if visible.is_empty() {
        return 0.0;
    }
    // Header (30) + footer action buttons (34) + vertical padding (16)
    let mut h = 30.0 + 34.0 + 14.0;
    for (idx, p) in visible.iter().enumerate() {
        if idx > 0 {
            h += 8.0;
        }
        // Section card padding + title row
        let mut sec_h = 34.0;
        if !p.windows.is_empty() {
            sec_h += p.windows.len() as f32 * 34.0;
        }
        if !p.local_metrics.is_empty() {
            sec_h += p.local_metrics.len() as f32 * 18.0 + 4.0;
        }
        if p.status_note.is_some() {
            sec_h += 17.0;
        }
        if p.windows.is_empty() && p.local_metrics.is_empty() && p.status_note.is_none() {
            sec_h += 18.0;
        }
        h += sec_h + 6.0;
    }
    h.min(560.0)
}

pub fn compute_layout(
    snapshot: &AppSnapshot,
    scale: f32,
    expand_t: f32,
    align_card_right: bool,
) -> LayoutGeometry {
    let pill_w_dp = compute_pill_width_dp(snapshot);
    let pill_h_dp = PILL_HEIGHT_DP;
    let card_full_h_dp = compute_card_height_dp(snapshot);
    let t = expand_t.clamp(0.0, 1.0);

    let pill_w_px = (pill_w_dp * scale).round() as i32;
    let pill_h_px = (pill_h_dp * scale).round() as i32;
    let pill_r_px = (PILL_RADIUS_DP * scale).round() as i32;

    if t <= 0.005 {
        return LayoutGeometry {
            scale,
            total_w_px: pill_w_px.max(2),
            total_h_px: pill_h_px.max(2),
            pill_local_px: RECT {
                left: 0,
                top: 0,
                right: pill_w_px,
                bottom: pill_h_px,
            },
            pill_radius_px: pill_r_px,
            card_local_px: RECT::default(),
            card_radius_px: 0,
            actions_local_px: CardActionRects::default(),
        };
    }

    let card_w_dp = CARD_WIDTH_DP.max(pill_w_dp);
    let card_w_px = (card_w_dp * scale).round() as i32;
    let card_cur_h_px = ((card_full_h_dp * (0.25 + 0.75 * t)) * scale).round() as i32;
    let card_gap_px = (CARD_GAP_DP * scale).round() as i32;
    let card_r_px = (CARD_RADIUS_DP * scale).round() as i32;

    let total_w_px = pill_w_px.max(card_w_px);
    let total_h_px = pill_h_px + card_gap_px + card_cur_h_px;

    let pill_left = if align_card_right {
        total_w_px - pill_w_px
    } else {
        0
    };
    let card_left = if align_card_right {
        total_w_px - card_w_px
    } else {
        0
    };
    let card_top = pill_h_px + card_gap_px;
    let card_bottom = card_top + card_cur_h_px;

    // Footer action buttons: 3 evenly spaced pills inside the card bottom strip
    let mut actions = CardActionRects::default();
    if t > 0.75 {
        let pad_px = (12.0 * scale).round() as i32;
        let gap_px = (6.0 * scale).round() as i32;
        let btn_h = (22.0 * scale).round() as i32;
        let btn_bottom = card_bottom - (9.0 * scale).round() as i32;
        let btn_top = btn_bottom - btn_h;
        let inner_w = card_w_px - pad_px * 2;
        let btn_w = (inner_w - gap_px * 2) / 3;
        let x0 = card_left + pad_px;
        let x1 = x0 + btn_w + gap_px;
        let x2 = x1 + btn_w + gap_px;
        actions = CardActionRects {
            dock_left: RECT {
                left: x0,
                top: btn_top,
                right: x0 + btn_w,
                bottom: btn_bottom,
            },
            dock_right: RECT {
                left: x1,
                top: btn_top,
                right: x1 + btn_w,
                bottom: btn_bottom,
            },
            refresh: RECT {
                left: x2,
                top: btn_top,
                right: card_left + card_w_px - pad_px,
                bottom: btn_bottom,
            },
        };
    }

    LayoutGeometry {
        scale,
        total_w_px,
        total_h_px,
        pill_local_px: RECT {
            left: pill_left,
            top: 0,
            right: pill_left + pill_w_px,
            bottom: pill_h_px,
        },
        pill_radius_px: pill_r_px,
        card_local_px: RECT {
            left: card_left,
            top: card_top,
            right: card_left + card_w_px,
            bottom: card_bottom,
        },
        card_radius_px: card_r_px,
        actions_local_px: actions,
    }
}

pub struct PillRenderer {
    d2d_factory: ID2D1Factory,
    _dwrite_factory: IDWriteFactory,
    dc_target: ID2D1DCRenderTarget,
    round_stroke: ID2D1StrokeStyle,
    fmt_pill: IDWriteTextFormat,
    fmt_title: IDWriteTextFormat,
    fmt_section: IDWriteTextFormat,
    fmt_body: IDWriteTextFormat,
    fmt_body_right: IDWriteTextFormat,
    fmt_small: IDWriteTextFormat,
    fmt_small_right: IDWriteTextFormat,
    fmt_badge: IDWriteTextFormat,
    fmt_btn: IDWriteTextFormat,
    icon_bitmaps: [Option<ID2D1Bitmap>; 3],
    icon_source_paths: [Option<PathBuf>; 3],
    icon_attempted: [bool; 3],
    mem_dc: HDC,
    bitmap: HBITMAP,
    buf_w: i32,
    buf_h: i32,
}

impl PillRenderer {
    pub fn new() -> Result<Self, String> {
        unsafe {
            let d2d_factory: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                    .map_err(|e| format!("D2D1CreateFactory: {e}"))?;

            let dwrite_factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| format!("DWriteCreateFactory: {e}"))?;

            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: Default::default(),
            };
            let dc_target = d2d_factory
                .CreateDCRenderTarget(&props)
                .map_err(|e| format!("CreateDCRenderTarget: {e}"))?;
            dc_target.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            dc_target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);

            let stroke_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                ..Default::default()
            };
            let round_stroke = d2d_factory
                .CreateStrokeStyle(&stroke_props, None)
                .map_err(|e| format!("CreateStrokeStyle: {e}"))?;

            let mk_fmt = |size: f32,
                          weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
                          align: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT,
                          valign: windows::Win32::Graphics::DirectWrite::DWRITE_PARAGRAPH_ALIGNMENT|
             -> Result<IDWriteTextFormat, String> {
                let family = to_wide_null("Microsoft YaHei UI");
                let locale = to_wide_null("zh-CN");
                let fmt = dwrite_factory
                    .CreateTextFormat(
                        PCWSTR(family.as_ptr()),
                        None,
                        weight,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        size,
                        PCWSTR(locale.as_ptr()),
                    )
                    .map_err(|e| format!("CreateTextFormat: {e}"))?;
                let _ = fmt.SetTextAlignment(align);
                let _ = fmt.SetParagraphAlignment(valign);
                let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                Ok(fmt)
            };

            let fmt_pill = mk_fmt(
                12.5,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?;
            let fmt_title = mk_fmt(
                12.5,
                DWRITE_FONT_WEIGHT_BOLD,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?;
            let fmt_section = mk_fmt(
                12.5,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?;
            let fmt_body = mk_fmt(
                11.5,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?;
            let fmt_body_right = mk_fmt(
                11.5,
                DWRITE_FONT_WEIGHT_MEDIUM,
                DWRITE_TEXT_ALIGNMENT_TRAILING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?;
            let fmt_small = mk_fmt(
                10.0,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?;
            let fmt_small_right = mk_fmt(
                10.0,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_TEXT_ALIGNMENT_TRAILING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?;
            let fmt_badge = mk_fmt(
                9.5,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?;
            let fmt_btn = mk_fmt(
                10.5,
                DWRITE_FONT_WEIGHT_MEDIUM,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?;

            let mem_dc = CreateCompatibleDC(None);
            if mem_dc.is_invalid() {
                return Err("CreateCompatibleDC failed".to_string());
            }

            Ok(Self {
                d2d_factory,
                _dwrite_factory: dwrite_factory,
                dc_target,
                round_stroke,
                fmt_pill,
                fmt_title,
                fmt_section,
                fmt_body,
                fmt_body_right,
                fmt_small,
                fmt_small_right,
                fmt_badge,
                fmt_btn,
                icon_bitmaps: [None, None, None],
                icon_source_paths: [None, None, None],
                icon_attempted: [false, false, false],
                mem_dc,
                bitmap: HBITMAP::default(),
                buf_w: 0,
                buf_h: 0,
            })
        }
    }

    fn upload_decoded_icon(&self, decoded: &DecodedIcon) -> Option<ID2D1Bitmap> {
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        unsafe {
            self.dc_target
                .CreateBitmap(
                    D2D_SIZE_U {
                        width: decoded.width,
                        height: decoded.height,
                    },
                    Some(decoded.pixels.as_ptr() as *const c_void),
                    decoded.width * 4,
                    &props,
                )
                .ok()
        }
    }

    fn ensure_native_icons(&mut self, snapshot: &AppSnapshot) {
        for p in &snapshot.providers {
            if !p.running {
                continue;
            }
            let idx = provider_idx(p.kind);
            let path_changed =
                p.exe_path.is_some() && self.icon_source_paths[idx] != p.exe_path;
            if !self.icon_attempted[idx] || (self.icon_bitmaps[idx].is_none() && path_changed) {
                self.icon_attempted[idx] = true;
                self.icon_source_paths[idx] = p.exe_path.clone();
                if let Some(decoded) =
                    load_native_brand_icon(p.kind, p.exe_path.as_deref())
                {
                    self.icon_bitmaps[idx] = self.upload_decoded_icon(&decoded);
                }
            }
        }
    }

    fn ensure_surface(&mut self, w: i32, h: i32) -> Result<(), String> {
        if self.buf_w == w && self.buf_h == h && !self.bitmap.is_invalid() {
            return Ok(());
        }
        unsafe {
            if !self.bitmap.is_invalid() {
                let _ = DeleteObject(self.bitmap);
                self.bitmap = HBITMAP::default();
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(self.mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
                .map_err(|e| format!("CreateDIBSection: {e}"))?;
            SelectObject(self.mem_dc, bmp);
            self.bitmap = bmp;
            self.buf_w = w;
            self.buf_h = h;
            Ok(())
        }
    }

    fn brush(&self, color: D2D1_COLOR_F) -> Option<ID2D1SolidColorBrush> {
        unsafe { self.dc_target.CreateSolidColorBrush(&color, None).ok() }
    }

    fn draw_text(
        &self,
        text: &str,
        fmt: &IDWriteTextFormat,
        rect: D2D_RECT_F,
        color: D2D1_COLOR_F,
    ) {
        let Some(brush) = self.brush(color) else {
            return;
        };
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            self.dc_target.DrawText(
                &wide,
                fmt,
                &rect,
                &brush,
                windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_CLIP,
                windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    /// Draw official native bitmap icon when loaded from the installed binary,
    /// with faithful brand vector fallbacks (including official Anthropic Claude 12-ray sunburst).
    fn draw_brand_icon(&self, kind: ProviderKind, cx: f32, cy: f32, half: f32, alpha: f32) {
        let idx = provider_idx(kind);
        if let Some(ref bmp) = self.icon_bitmaps[idx] {
            let dst = D2D_RECT_F {
                left: cx - half,
                top: cy - half,
                right: cx + half,
                bottom: cy + half,
            };
            unsafe {
                self.dc_target.DrawBitmap(
                    bmp,
                    Some(&dst),
                    alpha,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
            }
            return;
        }

        // Precision vector fallbacks matching official brand silhouettes
        unsafe {
            match kind {
                ProviderKind::Codex => {
                    // Clean white OpenAI hexagon-knot fallback
                    let Some(brush) = self.brush(rgba(0.97, 0.98, 1.0, alpha)) else {
                        return;
                    };
                    let petal_r = half * 0.42;
                    let orbit_r = half * 0.46;
                    for i in 0..6 {
                        let ang = (i as f32) * (PI / 3.0) - PI / 2.0;
                        let px = cx + orbit_r * ang.cos();
                        let py = cy + orbit_r * ang.sin();
                        let ell = D2D1_ELLIPSE {
                            point: D2D_POINT_2F { x: px, y: py },
                            radiusX: petal_r,
                            radiusY: petal_r,
                        };
                        self.dc_target.DrawEllipse(&ell, &brush, 1.45, None);
                    }
                }
                ProviderKind::Antigravity => {
                    // Antigravity arched "A" wing silhouette fallback
                    if let Ok(geom) = self.d2d_factory.CreatePathGeometry() {
                        if let Ok(sink) = geom.Open() {
                            let s = half * 0.92;
                            sink.BeginFigure(
                                D2D_POINT_2F { x: cx - s * 0.72, y: cy + s * 0.78 },
                                D2D1_FIGURE_BEGIN_FILLED,
                            );
                            sink.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT {
                                point1: D2D_POINT_2F { x: cx, y: cy - s * 1.15 },
                                point2: D2D_POINT_2F { x: cx + s * 0.72, y: cy + s * 0.78 },
                            });
                            sink.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT {
                                point1: D2D_POINT_2F { x: cx, y: cy - s * 0.12 },
                                point2: D2D_POINT_2F { x: cx - s * 0.72, y: cy + s * 0.78 },
                            });
                            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                            let _ = sink.Close();
                            if let Some(brush) = self.brush(rgba(0.32, 0.64, 1.0, alpha)) {
                                self.dc_target.FillGeometry(&geom, &brush, None);
                            }
                        }
                    }
                }
                ProviderKind::Claude => {
                    // Official Anthropic Claude asymmetric 12-ray sunburst (#D97757)
                    let Some(brush) = self.brush(rgba(0.851, 0.467, 0.341, alpha)) else {
                        return;
                    };
                    // 12 characteristic ray angles (degrees) and relative lengths matching Claude's spark mark
                    const RAYS: [(f32, f32); 12] = [
                        (-92.0, 0.98),
                        (-62.0, 0.80),
                        (-34.0, 0.96),
                        (-4.0, 0.78),
                        (26.0, 0.95),
                        (56.0, 0.82),
                        (86.0, 0.98),
                        (118.0, 0.79),
                        (148.0, 0.94),
                        (178.0, 0.80),
                        (208.0, 0.96),
                        (238.0, 0.81),
                    ];
                    let stroke_w = (half * 0.21).clamp(1.25, 2.2);
                    for (deg, len_ratio) in RAYS {
                        let rad = deg * PI / 180.0;
                        let r0 = half * 0.18;
                        let r1 = half * len_ratio;
                        self.dc_target.DrawLine(
                            D2D_POINT_2F {
                                x: cx + r0 * rad.cos(),
                                y: cy + r0 * rad.sin(),
                            },
                            D2D_POINT_2F {
                                x: cx + r1 * rad.cos(),
                                y: cy + r1 * rad.sin(),
                            },
                            &brush,
                            stroke_w,
                            &self.round_stroke,
                        );
                    }
                    let core = D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: cx, y: cy },
                        radiusX: half * 0.24,
                        radiusY: half * 0.24,
                    };
                    self.dc_target.FillEllipse(&core, &brush);
                }
            }
        }
    }

    /// Draw BrimDeck-style mini circular quota ring.
    fn draw_mini_ring(
        &self,
        cx: f32,
        cy: f32,
        radius: f32,
        percent: Option<f32>,
        fallback_rgb: (f32, f32, f32),
        alpha: f32,
    ) {
        unsafe {
            if let Some(track) = self.brush(rgba(1.0, 1.0, 1.0, 0.16 * alpha)) {
                let ell = D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: radius,
                    radiusY: radius,
                };
                self.dc_target.DrawEllipse(&ell, &track, 2.0, None);
            }

            let Some(pct) = percent else {
                let (r, g, b) = fallback_rgb;
                if let Some(dot) = self.brush(rgba(r, g, b, 0.90 * alpha)) {
                    let ell = D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: cx, y: cy },
                        radiusX: radius * 0.42,
                        radiusY: radius * 0.42,
                    };
                    self.dc_target.FillEllipse(&ell, &dot);
                }
                return;
            };

            let clamped = pct.clamp(0.0, 100.0);
            let (r, g, b) = usage_color_rgb(clamped);
            let Some(arc_brush) = self.brush(rgba(r, g, b, 0.96 * alpha)) else {
                return;
            };

            if clamped >= 99.5 {
                let ell = D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: radius,
                    radiusY: radius,
                };
                self.dc_target.DrawEllipse(&ell, &arc_brush, 2.1, None);
                return;
            }
            if clamped < 0.8 {
                let dot = D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy - radius },
                    radiusX: 1.15,
                    radiusY: 1.15,
                };
                self.dc_target.FillEllipse(&dot, &arc_brush);
                return;
            }

            let start_ang = -PI / 2.0;
            let sweep = (clamped / 100.0) * 2.0 * PI;
            let end_ang = start_ang + sweep;
            let start_pt = D2D_POINT_2F {
                x: cx + radius * start_ang.cos(),
                y: cy + radius * start_ang.sin(),
            };
            let end_pt = D2D_POINT_2F {
                x: cx + radius * end_ang.cos(),
                y: cy + radius * end_ang.sin(),
            };

            if let Ok(geom) = self.d2d_factory.CreatePathGeometry() {
                if let Ok(sink) = geom.Open() {
                    sink.BeginFigure(start_pt, D2D1_FIGURE_BEGIN_HOLLOW);
                    sink.AddArc(&D2D1_ARC_SEGMENT {
                        point: end_pt,
                        size: windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_F {
                            width: radius,
                            height: radius,
                        },
                        rotationAngle: 0.0,
                        sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                        arcSize: if clamped > 50.0 {
                            D2D1_ARC_SIZE_LARGE
                        } else {
                            D2D1_ARC_SIZE_SMALL
                        },
                    });
                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    let _ = sink.Close();
                    self.dc_target
                        .DrawGeometry(&geom, &arc_brush, 2.1, &self.round_stroke);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_to_layered_window(
        &mut self,
        hwnd: windows::Win32::Foundation::HWND,
        screen_x: i32,
        screen_y: i32,
        geom: &LayoutGeometry,
        snapshot: &AppSnapshot,
        dock_mode: DockMode,
        expand_t: f32,
        hovered: bool,
        hovered_action: Option<CardAction>,
    ) -> Result<(), String> {
        let w = geom.total_w_px.max(2);
        let h = geom.total_h_px.max(2);
        self.ensure_surface(w, h)?;
        self.ensure_native_icons(snapshot);

        let scale = geom.scale;
        let inv_scale = 1.0 / scale;

        unsafe {
            let bind_rect = RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            };
            self.dc_target
                .BindDC(self.mem_dc, &bind_rect)
                .map_err(|e| format!("BindDC: {e}"))?;

            self.dc_target.BeginDraw();
            self.dc_target.SetDpi(96.0 * scale, 96.0 * scale);
            self.dc_target.Clear(Some(&rgba(0.0, 0.0, 0.0, 0.0)));

            // 1. Top collapsed pill overlay
            let pill_l = geom.pill_local_px.left as f32 * inv_scale;
            let pill_t = geom.pill_local_px.top as f32 * inv_scale;
            let pill_r = geom.pill_local_px.right as f32 * inv_scale;
            let pill_b = geom.pill_local_px.bottom as f32 * inv_scale;
            let pill_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: pill_l + 0.5,
                    top: pill_t + 0.5,
                    right: pill_r - 0.5,
                    bottom: pill_b - 0.5,
                },
                radiusX: PILL_RADIUS_DP - 0.5,
                radiusY: PILL_RADIUS_DP - 0.5,
            };

            let fill_alpha = if hovered { 0.34 } else { 0.26 };
            if let Some(bg) = self.brush(rgba(0.04, 0.045, 0.06, fill_alpha)) {
                self.dc_target.FillRoundedRectangle(&pill_rr, &bg);
            }
            let border_alpha = if hovered { 0.24 } else { 0.14 };
            if let Some(border) = self.brush(rgba(1.0, 1.0, 1.0, border_alpha)) {
                self.dc_target.DrawRoundedRectangle(&pill_rr, &border, 1.0, None);
            }

            let visible = snapshot.visible_providers();
            let mut cur_x = pill_l + 6.0;
            let cy = (pill_t + pill_b) * 0.5;
            for (idx, p) in visible.iter().enumerate() {
                if idx > 0 {
                    if let Some(div) = self.brush(rgba(1.0, 1.0, 1.0, 0.11)) {
                        self.dc_target.DrawLine(
                            D2D_POINT_2F {
                                x: cur_x + 3.5,
                                y: cy - 8.0,
                            },
                            D2D_POINT_2F {
                                x: cur_x + 3.5,
                                y: cy + 8.0,
                            },
                            &div,
                            1.0,
                            None,
                        );
                    }
                    cur_x += 8.0;
                }

                let item_w = estimate_item_width_dp(p);
                let icon_cx = cur_x + 13.0;
                self.draw_brand_icon(p.kind, icon_cx, cy, 7.6, 0.98);

                let text = p.pill_display_text();
                let text_l = icon_cx + 10.0;
                let ring_cx = cur_x + item_w - 13.0;
                let text_r = (ring_cx - 9.0).max(text_l + 18.0);
                self.draw_text(
                    &text,
                    &self.fmt_pill,
                    D2D_RECT_F {
                        left: text_l,
                        top: pill_t,
                        right: text_r,
                        bottom: pill_b,
                    },
                    rgba(0.97, 0.98, 1.0, 0.96),
                );

                self.draw_mini_ring(
                    ring_cx,
                    cy,
                    6.2,
                    p.pill_percent,
                    p.kind.brand_rgb(),
                    0.96,
                );

                cur_x += item_w;
            }

            // 2. Expanded detail card below pill when hovering
            let t = expand_t.clamp(0.0, 1.0);
            if t > 0.01 && geom.card_local_px.bottom > geom.card_local_px.top {
                let cl = geom.card_local_px.left as f32 * inv_scale;
                let ct = geom.card_local_px.top as f32 * inv_scale;
                let cr = geom.card_local_px.right as f32 * inv_scale;
                let cb = geom.card_local_px.bottom as f32 * inv_scale;

                let card_rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cl + 0.5,
                        top: ct + 0.5,
                        right: cr - 0.5,
                        bottom: cb - 0.5,
                    },
                    radiusX: CARD_RADIUS_DP - 0.5,
                    radiusY: CARD_RADIUS_DP - 0.5,
                };

                if let Some(bg) = self.brush(rgba(0.04, 0.045, 0.06, 0.44 * t)) {
                    self.dc_target.FillRoundedRectangle(&card_rr, &bg);
                }
                if let Some(border) = self.brush(rgba(1.0, 1.0, 1.0, 0.16 * t)) {
                    self.dc_target.DrawRoundedRectangle(&card_rr, &border, 1.0, None);
                }

                self.dc_target.PushAxisAlignedClip(
                    &D2D_RECT_F {
                        left: cl + 1.0,
                        top: ct + 1.0,
                        right: cr - 1.0,
                        bottom: cb - 1.0,
                    },
                    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                );

                let content_a = ((t - 0.15) / 0.85).clamp(0.0, 1.0);
                if content_a > 0.01 {
                    self.draw_card_contents(
                        cl,
                        ct,
                        cr,
                        cb,
                        geom,
                        inv_scale,
                        snapshot,
                        dock_mode,
                        hovered_action,
                        content_a,
                    );
                }

                self.dc_target.PopAxisAlignedClip();
            }

            let _ = self.dc_target.EndDraw(None, None);

            let pt_dst = POINT {
                x: screen_x,
                y: screen_y,
            };
            let pt_src = POINT { x: 0, y: 0 };
            let sz = SIZE { cx: w, cy: h };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };

            let _ = UpdateLayeredWindow(
                hwnd,
                None,
                Some(&pt_dst),
                Some(&sz),
                self.mem_dc,
                Some(&pt_src),
                windows::Win32::Foundation::COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }

        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_card_contents(
        &self,
        cl: f32,
        ct: f32,
        cr: f32,
        cb: f32,
        geom: &LayoutGeometry,
        inv_scale: f32,
        snapshot: &AppSnapshot,
        dock_mode: DockMode,
        hovered_action: Option<CardAction>,
        a: f32,
    ) {
        let pad = 12.0;
        let now_unix = Utc::now().timestamp();

        // Top header row
        self.draw_text(
            "AI 配额实时监控",
            &self.fmt_title,
            D2D_RECT_F {
                left: cl + pad,
                top: ct + 8.0,
                right: cr - 120.0,
                bottom: ct + 28.0,
            },
            rgba(0.96, 0.97, 1.0, 0.95 * a),
        );

        let mode_str = match dock_mode {
            DockMode::Free => "自由位置",
            DockMode::IslandLeft => "吸附左侧",
            DockMode::IslandRight => "吸附右侧",
        };
        let header_right = format!(
            "{} · {}",
            mode_str,
            format_relative_age(Some(snapshot.last_scan_unix), now_unix)
        );
        self.draw_text(
            &header_right,
            &self.fmt_small_right,
            D2D_RECT_F {
                left: cl + 115.0,
                top: ct + 8.0,
                right: cr - pad,
                bottom: ct + 28.0,
            },
            rgba(0.68, 0.72, 0.80, 0.85 * a),
        );

        let mut y = ct + 34.0;
        let visible = snapshot.visible_providers();

        for p in visible {
            let mut sec_h = 34.0;
            if !p.windows.is_empty() {
                sec_h += p.windows.len() as f32 * 34.0;
            }
            if !p.local_metrics.is_empty() {
                sec_h += p.local_metrics.len() as f32 * 18.0 + 4.0;
            }
            if p.status_note.is_some() {
                sec_h += 17.0;
            }
            if p.windows.is_empty() && p.local_metrics.is_empty() && p.status_note.is_none() {
                sec_h += 18.0;
            }

            let sec_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: cl + pad,
                    top: y,
                    right: cr - pad,
                    bottom: y + sec_h,
                },
                radiusX: 10.0,
                radiusY: 10.0,
            };
            unsafe {
                if let Some(sbg) = self.brush(rgba(1.0, 1.0, 1.0, 0.055 * a)) {
                    self.dc_target.FillRoundedRectangle(&sec_rr, &sbg);
                }
                if let Some(sb) = self.brush(rgba(1.0, 1.0, 1.0, 0.07 * a)) {
                    self.dc_target.DrawRoundedRectangle(&sec_rr, &sb, 0.8, None);
                }
            }

            let ix = cl + pad + 10.0;
            let ir = cr - pad - 10.0;
            let title_cy = y + 16.0;

            // Provider title row: Official Icon + Name + Plan badge | Source + Relative Refresh Age
            self.draw_brand_icon(p.kind, ix + 7.0, title_cy, 7.2, 0.96 * a);
            self.draw_text(
                p.kind.display_name(),
                &self.fmt_section,
                D2D_RECT_F {
                    left: ix + 20.0,
                    top: y + 6.0,
                    right: ix + 108.0,
                    bottom: y + 26.0,
                },
                rgba(0.98, 0.98, 1.0, 0.96 * a),
            );

            if let Some(ref plan) = p.plan_badge {
                let badge_l = ix + 64.0;
                let badge_w = (plan.len() as f32 * 7.2 + 12.0).max(32.0);
                let badge_rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: badge_l,
                        top: y + 9.0,
                        right: badge_l + badge_w,
                        bottom: y + 23.0,
                    },
                    radiusX: 5.0,
                    radiusY: 5.0,
                };
                unsafe {
                    if let Some(bbg) = self.brush(rgba(0.26, 0.82, 0.65, 0.22 * a)) {
                        self.dc_target.FillRoundedRectangle(&badge_rr, &bbg);
                    }
                }
                self.draw_text(
                    plan,
                    &self.fmt_badge,
                    badge_rr.rect,
                    rgba(0.55, 0.95, 0.82, 0.96 * a),
                );
            }

            let source_and_age = format!(
                "{} · {}",
                p.source.label(),
                format_relative_age(p.updated_at_unix, now_unix)
            );
            self.draw_text(
                &source_and_age,
                &self.fmt_small_right,
                D2D_RECT_F {
                    left: ix + 96.0,
                    top: y + 6.0,
                    right: ir,
                    bottom: y + 26.0,
                },
                rgba(0.67, 0.72, 0.80, 0.86 * a),
            );

            let mut cy = y + 30.0;

            for w in &p.windows {
                self.draw_text(
                    &w.label,
                    &self.fmt_body,
                    D2D_RECT_F {
                        left: ix,
                        top: cy,
                        right: ix + 125.0,
                        bottom: cy + 16.0,
                    },
                    rgba(0.86, 0.89, 0.94, 0.92 * a),
                );

                let right_info = format!(
                    "{}% · {}",
                    w.used_percent.round() as i32,
                    format_countdown(w.resets_at_unix, now_unix)
                );
                let (ur, ug, ub) = usage_color_rgb(w.used_percent);
                self.draw_text(
                    &right_info,
                    &self.fmt_small_right,
                    D2D_RECT_F {
                        left: ix + 100.0,
                        top: cy,
                        right: ir,
                        bottom: cy + 16.0,
                    },
                    rgba(0.78, 0.82, 0.89, 0.90 * a),
                );

                let bar_t = cy + 20.0;
                let bar_h = 5.0;
                let bar_w = ir - ix;
                let track_rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: ix,
                        top: bar_t,
                        right: ir,
                        bottom: bar_t + bar_h,
                    },
                    radiusX: 2.5,
                    radiusY: 2.5,
                };
                unsafe {
                    if let Some(tb) = self.brush(rgba(1.0, 1.0, 1.0, 0.12 * a)) {
                        self.dc_target.FillRoundedRectangle(&track_rr, &tb);
                    }
                    let fill_w = (bar_w * (w.used_percent / 100.0).clamp(0.0, 1.0)).max(
                        if w.used_percent > 0.1 { 4.0 } else { 0.0 },
                    );
                    if fill_w > 0.5 {
                        let fill_rr = D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F {
                                left: ix,
                                top: bar_t,
                                right: ix + fill_w,
                                bottom: bar_t + bar_h,
                            },
                            radiusX: 2.5,
                            radiusY: 2.5,
                        };
                        if let Some(fb) = self.brush(rgba(ur, ug, ub, 0.95 * a)) {
                            self.dc_target.FillRoundedRectangle(&fill_rr, &fb);
                        }
                    }
                }
                cy += 34.0;
            }

            if !p.local_metrics.is_empty() {
                for (k, v) in &p.local_metrics {
                    self.draw_text(
                        k,
                        &self.fmt_small,
                        D2D_RECT_F {
                            left: ix,
                            top: cy,
                            right: ix + 78.0,
                            bottom: cy + 16.0,
                        },
                        rgba(0.65, 0.70, 0.78, 0.88 * a),
                    );
                    self.draw_text(
                        v,
                        &self.fmt_body_right,
                        D2D_RECT_F {
                            left: ix + 74.0,
                            top: cy,
                            right: ir,
                            bottom: cy + 16.0,
                        },
                        rgba(0.92, 0.94, 0.98, 0.94 * a),
                    );
                    cy += 18.0;
                }
                cy += 4.0;
            }

            if let Some(ref note) = p.status_note {
                self.draw_text(
                    note,
                    &self.fmt_small,
                    D2D_RECT_F {
                        left: ix,
                        top: cy,
                        right: ir,
                        bottom: cy + 15.0,
                    },
                    rgba(0.62, 0.67, 0.76, 0.78 * a),
                );
            } else if p.windows.is_empty() && p.local_metrics.is_empty() {
                self.draw_text(
                    "等待获取配额数据...",
                    &self.fmt_small,
                    D2D_RECT_F {
                        left: ix,
                        top: cy,
                        right: ir,
                        bottom: cy + 15.0,
                    },
                    rgba(0.62, 0.67, 0.76, 0.78 * a),
                );
            }

            y += sec_h + 8.0;
        }

        // Interactive footer action buttons: [吸附左侧] [吸附右侧] [立即刷新]
        let buttons = [
            (
                CardAction::DockLeft,
                geom.actions_local_px.dock_left,
                "吸附左侧",
                dock_mode == DockMode::IslandLeft,
            ),
            (
                CardAction::DockRight,
                geom.actions_local_px.dock_right,
                "吸附右侧",
                dock_mode == DockMode::IslandRight,
            ),
            (
                CardAction::RefreshNow,
                geom.actions_local_px.refresh,
                "立即刷新",
                false,
            ),
        ];

        for (action, r_px, label, active) in buttons {
            if r_px.right <= r_px.left || r_px.bottom <= r_px.top {
                continue;
            }
            let r_dp = D2D_RECT_F {
                left: r_px.left as f32 * inv_scale,
                top: r_px.top as f32 * inv_scale,
                right: r_px.right as f32 * inv_scale,
                bottom: r_px.bottom as f32 * inv_scale,
            };
            let is_hov = hovered_action == Some(action);
            let bg_col = if active {
                rgba(0.30, 0.66, 1.0, (if is_hov { 0.34 } else { 0.24 }) * a)
            } else if is_hov {
                rgba(1.0, 1.0, 1.0, 0.16 * a)
            } else {
                rgba(1.0, 1.0, 1.0, 0.07 * a)
            };
            let border_col = if active {
                rgba(0.45, 0.76, 1.0, 0.55 * a)
            } else if is_hov {
                rgba(1.0, 1.0, 1.0, 0.28 * a)
            } else {
                rgba(1.0, 1.0, 1.0, 0.10 * a)
            };
            let text_col = if active {
                rgba(0.86, 0.95, 1.0, 0.98 * a)
            } else if is_hov {
                rgba(1.0, 1.0, 1.0, 0.96 * a)
            } else {
                rgba(0.80, 0.84, 0.90, 0.90 * a)
            };

            let rr = D2D1_ROUNDED_RECT {
                rect: r_dp,
                radiusX: 7.0,
                radiusY: 7.0,
            };
            unsafe {
                if let Some(b) = self.brush(bg_col) {
                    self.dc_target.FillRoundedRectangle(&rr, &b);
                }
                if let Some(bd) = self.brush(border_col) {
                    self.dc_target.DrawRoundedRectangle(&rr, &bd, 0.9, None);
                }
            }
            self.draw_text(label, &self.fmt_btn, r_dp, text_col);
        }

        let _ = cb;
    }
}

impl Drop for PillRenderer {
    fn drop(&mut self) {
        unsafe {
            if !self.bitmap.is_invalid() {
                let _ = DeleteObject(self.bitmap);
            }
            if !self.mem_dc.is_invalid() {
                let _ = DeleteDC(self.mem_dc);
            }
        }
    }
}
