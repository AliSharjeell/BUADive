//! Foreground signals by polling. AXObserver needs a run loop per app, and four cheap checks a
//! second are enough for a debounced diff.
use super::RawWinSignal;
use anyhow::Result;
use buadive_macos::windows;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

pub(super) fn spawn(
    tx: mpsc::Sender<RawWinSignal>,
    active: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
) -> Result<()> {
    std::thread::Builder::new().name("buadive-focus-watcher".into()).spawn(move || {
        let mut last = None;
        while !shutdown.load(Ordering::Relaxed) {
            if active.load(Ordering::Relaxed) {
                let now = windows::foreground().map(|w| (w.pid, w.id, w.title));
                if now != last {
                    let same_app = now.as_ref().map(|n| n.0) == last.as_ref().map(|l| l.0);
                    let signal = if same_app { RawWinSignal::FocusChanged } else { RawWinSignal::ForegroundChanged };
                    if tx.send(signal).is_err() {
                        return;
                    }
                    last = now;
                }
            } else {
                last = None;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    })?;
    Ok(())
}
