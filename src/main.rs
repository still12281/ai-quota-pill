#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod backdrop;
mod config;
mod http_client;
mod icons;
mod island;
mod models;
mod process;
mod providers;
mod renderer;
mod tray;

use crate::config::AppConfig;
use crate::icons::load_native_brand_icon;
use crate::models::{format_countdown, format_relative_age, format_updated_time};
use chrono::Utc;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn run_cli_probe() {
    let cfg = AppConfig::load();
    let procs = process::scan_processes();
    println!("=== AI Quota Pill Diagnostic Probe ===");
    println!(
        "Running AI processes: codex={}, antigravity={}, claude={}",
        procs.ai.codex, procs.ai.antigravity, procs.ai.claude
    );
    match island::find_dynamic_island() {
        Some(t) => println!(
            "Windhawk Dynamic Island: found (backdrop={}) rect=({},{},{},{}) size={}x{}",
            t.from_backdrop,
            t.rect.left,
            t.rect.top,
            t.rect.right,
            t.rect.bottom,
            t.rect.right - t.rect.left,
            t.rect.bottom - t.rect.top
        ),
        None => println!("Windhawk Dynamic Island: not detected in current desktop session"),
    }

    let snap = providers::run_one_shot_probe(&cfg);
    let now = Utc::now().timestamp();
    for p in &snap.providers {
        let icon_status = match load_native_brand_icon(p.kind, p.exe_path.as_deref()) {
            Some(ico) => format!("native({}x{})", ico.width, ico.height),
            None => "vector-fallback".to_string(),
        };
        println!(
            "\n[{}] enabled={} running={} source={} pill={} icon={}",
            p.kind.display_name(),
            p.enabled,
            p.running,
            p.source.label(),
            p.pill_display_text(),
            icon_status
        );
        if let Some(ref plan) = p.plan_badge {
            println!("  plan: {}", plan);
        }
        for w in &p.windows {
            println!(
                "  - {}: {:.1}% ({})",
                w.label,
                w.used_percent,
                format_countdown(w.resets_at_unix, now)
            );
        }
        for (k, v) in &p.local_metrics {
            println!("  * {}: {}", k, v);
        }
        if let Some(ref note) = p.status_note {
            println!("  note: {}", note);
        }
        println!(
            "  updated: {} ({})",
            format_updated_time(p.updated_at_unix),
            format_relative_age(p.updated_at_unix, now)
        );
    }
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--probe") {
        run_cli_probe();
        unsafe { CoUninitialize() };
        return;
    }

    let smoke_ms: Option<u64> = args.iter().find_map(|a| {
        a.strip_prefix("--smoke-ms=")
            .and_then(|v| v.parse::<u64>().ok())
    });

    // Enforce single running instance for normal GUI mode
    let mutex_handle = if smoke_ms.is_none() {
        unsafe {
            let name = to_wide_null("Local\\AiQuotaPill.SingleInstanceMutex");
            match CreateMutexW(None, false, PCWSTR(name.as_ptr())) {
                Ok(h) => {
                    if GetLastError() == ERROR_ALREADY_EXISTS {
                        let _ = CloseHandle(h);
                        CoUninitialize();
                        return;
                    }
                    Some(h)
                }
                Err(_) => None,
            }
        }
    } else {
        None
    };

    if let Err(err) = app::run_gui(smoke_ms) {
        eprintln!("ai-quota-pill fatal error: {err}");
    }

    if let Some(h) = mutex_handle {
        unsafe {
            let _ = CloseHandle(h);
        }
    }
    unsafe { CoUninitialize() };
}
