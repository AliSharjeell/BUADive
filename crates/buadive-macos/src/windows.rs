//! Window discovery and management. A window handle is its Core Graphics window number.
use crate::ax::Element;
use crate::cf::{CFTypeRef, Cf};
use crate::{CGPoint, CGRect, require_accessibility};
use anyhow::{Result, anyhow};
use std::collections::HashMap;
use std::time::{Duration, Instant};

const ON_SCREEN: u32 = 1;
const INCLUDING_WINDOW: u32 = 8;
const NO_DESKTOP: u32 = 16;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGWindowListCopyWindowInfo(options: u32, relative_to: u32) -> CFTypeRef;
    fn CGMainDisplayID() -> u32;
    fn CGDisplayBounds(display: u32) -> CGRect;
    fn CGDisplayCopyDisplayMode(display: u32) -> CFTypeRef;
    fn CGDisplayModeGetWidth(mode: CFTypeRef) -> usize;
    fn CGDisplayModeGetPixelWidth(mode: CFTypeRef) -> usize;
    fn CGGetDisplaysWithPoint(p: CGPoint, max: u32, out: *mut u32, count: *mut u32) -> i32;
}

#[derive(Debug, Clone, Default)]
pub struct Window {
    /// 0 when the frontmost app has no window.
    pub id: u32,
    pub pid: i32,
    pub app: String,
    pub title: String,
    pub frame: CGRect,
    pub layer: i64,
    pub minimized: bool,
    pub foreground: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Manage {
    Focus,
    Minimize,
    Maximize,
    Restore,
    Close,
}

fn parse(info: &Cf) -> Option<Window> {
    let bounds = info.get("kCGWindowBounds")?;
    let side = |k: &str| bounds.get(k).and_then(|v| v.to_f64()).unwrap_or(0.0);
    if info.get("kCGWindowAlpha").and_then(|v| v.to_f64()) == Some(0.0) {
        return None;
    }
    let mut frame = CGRect::default();
    frame.origin = CGPoint { x: side("X"), y: side("Y") };
    frame.size.width = side("Width");
    frame.size.height = side("Height");
    Some(Window {
        id: info.get("kCGWindowNumber")?.to_i64()? as u32,
        pid: info.get("kCGWindowOwnerPID")?.to_i64()? as i32,
        app: info.get("kCGWindowOwnerName").and_then(|v| v.to_text()).unwrap_or_default(),
        layer: info.get("kCGWindowLayer").and_then(|v| v.to_i64()).unwrap_or(0),
        frame,
        ..Default::default()
    })
}

fn query(options: u32, id: u32) -> Vec<Window> {
    let list = unsafe { Cf::owned(CGWindowListCopyWindowInfo(options, id)) };
    list.map(|l| l.items().iter().filter_map(parse).collect()).unwrap_or_default()
}

/// Visible windows on every layer, front to back, excluding this process.
fn on_screen() -> Vec<Window> {
    let me = std::process::id() as i32;
    query(ON_SCREEN | NO_DESKTOP, 0).into_iter().filter(|w| w.pid != me).collect()
}

/// Everything that could receive a click: other apps, and our own window but not our overlays,
/// which let synthetic input through.
fn click_targets() -> Vec<Window> {
    let me = std::process::id() as i32;
    query(ON_SCREEN | NO_DESKTOP, 0).into_iter().filter(|w| w.pid != me || w.layer == 0).collect()
}

fn is_app_window(w: &Window) -> bool {
    w.layer == 0 && w.frame.size.width >= 60.0 && w.frame.size.height >= 60.0
}

/// Ordinary app windows, front to back, followed by minimized windows of the same apps.
pub fn list() -> Vec<Window> {
    let foreground = foreground_id();
    let mut windows: Vec<Window> = on_screen().into_iter().filter(is_app_window).collect();
    let mut titles: HashMap<u32, String> = HashMap::new();
    let mut minimized = Vec::new();
    let mut pids: Vec<(i32, String)> = Vec::new();
    for w in &windows {
        if !pids.iter().any(|(pid, _)| *pid == w.pid) {
            pids.push((w.pid, w.app.clone()));
        }
    }
    for (pid, app) in pids {
        let element = Element::application(pid);
        element.set_timeout(0.25);
        let reported = element.elements("AXWindows");
        // Full-screen browsers keep toolbar strips on screen that are not real windows.
        if !reported.is_empty() {
            let known: Vec<u32> = reported.iter().filter_map(Element::window_id).collect();
            windows.retain(|w| w.pid != pid || known.contains(&w.id));
        }
        for ax in reported {
            let Some(id) = ax.window_id() else { continue };
            let title = ax.text("AXTitle").unwrap_or_default();
            if ax.flag("AXMinimized") == Some(true) {
                minimized.push(Window {
                    id, pid, app: app.clone(), title, minimized: true,
                    frame: ax.frame().unwrap_or_default(), ..Default::default()
                });
            } else {
                titles.insert(id, title);
            }
        }
    }
    for w in &mut windows {
        w.title = titles.remove(&w.id).unwrap_or_default();
        w.foreground = Some(w.id) == foreground;
    }
    windows.extend(minimized);
    for w in &mut windows {
        if w.title.trim().is_empty() {
            w.title = w.app.clone();
        }
    }
    windows
}

fn front_pid() -> Option<i32> {
    // The system-wide element occasionally cannot answer; the frontmost app window can.
    Element::focused_pid().or_else(|| on_screen().into_iter().find(is_app_window).map(|w| w.pid))
}

fn front_ax_window(pid: i32) -> Option<Element> {
    let app = Element::application(pid);
    app.element("AXFocusedWindow").or_else(|| app.element("AXMainWindow"))
}

fn foreground_id() -> Option<u32> {
    let pid = front_pid().filter(|pid| *pid != std::process::id() as i32)?;
    front_ax_window(pid).and_then(|w| w.window_id())
        .or_else(|| on_screen().into_iter().find(|w| w.pid == pid && is_app_window(w)).map(|w| w.id))
}

pub fn foreground() -> Option<Window> {
    let pid = front_pid()?;
    if pid == std::process::id() as i32 {
        // Never inspect our own UI: it is not a target, and its main thread may be waiting on us.
        return Some(Window { pid, app: "BUA Dive".into(), title: "BUA Dive".into(), foreground: true, ..Default::default() });
    }
    let windows = on_screen();
    let ax = front_ax_window(pid);
    let id = ax.as_ref().and_then(Element::window_id);
    let found = windows.iter().find(|w| Some(w.id) == id)
        .or_else(|| windows.iter().find(|w| w.pid == pid && is_app_window(w)));
    let mut window = found.cloned().unwrap_or_else(|| Window { pid, app: app_name(pid), ..Default::default() });
    window.title = ax.and_then(|w| w.text("AXTitle")).filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| window.app.clone());
    window.foreground = true;
    Some(window)
}

fn app_name(pid: i32) -> String {
    Element::application(pid).text("AXTitle").unwrap_or_default()
}

/// Looks up any window by number, including minimized ones.
pub fn find(id: u32) -> Option<Window> {
    if id == 0 {
        return None;
    }
    let mut window = query(INCLUDING_WINDOW, id).into_iter().find(|w| w.id == id)?;
    if let Some(ax) = ax_window(&window) {
        window.title = ax.text("AXTitle").unwrap_or_default();
        window.minimized = ax.flag("AXMinimized").unwrap_or(false);
    }
    if window.title.trim().is_empty() {
        window.title = window.app.clone();
    }
    Some(window)
}

pub fn ax_window(window: &Window) -> Option<Element> {
    let app = Element::application(window.pid);
    app.elements("AXWindows").into_iter()
        .chain(app.element("AXFocusedWindow"))
        .find(|w| w.window_id() == Some(window.id))
}

/// Errors when `point` is covered by another app. Popups of the expected app are accepted.
pub fn check_target(expected: u32, point: CGPoint) -> Result<()> {
    // Dock, menu bar and notification layers own full-screen transparent windows, so only
    // consider ordinary and floating windows of other apps.
    const FIRST_SYSTEM_LAYER: i64 = 20;
    if expected == 0 {
        return Ok(());
    }
    let owner = query(INCLUDING_WINDOW, expected).into_iter().find(|w| w.id == expected)
        .ok_or_else(|| anyhow!("Target window is gone. Refresh the UI."))?.pid;
    // A window that was just raised can lag behind in the window list.
    let deadline = Instant::now() + Duration::from_millis(300);
    loop {
        let hit = click_targets().into_iter()
            .filter(|w| w.pid == owner || (0..FIRST_SYSTEM_LAYER).contains(&w.layer))
            .find(|w| contains(&w.frame, point));
        match hit {
            Some(w) if w.pid == owner => return Ok(()),
            // Menu bar items sit outside every window of the app.
            None if point.y < display_bounds(point).origin.y + 40.0 => return Ok(()),
            _ if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(30)),
            Some(w) => return Err(anyhow!("Point is covered by {}. Refresh the UI.", w.app)),
            None => return Err(anyhow!("Point is outside the observed window. Refresh the UI.")),
        }
    }
}

fn contains(r: &CGRect, p: CGPoint) -> bool {
    p.x >= r.origin.x && p.y >= r.origin.y && p.x < r.origin.x + r.size.width && p.y < r.origin.y + r.size.height
}

fn display_at(point: CGPoint) -> u32 {
    let (mut id, mut count) = (0, 0);
    unsafe {
        if CGGetDisplaysWithPoint(point, 1, &mut id, &mut count) != 0 || count == 0 {
            id = CGMainDisplayID();
        }
    }
    id
}

/// Bounds of the display containing `point`, or the main display.
pub fn display_bounds(point: CGPoint) -> CGRect {
    unsafe { CGDisplayBounds(display_at(point)) }
}

/// Bounds of the display with the menu bar.
pub fn main_display_bounds() -> CGRect {
    unsafe { CGDisplayBounds(CGMainDisplayID()) }
}

/// Pixels per point on the display containing `point`.
pub fn display_scale(point: CGPoint) -> f64 {
    unsafe {
        let Some(mode) = Cf::owned(CGDisplayCopyDisplayMode(display_at(point))) else { return 1.0 };
        let (px, pt) = (CGDisplayModeGetPixelWidth(mode.as_ptr()), CGDisplayModeGetWidth(mode.as_ptr()));
        if pt == 0 { 1.0 } else { (px as f64 / pt as f64).clamp(1.0, 3.0) }
    }
}

pub fn manage(id: u32, action: Manage) -> Result<()> {
    require_accessibility()?;
    if action == Manage::Focus && foreground_id() == Some(id) {
        return Ok(());
    }
    let window = find(id).ok_or_else(|| anyhow!("invalid window handle"))?;
    let ax = ax_window(&window).ok_or_else(|| anyhow!("{} did not expose this window", window.app))?;
    let ok = match action {
        Manage::Minimize => {
            let ok = ax.set("AXMinimized", &Cf::boolean(true)) == 0;
            // The window stays listed until its animation ends, which reads as a failure.
            let deadline = Instant::now() + Duration::from_millis(900);
            while ok && Instant::now() < deadline && on_screen().iter().any(|w| w.id == id) {
                std::thread::sleep(Duration::from_millis(30));
            }
            ok
        }
        Manage::Close => ax.element("AXCloseButton").is_some_and(|b| b.perform("AXPress") == 0),
        Manage::Focus | Manage::Restore => bring_to_front(&window, &ax),
        Manage::Maximize => {
            let mut frame = display_bounds(window.frame.origin);
            const MENU_BAR: f64 = 34.0;
            frame.origin.y += MENU_BAR;
            frame.size.height -= MENU_BAR;
            bring_to_front(&window, &ax) && ax.set_frame(frame)
        }
    };
    if ok { Ok(()) } else { Err(anyhow!("{} refused the window action {action:?}", window.app)) }
}

fn bring_to_front(window: &Window, ax: &Element) -> bool {
    if window.minimized {
        ax.set("AXMinimized", &Cf::boolean(false));
    }
    ax.set("AXMain", &Cf::boolean(true));
    ax.perform("AXRaise");
    Element::application(window.pid).set("AXFrontmost", &Cf::boolean(true));
    // Activation is asynchronous. Never let input continue into the previous app.
    let deadline = Instant::now() + Duration::from_millis(900);
    while Instant::now() < deadline {
        if front_pid() == Some(window.pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    false
}
