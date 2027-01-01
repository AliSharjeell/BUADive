use buadive_agent::clarification::{ClarificationMode, ClarificationRequest};
use buadive_core::SteeringHub;
use buadive_voice::VoiceEngine;

/// The question surface is separate from irreversible-action confirmation.
/// This first implementation is native Windows; other platforms fail closed.
#[cfg(not(windows))]
pub fn ask(
    _request: &ClarificationRequest,
    _voice: VoiceEngine,
    _hub: SteeringHub,
    _generation: u64,
) -> Option<String> {
    None
}

#[cfg(windows)]
pub fn ask(
    request: &ClarificationRequest,
    voice: VoiceEngine,
    hub: SteeringHub,
    generation: u64,
) -> Option<String> {
    native::ask(request, voice, hub, generation)
}

#[cfg(windows)]
mod native {
    use super::*;
    use std::{cell::RefCell, sync::OnceLock};
    use windows::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        Graphics::Gdi::{DEFAULT_GUI_FONT, GetStockObject},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE},
            WindowsAndMessaging::*,
        },
    };
    use windows::core::{PCWSTR, w};

    const SUBMIT: usize = 10;
    const CANCEL: usize = 11;
    const RECORD: usize = 12;
    const FIRST_OPTION: usize = 100;
    const TIMER: usize = 0xC1A2;
    const WIDTH: i32 = 490;

    struct State {
        request: ClarificationRequest,
        voice: VoiceEngine,
        hub: SteeringHub,
        generation: u64,
        edit: HWND,
        record_button: HWND,
        recording: bool,
        finishing: bool,
        started_mic: bool,
        heard: String,
        answer: Option<String>,
        last_foreground: HWND,
    }
    thread_local! {
        static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    }
    static REGISTERED: OnceLock<bool> = OnceLock::new();

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// The caller owns a real topmost window. Native children consume only
    /// clicks on the card; outside clicks remain available for manual takeover.
    unsafe fn control(
        parent: HWND,
        class: PCWSTR,
        text: &str,
        style: WINDOW_STYLE,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        id: usize,
    ) -> Option<HWND> {
        let text = wide(text);
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                PCWSTR(text.as_ptr()),
                WS_CHILD | WS_VISIBLE | style,
                x,
                y,
                w,
                h,
                parent,
                HMENU(id as *mut std::ffi::c_void),
                GetModuleHandleW(None).ok()?,
                None,
            )
            .ok()?
        };
        unsafe {
            let font = GetStockObject(DEFAULT_GUI_FONT);
            SendMessageW(hwnd, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
        }
        Some(hwnd)
    }

    unsafe fn set_text(hwnd: HWND, text: &str) {
        let value = wide(text);
        let _ = unsafe { SetWindowTextW(hwnd, PCWSTR(value.as_ptr())) };
    }

    unsafe fn read_text(hwnd: HWND) -> String {
        if hwnd.0.is_null() {
            return String::new();
        }
        let len = unsafe { GetWindowTextLengthW(hwnd) }.clamp(0, 8000);
        let mut buf = vec![0u16; len as usize + 1];
        let count = unsafe { GetWindowTextW(hwnd, &mut buf) }.max(0) as usize;
        String::from_utf16_lossy(&buf[..count])
    }

    unsafe extern "system" fn window_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_COMMAND => {
                let id = wparam.0 & 0xffff;
                if id == CANCEL {
                    let _ = unsafe { DestroyWindow(hwnd) };
                    return LRESULT(0);
                }
                if id == RECORD {
                    let label = STATE.with(|slot| {
                        let mut slot = slot.borrow_mut();
                        let state = slot.as_mut()?;
                        if !state.voice.ui_state().ready {
                            return None;
                        }
                        state.recording = !state.recording;
                        if state.recording {
                            state.voice.set_confirm_intercept(true);
                            state.heard.clear();
                            state.finishing = false;
                            if !state.voice.is_listening() {
                                state.voice.start_listening();
                                state.started_mic = true;
                            }
                        } else if state.started_mic {
                            // Finish captures the tail; the text remains editable and
                            // the person must explicitly submit it.
                            state.voice.finish_listening();
                            state.finishing = true;
                        }
                        Some((state.record_button, state.recording))
                    });
                    if let Some((button, recording)) = label {
                        unsafe {
                            set_text(
                                button,
                                if recording {
                                    "Stop recording"
                                } else {
                                    "Record answer"
                                },
                            )
                        };
                    }
                    return LRESULT(0);
                }
                if id == SUBMIT || (FIRST_OPTION..FIRST_OPTION + 4).contains(&id) {
                    let close = STATE.with(|slot| {
                        let mut slot = slot.borrow_mut();
                        let Some(state) = slot.as_mut() else {
                            return false;
                        };
                        let value = if id == SUBMIT {
                            let text = unsafe { read_text(state.edit) };
                            if text.trim().is_empty()
                                && state.request.mode == ClarificationMode::ManualTakeover
                            {
                                "I completed the manual step; please inspect the current screen."
                                    .to_owned()
                            } else {
                                text
                            }
                        } else {
                            state
                                .request
                                .options
                                .get(id - FIRST_OPTION)
                                .cloned()
                                .unwrap_or_default()
                        };
                        state.answer = state.request.answer(&value);
                        state.answer.is_some()
                    });
                    if close {
                        let _ = unsafe { DestroyWindow(hwnd) };
                    }
                    return LRESULT(0);
                }
                // Do not borrow STATE for edit-control change notifications.
                LRESULT(0)
            }
            WM_TIMER => {
                let (close, update) = STATE.with(|slot| {
                    let mut slot = slot.borrow_mut();
                    let Some(state) = slot.as_mut() else {
                        return (true, None);
                    };
                    let foreground = unsafe { GetForegroundWindow() };
                    if foreground != hwnd && !foreground.0.is_null() {
                        state.last_foreground = foreground;
                    }
                    let esc =
                        unsafe { (GetAsyncKeyState(VK_ESCAPE.0 as i32) as u16) & 0x8000 != 0 };
                    if esc
                        || state.hub.is_cancelled()
                        || state.hub.intent_generation() != state.generation
                    {
                        state.answer = None;
                        return (true, None);
                    }
                    if state.recording || state.finishing {
                        let heard = state.voice.confirm_transcript();
                        if state.finishing && !state.voice.is_listening() {
                            state.finishing = false;
                        }
                        if !heard.trim().is_empty() && heard != state.heard {
                            state.heard = heard.clone();
                            return (false, Some((state.edit, heard)));
                        }
                    }
                    (false, None)
                });
                if let Some((edit, heard)) = update {
                    unsafe { set_text(edit, &heard) };
                }
                if close {
                    let _ = unsafe { DestroyWindow(hwnd) };
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                let _ = unsafe { DestroyWindow(hwnd) };
                LRESULT(0)
            }
            WM_DESTROY => {
                unsafe {
                    let _ = KillTimer(hwnd, TIMER);
                    if STATE.with(|slot| slot.borrow().is_some()) {
                        PostQuitMessage(0);
                    }
                }
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    pub fn ask(
        request: &ClarificationRequest,
        voice: VoiceEngine,
        hub: SteeringHub,
        generation: u64,
    ) -> Option<String> {
        if hub.is_cancelled() || hub.intent_generation() != generation {
            return None;
        }
        unsafe {
            let instance = GetModuleHandleW(None).ok()?;
            let class = w!("BUADiveClarificationCard");
            if !*REGISTERED.get_or_init(|| {
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(window_proc),
                    hInstance: instance.into(),
                    lpszClassName: class,
                    hbrBackground: windows::Win32::Graphics::Gdi::GetSysColorBrush(
                        windows::Win32::Graphics::Gdi::COLOR_WINDOW,
                    ),
                    ..Default::default()
                };
                RegisterClassW(&wc) != 0
            }) {
                return None;
            }
            let prior = GetForegroundWindow();
            let height = 306 + request.options.len() as i32 * 46;
            let x = (GetSystemMetrics(SM_CXSCREEN) - WIDTH) / 2;
            let y = (GetSystemMetrics(SM_CYSCREEN) - height) / 2;
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                class,
                w!("BUA Dive - clarification"),
                WS_CAPTION | WS_SYSMENU,
                x,
                y,
                WIDTH,
                height,
                None,
                None,
                instance,
                None,
            )
            .ok()?;
            let setup = (|| {
                control(
                    hwnd,
                    w!("STATIC"),
                    &request.question,
                    WINDOW_STYLE(0),
                    18,
                    12,
                    440,
                    104,
                    0,
                )?;
                let mut top = 120;
                for (i, option) in request.options.iter().enumerate() {
                    control(
                        hwnd,
                        w!("BUTTON"),
                        option,
                        WS_TABSTOP | WINDOW_STYLE(BS_MULTILINE as u32),
                        18,
                        top,
                        440,
                        40,
                        FIRST_OPTION + i,
                    )?;
                    top += 46;
                }
                let manual = request.mode == ClarificationMode::ManualTakeover;
                let hint = if manual {
                    "Complete the step yourself, then click Continue. Do not share passwords or codes here."
                } else {
                    "Or type or record your own answer:"
                };
                control(
                    hwnd,
                    w!("STATIC"),
                    hint,
                    WINDOW_STYLE(0),
                    18,
                    top,
                    440,
                    32,
                    0,
                )?;
                top += 32;
                let (edit, record_button) = if manual {
                    // Manual takeover never collects credentials, codes or CAPTCHA solutions.
                    (HWND::default(), HWND::default())
                } else {
                    let edit = control(
                        hwnd,
                        w!("EDIT"),
                        "",
                        WS_TABSTOP | WS_BORDER | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                        18,
                        top,
                        440,
                        28,
                        1,
                    )?;
                    top += 44;
                    let record = control(
                        hwnd,
                        w!("BUTTON"),
                        "Record answer",
                        WS_TABSTOP,
                        18,
                        top,
                        142,
                        30,
                        RECORD,
                    )?;
                    (edit, record)
                };
                let submit = if request.mode == ClarificationMode::ManualTakeover {
                    "Continue"
                } else {
                    "Answer"
                };
                control(
                    hwnd,
                    w!("BUTTON"),
                    submit,
                    WS_TABSTOP,
                    174,
                    top,
                    138,
                    30,
                    SUBMIT,
                )?;
                control(
                    hwnd,
                    w!("BUTTON"),
                    "Cancel",
                    WS_TABSTOP,
                    326,
                    top,
                    132,
                    30,
                    CANCEL,
                )?;
                Some((edit, record_button))
            })();
            let Some((edit, record_button)) = setup else {
                let _ = DestroyWindow(hwnd);
                return None;
            };
            // Intercept speech during the question so it cannot start another task.
            voice.set_confirm_intercept(true);
            STATE.with(|slot| {
                *slot.borrow_mut() = Some(State {
                    request: request.clone(),
                    voice: voice.clone(),
                    generation,
                    hub,
                    edit,
                    record_button,
                    recording: false,
                    finishing: false,
                    started_mic: false,
                    heard: String::new(),
                    answer: None,
                    last_foreground: prior,
                });
            });
            buadive_cursor::set_confirm_dialog_hwnd(hwnd.0 as isize);
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetTimer(hwnd, TIMER, 80, None);
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                // Standard dialog keyboard navigation (Tab and Shift+Tab).
                if !IsDialogMessageW(hwnd, &msg).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            buadive_cursor::set_confirm_dialog_hwnd(0);
            let state = STATE.with(|slot| slot.borrow_mut().take())?;
            if state.started_mic {
                voice.stop_listening();
            }
            voice.set_confirm_intercept(false);
            if !state.last_foreground.0.is_null() {
                let _ = SetForegroundWindow(state.last_foreground);
            }
            state.answer
        }
    }
}
