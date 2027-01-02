//! Speech from the voices installed in Windows, for languages the Piper voice can't read.
//! Nothing leaves the computer.
use anyhow::{Context, Result};
use windows::core::HSTRING;
use windows::Media::SpeechSynthesis::{SpeechSynthesizer, VoiceInformation};
use windows::Storage::Streams::DataReader;
use windows::Win32::System::Com::CoIncrementMTAUsage;

/// The language a voice needs to read this text, for alphabets that other voices skip.
/// Names in Latin letters are common in Hebrew, so a quarter of the letters is enough.
pub fn language_of(text: &str) -> Option<&'static str> {
    let letters = text.chars().filter(|c| c.is_alphabetic()).count();
    let share = |range: std::ops::RangeInclusive<char>| {
        let count = text.chars().filter(|c| c.is_alphabetic() && range.contains(c)).count();
        count > 0 && count * 4 >= letters
    };
    if share('\u{0590}'..='\u{05FF}') {
        Some("he")
    } else if share('\u{0600}'..='\u{06FF}') {
        Some("ar")
    } else if share('\u{0400}'..='\u{04FF}') {
        Some("ru")
    } else {
        None
    }
}

/// Leaves out what sounds wrong aloud: code blocks, links, Markdown marks and emoji.
pub fn readable(reply: &str) -> String {
    let mut out = String::new();
    let mut code = false;
    for line in reply.lines() {
        let line = line.trim();
        if line.starts_with("```") {
            code = !code;
            continue;
        }
        if code || line.is_empty() {
            continue;
        }
        let line = line.trim_start_matches(['#', '-', '*', '>', '•', ' ']);
        // [label](link) keeps its label.
        let mut plain = String::new();
        let mut rest = line;
        while let Some(at) = rest.find("](") {
            let Some(end) = rest[at..].find(')') else { break };
            plain.push_str(&rest[..at]);
            rest = &rest[at + end + 1..];
        }
        plain.push_str(rest);
        let mut said = String::new();
        for word in plain.split_whitespace() {
            if word.contains("://") {
                continue;
            }
            let word: String = word
                .chars()
                .filter(|c| !matches!(c, '*' | '`' | '[' | ']' | '\u{2190}'..='\u{2BFF}' | '\u{FE0F}' | '\u{1F000}'..='\u{1FAFF}'))
                .collect();
            if !word.is_empty() {
                if !said.is_empty() {
                    said.push(' ');
                }
                said.push_str(&word);
            }
        }
        if said.is_empty() {
            continue;
        }
        if !out.is_empty() {
            if !out.ends_with(['.', '!', '?', ':', ',', ';']) {
                out.push('.');
            }
            out.push(' ');
        }
        out.push_str(&said);
    }
    out
}

/// A speech voice installed in Windows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledVoice {
    pub id: String,
    pub name: String,
    pub language: String,
}

impl InstalledVoice {
    pub fn label(&self) -> String {
        if self.language.is_empty() {
            self.name.clone()
        } else {
            format!("{} ({})", self.name, self.language)
        }
    }
}

/// Primary language tags of the installed voices, such as `en` and `he`.
pub fn spoken_languages() -> Vec<String> {
    // The caller may be the window's thread, which has COM rules of its own.
    std::thread::spawn(languages)
        .join()
        .unwrap_or_else(|_| Err(anyhow::anyhow!("voice lookup stopped")))
        .unwrap_or_else(|e| {
            tracing::warn!("Could not list the Windows voices: {e:#}");
            Vec::new()
        })
}

/// Speech voices installed in Windows, with the system default voice first.
pub fn installed_voices() -> Vec<InstalledVoice> {
    std::thread::spawn(list_voices)
        .join()
        .unwrap_or_else(|_| Err(anyhow::anyhow!("voice lookup stopped")))
        .unwrap_or_else(|e| {
            tracing::warn!("Could not list the Windows voices: {e:#}");
            Vec::new()
        })
}

/// Whether `voice_id` matches a voice currently installed in Windows.
pub fn has_voice(voice_id: &str) -> bool {
    let voice_id = voice_id.trim();
    !voice_id.is_empty() && installed_voices().iter().any(|voice| voice.id == voice_id)
}

/// Without this, calls sometimes fail with "CoInitialize has not been called". It is kept until
/// the app exits, because the `windows` crate caches objects that die with the apartment.
fn keep_com() {
    static COM: std::sync::Once = std::sync::Once::new();
    COM.call_once(|| {
        if let Err(e) = unsafe { CoIncrementMTAUsage() } {
            tracing::warn!("Windows voices may be unavailable: {e:#}");
        }
    });
}

fn primary(voice: &VoiceInformation) -> Option<String> {
    let tag = voice.Language().ok()?.to_string().to_lowercase();
    tag.split('-').next().map(str::to_owned)
}

fn list_voices() -> Result<Vec<InstalledVoice>> {
    keep_com();
    let default_id = SpeechSynthesizer::DefaultVoice()
        .ok()
        .and_then(|v| v.Id().ok())
        .map(|id| id.to_string());
    let mut found = Vec::new();
    for voice in SpeechSynthesizer::AllVoices()? {
        let Ok(id) = voice.Id() else { continue };
        let Ok(name) = voice.DisplayName() else { continue };
        let language = voice.Language().map(|l| l.to_string()).unwrap_or_default();
        let id = id.to_string();
        let name = name.to_string();
        if !id.is_empty() && !name.is_empty() {
            found.push(InstalledVoice { id, name, language });
        }
    }
    found.sort_by(|a, b| {
        let a_default = default_id.as_deref() == Some(a.id.as_str());
        let b_default = default_id.as_deref() == Some(b.id.as_str());
        (!a_default, a.name.to_lowercase(), a.language.to_lowercase(), a.id.as_str())
            .cmp(&(!b_default, b.name.to_lowercase(), b.language.to_lowercase(), b.id.as_str()))
    });
    found.dedup_by(|a, b| a.id == b.id);
    Ok(found)
}

fn languages() -> Result<Vec<String>> {
    keep_com();
    let mut found: Vec<_> = SpeechSynthesizer::AllVoices()?.into_iter().filter_map(|v| primary(&v)).collect();
    found.sort();
    found.dedup();
    Ok(found)
}

fn synthesize_with(voice: &VoiceInformation, text: &str, rate: f32) -> Result<Vec<i16>> {
    let synth = SpeechSynthesizer::new()?;
    synth.SetVoice(voice)?;
    if rate != 1.0 {
        synth.Options()?.SetSpeakingRate(f64::from(rate))?;
    }
    let stream = synth.SynthesizeTextToStreamAsync(&HSTRING::from(text))?.get()?;
    let size = u32::try_from(stream.Size()?)?;
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
    reader.LoadAsync(size)?.get()?;
    let mut wav = vec![0; size as usize];
    reader.ReadBytes(&mut wav)?;
    samples(&wav).context("unexpected sound format")
}

/// 16 kHz mono samples using `preferred_voice_id` when installed (and matching `required_language`
/// when one is required), otherwise falling back to an installed voice for `required_language`.
/// Blocks.
pub fn synthesize_for(
    text: &str,
    preferred_voice_id: Option<&str>,
    required_language: Option<&str>,
    rate: f32,
) -> Result<Option<Vec<i16>>> {
    keep_com();
    let preferred = preferred_voice_id.map(str::trim).filter(|id| !id.is_empty());
    let voices: Vec<VoiceInformation> = SpeechSynthesizer::AllVoices()?.into_iter().collect();
    let by_id = |id: &str| {
        voices
            .iter()
            .find(|v| v.Id().ok().is_some_and(|vid| vid.to_string() == id))
            .cloned()
    };
    let voice = match required_language {
        Some(language) => {
            let speaks = |v: &VoiceInformation| primary(v).as_deref() == Some(language);
            preferred
                .and_then(by_id)
                .filter(speaks)
                .or_else(|| SpeechSynthesizer::DefaultVoice().ok().filter(speaks))
                .or_else(|| voices.into_iter().find(speaks))
        }
        None => preferred.and_then(by_id),
    };
    let Some(voice) = voice else { return Ok(None) };
    synthesize_with(&voice, text, rate).map(Some)
}

/// 16 kHz mono samples of the text at `rate` times the voice's pace, or `None` when Windows has no
/// voice for the language. Blocks.
pub fn synthesize(text: &str, language: &str, rate: f32) -> Result<Option<Vec<i16>>> {
    synthesize_for(text, None, Some(language), rate)
}

/// Reads 16-bit PCM and brings it to one channel at 16 kHz.
fn samples(wav: &[u8]) -> Option<Vec<i16>> {
    let mut at = 12;
    let mut format = None;
    while at + 8 <= wav.len() {
        let size = u32::from_le_bytes(wav[at + 4..at + 8].try_into().ok()?) as usize;
        let body = &wav[at + 8..(at + 8 + size).min(wav.len())];
        match &wav[at..at + 4] {
            b"fmt " => {
                let word = |i: usize| Some(u16::from_le_bytes(body.get(i..i + 2)?.try_into().ok()?));
                let rate = u32::from_le_bytes(body.get(4..8)?.try_into().ok()?);
                if word(0)? != 1 || word(14)? != 16 || rate == 0 || word(2)? == 0 {
                    return None;
                }
                format = Some((usize::from(word(2)?), rate as usize));
            }
            b"data" => {
                let (channels, rate) = format?;
                let mono: Vec<f32> = body
                    .chunks_exact(2 * channels)
                    .map(|frame| {
                        frame.chunks_exact(2).map(|s| f32::from(i16::from_le_bytes([s[0], s[1]]))).sum::<f32>()
                            / channels as f32
                    })
                    .collect();
                return Some(
                    (0..mono.len() * 16_000 / rate)
                        .map(|i| {
                            let at = i * rate;
                            let (left, part) = (at / 16_000, (at % 16_000) as f32 / 16_000.);
                            let right = mono.get(left + 1).unwrap_or(&mono[left]);
                            (mono[left] + (right - mono[left]) * part) as i16
                        })
                        .collect(),
                );
            }
            _ => {}
        }
        at += 8 + size + size % 2;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(channels: u16, rate: u32, data: &[i16]) -> Vec<u8> {
        let mut wav = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0".to_vec();
        wav.extend(channels.to_le_bytes());
        wav.extend(rate.to_le_bytes());
        wav.extend((rate * u32::from(channels) * 2).to_le_bytes());
        wav.extend([channels as u8 * 2, 0, 16, 0]);
        wav.extend(b"data");
        wav.extend((data.len() as u32 * 2).to_le_bytes());
        wav.extend(data.iter().flat_map(|s| s.to_le_bytes()));
        wav
    }

    #[test]
    fn sound_becomes_16_khz_mono() {
        assert_eq!(samples(&wav(1, 16_000, &[1, 2, 3])), Some(vec![1, 2, 3]));
        assert_eq!(samples(&wav(2, 16_000, &[10, 20, 30, 50])), Some(vec![15, 40]));
        assert_eq!(samples(&wav(1, 8_000, &[0, 100])), Some(vec![0, 50, 100, 100]));
        assert_eq!(samples(&wav(1, 22_050, &[7; 22_050])).unwrap().len(), 16_000);
        assert_eq!(samples(b"RIFF"), None);
    }

    #[test]
    fn picks_a_language_by_alphabet() {
        assert_eq!(language_of("פתחתי את YouTube Studio"), Some("he"));
        assert_eq!(language_of("Opened the folder תמונות for you just now"), None);
        assert_eq!(language_of("Готово"), Some("ru"));
        assert_eq!(language_of("123"), None);
    }

    #[test]
    fn markup_is_not_read_aloud() {
        assert_eq!(
            readable("## סיימתי ✅\n- פתחתי את **גרסה 5.0** של [הדף](https://a.b/c).\n```\nlet x;\n```\nראו https://a.b"),
            "סיימתי. פתחתי את גרסה 5.0 של הדף. ראו",
        );
    }

    /// Uses the voices on this computer and plays nothing.
    #[test]
    fn installed_voices_make_sound_and_a_missing_one_does_not() {
        let installed = languages().unwrap();
        for (text, language) in [("Opened the calculator.", "en"), ("פתחתי את המחשבון.", "he")] {
            let sound = synthesize(text, language, 1.0).unwrap();
            assert_eq!(sound.is_some(), installed.iter().any(|l| l == language));
            let Some(sound) = sound else { continue };
            assert!(sound.len() > 8_000 && sound.iter().any(|x| x.unsigned_abs() > 500));
            let faster = synthesize(text, language, 1.5).unwrap().unwrap();
            assert!(faster.len() < sound.len(), "{} >= {}", faster.len(), sound.len());
        }
        assert!(synthesize_for("Hello.", Some("missing-voice-id"), None, 1.0).unwrap().is_none());
        let voices = installed_voices();
        if let Some(first) = voices.first() {
            assert!(has_voice(&first.id));
            assert!(!has_voice("missing-voice-id"));
            let picked = synthesize_for("Opened the calculator.", Some(&first.id), None, 1.0)
                .unwrap()
                .unwrap();
            assert!(picked.len() > 8_000 && picked.iter().any(|x| x.unsigned_abs() > 500));
            if let Some(second) = voices.get(1) {
                let other = synthesize_for("Opened the calculator.", Some(&second.id), None, 1.0)
                    .unwrap()
                    .unwrap();
                assert!(other.len() > 8_000 && other != picked);
            }
        }
    }
}
