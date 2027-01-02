//! Win32 interactive layered desktop notes & SkyDive click-to-place overlay.
use super::*;
use crate::lens::MonitorBinding;
use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicIsize, Ordering};
use windows::core::{PCWSTR, w};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, SelectObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, ReleaseCapture, SetCapture, SetFocus, TME_LEAVE,
    TRACKMOUSEEVENT, TrackMouseEvent, VK_BACK, VK_CONTROL, VK_DELETE, VK_END, VK_ESCAPE, VK_HOME,
    VK_LEFT, VK_RETURN, VK_RIGHT, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GWL_EXSTYLE, GetCursorPos, GetMessageW, GetSystemMetrics, GetWindowLongW, GetWindowRect,
    HWND_TOPMOST, IDC_ARROW, IDC_CROSS, IDC_HAND, IDC_IBEAM, IDC_SIZEALL, KillTimer, LWA_ALPHA,
    LoadCursorW, MA_ACTIVATE, MA_NOACTIVATE, MSG, PostMessageW, RegisterClassW, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_SHOW, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetCursor, SetForegroundWindow,
    SetLayeredWindowAttributes, SetTimer, SetWindowDisplayAffinity, SetWindowLongW, SetWindowPos,
    ShowWindow, TranslateMessage, ULW_ALPHA, UpdateLayeredWindow, WDA_EXCLUDEFROMCAPTURE, WM_APP,
    WM_CANCELMODE, WM_CAPTURECHANGED, WM_CHAR, WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_RBUTTONDOWN, WM_SETCURSOR, WM_TIMER,
    WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

const WM_WAKE_NOTES: u32 = WM_APP + 41;
const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
const TIMER_ESC_ID: usize = 71;
const DRAG_THRESHOLD_PX: i32 = 4;

enum Command {
    ShowPointerPopup {
        anchor_x: i32,
        anchor_y: i32,
        text: String,
        scale: OverlayScale,
    },
    StartPlaceText {
        scale: OverlayScale,
    },
    PlaceTextAt {
        x: i32,
        y: i32,
        text: String,
        style: NoteStyle,
        scale: OverlayScale,
    },
    DismissPopups,
    ClearAll,
    Resize(OverlayScale),
}

struct DragState {
    press_hit: HitTarget,
    press_screen: (i32, i32),
    start_origin: (i32, i32),
    dragging: bool,
}

struct NoteEntry {
    hwnd: HWND,
    note: DesktopNote,
    layout: CardLayout,
    backing: f32,
    tracking_mouse: bool,
    drag: Option<DragState>,
}

struct PickerState {
    catcher: HWND,
    preview: HWND,
    style: NoteStyle,
    backing: f32,
}

struct Manager {
    controller: HWND,
    next_id: u64,
    scale: OverlayScale,
    default_style: NoteStyle,
    notes: HashMap<isize, NoteEntry>,
    picker: Option<PickerState>,
    esc_timer_on: bool,
}

static QUEUE: OnceLock<Mutex<VecDeque<Command>>> = OnceLock::new();
static CONTROLLER_HWND: AtomicIsize = AtomicIsize::new(0);
static THREAD_STARTED: OnceLock<()> = OnceLock::new();

thread_local! {
    static MANAGER: std::cell::RefCell<Option<Manager>> = const { std::cell::RefCell::new(None) };
}

fn queue() -> &'static Mutex<VecDeque<Command>> {
    QUEUE.get_or_init(|| Mutex::new(VecDeque::new()))
}

fn enqueue(cmd: Command) {
    queue().lock().push_back(cmd);
    THREAD_STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("buadive-desktop-notes".into())
            .spawn(run_loop);
    });
    let raw = CONTROLLER_HWND.load(Ordering::Acquire);
    if raw != 0 {
        unsafe {
            let _ = PostMessageW(HWND(raw as *mut _), WM_WAKE_NOTES, WPARAM(0), LPARAM(0));
        }
    }
}

pub(super) fn show_pointer_popup(anchor_x: i32, anchor_y: i32, text: String, scale: OverlayScale) {
    enqueue(Command::ShowPointerPopup {
        anchor_x,
        anchor_y,
        text,
        scale,
    });
}

pub(super) fn start_place_text(scale: OverlayScale) {
    enqueue(Command::StartPlaceText { scale });
}

pub(super) fn place_text_at(x: i32, y: i32, text: String, style: NoteStyle, scale: OverlayScale) {
    enqueue(Command::PlaceTextAt {
        x,
        y,
        text,
        style,
        scale,
    });
}

pub(super) fn dismiss_popups() {
    enqueue(Command::DismissPopups);
}

pub(super) fn clear_all() {
    enqueue(Command::ClearAll);
}

pub(super) fn resize(scale: OverlayScale) {
    enqueue(Command::Resize(scale));
}

fn run_loop() {
    unsafe {
        let Ok(hinstance) = GetModuleHandleW(None) else {
            return;
        };
        let register = |name: PCWSTR, proc| {
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(proc),
                hInstance: hinstance.into(),
                lpszClassName: name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        };
        register(w!("BUADiveNotesCtrlClass"), ctrl_wnd_proc);
        register(w!("BUADiveDesktopNoteClass"), note_wnd_proc);
        register(w!("BUADiveNotePickerClass"), picker_wnd_proc);
        register(w!("BUADiveNotePreviewClass"), preview_wnd_proc);

        let Ok(controller) = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("BUADiveNotesCtrlClass"),
            w!("BUA Dive Notes Controller"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            hinstance,
            None,
        ) else {
            return;
        };
        if controller.0.is_null() {
            return;
        }
        MANAGER.with_borrow_mut(|slot| {
            *slot = Some(Manager {
                controller,
                next_id: 1,
                scale: OverlayScale::default(),
                default_style: NoteStyle {
                    theme: NoteTheme::Amber,
                    size: NoteSize::Medium,
                },
                notes: HashMap::new(),
                picker: None,
                esc_timer_on: false,
            });
        });
        CONTROLLER_HWND.store(controller.0 as isize, Ordering::Release);
        let _ = PostMessageW(controller, WM_WAKE_NOTES, WPARAM(0), LPARAM(0));

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn drain_commands() {
    let cmds: Vec<Command> = {
        let mut q = queue().lock();
        q.drain(..).collect()
    };
    if cmds.is_empty() {
        return;
    }
    MANAGER.with_borrow_mut(|slot| {
        let Some(mgr) = slot.as_mut() else { return };
        for cmd in cmds {
            mgr.handle_command(cmd);
        }
        mgr.sync_active_state();
    });
}

impl Manager {
    fn handle_command(&mut self, cmd: Command) {
        match cmd {
            Command::ShowPointerPopup {
                anchor_x,
                anchor_y,
                text,
                scale,
            } => {
                self.scale = scale;
                self.remove_kind(NoteKind::AnswerPopup);
                let mon = MonitorBinding::from_physical_point(anchor_x, anchor_y);
                let backing = mon.scale.clamp(1.0, 2.5);
                let id = self.next_id;
                self.next_id += 1;
                let mut note = DesktopNote::new(
                    id,
                    NoteKind::AnswerPopup,
                    anchor_x,
                    anchor_y,
                    text,
                    NoteStyle {
                        theme: NoteTheme::Midnight,
                        size: NoteSize::Medium,
                    },
                    false,
                );
                let Some((layout, pixmap)) = render_note(&note, self.scale, backing) else {
                    return;
                };
                let (x, y) = place_beside_anchor(
                    (anchor_x, anchor_y),
                    (layout.width, layout.height),
                    mon.monitor_rect,
                );
                note.x = x;
                note.y = y;
                self.spawn_note_window(note, layout, pixmap, backing, false);
            }
            Command::StartPlaceText { scale } => {
                self.scale = scale;
                self.close_picker();
                self.open_picker();
            }
            Command::PlaceTextAt {
                x,
                y,
                text,
                style,
                scale,
            } => {
                self.scale = scale;
                self.spawn_placed_label(x, y, text, style, false);
            }
            Command::DismissPopups => {
                self.remove_kind(NoteKind::AnswerPopup);
            }
            Command::ClearAll => {
                self.close_picker();
                let hwnds: Vec<HWND> = self.notes.values().map(|e| e.hwnd).collect();
                self.notes.clear();
                for hwnd in hwnds {
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                }
            }
            Command::Resize(scale) => {
                self.scale = scale;
                let keys: Vec<isize> = self.notes.keys().copied().collect();
                for key in keys {
                    self.rerender_note(key, true);
                }
            }
        }
    }

    fn sync_active_state(&mut self) {
        set_active_count(self.notes.len());
        let need_esc_timer =
            self.notes.values().any(|e| e.note.kind == NoteKind::AnswerPopup) || self.picker.is_some();
        if need_esc_timer && !self.esc_timer_on {
            unsafe {
                let _ = SetTimer(self.controller, TIMER_ESC_ID, 50, None);
            }
            self.esc_timer_on = true;
        } else if !need_esc_timer && self.esc_timer_on {
            unsafe {
                let _ = KillTimer(self.controller, TIMER_ESC_ID);
            }
            self.esc_timer_on = false;
        }
    }

    fn remove_kind(&mut self, kind: NoteKind) {
        let to_remove: Vec<isize> = self
            .notes
            .iter()
            .filter(|(_, e)| e.note.kind == kind)
            .map(|(k, _)| *k)
            .collect();
        for key in to_remove {
            self.destroy_note(key);
        }
    }

    fn destroy_note(&mut self, key: isize) {
        if let Some(entry) = self.notes.remove(&key) {
            unsafe {
                let _ = DestroyWindow(entry.hwnd);
            }
        }
    }

    fn spawn_placed_label(
        &mut self,
        click_x: i32,
        click_y: i32,
        text: String,
        style: NoteStyle,
        editing: bool,
    ) {
        // Keep placed note count bounded by removing the oldest placed label when full.
        let placed_ids: Vec<(u64, isize)> = self
            .notes
            .iter()
            .filter(|(_, e)| e.note.kind == NoteKind::PlacedLabel)
            .map(|(k, e)| (e.note.id, *k))
            .collect();
        if placed_ids.len() >= MAX_PLACED_NOTES
            && let Some((_, oldest_key)) = placed_ids.into_iter().min_by_key(|(id, _)| *id)
        {
            self.destroy_note(oldest_key);
        }

        let mon = MonitorBinding::from_physical_point(click_x, click_y);
        let backing = mon.scale.clamp(1.0, 2.5);
        let id = self.next_id;
        self.next_id += 1;
        let mut note = DesktopNote::new(
            id,
            NoteKind::PlacedLabel,
            click_x,
            click_y,
            text,
            style,
            editing,
        );
        let Some((layout, pixmap)) = render_note(&note, self.scale, backing) else {
            return;
        };
        let (x, y) = place_at_click((click_x, click_y), &layout, mon.monitor_rect);
        note.x = x;
        note.y = y;
        self.spawn_note_window(note, layout, pixmap, backing, editing);
    }

    fn spawn_note_window(
        &mut self,
        note: DesktopNote,
        layout: CardLayout,
        pixmap: Pixmap,
        backing: f32,
        activate: bool,
    ) {
        unsafe {
            let Ok(hinstance) = GetModuleHandleW(None) else {
                return;
            };
            let mut ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
            if !activate {
                ex |= WS_EX_NOACTIVATE;
            }
            let Ok(hwnd) = CreateWindowExW(
                ex,
                w!("BUADiveDesktopNoteClass"),
                w!("BUA Dive Desktop Note"),
                WS_POPUP,
                note.x,
                note.y,
                layout.width,
                layout.height,
                None,
                None,
                hinstance,
                None,
            ) else {
                return;
            };
            if hwnd.0.is_null() {
                return;
            }
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            present_layered(hwnd, note.x, note.y, &pixmap, 1.0);
            let _ = ShowWindow(hwnd, if activate { SW_SHOW } else { SW_SHOWNOACTIVATE });
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | if activate { Default::default() } else { SWP_NOACTIVATE },
            );
            if activate {
                let _ = SetForegroundWindow(hwnd);
                let _ = SetFocus(hwnd);
            }
            let key = hwnd.0 as isize;
            self.notes.insert(
                key,
                NoteEntry {
                    hwnd,
                    note,
                    layout,
                    backing,
                    tracking_mouse: false,
                    drag: None,
                },
            );
        }
    }

    fn rerender_note(&mut self, key: isize, clamp_to_monitor: bool) {
        let Some(entry) = self.notes.get_mut(&key) else {
            return;
        };
        let mon = MonitorBinding::from_physical_point(
            entry.note.x + entry.layout.width / 2,
            entry.note.y + entry.layout.height / 2,
        );
        entry.backing = mon.scale.clamp(1.0, 2.5);
        let Some((layout, pixmap)) = render_note(&entry.note, self.scale, entry.backing) else {
            return;
        };
        if clamp_to_monitor {
            let (nx, ny) = clamp_origin(
                entry.note.x,
                entry.note.y,
                (layout.width, layout.height),
                mon.monitor_rect,
            );
            entry.note.x = nx;
            entry.note.y = ny;
        }
        present_layered(entry.hwnd, entry.note.x, entry.note.y, &pixmap, 1.0);
        entry.layout = layout;
    }

    fn set_note_editing(&mut self, key: isize, editing: bool) {
        let Some(entry) = self.notes.get_mut(&key) else {
            return;
        };
        if entry.note.kind != NoteKind::PlacedLabel {
            return;
        }
        entry.note.editing = editing;
        if editing {
            entry.note.caret = entry.note.text.chars().count();
            unsafe {
                let ex = GetWindowLongW(entry.hwnd, GWL_EXSTYLE);
                let _ = SetWindowLongW(
                    entry.hwnd,
                    GWL_EXSTYLE,
                    ex & !(WS_EX_NOACTIVATE.0 as i32),
                );
                let _ = SetForegroundWindow(entry.hwnd);
                let _ = SetFocus(entry.hwnd);
            }
            self.rerender_note(key, false);
        } else {
            let empty = entry.note.text.trim().is_empty();
            unsafe {
                let ex = GetWindowLongW(entry.hwnd, GWL_EXSTYLE);
                let _ = SetWindowLongW(
                    entry.hwnd,
                    GWL_EXSTYLE,
                    ex | (WS_EX_NOACTIVATE.0 as i32),
                );
            }
            if empty {
                self.destroy_note(key);
            } else {
                self.rerender_note(key, false);
            }
        }
    }

    fn open_picker(&mut self) {
        unsafe {
            let Ok(hinstance) = GetModuleHandleW(None) else {
                return;
            };
            let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
            let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);

            let Ok(catcher) = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                w!("BUADiveNotePickerClass"),
                w!("BUA Dive Place Text"),
                WS_POPUP,
                vx,
                vy,
                vw,
                vh,
                None,
                None,
                hinstance,
                None,
            ) else {
                return;
            };
            if catcher.0.is_null() {
                return;
            }
            let _ = SetWindowDisplayAffinity(catcher, WDA_EXCLUDEFROMCAPTURE);
            // Alpha=1 keeps the entire virtual screen visually clear while capturing mouse clicks.
            let _ = SetLayeredWindowAttributes(catcher, COLORREF(0), 1, LWA_ALPHA);

            let Ok(preview) = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("BUADiveNotePreviewClass"),
                w!("BUA Dive Place Text Preview"),
                WS_POPUP,
                0,
                0,
                16,
                16,
                None,
                None,
                hinstance,
                None,
            ) else {
                let _ = DestroyWindow(catcher);
                return;
            };
            let _ = SetWindowDisplayAffinity(preview, WDA_EXCLUDEFROMCAPTURE);

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let mon = MonitorBinding::from_physical_point(pt.x, pt.y);
            let backing = mon.scale.clamp(1.0, 2.5);
            let style = self.default_style;
            if let Some(pm) = render_picker_preview(style, self.scale, backing) {
                let (px, py) = place_preview_near_cursor(
                    (pt.x, pt.y),
                    (pm.width() as i32, pm.height() as i32),
                    mon.monitor_rect,
                );
                present_layered(preview, px, py, &pm, 1.0);
            }
            let _ = ShowWindow(catcher, SW_SHOW);
            let _ = ShowWindow(preview, SW_SHOWNOACTIVATE);
            let _ = SetWindowPos(
                preview,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            let _ = SetForegroundWindow(catcher);
            let _ = SetFocus(catcher);

            self.picker = Some(PickerState {
                catcher,
                preview,
                style,
                backing,
            });
        }
    }

    fn update_picker_preview(&mut self, screen_x: i32, screen_y: i32) {
        let Some(picker) = self.picker.as_mut() else {
            return;
        };
        let mon = MonitorBinding::from_physical_point(screen_x, screen_y);
        picker.backing = mon.scale.clamp(1.0, 2.5);
        if let Some(pm) = render_picker_preview(picker.style, self.scale, picker.backing) {
            let (px, py) = place_preview_near_cursor(
                (screen_x, screen_y),
                (pm.width() as i32, pm.height() as i32),
                mon.monitor_rect,
            );
            present_layered(picker.preview, px, py, &pm, 1.0);
            unsafe {
                let _ = SetWindowPos(
                    picker.preview,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }

    fn close_picker(&mut self) {
        if let Some(picker) = self.picker.take() {
            unsafe {
                let _ = DestroyWindow(picker.preview);
                let _ = DestroyWindow(picker.catcher);
            }
        }
    }
}

fn loword_i32(lp: LPARAM) -> i32 {
    (lp.0 as u32 & 0xffff) as i16 as i32
}

fn hiword_i32(lp: LPARAM) -> i32 {
    ((lp.0 as u32 >> 16) & 0xffff) as i16 as i32
}

fn cursor_screen_pos() -> (i32, i32) {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    (pt.x, pt.y)
}

unsafe extern "system" fn ctrl_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_WAKE_NOTES => {
            drain_commands();
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_ESC_ID => {
            let esc = unsafe { (GetAsyncKeyState(VK_ESCAPE.0 as i32) as u16 & 0x8000) != 0 };
            if esc && !crate::is_synthetic_escape_active() {
                MANAGER.with_borrow_mut(|slot| {
                    let Some(mgr) = slot.as_mut() else { return };
                    if mgr.picker.is_some() {
                        mgr.close_picker();
                    } else {
                        mgr.remove_kind(NoteKind::AnswerPopup);
                    }
                    mgr.sync_active_state();
                });
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

unsafe extern "system" fn preview_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

unsafe extern "system" fn picker_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_SETCURSOR => {
            unsafe {
                if let Ok(cur) = LoadCursorW(None, IDC_CROSS) {
                    SetCursor(cur);
                }
            }
            LRESULT(1)
        }
        WM_MOUSEMOVE => {
            let (sx, sy) = cursor_screen_pos();
            MANAGER.with_borrow_mut(|slot| {
                if let Some(mgr) = slot.as_mut() {
                    mgr.update_picker_preview(sx, sy);
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (sx, sy) = cursor_screen_pos();
            MANAGER.with_borrow_mut(|slot| {
                let Some(mgr) = slot.as_mut() else { return };
                let style = mgr.picker.as_ref().map_or(mgr.default_style, |p| p.style);
                mgr.close_picker();
                mgr.spawn_placed_label(sx, sy, String::new(), style, true);
                mgr.sync_active_state();
            });
            LRESULT(0)
        }
        WM_RBUTTONDOWN | WM_CANCELMODE => {
            MANAGER.with_borrow_mut(|slot| {
                if let Some(mgr) = slot.as_mut() {
                    mgr.close_picker();
                    mgr.sync_active_state();
                }
            });
            LRESULT(0)
        }
        WM_KEYDOWN if wparam.0 == VK_ESCAPE.0 as usize => {
            MANAGER.with_borrow_mut(|slot| {
                if let Some(mgr) = slot.as_mut() {
                    mgr.close_picker();
                    mgr.sync_active_state();
                }
            });
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

unsafe extern "system" fn note_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let key = hwnd.0 as isize;
    match msg {
        WM_MOUSEACTIVATE => {
            let should_activate = MANAGER.with_borrow(|slot| {
                let Some(mgr) = slot.as_ref() else { return false };
                let Some(entry) = mgr.notes.get(&key) else { return false };
                if entry.note.kind != NoteKind::PlacedLabel {
                    return false;
                }
                let (sx, sy) = cursor_screen_pos();
                let mut rect = RECT::default();
                unsafe {
                    let _ = GetWindowRect(hwnd, &mut rect);
                }
                let hit = entry.layout.hit_test((sx - rect.left) as f32, (sy - rect.top) as f32);
                hit == HitTarget::Body
            });
            LRESULT(if should_activate {
                MA_ACTIVATE as isize
            } else {
                MA_NOACTIVATE as isize
            })
        }
        WM_SETCURSOR => {
            let cursor = MANAGER.with_borrow(|slot| {
                let Some(mgr) = slot.as_ref() else {
                    return IDC_ARROW;
                };
                let Some(entry) = mgr.notes.get(&key) else {
                    return IDC_ARROW;
                };
                if entry.drag.as_ref().is_some_and(|d| d.dragging) {
                    return IDC_SIZEALL;
                }
                match entry.note.hovered {
                    Some(HitTarget::Close | HitTarget::Theme(_) | HitTarget::SizeDown | HitTarget::SizeUp) => {
                        IDC_HAND
                    }
                    Some(HitTarget::HeaderDrag) => IDC_SIZEALL,
                    Some(HitTarget::Body) if entry.note.kind == NoteKind::PlacedLabel => IDC_IBEAM,
                    Some(HitTarget::Body) => IDC_SIZEALL,
                    _ => IDC_ARROW,
                }
            });
            unsafe {
                if let Ok(cur) = LoadCursorW(None, cursor) {
                    SetCursor(cur);
                }
            }
            LRESULT(1)
        }
        WM_LBUTTONDOWN => {
            let lx = loword_i32(lparam) as f32;
            let ly = hiword_i32(lparam) as f32;
            let screen = cursor_screen_pos();
            MANAGER.with_borrow_mut(|slot| {
                let Some(mgr) = slot.as_mut() else { return };
                let Some(entry) = mgr.notes.get_mut(&key) else { return };
                let hit = entry.layout.hit_test(lx, ly);
                if hit == HitTarget::Outside {
                    return;
                }
                entry.drag = Some(DragState {
                    press_hit: hit,
                    press_screen: screen,
                    start_origin: (entry.note.x, entry.note.y),
                    dragging: false,
                });
                unsafe {
                    SetCapture(hwnd);
                }
            });
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let lx = loword_i32(lparam) as f32;
            let ly = hiword_i32(lparam) as f32;
            let screen = cursor_screen_pos();
            MANAGER.with_borrow_mut(|slot| {
                let Some(mgr) = slot.as_mut() else { return };
                let Some(entry) = mgr.notes.get_mut(&key) else { return };

                if let Some(drag) = entry.drag.as_mut() {
                    if matches!(drag.press_hit, HitTarget::HeaderDrag | HitTarget::Body) {
                        let dx = screen.0 - drag.press_screen.0;
                        let dy = screen.1 - drag.press_screen.1;
                        if drag.dragging || dx.abs().max(dy.abs()) >= DRAG_THRESHOLD_PX {
                            drag.dragging = true;
                            let mon = MonitorBinding::from_physical_point(screen.0, screen.1);
                            let (nx, ny) = clamp_origin(
                                drag.start_origin.0 + dx,
                                drag.start_origin.1 + dy,
                                (entry.layout.width, entry.layout.height),
                                mon.monitor_rect,
                            );
                            if (nx, ny) != (entry.note.x, entry.note.y) {
                                entry.note.x = nx;
                                entry.note.y = ny;
                                unsafe {
                                    let _ = SetWindowPos(
                                        entry.hwnd,
                                        HWND_TOPMOST,
                                        nx,
                                        ny,
                                        0,
                                        0,
                                        SWP_NOSIZE | SWP_NOACTIVATE,
                                    );
                                }
                            }
                            return;
                        }
                    }
                }

                if !entry.tracking_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    unsafe {
                        let _ = TrackMouseEvent(&mut tme);
                    }
                    entry.tracking_mouse = true;
                }
                let hit = entry.layout.hit_test(lx, ly);
                let next_hover = (hit != HitTarget::Outside).then_some(hit);
                if entry.note.hovered != next_hover {
                    entry.note.hovered = next_hover;
                    mgr.rerender_note(key, false);
                }
            });
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            MANAGER.with_borrow_mut(|slot| {
                let Some(mgr) = slot.as_mut() else { return };
                let Some(entry) = mgr.notes.get_mut(&key) else { return };
                entry.tracking_mouse = false;
                if entry.note.hovered.take().is_some() {
                    mgr.rerender_note(key, false);
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let lx = loword_i32(lparam) as f32;
            let ly = hiword_i32(lparam) as f32;
            unsafe {
                let _ = ReleaseCapture();
            }
            MANAGER.with_borrow_mut(|slot| {
                let Some(mgr) = slot.as_mut() else { return };
                let Some(entry) = mgr.notes.get_mut(&key) else { return };
                let Some(drag) = entry.drag.take() else { return };
                if drag.dragging {
                    // Re-render once on drop in case the user dragged onto a different DPI monitor.
                    mgr.rerender_note(key, true);
                    return;
                }
                let release_hit = entry.layout.hit_test(lx, ly);
                if release_hit != drag.press_hit {
                    return;
                }
                match release_hit {
                    HitTarget::Close => {
                        mgr.destroy_note(key);
                        mgr.sync_active_state();
                    }
                    HitTarget::Theme(idx) => {
                        if let Some(theme) = NoteTheme::from_index(idx) {
                            entry.note.style.theme = theme;
                            if entry.note.kind == NoteKind::PlacedLabel {
                                mgr.default_style.theme = theme;
                            }
                            mgr.rerender_note(key, false);
                        }
                    }
                    HitTarget::SizeDown => {
                        let next = entry.note.style.size.smaller();
                        if next != entry.note.style.size {
                            entry.note.style.size = next;
                            if entry.note.kind == NoteKind::PlacedLabel {
                                mgr.default_style.size = next;
                            }
                            mgr.rerender_note(key, true);
                        }
                    }
                    HitTarget::SizeUp => {
                        let next = entry.note.style.size.larger();
                        if next != entry.note.style.size {
                            entry.note.style.size = next;
                            if entry.note.kind == NoteKind::PlacedLabel {
                                mgr.default_style.size = next;
                            }
                            mgr.rerender_note(key, true);
                        }
                    }
                    HitTarget::Body => {
                        if entry.note.kind == NoteKind::PlacedLabel && !entry.note.editing {
                            mgr.set_note_editing(key, true);
                        }
                    }
                    HitTarget::HeaderDrag | HitTarget::Outside => {}
                }
            });
            LRESULT(0)
        }
        WM_CANCELMODE | WM_CAPTURECHANGED => {
            MANAGER.with_borrow_mut(|slot| {
                if let Some(entry) = slot.as_mut().and_then(|m| m.notes.get_mut(&key)) {
                    entry.drag = None;
                }
            });
            LRESULT(0)
        }
        WM_CHAR => {
            let code = wparam.0 as u32;
            if let Some(ch) = char::from_u32(code) {
                if !ch.is_control() {
                    MANAGER.with_borrow_mut(|slot| {
                        let Some(mgr) = slot.as_mut() else { return };
                        let changed = mgr
                            .notes
                            .get_mut(&key)
                            .is_some_and(|e| e.note.editing && e.note.insert_char(ch));
                        if changed {
                            mgr.rerender_note(key, true);
                        }
                    });
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            let ctrl = unsafe { (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0 };
            let shift = unsafe { (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 };
            MANAGER.with_borrow_mut(|slot| {
                let Some(mgr) = slot.as_mut() else { return };
                let Some(entry) = mgr.notes.get_mut(&key) else { return };
                if !entry.note.editing {
                    if vk == VK_ESCAPE.0 && entry.note.kind == NoteKind::AnswerPopup {
                        mgr.destroy_note(key);
                        mgr.sync_active_state();
                    }
                    return;
                }
                let changed = if ctrl && vk == b'V' as u16 {
                    matches!(
                        crate::clipboard_read(MAX_NOTE_CHARS),
                        Ok(crate::ClipboardContent::Text(t)) if entry.note.insert_str(&t)
                    )
                } else {
                    match vk {
                        v if v == VK_BACK.0 => entry.note.backspace(),
                        v if v == VK_DELETE.0 => entry.note.delete_forward(),
                        v if v == VK_LEFT.0 => entry.note.move_left(),
                        v if v == VK_RIGHT.0 => entry.note.move_right(),
                        v if v == VK_HOME.0 => entry.note.move_home(),
                        v if v == VK_END.0 => entry.note.move_end(),
                        v if v == VK_RETURN.0 && shift => entry.note.insert_char('\n'),
                        v if v == VK_RETURN.0 || v == VK_ESCAPE.0 => {
                            mgr.set_note_editing(key, false);
                            mgr.sync_active_state();
                            return;
                        }
                        _ => false,
                    }
                };
                if changed {
                    mgr.rerender_note(key, true);
                }
            });
            LRESULT(0)
        }
        WM_KILLFOCUS => {
            MANAGER.with_borrow_mut(|slot| {
                let Some(mgr) = slot.as_mut() else { return };
                if mgr.notes.get(&key).is_some_and(|e| e.note.editing) {
                    mgr.set_note_editing(key, false);
                    mgr.sync_active_state();
                }
            });
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn present_layered(hwnd: HWND, screen_x: i32, screen_y: i32, pixmap: &Pixmap, opacity: f32) {
    let w = pixmap.width() as i32;
    let h = pixmap.height() as i32;
    if w <= 0 || h <= 0 {
        return;
    }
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
        if bits_ptr.is_null() {
            let _ = DeleteObject(hbmp);
            let _ = DeleteDC(mem_dc);
            return;
        }
        let src = pixmap.data();
        let dst = std::slice::from_raw_parts_mut(bits_ptr as *mut u8, (w * h * 4) as usize);
        for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = s[3];
        }
        let old = SelectObject(mem_dc, hbmp);
        let dst_pt = POINT {
            x: screen_x,
            y: screen_y,
        };
        let size = SIZE { cx: w, cy: h };
        let src_pt = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: (255.0 * opacity).round() as u8,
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
        let _ = SelectObject(mem_dc, old);
        let _ = DeleteObject(hbmp);
        let _ = DeleteDC(mem_dc);
    }
}
