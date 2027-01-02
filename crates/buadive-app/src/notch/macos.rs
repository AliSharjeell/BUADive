//! AppKit host for the notch. A worker thread runs the animation, the main thread owns the panel.
use super::*;
use crate::companion::CompanionState;
use buadive_cursor::panel::{image_from_pixmap, new_panel, on_main, show_image};
use objc2::rc::Retained;
use objc2::{define_class, msg_send, AnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSEvent, NSPanel, NSScreen, NSTrackingArea, NSTrackingAreaOptions, NSView};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use parking_lot::Mutex;
use rune::{AppHandle, Shortcut, ShortcutId, Tray, TrayEvent, TrayIcon, TrayItem, TraySpec};
use std::cell::RefCell;
use std::sync::atomic::AtomicU32;
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};

pub(super) use buadive_cursor::panel::escape_down;

static DISPLAY_HZ: AtomicU32 = AtomicU32::new(60);
pub(super) static REDUCE_MOTION: AtomicBool = AtomicBool::new(false);
// Only poll between frames on multi-display setups. Keep the slower refresh for
// display reconfiguration, menu bar changes and single-display desktops.
const POINTER_CHECK: Duration = Duration::from_millis(100);
static FOLLOW_BOUNDS: Mutex<Option<NSRect>> = Mutex::new(None);
const IDLE_CHECK: Duration = Duration::from_millis(1500);

/// The panel lives on the main thread, so there is nothing to carry around here.
#[derive(Clone, Copy)]
pub(super) struct Window;

// Notch placement & desktop text items in the menu bar menu. 1 and 2 belong to `TrayCommand`.
const TRAY_LOCK_ID: usize = 3;
const TRAY_RESET_ID: usize = 4;
const TRAY_PLACE_TEXT_ID: usize = 5;
const TRAY_CLEAR_TEXT_ID: usize = 6;

enum Input {
    Wake,
    Toggle,
    MicShortcut(bool),
    Lens,
    ToggleMode,
    ToggleLock,
    ResetPosition,
    PlaceDesktopText,
    ClearDesktopText,
    Hover(f64, f64),
    Leave,
    Down(f64, f64, Option<(i32, i32)>, (f32, f32)),
    Drag(bool, Option<((i32, i32), (i32, i32, i32, i32))>),
    Up(f64, f64, bool, Option<((i32, i32), (i32, i32, i32, i32))>),
}

static INPUT: OnceLock<Sender<Input>> = OnceLock::new();
static BACKING_SCALE: AtomicU32 = AtomicU32::new(0);
// Keep the panel placement in sync with the rounded or flat pixels it displays.
struct NotchFrame {
    pixels: Pixmap,
    bottom: bool,
    lift: f32,
    anchor: Option<((i32, i32), i32)>,
}

/// Only the newest frame matters when the main thread falls behind.
static NEXT_FRAME: Mutex<Option<(NotchFrame, f32)>> = Mutex::new(None);
static HOTKEY: Mutex<Option<(AppHandle<CompanionState>, Option<ShortcutId>)>> = Mutex::new(None);

thread_local! {
    static UI: RefCell<Option<(Retained<NSPanel>, Option<Tray>)>> = const { RefCell::new(None) };
}

fn send(input: Input) {
    if let Some(tx) = INPUT.get() {
        let _ = tx.send(input);
    }
}

pub fn wake() {
    send(Input::Wake);
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    struct NotchView;

    impl NotchView {
        // The app is usually in the background, so the first click has to count.
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            let (x, y) = self.top_left(event);
            send(Input::Hover(x, y));
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            send(Input::Leave);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let (x, y) = self.top_left(event);
            let size = self.bounds().size;
            let grab = (
                (x / size.width.max(1.0)).clamp(0.0, 1.0) as f32,
                (y / size.height.max(1.0)).clamp(0.0, 1.0) as f32,
            );
            let global = self.pointer_state().map(|(pt, _)| pt);
            send(Input::Down(x, y, global, grab));
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            send(Input::Drag(self.inside(event), self.pointer_state()));
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            let (x, y) = self.top_left(event);
            send(Input::Up(x, y, self.inside(event), self.pointer_state()));
        }

        #[unsafe(method(rightMouseUp:))]
        fn right_mouse_up(&self, _event: &NSEvent) {
            send(Input::ToggleMode);
        }
    }
);

impl NotchView {
    fn inside(&self, event: &NSEvent) -> bool {
        let at = self.convertPoint_fromView(event.locationInWindow(), None);
        contains_pointer(self.bounds(), at)
    }

    fn top_left(&self, event: &NSEvent) -> (f64, f64) {
        let at = self.convertPoint_fromView(event.locationInWindow(), None);
        (at.x, self.bounds().size.height - at.y)
    }

    fn pointer_state(&self) -> Option<((i32, i32), (i32, i32, i32, i32))> {
        let mtm = MainThreadMarker::new()?;
        let screens = NSScreen::screens(mtm);
        let primary = screens.firstObject()?;
        let primary_h = primary.frame().size.height;
        let pt = NSEvent::mouseLocation();
        let screen = screens
            .into_iter()
            .find(|screen| contains_pointer(screen.frame(), pt))
            .unwrap_or(primary);
        Some((
            appkit_point_to_top_down(pt, primary_h),
            appkit_rect_to_top_down(screen.visibleFrame(), primary_h),
        ))
    }
}

/// Converts a global AppKit point (bottom-left origin, Y up) to top-down desktop points (Y down).
fn appkit_point_to_top_down(point: NSPoint, primary_height: f64) -> (i32, i32) {
    (point.x.round() as i32, (primary_height - point.y).round() as i32)
}

/// Converts a global AppKit rect to `(left, top, right, bottom)` in top-down desktop points.
fn appkit_rect_to_top_down(rect: NSRect, primary_height: f64) -> (i32, i32, i32, i32) {
    let left = rect.origin.x.round() as i32;
    let right = (rect.origin.x + rect.size.width).round() as i32;
    let top = (primary_height - (rect.origin.y + rect.size.height)).round() as i32;
    let bottom = (primary_height - rect.origin.y).round() as i32;
    (left, top, right, bottom)
}

/// Converts a top-down `(x, y)` origin and AppKit `size` back to an AppKit `NSRect`.
fn top_down_origin_to_appkit(x: i32, y: i32, size: NSSize, primary_height: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(x as f64, primary_height - (y as f64 + size.height)),
        size,
    )
}

fn contains_top_down(rect: (i32, i32, i32, i32), point: (i32, i32)) -> bool {
    point.0 >= rect.0 && point.0 < rect.2 && point.1 >= rect.1 && point.1 < rect.3
}

// AppKit uses global points with the Y axis pointing up. Include the top and
// left edges so a pointer on a shared edge belongs to exactly one display.
fn contains_pointer(bounds: NSRect, point: NSPoint) -> bool {
    point.x >= bounds.origin.x && point.x < bounds.origin.x + bounds.size.width
        && point.y > bounds.origin.y && point.y <= bounds.origin.y + bounds.size.height
}

fn pointer_screen(mtm: MainThreadMarker) -> Option<Retained<NSScreen>> {
    let screens = NSScreen::screens(mtm);
    let primary = screens.firstObject()?;
    let mut bounds = FOLLOW_BOUNDS.lock();
    if screens.count() < 2 {
        *bounds = None;
        return Some(primary);
    }
    // Don't chase the temporary cursor moves used by desktop automation.
    let synthetic = buadive_cursor::input::is_synthetic_pointer_active();
    let point = NSEvent::mouseLocation();
    let screen = screens.into_iter().find(|screen| {
        if synthetic && bounds.is_some() {
            Some(screen.frame()) == *bounds
        } else {
            contains_pointer(screen.frame(), point)
        }
    }).unwrap_or(primary);
    *bounds = Some(screen.frame());
    Some(screen)
}

fn create(mtm: MainThreadMarker, open_companion: Arc<AtomicBool>, quit: Arc<AtomicBool>, lang: UiLanguage) {
    if let Some(screen) = pointer_screen(mtm) {
        BACKING_SCALE.store((screen.backingScaleFactor() as f32).to_bits(), Ordering::Relaxed);
    }
    let panel = new_panel(mtm, "BUADive Dynamic Notch");
    let view: Retained<NotchView> = unsafe { msg_send![NotchView::alloc(mtm), init] };
    let area = unsafe {
        NSTrackingArea::initWithRect_options_owner_userInfo(
            NSTrackingArea::alloc(),
            NSRect::ZERO,
            NSTrackingAreaOptions::MouseMoved
                | NSTrackingAreaOptions::MouseEnteredAndExited
                | NSTrackingAreaOptions::ActiveAlways
                | NSTrackingAreaOptions::InVisibleRect,
            Some(&view),
            None,
        )
    };
    view.addTrackingArea(&area);
    view.setWantsLayer(true);
    panel.setContentView(Some(&view));
    panel.setIgnoresMouseEvents(false);

    let logo = include_bytes!(concat!(env!("OUT_DIR"), "/logo.rgba")).to_vec();
    let spec = TraySpec::new("buadive", "BUA Dive", TrayIcon::rgba(256, 256, logo))
        .tooltip(tr(lang, "BUA Dive · Click to toggle the mic · Right-click to open or quit"))
        .menu(vec![
            TrayItem::action(TrayCommand::Open.id().to_string(), tr(lang, "Open BUA Dive")),
            TrayItem::action(TRAY_PLACE_TEXT_ID.to_string(), tr(lang, "Place desktop text")),
            TrayItem::action(TRAY_CLEAR_TEXT_ID.to_string(), tr(lang, "Clear desktop text")),
            TrayItem::action(TRAY_LOCK_ID.to_string(), tr(lang, "Lock notch position")),
            TrayItem::action(TRAY_RESET_ID.to_string(), tr(lang, "Reset notch position")),
            TrayItem::action(TrayCommand::Quit.id().to_string(), tr(lang, "Quit BUA Dive")),
        ]);
    let tray = Tray::new(spec, move |event| match event {
        TrayEvent::Activate { .. } => send(Input::Toggle),
        TrayEvent::Menu(id) => match id.parse::<usize>().ok() {
            Some(TRAY_PLACE_TEXT_ID) => send(Input::PlaceDesktopText),
            Some(TRAY_CLEAR_TEXT_ID) => send(Input::ClearDesktopText),
            Some(TRAY_LOCK_ID) => send(Input::ToggleLock),
            Some(TRAY_RESET_ID) => send(Input::ResetPosition),
            Some(cmd_id) => {
                if let Some(command) = TrayCommand::from_id(cmd_id) {
                    command.signal(&open_companion, &quit);
                }
            }
            None => {}
        },
        _ => {}
    });
    if let Err(e) = &tray {
        tracing::warn!("Menu bar icon unavailable: {e}");
    }
    TRAY_READY.store(tray.is_ok(), Ordering::Release);
    UI.set(Some((panel, tray.ok())));
}

pub(super) fn run_notch_window(shared: Arc<NotchShared>) -> Result<()> {
    let (tx, rx) = channel();
    INPUT.set(tx).map_err(|_| anyhow!("The notch is already running"))?;
    let (open_companion, quit) = (Arc::clone(&shared.open_companion), Arc::clone(&shared.quit));
    let lang = shared.config.read().ui_language;
    on_main(move |mtm| create(mtm, open_companion, quit, lang));
    wake();

    let mut next_frame = Instant::now();
    let mut next_check = Instant::now();
    loop {
        let animating = state_slot().lock().as_ref().is_some_and(|st| st.timer_running);
        let deadline = if animating {
            next_frame
        } else if FOLLOW_BOUNDS.lock().is_some() {
            next_check.min(Instant::now() + POINTER_CHECK)
        } else {
            next_check
        };
        // Service a due frame even when the pointer event queue never empties.
        let now = Instant::now();
        if animating && now >= next_frame {
            let moving = state_slot().lock().as_mut().is_some_and(|st| {
                st.backing_scale = f32::from_bits(BACKING_SCALE.load(Ordering::Relaxed)).max(1.0);
                st.motion.moving()
            });
            let hz = DISPLAY_HZ.load(Ordering::Relaxed);
            let interval = Duration::from_secs_f64(1. / f64::from(if moving { hz } else { hz.min(60) }));
            next_frame += interval;
            if next_frame <= now { next_frame = now + interval; }
            next_check = now + IDLE_CHECK;
            tick_notch_animation(Window);
            // A slow paint must not starve clicks or wake events.
            for input in rx.try_iter().take(16) {
                handle(input);
            }
            continue;
        }
        match rx.recv_timeout(deadline.saturating_duration_since(now)) {
            Ok(input) => handle(input),
            Err(RecvTimeoutError::Timeout) => {
                if animating { continue; }
                if Instant::now() < next_check {
                    if buadive_cursor::input::is_synthetic_pointer_active()
                        || FOLLOW_BOUNDS.lock().is_none_or(|rect| contains_pointer(rect, NSEvent::mouseLocation()))
                    {
                        continue;
                    }
                }
                if let Some(st) = state_slot().lock().as_mut() {
                    st.backing_scale = f32::from_bits(BACKING_SCALE.load(Ordering::Relaxed)).max(1.0);
                }
                next_check = Instant::now() + IDLE_CHECK;
                render_and_present(Window);
            }
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
}

fn handle(input: Input) {
    match input {
        Input::Toggle => toggle_mic(Window),
        Input::MicShortcut(pressed) => {
            // Remember who opened the mic. Releasing a key must not mute an
            // already active conversation or a mic started from the tray.
            static HELD: AtomicBool = AtomicBool::new(false);
            let mut guard = state_slot().lock();
            let Some(st) = guard.as_mut() else { return };
            if pressed {
                if !st.shared.config.read().hotkeys.hold_to_talk {
                    drop(guard);
                    toggle_mic(Window);
                    return;
                }
                if !st.shared.voice.is_listening() {
                    HELD.store(true, Ordering::Relaxed);
                    st.shared.voice.start_listening();
                    st.shared.hub.send(buadive_core::SteerEvent::prepare_session(""));
                }
            } else if HELD.swap(false, Ordering::Relaxed) && st.shared.voice.is_listening() {
                st.shared.voice.finish_listening();
            }
            start_animation(Window, st);
        }
        Input::Lens => trigger_dive_lens_point(Window),
        Input::ToggleMode => toggle_notch_mode(Window),
        Input::ToggleLock => {
            update_notch_config(Window, |cfg| cfg.notch_locked = !cfg.notch_locked);
        }
        Input::ResetPosition => {
            update_notch_config(Window, |cfg| cfg.notch_anchor = None);
        }
        Input::PlaceDesktopText => {
            let scale = state_slot()
                .lock()
                .as_ref()
                .map_or_else(Default::default, |st| st.shared.config.read().overlay_scale);
            buadive_cursor::desktop_notes::start_place_text(scale);
        }
        Input::ClearDesktopText => {
            buadive_cursor::desktop_notes::clear_all();
        }
        Input::Wake => {
            if let Some(st) = state_slot().lock().as_mut() {
                start_animation(Window, st);
            }
        }
        Input::Down(x, y, global, grab) => {
            let (px, py) = pixels(x, y);
            if let Some(pointer) = global {
                begin_drag(px, py, pointer, grab);
            }
            notch_button(Window, ButtonPhase::Down, px, py);
        }
        Input::Drag(inside, state) => {
            if state.is_some_and(|(pointer, work)| drag_to_pointer(pointer, work)) {
                return;
            }
            if let Some(st) = state_slot().lock().as_mut() {
                drag_preview(Window, st, inside);
            }
        }
        Input::Up(x, y, inside, state) => {
            if let Some((pointer, work)) = state {
                let _ = drag_to_pointer(pointer, work);
            }
            let was_drag = finish_drag();
            let (px, py) = pixels(x, y);
            notch_button(
                Window,
                if !was_drag && inside { ButtonPhase::Up } else { ButtonPhase::Cancel },
                px,
                py,
            );
        }
        Input::Hover(x, y) => {
            let (x, y) = pixels(x, y);
            hover(|st| {
                st.tracking_mouse = true;
                update_hover(st, x, y);
            });
        }
        Input::Leave => hover(|st| {
            st.tracking_mouse = false;
            st.hovered_row = None;
            st.hovered_stop = false;
            st.hovered_hide = false;
        }),
    }
}

/// Mouse events arrive in points. The shared hit test expects painted pixels.
fn pixels(x: f64, y: f64) -> (i32, i32) {
    let scale = state_slot().lock().as_ref().map_or(1.0, |st| st.backing_scale) as f64;
    ((x * scale) as i32, (y * scale) as i32)
}

fn hover(change: impl FnOnce(&mut NotchWindowState)) {
    let changed = state_slot().lock().as_mut().is_some_and(|st| {
        let before = (st.hovered_row, st.hovered_stop, st.hovered_hide);
        change(st);
        before != (st.hovered_row, st.hovered_stop, st.hovered_hide)
    });
    if changed {
        render_and_present(Window);
    }
}

pub(super) fn ensure_timer(_: Window, st: &mut NotchWindowState, run: bool) {
    st.timer_running = run;
}

/// The next frame shows the panel again.
pub(super) fn hide(_: Window) {
    *FOLLOW_BOUNDS.lock() = None;
    on_main(|_| {
        UI.with_borrow(|ui| {
            if let Some((panel, _)) = ui {
                panel.orderOut(None);
            }
        });
    });
}

/// Remembers where a press on the notch body started, in case it turns into a drag.
fn begin_drag(x: i32, y: i32, pointer: (i32, i32), grab: (f32, f32)) {
    let mut guard = state_slot().lock();
    let Some(st) = guard.as_mut() else { return };
    st.drag = None;
    if !draggable(st, x, y) {
        return;
    }
    st.drag = Some(NotchDrag {
        pointer,
        grab,
        anchor: (0, 0),
        moving: false,
    });
}

/// Moves the notch with the pointer during a drag. Returns false when there is no drag yet,
/// so a small wobble during a click still previews the press as usual.
fn drag_to_pointer(pointer: (i32, i32), work: (i32, i32, i32, i32)) -> bool {
    let mut guard = state_slot().lock();
    let Some(st) = guard.as_mut() else { return false };
    let Some(mut drag) = st.drag else { return false };
    if !drag.past_threshold(pointer, 1.0) {
        return false;
    }
    if !drag.moving {
        // From here on the press is a move. Releasing it must not toggle the mic or mode.
        drag.moving = true;
        st.press_origin = None;
        st.motion.pressed = false;
        st.hovered_row = None;
        st.hovered_stop = false;
        st.hovered_hide = false;
        start_animation(Window, st);
    }
    let scale = st.shared.config.read().overlay_scale.size();
    let pts = |n: f32| (n * scale).round() as i32;
    let size = (pts(st.motion.width()), pts(st.motion.height()));
    drag.anchor = drag.place(pointer, work, size, pts(IDLE_H as f32));
    st.drag = Some(drag);
    drop(guard);
    render_and_present(Window);
    true
}

/// Ends a press. Returns true and saves the new position if the notch was dragged.
fn finish_drag() -> bool {
    let mut guard = state_slot().lock();
    let Some(st) = guard.as_mut() else { return false };
    let Some(drag) = st.drag.take().filter(|d| d.moving) else { return false };
    let mut cfg = st.shared.config.write();
    cfg.notch_anchor = Some(drag.anchor);
    if let Err(e) = cfg.save() {
        tracing::warn!("Could not save the notch position: {e:#}");
    }
    true
}

pub(super) fn present_anchored(_: Window, frame: &Pixmap, scale: f32, anchor: (i32, i32), idle_h: i32) {
    enqueue_frame(NotchFrame { pixels: frame.clone(), bottom: false, lift: 1.0, anchor: Some((anchor, idle_h)) }, scale);
}

pub(super) fn present(_: Window, frame: &Pixmap, scale: f32, lift: f32, bottom: bool) {
    enqueue_frame(NotchFrame { pixels: frame.clone(), bottom, lift, anchor: None }, scale);
}

fn enqueue_frame(frame: NotchFrame, scale: f32) {
    let scale = scale.max(1.0);
    if NEXT_FRAME.lock().replace((frame, scale)).is_some() {
        return; // The main thread has yet to draw the frame this one replaces.
    }
    on_main(|mtm| {
        let Some((frame, scale)) = NEXT_FRAME.lock().take() else { return };
        let NotchFrame { pixels: frame, bottom, lift, anchor } = frame;
        let Some(image) = image_from_pixmap(&frame) else { return };
        let size = NSSize::new(frame.width() as f64 / scale as f64, frame.height() as f64 / scale as f64);
        let screens = NSScreen::screens(mtm);
        let Some(primary) = screens.firstObject() else { return };
        let primary_h = primary.frame().size.height;
        let (screen, rect) = if let Some((anchor, idle_h)) = anchor {
            *FOLLOW_BOUNDS.lock() = None;
            let screen = screens
                .into_iter()
                .find(|s| contains_top_down(appkit_rect_to_top_down(s.frame(), primary_h), anchor))
                .unwrap_or(primary);
            let work = appkit_rect_to_top_down(screen.visibleFrame(), primary_h);
            let size_pts = (size.width.round() as i32, size.height.round() as i32);
            let (x, y) = anchored_origin(work, anchor, size_pts, idle_h);
            (screen, top_down_origin_to_appkit(x, y, size, primary_h))
        } else {
            let Some(screen) = pointer_screen(mtm) else { return };
            let bounds = screen.frame();
            let camera = screen.safeAreaInsets().top;
            let inset = notch_inset(bounds, screen.visibleFrame(), camera, lift);
            let mut rect = below_camera(bounds, inset, size);
            if bottom {
                // AppKit coordinates grow upward. Keep clear of the Dock.
                let visible = screen.visibleFrame();
                rect.origin.y = visible.origin.y + f64::from(FLOATING_GAP).min((visible.size.height - size.height).max(0.));
            }
            (screen, rect)
        };
        DISPLAY_HZ.store(screen.maximumFramesPerSecond().clamp(30, 120) as u32, Ordering::Relaxed);
        REDUCE_MOTION.store(
            objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion(),
            Ordering::Relaxed,
        );
        let backing = (screen.backingScaleFactor() as f32).max(1.0);
        if BACKING_SCALE.swap(backing.to_bits(), Ordering::Relaxed) != backing.to_bits() {
            wake();
        }
        UI.with_borrow(|ui| {
            if let Some((panel, _)) = ui {
                show_image(panel, rect, &image, 1.0);
                if !panel.isVisible() {
                    panel.orderFrontRegardless();
                }
            }
        });
    });
}

fn notch_inset(screen: NSRect, visible: NSRect, camera: f64, lift: f32) -> f64 {
    camera + (floating_inset(screen, visible, camera) - camera) * f64::from(lift)
}

fn floating_inset(screen: NSRect, visible: NSRect, camera: f64) -> f64 {
    let top = |rect: NSRect| rect.origin.y + rect.size.height;
    camera.max(top(screen) - top(visible)) + f64::from(FLOATING_GAP)
}

/// Keep the top edge fixed as the panel expands.
fn below_camera(screen: NSRect, inset: f64, size: NSSize) -> NSRect {
    let x = screen.origin.x + (screen.size.width - size.width) / 2.0;
    let y = screen.origin.y + screen.size.height - inset - size.height;
    NSRect::new(NSPoint::new(x, y), size)
}

fn parse_hotkey(spec: &str) -> Result<Shortcut> {
    anyhow::ensure!(spec.contains('+'), "Include Cmd, Ctrl, Option or Shift");
    spec.parse().map_err(|_| anyhow!("Use Cmd, Ctrl, Shift or Option with Space, a letter, number or function key"))
}

/// Global shortcuts need Rune's running event loop, so the companion hands over its handle.
pub fn attach(handle: AppHandle<CompanionState>) {
    let hotkeys = state_slot().lock().as_ref().map(|st| st.shared.config.read().hotkeys.clone());
    let hotkeys = hotkeys.unwrap_or_default();
    let (chord, lens) = (hotkeys.toggle_notch, hotkeys.dive_lens);
    if !parse_hotkey(&lens).is_ok_and(|key| handle.register_shortcut(key, |_, _| send(Input::Lens)).is_ok()) {
        tracing::debug!("Dive Lens shortcut {lens} unavailable.");
    }
    *HOTKEY.lock() = Some((handle, None));
    if let Err(e) = rebind("", &chord) {
        tracing::warn!("Shortcut {chord} unavailable ({e}). Click the notch or change it in Controls.");
    }
}

pub fn matches_mic_shortcut(spec: &str, code: u32, modifiers: u32) -> bool {
    use rune_shell::shortcuts::macos::{carbon_mods, keycode};
    parse_hotkey(spec).is_ok_and(|shortcut| {
        keycode(shortcut.key_name()) == Some(code) && carbon_mods(&shortcut) == modifiers
    })
}

pub fn registered() -> bool {
    HOTKEY.lock().as_ref().is_some_and(|(_, id)| id.is_some())
}

pub fn rebind(previous: &str, requested: &str) -> Result<()> {
    let chord = parse_hotkey(requested)?;
    let mut slot = HOTKEY.lock();
    let (handle, id) = slot.as_mut().ok_or_else(|| anyhow!("The notch is still starting"))?;
    if id.is_some() && parse_hotkey(previous).ok().as_ref() == Some(&chord) {
        return Ok(());
    }
    let new = handle
        .register_hold_shortcut(chord.clone(), |_, event, _| {
            send(Input::MicShortcut(event.phase == rune::ShortcutPhase::Pressed))
        })
        .map_err(|error| match handle.shortcut_owner(&chord) {
            Some(owner) => anyhow!("Shortcut already used by {owner}. Try a different combination."),
            None => anyhow!("Could not register {requested}: {error}"),
        })?;
    if let Some(old) = id.replace(new) {
        let _ = handle.unregister_shortcut(old);
    }
    Ok(())
}

/// Rune drops its registrations when its loop ends. This removes the menu bar icon.
pub fn release_shortcut() {
    TRAY_READY.store(false, Ordering::Release);
    HOTKEY.lock().take();
    UI.take();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_only_the_configured_microphone_chord() {
        const CMD: u32 = 1 << 8;
        const SHIFT: u32 = 1 << 9;
        const OPTION: u32 = 1 << 11;
        assert!(matches_mic_shortcut("Alt+Shift+Space", 49, OPTION | SHIFT));
        assert!(!matches_mic_shortcut("Alt+Shift+Space", 49, OPTION));
        assert!(!matches_mic_shortcut("Alt+Shift+Space", 40, OPTION | SHIFT));
        assert!(matches_mic_shortcut("Cmd+K", 40, CMD));
        assert!(!matches_mic_shortcut("Cmd+K", 49, OPTION | SHIFT));
    }

    #[test]
    fn validates_shortcuts() {
        for valid in ["Alt+Shift+Space", "Cmd+Shift+K", " Ctrl + alt + k ", "Shift+F9"] {
            assert!(parse_hotkey(valid).is_ok(), "{valid}");
        }
        for invalid in ["", "Alt", "A", "Alt+Shift+X+Y", "Ctrl+Ctrl+K", "Alt+Unknown"] {
            assert!(parse_hotkey(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn floating_clears_menu_and_camera_even_with_a_dock() {
        let screen = NSRect::new(NSPoint::new(0., 100.), NSSize::new(1512., 982.));
        let visible = NSRect::new(NSPoint::new(0., 160.), NSSize::new(1512., 885.));
        assert_eq!(notch_inset(screen, visible, 32., 0.), 32.);
        assert_eq!(notch_inset(screen, visible, 32., 0.5), 39.5);
        assert_eq!(notch_inset(screen, visible, 32., 1.), 47.);
        assert_eq!(floating_inset(screen, visible, 0.), 47.);
        assert_eq!(floating_inset(screen, screen, 32.), 42.);
        assert_eq!(floating_inset(screen, screen, 0.), 10.);
    }

    #[test]
    fn floating_press_keeps_the_pointer_inside_until_release() {
        let screen = NSRect::new(NSPoint::ZERO, NSSize::new(1512., 982.));
        let visible = NSRect::new(NSPoint::ZERO, NSSize::new(1512., 945.));
        let pointer = NSPoint::new(756., 933.);
        for compact in [true, false] {
            let mut motion = NotchMotion::new(true);
            for (pressed, expanded) in [(false, false), (true, false), (false, true), (false, false)] {
                motion.pressed = pressed;
                for _ in 0..40 {
                    let settled = motion.advance(expanded, compact, 0., 1. / 60., false);
                    let frame = paint_shell(motion, 1.).unwrap();
                    let size = NSSize::new(frame.width().into(), frame.height().into());
                    let inset = notch_inset(screen, visible, 32., motion.lift.value);
                    let rect = below_camera(screen, inset, size);
                    assert_eq!(rect.origin.y + size.height, 935.);
                    assert!(contains_pointer(rect, pointer));
                    assert_eq!(frame.pixel(0, 0).unwrap().alpha(), 0);
                    if settled { break; }
                }
                assert!(!motion.moving());
            }
            assert_eq!(motion.width(), IDLE_W as f32);
        }
    }

    #[test]
    fn hangs_from_the_camera_housing() {
        let screen = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1512.0, 982.0));
        let at = |camera| below_camera(screen, camera, NSSize::new(166.0, 26.0)).origin;
        assert_eq!((at(0.0).x, at(0.0).y), (673.0, 956.0));
        assert_eq!(at(32.0).y, 924.0);
    }

    #[test]
    fn follows_side_by_side_and_stacked_displays() {
        let rect = |x, y| NSRect::new(NSPoint::new(x, y), NSSize::new(1440., 900.));
        let displays = [rect(0., 0.), rect(-1440., 0.), rect(0., 900.), rect(0., -900.)];
        for (x, y, expected) in [
            (-1., 500., 1), (0., 500., 0), (900., 900., 0), (900., 901., 2),
            (400., 0., 3), (400., 1., 0), (-1440., 900., 1),
        ] {
            let matches: Vec<_> = displays.iter().enumerate()
                .filter(|(_, rect)| contains_pointer(**rect, NSPoint::new(x, y)))
                .map(|(index, _)| index).collect();
            assert_eq!(matches, [expected]);
        }
        let size = NSSize::new(166., 26.);
        assert_eq!(below_camera(displays[1], 0., size).origin, NSPoint::new(-803., 874.));
        assert_eq!(below_camera(displays[2], 42., size).origin, NSPoint::new(637., 1732.));
    }

    #[test]
    fn appkit_top_down_conversion_preserves_dragged_position_across_displays() {
        let primary_h = 982.0;
        let primary_visible = NSRect::new(NSPoint::new(0., 70.), NSSize::new(1512., 875.));
        let work = appkit_rect_to_top_down(primary_visible, primary_h);
        assert_eq!(work, (0, 37, 1512, 912));

        let size = NSSize::new(166., 26.);
        let back = top_down_origin_to_appkit(300, 120, size, primary_h);
        assert_eq!(back.origin, NSPoint::new(300., 836.));
        assert_eq!(appkit_rect_to_top_down(back, primary_h), (300, 120, 466, 146));

        // Secondary display stacked above primary (AppKit y >= primary_h -> negative top-down y).
        let upper = NSRect::new(NSPoint::new(0., 982.), NSSize::new(1440., 900.));
        let upper_td = appkit_rect_to_top_down(upper, primary_h);
        assert_eq!(upper_td, (0, -900, 1440, 0));
        assert!(contains_top_down(upper_td, (500, -400)));
        assert!(!contains_top_down(upper_td, (500, 100)));
        let placed = top_down_origin_to_appkit(500, -860, size, primary_h);
        assert_eq!(placed.origin, NSPoint::new(500., 1816.));
    }
}
