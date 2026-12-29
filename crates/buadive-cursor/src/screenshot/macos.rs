//! ScreenCaptureKit capture. Bounds are global points, output is whatever pixel size is asked for.
use anyhow::{anyhow, bail, Result};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::AnyThread;
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGDisplayBounds, CGGetActiveDisplayList,
    CGImage, CGMainDisplayID, CGPreflightScreenCaptureAccess, CGRequestScreenCaptureAccess,
};
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{
    SCContentFilter, SCScreenshotManager, SCShareableContent, SCStreamConfiguration,
};
use parking_lot::Mutex;
use std::ptr::NonNull;
use std::sync::mpsc;
use std::time::Duration;

const RECORDING_HELP: &str = "Screen Recording permission is off. Open System Settings > Privacy & Security > Screen & System Audio Recording, enable the app running BUA Dive (your terminal when started from one), then restart it.";
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(4);

pub fn can_record_screen() -> bool {
    CGPreflightScreenCaptureAccess()
}

/// Shows the system permission prompt when access is missing.
pub fn request_screen_recording() -> bool {
    CGRequestScreenCaptureAccess()
}

type Bounds = (i32, i32, i32, i32);

/// `(left, top, right, bottom)`, main display first.
fn displays() -> Vec<(u32, Bounds)> {
    let mut ids = [0u32; 16];
    let mut count = 0;
    unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
    ids[..count as usize]
        .iter()
        .map(|&id| {
            let r = CGDisplayBounds(id);
            let (l, t) = (r.origin.x as i32, r.origin.y as i32);
            (id, (l, t, l + r.size.width as i32, t + r.size.height as i32))
        })
        .collect()
}

fn distance(b: Bounds, x: i32, y: i32) -> i64 {
    let dx = (b.0 - x).max(x - (b.2 - 1)).max(0) as i64;
    let dy = (b.1 - y).max(y - (b.3 - 1)).max(0) as i64;
    dx * dx + dy * dy
}

/// `(left, top, right, bottom)` of the display nearest to a point.
pub(crate) fn display_at(x: i32, y: i32) -> Option<Bounds> {
    display_with_id_at(x, y).map(|(_, b)| b)
}

pub(crate) fn display_with_id_at(x: i32, y: i32) -> Option<(u32, Bounds)> {
    displays().into_iter().min_by_key(|(_, b)| distance(*b, x, y))
}

/// The display area left over by the menu bar and Dock.
pub(crate) fn usable_screen_at(x: i32, y: i32) -> Bounds {
    use objc2::MainThreadMarker;
    let full = display_at(x, y).unwrap_or((0, 0, 1440, 900));
    let main_height = CGDisplayBounds(CGMainDisplayID()).size.height;
    // Only reads geometry. Waiting for the main thread here could deadlock a blocked caller.
    let mtm = unsafe { MainThreadMarker::new_unchecked() };
    for screen in objc2_app_kit::NSScreen::screens(mtm) {
        if screen.frame().origin.x as i32 == full.0
            && (main_height - screen.frame().origin.y - screen.frame().size.height) as i32 == full.1
        {
            let v = screen.visibleFrame();
            let top = (main_height - v.origin.y - v.size.height) as i32;
            let left = v.origin.x as i32;
            return (left, top, left + v.size.width as i32, top + v.size.height as i32);
        }
    }
    full
}

pub(crate) fn foreground_hwnd() -> Option<isize> {
    buadive_uia::foreground_window().map(|w| w.hwnd)
}

/// `(left, top, width, height)`, or `None` for a window too small to be useful.
pub(crate) fn window_rect(hwnd: isize) -> Option<Bounds> {
    let r = buadive_uia::window_info(hwnd)?.rect;
    (r.width() > 40 && r.height() > 40).then_some((r.left, r.top, r.width(), r.height()))
}

pub(crate) fn primary_screen() -> Bounds {
    let r = CGDisplayBounds(CGMainDisplayID());
    (0, 0, r.size.width as i32, r.size.height as i32)
}

pub(super) fn screen_of(hwnd: isize) -> Option<Bounds> {
    let (l, t, w, h) = window_rect(hwnd)?;
    let (left, top, right, bottom) = display_at(l + w / 2, t + h / 2)?;
    Some((left, top, right - left, bottom - top))
}

/// Capture objects are immutable once built, so other threads may use them.
struct Sendable<T>(T);
unsafe impl<T> Send for Sendable<T> {}

/// Listing displays takes far longer than a capture, so keep one filter per display.
static FILTERS: Mutex<Vec<(u32, Bounds, Option<&'static str>, Sendable<Retained<SCContentFilter>>)>> = Mutex::new(Vec::new());

/// `without` leaves out this app's windows with that title.
fn filter_for(display: u32, bounds: Bounds, without: Option<&'static str>) -> Result<Retained<SCContentFilter>> {
    let mut filters = FILTERS.lock();
    if let Some((.., filter)) = filters.iter().find(|(id, b, w, _)| (*id, *b, *w) == (display, bounds, without)) {
        return Ok(filter.0.clone());
    }
    let content = shareable_content()?;
    let shared = unsafe { content.displays() }
        .iter()
        .find(|d| unsafe { d.displayID() } == display)
        .ok_or_else(|| anyhow!("The display is no longer connected"))?;
    let excluded: Vec<_> = unsafe { content.windows() }
        .iter()
        .filter(|w| unsafe {
            without.is_some_and(|title| w.title().is_some_and(|t| t.to_string() == title))
                && w.owningApplication().is_some_and(|app| app.processID() == std::process::id() as i32)
        })
        .collect();
    let filter = unsafe {
        SCContentFilter::initWithDisplay_excludingWindows(
            SCContentFilter::alloc(), &shared, &NSArray::from_retained_slice(&excluded),
        )
    };
    // The window may not exist yet, so look for it again next time.
    if without.is_none() || !excluded.is_empty() {
        filters.retain(|(id, _, w, _)| (*id, *w) != (display, without));
        filters.push((display, bounds, without, Sendable(filter.clone())));
    }
    Ok(filter)
}

fn shareable_content() -> Result<Retained<SCShareableContent>> {
    let (tx, rx) = mpsc::channel();
    let done = RcBlock::new(move |content: *mut SCShareableContent, error: *mut NSError| {
        let content = unsafe { Retained::retain(content) };
        let _ = tx.send(Sendable(content.ok_or_else(|| describe(error))));
    });
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&done) };
    rx.recv_timeout(CAPTURE_TIMEOUT)
        .map_err(|_| anyhow!("macOS did not list the capture targets in time"))?
        .0
        .map_err(|e| anyhow!("Screen capture failed: {e}"))
}

fn describe(error: *mut NSError) -> String {
    unsafe { error.as_ref() }
        .map_or_else(|| "unknown error".into(), |e| e.localizedDescription().to_string())
}

/// `(source rect inside the display, target rect inside the output)`. `None` when they never meet.
fn visible_part(region: Bounds, display: Bounds, out: (i32, i32)) -> Option<(Bounds, Bounds)> {
    let (left, top, width, height) = region;
    let (l, t) = (left.max(display.0), top.max(display.1));
    let (r, b) = ((left + width).min(display.2), (top + height).min(display.3));
    if r <= l || b <= t {
        return None;
    }
    let scale = |v: i32, from: i32, to: i32| (v as f64 * to as f64 / from as f64).round() as i32;
    let (x, y) = (scale(l - left, width, out.0), scale(t - top, height, out.1));
    let (w, h) = (scale(r - left, width, out.0) - x, scale(b - top, height, out.1) - y);
    Some(((l - display.0, t - display.1, r - l, b - t), (x, y, w.max(1), h.max(1))))
}

#[derive(Debug, PartialEq, Eq)]
enum CaptureTarget {
    Display,
    Window(u32),
}

fn capture_target(target_hwnd: Option<isize>) -> Result<CaptureTarget> {
    match target_hwnd {
        None => Ok(CaptureTarget::Display),
        Some(id) => {
            let id = u32::try_from(id).map_err(|_| anyhow!("Invalid macOS window ID"))?;
            if id == 0 { bail!("Invalid macOS window ID"); }
            Ok(CaptureTarget::Window(id))
        }
    }
}

/// Returns tightly packed top-down BGRA. An explicit window ID captures only
/// that window. For display crops, anything outside the display stays black.
// shortcut: a region across two displays shows only the larger part, composite both when that matters
pub(crate) fn capture_scaled_bgra(
    target_hwnd: Option<isize>,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
    out_w: i32,
    out_h: i32,
) -> Result<Vec<u8>> {
    match capture_target(target_hwnd)? {
        CaptureTarget::Display => capture_without(None, (left, top, width, height), out_w, out_h),
        CaptureTarget::Window(id) => capture_window_bgra(id, (left, top, width, height), out_w, out_h),
    }
}

// A window filter is resolved by CGWindowID, not by display coordinates. Do not
// use a display fallback when the requested window vanished: that could return
// an unrelated window. Window captures omit shadows so the image matches the
// window geometry used for subsequent coordinate mapping.
fn capture_window_bgra(id: u32, bounds: Bounds, out_w: i32, out_h: i32) -> Result<Vec<u8>> {
    if !can_record_screen() { bail!(RECORDING_HELP); }
    let filter = window_filter_for(id, bounds)?;
    let image = capture(&filter, None, out_w, out_h).inspect_err(|_| { *WINDOW_FILTER.lock() = None; })?;
    image_to_bgra(&image, (0, 0, out_w, out_h), out_w, out_h)
}

// CV watches repeatedly sample the same window. Cache only the most recent
// window and observed geometry, and invalidate on capture errors.
static WINDOW_FILTER: Mutex<Option<(u32, Bounds, Sendable<Retained<SCContentFilter>>)>> = Mutex::new(None);

fn window_filter_for(id: u32, bounds: Bounds) -> Result<Retained<SCContentFilter>> {
    let mut cached = WINDOW_FILTER.lock();
    if let Some((prev_id, prev_bounds, filter)) = cached.as_ref() {
        if *prev_id == id && *prev_bounds == bounds { return Ok(filter.0.clone()); }
    }
    let content = shareable_content()?;
    let window = unsafe { content.windows() }.iter()
        .find(|window| unsafe { window.windowID() } == id)
        .ok_or_else(|| anyhow!("The target window is no longer available for capture"))?;
    let frame = unsafe { window.frame() };
    let expected = [bounds.0 as f64, bounds.1 as f64, bounds.2 as f64, bounds.3 as f64];
    let actual = [frame.origin.x, frame.origin.y, frame.size.width, frame.size.height];
    if actual.iter().zip(expected).any(|(a, b)| (a - b).abs() > 2.0) {
        bail!("The target window moved or resized before capture; inspect it again");
    }
    let filter = unsafe {
        SCContentFilter::initWithDesktopIndependentWindow(SCContentFilter::alloc(), &window)
    };
    *cached = Some((id, bounds, Sendable(filter.clone())));
    Ok(filter)
}

/// Like `capture_scaled_bgra`, leaving out this app's windows with the given title.
pub(crate) fn capture_without(
    title: Option<&'static str>, region: Bounds, out_w: i32, out_h: i32,
) -> Result<Vec<u8>> {
    if !can_record_screen() {
        bail!(RECORDING_HELP);
    }
    let (display, bounds, (source, target)) = displays()
        .into_iter()
        .filter_map(|(id, b)| Some((id, b, visible_part(region, b, (out_w, out_h))?)))
        .max_by_key(|(_, _, (s, _))| s.2 as i64 * s.3 as i64)
        .ok_or_else(|| anyhow!("Capture area is outside every display"))?;

    let filter = filter_for(display, bounds, title)?;
    let image = capture(&filter, Some(source), target.2, target.3).inspect_err(|_| FILTERS.lock().clear())?;
    image_to_bgra(&image, target, out_w, out_h)
}

fn image_to_bgra(image: &CGImage, target: Bounds, out_w: i32, out_h: i32) -> Result<Vec<u8>> {
    let mut pixels = vec![0u8; (out_w * out_h * 4) as usize];
    let space = unsafe { CGColorSpace::with_name(Some(objc2_core_graphics::kCGColorSpaceSRGB)) };
    const BGRA_PREMULTIPLIED: u32 = 2 | (2 << 12);
    let context = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr().cast(), out_w as usize, out_h as usize, 8, out_w as usize * 4,
            space.as_deref(), BGRA_PREMULTIPLIED,
        )
    }
    .ok_or_else(|| anyhow!("macOS could not allocate the screenshot"))?;
    let at = CGPoint { x: target.0 as f64, y: (out_h - target.1 - target.3) as f64 };
    let size = CGSize { width: target.2 as f64, height: target.3 as f64 };
    CGContext::draw_image(Some(&context), CGRect { origin: at, size }, Some(image));
    drop(context);
    Ok(pixels)
}

fn capture(filter: &SCContentFilter, source: Option<Bounds>, w: i32, h: i32) -> Result<CFRetained<CGImage>> {
    let config = unsafe { SCStreamConfiguration::new() };
    unsafe {
        if let Some(source) = source {
            config.setSourceRect(CGRect {
                origin: CGPoint { x: source.0 as f64, y: source.1 as f64 },
                size: CGSize { width: source.2 as f64, height: source.3 as f64 },
            });
        } else {
            config.setIgnoreShadowsSingleWindow(true);
            config.setIgnoreGlobalClipSingleWindow(true);
        }
        config.setWidth(w as usize);
        config.setHeight(h as usize);
        config.setScalesToFit(true);
        config.setShowsCursor(false);
    }
    let (tx, rx) = mpsc::channel();
    let done = RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
        let image = NonNull::new(image).map(|p| unsafe { CFRetained::retain(p) });
        let _ = tx.send(Sendable(image.ok_or_else(|| describe(error))));
    });
    unsafe {
        SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(filter, &config, Some(&done));
    }
    rx.recv_timeout(CAPTURE_TIMEOUT)
        .map_err(|_| anyhow!("macOS did not return a screenshot in time"))?
        .0
        .map_err(|e| anyhow!("Screen capture failed: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_window_id_selects_window_capture_not_display_crop() {
        assert_eq!(capture_target(Some(123)).unwrap(), CaptureTarget::Window(123));
        assert_eq!(capture_target(None).unwrap(), CaptureTarget::Display);
    }

    #[test]
    fn invalid_explicit_window_id_is_not_a_display_fallback() {
        assert!(capture_target(Some(0)).is_err());
        assert!(capture_target(Some(-1)).is_err());
    }

    // Run only with the two synthetic, fully overlapping windows constructed by
    // scripts/macos-window-capture-fixture.swift. Never capture an arbitrary app.
    #[test]
    #[ignore = "requires the synthetic macOS fixture and Screen Recording permission"]
    fn captures_target_window_even_when_fully_occluded() {
        let id = |name| std::env::var(name).unwrap().parse::<isize>().unwrap();
        let target = id("BUADIVE_FIXTURE_TARGET");
        let overlay = id("BUADIVE_FIXTURE_OVERLAY");
        let t = buadive_uia::window_info(target).expect("fixture target");
        let o = buadive_uia::window_info(overlay).expect("fixture overlay");
        assert_eq!(t.title, "BUADive Capture Fixture Target");
        assert_eq!(o.title, "BUADive Capture Fixture Overlay");
        assert_eq!(t.rect, o.rect);
        let (left, top, width, height) = window_rect(target).unwrap();
        let (w, h) = (96, 64);
        let centre = |pixels: &[u8]| {
            let at = ((h / 2 * w + w / 2) * 4) as usize;
            (pixels[at], pixels[at + 1], pixels[at + 2]) // BGRA
        };
        let display = capture_scaled_bgra(None, left, top, width, height, w, h).unwrap();
        let (b, g, r) = centre(&display);
        assert!(b > 170 && g < 90 && r < 90, "fixture must cover target with blue");
        for _ in 0..2 {
            let started = std::time::Instant::now();
            let window = capture_scaled_bgra(Some(target), left, top, width, height, w, h).unwrap();
            let (b, g, r) = centre(&window);
            assert!(r > 170 && g < 90 && b < 90, "target capture must contain red, not blue overlay");
            eprintln!("fixture window ({left},{top},{width},{height}) captured in {} ms", started.elapsed().as_millis());
        }
    }

    #[test]
    fn crops_a_window_hanging_off_a_display_to_the_left() {
        let display = (-1000, 0, 0, 800);
        // Half of the window is past the left edge of that display.
        let (source, target) = visible_part((-1100, 100, 200, 100), display, (100, 50)).unwrap();
        assert_eq!((source, target), ((0, 100, 100, 100), (50, 0, 50, 50)));
        assert!(visible_part((10, 10, 50, 50), display, (50, 50)).is_none());
    }

    #[test]
    fn nearest_display_owns_points_outside_every_screen() {
        assert_eq!(distance((0, 0, 100, 100), 50, 50), 0);
        assert!(distance((0, 0, 100, 100), 130, 50) < distance((-100, 0, 0, 100), 130, 50));
    }
}
