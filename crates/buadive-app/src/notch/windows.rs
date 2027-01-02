//! Win32 layered window, tray icon and hotkey behind the notch.
use super::*;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, ScreenToClient, SelectObject,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, ReleaseCapture, SetCapture, GetAsyncKeyState, RegisterHotKey, SetFocus, TrackMouseEvent, UnregisterHotKey, HOT_KEY_MODIFIERS,
    MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE, VK_SPACE, VK_UP, VK_DOWN,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetMessageW, GetSystemMetrics, GetWindowRect, IsWindowVisible, KillTimer,
    LoadCursorW, LoadIconW, PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW,
    SetCursor, SetForegroundWindow, SetTimer, SetWindowDisplayAffinity, SetWindowPos, ShowWindow,
    TrackPopupMenu, TranslateMessage, UpdateLayeredWindow, CS_HREDRAW, CS_VREDRAW, HTCLIENT,
    HWND_TOPMOST, IDC_ARROW, IDC_HAND, IDC_SIZEALL, IDI_APPLICATION, GetForegroundWindow, MA_NOACTIVATE,
    MF_CHECKED, MF_GRAYED, MF_SEPARATOR, MF_STRING,
    MSG, SM_CXSCREEN, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE,
    SW_SHOWNOACTIVATE, TPM_BOTTOMALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, ULW_ALPHA,
    WDA_EXCLUDEFROMCAPTURE, WM_APP, WM_CHAR, WM_DESTROY, WM_DISPLAYCHANGE, WM_HOTKEY, WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDOWN,
    WM_CANCELMODE, WM_CAPTURECHANGED, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCHITTEST, WM_NULL, WM_RBUTTONUP,
    WM_SETCURSOR, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

pub(super) type Window = HWND;

const HOTKEY_TOGGLE_ID: i32 = 0xBD01;
const HOTKEY_LENS_ID: i32 = 0xBD03;
const TIMER_ANIM_ID: usize = 1;
const TIMER_KEEPALIVE_ID: usize = 2;
const TIMER_POINTER_ID: usize = 3;
const TIMER_HOLD_ID: usize = 4;
static HELD_CHORD: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn chord_down(chord: u32, down: impl Fn(i32) -> bool) -> bool {
    let mods = chord & 0xffff;
    down((chord >> 16) as i32)
        && (mods & MOD_CONTROL.0 == 0 || down(0x11))
        && (mods & MOD_SHIFT.0 == 0 || down(0x10))
        && (mods & MOD_ALT.0 == 0 || down(0x12))
}

#[test]
fn releasing_any_required_key_finishes_a_hold() {
    let chord = (0x20 << 16) | MOD_ALT.0 | MOD_SHIFT.0;
    for released in [0x20, 0x12, 0x10] {
        assert!(!chord_down(chord, |vk| vk != released));
    }
    assert!(chord_down(chord, |vk| vk != 0x11));
}
const TRAY_ICON_ID: u32 = 0xBD02;
// Notch placement items in the tray menu. 1 and 2 belong to `TrayCommand`.
const TRAY_LOCK_ID: usize = 3;
const TRAY_RESET_ID: usize = 4;
const TRAY_PLACE_TEXT_ID: usize = 5;
const TRAY_CLEAR_TEXT_ID: usize = 6;

enum TrayPick {
    Command(TrayCommand),
    ToggleLock,
    ResetPosition,
    PlaceDesktopText,
    ClearDesktopText,
}
const WM_TRAY_ICON: u32 = WM_APP + 17;
const WM_MOUSELEAVE_MSG: u32 = 0x02A3;

const RELEASE_HOTKEY: u32 = WM_APP + 20;
const REBIND: u32 = WM_APP + 19;
const WAKE: u32 = WM_APP + 18;
static ACTIVE_KEY: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
static LENS_KEY_ACTIVE: AtomicBool = AtomicBool::new(false);
static NOTCH_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

pub fn release_shortcut() {
    let raw = NOTCH_HWND.load(Ordering::Acquire);
    if raw != 0 {
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                HWND(raw as *mut _),
                RELEASE_HOTKEY,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

pub fn wake() {
    let raw = NOTCH_HWND.load(Ordering::Acquire);
    if raw != 0 {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                HWND(raw as *mut _),
                WAKE,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

// Only the window thread owns the active display. Presentation already holds
// the animation state lock, so it must not acquire that lock again.
thread_local! {
    static DISPLAY: std::cell::Cell<Option<(i32, i32, i32, i32)>> = const { std::cell::Cell::new(None) };
}

fn pointer_display() -> buadive_cursor::MonitorBinding {
    let (x, y) = if buadive_cursor::input::is_synthetic_pointer_active() {
        DISPLAY.get().map(|(left, top, _, _)| (left, top))
    } else {
        buadive_cursor::cursor_pos()
    }.unwrap_or((0, 0));
    buadive_cursor::MonitorBinding::from_physical_point(x, y)
}

/// The display that holds the notch: where the user left it, otherwise under the pointer.
fn notch_display() -> buadive_cursor::MonitorBinding {
    let anchor = state_slot().lock().as_ref().and_then(notch_anchor);
    anchor.map_or_else(pointer_display, |(x, y)| {
        buadive_cursor::MonitorBinding::from_physical_point(x, y)
    })
}

fn update_display(st: &mut NotchWindowState, display: &buadive_cursor::MonitorBinding) -> bool {
    let bounds = display.monitor_rect;
    let width = (bounds.2 - bounds.0 - 32).max(1);
    let previous = st.scale;
    st.backing_scale = display.scale.clamp(1.0, 2.5);
    st.scale_limit = width as f32 / EXP_W as f32;
    st.sync_scale();
    let moved = DISPLAY.replace(Some(bounds)) != Some(bounds);
    let resized = (st.scale - previous).abs() > 0.01;
    moved || resized
}

fn sync_pointer_timer(hwnd: HWND) {
    use windows::Win32::UI::WindowsAndMessaging::SM_CMONITORS;
    unsafe {
        if GetSystemMetrics(SM_CMONITORS) > 1 {
            let _ = SetTimer(hwnd, TIMER_POINTER_ID, 100, None);
        } else {
            let _ = KillTimer(hwnd, TIMER_POINTER_ID);
        }
    }
}

fn check_pointer(hwnd: HWND) {
    if buadive_cursor::input::is_synthetic_pointer_active() {
        return;
    }
    // A notch the user placed stays on its display.
    if state_slot().lock().as_ref().is_some_and(|st| notch_anchor(st).is_some()) {
        return;
    }
    let Some((x, y)) = buadive_cursor::cursor_pos() else { return };
    if DISPLAY.get().is_some_and(|(l, t, r, b)| x >= l && x < r && y >= t && y < b) {
        return;
    }
    let display = buadive_cursor::MonitorBinding::from_physical_point(x, y);
    let changed = state_slot().lock().as_mut().is_some_and(|st| update_display(st, &display));
    if changed {
        render_and_present(hwnd);
    }
}

pub(super) fn run_notch_window(shared: Arc<NotchShared>) -> Result<()> {
    let display = notch_display();
    let (init_x, top) = panel_origin(display.monitor_rect, IDLE_W, 0);

    let hwnd = unsafe {
        let hinstance = GetModuleHandleW(None)?;
        let class_name = w!("BUADiveDynamicNotchClass");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(notch_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name,
            w!("BUADive Dynamic Notch"),
            WS_POPUP,
            init_x,
            top,
            IDLE_W,
            IDLE_H,
            None,
            None,
            hinstance,
            None,
        )?;
        if hwnd.0.is_null() {
            return Err(anyhow!("CreateWindowExW for Dynamic Notch returned null"));
        }
        // Exclude the Dynamic Notch from desktop screenshots sent to AI models.
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);

        let (hotkey_str, lens_hotkey_str) = {
            let c = shared.config.read();
            (c.hotkeys.toggle_notch.clone(), c.hotkeys.dive_lens.clone())
        };
        if let Ok((mods, vk)) = parse_hotkey(&hotkey_str) {
            if RegisterHotKey(hwnd, HOTKEY_TOGGLE_ID, mods | MOD_NOREPEAT, vk).is_ok() {
                ACTIVE_KEY.store(HOTKEY_TOGGLE_ID, Ordering::Release);
            } else {
                tracing::warn!(
                    "Shortcut {hotkey_str} unavailable. Click the notch or change it in Controls."
                );
            }
        }
        if let Ok((mods, vk)) = parse_hotkey(&lens_hotkey_str) {
            if RegisterHotKey(hwnd, HOTKEY_LENS_ID, mods | MOD_NOREPEAT, vk).is_ok() {
                LENS_KEY_ACTIVE.store(true, Ordering::Release);
            } else {
                tracing::debug!("Dive Lens shortcut {lens_hotkey_str} unavailable.");
            }
        }

        let _ = SetWindowPos(hwnd, HWND_TOPMOST, init_x, top, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
        sync_visibility(hwnd, { let cfg = shared.config.read(); cfg.hide_notch || cfg.speech_only_notch });
        add_tray_icon(hwnd);
        hwnd
    };

    NOTCH_HWND.store(hwnd.0 as isize, Ordering::Release);
    if let Some(st) = state_slot().lock().as_mut() {
        update_display(st, &display);
    }
    // Always-on low-frequency keepalive (1.5s, ~0% CPU) keeps the notch pinned HWND_TOPMOST
    // and recovers instantly after Win+D, Snipping Tool, UWP overlays, or fullscreen exits!
    unsafe {
        let _ = SetTimer(hwnd, TIMER_KEEPALIVE_ID, 1500, None);
    }
    sync_pointer_timer(hwnd);
    wake();
    render_and_present(hwnd);

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = KillTimer(hwnd, TIMER_KEEPALIVE_ID);
        let _ = KillTimer(hwnd, TIMER_POINTER_ID);
        remove_tray_icon(hwnd);
        let _ = UnregisterHotKey(hwnd, ACTIVE_KEY.swap(0, Ordering::AcqRel));
        if LENS_KEY_ACTIVE.swap(false, Ordering::AcqRel) {
            let _ = UnregisterHotKey(hwnd, HOTKEY_LENS_ID);
        }
        let _ = DestroyWindow(hwnd);
    }
    Ok(())
}

fn add_tray_icon(hwnd: HWND) {
    unsafe {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAY_ICON,
            hIcon: LoadIconW(
                GetModuleHandleW(None).unwrap_or_default(),
                windows::core::PCWSTR(1usize as _),
            )
            .or_else(|_| LoadIconW(None, IDI_APPLICATION))
            .unwrap_or_default(),
            ..Default::default()
        };
        let lang = state_slot()
            .lock()
            .as_ref()
            .map_or(UiLanguage::English, |st| st.shared.config.read().ui_language);
        let tip = tr(lang, "BUA Dive · Click to toggle the mic · Right-click to open or quit");
        let max_chars = nid.szTip.len().saturating_sub(1);
        for (dst, src) in nid.szTip.iter_mut().take(max_chars).zip(tip.encode_utf16()) {
            *dst = src;
        }
        TRAY_READY.store(Shell_NotifyIconW(NIM_ADD, &nid).as_bool(), Ordering::Release);
    }
}

/// Broadcast by Explorer when the taskbar is recreated, which drops every tray icon.
fn taskbar_created() -> u32 {
    static MESSAGE: OnceLock<u32> = OnceLock::new();
    *MESSAGE.get_or_init(|| unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) })
}

/// Shows the tray menu at the pointer and waits for a choice. Do not hold the state lock here:
/// the menu runs its own message loop, which keeps delivering timers to the notch.
fn pick_tray_command(hwnd: HWND) -> Option<TrayPick> {
    let (locked, moved) = state_slot().lock().as_ref().map_or((false, false), |st| {
        let cfg = st.shared.config.read();
        (cfg.notch_locked, cfg.notch_anchor.is_some())
    });
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return Some(TrayPick::Command(TrayCommand::Open));
        };
        let lang = state_slot()
            .lock()
            .as_ref()
            .map_or(UiLanguage::English, |st| st.shared.config.read().ui_language);
        let wide = |label| tr(lang, label).encode_utf16().chain(std::iter::once(0)).collect::<Vec<_>>();
        let open_w = wide("Open BUA Dive");
        let quit_w = wide("Quit BUA Dive");
        let lock_w = wide("Lock notch position");
        let reset_w = wide("Reset notch position");
        let place_w = wide("Place desktop text");
        let clear_w = wide("Clear desktop text");
        let _ = AppendMenuW(menu, MF_STRING, TrayCommand::Open.id(), PCWSTR(open_w.as_ptr()));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, TRAY_PLACE_TEXT_ID, PCWSTR(place_w.as_ptr()));
        let clear_flags = if buadive_cursor::desktop_notes::active_count() > 0 {
            MF_STRING
        } else {
            MF_STRING | MF_GRAYED
        };
        let _ = AppendMenuW(menu, clear_flags, TRAY_CLEAR_TEXT_ID, PCWSTR(clear_w.as_ptr()));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let lock = if locked { MF_STRING | MF_CHECKED } else { MF_STRING };
        let _ = AppendMenuW(menu, lock, TRAY_LOCK_ID, PCWSTR(lock_w.as_ptr()));
        let reset = if moved { MF_STRING } else { MF_STRING | MF_GRAYED };
        let _ = AppendMenuW(menu, reset, TRAY_RESET_ID, PCWSTR(reset_w.as_ptr()));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, TrayCommand::Quit.id(), PCWSTR(quit_w.as_ptr()));
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        // Windows only dismisses a tray menu on an outside click if its owner is in the foreground.
        let _ = SetForegroundWindow(hwnd);
        let picked = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        );
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        match picked.0 as usize {
            TRAY_LOCK_ID => Some(TrayPick::ToggleLock),
            TRAY_RESET_ID => Some(TrayPick::ResetPosition),
            TRAY_PLACE_TEXT_ID => Some(TrayPick::PlaceDesktopText),
            TRAY_CLEAR_TEXT_ID => Some(TrayPick::ClearDesktopText),
            id => TrayCommand::from_id(id).map(TrayPick::Command),
        }
    }
}

fn remove_tray_icon(hwnd: HWND) {
    TRAY_READY.store(false, Ordering::Release);
    unsafe {
        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            ..Default::default()
        };
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

unsafe extern "system" fn notch_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        RELEASE_HOTKEY => {
            NOTCH_HWND.store(0, Ordering::Release);
            let old = ACTIVE_KEY.swap(0, Ordering::AcqRel);
            if old != 0 {
                let _ = unsafe { UnregisterHotKey(hwnd, old) };
            }
            if LENS_KEY_ACTIVE.swap(false, Ordering::AcqRel) {
                let _ = unsafe { UnregisterHotKey(hwnd, HOTKEY_LENS_ID) };
            }
            remove_tray_icon(hwnd);
            let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        REBIND => {
            let previous = ACTIVE_KEY.load(Ordering::Acquire);
            let new = if previous == HOTKEY_TOGGLE_ID {
                HOTKEY_TOGGLE_ID + 1
            } else {
                HOTKEY_TOGGLE_ID
            };
            let mods = HOT_KEY_MODIFIERS(wparam.0 as u32);
            if unsafe { RegisterHotKey(hwnd, new, mods | MOD_NOREPEAT, lparam.0 as u32) }.is_err() {
                return LRESULT(0);
            }
            ACTIVE_KEY.store(new, Ordering::Release);
            if previous != 0 {
                let _ = unsafe { UnregisterHotKey(hwnd, previous) };
            }
            LRESULT(1)
        }
        WM_HOTKEY => {
            let id = wparam.0 as i32;
            if id == ACTIVE_KEY.load(Ordering::Acquire) {
                let hold = state_slot().lock().as_ref()
                    .is_some_and(|st| st.shared.config.read().hotkeys.hold_to_talk);
                if hold {
                    // WM_HOTKEY carries the actual modifiers and VK. Only check
                    // release while held, including when the notch is hidden.
                    if HELD_CHORD.load(Ordering::Relaxed) == 0
                        && unsafe { SetTimer(hwnd, TIMER_HOLD_ID, 16, None) } != 0
                    {
                        HELD_CHORD.store(lparam.0 as u32, Ordering::Relaxed);
                        if let Some(st) = state_slot().lock().as_mut() {
                            if !st.shared.voice.is_listening() {
                                st.shared.voice.start_listening();
                                st.shared.hub.send(buadive_core::SteerEvent::prepare_session(""));
                            }
                            start_animation(hwnd, st);
                        }
                    }
                } else {
                    toggle_mic(hwnd);
                }
            } else if id == HOTKEY_LENS_ID {
                trigger_dive_lens_point(hwnd);
            }
            LRESULT(0)
        }
        WM_TRAY_ICON => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            if ev == WM_LBUTTONUP {
                toggle_mic(hwnd);
            } else if ev == WM_RBUTTONUP {
                match pick_tray_command(hwnd) {
                    Some(TrayPick::Command(command)) => {
                        if let Some(st) = state_slot().lock().as_ref() {
                            command.signal(&st.shared.open_companion, &st.shared.quit);
                        }
                    }
                    Some(TrayPick::ToggleLock) => {
                        update_notch_config(hwnd, |cfg| cfg.notch_locked = !cfg.notch_locked);
                    }
                    Some(TrayPick::ResetPosition) => {
                        update_notch_config(hwnd, |cfg| cfg.notch_anchor = None);
                    }
                    Some(TrayPick::PlaceDesktopText) => {
                        let scale = state_slot()
                            .lock()
                            .as_ref()
                            .map_or_else(Default::default, |st| st.shared.config.read().overlay_scale);
                        buadive_cursor::desktop_notes::start_place_text(scale);
                    }
                    Some(TrayPick::ClearDesktopText) => {
                        buadive_cursor::desktop_notes::clear_all();
                    }
                    None => {}
                }
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if drag_to_pointer(hwnd) {
                return LRESULT(0);
            }
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let changed = {
                let mut guard = state_slot().lock();
                if let Some(st) = guard.as_mut() {
                    if !st.tracking_mouse {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        unsafe {
                            let _ = TrackMouseEvent(&mut tme);
                        }
                        st.tracking_mouse = true;
                    }
                    let prev_row = st.hovered_row;
                    let prev_stop = st.hovered_stop;
                    let prev_hide = st.hovered_hide;
                    let inside = inside_notch(st, x, y);
                    drag_preview(hwnd, st, inside);
                    update_hover(st, x, y);
                    prev_row != st.hovered_row
                        || prev_stop != st.hovered_stop
                        || prev_hide != st.hovered_hide
                } else {
                    false
                }
            };
            if changed {
                render_and_present(hwnd);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            let changed = {
                let mut guard = state_slot().lock();
                if let Some(st) = guard.as_mut() {
                    st.tracking_mouse = false;
                    let had = st.hovered_row.is_some() || st.hovered_stop || st.hovered_hide;
                    st.hovered_row = None;
                    st.hovered_stop = false;
                    st.hovered_hide = false;
                    had
                } else {
                    false
                }
            };
            if changed {
                render_and_present(hwnd);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            unsafe { let _ = SetCapture(hwnd); }
            begin_drag(hwnd, x, y);
            notch_button(hwnd, ButtonPhase::Down, x, y);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            // Releasing a drag only drops the notch. It never also counts as a click.
            drag_to_pointer(hwnd);
            let phase = if finish_drag() { ButtonPhase::Cancel } else { ButtonPhase::Up };
            notch_button(hwnd, phase, x, y);
            unsafe {
                if GetCapture() == hwnd { let _ = ReleaseCapture(); }
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED | WM_CANCELMODE => {
            finish_drag();
            notch_button(hwnd, ButtonPhase::Cancel, 0, 0);
            unsafe {
                if GetCapture() == hwnd { let _ = ReleaseCapture(); }
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            toggle_notch_mode(hwnd);
            LRESULT(0)
        }
        WM_NCHITTEST => LRESULT(HTCLIENT as isize),
        WM_SETCURSOR => {
            let cursor = if is_dragging() {
                IDC_SIZEALL
            } else if is_cursor_over_interactive(hwnd) {
                IDC_HAND
            } else {
                IDC_ARROW
            };
            if let Ok(cur) = unsafe { LoadCursorW(None, cursor) } {
                unsafe { SetCursor(cur) };
                return LRESULT(1);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_KEYDOWN if wparam.0 == VK_UP.0 as usize || wparam.0 == VK_DOWN.0 as usize => {
            // One history step per press, even when Windows repeats the key.
            if lparam.0 & (1 << 30) == 0 {
                browse_replies(hwnd, wparam.0 == VK_UP.0 as usize);
            }
            LRESULT(0)
        }
        WM_CHAR => {
            if let Some(ch) = char::from_u32(wparam.0 as u32) {
                handle_notch_char(hwnd, ch);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let control = unsafe { GetAsyncKeyState(0x11) < 0 };
            let shift = unsafe { GetAsyncKeyState(0x10) < 0 };
            let alt = unsafe { GetAsyncKeyState(0x12) < 0 };
            let key = match wparam.0 as u32 {
                0x25 => Some(DraftKey::Left),
                0x27 => Some(DraftKey::Right),
                0x24 => Some(DraftKey::Home),
                0x23 => Some(DraftKey::End),
                0x08 => Some(DraftKey::Backspace),
                0x2E if control && !alt => Some(DraftKey::Delete),
                0x2E if shift && !alt => Some(DraftKey::Cut),
                0x2E => Some(DraftKey::Delete),
                0x41 if control && !alt => Some(DraftKey::SelectAll),
                0x43 if control && !alt => Some(DraftKey::Copy),
                0x56 if control && !alt => Some(DraftKey::Paste),
                0x58 if control && !alt => Some(DraftKey::Cut),
                0x2D if control && !alt => Some(DraftKey::Copy),
                0x2D if shift && !alt => Some(DraftKey::Paste),
                _ => None,
            };
            if key.is_some_and(|key| handle_notch_key(hwnd, key, control && !alt, shift)) {
                LRESULT(0)
            } else {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_KILLFOCUS => {
            handle_notch_kill_focus(hwnd);
            LRESULT(0)
        }
        WAKE => {
            if let Some(st) = state_slot().lock().as_mut() {
                st.last_tick = Instant::now();
                ensure_timer(hwnd, st, true);
            }
            LRESULT(0)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_SETTINGCHANGE => {
            keep_notch_always_on_top(hwnd, true);
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            sync_pointer_timer(hwnd);
            keep_notch_always_on_top(hwnd, true);
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_HOLD_ID {
                let chord = HELD_CHORD.load(Ordering::Relaxed);
                if chord != 0 && !chord_down(chord, |vk| unsafe { GetAsyncKeyState(vk) < 0 }) {
                    HELD_CHORD.store(0, Ordering::Relaxed);
                    let _ = unsafe { KillTimer(hwnd, TIMER_HOLD_ID) };
                    if let Some(st) = state_slot().lock().as_mut() {
                        st.shared.voice.finish_listening();
                        st.mic_until = None;
                        start_animation(hwnd, st);
                    }
                }
            } else if wparam.0 == TIMER_ANIM_ID {
                tick_notch_animation(hwnd);
            } else if wparam.0 == TIMER_POINTER_ID {
                check_pointer(hwnd);
            } else if wparam.0 == TIMER_KEEPALIVE_ID {
                keep_notch_always_on_top(hwnd, false);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        m if m == taskbar_created() => {
            add_tray_icon(hwnd);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub(super) fn hide(hwnd: Window) {
    sync_visibility(hwnd, true);
}

/// Shows or hides the notch window and returns whether that changed anything. The window itself
/// stays alive while hidden because it owns the shortcuts, the tray icon and the Esc check.
fn sync_visibility(hwnd: HWND, hide: bool) -> bool {
    unsafe {
        if IsWindowVisible(hwnd).as_bool() != hide {
            return false;
        }
        let _ = ShowWindow(hwnd, if hide { SW_HIDE } else { SW_SHOWNOACTIVATE });
    }
    true
}

fn keep_notch_always_on_top(hwnd: HWND, force_redraw: bool) {
    let display = notch_display();
    let mut needs_redraw = force_redraw;
    let mut hide = false;
    if let Some(st) = state_slot().lock().as_mut() {
        hide = super::notch_hidden(st);
        // Nothing repaints an idle notch here, so a reply's time has to be checked too.
        super::hide_expired_reply(hwnd, st);
        needs_redraw |= update_display(st, &display);
    }
    needs_redraw |= sync_visibility(hwnd, hide);
    if hide {
        return;
    }
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
    if needs_redraw {
        render_and_present(hwnd);
    }
}

pub(super) fn ensure_timer(hwnd: HWND, st: &mut NotchWindowState, run: bool) {
    if run && !st.timer_running {
        unsafe {
            let _ = SetTimer(hwnd, TIMER_ANIM_ID, 16, None);
        }
        st.timer_running = true;
    } else if !run && st.timer_running {
        unsafe {
            let _ = KillTimer(hwnd, TIMER_ANIM_ID);
        }
        st.timer_running = false;
    }
}

fn is_cursor_over_interactive(hwnd: HWND) -> bool {
    let guard = state_slot().lock();
    let Some(st) = guard.as_ref() else { return false };
    if !st.expanded {
        return true;
    }
    let mut pt = POINT::default();
    unsafe {
        if GetCursorPos(&mut pt).is_err() || !ScreenToClient(hwnd, &mut pt).as_bool() {
            return false;
        }
    }
    hit_test_expanded(st, pt.x, pt.y) != NotchHit::None
}

static PREVIOUS_WINDOW: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

pub(super) fn activate_focus(hwnd: HWND) {
    unsafe {
        let previous = GetForegroundWindow();
        if previous != hwnd {
            PREVIOUS_WINDOW.store(previous.0 as isize, Ordering::Relaxed);
        }
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(hwnd);
    }
}

pub(super) fn deactivate_focus(hwnd: HWND) {
    let previous = PREVIOUS_WINDOW.swap(0, Ordering::Relaxed);
    unsafe {
        if previous != 0 && GetForegroundWindow() == hwnd {
            let _ = SetForegroundWindow(HWND(previous as *mut _));
        }
    }
}

pub(super) fn escape_down() -> bool {
    unsafe { GetAsyncKeyState(VK_ESCAPE.0 as i32) < 0 }
}

pub(super) fn present(hwnd: Window, frame: &Pixmap, scale: f32, lift: f32, bottom: bool) {
    let x = (unsafe { GetSystemMetrics(SM_CXSCREEN) } - frame.width() as i32) / 2;
    let gap = (FLOATING_GAP * scale * lift).round() as i32;
    present_layered(hwnd, x, gap, frame, lift, bottom);
}

fn bottom_y(top: i32, bottom: i32, height: i32, gap: i32) -> i32 {
    (bottom - height - gap).max(top)
}

fn cursor_point() -> Option<(i32, i32)> {
    let mut pt = POINT::default();
    unsafe { GetCursorPos(&mut pt) }.ok().map(|_| (pt.x, pt.y))
}

/// Bounds and usable area of the display nearest to a physical desktop point.
fn monitor_areas(x: i32, y: i32) -> Option<((i32, i32, i32, i32), (i32, i32, i32, i32))> {
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    let rect = |r: windows::Win32::Foundation::RECT| (r.left, r.top, r.right, r.bottom);
    unsafe {
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        GetMonitorInfoW(monitor, &mut info).as_bool().then(|| (rect(info.rcMonitor), rect(info.rcWork)))
    }
}

/// Remembers where a press on the notch body started, in case it turns into a drag.
fn begin_drag(hwnd: HWND, x: i32, y: i32) {
    let mut guard = state_slot().lock();
    let Some(st) = guard.as_mut() else { return };
    st.drag = None;
    if !draggable(st, x, y) {
        return;
    }
    let mut rect = windows::Win32::Foundation::RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
        return;
    }
    let w = (rect.right - rect.left).max(1) as f32;
    let h = (rect.bottom - rect.top).max(1) as f32;
    st.drag = Some(NotchDrag {
        pointer: (rect.left + x, rect.top + y),
        grab: (x as f32 / w, y as f32 / h),
        anchor: (0, 0),
        moving: false,
    });
}

/// Moves the notch with the pointer during a drag. Returns false when there is no drag yet,
/// so a small wobble during a click still previews the press as usual.
fn drag_to_pointer(hwnd: HWND) -> bool {
    let mut guard = state_slot().lock();
    let Some(st) = guard.as_mut() else { return false };
    let Some(mut drag) = st.drag else { return false };
    let Some(pointer) = cursor_point() else { return false };
    if !drag.past_threshold(pointer, st.backing_scale) {
        return false;
    }
    let Some((_, work)) = monitor_areas(pointer.0, pointer.1) else { return drag.moving };
    if !drag.moving {
        // From here on the press is a move. Releasing it must not open the type box.
        drag.moving = true;
        st.press_origin = None;
        st.motion.pressed = false;
        st.hovered_row = None;
        st.hovered_stop = false;
        st.hovered_hide = false;
        start_animation(hwnd, st);
    }
    // Use the destination DPI before positioning, even when crossing monitors.
    let display = buadive_cursor::MonitorBinding::from_physical_point(pointer.0, pointer.1);
    update_display(st, &display);
    let px = |n: f32| (n * st.scale).round() as i32;
    let size = (px(st.motion.width()), px(st.motion.height()));
    drag.anchor = drag.place(pointer, work, size, px(IDLE_H as f32));
    st.drag = Some(drag);
    drop(guard);
    render_and_present(hwnd);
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

fn is_dragging() -> bool {
    state_slot().lock().as_ref().is_some_and(|st| st.drag.is_some_and(|d| d.moving))
}

/// Places the notch where the user dragged it. It grows away from the nearer edge of the display.
pub(super) fn present_anchored(hwnd: Window, frame: &Pixmap, anchor: (i32, i32), idle_h: i32) {
    let size = (frame.width() as i32, frame.height() as i32);
    let Some((_, work)) = monitor_areas(anchor.0, anchor.1) else { return };
    let (x, y) = anchored_origin(work, anchor, size, idle_h);
    blit_layered(hwnd, x, y, frame);
}

#[test]
fn bottom_panel_expands_upward_on_offset_displays() {
    assert_eq!(bottom_y(0, 1040, 32, 10), 998);
    assert_eq!(bottom_y(-1080, -40, 300, 20), -360);
    assert_eq!(bottom_y(100, 400, 340, 10), 100);
}

fn present_layered(hwnd: HWND, screen_x: i32, screen_y: i32, pixmap: &Pixmap, lift: f32, bottom: bool) {
    let w = pixmap.width() as i32;
    let h = pixmap.height() as i32;
    let (screen_x, screen_y) = DISPLAY.get()
        .map_or((screen_x, screen_y), |bounds| panel_origin(bounds, w, screen_y));
    let mut dst_y = screen_y;
    // Use the chosen display's work area, including taskbars and negative origins.
    if bottom || lift > 0. {
        if let Some((monitor, work)) = monitor_areas(screen_x + w / 2, screen_y) {
            if bottom {
                dst_y = bottom_y(work.1, work.3, h, screen_y - monitor.1);
            } else {
                dst_y += ((work.1 - monitor.1) as f32 * lift).round() as i32;
            }
        }
    }
    blit_layered(hwnd, screen_x, dst_y, pixmap);
}

fn blit_layered(hwnd: HWND, screen_x: i32, screen_y: i32, pixmap: &Pixmap) {
    let w = pixmap.width() as i32;
    let h = pixmap.height() as i32;
    unsafe {
        let mem_dc = CreateCompatibleDC(None);
        if mem_dc.is_invalid() {
            return;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        let Ok(hbmp) = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)
        else {
            let _ = DeleteDC(mem_dc);
            return;
        };
        let src = pixmap.data();
        let dst = std::slice::from_raw_parts_mut(bits_ptr as *mut u8, (w * h * 4) as usize);
        for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = s[3];
        }
        let old = SelectObject(mem_dc, hbmp);
        let dst_pt = POINT { x: screen_x, y: screen_y };
        let size = SIZE { cx: w, cy: h };
        let src_pt = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let _ = UpdateLayeredWindow(
            hwnd,
            None,
            Some(&dst_pt),
            Some(&size),
            mem_dc,
            Some(&src_pt),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        let _ = SelectObject(mem_dc, old);
        let _ = DeleteObject(hbmp);
        let _ = DeleteDC(mem_dc);
    }
}

fn parse_hotkey(spec: &str) -> Result<(HOT_KEY_MODIFIERS, u32)> {
    let mut mods = HOT_KEY_MODIFIERS(0);
    let mut key = None;
    for part in spec.split('+').map(|s| s.trim().to_ascii_uppercase()) {
        let modifier = match part.as_str() {
            "ALT" => MOD_ALT,
            "CTRL" | "CONTROL" => MOD_CONTROL,
            "SHIFT" => MOD_SHIFT,
            s => {
                anyhow::ensure!(key.is_none(), "Use only one key with the modifiers");
                key = Some(match s {
                    "SPACE" => VK_SPACE.0 as u32,
                    s if s.len() == 1 && s.as_bytes()[0].is_ascii_alphanumeric() => {
                        s.as_bytes()[0] as u32
                    }
                    s if s.starts_with('F') => {
                        let f = s[1..].parse::<u32>().unwrap_or_default();
                        anyhow::ensure!(
                            (1..=24).contains(&f) && f != 12,
                            "Choose F1–F11 or F13–F24"
                        );
                        0x70 + f - 1
                    }
                    _ => {
                        return Err(anyhow!(
                            "Use Ctrl, Shift or Alt with Space, a letter, number or function key"
                        ))
                    }
                });
                continue;
            }
        };
        anyhow::ensure!(mods.0 & modifier.0 == 0, "Remove the duplicate modifier");
        mods |= modifier;
    }
    anyhow::ensure!(mods.0 != 0, "Include Ctrl, Alt or Shift");
    Ok((mods, key.ok_or_else(|| anyhow!("Add a key such as Space"))?))
}

pub fn registered() -> bool {
    ACTIVE_KEY.load(Ordering::Acquire) != 0
}

pub fn rebind(previous: &str, requested: &str) -> Result<()> {
    let (mods, key) = parse_hotkey(requested)?;
    if registered() && parse_hotkey(previous).ok() == Some((mods, key)) {
        return Ok(());
    }
    let raw = NOTCH_HWND.load(Ordering::Acquire);
    anyhow::ensure!(raw != 0, "The notch is still starting");
    let result = unsafe {
        windows::Win32::UI::WindowsAndMessaging::SendMessageW(
            HWND(raw as *mut _),
            REBIND,
            WPARAM(mods.0 as usize),
            LPARAM(key as isize),
        )
    };
    anyhow::ensure!(
        result.0 == 1,
        "Shortcut unavailable. Try a different combination."
    );
    Ok(())
}

#[test]
fn validate_shortcuts_without_silent_fallbacks() {
    assert_eq!(parse_hotkey(" Ctrl + alt + k ").unwrap(), (MOD_ALT | MOD_CONTROL, 75));
    assert_eq!(parse_hotkey("Shift+F9").unwrap().1, 0x78);
    for invalid in ["", "Alt", "A", "Alt+Shift+X+Y", "Ctrl+Ctrl+K", "Ctrl+F12", "Alt+Unknown"] {
        assert!(parse_hotkey(invalid).is_err());
    }
}

#[test]
fn hidden_notch_window_stays_alive_and_can_be_shown_again() {
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | windows::Win32::UI::WindowsAndMessaging::WS_EX_NOACTIVATE,
            w!("STATIC"),
            w!("BUADive visibility test"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            None,
            None,
        )
    }
    .unwrap();
    let visible = || unsafe { IsWindowVisible(hwnd) }.as_bool();

    assert!(!sync_visibility(hwnd, true), "already hidden at launch");
    assert!(sync_visibility(hwnd, false));
    assert!(visible());
    assert!(!sync_visibility(hwnd, false), "no redraw when nothing changed");
    assert!(sync_visibility(hwnd, true));
    assert!(!visible());
    // The same window still exists, so its shortcuts and tray icon keep working.
    assert!(sync_visibility(hwnd, false));
    assert!(visible());
    unsafe { DestroyWindow(hwnd) }.unwrap();
}
