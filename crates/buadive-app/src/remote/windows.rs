//! Keeps the display awake with a power request, and tells a dark display from a locked session.
use std::{
    ffi::c_void,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    sync::{
        Once,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::{ERROR_SUCCESS, HANDLE},
        System::{
            Power::{
                DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, POWERBROADCAST_SETTING, PowerClearRequest, PowerCreateRequest,
                PowerRequestDisplayRequired, PowerRequestSystemRequired, PowerSetRequest, PowerSettingRegisterNotification,
            },
            RemoteDesktop::{
                WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK, WTSFreeMemory, WTSINFOEXW,
                WTSQuerySessionInformationW, WTSSessionInfoEx,
            },
            Threading::{POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0},
        },
        UI::{
            Input::KeyboardAndMouse::{INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT, SendInput},
            WindowsAndMessaging::DEVICE_NOTIFY_CALLBACK,
        },
    },
    core::{GUID, HSTRING, PWSTR},
};

pub(super) use buadive_uia::window_under;

/// Reports when the display turns on, dims or turns off.
const GUID_CONSOLE_DISPLAY_STATE: GUID = GUID::from_u128(0x6fe69556_704a_47a0_8f24_c28d936fda47);
const DISPLAY_OFF: u32 = 0;
const NOT_REPORTED: u32 = u32::MAX;

static DISPLAY: AtomicU32 = AtomicU32::new(NOT_REPORTED);

/// Whether the session is locked. Unclear answers count as unlocked, and input then fails by itself.
pub(super) fn at_login_window() -> bool {
    let (mut buffer, mut size) = (PWSTR::null(), 0);
    unsafe {
        let asked = WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &mut buffer,
            &mut size,
        );
        if asked.is_err() || buffer.is_null() {
            return false;
        }
        let info = buffer.0.cast::<WTSINFOEXW>();
        let locked = size as usize >= size_of::<WTSINFOEXW>()
            && (*info).Level == 1
            && (*info).Data.WTSInfoExLevel1.SessionFlags as u32 == WTS_SESSIONSTATE_LOCK;
        WTSFreeMemory(buffer.0.cast());
        locked
    }
}

pub(super) fn display_asleep() -> bool {
    static WATCH: Once = Once::new();
    WATCH.call_once(|| {
        if !watch_display() {
            return tracing::warn!("Could not watch the display");
        }
        // The current state arrives right after registering.
        for _ in 0..20 {
            if DISPLAY.load(Ordering::SeqCst) != NOT_REPORTED {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    DISPLAY.load(Ordering::SeqCst) == DISPLAY_OFF
}

/// Lasts as long as the process does.
fn watch_display() -> bool {
    unsafe extern "system" fn changed(_: *const c_void, _: u32, setting: *const c_void) -> u32 {
        // SAFETY: Windows passes a setting that stays valid during the call.
        if let Some(setting) = unsafe { setting.cast::<POWERBROADCAST_SETTING>().as_ref() } {
            if setting.PowerSetting == GUID_CONSOLE_DISPLAY_STATE {
                DISPLAY.store(setting.Data[0].into(), Ordering::SeqCst);
            }
        }
        0
    }
    let to = Box::leak(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
        Callback: Some(changed),
        Context: std::ptr::null_mut(),
    }));
    let mut registration = std::ptr::null_mut();
    unsafe {
        PowerSettingRegisterNotification(
            &GUID_CONSOLE_DISPLAY_STATE,
            DEVICE_NOTIFY_CALLBACK,
            HANDLE(std::ptr::from_mut(to).cast()),
            &mut registration,
        ) == ERROR_SUCCESS
    }
}

/// Lights a dark display, then holds it on for a while.
pub(super) fn keep_awake(seconds: u32) {
    if display_asleep() {
        nudge_pointer();
    }
    let held = StayAwake::start();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(seconds.into())).await;
        drop(held);
    });
}

/// A power request keeps a display on but can't light a dark one. Input does.
fn nudge_pointer() {
    let step = |dx| INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dwFlags: MOUSEEVENTF_MOVE, ..Default::default() } },
    };
    unsafe { SendInput(&[step(1), step(-1)], size_of::<INPUT>() as i32) };
}

/// Holds the display and the computer on until it is dropped. Windows also ends the request with
/// the process.
pub(super) struct StayAwake(Option<OwnedHandle>);

impl StayAwake {
    pub(super) fn start() -> Self {
        let reason = HSTRING::from("A phone is using BUA Dive");
        let context = REASON_CONTEXT {
            Version: 0,
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 { SimpleReasonString: PWSTR(reason.as_ptr().cast_mut()) },
        };
        unsafe {
            let request = match PowerCreateRequest(&context) {
                Ok(request) => request,
                Err(e) => {
                    tracing::warn!("Could not keep the display on: {e}");
                    return Self(None);
                }
            };
            let held = OwnedHandle::from_raw_handle(request.0);
            for kind in [PowerRequestDisplayRequired, PowerRequestSystemRequired] {
                if let Err(e) = PowerSetRequest(request, kind) {
                    tracing::warn!("Could not keep the display on: {e}");
                }
            }
            Self(Some(held))
        }
    }
}

impl Drop for StayAwake {
    fn drop(&mut self) {
        let Some(held) = &self.0 else { return };
        for kind in [PowerRequestDisplayRequired, PowerRequestSystemRequired] {
            let _ = unsafe { PowerClearRequest(HANDLE(held.as_raw_handle()), kind) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_display_state_arrives() {
        display_asleep();
        assert_ne!(DISPLAY.load(Ordering::SeqCst), NOT_REPORTED);
    }

    #[test]
    fn power_requests_start_and_end() {
        let held = StayAwake::start();
        let request = HANDLE(held.0.as_ref().unwrap().as_raw_handle());
        unsafe {
            PowerClearRequest(request, PowerRequestSystemRequired).unwrap();
            PowerSetRequest(request, PowerRequestSystemRequired).unwrap();
        }
    }

    #[test]
    fn the_window_under_a_point_is_found() {
        // The desktop itself counts, so there is one wherever a display is.
        assert!(window_under(5, 5).is_some_and(|w| w.hwnd != 0));
        assert!(window_under(-30_000, -30_000).is_none());
    }
}
