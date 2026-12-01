pub mod antigravity;
pub mod claude;
pub mod codex;

use crate::config::AppConfig;
use crate::models::{AppSnapshot, ProviderSnapshot};
use crate::process::{scan_processes, RunningAiProcesses};
use chrono::Utc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub struct SharedPollerState {
    pub snapshot: Mutex<AppSnapshot>,
    pub config: Mutex<AppConfig>,
    pub force_refresh: AtomicBool,
    /// Lightweight refresh for loopback/local-only sources (e.g., on hover open) without hitting Codex rate limits
    pub fast_local_refresh: AtomicBool,
    pub stop: AtomicBool,
}

impl SharedPollerState {
    pub fn new(cfg: AppConfig) -> Arc<Self> {
        let snap = AppSnapshot::new(cfg.enable_codex, cfg.enable_antigravity, cfg.enable_claude);
        Arc::new(Self {
            snapshot: Mutex::new(snap),
            config: Mutex::new(cfg),
            force_refresh: AtomicBool::new(true),
            fast_local_refresh: AtomicBool::new(false),
            stop: AtomicBool::new(false),
        })
    }

    pub fn trigger_refresh(&self) {
        self.force_refresh.store(true, Ordering::SeqCst);
    }

    pub fn trigger_fast_local_refresh(&self) {
        self.fast_local_refresh.store(true, Ordering::SeqCst);
    }

    pub fn update_config(&self, cfg: AppConfig) {
        if let Ok(mut guard) = self.config.lock() {
            *guard = cfg;
        }
        self.trigger_refresh();
    }

    pub fn latest_snapshot(&self) -> AppSnapshot {
        self.snapshot
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| AppSnapshot::new(true, true, true))
    }
}

pub fn run_one_shot_probe(cfg: &AppConfig) -> AppSnapshot {
    let procs = scan_processes();
    let mut codex_state = codex::CodexState::default();
    let mut codex_snap = codex::fetch_codex(&mut codex_state, procs.ai.codex, cfg.enable_codex);
    codex_snap.exe_path = procs.exe_paths.codex;

    let mut agy_snap = antigravity::fetch_antigravity(
        &procs.pids,
        procs.ai.antigravity,
        cfg.enable_antigravity,
    );
    agy_snap.exe_path = procs.exe_paths.antigravity;

    let mut claude_snap = claude::fetch_claude(procs.ai.claude, cfg.enable_claude);
    claude_snap.exe_path = procs.exe_paths.claude;

    AppSnapshot {
        providers: [codex_snap, agy_snap, claude_snap],
        last_scan_unix: Utc::now().timestamp(),
    }
}

pub fn spawn_poller(
    shared: Arc<SharedPollerState>,
    on_updated: impl Fn() + Send + 'static,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut codex_state = codex::CodexState::default();
        let mut prev_procs = RunningAiProcesses::default();
        let mut last_proc_scan: Option<Instant> = None;
        let mut cached_procs = crate::process::ProcessSnapshot::default();
        let mut last_codex_fetch: Option<Instant> = None;
        let mut last_agy_fetch: Option<Instant> = None;
        let mut last_claude_fetch: Option<Instant> = None;

        while !shared.stop.load(Ordering::Relaxed) {
            let cfg = shared
                .config
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            let forced = shared.force_refresh.swap(false, Ordering::SeqCst);
            let fast_local = shared.fast_local_refresh.swap(false, Ordering::SeqCst);
            let now = Instant::now();

            // Scan Win32 process list every 4s (or on forced refresh) to keep idle CPU near 0%
            let proc_due = forced
                || last_proc_scan
                    .map(|t| now.duration_since(t) >= Duration::from_secs(4))
                    .unwrap_or(true);
            if proc_due {
                cached_procs = scan_processes();
                last_proc_scan = Some(now);
            }
            let procs = &cached_procs;

            let mut current = shared.latest_snapshot();
            let mut changed = false;

            // Codex: dual-channel (periodic live API calibration + real-time 2s local session jsonl delta)
            // Guard manual refresh with a 30s cooldown against live API to protect account from rate limits.
            let live_cooldown_ok = last_codex_fetch
                .map(|t| now.duration_since(t) >= Duration::from_secs(30))
                .unwrap_or(true);
            let codex_live_due = (forced && live_cooldown_ok)
                || (procs.ai.codex && !prev_procs.codex)
                || last_codex_fetch
                    .map(|t| {
                        now.duration_since(t) >= Duration::from_secs(cfg.codex_refresh_secs.max(120))
                    })
                    .unwrap_or(true);

            if !procs.ai.codex || !cfg.enable_codex {
                if current.providers[0].running || current.providers[0].enabled != cfg.enable_codex {
                    current.providers[0] =
                        ProviderSnapshot::idle(crate::models::ProviderKind::Codex, cfg.enable_codex);
                    changed = true;
                }
            } else if codex_live_due {
                let mut s = codex::fetch_codex(&mut codex_state, true, cfg.enable_codex);
                s.exe_path = procs.exe_paths.codex.clone();
                current.providers[0] = s;
                last_codex_fetch = Some(now);
                changed = true;
            } else if let Some(mut delta) =
                codex::poll_codex_local_delta(&mut codex_state, true, cfg.enable_codex)
            {
                delta.exe_path = procs.exe_paths.codex.clone();
                current.providers[0] = delta;
                changed = true;
            } else if current.providers[0].exe_path.is_none() && procs.exe_paths.codex.is_some() {
                current.providers[0].exe_path = procs.exe_paths.codex.clone();
                changed = true;
            }

            // Antigravity: strict 127.0.0.1 loopback, near-realtime (default 6s + instant on hover)
            let agy_due = forced
                || (procs.ai.antigravity && !prev_procs.antigravity)
                || (fast_local
                    && last_agy_fetch
                        .map(|t| now.duration_since(t) >= Duration::from_secs(3))
                        .unwrap_or(true))
                || last_agy_fetch
                    .map(|t| {
                        now.duration_since(t)
                            >= Duration::from_secs(cfg.antigravity_refresh_secs.max(4))
                    })
                    .unwrap_or(true);
            if !procs.ai.antigravity || !cfg.enable_antigravity {
                if current.providers[1].running
                    || current.providers[1].enabled != cfg.enable_antigravity
                {
                    current.providers[1] = ProviderSnapshot::idle(
                        crate::models::ProviderKind::Antigravity,
                        cfg.enable_antigravity,
                    );
                    changed = true;
                }
            } else if agy_due {
                let mut s =
                    antigravity::fetch_antigravity(&procs.pids, true, cfg.enable_antigravity);
                s.exe_path = procs.exe_paths.antigravity.clone();
                current.providers[1] = s;
                last_agy_fetch = Some(now);
                changed = true;
            }

            // Claude: strictly local read-only (default 5s + instant on hover)
            let claude_due = forced
                || fast_local
                || (procs.ai.claude && !prev_procs.claude)
                || last_claude_fetch
                    .map(|t| {
                        now.duration_since(t) >= Duration::from_secs(cfg.claude_refresh_secs.max(4))
                    })
                    .unwrap_or(true);
            if !procs.ai.claude || !cfg.enable_claude {
                if current.providers[2].running
                    || current.providers[2].enabled != cfg.enable_claude
                {
                    current.providers[2] = ProviderSnapshot::idle(
                        crate::models::ProviderKind::Claude,
                        cfg.enable_claude,
                    );
                    changed = true;
                }
            } else if claude_due {
                let mut s = claude::fetch_claude(true, cfg.enable_claude);
                s.exe_path = procs.exe_paths.claude.clone();
                current.providers[2] = s;
                last_claude_fetch = Some(now);
                changed = true;
            }

            prev_procs = procs.ai;

            if changed {
                current.last_scan_unix = Utc::now().timestamp();
                if let Ok(mut guard) = shared.snapshot.lock() {
                    *guard = current;
                }
                on_updated();
            }

            // Sleep 2s in 200ms slices so exit, hover refresh, or manual refresh wakes promptly
            for _ in 0..10 {
                if shared.stop.load(Ordering::Relaxed)
                    || shared.force_refresh.load(Ordering::Relaxed)
                    || shared.fast_local_refresh.load(Ordering::Relaxed)
                {
                    break;
                }
                thread::sleep(Duration::from_millis(200));
            }
        }
    })
}
