//! Optional speech for replies and macOS action acknowledgments.
//! On Windows, replies the English voice can't read use a voice installed in Windows instead.
#[cfg(windows)]
use crate::install::piper;
use anyhow::{Result, anyhow, ensure};
use buadive_core::VoiceConfig;
#[cfg(windows)]
use buadive_core::SpeechOutput;
#[cfg(windows)]
use buadive_voice::windows_voice;
use buadive_voice::{SpeechFeedbackGuard, VoiceEngine};
#[cfg(windows)]
use std::path::Path;
use std::{process::Stdio, time::Duration};
#[cfg(target_os = "macos")]
use std::sync::{Arc, OnceLock};
#[cfg(target_os = "macos")]
use buadive_core::{AppConfig, VoiceFeedbackMode};
#[cfg(target_os = "macos")]
use parking_lot::RwLock;
#[cfg(windows)]
use tokio::{io::AsyncReadExt, sync::mpsc};
use tokio::{io::AsyncWriteExt, sync::watch};

#[cfg(target_os = "macos")]
mod action_voice;

#[cfg(all(test, target_os = "macos"))]
mod echo_probe;

/// A single consumer owns the speaker. A new request supersedes the previous answer.
#[derive(Clone)]
pub struct Speaker {
    #[cfg(target_os = "macos")]
    pending: watch::Sender<Option<String>>,
    #[cfg(windows)]
    pending: watch::Sender<Option<SpeechRequest>>,
    #[cfg(target_os = "macos")]
    actions: watch::Sender<Option<String>>,
    #[cfg(target_os = "macos")]
    config: Arc<RwLock<AppConfig>>,
    guard: SpeechFeedbackGuard,
}

#[cfg(windows)]
#[derive(Clone)]
struct SpeechRequest {
    text: String,
    config: VoiceConfig,
}

impl Speaker {
    pub fn start(
        rt: &tokio::runtime::Runtime,
        voice: VoiceEngine,
        #[cfg(target_os = "macos")] config: Arc<RwLock<AppConfig>>,
    ) -> Self {
        #[cfg(target_os = "macos")]
        let (pending, mut requests) = watch::channel::<Option<String>>(None);
        #[cfg(windows)]
        let (pending, mut requests) = watch::channel::<Option<SpeechRequest>>(None);
        #[cfg(target_os = "macos")]
        let (actions, mut action_requests) = watch::channel::<Option<String>>(None);
        let guard = voice.speech_guard().clone();
        #[cfg(target_os = "macos")]
        warm_action_voice(rt.handle(), &voice, &config);
        #[cfg(target_os = "macos")]
        let live_config = Arc::clone(&config);
        rt.spawn(async move {
            loop {
                #[cfg(target_os = "macos")]
                let (selected, action) = tokio::select! {
                    biased;
                    result = action_requests.changed() => (result.map(|_| &mut action_requests), true),
                    result = requests.changed() => (result.map(|_| &mut requests), false),
                };
                #[cfg(windows)]
                let selected = requests.changed().await.map(|_| &mut requests);
                let Ok(selected) = selected else { break };
                let Some(request) = selected.borrow_and_update().clone() else {
                    continue;
                };
                #[cfg(target_os = "macos")]
                if !mac_output_enabled(&live_config, action) {
                    continue;
                }
                #[cfg(target_os = "macos")]
                let text = &request;
                #[cfg(windows)]
                let text = &request.text;
                let guard = voice.speech_guard();
                #[cfg(windows)]
                let Ok(dir) = piper::directory() else {
                    continue;
                };
                #[cfg(windows)]
                let selected_voice = request.config.selected_speech_voice();
                // Piper's English voice skips Hebrew, Arabic and Russian letters.
                #[cfg(windows)]
                let language = windows_voice::language_of(text);
                // ElevenLabs Flash reads Arabic and Russian but not Hebrew.
                #[cfg(windows)]
                let cloud = request.config.speech_output == SpeechOutput::ElevenLabs && language != Some("he");
                #[cfg(windows)]
                if cloud
                    && (request.config.elevenlabs_api_key.trim().is_empty()
                        || request.config.elevenlabs_voice_id.trim().is_empty())
                {
                    continue;
                }
                #[cfg(windows)]
                let mut use_windows_voice = false;
                #[cfg(windows)]
                let readable = match language {
                    _ if cloud => text.clone(),
                    Some(language) => {
                        if !windows_voice::spoken_languages().iter().any(|l| l == language) {
                            tracing::info!("No Windows voice can read this reply ({language})");
                            continue;
                        }
                        use_windows_voice = true;
                        windows_voice::readable(text)
                    }
                    None if selected_voice.is_some_and(windows_voice::has_voice) => {
                        use_windows_voice = true;
                        windows_voice::readable(text)
                    }
                    None if piper::ready(&dir) => text.clone(),
                    None => continue,
                };
                #[cfg(windows)]
                let text = &readable;
                let Some(spoken) = guard.begin_utterance(text, 0) else {
                    continue;
                };
                // A new task may have replaced the reply during the disk checks.
                if selected.has_changed().unwrap_or(true) {
                    guard.cancel_on_barge_in();
                    continue;
                }
                voice.monitor_feedback();
                crate::notch::wake();
                #[cfg(target_os = "macos")]
                {
                    let preferred_voice = live_config
                        .read()
                        .voice
                        .selected_speech_voice()
                        .map(str::to_owned);
                    let cancel = interrupted(guard, || mac_output_enabled(&live_config, action));
                    let result = if action {
                        action_voice::speak(&spoken, cancel).await
                    } else {
                        speak_on_mac(&spoken, preferred_voice.as_deref(), cancel).await
                    };
                    if let Err(e) = result {
                        tracing::warn!("Local speech playback failed: {e:#}");
                    }
                }
                #[cfg(windows)]
                if cloud {
                    play_elevenlabs(&request.config, &spoken, guard).await;
                } else {
                    play_on_windows(&dir, &spoken, language, use_windows_voice, &request.config, guard).await;
                }
                guard.finish_utterance();
                crate::notch::wake();
            }
        });
        Self {
            pending,
            #[cfg(target_os = "macos")]
            actions,
            #[cfg(target_os = "macos")]
            config,
            guard,
        }
    }

    pub fn stop(&self) {
        self.pending.send_replace(None);
        #[cfg(target_os = "macos")]
        self.actions.send_replace(None);
        self.guard.cancel_on_barge_in();
    }

    #[cfg(target_os = "macos")]
    pub fn announce(&self, action: &str) {
        if mac_output_enabled(&self.config, true) {
            tracing::trace!(target: "buadive_echo_probe", %action, "action queued for speech");
            self.actions.send_replace(Some(action.to_owned()));
        }
    }

    pub fn read(&self, answer: &str, config: &VoiceConfig) {
        #[cfg(target_os = "macos")]
        let enabled = mac_output_enabled(&self.config, false);
        #[cfg(windows)]
        let enabled = self.guard.mode() != buadive_core::VoiceFeedbackMode::Silent;
        if enabled && !answer.trim().is_empty() {
            #[cfg(target_os = "macos")]
            {
                let _ = config;
                self.pending.send_replace(Some(answer.to_owned()));
            }
            #[cfg(windows)]
            self.pending.send_replace(Some(SpeechRequest {
                text: answer.to_owned(),
                config: config.clone(),
            }));
        }
    }
}

#[cfg(target_os = "macos")]
fn mac_output_enabled(config: &RwLock<AppConfig>, action: bool) -> bool {
    let config = config.read();
    if action {
        config.voice.narrates_task_execution()
    } else {
        config.voice.feedback_mode != VoiceFeedbackMode::Silent
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn warm_action_voice(
    rt: &tokio::runtime::Handle,
    voice: &VoiceEngine,
    config: &Arc<RwLock<AppConfig>>,
) {
    if !mac_output_enabled(config, true) {
        return;
    }
    let always_listening = config.read().voice.always_listening;
    let config = Arc::clone(config);
    let voice = voice.clone();
    rt.spawn(async move {
        // Starting the microphone and playing silent warm-up audio can contend for CoreAudio.
        // Wait for actual capture, not the flag set when capture has only been requested.
        if always_listening {
            let ready = async {
                while !voice.ui_state().listening {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            };
            if tokio::time::timeout(Duration::from_secs(120), ready).await.is_err() {
                return;
            }
        }
        if mac_output_enabled(&config, true) {
            action_voice::warm();
        }
    });
}

#[cfg(windows)]
async fn play_on_windows(
    dir: &Path,
    spoken: &str,
    language: Option<&'static str>,
    use_windows_voice: bool,
    config: &VoiceConfig,
    guard: &SpeechFeedbackGuard,
) {
    let (tx, rx) = mpsc::channel(6);
    let active = guard.clone();
    let (rate, gain) = (config.speech_rate(), config.speech_gain());
    let preferred_voice = config.selected_speech_voice().map(str::to_owned);
    let device = tokio::task::spawn_blocking(move || buadive_voice::play_speech(rx, active, gain));
    let voice = async {
        if use_windows_voice {
            windows_speech(spoken.to_owned(), preferred_voice, language, rate, tx).await
        } else {
            synthesize(dir, spoken, rate, tx).await
        }
    };
    let result = tokio::select! {
        result = voice => result,
        _ = interrupted(guard) => Ok(()),
    };
    if let Err(e) = result {
        tracing::warn!("Local speech synthesis failed: {e:#}");
    }
    if let Ok(Err(e)) = device.await {
        tracing::warn!("Local speech playback failed: {e:#}");
    }
}

#[cfg(target_os = "macos")]
async fn interrupted(guard: &SpeechFeedbackGuard, enabled: impl Fn() -> bool) {
    while guard.is_speaking() && enabled() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[cfg(windows)]
async fn play_elevenlabs(config: &VoiceConfig, spoken: &str, guard: &SpeechFeedbackGuard) {
    let (tx, rx) = mpsc::channel(6);
    let active = guard.clone();
    let gain = config.speech_gain();
    let device = tokio::task::spawn_blocking(move || buadive_voice::play_speech(rx, active, gain));
    let result = tokio::select! {
        result = synthesize_elevenlabs(config, spoken, tx) => result,
        _ = interrupted(guard) => Ok(()),
    };
    if let Err(e) = result {
        tracing::warn!("ElevenLabs speech synthesis failed: {e:#}");
    }
    if let Ok(Err(e)) = device.await {
        tracing::warn!("ElevenLabs speech playback failed: {e:#}");
    }
}

#[cfg(windows)]
async fn synthesize_elevenlabs(config: &VoiceConfig, text: &str, audio: mpsc::Sender<Vec<i16>>) -> Result<()> {
    let voice_id = config.elevenlabs_voice_id.trim();
    ensure!(voice_id.chars().all(|c| c.is_ascii_alphanumeric()), "Invalid ElevenLabs voice ID");
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .build()?;
    for chunk in speech_chunks(text, 10_000) {
        let mut response = client
            .post(format!("https://api.elevenlabs.io/v1/text-to-speech/{voice_id}/stream?output_format=pcm_16000"))
            .header("xi-api-key", config.elevenlabs_api_key.trim())
            .json(&serde_json::json!({"text": chunk, "model_id": "eleven_flash_v2_5"}))
            .send().await?;
        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            return Err(elevenlabs_error(status, &body));
        }
        let mut spare = None;
        let mut received = false;
        while let Some(bytes) = response.chunk().await? {
            let mut samples = Vec::with_capacity((bytes.len() + 1) / 2);
            let mut iter = bytes.iter().copied();
            if let Some(low) = spare.take() {
                if let Some(high) = iter.next() {
                    samples.push(i16::from_le_bytes([low, high]));
                } else {
                    spare = Some(low);
                }
            }
            while let Some(low) = iter.next() {
                if let Some(high) = iter.next() {
                    samples.push(i16::from_le_bytes([low, high]));
                } else {
                    spare = Some(low);
                }
            }
            if !samples.is_empty() {
                received = true;
                audio.send(samples).await.map_err(|_| anyhow!("Playback closed"))?;
            }
        }
        ensure!(received && spare.is_none(), "Missing or incomplete ElevenLabs audio");
    }
    Ok(())
}

#[cfg(windows)]
fn elevenlabs_error(status: reqwest::StatusCode, body: &str) -> anyhow::Error {
    let detail = serde_json::from_str::<serde_json::Value>(body).ok();
    let code = detail.as_ref()
        .and_then(|value| value.pointer("/detail/code"))
        .and_then(|value| value.as_str());
    match code {
        Some("paid_plan_required") => anyhow!(
            "ElevenLabs HTTP {status}: Free accounts cannot use Voice Library voices through the API. Choose a voice you created with Voice Design."
        ),
        Some("insufficient_credits") => anyhow!(
            "ElevenLabs HTTP {status}: This account has insufficient credits for speech."
        ),
        _ => anyhow!("ElevenLabs returned HTTP {status} ({})", code.unwrap_or("unknown error")),
    }
}

#[cfg(windows)]
fn speech_chunks(text: &str, max: usize) -> Vec<&str> {
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let mut end = (start + max).min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        if end < text.len() {
            if let Some(split) = text[start..end].rfind(char::is_whitespace) {
                if split > 0 {
                    end = start + split + text[start + split..].chars().next().unwrap().len_utf8();
                }
            }
        }
        chunks.push(&text[start..end]);
        start = end;
    }
    chunks
}

#[cfg(all(test, windows))]
#[test]
fn elevenlabs_chunks_preserve_unicode_and_whitespace() {
    let input = format!("{}{}", "Hello world. ".repeat(900), "語".repeat(500));
    let chunks = speech_chunks(&input, 10_000);
    assert!(chunks.len() > 1);
    assert!(chunks.iter().all(|chunk| chunk.chars().count() <= 10_000));
    assert_eq!(chunks.concat(), input);
}

#[cfg(all(test, windows))]
#[test]
fn elevenlabs_free_voice_restriction_has_actionable_error() {
    let body = r#"{"detail":{"type":"payment_required","code":"paid_plan_required"}}"#;
    let error = elevenlabs_error(reqwest::StatusCode::PAYMENT_REQUIRED, body).to_string();
    assert!(error.contains("Voice Design"));
}

#[cfg(windows)]
async fn interrupted(guard: &SpeechFeedbackGuard) {
    while guard.is_speaking() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct InstalledVoice {
    name: String,
    locale: String,
}

#[cfg(any(target_os = "macos", test))]
const NOVELTY_VOICES: &[&str] = &[
    "Albert",
    "Bad News",
    "Bahh",
    "Bells",
    "Boing",
    "Bubbles",
    "Cellos",
    "Eddy",
    "Flo",
    "Good News",
    "Grandma",
    "Grandpa",
    "Jester",
    "Junior",
    "Organ",
    "Reed",
    "Rocko",
    "Sandy",
    "Shelley",
    "Superstar",
    "Trinoids",
    "Whisper",
    "Wobble",
    "Zarvox",
];

#[cfg(target_os = "macos")]
static INSTALLED_VOICES: OnceLock<Vec<InstalledVoice>> = OnceLock::new();

#[cfg(any(target_os = "macos", test))]
fn is_locale_tag(tag: &str) -> bool {
    let mut parts = tag.split(['_', '-']);
    let Some(lang) = parts.next() else {
        return false;
    };
    if !(2..=3).contains(&lang.len()) || !lang.bytes().all(|b| b.is_ascii_lowercase()) {
        return false;
    }
    let mut has_region = false;
    for part in parts {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return false;
        }
        has_region = true;
    }
    has_region
}

#[cfg(any(target_os = "macos", test))]
fn parse_say_voice_line(line: &str) -> Option<InstalledVoice> {
    let (head, _sample) = line.split_once('#')?;
    let head = head.trim();
    let (raw_name, locale) = head.rsplit_once(char::is_whitespace)?;
    let name = raw_name.trim();
    if name.is_empty() || name.starts_with('-') || !is_locale_tag(locale) {
        return None;
    }
    Some(InstalledVoice {
        name: name.to_owned(),
        locale: locale.to_owned(),
    })
}

#[cfg(any(target_os = "macos", test))]
fn parse_say_voices(output: &str) -> Vec<InstalledVoice> {
    output.lines().filter_map(parse_say_voice_line).collect()
}

#[cfg(any(target_os = "macos", test))]
fn is_japanese_kana(c: char) -> bool {
    matches!(
        c,
        '\u{3040}'..='\u{309F}'
            | '\u{30A1}'..='\u{30FA}'
            | '\u{30FC}'..='\u{30FF}'
            | '\u{FF66}'..='\u{FF9F}'
    )
}

#[cfg(any(target_os = "macos", test))]
fn is_hangul(c: char) -> bool {
    matches!(
        c,
        '\u{AC00}'..='\u{D7AF}' | '\u{1100}'..='\u{11FF}' | '\u{3130}'..='\u{318F}'
    )
}

#[cfg(any(target_os = "macos", test))]
fn is_han(c: char) -> bool {
    matches!(
        c,
        '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}' | '\u{F900}'..='\u{FAFF}'
    )
}

#[cfg(any(target_os = "macos", test))]
fn is_cyrillic(c: char) -> bool {
    matches!(c, '\u{0400}'..='\u{04FF}' | '\u{0500}'..='\u{052F}')
}

#[cfg(any(target_os = "macos", test))]
fn is_arabic(c: char) -> bool {
    matches!(
        c,
        '\u{0600}'..='\u{06FF}'
            | '\u{0750}'..='\u{077F}'
            | '\u{FB50}'..='\u{FDFF}'
            | '\u{FE70}'..='\u{FEFF}'
    )
}

#[cfg(any(target_os = "macos", test))]
fn is_hebrew(c: char) -> bool {
    matches!(c, '\u{0590}'..='\u{05FF}')
}

#[cfg(any(target_os = "macos", test))]
fn is_bengali(c: char) -> bool {
    matches!(c, '\u{0980}'..='\u{09FF}')
}

#[cfg(any(target_os = "macos", test))]
fn is_devanagari(c: char) -> bool {
    matches!(c, '\u{0900}'..='\u{097F}')
}

#[cfg(any(target_os = "macos", test))]
fn is_thai(c: char) -> bool {
    matches!(c, '\u{0E00}'..='\u{0E7F}')
}

#[cfg(any(target_os = "macos", test))]
fn is_latin_letter(c: char) -> bool {
    c.is_ascii_alphabetic()
        || (c.is_alphabetic() && matches!(c, '\u{00C0}'..='\u{024F}' | '\u{1E00}'..='\u{1EFF}'))
}

/// Detect the dominant non-Latin script for macOS voice selection.
/// Returns `None` for Latin-only/English text so the user's default system voice stays untouched.
#[cfg(any(target_os = "macos", test))]
fn detect_speech_locale(text: &str) -> Option<&'static str> {
    let mut kana = 0usize;
    let mut hangul = 0usize;
    let mut han = 0usize;
    let mut cyrillic = 0usize;
    let mut arabic = 0usize;
    let mut hebrew = 0usize;
    let mut bengali = 0usize;
    let mut devanagari = 0usize;
    let mut thai = 0usize;
    let mut latin = 0usize;

    for c in text.chars() {
        if is_japanese_kana(c) {
            kana += 1;
        } else if is_hangul(c) {
            hangul += 1;
        } else if is_han(c) {
            han += 1;
        } else if is_cyrillic(c) {
            cyrillic += 1;
        } else if is_arabic(c) {
            arabic += 1;
        } else if is_hebrew(c) {
            hebrew += 1;
        } else if is_bengali(c) {
            bengali += 1;
        } else if is_devanagari(c) {
            devanagari += 1;
        } else if is_thai(c) {
            thai += 1;
        } else if is_latin_letter(c) {
            latin += 1;
        }
    }

    // Japanese prose mixes Kanji with Kana; any Kana classifies Han characters as Japanese.
    let (ja, zh) = if kana > 0 { (kana + han, 0) } else { (0, han) };
    let candidates = [
        ("ja", ja),
        ("ko", hangul),
        ("zh", zh),
        ("ru", cyrillic),
        ("ar", arabic),
        ("he", hebrew),
        ("bn", bengali),
        ("hi", devanagari),
        ("th", thai),
    ];

    let mut best_lang = None;
    let mut best_count = 0usize;
    let mut non_latin_total = 0usize;
    for (lang, count) in candidates {
        non_latin_total += count;
        if count > best_count {
            best_count = count;
            best_lang = Some(lang);
        }
    }

    if best_count == 0 {
        return None;
    }
    if latin == 0 {
        return best_lang;
    }

    // Mixed Latin + non-Latin replies (e.g. "Opened X and searched for 阿里巴巴") still need
    // the matching non-Latin voice because an English macOS voice silently drops those scripts,
    // while non-Latin macOS voices can also read embedded ASCII brand names.
    let total_letters = non_latin_total + latin;
    if (best_count >= 2 && best_count * 20 >= total_letters)
        || (best_count == 1 && latin <= 3)
    {
        best_lang
    } else {
        None
    }
}

#[cfg(any(target_os = "macos", test))]
fn voice_base_name(name: &str) -> &str {
    name.split(['(', '（']).next().unwrap_or(name).trim()
}

#[cfg(any(target_os = "macos", test))]
fn is_novelty_voice(name: &str) -> bool {
    let base = voice_base_name(name);
    NOVELTY_VOICES
        .iter()
        .any(|novelty| novelty.eq_ignore_ascii_case(base))
}

#[cfg(any(target_os = "macos", test))]
fn is_compact_voice(name: &str) -> bool {
    name.to_ascii_lowercase().contains("(compact)")
}

#[cfg(any(target_os = "macos", test))]
fn voice_quality_rank(name: &str) -> u8 {
    let lower = name.to_ascii_lowercase();
    if lower.contains("(premium)") {
        0
    } else if lower.contains("(enhanced)") {
        1
    } else if !name.contains(['(', '（']) {
        2
    } else if lower.contains("(compact)") {
        4
    } else {
        3
    }
}

#[cfg(any(target_os = "macos", test))]
fn locale_matches_lang(locale: &str, target_lang: &str) -> bool {
    let lang = locale.split(['_', '-']).next().unwrap_or(locale);
    lang.eq_ignore_ascii_case(target_lang)
        || (target_lang == "he" && lang.eq_ignore_ascii_case("iw"))
}

#[cfg(any(target_os = "macos", test))]
fn locale_matches_preferred(locale: &str, preferred: &str) -> bool {
    if locale.len() == preferred.len()
        && locale.bytes().zip(preferred.bytes()).all(|(a, b)| {
            a.eq_ignore_ascii_case(&b)
                || (matches!(a, b'_' | b'-') && matches!(b, b'_' | b'-'))
        })
    {
        return true;
    }
    let mut loc_parts = locale.split(['_', '-']);
    let mut pref_parts = preferred.split(['_', '-']);
    if let (Some(l_lang), Some(p_lang), Some(p_region)) =
        (loc_parts.next(), pref_parts.next(), pref_parts.next())
        && pref_parts.next().is_none()
        && l_lang.eq_ignore_ascii_case(p_lang)
    {
        return loc_parts
            .last()
            .is_some_and(|l_region| l_region.eq_ignore_ascii_case(p_region));
    }
    false
}

#[cfg(any(target_os = "macos", test))]
fn preferred_voices_for(lang: &str) -> (&'static [&'static str], &'static [&'static str]) {
    match lang {
        "zh" => (
            &[
                "Tingting",
                "Ting-Ting",
                "Meijia",
                "Mei-Jia",
                "Sinji",
                "Sin-Ji",
                "Lili",
                "Shanshan",
            ],
            &["zh_CN", "zh_TW", "zh_HK"],
        ),
        "ja" => (&["Kyoko", "Otoya", "Hattori", "O-ren"], &["ja_JP"]),
        "ko" => (&["Yuna", "Jian", "Sora", "Minsu"], &["ko_KR"]),
        "ru" => (&["Milena", "Yuri", "Katya"], &["ru_RU"]),
        "ar" => (
            &["Majed", "Maged", "Laila", "Tarik", "Mariam"],
            &["ar_001", "ar_SA"],
        ),
        "he" => (&["Carmit"], &["he_IL"]),
        "bn" => (&["Piya"], &["bn_IN", "bn_BD"]),
        "hi" => (&["Lekha", "Kiyara", "Neel"], &["hi_IN"]),
        "th" => (&["Kanya", "Narisa"], &["th_TH"]),
        _ => (&[], &[]),
    }
}

#[cfg(any(target_os = "macos", test))]
fn pick_voice_for_text<'a>(text: &str, installed: &'a [InstalledVoice]) -> Option<&'a str> {
    let lang = detect_speech_locale(text)?;
    let (preferred_names, preferred_locales) = preferred_voices_for(lang);

    installed
        .iter()
        .enumerate()
        .filter(|(_, voice)| locale_matches_lang(&voice.locale, lang))
        .min_by_key(|(idx, voice)| {
            let base = voice_base_name(&voice.name);
            let preferred_rank = preferred_names
                .iter()
                .position(|name| name.eq_ignore_ascii_case(base))
                .unwrap_or(usize::MAX);
            let tier = if is_novelty_voice(&voice.name) {
                3u8
            } else if is_compact_voice(&voice.name) {
                2u8
            } else if preferred_rank != usize::MAX {
                0u8
            } else {
                1u8
            };
            let locale_rank = preferred_locales
                .iter()
                .position(|preferred| locale_matches_preferred(&voice.locale, preferred))
                .unwrap_or(usize::MAX);
            let quality_rank = voice_quality_rank(&voice.name);
            (tier, preferred_rank, locale_rank, quality_rank, *idx)
        })
        .map(|(_, voice)| voice.name.as_str())
}

#[cfg(any(target_os = "macos", test))]
fn pick_voice_for_request<'a>(
    text: &str,
    preferred: Option<&str>,
    installed: &'a [InstalledVoice],
) -> Option<&'a str> {
    let chosen = preferred
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .and_then(|name| installed.iter().find(|voice| voice.name == name));
    if let Some(lang) = detect_speech_locale(text) {
        if let Some(voice) = chosen.filter(|voice| locale_matches_lang(&voice.locale, lang)) {
            return Some(voice.name.as_str());
        }
        return pick_voice_for_text(text, installed);
    }
    chosen.map(|voice| voice.name.as_str())
}

#[cfg(any(target_os = "macos", test))]
fn format_selectable_voices(installed: &[InstalledVoice]) -> Vec<(String, String)> {
    let mut voices: Vec<(String, String)> = installed
        .iter()
        .filter(|voice| !is_novelty_voice(&voice.name))
        .map(|voice| (voice.name.clone(), format!("{} ({})", voice.name, voice.locale)))
        .collect();
    voices.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));
    voices.dedup_by(|a, b| a.0 == b.0);
    voices
}

#[cfg(target_os = "macos")]
pub(crate) fn system_voices() -> Vec<(String, String)> {
    let Ok(output) = std::process::Command::new("/usr/bin/say")
        .args(["-v", "?"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    format_selectable_voices(&parse_say_voices(&String::from_utf8_lossy(&output.stdout)))
}

#[cfg(target_os = "macos")]
async fn load_installed_voices() -> Option<Vec<InstalledVoice>> {
    let mut cmd = tokio::process::Command::new("/usr/bin/say");
    cmd.args(["-v", "?"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    match tokio::time::timeout(Duration::from_secs(15), cmd.output()).await {
        Ok(Ok(output)) if output.status.success() => {
            Some(parse_say_voices(&String::from_utf8_lossy(&output.stdout)))
        }
        Ok(Ok(output)) => {
            tracing::debug!(
                status = ?output.status.code(),
                "Failed to query macOS voices; falling back to default voice"
            );
            None
        }
        Ok(Err(error)) => {
            tracing::debug!("Failed to spawn `/usr/bin/say -v ?`: {error}");
            None
        }
        Err(_) => {
            tracing::debug!("Timed out querying macOS voices; falling back to default voice");
            None
        }
    }
}

#[cfg(target_os = "macos")]
async fn installed_voices() -> Option<&'static [InstalledVoice]> {
    if let Some(voices) = INSTALLED_VOICES.get() {
        return Some(voices.as_slice());
    }
    let loaded = load_installed_voices().await?;
    Some(INSTALLED_VOICES.get_or_init(|| loaded).as_slice())
}

#[cfg(target_os = "macos")]
async fn speak_on_mac(
    text: &str,
    preferred_voice: Option<&str>,
    cancel: impl std::future::Future<Output = ()>,
) -> Result<()> {
    let mut cancel = std::pin::pin!(cancel);
    let preferred = preferred_voice.map(str::trim).filter(|name| !name.is_empty());
    // Keep default English replies zero-overhead: only inspect the macOS voice catalog when needed.
    let voice = if detect_speech_locale(text).is_some() || preferred.is_some() {
        let catalog = tokio::select! {
            catalog = installed_voices() => catalog,
            _ = &mut cancel => {
                tracing::trace!(target: "buadive_echo_probe", "system voice interrupted");
                return Ok(());
            }
        };
        catalog.and_then(|voices| pick_voice_for_request(text, preferred, voices))
    } else {
        None
    };

    let mut cmd = tokio::process::Command::new("/usr/bin/say");
    if let Some(voice) = voice {
        tracing::debug!(voice, "Selected macOS speech voice for non-English reply");
        cmd.args(["-v", voice]);
    }
    let mut child = cmd
        .args(["-f", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut input = child
        .stdin
        .take()
        .ok_or_else(|| anyhow!("Missing system voice input"))?;
    // The system synthesizer interprets double brackets as embedded speech commands.
    let text = text.replace("[[", "[ [");
    tokio::select! {
        result = async {
            tracing::trace!(target: "buadive_echo_probe", "system voice starting");
            input.write_all(text.as_bytes()).await?;
            drop(input);
            child.wait().await
        } => {
            ensure!(result?.success(), "System voice playback failed");
            tracing::trace!(target: "buadive_echo_probe", "system voice finished");
        }
        _ = &mut cancel => {
            child.kill().await?;
            tracing::trace!(target: "buadive_echo_probe", "system voice interrupted");
        }
    }
    Ok(())
}

#[cfg(windows)]
/// Feed bounded lines for low time to first audio. Never split UTF-8 inside a code point.
fn phrases(text: &str) -> String {
    let mut out = String::new();
    let mut len = 0;
    for word in text.split_whitespace() {
        if len > 0 {
            if len >= 180 || (len >= 65 && out.ends_with(['.', '?', '!'])) {
                out.push('\n');
                len = 0;
            } else {
                out.push(' ');
            }
        }
        for c in word.chars() {
            if len == 300 {
                out.push('\n');
                len = 0;
            }
            out.push(c);
            len += 1;
        }
    }
    out.push('\n');
    out
}

#[cfg(windows)]
/// Ends early when the player stops taking sound.
async fn windows_speech(
    text: String,
    preferred_voice: Option<String>,
    language: Option<&'static str>,
    rate: f32,
    audio: mpsc::Sender<Vec<i16>>,
) -> Result<()> {
    tokio::task::spawn_blocking(move || {
        for phrase in phrases(&text).lines() {
            let Some(samples) = windows_voice::synthesize_for(
                phrase,
                preferred_voice.as_deref(),
                language,
                rate,
            )? else {
                return Err(anyhow!("The Windows voice was removed"));
            };
            for block in samples.chunks(2048) {
                if audio.blocking_send(block.to_vec()).is_err() {
                    return Ok(());
                }
            }
        }
        Ok(())
    })
    .await?
}

/// Piper's length scale stretches each sound, so it is the inverse of the speaking pace.
#[cfg(windows)]
fn piper_args(rate: f32) -> Vec<String> {
    let mut args: Vec<String> = ["--model", piper::MODEL, "--output_raw"].map(String::from).into();
    if rate != 1.0 {
        args.extend(["--length_scale".into(), format!("{:.3}", 1.0 / rate)]);
    }
    args
}

#[cfg(all(test, windows))]
#[test]
fn a_faster_pace_shortens_piper_sounds() {
    assert_eq!(piper_args(1.0).len(), 3);
    assert_eq!(piper_args(1.25)[3..], ["--length_scale", "0.800"]);
}

#[cfg(windows)]
async fn synthesize(dir: &Path, text: &str, rate: f32, audio: mpsc::Sender<Vec<i16>>) -> Result<()> {
    let mut child = tokio::process::Command::new(dir.join("piper/piper.exe"))
        .current_dir(dir)
        .args(piper_args(rate))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(0x08000000)
        .kill_on_drop(true)
        .spawn()?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| anyhow!("Missing Piper input"))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow!("Missing Piper audio"))?;
    let write = async move {
        stdin.write_all(phrases(text).as_bytes()).await?;
        drop(stdin);
        Ok::<_, anyhow::Error>(())
    };
    let read = async move {
        let mut buf = [0u8; 4096];
        let mut spare = 0;
        let mut received = false;
        loop {
            let n = tokio::time::timeout(Duration::from_secs(30), stdout.read(&mut buf[spare..]))
                .await??;
            if n == 0 {
                break;
            }
            let used = spare + n;
            let pcm = buf[..used]
                .chunks_exact(2)
                .map(|s| i16::from_le_bytes([s[0], s[1]]))
                .collect();
            spare = used % 2;
            if spare != 0 {
                buf[0] = buf[used - 1];
            }
            if used >= 2 {
                audio
                    .send(pcm)
                    .await
                    .map_err(|_| anyhow!("Playback closed"))?;
                received = true;
            }
        }
        ensure!(
            received && spare == 0,
            "Missing or incomplete speech samples"
        );
        Ok::<_, anyhow::Error>(())
    };
    tokio::try_join!(write, read)?;
    ensure!(child.wait().await?.success(), "Piper exited with an error");
    Ok(())
}

#[cfg(windows)]
#[test]
fn long_replies_keep_all_words_and_bound_the_first_chunk() {
    let text = format!("{}{}", "A short sentence. ".repeat(42), "語".repeat(601));
    let split = phrases(&text);
    assert!(split.lines().count() > 4);
    assert!(split.lines().all(|line| line.chars().count() <= 340));
    assert_eq!(
        text.split_whitespace().collect::<String>(),
        split.split_whitespace().collect::<String>()
    );
}

#[cfg(windows)]
/// Uses the voices on this computer and plays nothing.
#[tokio::test]
async fn a_windows_voice_feeds_the_player_and_stops_with_it() -> Result<()> {
    let installed = windows_voice::spoken_languages();
    let Some(language) = ["he", "en"].into_iter().find(|l| installed.iter().any(|i| i == l)) else {
        return Ok(());
    };
    let (tx, mut rx) = mpsc::channel::<Vec<i16>>(6);
    let text = "BUA Dive 5. ".repeat(40);
    let count = async {
        let mut samples = 0;
        while let Some(block) = rx.recv().await {
            samples += block.len();
        }
        Ok(samples)
    };
    let ((), samples) = tokio::try_join!(windows_speech(text.clone(), None, Some(language), 1.0, tx), count)?;
    ensure!(samples > 100_000, "{samples}");
    let (tx, rx) = mpsc::channel(1);
    drop(rx);
    windows_speech(text, None, Some(language), 1.0, tx).await
}

#[cfg(windows)]
#[tokio::test]
#[ignore = "Downloads pinned Windows Piper voice into a test folder and synthesizes without playing audio"]
async fn verify_local_voice() -> Result<()> {
    let dir = std::env::var_os("BUADIVE_PIPER_TEST_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::env::temp_dir().join(format!("buadive-piper-{}", std::process::id()))
        });
    piper::install(dir.clone(), |_| {}).await?;
    ensure!(piper::ready(&dir));
    let (tx, mut rx) = mpsc::channel(6);
    let consume = async {
        let mut samples: Vec<i16> = Vec::new();
        while let Some(block) = rx.recv().await {
            samples.extend(block);
        }
        ensure!(samples.len() > 8000 && samples.iter().any(|s| s.unsigned_abs() > 500));
        println!("Received {} real 16 kHz samples", samples.len());
        Ok::<_, anyhow::Error>(())
    };
    tokio::try_join!(
        synthesize(&dir, "Hello, this is a local voice test.", 1.0, tx),
        consume
    )?;
    Ok(())
}

#[cfg(test)]
mod voice_selection_tests {
    use super::{
        InstalledVoice, detect_speech_locale, format_selectable_voices, parse_say_voices,
        pick_voice_for_request, pick_voice_for_text,
    };

    const SAMPLE_SAY_CATALOG: &str = "\
Albert              en_US    # Hello! My name is Albert.
Bad News            en_US    # Hello! My name is Bad News.
Carmit              he_IL    # שלום, שמי כרמית.
Damayanti           id_ID    # Halo! Nama saya Damayanti.
Daria               bg_BG    # Hello! My name is Daria.
Eddy (Chinese (China mainland)) zh_CN    # 你好！我叫Eddy。
Eddy (Chinese (Taiwan)) zh_TW    # 你好，我叫Eddy。
Eddy (Japanese (Japan)) ja_JP    # こんにちは! 私の名前はEddyです。
Eddy (Korean (South Korea)) ko_KR    # 안녕하세요. 제 이름은 Eddy입니다.
Flo (中文（中国大陆）)     zh_CN    # 你好！我叫Flo。
Grandma (中文（中国大陆）) zh_CN    # 你好！我叫Grandma。
Ioana               ro_RO    # Salut! Numele meu este Ioana.
Kanya               th_TH    # สวัสดี! ฉันชื่อกันยา
Kyoko               ja_JP    # こんにちは! 私の名前はKyokoです。
Lekha               hi_IN    # नमस्ते, मेरा नाम लेखा है।
Lesya               uk_UA    # Привіт! Мене звуть Леся.
Majed               ar_001   # مرحبًا! اسمي ماجد.
Meijia              zh_TW    # 你好，我叫美佳。
Milena              ru_RU    # Здравствуйте! Меня зовут Милена.
Piya                bn_IN    # Hello! My name is Piya.
Samantha            en_US    # Hello! My name is Samantha.
Sinji               zh_HK    # 你好！我叫善怡。
Thomas              fr_FR    # Bonjour, je m’appelle Thomas.
Tingting            zh_CN    # 你好！我叫婷婷。
Yelda               tr_TR    # Merhaba, benim adım Yelda.
Yuna                ko_KR    # 안녕하세요. 제 이름은 유나입니다.
";

    #[test]
    fn parses_real_say_catalog_including_multiword_parenthesized_and_localized_names() {
        let voices = parse_say_voices(SAMPLE_SAY_CATALOG);
        assert_eq!(voices.len(), 26);

        assert!(voices.contains(&InstalledVoice {
            name: "Bad News".into(),
            locale: "en_US".into(),
        }));
        assert!(voices.contains(&InstalledVoice {
            name: "Eddy (Chinese (China mainland))".into(),
            locale: "zh_CN".into(),
        }));
        assert!(voices.contains(&InstalledVoice {
            name: "Flo (中文（中国大陆）)".into(),
            locale: "zh_CN".into(),
        }));
        assert!(voices.contains(&InstalledVoice {
            name: "Majed".into(),
            locale: "ar_001".into(),
        }));
        assert!(voices.contains(&InstalledVoice {
            name: "Tingting".into(),
            locale: "zh_CN".into(),
        }));
        assert!(voices.contains(&InstalledVoice {
            name: "Milena".into(),
            locale: "ru_RU".into(),
        }));
        assert!(voices.contains(&InstalledVoice {
            name: "Thomas".into(),
            locale: "fr_FR".into(),
        }));
        assert!(voices.contains(&InstalledVoice {
            name: "Ioana".into(),
            locale: "ro_RO".into(),
        }));
        assert!(voices.contains(&InstalledVoice {
            name: "Yelda".into(),
            locale: "tr_TR".into(),
        }));
        assert!(voices.contains(&InstalledVoice {
            name: "Carmit".into(),
            locale: "he_IL".into(),
        }));
        assert!(voices.contains(&InstalledVoice {
            name: "Piya".into(),
            locale: "bn_IN".into(),
        }));
        assert!(voices.contains(&InstalledVoice {
            name: "Damayanti".into(),
            locale: "id_ID".into(),
        }));
    }

    #[test]
    fn parser_skips_malformed_lines_and_accepts_hyphen_and_script_subtags() {
        let input = "\
\n\
# comment only
NoHashLine en_US
MissingLocale # sample
en_US # missing voice name
-BadFlag en_US # flag-like voice name
Tingting zh-CN # hyphenated locale
Shanshan zh_Hans_CN # script subtag # with extra hash
";
        let voices = parse_say_voices(input);
        assert_eq!(
            voices,
            vec![
                InstalledVoice {
                    name: "Tingting".into(),
                    locale: "zh-CN".into(),
                },
                InstalledVoice {
                    name: "Shanshan".into(),
                    locale: "zh_Hans_CN".into(),
                },
            ]
        );
    }

    #[test]
    fn detects_scripts_cleanly_across_languages_and_mixed_text() {
        assert_eq!(detect_speech_locale("你好，已经帮你打开了。"), Some("zh"));
        assert_eq!(detect_speech_locale("好"), Some("zh"));
        assert_eq!(detect_speech_locale("哈利・波特"), Some("zh"));

        // Japanese with Kanji + Kana must resolve to `ja`, never `zh`.
        assert_eq!(detect_speech_locale("東京駅に到着しました。"), Some("ja"));
        assert_eq!(detect_speech_locale("こんにちは世界"), Some("ja"));
        assert_eq!(detect_speech_locale("カタカナ"), Some("ja"));

        assert_eq!(detect_speech_locale("안녕하세요, 완료했습니다."), Some("ko"));
        assert_eq!(detect_speech_locale("\u{1100}\u{1161}\u{1102}\u{1161}"), Some("ko"));
        assert_eq!(detect_speech_locale("한국어 漢字"), Some("ko"));

        assert_eq!(detect_speech_locale("Привет, всё готово."), Some("ru"));
        assert_eq!(detect_speech_locale("مرحبًا، تم فتح الصفحة."), Some("ar"));
        assert_eq!(detect_speech_locale("שלום, הפעולה הושלמה."), Some("he"));
        assert_eq!(detect_speech_locale("হ্যালো, কাজটি সম্পন্ন হয়েছে।"), Some("bn"));
        assert_eq!(detect_speech_locale("नमस्ते, काम पूरा हो गया है।"), Some("hi"));
        assert_eq!(detect_speech_locale("สวัสดี เปิดหน้าเว็บแล้ว"), Some("th"));

        // Latin / ASCII / punctuation / digits stay `None` to keep the system default voice.
        assert_eq!(detect_speech_locale("Hello world"), None);
        assert_eq!(detect_speech_locale("Opened Safari and checked GitHub."), None);
        assert_eq!(detect_speech_locale("Café naïve résumé — 100% done!"), None);
        assert_eq!(detect_speech_locale(""), None);
        assert_eq!(detect_speech_locale("12345 !@#"), None);

        // Mixed English + meaningful non-Latin target triggers the non-Latin voice.
        assert_eq!(
            detect_speech_locale("Opened X and searched for 阿里巴巴"),
            Some("zh")
        );
        assert_eq!(
            detect_speech_locale("Opened Safari and searched for 東京駅に到着"),
            Some("ja")
        );
        assert_eq!(
            detect_speech_locale("Found 3 messages from Иван"),
            Some("ru")
        );
        assert_eq!(
            detect_speech_locale("Opened X and searched for القاهرة"),
            Some("ar")
        );

        // A single stray non-Latin glyph inside a long English sentence stays on the default voice.
        assert_eq!(
            detect_speech_locale(
                "The character 中 is only mentioned once inside this longer English explanation."
            ),
            None
        );
    }

    #[test]
    fn picks_preferred_native_voices_over_novelty_voices() {
        let catalog = parse_say_voices(SAMPLE_SAY_CATALOG);

        assert_eq!(pick_voice_for_text("你好世界", &catalog), Some("Tingting"));
        assert_eq!(
            pick_voice_for_text("Opened X and searched for 阿里巴巴", &catalog),
            Some("Tingting")
        );
        assert_eq!(pick_voice_for_text("東京駅に到着しました", &catalog), Some("Kyoko"));
        assert_eq!(pick_voice_for_text("안녕하세요", &catalog), Some("Yuna"));
        assert_eq!(pick_voice_for_text("Привет, мир!", &catalog), Some("Milena"));
        assert_eq!(pick_voice_for_text("مرحبًا بالعالم", &catalog), Some("Majed"));
        assert_eq!(pick_voice_for_text("שלום עולם", &catalog), Some("Carmit"));
        assert_eq!(pick_voice_for_text("হ্যালো বিশ্ব", &catalog), Some("Piya"));
        assert_eq!(pick_voice_for_text("नमस्ते दुनिया", &catalog), Some("Lekha"));
        assert_eq!(pick_voice_for_text("สวัสดีชาวโลก", &catalog), Some("Kanya"));
        assert_eq!(pick_voice_for_text("Hello world", &catalog), None);
    }

    #[test]
    fn voice_ranking_prefers_native_enhanced_and_locale_order_with_clean_fallback() {
        // Without Tingting, classic Meijia (zh_TW) beats novelty Eddy (zh_CN).
        let without_tingting = parse_say_voices(
            "\
Eddy (Chinese (China mainland)) zh_CN # 你好！我叫Eddy。
Sinji zh_HK # 你好！我叫善怡。
Meijia zh_TW # 你好，我叫美佳。
",
        );
        assert_eq!(
            pick_voice_for_text("你好", &without_tingting),
            Some("Meijia")
        );

        // Enhanced / Premium outrank plain and compact variants of the same voice.
        let quality_variants = parse_say_voices(
            "\
Tingting (Compact) zh_CN # 你好
Tingting zh_CN # 你好
Tingting (Enhanced) zh_CN # 你好
",
        );
        assert_eq!(
            pick_voice_for_text("你好", &quality_variants),
            Some("Tingting (Enhanced)")
        );

        // Compact preferred voice loses to non-compact classic voice.
        let compact_vs_classic = parse_say_voices(
            "\
Tingting (Compact) zh_CN # 你好
Meijia zh_TW # 你好
",
        );
        assert_eq!(
            pick_voice_for_text("你好", &compact_vs_classic),
            Some("Meijia")
        );

        // Standard unknown non-novelty voice beats novelty Eloquence voice.
        let unknown_vs_novelty = parse_say_voices(
            "\
Eddy (Chinese (China mainland)) zh_CN # 你好
Yue zh_CN # 你好
",
        );
        assert_eq!(
            pick_voice_for_text("你好", &unknown_vs_novelty),
            Some("Yue")
        );

        // When only novelty voices exist, locale order (zh_CN > zh_TW > zh_HK) breaks ties.
        let novelty_only = parse_say_voices(
            "\
Eddy (Chinese (Taiwan)) zh_TW # 你好
Eddy (Chinese (China mainland)) zh_CN # 你好
",
        );
        assert_eq!(
            pick_voice_for_text("你好", &novelty_only),
            Some("Eddy (Chinese (China mainland))")
        );

        // Russian prefers Milena over Yuri, falls back to Yuri, and ignores non-ru Cyrillic locales.
        let ru_with_yuri = parse_say_voices(
            "\
Yuri ru_RU # Привет
Milena ru_RU # Привет
",
        );
        assert_eq!(pick_voice_for_text("Привет", &ru_with_yuri), Some("Milena"));

        let ru_yuri_only = parse_say_voices("Yuri ru_RU # Привет\n");
        assert_eq!(pick_voice_for_text("Привет", &ru_yuri_only), Some("Yuri"));

        // Missing matching language returns None so `/usr/bin/say` falls back to default.
        let no_ru = parse_say_voices(
            "\
Samantha en_US # Hello
Lesya uk_UA # Привіт
Daria bg_BG # Здравей
",
        );
        assert_eq!(pick_voice_for_text("Привет", &no_ru), None);
        assert_eq!(pick_voice_for_text("你好", &[]), None);
    }

    #[test]
    fn preferred_voice_is_used_when_compatible_and_falls_back_for_other_scripts() {
        let catalog = parse_say_voices(SAMPLE_SAY_CATALOG);

        // Chosen English voice speaks English replies, while Chinese replies fall back to Chinese.
        assert_eq!(
            pick_voice_for_request("Hello world", Some("Samantha"), &catalog),
            Some("Samantha")
        );
        assert_eq!(
            pick_voice_for_request("你好世界", Some("Samantha"), &catalog),
            Some("Tingting")
        );
        // Chosen Chinese voice overrides the default Chinese preference.
        assert_eq!(
            pick_voice_for_request("你好世界", Some("Meijia"), &catalog),
            Some("Meijia")
        );
        // Missing or flag-like voice names are ignored safely.
        assert_eq!(
            pick_voice_for_request("Hello world", Some("RemovedVoice"), &catalog),
            None
        );
        assert_eq!(
            pick_voice_for_request("Hello world", Some("-v"), &catalog),
            None
        );

        let selectable = format_selectable_voices(&catalog);
        assert!(selectable.iter().any(|(name, _)| name == "Samantha"));
        assert!(!selectable.iter().any(|(name, _)| name == "Albert" || name == "Bad News"));
    }
}
