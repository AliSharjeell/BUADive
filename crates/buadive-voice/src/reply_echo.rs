//! Whether a reply read aloud can come back through the microphone. BUA stops taking commands
//! while it talks only when it can, so a correction doesn't have to wait for it to finish.

/// What the microphone hears of the reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReplyEcho {
    /// Nothing: headphones, or a microphone that already takes it out before it reaches BUA.
    None,
    /// Mostly nothing: the driver's echo cancellation is on, and what slips through is checked
    /// against the words being spoken.
    #[cfg_attr(not(windows), allow(dead_code))]
    Cancelled,
    /// The reply itself, so nothing heard while it plays can be trusted.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    Audible,
}

/// What the microphone `name` will hear of a reply played on the default output. `raw` is the
/// sound without the driver's effects, which also turns its echo cancellation off.
#[cfg(windows)]
pub(crate) fn detect(name: &str, raw: bool) -> ReplyEcho {
    // COM is per thread, and the voice thread's is cpal's, so ask from a thread of our own.
    std::thread::scope(|scope| scope.spawn(|| windows_detect::run(name, raw)).join())
        .ok()
        .and_then(|result| result.map_err(|e| tracing::debug!("Echo check failed: {e:#}")).ok())
        .unwrap_or(ReplyEcho::Audible)
}

/// macOS voice processing takes the reply out of the microphone (see `echo.rs`).
#[cfg(target_os = "macos")]
pub(crate) fn detect(_name: &str, _raw: bool) -> ReplyEcho {
    ReplyEcho::None
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(crate) fn detect(_name: &str, _raw: bool) -> ReplyEcho {
    ReplyEcho::Audible
}

#[cfg(windows)]
mod windows_detect {
    use super::ReplyEcho;
    use anyhow::Result;
    use windows::{
        core::GUID,
        Win32::{
            Media::Audio::{
                eConsole, eRender, Headphones, Headset, IAudioClient, IAudioEffectsManager, IMMDeviceEnumerator,
                MMDeviceEnumerator, PKEY_AudioEndpoint_FormFactor, AUDCLNT_SHAREMODE_SHARED, AUDIO_EFFECT,
                AUDIO_EFFECT_STATE_ON,
            },
            System::Com::{
                CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
                STGM_READ,
            },
        },
    };

    /// `AUDIO_EFFECT_TYPE_ACOUSTIC_ECHO_CANCELLATION` from ksmedia.h.
    const ECHO_CANCELLATION: GUID = GUID::from_u128(0x6f64adbe_8211_11e2_8c70_2c27d7f001fa);

    pub(super) fn run(name: &str, raw: bool) -> Result<ReplyEcho> {
        // SAFETY: this thread is new, and every COM object is dropped before it uninitializes.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            let found = check(name, raw);
            CoUninitialize();
            found
        }
    }

    unsafe fn check(name: &str, raw: bool) -> Result<ReplyEcho> {
        unsafe {
            let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let output = all.GetDefaultAudioEndpoint(eRender, eConsole)?;
            let form = output.OpenPropertyStore(STGM_READ)?.GetValue(&PKEY_AudioEndpoint_FormFactor)?;
            let form = u32::try_from(&form)? as i32;
            if form == Headphones.0 || form == Headset.0 {
                return Ok(ReplyEcho::None);
            }
            if raw {
                return Ok(ReplyEcho::Audible);
            }
            // Set up like cpal's stream (no category), so the effects are the ones it will get.
            let client: IAudioClient = crate::raw_mic::find(name)?.Activate(CLSCTX_ALL, None)?;
            let format = client.GetMixFormat()?;
            let ready = client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 1_000_000, 0, format, None);
            CoTaskMemFree(Some(format.cast_const().cast()));
            ready?;
            let effects: IAudioEffectsManager = client.GetService()?;
            let (mut list, mut count) = (std::ptr::null_mut::<AUDIO_EFFECT>(), 0u32);
            effects.GetAudioEffects(&mut list, &mut count)?;
            let cancels = !list.is_null()
                && std::slice::from_raw_parts(list, count as usize)
                    .iter()
                    .any(|e| e.id == ECHO_CANCELLATION && e.state == AUDIO_EFFECT_STATE_ON);
            CoTaskMemFree(Some(list.cast_const().cast()));
            Ok(if cancels { ReplyEcho::Cancelled } else { ReplyEcho::Audible })
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    #[ignore = "prints what this PC's microphones hear of a reply"]
    fn what_this_pc_hears_of_a_reply() {
        for name in crate::list_input_devices() {
            println!("{name}: {:?}, without driver effects {:?}", super::detect(&name, false), super::detect(&name, true));
        }
    }
}
