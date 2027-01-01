//! Keeps the display awake with `caffeinate`, and tells a sleeping display from a locked Mac.
use buadive_uia::WindowInfo;

/// The app window a click at `(x, y)` would reach.
pub(super) fn window_under(x: i32, y: i32) -> Option<WindowInfo> {
    buadive_uia::window_hit_at(x, y).and_then(|hit| buadive_uia::window_info(hit.id))
}

pub(super) fn at_login_window() -> bool {
    buadive_uia::foreground_window().is_some_and(|w| w.process_name.eq_ignore_ascii_case("loginwindow"))
}

pub(super) fn display_asleep() -> bool {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGMainDisplayID() -> u32;
        fn CGDisplayIsAsleep(display: u32) -> u32;
    }
    // SAFETY: both only read the display state.
    unsafe { CGDisplayIsAsleep(CGMainDisplayID()) != 0 }
}

fn caffeinate(args: &[&str]) -> Option<tokio::process::Child> {
    tokio::process::Command::new("/usr/bin/caffeinate").args(args).kill_on_drop(false).spawn().ok()
}

pub(super) fn keep_awake(seconds: u32) {
    if let Some(mut child) = caffeinate(&["-d", "-u", "-t", &seconds.to_string()]) {
        tokio::spawn(async move {
            let _ = child.wait().await;
        });
    }
}

/// Holds the display on for one run, even with the phone app closed.
pub(super) struct StayAwake(Option<tokio::process::Child>);

impl StayAwake {
    pub(super) fn start() -> Self {
        // `-w` ends it with this process if the run never gets to clean up.
        Self(caffeinate(&["-d", "-w", &std::process::id().to_string()]))
    }
}

impl Drop for StayAwake {
    fn drop(&mut self) {
        if let Some(child) = self.0.as_mut() {
            let _ = child.start_kill();
        }
    }
}
