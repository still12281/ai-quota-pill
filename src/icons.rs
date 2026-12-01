//! Native official icon loader using Windows WIC + PrivateExtractIconsW.
//! Loads official icons directly from the user's installed Codex / Antigravity / Claude binaries
//! at runtime (zero third-party proprietary icons bundled in the repo), converting them to
//! premultiplied 32bpp PBGRA buffers ready for Direct2D ID2D1Bitmap caching.

use crate::models::ProviderKind;
use std::path::{Path, PathBuf};
use windows::core::PCWSTR;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnLoad,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, PrivateExtractIconsW, HICON};

#[derive(Debug, Clone)]
pub struct DecodedIcon {
    pub width: u32,
    pub height: u32,
    /// Premultiplied BGRA pixels (32bpp PBGRA)
    pub pixels: Vec<u8>,
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn create_wic_factory() -> Option<IWICImagingFactory> {
    unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok() }
}

fn convert_wic_source_to_pbgra(
    factory: &IWICImagingFactory,
    source: &windows::Win32::Graphics::Imaging::IWICBitmapSource,
) -> Option<DecodedIcon> {
    unsafe {
        let converter = factory.CreateFormatConverter().ok()?;
        converter
            .Initialize(
                source,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .ok()?;

        let mut w = 0u32;
        let mut h = 0u32;
        converter.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 || w > 512 || h > 512 {
            return None;
        }

        let stride = w * 4;
        let mut pixels = vec![0u8; (stride * h) as usize];
        converter.CopyPixels(std::ptr::null(), stride, &mut pixels).ok()?;

        // Reject completely blank/transparent images
        if pixels.chunks_exact(4).all(|px| px[3] == 0) {
            return None;
        }
        Some(DecodedIcon {
            width: w,
            height: h,
            pixels,
        })
    }
}

fn load_image_file_wic(path: &Path) -> Option<DecodedIcon> {
    if !path.is_file() {
        return None;
    }
    let factory = create_wic_factory()?;
    let path_w = to_wide_null(&path.to_string_lossy());
    unsafe {
        let decoder = factory
            .CreateDecoderFromFilename(
                PCWSTR(path_w.as_ptr()),
                None,
                windows::Win32::Foundation::GENERIC_READ,
                WICDecodeMetadataCacheOnLoad,
            )
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let source: windows::Win32::Graphics::Imaging::IWICBitmapSource = frame.into();
        convert_wic_source_to_pbgra(&factory, &source)
    }
}

fn load_exe_icon_wic(exe_path: &Path, desired_size: i32) -> Option<DecodedIcon> {
    if !exe_path.is_file() {
        return None;
    }
    let factory = create_wic_factory()?;
    let mut path_buf = [0u16; 260];
    let encoded: Vec<u16> = exe_path.to_string_lossy().encode_utf16().collect();
    if encoded.len() >= path_buf.len() {
        return None;
    }
    path_buf[..encoded.len()].copy_from_slice(&encoded);
    unsafe {
        let mut hicons = [HICON::default()];
        let mut icon_id: u32 = 0;
        let count = PrivateExtractIconsW(
            &path_buf,
            0,
            desired_size,
            desired_size,
            Some(&mut hicons),
            Some(&mut icon_id as *mut u32),
            0,
        );
        if count == 0 || hicons[0].is_invalid() {
            return None;
        }
        let hicon = hicons[0];
        let bmp = factory.CreateBitmapFromHICON(hicon).ok();
        let _ = DestroyIcon(hicon);
        let bmp = bmp?;
        let source: windows::Win32::Graphics::Imaging::IWICBitmapSource = bmp.into();
        convert_wic_source_to_pbgra(&factory, &source)
    }
}

/// Find official high-res white transparent OpenAI/Codex asset inside the WindowsApps package.
fn find_codex_package_white_png(exe_path: Option<&Path>) -> Option<PathBuf> {
    let mut pkg_dirs: Vec<PathBuf> = Vec::new();
    if let Some(p) = exe_path {
        // e.g. ...\OpenAI.Codex_...\app\ChatGPT.exe -> parent.parent is package root
        if let Some(app_dir) = p.parent() {
            pkg_dirs.push(app_dir.to_path_buf());
            if let Some(root) = app_dir.parent() {
                pkg_dirs.push(root.to_path_buf());
            }
        }
    }
    // Also scan WindowsApps for OpenAI.Codex_* when only codex.exe CLI is running
    let wa = PathBuf::from(r"C:\Program Files\WindowsApps");
    if let Ok(entries) = std::fs::read_dir(&wa) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with("OpenAI.Codex_") {
                pkg_dirs.push(e.path());
            }
        }
    }

    let preferred_rel_paths = [
        r"assets\Square44x44Logo.targetsize-64_altform-unplated.png",
        r"assets\Square44x44Logo.targetsize-48_altform-unplated.png",
        r"assets\Square44x44Logo.targetsize-96_altform-unplated.png",
        r"assets\Square44x44Logo.targetsize-32_altform-unplated.png",
        r"assets\Square44x44Logo.png",
    ];
    for dir in pkg_dirs {
        for rel in preferred_rel_paths {
            let candidate = dir.join(rel);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn find_default_antigravity_exe() -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    let p = PathBuf::from(local)
        .join("Programs")
        .join("antigravity")
        .join("Antigravity.exe");
    if p.is_file() {
        Some(p)
    } else {
        None
    }
}

pub fn load_native_brand_icon(kind: ProviderKind, detected_exe: Option<&Path>) -> Option<DecodedIcon> {
    match kind {
        ProviderKind::Codex => {
            // 1. Best for dark Acrylic pill: official pure-white transparent PNG from OpenAI.Codex package
            if let Some(png) = find_codex_package_white_png(detected_exe) {
                if let Some(ico) = load_image_file_wic(&png) {
                    return Some(ico);
                }
            }
            // 2. Fallback: extract embedded icon from ChatGPT.exe / codex.exe
            if let Some(exe) = detected_exe {
                if let Some(ico) = load_exe_icon_wic(exe, 64) {
                    return Some(ico);
                }
            }
            None
        }
        ProviderKind::Antigravity => {
            // Extract official 64x64 full-color Antigravity icon from Antigravity.exe
            if let Some(exe) = detected_exe {
                if let Some(ico) = load_exe_icon_wic(exe, 64) {
                    return Some(ico);
                }
            }
            if let Some(default_exe) = find_default_antigravity_exe() {
                if let Some(ico) = load_exe_icon_wic(&default_exe, 64) {
                    return Some(ico);
                }
            }
            None
        }
        ProviderKind::Claude => {
            // Only extract from GUI Claude desktop exe if present (CLI claude.exe typically has no brand icon)
            if let Some(exe) = detected_exe {
                let s = exe.to_string_lossy().to_ascii_lowercase();
                if s.contains("anthropicclaude") || s.contains("claude desktop") || s.contains(r"\claude\app-") {
                    if let Some(ico) = load_exe_icon_wic(exe, 64) {
                        return Some(ico);
                    }
                }
            }
            // Fallback to precision official Anthropic Claude 12-ray sunburst drawn in Direct2D
            None
        }
    }
}
