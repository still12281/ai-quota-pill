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
    pub stop: AtomicBool,
}

impl SharedPollerState {
    pub fn new(cfg: AppConfig) -> Arc<Self> {
        let snap = AppSnapshot::new(cfg.enable_codex, cfg.enable_antigravity, cfg.enable_claude);
        Arc::new(Self {
            snapshot: Mutex::new(snap),
            config: Mutex::new(cfg),
            force_refresh: AtomicBool::new(true),
            stop: AtomicBool::new(false),
        })
    }

    pub fn trigger_refresh(&self) {
        self.force_refresh.store(true, Ordering::SeqCst);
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
    let codex_snap = codex::fetch_codex(&mut codex_state, procs.ai.codex, cfg.enable_codex);
    let agy_snap = antigravity::fetch_antigravity(
        &procs.pids,
        procs.ai.antigravity,
        cfg.enable_antigravity,
    );
    let claude_snap = claude::fetch_claude(procs.ai.claude, cfg.enable_claude);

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
            let now = Instant::now();
            let procs = scan_processes();

            let mut current = shared.latest_snapshot();
            let mut changed = false;

            // Codex
            let codex_due = forced
                || (procs.ai.codex && !prev_procs.codex)
                || last_codex_fetch
                    .map(|t| now.duration_since(t) >= Duration::from_secs(cfg.codex_refresh_secs.max(60)))
                    .unwrap_or(true);
            if !procs.ai.codex || !cfg.enable_codex {
                if current.providers[0].running || current.providers[0].enabled != cfg.enable_codex {
                    current.providers[0] =
                        ProviderSnapshot::idle(crate::models::ProviderKind::Codex, cfg.enable_codex);
                    changed = true;
                }
            } else if codex_due {
                current.providers[0] =
                    codex::fetch_codex(&mut codex_state, true, cfg.enable_codex);
                last_codex_fetch = Some(now);
                changed = true;
            }

            // Antigravity
            let agy_due = forced
                || (procs.ai.antigravity && !prev_procs.antigravity)
                || last_agy_fetch
                    .map(|t| now.duration_since(t) >= Duration::from_secs(cfg.antigravity_refresh_secs.max(10)))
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
                current.providers[1] =
                    antigravity::fetch_antigravity(&procs.pids, true, cfg.enable_antigravity);
                last_agy_fetch = Some(now);
                changed = true;
            }

            // Claude (strictly local read-only)
            let claude_due = forced
                || (procs.ai.claude && !prev_procs.claude)
                || last_claude_fetch
                    .map(|t| now.duration_since(t) >= Duration::from_secs(cfg.claude_refresh_secs.max(5)))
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
                current.providers[2] = claude::fetch_claude(true, cfg.enable_claude);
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

            // Sleep 3s in 250ms slices so exit or manual refresh wakes promptly
            for _ in 0..12 {
                if shared.stop.load(Ordering::Relaxed)
                    || shared.force_refresh.load(Ordering::Relaxed)
                {
                    break;
                }
                thread::sleep(Duration::from_millis(250));
            }
        }
    })
}
