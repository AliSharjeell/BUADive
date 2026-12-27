//! AppKit host for the notch: a panel at the top of the main display, the menu bar item and the
//! global shortcut. The panel wraps around the camera housing on Macs that have one.
use super::*;
use buadive_macos::panel::{Image, Panel, Pointer, rect};
use buadive_macos::{CGSize, app, input, windows};
use parking_lot::Mutex;
use std::sync::mpsc;

/// Space beside the camera housing for the logo and the level meter while idle.
const WING_W: f32 = 54.0;

#[derive(Clone, Copy)]
pub(super) struct Host;

enum Event {
    Pointer(Pointer),
    ToggleMic,
    Wake,
}

static EVENTS: OnceLock<mpsc::Sender<Event>> = OnceLock::new();
static PANEL: OnceLock<Panel> = OnceLock::new();
static ANIMATING: AtomicBool = AtomicBool::new(false);
static LAYOUT: Mutex<Layout> = Mutex::new(Layout { housing: None, inset_px: 0.0, left_px: 0.0 });

#[derive(Clone, Copy)]
struct Layout {
    housing: Option<CGSize>,
    /// Where the shared drawing starts inside the panel, in pixels.
    inset_px: f32,
    left_px: f32,
}

fn send(event: Event) {
    if let Some(tx) = EVENTS.get() {
        let _ = tx.send(event);
    }
}

pub fn wake() {
    send(Event::Wake);
}

pub fn registered() -> bool {
    app::hot_key_active()
}

pub fn rebind(previous: &str, requested: &str) -> Result<()> {
    if registered() && app::parse_hot_key(previous).ok() == Some(app::parse_hot_key(requested)?) {
        return Ok(());
    }
    app::set_hot_key(requested)
}

pub fn release_shortcut() {
    app::release_hot_key();
    app::remove_status_item();
}

pub(super) fn set_timer(_host: Host, on: bool) {
    ANIMATING.store(on, Ordering::Release);
}

pub(super) fn escape_down() -> bool {
    input::escape_down()
}

fn open_companion() {
    if let Some(st) = state_slot().lock().as_ref() {
        st.shared.open_companion.store(true, Ordering::SeqCst);
    }
}

pub(super) fn run_notch_window(shared: Arc<NotchShared>) -> Result<()> {
    let (tx, rx) = mpsc::channel();
    let _ = EVENTS.set(tx);
    let _ = PANEL.set(Panel::interactive(|p| send(Event::Pointer(p))));
    let logo = bua_logo_pixmap();
    let icon = Image { rgba: logo.data().to_vec(), width: 256, height: 256 };
    app::add_status_item(icon, "BUA Dive · Click to toggle the mic · Right-click for the app", |secondary| {
        if secondary { open_companion() } else { send(Event::ToggleMic) }
    });
    app::on_hot_key(|| send(Event::ToggleMic));
    let shortcut = shared.config.read().hotkeys.toggle_notch.clone();
    if let Err(e) = app::set_hot_key(&shortcut) {
        tracing::warn!("Shortcut {shortcut} unavailable: {e}. Click the notch or change it in Controls.");
    }

    refresh_layout();
    wake();
    render_and_present(Host);
    let mut checked = Instant::now();
    loop {
        let wait = if ANIMATING.load(Ordering::Acquire) { 16 } else { 1500 };
        match rx.recv_timeout(Duration::from_millis(wait)) {
            Ok(Event::Pointer(p)) => pointer(p),
            Ok(Event::ToggleMic) => activate(),
            Ok(Event::Wake) => {
                if let Some(st) = state_slot().lock().as_mut() {
                    st.last_tick = Instant::now();
                    ensure_timer(Host, st, true);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if ANIMATING.load(Ordering::Acquire) {
                    tick_notch_animation(Host);
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
        }
        if checked.elapsed() > Duration::from_millis(1500) {
            checked = Instant::now();
            if refresh_layout() {
                render_and_present(Host);
            }
        }
    }
}

/// Follows display changes. Returns true when the notch must be drawn again.
fn refresh_layout() -> bool {
    let display = windows::main_display_bounds();
    let width = display.size.width as i32;
    let scale = windows::display_scale(display.origin) as f32;
    let mut guard = state_slot().lock();
    let Some(st) = guard.as_mut() else { return false };
    if st.last_screen_w == width && (st.scale - scale).abs() < 0.01 {
        return false;
    }
    (st.last_screen_w, st.scale) = (width, scale);
    // The query waits for the main thread, which may be waiting for this lock.
    drop(guard);
    let housing = app::camera_housing();
    LAYOUT.lock().housing = housing;
    true
}

/// The mic when speech is ready, otherwise the app, where it can be installed.
fn activate() {
    let ready = state_slot().lock().as_ref().is_some_and(|st| st.shared.voice.ui_state().ready);
    if ready { toggle_mic(Host) } else { open_companion() }
}

fn pointer(p: Pointer) {
    let (layout, scale) = (*LAYOUT.lock(), state_slot().lock().as_ref().map_or(1.0, |st| st.scale));
    let client = |at: buadive_macos::CGPoint| {
        ((at.x as f32 * scale - layout.left_px) as i32, (at.y as f32 * scale - layout.inset_px) as i32)
    };
    match p {
        Pointer::Pressed(at) => {
            let (x, y) = client(at);
            let expanded = state_slot().lock().as_ref().is_some_and(|st| st.expanded);
            if expanded { handle_notch_click(Host, x, y) } else { activate() }
        }
        Pointer::Moved(at) => {
            let (x, y) = client(at);
            let changed = state_slot().lock().as_mut().is_some_and(|st| {
                st.tracking_mouse = true;
                let before = (st.hovered_row, st.hovered_stop);
                update_hover(st, x, y);
                before != (st.hovered_row, st.hovered_stop)
            });
            if changed {
                render_and_present(Host);
            }
        }
        Pointer::Left => {
            let changed = state_slot().lock().as_mut().is_some_and(|st| {
                st.tracking_mouse = false;
                let had = st.hovered_row.is_some() || st.hovered_stop;
                (st.hovered_row, st.hovered_stop) = (None, false);
                had
            });
            if changed {
                render_and_present(Host);
            }
        }
    }
}

pub(super) fn present(_host: Host, frame: Pixmap, look: Look<'_>) {
    let Some(panel) = PANEL.get() else { return };
    let housing = LAYOUT.lock().housing;
    let (frame, left_px, inset_px) = match housing.and_then(|h| wrap_housing(&frame, h, look)) {
        Some(wrapped) => wrapped,
        None => (frame, 0.0, 0.0),
    };
    {
        let mut layout = LAYOUT.lock();
        (layout.left_px, layout.inset_px) = (left_px, inset_px);
    }
    let display = windows::main_display_bounds();
    let points = |px: u32| f64::from(px) / f64::from(look.scale);
    let (w, h) = (points(frame.width()), points(frame.height()));
    let x = display.origin.x + (display.size.width - w) / 2.0;
    let image = Image { width: frame.width() as usize, height: frame.height() as usize, rgba: frame.take() };
    panel.present(image, rect(x, display.origin.y, w, h), 1.0);
}

/// Places the shared drawing below the camera housing. While idle only the wings beside it show,
/// so nothing covers the app below the menu bar.
fn wrap_housing(inner: &Pixmap, housing: CGSize, look: Look<'_>) -> Option<(Pixmap, f32, f32)> {
    let (t, scale) = (look.t.clamp(0.0, 1.0), look.scale);
    let inset = (housing.height as f32 * scale).round();
    let idle_w = (housing.width as f32 + 2.0 * WING_W) * scale;
    let w = (idle_w * (1.0 - t) + EXP_W as f32 * scale * t).max(inner.width() as f32).round();
    let h = (inset + inner.height() as f32 * t).round().max(1.0);
    let mut out = Pixmap::new(w as u32, h as u32)?;
    let mut paint = Paint { anti_alias: true, ..Default::default() };
    paint.set_color(Color::BLACK);
    let body = notch_path(w, h, (10.0 + t * 12.0) * scale)?;
    out.fill_path(&body, &paint, FillRule::Winding, Transform::identity(), None);

    let left = ((w - inner.width() as f32) / 2.0).round();
    if t > 0.02 {
        out.draw_pixmap(left as i32, inset as i32, inner.as_ref(),
            &PixmapPaint { opacity: t, ..Default::default() }, Transform::identity(), None);
    }
    let idle = 1.0 - t;
    if idle > 0.02 {
        let logo = 15.0 * scale;
        let place = Transform::from_row(logo / 256.0, 0.0, 0.0, logo / 256.0, 16.0 * scale, (inset - logo) / 2.0);
        out.draw_pixmap(0, 0, bua_logo_pixmap().as_ref(),
            &PixmapPaint { opacity: idle, quality: FilterQuality::Bicubic, ..Default::default() }, place, None);
        paint.set_color(Color::from_rgba8(150, 150, 156, (idle * 245.0) as u8));
        for (i, level) in look.wave.iter().step_by(2).enumerate() {
            let height = (3.0 + level * 12.0) * scale;
            let x = w - (WING_W - 14.0 - i as f32 * 3.6) * scale;
            let bar = rounded_rect(x, (inset - height) / 2.0, 1.6 * scale, height, 0.8 * scale)?;
            out.fill_path(&bar, &paint, FillRule::Winding, Transform::identity(), None);
        }
    }
    Some((out, left, inset))
}

#[test]
fn notch_clears_the_camera_and_hides_its_drop_down_while_idle() {
    let housing = CGSize { width: 185.0, height: 32.0 };
    let wave = [0.2; 16];
    let look = |t| Look { t, scale: 2.0, wave: &wave };
    let idle = wrap_housing(&Pixmap::new(332, 52).unwrap(), housing, look(0.0)).unwrap();
    assert_eq!((idle.0.height(), idle.2), (64, 64.0));
    assert!(idle.0.width() as f32 >= 2.0 * (185.0 + 2.0 * WING_W) - 1.0);
    let mut open = Pixmap::new(EXP_W as u32 * 2, 228).unwrap();
    open.fill(Color::WHITE);
    let (frame, left, inset) = wrap_housing(&open, housing, look(1.0)).unwrap();
    assert_eq!((frame.width(), frame.height(), left, inset), (984, 64 + 228, 0.0, 64.0));
    // Nothing readable may sit behind the camera.
    assert_eq!(frame.pixel(492, 60).unwrap().red(), 0);
    assert_eq!(frame.pixel(492, 70).unwrap().red(), 255);
}
