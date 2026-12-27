use crate::engine::UiaEngine;
use crate::types::UiSnapshot;
use anyhow::Result;
use buadive_core::{SteerEvent, SteeringHub};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
#[cfg(windows)]
#[path = "signals_windows.rs"]
mod signals;
#[cfg(target_os = "macos")]
#[path = "signals_macos.rs"]
mod signals;

#[derive(Debug, Clone)]
pub(crate) enum RawWinSignal {
    ForegroundChanged,
    FocusChanged,
}

/// Safe, zero-hang real-time Windows DOM-change watcher.
///
/// Windows uses out-of-context WinEvent hooks and macOS polls focus. Both run ONLY while an agent
/// task is active.
pub struct UiaEventWatcher {
    active_task: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
}

impl UiaEventWatcher {
    pub fn start(
        uia: UiaEngine,
        hub: SteeringHub,
        debounce_ms: u64,
        runtime: tokio::runtime::Handle,
    ) -> Result<Self> {
        let active_task = Arc::new(AtomicBool::new(false));
        let shutdown = Arc::new(AtomicBool::new(false));

        let (sig_tx, sig_rx) = mpsc::channel::<RawWinSignal>();
        signals::spawn(sig_tx, Arc::clone(&active_task), Arc::clone(&shutdown))?;

        // Thread 2: Smart debouncer + structural UIA diff emitter (runs ONLY during active tasks)
        let active_deb = Arc::clone(&active_task);
        let shutdown_deb = Arc::clone(&shutdown);
        std::thread::Builder::new()
            .name("buadive-uia-debouncer".into())
            .spawn(move || {
                let mut last_snap: Option<UiSnapshot> = None;
                let debounce = Duration::from_millis(debounce_ms.clamp(80, 350));

                while !shutdown_deb.load(Ordering::Relaxed) {
                    let _first = match sig_rx.recv_timeout(Duration::from_millis(150)) {
                        Ok(s) => s,
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    };

                    if !active_deb.load(Ordering::Relaxed) {
                        while sig_rx.try_recv().is_ok() {}
                        last_snap = None;
                        continue;
                    }

                    // Coalesce burst of WinEvents over debounce window
                    let deadline = Instant::now() + debounce;
                    while Instant::now() < deadline {
                        let rem = deadline.saturating_duration_since(Instant::now());
                        if sig_rx.recv_timeout(rem).is_err() {
                            break;
                        }
                    }

                    if !active_deb.load(Ordering::Relaxed) {
                        continue;
                    }

                    // Take a bounded foreground UIA snapshot and emit only meaningful structural diffs
                    // (ignore our own `buadive.exe` Companion UI updates so we never self-steer!)
                    if let Ok(curr) = runtime.block_on(uia.capture_foreground(55, true)) {
                        if curr.window.process_name.eq_ignore_ascii_case("buadive.exe") {
                            continue;
                        }
                        let diff = last_snap.as_ref().and_then(|prev| curr.diff_from(prev));
                        last_snap = Some(curr);
                        if let Some(d) = diff {
                            hub.send(SteerEvent::dom_change(d));
                        }
                    }
                }
            })?;

        Ok(Self {
            active_task,
            shutdown,
        })
    }

    /// Enable or disable live DOM-change steering hooks (unhooks completely when idle!).
    pub fn set_task_active(&self, active: bool) {
        self.active_task.store(active, Ordering::SeqCst);
    }

    pub fn active_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.active_task)
    }
}

impl Drop for UiaEventWatcher {
    fn drop(&mut self) {
        self.active_task.store(false, Ordering::SeqCst);
        self.shutdown.store(true, Ordering::SeqCst);
    }
}
