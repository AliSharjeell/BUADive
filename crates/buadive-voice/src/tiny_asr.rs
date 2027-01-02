//! Telegram's TinyASR (<https://github.com/dkaraush/tinyasr>): one small int4 model per language,
//! decoded in pure Rust on the CPU. It needs no speech library, only its model file and the Silero
//! VAD the app already has.

use crate::ffi::ModelInfo;
use anyhow::{anyhow, Context, Result};
use std::path::Path;

/// The language of a built-in TinyASR model file, which is named `tinyasr-<language>.tzf`.
pub(crate) fn language_of(model: &Path) -> Option<&str> {
    model.file_name()?.to_str()?.strip_prefix("tinyasr-")?.strip_suffix(".tzf")
}

/// Whether the path names an uncompressed TinyASR model file, by extension or by its TZF header.
pub(crate) fn is_tzf(model: &Path) -> bool {
    if model
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("tzf"))
    {
        return true;
    }
    use std::io::Read;
    let mut magic = [0u8; 4];
    std::fs::File::open(model)
        .and_then(|mut file| file.read_exact(&mut magic))
        .is_ok()
        && &magic[..3] == b"TZF"
        && (b'1'..=b'7').contains(&magic[3])
}

fn tzf_variant(bytes: &[u8]) -> Result<&'static str> {
    if bytes.len() < 4 || &bytes[..3] != b"TZF" {
        return Err(anyhow!("not a TinyASR TZF model"));
    }
    match bytes[3] {
        b'1' => Ok("TZF1"),
        b'2' => Ok("TZF2"),
        b'3' => Ok("TZF3"),
        b'4' => Ok("TZF4"),
        b'5' => Ok("TZF5"),
        b'6' => Ok("TZF6"),
        b'7' => Ok("TZF7"),
        _ => Err(anyhow!("unsupported TinyASR TZF version")),
    }
}

fn read_model(model: &Path) -> Result<Vec<u8>> {
    std::fs::read(model).with_context(|| format!("STT model not found at {}", model.display()))
}

fn read_vad(vad: &Path) -> Result<Vec<u8>> {
    std::fs::read(vad).with_context(|| format!("Silero VAD not found at {}", vad.display()))
}

fn load_models(model: &Path, vad: &Path) -> Result<(tinyasr::Models, Vec<String>, &'static str)> {
    let asr = read_model(model)?;
    let variant = tzf_variant(&asr)?;
    let vad = read_vad(vad)?;
    let models = tinyasr::Models::load(tinyasr::Files { asr: &asr, vad: &vad })
        .map_err(|e| anyhow!("TinyASR could not load {}: {e}", model.display()))?;
    let languages = models.langs().into_iter().map(str::to_string).collect();
    Ok((models, languages, variant))
}

fn model_info(variant: &str, languages: Vec<String>) -> ModelInfo {
    let supports_language_detect = languages.len() > 1;
    ModelInfo {
        arch: "tinyasr".into(),
        variant: variant.into(),
        name: String::new(),
        languages,
        supports_language_detect,
        supports_streaming: false,
        max_audio_ms: 0,
    }
}

pub(crate) struct TinyAsr {
    models: tinyasr::Models,
    languages: Vec<String>,
}

impl TinyAsr {
    pub fn load(model: &Path, vad: &Path, n_threads: i32) -> Result<Self> {
        let language = language_of(model)
            .with_context(|| format!("{} is not a TinyASR model", model.display()))?
            .to_string();
        let (mut models, available, _) = load_models(model, vad)?;
        // Asked for a language the model lacks, the library quietly picks among its own instead.
        let Some(language) = available.iter().find(|l| l.eq_ignore_ascii_case(&language)).cloned() else {
            return Err(anyhow!("{} has no {language} speech", model.display()));
        };
        models.set_threads(n_threads.clamp(1, 16) as usize);
        Ok(Self { models, languages: vec![language] })
    }

    /// Loads a user-added TZF model. `language` picks one of the model's languages; `None` lets
    /// the model choose when it knows several.
    pub fn load_custom(
        model: &Path,
        vad: &Path,
        n_threads: i32,
        language: Option<&str>,
    ) -> Result<(Self, ModelInfo)> {
        let (mut models, available, variant) = load_models(model, vad)?;
        let languages = match language.map(str::trim).filter(|code| !code.is_empty()) {
            Some(code) => {
                let Some(picked) = available.iter().find(|l| l.eq_ignore_ascii_case(code)).cloned() else {
                    return Err(if available.is_empty() {
                        anyhow!("{} does not list any languages", model.display())
                    } else {
                        anyhow!(
                            "{} does not support the language {code}. It supports: {}",
                            model.display(),
                            available.join(", ")
                        )
                    });
                };
                vec![picked]
            }
            None => {
                if available.is_empty() {
                    return Err(anyhow!("{} does not list any languages", model.display()));
                }
                available.clone()
            }
        };
        models.set_threads(n_threads.clamp(1, 16) as usize);
        let info = model_info(variant, available);
        Ok((Self { models, languages }, info))
    }

    pub fn inspect(model: &Path, vad: &Path) -> Result<ModelInfo> {
        let (_models, languages, variant) = load_models(model, vad)?;
        Ok(model_info(variant, languages))
    }

    pub fn allows_fuzzy_names(&self) -> bool {
        self.languages.iter().all(|language| {
            let language = language.to_ascii_lowercase();
            language == "en" || language.starts_with("en-") || language.starts_with("en_")
        })
    }

    pub fn transcribe(&self, samples_16k: &[f32]) -> String {
        let mut text = String::new();
        let languages: Vec<&str> = self.languages.iter().map(String::as_str).collect();
        let pieces = tinyasr::Transcription::new(
            &self.models,
            samples_16k,
            &languages,
            tinyasr::DEFAULT_BEAM,
        );
        for word in pieces.flatten() {
            if !word.join && !text.is_empty() {
                text.push(' ');
            }
            text.push_str(&word.text);
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_language_comes_from_the_file_name() {
        assert_eq!(language_of(Path::new("models/tinyasr-bn.tzf")), Some("bn"));
        assert_eq!(language_of(Path::new("tinyasr-tr.tzf")), Some("tr"));
        assert_eq!(language_of(Path::new("tinyasr-tr.tzf.gz")), None);
        assert_eq!(language_of(Path::new("cohere-transcribe-2.0-nano-Q4_K_M.gguf")), None);
    }

    #[test]
    fn recognizes_tzf_paths_and_headers() {
        assert!(is_tzf(Path::new(r"C:\models\custom-models\shenava\shenava-rizeh-v1.6.tzf")));
        assert!(is_tzf(Path::new("model.TZF")));
        assert!(!is_tzf(Path::new("model.tzf.gz")));
        assert!(!is_tzf(Path::new("model.gguf")));
        let dir = std::env::temp_dir().join(format!("buadive-tzf-{}", buadive_core::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let staged = dir.join("model.tzf.part");
        std::fs::write(&staged, b"TZF3rest").unwrap();
        assert!(is_tzf(&staged), "download staging files are recognized by their header");
        let gguf = dir.join("model.gguf.part");
        std::fs::write(&gguf, b"GGUFrest").unwrap();
        assert!(!is_tzf(&gguf));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(tzf_variant(b"TZF3rest").unwrap(), "TZF3");
        assert_eq!(tzf_variant(b"TZF7rest").unwrap(), "TZF7");
        assert!(tzf_variant(b"GGUFrest").is_err());
        assert!(tzf_variant(b"TZF9rest").is_err());
        assert!(tzf_variant(b"TZF").is_err());
    }

    #[test]
    #[ignore = "set BUADIVE_TINYASR_MODEL and BUADIVE_TINYASR_VAD to downloaded files"]
    fn a_downloaded_model_loads_and_hears_silence_as_nothing() {
        let model = std::env::var("BUADIVE_TINYASR_MODEL").unwrap();
        let vad = std::env::var("BUADIVE_TINYASR_VAD").unwrap();
        let engine = TinyAsr::load(Path::new(&model), Path::new(&vad), 2).unwrap();
        assert_eq!(engine.transcribe(&[0.0; 16_000]), "");
    }
}
