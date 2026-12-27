//! macOS pointer and keyboard gestures with the same behaviour as the Windows module.
pub use crate::gesture::*;
use anyhow::{Result, anyhow};
use buadive_macos::CGPoint;
use buadive_macos::input::{self as native, Button, Phase};
use buadive_macos::windows::{self, Manage};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static SYNTHETIC_ESCAPE_UNTIL_MS: AtomicU64 = AtomicU64::new(0);
/// Nesting depth and the pointer position to restore once the outermost gesture ends.
static POINTER_SCOPE: Mutex<(usize, Option<CGPoint>)> = Mutex::new((0, None));

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn pause(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

fn point(x: i32, y: i32) -> CGPoint {
    CGPoint { x: f64::from(x), y: f64::from(y) }
}

/// True while our own Escape key press could still be mistaken for the user's stop request.
pub fn is_synthetic_escape_active() -> bool {
    now_ms() <= SYNTHETIC_ESCAPE_UNTIL_MS.load(Ordering::Acquire)
}

pub fn is_synthetic_pointer_active() -> bool {
    POINTER_SCOPE.lock().0 > 0
}

/// Returns the user's pointer to where it was after a batch of synthetic gestures.
pub struct BatchCursorScope(());

impl BatchCursorScope {
    pub fn enter() -> Self {
        let mut scope = POINTER_SCOPE.lock();
        if scope.0 == 0 {
            scope.1 = native::cursor_position();
            buadive_macos::panel::set_pass_through(true);
        }
        scope.0 += 1;
        Self(())
    }
}

impl Drop for BatchCursorScope {
    fn drop(&mut self) {
        let mut scope = POINTER_SCOPE.lock();
        scope.0 -= 1;
        if scope.0 == 0 {
            pass_through_later();
            if let Some(p) = scope.1.take() {
                // Events are delivered asynchronously. Let the app hit-test them before moving away.
                pause(12);
                native::warp_cursor(p);
            }
        }
    }
}

/// Gives the last click time to land before the notch takes clicks again.
fn pass_through_later() {
    std::thread::spawn(|| {
        pause(60);
        if !is_synthetic_pointer_active() {
            buadive_macos::panel::set_pass_through(false);
        }
    });
}

/// Releases a held button even when the gesture fails half way.
struct Held {
    button: Button,
    at: CGPoint,
    flags: u64,
    down: bool,
}

impl Held {
    fn press(button: Button, at: CGPoint, flags: u64) -> Result<Self> {
        native::mouse(Phase::Down, button, at, flags, 1)?;
        Ok(Self { button, at, flags, down: true })
    }
    fn drag(&mut self, to: CGPoint) -> Result<()> {
        self.at = to;
        native::mouse(Phase::Drag, self.button, to, self.flags, 1)
    }
    fn release(&mut self) -> Result<()> {
        self.down = false;
        native::mouse(Phase::Up, self.button, self.at, self.flags, 1)
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        if self.down {
            let _ = self.release();
        }
    }
}

fn native_button(b: MouseButton) -> Button {
    match b {
        MouseButton::Left => Button::Left,
        MouseButton::Middle => Button::Middle,
        MouseButton::Right => Button::Right,
    }
}

/// Input goes wherever focus is, so a window that will not come forward is an error.
fn aim(window: isize, x: i32, y: i32) -> Result<CGPoint> {
    let p = point(x, y);
    if window != 0 {
        focus_window_by_hwnd(window)?;
    }
    windows::check_target(window as u32, p)?;
    Ok(p)
}

pub fn window_tap(window: isize, x: i32, y: i32) -> Result<()> {
    if window == 0 || foreground_window_rect().map(|w| w.0) != Some(window) {
        return Err(anyhow!("Target window changed before tap."));
    }
    mouse_click(window, x, y, false, false)
}

pub fn mouse_click(window: isize, x: i32, y: i32, right: bool, double: bool) -> Result<()> {
    let at = aim(window, x, y)?;
    let _scope = BatchCursorScope::enter();
    let button = if right { Button::Right } else { Button::Left };
    native::mouse(Phase::Move, button, at, 0, 0)?;
    pause(6);
    for click in 1..=if double { 2 } else { 1 } {
        native::mouse(Phase::Down, button, at, 0, click)?;
        pause(12);
        native::mouse(Phase::Up, button, at, 0, click)?;
        pause(12);
    }
    Ok(())
}

pub fn hover_point(window: isize, x: i32, y: i32) -> Result<()> {
    let at = aim(window, x, y)?;
    native::mouse(Phase::Move, Button::Left, at, 0, 0)?;
    pause(5);
    Ok(())
}

pub fn mouse_drag(window: isize, fx: i32, fy: i32, tx: i32, ty: i32) -> Result<()> {
    mouse_drag_ext(window, fx, fy, tx, ty, &DragOptions::default())
}

pub fn mouse_drag_ext(window: isize, fx: i32, fy: i32, tx: i32, ty: i32, opts: &DragOptions<'_>) -> Result<()> {
    mouse_drag_ext_tracked(window, fx, fy, tx, ty, opts, None)
}

pub fn mouse_drag_ext_tracked(
    window: isize, fx: i32, fy: i32, tx: i32, ty: i32, opts: &DragOptions<'_>,
    cursor: Option<&crate::CursorAnimator>,
) -> Result<()> {
    let button = opts.button.unwrap_or(MouseButton::Left);
    let flags = match opts.modifiers.map(str::trim).filter(|m| !m.is_empty()) {
        Some(m) => native::parse_combo(m)?.1,
        None => 0,
    };
    let from = aim(window, fx, fy)?;
    let slow = opts.relative || button != MouseButton::Left || flags != 0;
    let hold = opts.hold_ms.unwrap_or(if slow { 36 } else { 14 }).clamp(6, 500);
    let step_ms = opts.step_ms.unwrap_or(if slow { 8 } else { 3 }).clamp(1, 50);
    let distance = f64::from(tx - fx).hypot(f64::from(ty - fy));
    let steps = opts.steps.unwrap_or(((distance / 12.0).ceil() as i32).clamp(12, 48)).clamp(4, 120);

    let _scope = BatchCursorScope::enter();
    native::mouse(Phase::Move, native_button(button), from, flags, 0)?;
    pause(if slow { 18 } else { 8 });
    let mut held = Held::press(native_button(button), from, flags)?;
    pause(hold);
    for i in 1..=steps {
        let (x, y) = (fx + (tx - fx) * i / steps, fy + (ty - fy) * i / steps);
        held.drag(point(x, y))?;
        if let Some(c) = cursor {
            c.follow(x, y);
        }
        pause(step_ms);
    }
    pause(if slow { 24 } else { 10 });
    held.release()
}

pub fn mouse_drag_drop(src: isize, fx: i32, fy: i32, dst: Option<isize>, tx: i32, ty: i32) -> Result<()> {
    mouse_drag_drop_tracked(src, fx, fy, dst, tx, ty, None)
}

/// Drags an item to another place or window. The destination comes forward once the drag is live.
pub fn mouse_drag_drop_tracked(
    src: isize, fx: i32, fy: i32, dst: Option<isize>, tx: i32, ty: i32,
    cursor: Option<&crate::CursorAnimator>,
) -> Result<()> {
    let from = aim(src, fx, fy)?;
    let _scope = BatchCursorScope::enter();
    native::mouse(Phase::Move, Button::Left, from, 0, 0)?;
    pause(18);
    let mut held = Held::press(Button::Left, from, 0)?;
    pause(120);
    let distance = f64::from(tx - fx).hypot(f64::from(ty - fy)).max(1.0);
    let kick = 24.0f64.min(distance);
    let (mut cx, mut cy) = (fx, fy);
    for i in 1..=6 {
        let t = kick * f64::from(i) / 6.0 / distance;
        cx = fx + (f64::from(tx - fx) * t).round() as i32;
        cy = fy + (f64::from(ty - fy) * t).round() as i32;
        held.drag(point(cx, cy))?;
        pause(10);
    }
    if let Some(dst) = dst.filter(|d| *d != 0 && *d != src) {
        focus_window_by_hwnd(dst)?;
        pause(60);
    }
    let steps = ((distance / 30.0).ceil() as i32).clamp(20, 44);
    for i in 1..=steps {
        let (x, y) = (cx + (tx - cx) * i / steps, cy + (ty - cy) * i / steps);
        held.drag(point(x, y))?;
        if let Some(c) = cursor {
            c.follow(x, y);
        }
        pause(6);
    }
    // Drop targets need a moment, and one more move, to accept the drag.
    pause(150);
    held.drag(point(tx + 1, ty))?;
    pause(40);
    held.release()?;
    pause(45);
    Ok(())
}

pub fn mouse_draw_strokes(window: isize, strokes: &[Vec<(i32, i32)>], smooth: bool) -> Result<usize> {
    mouse_draw_strokes_tracked(window, strokes, smooth, None)
}

pub fn mouse_draw_strokes_tracked(
    window: isize, strokes: &[Vec<(i32, i32)>], smooth: bool, cursor: Option<&crate::CursorAnimator>,
) -> Result<usize> {
    draw_paced(window, strokes, smooth, cursor, false, || false)
}

pub fn draw_paced(
    window: isize, strokes: &[Vec<(i32, i32)>], smooth: bool, cursor: Option<&crate::CursorAnimator>,
    browser: bool, cancelled: impl Fn() -> bool,
) -> Result<usize> {
    if strokes.is_empty() {
        return Err(anyhow!("draw_strokes requires at least one stroke"));
    }
    let _scope = BatchCursorScope::enter();
    let mut drawn = 0;
    for raw in strokes.iter().filter(|s| s.len() >= 2) {
        if cancelled() {
            return Err(anyhow!("Drawing cancelled"));
        }
        let path = if smooth && raw.len() >= 3 { catmull_rom_resample(raw, 14.0) } else { subdivide_polyline(raw, 16.0) };
        let [first, rest @ ..] = path.as_slice() else { continue };
        let start = aim(window, first.0, first.1)?;
        native::mouse(Phase::Move, Button::Left, start, 0, 0)?;
        pause(5);
        let mut held = Held::press(Button::Left, start, 0)?;
        pause(6);
        for &(x, y) in rest {
            if cancelled() {
                return Err(anyhow!("Drawing cancelled"));
            }
            held.drag(point(x, y))?;
            if let Some(c) = cursor {
                c.follow(x, y);
            }
            // The window server coalesces faster moves, which would cut corners.
            pause(if browser { 12 } else { 4 });
        }
        held.release()?;
        pause(10);
        drawn += 1;
    }
    if drawn == 0 {
        return Err(anyhow!("no valid strokes (>= 2 points) to draw"));
    }
    Ok(drawn)
}

pub fn mouse_scroll(window: isize, (x, y): (i32, i32), direction: &str, ticks: i32) -> Result<()> {
    const LINES_PER_TICK: i32 = 3;
    let n = ticks.clamp(1, 100);
    let (dy, dx) = match direction {
        "up" => (1, 0),
        "down" => (-1, 0),
        "left" => (0, 1),
        "right" => (0, -1),
        _ => return Err(anyhow!("Invalid scroll direction")),
    };
    let at = aim(window, x, y)?;
    let _scope = BatchCursorScope::enter();
    native::mouse(Phase::Move, Button::Left, at, 0, 0)?;
    pause(6);
    for _ in 0..n {
        native::scroll(dy * LINES_PER_TICK, dx * LINES_PER_TICK)?;
        pause(4);
    }
    Ok(())
}

pub fn type_unicode_text(text: &str) -> Result<()> {
    let pace = if text.chars().count() <= 80 { 4 } else { 2 };
    for ch in text.chars() {
        match ch {
            '\r' => continue,
            '\n' => native::tap(native::KEY_RETURN, 0)?,
            '\t' => native::tap(native::KEY_TAB, 0)?,
            ch => native::type_char(ch)?,
        }
        pause(pace);
    }
    Ok(())
}

pub fn send_hotkey(combo: &str) -> Result<()> {
    let (code, flags) = native::parse_combo(combo)?;
    let code = code.ok_or_else(|| anyhow!("hotkey '{combo}' needs a main key"))?;
    let escape = code == native::KEY_ESCAPE;
    if escape {
        SYNTHETIC_ESCAPE_UNTIL_MS.store(now_ms() + 220, Ordering::Release);
    }
    native::tap(code, flags)?;
    if escape {
        SYNTHETIC_ESCAPE_UNTIL_MS.store(now_ms() + 180, Ordering::Release);
    }
    Ok(())
}

/// Returns `(window, left, top, right, bottom)` for the foreground window.
pub fn foreground_window_rect() -> Option<(isize, i32, i32, i32, i32)> {
    let w = windows::foreground().filter(|w| w.id != 0)?;
    let (l, t) = (w.frame.origin.x, w.frame.origin.y);
    let (r, b) = (l + w.frame.size.width, t + w.frame.size.height);
    (r - l > 40.0 && b - t > 40.0).then_some((w.id as isize, l as i32, t as i32, r as i32, b as i32))
}

pub fn focus_window_by_hwnd(window: isize) -> Result<()> {
    manage_window_hwnd(window, WindowAction::Focus)
}

pub fn manage_window_hwnd(window: isize, action: WindowAction) -> Result<()> {
    windows::manage(window as u32, match action {
        WindowAction::Focus => Manage::Focus,
        WindowAction::Minimize => Manage::Minimize,
        WindowAction::Maximize => Manage::Maximize,
        WindowAction::Restore => Manage::Restore,
        WindowAction::Close => Manage::Close,
    })
}
