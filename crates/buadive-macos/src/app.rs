//! Main-thread scheduling, the menu bar item and the global shortcut.
use crate::cf::{CFTypeRef, Cf};
use crate::objc::{Id, class, objc_autoreleasePoolPop, objc_autoreleasePoolPush, sel, send, subclass};
use crate::{CGPoint, CGRect, CGSize, input, panel};
use anyhow::{Result, anyhow, bail, ensure};
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::Duration;

unsafe extern "C" {
    static _dispatch_main_q: c_void;
    fn dispatch_async_f(queue: *const c_void, context: *mut c_void, work: extern "C" fn(*mut c_void));
    fn pthread_main_np() -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRunLoopRun();
    fn CFRunLoopStop(run_loop: *const c_void);
    fn CFRunLoopGetMain() -> *const c_void;
}

type Work = Box<dyn FnOnce() + Send>;

/// Runs `work` on the main thread. It waits until an app loop is running.
pub fn on_main(work: impl FnOnce() + Send + 'static) {
    extern "C" fn call(raw: *mut c_void) {
        let work = unsafe { Box::from_raw(raw.cast::<Work>()) };
        unsafe {
            let pool = objc_autoreleasePoolPush();
            work();
            objc_autoreleasePoolPop(pool);
        }
    }
    let boxed: Box<Work> = Box::new(Box::new(work));
    unsafe { dispatch_async_f(&raw const _dispatch_main_q, Box::into_raw(boxed).cast(), call) }
}

/// Runs `work` on the main thread and returns its result, or `None` after `timeout`.
pub fn on_main_wait<T: Send + 'static>(timeout: Duration, work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    if unsafe { pthread_main_np() } == 1 {
        return Some(work());
    }
    let (tx, rx) = mpsc::channel();
    on_main(move || {
        let _ = tx.send(work());
    });
    rx.recv_timeout(timeout).ok()
}

/// Serves overlay windows on the main thread while `work` runs on another one.
pub fn run_with_overlays<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    ensure!(unsafe { pthread_main_np() } == 1, "overlays need the main thread");
    unsafe {
        const ACCESSORY: isize = 1;
        let app = send!(class("NSApplication"), "sharedApplication" => Id);
        send!(app, "setActivationPolicy:" => i8, ACCESSORY => isize);
        send!(app, "finishLaunching" => ());
    }
    struct Stop;
    impl Drop for Stop {
        fn drop(&mut self) {
            // Queued, so it also works when the task ends before the loop starts.
            on_main(|| unsafe { CFRunLoopStop(CFRunLoopGetMain()) });
        }
    }
    let worker = std::thread::Builder::new().name("buadive-main".into()).spawn(move || {
        let _stop = Stop;
        work()
    })?;
    unsafe { CFRunLoopRun() };
    worker.join().map_err(|_| anyhow!("the task crashed"))
}

/// Size of the camera housing on the main display, in points.
pub fn camera_housing() -> Option<CGSize> {
    #[cfg(target_arch = "aarch64")]
    return on_main_wait(Duration::from_secs(5), || unsafe {
        #[repr(C)]
        struct Insets {
            top: f64,
            left: f64,
            bottom: f64,
            right: f64,
        }
        let screens = send!(class("NSScreen"), "screens" => Id);
        let screen = send!(screens, "firstObject" => Id);
        if screen.is_null() {
            return None;
        }
        let height = send!(screen, "safeAreaInsets" => Insets).top;
        let left = send!(screen, "auxiliaryTopLeftArea" => CGRect).size.width;
        let right = send!(screen, "auxiliaryTopRightArea" => CGRect).size.width;
        let width = send!(screen, "frame" => CGRect).size.width - left - right;
        (height > 0.0 && left > 0.0 && right > 0.0).then_some(CGSize { width, height })
    })
    .flatten();
    #[cfg(not(target_arch = "aarch64"))]
    None
}

pub fn open_privacy_settings(pane: &str) {
    let url = format!("x-apple.systempreferences:com.apple.preference.security?Privacy_{pane}");
    let _ = std::process::Command::new("/usr/bin/open").arg(url).status();
}

type Clicked = Arc<dyn Fn(bool) + Send + Sync>;
static STATUS_CLICK: OnceLock<Clicked> = OnceLock::new();
static STATUS_ITEM: AtomicUsize = AtomicUsize::new(0);

/// Adds a menu bar item. `clicked(true)` means a right or Control click.
pub fn add_status_item(icon: panel::Image, tip: &'static str, clicked: impl Fn(bool) + Send + Sync + 'static) {
    extern "C" fn pressed(_: Id, _: Id, _: Id) {
        const RIGHT_UP: usize = 4;
        const CONTROL: usize = 1 << 18;
        let secondary = unsafe {
            let app = send!(class("NSApplication"), "sharedApplication" => Id);
            let event = send!(app, "currentEvent" => Id);
            !event.is_null()
                && (send!(event, "type" => usize) == RIGHT_UP || send!(event, "modifierFlags" => usize) & CONTROL != 0)
        };
        if let Some(f) = STATUS_CLICK.get() {
            f(secondary);
        }
    }
    if STATUS_CLICK.set(Arc::new(clicked)).is_err() {
        return;
    }
    on_main(move || unsafe {
        let Some(image) = icon.to_cg() else { return };
        const VARIABLE: f64 = -1.0;
        const LEFT_AND_RIGHT_UP: isize = (1 << 2) | (1 << 4);
        let target_class = subclass("NSObject", "BUADiveStatusTarget", &[("pressed:", pressed as *const c_void, "v@:@")]);
        let target = send!(target_class, "new" => Id);
        let bar = send!(class("NSStatusBar"), "systemStatusBar" => Id);
        let item = send!(bar, "statusItemWithLength:" => Id, VARIABLE => f64);
        send!(item, "retain" => Id);
        let button = send!(item, "button" => Id);
        let ns_image = send!(class("NSImage"), "alloc" => Id);
        let size = CGSize { width: 18.0, height: 18.0 };
        let ns_image = send!(ns_image, "initWithCGImage:size:" => Id, image.as_ptr() => CFTypeRef, size => CGSize);
        send!(button, "setImage:" => (), ns_image => Id);
        send!(button, "setToolTip:" => (), Cf::string(tip).as_ptr() => CFTypeRef);
        send!(button, "setTarget:" => (), target => Id);
        send!(button, "setAction:" => (), sel("pressed:") => Id);
        send!(button, "sendActionOn:" => isize, LEFT_AND_RIGHT_UP => isize);
        STATUS_ITEM.store(item as usize, Ordering::Release);
    });
}

pub fn remove_status_item() {
    on_main_wait(Duration::from_millis(500), || unsafe {
        let item = STATUS_ITEM.swap(0, Ordering::AcqRel) as Id;
        if !item.is_null() {
            let bar = send!(class("NSStatusBar"), "systemStatusBar" => Id);
            send!(bar, "removeStatusItem:" => (), item => Id);
            send!(item, "release" => ());
        }
    });
}

#[repr(C)]
#[derive(Clone, Copy)]
struct HotKeyId {
    signature: u32,
    id: u32,
}

#[repr(C)]
struct EventType {
    class: u32,
    kind: u32,
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> *mut c_void;
    fn InstallEventHandler(
        target: *mut c_void, handler: extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> i32,
        count: usize, types: *const EventType, data: *mut c_void, out: *mut *mut c_void,
    ) -> i32;
    fn RegisterEventHotKey(
        code: u32, modifiers: u32, id: HotKeyId, target: *mut c_void, options: u32, out: *mut *mut c_void,
    ) -> i32;
    fn UnregisterEventHotKey(key: *mut c_void) -> i32;
}

static HOT_KEY: AtomicUsize = AtomicUsize::new(0);
static HOT_KEY_PRESSED: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

/// Sets what the global shortcut does. Call once, before [`set_hot_key`].
pub fn on_hot_key(pressed: impl Fn() + Send + Sync + 'static) {
    let _ = HOT_KEY_PRESSED.set(Box::new(pressed));
}

/// Registers the global shortcut and releases the previous one. Needs no permission.
pub fn set_hot_key(spec: &str) -> Result<()> {
    let (code, modifiers) = parse_hot_key(spec)?;
    on_main_wait(Duration::from_secs(5), move || unsafe {
        extern "C" fn fired(_: *mut c_void, _: *mut c_void, _: *mut c_void) -> i32 {
            if let Some(f) = HOT_KEY_PRESSED.get() {
                f();
            }
            0
        }
        static INSTALLED: Mutex<bool> = Mutex::new(false);
        let target = GetApplicationEventTarget();
        let mut installed = INSTALLED.lock().unwrap_or_else(|e| e.into_inner());
        if !*installed {
            const KEYBOARD: u32 = u32::from_be_bytes(*b"keyb");
            const HOT_KEY_PRESSED_KIND: u32 = 5;
            let kind = EventType { class: KEYBOARD, kind: HOT_KEY_PRESSED_KIND };
            let status = InstallEventHandler(target, fired, 1, &kind, std::ptr::null_mut(), std::ptr::null_mut());
            ensure!(status == 0, "macOS refused the shortcut handler ({status})");
            *installed = true;
        }
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        let id = HotKeyId { signature: u32::from_be_bytes(*b"BUAD"), id: NEXT.fetch_add(1, Ordering::Relaxed) as u32 };
        let mut key = std::ptr::null_mut();
        let status = RegisterEventHotKey(u32::from(code), modifiers, id, target, 0, &mut key);
        ensure!(status == 0 && !key.is_null(), "Shortcut unavailable. Try a different combination.");
        let old = HOT_KEY.swap(key as usize, Ordering::AcqRel);
        if old != 0 {
            UnregisterEventHotKey(old as *mut c_void);
        }
        Ok(())
    })
    .unwrap_or_else(|| bail!("The app is still starting"))
}

pub fn hot_key_active() -> bool {
    HOT_KEY.load(Ordering::Acquire) != 0
}

pub fn release_hot_key() {
    on_main_wait(Duration::from_millis(500), || {
        let old = HOT_KEY.swap(0, Ordering::AcqRel);
        if old != 0 {
            unsafe { UnregisterEventHotKey(old as *mut c_void) };
        }
    });
}

/// Returns the virtual key code and Carbon modifier mask.
pub fn parse_hot_key(spec: &str) -> Result<(u16, u32)> {
    let mut seen = Vec::new();
    for part in spec.split('+').map(|p| p.trim().to_ascii_lowercase()) {
        let part = match part.as_str() {
            "control" => "ctrl".to_string(),
            "option" => "alt".into(),
            "command" => "cmd".into(),
            other => other.to_string(),
        };
        ensure!(!seen.contains(&part), "Remove the duplicate key");
        seen.push(part);
    }
    let key = seen.pop().unwrap_or_default();
    let function = key.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()).is_some_and(|n| (1..=11).contains(&n));
    ensure!(
        key == "space" || function || (key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric()),
        "Finish with Space, a letter, a number or F1–F11"
    );
    let mut modifiers = 0;
    for part in &seen {
        modifiers |= match part.as_str() {
            "cmd" => 0x100,
            "shift" => 0x200,
            "alt" => 0x800,
            "ctrl" => 0x1000,
            _ => bail!("Use Cmd, Ctrl, Alt or Shift with one other key"),
        };
    }
    ensure!(modifiers & !0x200 != 0, "Include Cmd, Ctrl or Alt");
    let code = input::parse_combo(&key)?.0.ok_or_else(|| anyhow!("Add a key such as Space"))?;
    Ok((code, modifiers))
}

/// Position of an event inside its window, from the bottom left.
pub(crate) unsafe fn event_position(event: Id) -> CGPoint {
    unsafe { send!(event, "locationInWindow" => CGPoint) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_global_shortcuts() {
        assert_eq!(parse_hot_key("Alt+Shift+Space").unwrap(), (49, 0xA00));
        assert_eq!(parse_hot_key(" Cmd + option + k ").unwrap(), (40, 0x900));
        assert_eq!(parse_hot_key("Ctrl+F9").unwrap(), (101, 0x1000));
        for bad in ["", "Alt", "A", "Shift+A", "Alt+X+Y", "Ctrl+Ctrl+K", "Ctrl+F12", "Alt+Unknown", "Alt+Enter"] {
            assert!(parse_hot_key(bad).is_err(), "{bad}");
        }
    }
}
