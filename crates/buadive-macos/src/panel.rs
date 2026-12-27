//! Borderless overlay panels that never take focus.
use crate::app::{event_position, on_main, on_main_wait};
use crate::cf::{CFTypeRef, Cf};
use crate::objc::{Id, class, send, subclass};
use crate::{CGPoint, CGRect, CGSize, windows};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGColorSpaceCreateWithName(name: CFTypeRef) -> CFTypeRef;
    static kCGColorSpaceSRGB: CFTypeRef;
    fn CGDataProviderCreateWithCFData(data: CFTypeRef) -> CFTypeRef;
    fn CGImageCreate(
        w: usize, h: usize, bits: usize, pixel_bits: usize, stride: usize, space: CFTypeRef, info: u32,
        provider: CFTypeRef, decode: *const f64, interpolate: bool, intent: i32,
    ) -> CFTypeRef;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFDataCreate(allocator: CFTypeRef, bytes: *const u8, len: isize) -> CFTypeRef;
}

#[link(name = "QuartzCore", kind = "framework")]
unsafe extern "C" {}
#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {}

/// Premultiplied RGBA pixels.
pub struct Image {
    pub rgba: Vec<u8>,
    pub width: usize,
    pub height: usize,
}

impl Image {
    pub(crate) fn to_cg(&self) -> Option<Cf> {
        const PREMULTIPLIED_LAST: u32 = 1;
        if self.rgba.len() != self.width * self.height * 4 {
            return None;
        }
        unsafe {
            let data = Cf::owned(CFDataCreate(std::ptr::null(), self.rgba.as_ptr(), self.rgba.len() as isize))?;
            let provider = Cf::owned(CGDataProviderCreateWithCFData(data.as_ptr()))?;
            let space = Cf::owned(CGColorSpaceCreateWithName(kCGColorSpaceSRGB))?;
            Cf::owned(CGImageCreate(
                self.width, self.height, 8, 32, self.width * 4, space.as_ptr(), PREMULTIPLIED_LAST,
                provider.as_ptr(), std::ptr::null(), true, 0,
            ))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pointer {
    Moved(CGPoint),
    Pressed(CGPoint),
    Left,
}

type Handler = Arc<dyn Fn(Pointer) + Send + Sync>;

enum Update {
    Show { image: Image, frame: CGRect, opacity: f64 },
    Hide,
    Close,
}

/// One overlay. Updates are coalesced, so a slow main thread only ever draws the newest frame.
pub struct Panel {
    shared: Arc<Shared>,
}

struct Shared {
    pending: Mutex<Option<Update>>,
    window: AtomicUsize,
    number: AtomicUsize,
    visible: AtomicBool,
    handler: Option<Handler>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Every overlay, so captures can leave them out and gestures can pass through them.
static PANELS: Mutex<Vec<Arc<Shared>>> = Mutex::new(Vec::new());
static HANDLER: OnceLock<Handler> = OnceLock::new();

/// Window numbers of the overlays on screen now.
pub(crate) fn visible_numbers() -> Vec<usize> {
    lock(&PANELS).iter()
        .filter(|p| p.visible.load(Ordering::Acquire))
        .map(|p| p.number.load(Ordering::Acquire))
        .collect()
}

/// Lets synthetic clicks reach the app below an interactive overlay.
pub fn set_pass_through(on: bool) {
    let targets: Vec<usize> = lock(&PANELS).iter()
        .filter(|p| p.handler.is_some())
        .map(|p| p.window.load(Ordering::Acquire))
        .filter(|w| *w != 0)
        .collect();
    if !targets.is_empty() {
        on_main_wait(Duration::from_millis(200), move || unsafe {
            for w in targets {
                send!(w as Id, "setIgnoresMouseEvents:" => (), on as i8 => i8);
            }
        });
    }
}

impl Panel {
    /// A click-through overlay.
    pub fn new() -> Self {
        Self::build(None)
    }

    /// An overlay that reports the pointer in points from its top left corner. Only one may exist.
    pub fn interactive(handler: impl Fn(Pointer) + Send + Sync + 'static) -> Self {
        let handler: Handler = Arc::new(handler);
        let _ = HANDLER.set(Arc::clone(&handler));
        Self::build(Some(handler))
    }

    fn build(handler: Option<Handler>) -> Self {
        let shared = Arc::new(Shared {
            pending: Mutex::new(None), window: AtomicUsize::new(0), number: AtomicUsize::new(0),
            visible: AtomicBool::new(false), handler,
        });
        lock(&PANELS).push(Arc::clone(&shared));
        Self { shared }
    }

    /// Shows `image` stretched over `frame`, in global points with a top-left origin.
    pub fn present(&self, image: Image, frame: CGRect, opacity: f64) {
        self.queue(Update::Show { image, frame, opacity });
    }

    pub fn hide(&self) {
        self.queue(Update::Hide);
    }

    pub fn is_visible(&self) -> bool {
        self.shared.visible.load(Ordering::Acquire)
    }

    fn queue(&self, update: Update) {
        if lock(&self.shared.pending).replace(update).is_none() {
            let shared = Arc::clone(&self.shared);
            on_main(move || {
                let update = lock(&shared.pending).take();
                if let Some(update) = update {
                    unsafe { shared.apply(update) };
                }
            });
        }
    }
}

impl Default for Panel {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        lock(&PANELS).retain(|p| !Arc::ptr_eq(p, &self.shared));
        self.queue(Update::Close);
    }
}

impl Shared {
    unsafe fn apply(&self, update: Update) {
        unsafe {
            let mut window = self.window.load(Ordering::Acquire) as Id;
            match update {
                Update::Hide | Update::Close => {
                    self.visible.store(false, Ordering::Release);
                    if window.is_null() {
                        return;
                    }
                    send!(window, "orderOut:" => (), std::ptr::null_mut() => Id);
                    if matches!(update, Update::Close) {
                        self.window.store(0, Ordering::Release);
                        send!(window, "close" => ());
                        send!(window, "release" => ());
                    }
                }
                Update::Show { image, frame, opacity } => {
                    let Some(cg) = image.to_cg() else { return };
                    // AppKit measures from the bottom left of the main display.
                    let main = windows::main_display_bounds();
                    let mut flipped = frame;
                    flipped.origin.y = main.size.height - frame.origin.y - frame.size.height;
                    if window.is_null() {
                        window = create(flipped, self.handler.is_some());
                        self.window.store(window as usize, Ordering::Release);
                        self.number.store(send!(window, "windowNumber" => isize) as usize, Ordering::Release);
                    }
                    let transaction = class("CATransaction");
                    send!(transaction, "begin" => ());
                    send!(transaction, "setDisableActions:" => (), 1 => i8);
                    let layer = send!(send!(window, "contentView" => Id), "layer" => Id);
                    send!(layer, "setContents:" => (), cg.as_ptr() => CFTypeRef);
                    send!(window, "setAlphaValue:" => (), opacity => f64);
                    send!(window, "setFrame:display:" => (), flipped => CGRect, 1 => i8);
                    send!(transaction, "commit" => ());
                    if !self.visible.swap(true, Ordering::AcqRel) {
                        send!(window, "orderFrontRegardless" => ());
                    }
                }
            }
        }
    }
}

unsafe fn create(frame: CGRect, interactive: bool) -> Id {
    const NON_ACTIVATING: usize = 1 << 7;
    const BUFFERED: usize = 2;
    // Above the menu bar and pop-up menus, below the screen saver.
    const LEVEL: isize = 102;
    // Every space, stationary, skipped by window cycling, and beside full-screen apps.
    const BEHAVIOR: usize = 1 | (1 << 4) | (1 << 6) | (1 << 8);
    // Moves, enter and exit, in every app, following the visible rect.
    const TRACKING: usize = 0x01 | 0x02 | 0x80 | 0x200;
    unsafe {
        let window = send!(class("NSPanel"), "alloc" => Id);
        let window = send!(window, "initWithContentRect:styleMask:backing:defer:" => Id,
            frame => CGRect, NON_ACTIVATING => usize, BUFFERED => usize, 0 => i8);
        send!(window, "setReleasedWhenClosed:" => (), 0 => i8);
        send!(window, "setOpaque:" => (), 0 => i8);
        let clear = send!(class("NSColor"), "clearColor" => Id);
        send!(window, "setBackgroundColor:" => (), clear => Id);
        send!(window, "setHasShadow:" => (), 0 => i8);
        send!(window, "setHidesOnDeactivate:" => (), 0 => i8);
        send!(window, "setIgnoresMouseEvents:" => (), !interactive as i8 => i8);
        send!(window, "setLevel:" => (), LEVEL => isize);
        send!(window, "setCollectionBehavior:" => (), BEHAVIOR => usize);
        send!(window, "setTitle:" => (), Cf::string("BUADive Overlay").as_ptr() => CFTypeRef);

        let view_class = subclass("NSView", "BUADiveOverlayView", &[
            ("mouseMoved:", moved as *const c_void, "v@:@"),
            ("mouseDown:", pressed as *const c_void, "v@:@"),
            ("mouseExited:", exited as *const c_void, "v@:@"),
            ("acceptsFirstMouse:", first_mouse as *const c_void, "c@:@"),
        ]);
        let view = send!(send!(view_class, "alloc" => Id), "initWithFrame:" => Id,
            CGRect { origin: CGPoint::default(), size: frame.size } => CGRect);
        // Installing the layer first makes the view host it, so AppKit never redraws over it.
        let layer = send!(class("CALayer"), "layer" => Id);
        send!(view, "setLayer:" => (), layer => Id);
        send!(view, "setWantsLayer:" => (), 1 => i8);
        if interactive {
            let area = send!(send!(class("NSTrackingArea"), "alloc" => Id),
                "initWithRect:options:owner:userInfo:" => Id, CGRect::default() => CGRect,
                TRACKING => usize, view => Id, std::ptr::null_mut() => Id);
            send!(view, "addTrackingArea:" => (), area => Id);
            send!(area, "release" => ());
        }
        send!(window, "setContentView:" => (), view => Id);
        send!(view, "release" => ());
        window
    }
}

unsafe fn local_point(view: Id, event: Id) -> CGPoint {
    unsafe {
        // Interactive overlays are laid out from the top, so measure from there.
        let mut p = event_position(event);
        let layer = send!(view, "layer" => Id);
        // `position` is the layer centre, which avoids a struct return too large for registers.
        p.y = send!(layer, "position" => CGPoint).y * 2.0 - p.y;
        p
    }
}

fn report(pointer: Pointer) {
    if let Some(f) = HANDLER.get() {
        f(pointer);
    }
}

extern "C" fn moved(view: Id, _: Id, event: Id) {
    report(Pointer::Moved(unsafe { local_point(view, event) }));
}

extern "C" fn pressed(view: Id, _: Id, event: Id) {
    report(Pointer::Pressed(unsafe { local_point(view, event) }));
}

extern "C" fn exited(_: Id, _: Id, _: Id) {
    report(Pointer::Left);
}

extern "C" fn first_mouse(_: Id, _: Id, _: Id) -> i8 {
    1
}

/// Convenience for callers that think in whole points.
pub fn rect(x: f64, y: f64, width: f64, height: f64) -> CGRect {
    CGRect { origin: CGPoint { x, y }, size: CGSize { width, height } }
}
