//! Dive 5 Phase D5.3+ — Continuous Background Observation Ring & Real-Time `Dive-Vision` Eyes.
//!
//! Keeps BOTH the freshest event-driven UIA/AT-SPI snapshot AND a real-time local `Dive-Vision-0.8B`
//! visual scene summary cached in memory while an agent task is active (or mic is listening), so
//! post-action turns and ANY main cloud LLM see live visual context in `0 ms` with **zero idle
//! CPU/GPU spin** (pure `watch::Receiver::changed()` / `tokio::sync::Notify` wakeups).

use buadive_core::SteeringHub;
use buadive_cursor::screenshot::capture_observed_window;
use buadive_uia::{UiSnapshot, UiaChangeSignal, UiaEngine, WindowInfo};
use parking_lot::RwLock;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(crate) const LIVE_EYES_MAX_AGE: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
pub struct LiveVisualEyes {
    pub hwnd: isize,
    pub win_title: String,
    pub summary: String,
    pub infer_ms: u64,
    pub captured_at: Instant,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ObservationTicket {
    lifetime: u64,
    intent: u64,
}

#[derive(Default)]
struct VisualCache {
    lifetime: u64,
    latest: Option<(ObservationTicket, LiveVisualEyes)>,
}

#[derive(Clone)]
pub struct ObservationRing {
    /// Latest bound snapshot, kept separately from read-only UI scans.
    latest: Arc<RwLock<Option<UiSnapshot>>>,
    latest_observed: Arc<RwLock<Option<UiSnapshot>>>,
    visual: Arc<RwLock<VisualCache>>,
    hub: SteeringHub,
    active: Arc<AtomicBool>,
    visual_enabled: Arc<AtomicBool>,
    visual_spawned: Arc<AtomicBool>,
    goal_hint: Arc<RwLock<String>>,
    wake_visual: Arc<tokio::sync::Notify>,
}

fn record_snapshot(slot: &RwLock<Option<UiSnapshot>>, snap: UiSnapshot) {
    let Some(captured_at) = snap.captured_at else {
        return;
    };
    let mut latest = slot.write();
    if latest
        .as_ref()
        .and_then(|s| s.captured_at)
        .is_none_or(|at| at < captured_at)
    {
        *latest = Some(snap);
    }
}

impl ObservationRing {
    pub fn new(hub: SteeringHub) -> Self {
        Self {
            latest: Arc::new(RwLock::new(None)),
            latest_observed: Arc::new(RwLock::new(None)),
            visual: Arc::new(RwLock::new(VisualCache::default())),
            hub,
            active: Arc::new(AtomicBool::new(false)),
            visual_enabled: Arc::new(AtomicBool::new(false)),
            visual_spawned: Arc::new(AtomicBool::new(false)),
            goal_hint: Arc::new(RwLock::new(String::new())),
            wake_visual: Arc::new(tokio::sync::Notify::new()),
        }
    }

    pub fn record(&self, snap: UiSnapshot) {
        self.record_observed(snap.clone());
        record_snapshot(&self.latest, snap);
    }

    fn record_observed(&self, snap: UiSnapshot) {
        record_snapshot(&self.latest_observed, snap);
    }

    pub(crate) fn ticket(&self) -> ObservationTicket {
        ObservationTicket {
            lifetime: self.visual.read().lifetime,
            intent: self.hub.intent_generation(),
        }
    }

    pub(crate) fn accepts(&self, ticket: ObservationTicket) -> bool {
        self.is_current(&self.visual.read(), ticket)
    }

    fn is_current(&self, cache: &VisualCache, ticket: ObservationTicket) -> bool {
        ticket.lifetime == cache.lifetime
            && ticket.intent == self.hub.intent_generation()
            && !self.hub.is_cancelled()
    }

    fn record_visual_eyes(&self, ticket: ObservationTicket, eyes: LiveVisualEyes) -> bool {
        let mut cache = self.visual.write();
        if !self.is_current(&cache, ticket)
            || cache.latest.as_ref().is_some_and(|(previous, old)| {
                *previous == ticket && old.captured_at >= eyes.captured_at
            })
        {
            return false;
        }
        cache.latest = Some((ticket, eyes));
        true
    }

    /// Returns a bound snapshot within the capture-age budget.
    pub fn fresh(&self, max_age: Duration) -> Option<UiSnapshot> {
        let latest = self.latest.read();
        let snap = latest.as_ref()?;
        (snap.captured_at?.elapsed() <= max_age).then(|| snap.clone())
    }

    /// Returns a background snapshot within the capture-age budget.
    pub fn fresh_observed(&self, max_age: Duration) -> Option<UiSnapshot> {
        let latest = self.latest_observed.read();
        let snap = latest.as_ref()?;
        (snap.captured_at?.elapsed() <= max_age).then(|| snap.clone())
    }

    pub fn fresh_visual_eyes(&self, hwnd: isize, max_age: Duration) -> Option<LiveVisualEyes> {
        self.fresh_visual_eyes_for(hwnd, max_age, || {
            buadive_uia::foreground_window().map(|window| window.hwnd)
        })
    }

    fn fresh_visual_eyes_for(
        &self,
        hwnd: isize,
        max_age: Duration,
        foreground: impl FnOnce() -> Option<isize>,
    ) -> Option<LiveVisualEyes> {
        let (ticket, eyes) = {
            let cache = self.visual.read();
            let (ticket, eyes) = cache.latest.as_ref()?;
            if hwnd == 0
                || eyes.hwnd != hwnd
                || eyes.captured_at.elapsed() > max_age
                || !self.is_current(&cache, *ticket)
            {
                return None;
            }
            (*ticket, eyes.clone())
        };
        (foreground() == Some(hwnd)
            && self.accepts(ticket)
            && eyes.captured_at.elapsed() <= max_age)
            .then_some(eyes)
    }

    /// Marks whether an active desktop task is running (pauses background captures when idle = 0% CPU).
    pub fn set_active(&self, on: bool) {
        self.active.store(on, Ordering::SeqCst);
        if on {
            self.wake_visual.notify_one();
        } else {
            self.visual_enabled.store(false, Ordering::SeqCst);
            let mut cache = self.visual.write();
            cache.lifetime += 1;
            cache.latest = None;
            *self.latest.write() = None;
            *self.latest_observed.write() = None;
        }
    }

    /// Enables or disables the continuous background `Dive-Vision` Eyes stream for the active task.
    pub fn set_visual_eyes_active(&self, enabled: bool, goal: &str) {
        if !goal.trim().is_empty() {
            *self.goal_hint.write() = goal.trim().chars().take(96).collect();
        }
        self.visual_enabled.store(enabled, Ordering::SeqCst);
        if enabled {
            self.ensure_visual_eyes_stream();
            self.wake_visual.notify_one();
        }
    }

    /// Spawns a single zero-idle-spin background visual stream that watches `<2 ms` Luma tile diffs
    /// while a task is active and feeds crisp `480p` frames to local `Dive-Vision-0.8B` only when
    /// pixels meaningfully change (Skydive-style concurrent perception with 0% idle overhead!).
    pub fn ensure_visual_eyes_stream(&self) {
        if self.visual_spawned.swap(true, Ordering::SeqCst) {
            return;
        }
        let ring = self.clone();
        tokio::spawn(async move {
            let mut last_luma: Option<buadive_cursor::cv_watch::LumaFrame> = None;
            let mut last_infer_at: Option<Instant> = None;
            let mut last_ticket = None;
            loop {
                if !ring.active.load(Ordering::Acquire)
                    || !ring.visual_enabled.load(Ordering::Acquire)
                {
                    ring.wake_visual.notified().await;
                    continue;
                }
                if !buadive_providers::discover_dive_vision().has_vision() {
                    ring.visual_enabled.store(false, Ordering::SeqCst);
                    continue;
                }
                let ticket = ring.ticket();
                if last_ticket != Some(ticket) {
                    last_luma = None;
                    last_infer_at = None;
                    last_ticket = Some(ticket);
                }
                let luma_res = tokio::task::spawn_blocking(|| {
                    buadive_cursor::cv_watch::capture_cv_frame(None)
                })
                .await
                .ok()
                .and_then(Result::ok);

                if let Some(curr) = luma_res {
                    let changed = match &last_luma {
                        None => true,
                        Some(prev) => prev.diff(&curr).is_visual_change(),
                    };
                    let min_gap_elapsed =
                        last_infer_at.is_none_or(|t| t.elapsed() >= Duration::from_millis(2400));
                    let stale =
                        last_infer_at.is_none_or(|t| t.elapsed() >= Duration::from_millis(4500));
                    let fg_busy = buadive_providers::shared_onejev().is_foreground_busy();
                    if !fg_busy
                        && ((changed && min_gap_elapsed) || stale)
                        && ring.active.load(Ordering::Acquire)
                        && ring.visual_enabled.load(Ordering::Acquire)
                    {
                        let goal = ring.goal_hint.read().clone();
                        if curr.hwnd != 0
                            && ring
                                .capture_and_describe(ticket, Some(curr.hwnd), &goal)
                                .await
                        {
                            last_luma = Some(curr);
                            last_infer_at = Some(Instant::now());
                        }
                    }
                }
                tokio::time::sleep(Duration::from_millis(450)).await;
            }
        });
    }

    /// Prewarm in the current activation. A run can use the result until its lifetime ends.
    pub(crate) fn prewarm_visual_eyes_once(
        &self,
        ticket: ObservationTicket,
        snap: Option<&UiSnapshot>,
    ) {
        if !self.accepts(ticket) || snap.is_some_and(|s| buadive_uia::is_self_window(&s.window)) {
            return;
        }
        let expected_hwnd = snap.map(|s| s.window.hwnd).filter(|hwnd| *hwnd != 0);
        let ring = self.clone();
        tokio::spawn(async move {
            ring.capture_and_describe(ticket, expected_hwnd, "").await;
        });
    }

    fn should_describe(&self, ticket: ObservationTicket, captured_at: Instant) -> bool {
        let cache = self.visual.read();
        self.is_current(&cache, ticket)
            && captured_at.elapsed() <= LIVE_EYES_MAX_AGE
            && !cache.latest.as_ref().is_some_and(|(previous, eyes)| {
                *previous == ticket && eyes.captured_at >= captured_at
            })
    }

    async fn capture_and_describe(
        &self,
        ticket: ObservationTicket,
        hwnd: Option<isize>,
        goal: &str,
    ) -> bool {
        let provider = buadive_providers::shared_onejev();
        if !self.accepts(ticket) || provider.is_foreground_busy() {
            return false;
        }
        let Ok(Ok(frame)) = tokio::task::spawn_blocking(move || {
            capture_observed_window(buadive_cursor::ScreenResolution::P480, hwnd)
        })
        .await
        else {
            return false;
        };
        if !self.should_describe(ticket, frame.captured_at) {
            return false;
        }
        let Ok(Ok(eye)) = tokio::time::timeout(
            Duration::from_millis(4500),
            provider.describe_screen_live(&frame.window.title, goal, &frame.image.base64_data),
        )
        .await
        else {
            return false;
        };
        self.record_visual_eyes(
            ticket,
            visual_summary(frame.window, frame.captured_at, eye.summary, eye.elapsed_ms),
        )
    }

    /// Spawns a pure event-driven background listener (`watch::Receiver::changed`) that refreshes
    /// `latest_observed` on UIA change events ONLY while `active` is true (zero idle CPU!).
    pub fn spawn_event_refresher(&self, uia: UiaEngine, signal: UiaChangeSignal) {
        let ring = self.clone();
        tokio::spawn(async move {
            let mut rx = signal.subscribe();
            while rx.changed().await.is_ok() {
                if !ring.active.load(Ordering::Acquire) {
                    continue;
                }
                // Brief coalesce so rapid focus bursts collapse into one lightweight capture.
                tokio::time::sleep(Duration::from_millis(45)).await;
                if !ring.active.load(Ordering::Acquire) {
                    continue;
                }
                let ticket = ring.ticket();
                if let Ok(snap) = uia.observe_foreground(60).await {
                    let cache = ring.visual.read();
                    if ring.active.load(Ordering::Acquire) && ring.is_current(&cache, ticket) {
                        ring.record_observed(snap);
                        ring.wake_visual.notify_one();
                    }
                }
            }
        });
    }
}

fn visual_summary(
    window: WindowInfo,
    captured_at: Instant,
    summary: String,
    infer_ms: u64,
) -> LiveVisualEyes {
    LiveVisualEyes {
        hwnd: window.hwnd,
        win_title: window.title,
        summary,
        infer_ms,
        captured_at,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn returns_fresh_snapshot_within_budget_and_expires_stale_one() {
        let ring = ObservationRing::new(SteeringHub::new());
        assert!(ring.fresh(Duration::from_millis(200)).is_none());
        let mut snap = UiSnapshot {
            captured_at: Some(Instant::now()),
            ..UiSnapshot::default()
        };
        snap.window.title = "YouTube".into();
        ring.record(snap);
        let got = ring.fresh(Duration::from_secs(5)).expect("fresh snapshot");
        assert_eq!(got.window.title, "YouTube");
        assert_eq!(
            ring.fresh_observed(Duration::from_secs(5))
                .unwrap()
                .window
                .title,
            "YouTube"
        );
        assert!(ring.fresh(Duration::ZERO).is_none());
    }

    #[test]
    fn observed_update_never_clobbers_bound_snapshot() {
        let ring = ObservationRing::new(SteeringHub::new());
        let mut bound = UiSnapshot {
            captured_at: Some(Instant::now() - Duration::from_millis(1)),
            ..UiSnapshot::default()
        };
        bound.window.title = "Bound Tab".into();
        ring.record(bound);

        let mut obs = UiSnapshot {
            captured_at: Some(Instant::now()),
            ..UiSnapshot::default()
        };
        obs.window.title = "Observed Popup".into();
        ring.record_observed(obs);

        assert_eq!(
            ring.fresh(Duration::from_secs(5)).unwrap().window.title,
            "Bound Tab"
        );
        assert_eq!(
            ring.fresh_observed(Duration::from_secs(5))
                .unwrap()
                .window
                .title,
            "Observed Popup"
        );
    }

    #[test]
    fn late_completion_does_not_replace_a_newer_capture() {
        let ring = ObservationRing::new(SteeringHub::new());
        let now = Instant::now();
        let newer = LiveVisualEyes {
            hwnd: 42,
            win_title: String::new(),
            summary: "new".into(),
            infer_ms: 0,
            captured_at: now,
        };
        let older = LiveVisualEyes {
            summary: "old".into(),
            captured_at: now - Duration::from_secs(1),
            ..newer.clone()
        };
        assert!(ring.record_visual_eyes(ring.ticket(), newer));
        assert!(!ring.record_visual_eyes(ring.ticket(), older));
        assert_eq!(
            ring.fresh_visual_eyes_for(42, Duration::from_secs(5), || Some(42))
                .unwrap()
                .summary,
            "new"
        );
    }

    #[test]
    fn an_observation_from_a_stopped_run_does_not_reach_the_next_run() {
        let ring = ObservationRing::new(SteeringHub::new());
        ring.set_active(true);
        let old = LiveVisualEyes {
            hwnd: 42,
            win_title: String::new(),
            summary: "old run".into(),
            infer_ms: 0,
            captured_at: Instant::now(),
        };
        let ticket = ring.ticket();
        ring.hub.request_cancel();
        assert!(!ring.record_visual_eyes(ticket, old.clone()));
        ring.set_active(false);
        ring.hub.reset_for_run();
        ring.set_active(true);
        assert!(!ring.record_visual_eyes(ticket, old));
        assert!(
            ring.fresh_visual_eyes_for(42, Duration::from_secs(5), || Some(42))
                .is_none()
        );
    }

    #[test]
    fn recording_an_old_bound_snapshot_does_not_replace_the_newer_observed_one() {
        let ring = ObservationRing::new(SteeringHub::new());
        let mut old = UiSnapshot {
            captured_at: Some(Instant::now() - Duration::from_secs(1)),
            ..UiSnapshot::default()
        };
        old.window.title = "old".into();
        let mut new = UiSnapshot {
            captured_at: Some(Instant::now()),
            ..UiSnapshot::default()
        };
        new.window.title = "new".into();
        ring.record(old.clone());
        ring.record_observed(new);
        ring.record(old);
        assert_eq!(
            ring.fresh_observed(Duration::from_secs(5))
                .unwrap()
                .window
                .title,
            "new"
        );
    }

    #[test]
    fn inference_completion_preserves_the_capture_time_and_window() {
        let ring = ObservationRing::new(SteeringHub::new());
        let captured_at = Instant::now() - Duration::from_secs(6);
        let window = WindowInfo {
            hwnd: 42,
            title: "Captured window".into(),
            ..Default::default()
        };
        let eyes = visual_summary(window, captured_at, "Old loading screen".into(), 3500);
        assert_eq!(eyes.captured_at, captured_at);
        assert_eq!(eyes.win_title, "Captured window");
        assert!(ring.record_visual_eyes(ring.ticket(), eyes));
        assert!(
            ring.fresh_visual_eyes_for(42, Duration::from_secs(5), || Some(42))
                .is_none()
        );
    }

    #[test]
    fn skips_inference_for_reused_frames_we_have_already_seen_or_that_are_too_old() {
        let ring = ObservationRing::new(SteeringHub::new());
        let ticket = ring.ticket();
        let now = Instant::now();
        let captured_at = now - Duration::from_secs(4);
        let window = WindowInfo {
            hwnd: 42,
            title: "Captured window".into(),
            ..Default::default()
        };
        assert!(ring.should_describe(ticket, captured_at));
        assert!(ring.record_visual_eyes(
            ticket,
            visual_summary(window, captured_at, "Ready".into(), 20),
        ));
        assert!(!ring.should_describe(ticket, captured_at));
        assert!(!ring.should_describe(ticket, now - Duration::from_secs(6)));
        assert!(ring.should_describe(ticket, now));
    }

    #[test]
    fn visual_eyes_match_active_window_and_expire_cleanly() {
        let ring = ObservationRing::new(SteeringHub::new());
        ring.record_visual_eyes(
            ring.ticket(),
            LiveVisualEyes {
                hwnd: 42,
                win_title: "GitHub".into(),
                summary: "VIEW: GitHub repo | VISIBLE: 120 stars badge | STATE: ready".into(),
                infer_ms: 145,
                captured_at: Instant::now(),
            },
        );
        assert!(
            ring.fresh_visual_eyes_for(42, Duration::from_secs(4), || Some(42))
                .is_some()
        );
        assert!(
            ring.fresh_visual_eyes_for(0, Duration::from_secs(4), || Some(42))
                .is_none()
        );
        assert!(
            ring.fresh_visual_eyes_for(99, Duration::from_secs(4), || Some(42))
                .is_none()
        );
        assert!(
            ring.fresh_visual_eyes_for(42, Duration::from_secs(4), || Some(99))
                .is_none()
        );
        assert!(
            ring.fresh_visual_eyes_for(42, Duration::ZERO, || Some(42))
                .is_none()
        );
    }
}
