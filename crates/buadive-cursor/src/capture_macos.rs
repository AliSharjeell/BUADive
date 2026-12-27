//! macOS backend for screenshots and visual change detection.
use crate::screenshot::ScreenshotScope;
use anyhow::Result;
use buadive_macos::{CGPoint, CGRect, CGSize, capture, windows};

pub(crate) type NativeWindow = isize;

fn bounds(r: CGRect) -> (i32, i32, i32, i32) {
    (r.origin.x as i32, r.origin.y as i32, r.size.width as i32, r.size.height as i32)
}

pub(crate) fn foreground_bounds() -> Option<(isize, (i32, i32, i32, i32))> {
    let w = windows::foreground().filter(|w| w.id != 0)?;
    let b = bounds(w.frame);
    (b.2 > 40 && b.3 > 40).then_some((w.id as isize, b))
}

pub(crate) fn screen_bounds() -> (i32, i32, i32, i32) {
    let at = windows::foreground().map(|w| w.frame.origin).unwrap_or_default();
    bounds(windows::display_bounds(at))
}

pub(crate) fn resolve_scope_bounds(scope: ScreenshotScope) -> (Option<NativeWindow>, i32, i32, i32, i32) {
    let (window, (l, t, w, h)) = match scope {
        ScreenshotScope::Window => match foreground_bounds() {
            Some((id, b)) => (Some(id), b),
            None => (None, screen_bounds()),
        },
        ScreenshotScope::Screen => (None, screen_bounds()),
        ScreenshotScope::Region { left, top, width, height } => (None, (left, top, width.max(1), height.max(1))),
    };
    (window, l, t, w, h)
}

pub(crate) fn capture_scaled_bgra(
    _window: Option<NativeWindow>, left: i32, top: i32, width: i32, height: i32, out_w: i32, out_h: i32,
) -> Result<Vec<u8>> {
    let region = CGRect {
        origin: CGPoint { x: left.into(), y: top.into() },
        size: CGSize { width: width.into(), height: height.into() },
    };
    capture::region_bgra(region, out_w as usize, out_h as usize)
}

/// Raw handle of the foreground window, or `prefer` when there is none.
pub(crate) fn foreground_handle(prefer: Option<isize>) -> isize {
    foreground_bounds().map(|(id, _)| id).or(prefer).unwrap_or(0)
}

/// Window to watch for visual changes with its bounds, falling back to the screen.
pub(crate) fn watch_target(prefer: Option<isize>) -> (Option<NativeWindow>, isize, i32, i32, i32, i32) {
    let preferred = || {
        let w = windows::find(prefer? as u32)?;
        Some((w.id as isize, bounds(w.frame)))
    };
    match foreground_bounds().or_else(preferred) {
        Some((id, (l, t, w, h))) => (Some(id), id, l, t, w, h),
        None => {
            let (l, t, w, h) = screen_bounds();
            (None, 0, l, t, w, h)
        }
    }
}
