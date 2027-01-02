use crate::silero::ensure_ort_env;
use anyhow::{Context, Result, anyhow, ensure};
use libloading::Library;
use ort::{session::Session, value::Tensor};
use parking_lot::Mutex;
use serde::Deserialize;
use std::{
    collections::HashMap,
    ffi::{CStr, CString, c_char, c_int, c_void},
    fs,
    mem::size_of,
    path::Path,
    ptr,
    sync::OnceLock,
};

const MAX_TOKENS: usize = 510;
const STYLE_WIDTH: usize = 256;
const VOICE_BYTES: usize = MAX_TOKENS * STYLE_WIDTH * size_of::<f32>();

pub const DEFAULT_VOICE: &str = "am_michael";

#[derive(Deserialize)]
struct Config {
    vocab: HashMap<char, i64>,
}

fn valid_voice_stem(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// Kokoro voice files (`*.f32`) available in `root`, with the default voice first.
pub fn available_voices(root: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut voices: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("f32") {
                return None;
            }
            if entry.metadata().ok()?.len() != VOICE_BYTES as u64 {
                return None;
            }
            let stem = path.file_stem()?.to_str()?;
            valid_voice_stem(stem).then(|| stem.to_owned())
        })
        .collect();
    voices.sort_by(|a, b| (a != DEFAULT_VOICE, a.as_str()).cmp(&(b != DEFAULT_VOICE, b.as_str())));
    voices
}

/// Human-readable label for a Kokoro voice stem (e.g. `am_michael` → `Michael (US)`).
pub fn voice_label(stem: &str) -> String {
    if let Some((prefix, rest)) = stem.split_once('_')
        && !rest.is_empty()
    {
        let accent = match prefix.as_bytes().first().copied() {
            Some(b'a') => Some("US"),
            Some(b'b') => Some("UK"),
            _ => None,
        };
        let mut chars = rest.chars();
        if let Some(first) = chars.next() {
            let name = format!("{}{}", first.to_uppercase(), chars.as_str());
            if let Some(accent) = accent {
                return format!("{name} ({accent}, {stem})");
            }
            return format!("{name} ({stem})");
        }
    }
    stem.to_owned()
}

fn resolve_voice_name(root: &Path, preferred: Option<&str>) -> String {
    if let Some(name) = preferred.map(str::trim).filter(|name| valid_voice_stem(name))
        && root.join(format!("{name}.f32")).is_file()
    {
        return name.to_owned();
    }
    DEFAULT_VOICE.to_owned()
}

fn load_voice_data(root: &Path, preferred: Option<&str>) -> Result<(String, Vec<f32>)> {
    let voice_name = resolve_voice_name(root, preferred);
    let voice = root.join(format!("{voice_name}.f32"));
    let voice = decode_voice(
        &fs::read(&voice).with_context(|| format!("reading {}", voice.display()))?,
    )
    .with_context(|| format!("parsing {}", voice.display()))?;
    Ok((voice_name, voice))
}

/// In-process Kokoro-82M. Output is mono PCM at 24 kHz.
pub struct Kokoro {
    session: Session,
    vocab: HashMap<char, i64>,
    voice_name: String,
    voice: Vec<f32>,
    phonemizer: &'static Mutex<Espeak>,
}

impl Kokoro {
    pub fn load(root: &Path) -> Result<Self> {
        Self::load_with_voice(root, None)
    }

    pub fn load_with_voice(root: &Path, preferred_voice: Option<&str>) -> Result<Self> {
        let config = root.join("config.json");
        let config: Config = serde_json::from_slice(
            &fs::read(&config).with_context(|| format!("reading {}", config.display()))?,
        )
        .with_context(|| format!("parsing {}", config.display()))?;
        ensure!(
            config.vocab.contains_key(&' '),
            "Kokoro vocabulary lacks a space token"
        );

        let (voice_name, voice) = load_voice_data(root, preferred_voice)?;

        let model = root.join("kokoro-v1.0.int8.onnx");
        ensure!(
            model.is_file(),
            "Kokoro model is missing at {}",
            model.display()
        );
        let phonemizer = Espeak::shared()?;
        let env = ensure_ort_env(&model)?;
        // Keep the two-thread default on smaller systems. Leave room for recognition.
        let threads = std::thread::available_parallelism().map_or(2, |n| (n.get() / 2).clamp(2, 4));
        let session = Session::builder(&env)
            .map_err(|error| anyhow!("creating Kokoro ONNX session: {error}"))?
            .with_intra_threads(threads)
            .map_err(|error| anyhow!("setting Kokoro intra-op threads: {error}"))?
            .with_inter_threads(1)
            .map_err(|error| anyhow!("setting Kokoro inter-op threads: {error}"))?
            .commit_from_file(&model)
            .with_context(|| format!("loading {}", model.display()))?;

        Ok(Self {
            session,
            vocab: config.vocab,
            voice_name,
            voice,
            phonemizer,
        })
    }

    /// Switches the active voice style table in place when the chosen voice changed.
    pub fn set_voice(&mut self, root: &Path, preferred_voice: Option<&str>) -> Result<()> {
        let target = resolve_voice_name(root, preferred_voice);
        if self.voice_name == target {
            return Ok(());
        }
        let (voice_name, voice) = load_voice_data(root, Some(&target))?;
        self.voice_name = voice_name;
        self.voice = voice;
        Ok(())
    }

    /// 24 kHz samples of the text, spoken at `speed` times the voice's pace.
    pub fn synthesize(&mut self, text: &str, speed: f32) -> Result<Vec<i16>> {
        if text.trim().is_empty() {
            return Ok(Vec::new());
        }
        let phonemes = self.phonemizer.lock().phonemize(text)?;
        let tokens: Vec<i64> = phonemes
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .filter_map(|character| self.vocab.get(&character).copied())
            .collect();
        if tokens.is_empty() {
            return Ok(Vec::new());
        }

        let space = self.vocab[&' '];
        let mut pcm = Vec::new();
        let mut remaining = tokens.as_slice();
        while !remaining.is_empty() {
            let end = chunk_end(remaining, space);
            let chunk = &remaining[..end];
            self.synthesize_chunk(chunk, speed, &mut pcm)?;
            remaining = &remaining[end..];
            while remaining.first() == Some(&space) {
                remaining = &remaining[1..];
            }
        }
        pcm.drain(..leading_padding(&pcm));
        Ok(pcm)
    }

    fn synthesize_chunk(&mut self, tokens: &[i64], speed: f32, pcm: &mut Vec<i16>) -> Result<()> {
        // The voice table is indexed by unpadded phoneme count minus one.
        let style_offset = (tokens.len() - 1) * STYLE_WIDTH;
        let style = self.voice[style_offset..style_offset + STYLE_WIDTH].to_vec();
        let mut padded = Vec::with_capacity(tokens.len() + 2);
        padded.push(0);
        padded.extend_from_slice(tokens);
        padded.push(0);

        let tokens = Tensor::from_array(([1, padded.len()], padded))?;
        let style = Tensor::from_array(([1, STYLE_WIDTH], style))?;
        let speed = Tensor::from_array(([1usize], vec![speed]))?;
        let outputs = self
            .session
            .run(ort::inputs!["tokens" => tokens, "style" => style, "speed" => speed])
            .context("running Kokoro inference")?;
        let audio = outputs
            .get("audio")
            .context("Kokoro returned no audio output")?;
        let (_, audio) = audio
            .try_extract_tensor::<f32>()
            .context("reading Kokoro audio")?;
        ensure!(!audio.is_empty(), "Kokoro returned empty audio");
        pcm.extend(
            audio
                .iter()
                .map(|&sample| (sample * 32_768.0).round() as i16),
        );
        Ok(())
    }
}

// Kokoro often emits ~300 ms of near-silence. At 24 kHz, keep 50 ms
// ahead of the first sample above -66 dBFS, and never trim inside speech.
fn leading_padding(pcm: &[i16]) -> usize {
    const PREROLL: usize = 24 * 50;
    const LIMIT: usize = 24 * 300;
    pcm.iter()
        .position(|sample| sample.unsigned_abs() > 16)
        .map_or(0, |first| first.saturating_sub(PREROLL).min(LIMIT))
}

fn chunk_end(tokens: &[i64], space: i64) -> usize {
    if tokens.len() <= MAX_TOKENS {
        return tokens.len();
    }
    // Prefer a nearby word boundary. A single very long word still fits in bounded chunks.
    let search_start = MAX_TOKENS / 2;
    tokens[search_start..=MAX_TOKENS]
        .iter()
        .rposition(|&token| token == space)
        .map_or(MAX_TOKENS, |index| search_start + index)
}

fn decode_voice(bytes: &[u8]) -> Result<Vec<f32>> {
    ensure!(
        bytes.len() == MAX_TOKENS * STYLE_WIDTH * size_of::<f32>(),
        "expected {MAX_TOKENS} Kokoro voice rows of {STYLE_WIDTH} float32 values, got {} bytes",
        bytes.len()
    );
    let voice: Vec<f32> = bytes
        .chunks_exact(size_of::<f32>())
        .map(|bytes| f32::from_le_bytes(bytes.try_into().unwrap()))
        .collect();
    ensure!(
        voice.iter().all(|value| value.is_finite()),
        "Kokoro voice contains non-finite values"
    );
    Ok(voice)
}

type Initialize = unsafe extern "C" fn(c_int, c_int, *const c_char, c_int) -> c_int;
type SetVoice = unsafe extern "C" fn(*const c_char) -> c_int;
type TextToPhonemes = unsafe extern "C" fn(*mut *const c_void, c_int, c_int) -> *const c_char;

struct Espeak {
    // Keep the shared library loaded for the lifetime of the function pointer.
    _library: Library,
    text_to_phonemes: TextToPhonemes,
}

impl Espeak {
    fn shared() -> Result<&'static Mutex<Self>> {
        // eSpeak's voice, cursor and returned IPA buffer are backed by process-global state.
        static ESPEAK: OnceLock<std::result::Result<Mutex<Espeak>, String>> = OnceLock::new();
        ESPEAK
            .get_or_init(|| {
                Self::load()
                    .map(Mutex::new)
                    .map_err(|error| format!("{error:#}"))
            })
            .as_ref()
            .map_err(|error| anyhow!("{error}"))
    }

    fn load() -> Result<Self> {
        // SAFETY: These signatures match speak_lib.h. The library remains loaded after init.
        unsafe {
            let library = Library::new("libespeak-ng.so.1")
                .context("loading libespeak-ng.so.1 for Kokoro phonemization")?;
            let initialize = *library.get::<Initialize>(b"espeak_Initialize\0")?;
            let set_voice = *library.get::<SetVoice>(b"espeak_SetVoiceByName\0")?;
            let text_to_phonemes = *library.get::<TextToPhonemes>(b"espeak_TextToPhonemes\0")?;
            const AUDIO_OUTPUT_SYNCHRONOUS: c_int = 2;
            const DONT_EXIT: c_int = 0x8000;
            ensure!(
                initialize(AUDIO_OUTPUT_SYNCHRONOUS, 0, ptr::null(), DONT_EXIT) > 0,
                "initializing eSpeak NG failed; check the system eSpeak NG data installation"
            );
            ensure!(
                set_voice(c"en-us".as_ptr()) == 0,
                "eSpeak NG could not select en-us"
            );
            Ok(Self {
                _library: library,
                text_to_phonemes,
            })
        }
    }

    fn phonemize(&mut self, text: &str) -> Result<String> {
        let mut result = String::new();
        let mut start = 0;
        let mut characters = text.char_indices().peekable();
        let mut previous = None;
        while let Some((index, character)) = characters.next() {
            let next = characters.peek().map(|&(_, next)| next);
            if preserve_punctuation(character, previous, next) {
                self.append_phonemes(&text[start..index], &mut result)?;
                result.push(character);
                start = index + character.len_utf8();
            }
            previous = Some(character);
        }
        self.append_phonemes(&text[start..], &mut result)?;
        Ok(result)
    }

    fn append_phonemes(&mut self, text: &str, result: &mut String) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        if text.starts_with(char::is_whitespace) {
            result.push(' ');
        }
        let input = CString::new(text.trim()).context("Kokoro input contains a NUL byte")?;
        if !input.as_bytes().is_empty() {
            let mut remaining = input.as_ptr().cast::<c_void>();
            let mut first = true;
            while !remaining.is_null() {
                let previous = remaining;
                const UTF8: c_int = 1;
                const IPA: c_int = 2;
                // SAFETY: eSpeak receives a cursor into the live, NUL-terminated input.
                // Its returned C string is read before the next call can overwrite it.
                let output = unsafe { (self.text_to_phonemes)(&mut remaining, UTF8, IPA) };
                ensure!(
                    previous != remaining,
                    "eSpeak NG made no progress phonemizing text"
                );
                if !output.is_null() {
                    let ipa = unsafe { CStr::from_ptr(output) }
                        .to_str()
                        .context("invalid eSpeak IPA")?
                        .trim();
                    if !ipa.is_empty() {
                        if !first {
                            result.push(' ');
                        }
                        result.push_str(ipa);
                        first = false;
                    }
                }
            }
        }
        if text.ends_with(char::is_whitespace) {
            result.push(' ');
        }
        Ok(())
    }
}

fn preserve_punctuation(character: char, previous: Option<char>, next: Option<char>) -> bool {
    match character {
        // Keep punctuation embedded in numbers and dot-separated names with eSpeak.
        '.' if previous.is_some_and(char::is_alphanumeric)
            && next.is_some_and(char::is_alphanumeric) =>
        {
            false
        }
        ',' | ':'
            if previous.is_some_and(|c| c.is_ascii_digit())
                && next.is_some_and(|c| c.is_ascii_digit()) =>
        {
            false
        }
        '.' | ',' | ':' | ';' | '!' | '?' | '—' | '…' | '"' | '(' | ')' | '“' | '”' => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_leading_padding_is_trimmed_and_soft_attacks_have_preroll() {
        assert_eq!(leading_padding(&[]), 0);
        assert_eq!(leading_padding(&[i16::MIN]), 0);
        let mut samples = vec![5; 24 * 500];
        assert_eq!(leading_padding(&samples), 0);
        samples[24 * 450] = 500;
        assert_eq!(leading_padding(&samples), 24 * 300);
        samples[24 * 310] = -17;
        assert_eq!(leading_padding(&samples), 24 * 260);
        samples[24] = 18;
        assert_eq!(leading_padding(&samples), 0);
    }

    #[test]
    fn chunks_fit_the_model_and_prefer_word_boundaries() {
        let mut tokens = vec![42; MAX_TOKENS + 5];
        assert_eq!(chunk_end(&tokens, 16), MAX_TOKENS);
        tokens[481] = 16;
        assert_eq!(chunk_end(&tokens, 16), 481);
        assert_eq!(chunk_end(&tokens[..MAX_TOKENS], 16), MAX_TOKENS);
    }

    #[test]
    fn punctuation_keeps_pronunciation_sensitive_text_intact() {
        assert!(!preserve_punctuation('.', Some('4'), Some('5')));
        assert!(!preserve_punctuation(',', Some('1'), Some('0')));
        assert!(!preserve_punctuation('’', Some('n'), Some('t')));
        assert!(preserve_punctuation(',', Some('o'), Some(' ')));
        assert!(preserve_punctuation('?', Some('e'), None));
    }

    #[test]
    fn decodes_the_little_endian_voice_table() {
        let mut bytes = vec![0; VOICE_BYTES];
        bytes[..4].copy_from_slice(&0.5_f32.to_le_bytes());
        assert_eq!(decode_voice(&bytes).unwrap()[0], 0.5);
        assert!(decode_voice(&bytes[..4]).is_err());
    }

    #[test]
    fn lists_valid_kokoro_voices_and_rejects_unsafe_names() {
        let dir = std::env::temp_dir().join(format!(
            "buadive-kokoro-voices-{}",
            buadive_core::Uuid::new_v4()
        ));
        fs::create_dir_all(&dir).unwrap();
        let valid = vec![0u8; VOICE_BYTES];
        fs::write(dir.join("af_heart.f32"), &valid).unwrap();
        fs::write(dir.join("am_michael.f32"), &valid).unwrap();
        fs::write(dir.join("broken.f32"), b"short").unwrap();
        fs::write(dir.join("notes.txt"), &valid).unwrap();

        assert_eq!(available_voices(&dir), vec!["am_michael", "af_heart"]);
        assert_eq!(resolve_voice_name(&dir, Some("af_heart")), "af_heart");
        assert_eq!(resolve_voice_name(&dir, Some("missing")), DEFAULT_VOICE);
        assert_eq!(resolve_voice_name(&dir, Some("../af_heart")), DEFAULT_VOICE);
        assert_eq!(voice_label("am_michael"), "Michael (US, am_michael)");
        assert_eq!(voice_label("bf_emma"), "Emma (UK, bf_emma)");

        let _ = fs::remove_dir_all(&dir);
    }
}
