use anyhow::{anyhow, Context, Result};
use libloading::Library;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::Path;
use std::time::{Duration, Instant};

pub const TRANSCRIBE_OK: c_int = 0;
pub const TRANSCRIBE_ERR_OUTPUT_REPETITION: c_int = 19;
pub const TRANSCRIBE_BACKEND_AUTO: c_int = 0;
pub const TRANSCRIBE_BACKEND_CPU: c_int = 1;
pub const TRANSCRIBE_BACKEND_VULKAN: c_int = 3;
/// Apple Silicon uses Metal via AUTO; Intel macOS wheels ship CPU ggml without Metal.
const GPU_BACKEND: c_int = if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
    TRANSCRIBE_BACKEND_CPU
} else if cfg!(target_os = "macos") {
    TRANSCRIBE_BACKEND_AUTO
} else {
    TRANSCRIBE_BACKEND_VULKAN
};

pub const TRANSCRIBE_ABI_MODEL_LOAD_PARAMS: c_int = 0;
pub const TRANSCRIBE_ABI_SESSION_PARAMS: c_int = 1;
pub const TRANSCRIBE_ABI_RUN_PARAMS: c_int = 2;
pub const TRANSCRIBE_ABI_STREAM_PARAMS: c_int = 3;
pub const TRANSCRIBE_ABI_CAPABILITIES: c_int = 4;
pub const TRANSCRIBE_ABI_STREAM_UPDATE: c_int = 9;
pub const TRANSCRIBE_ABI_STREAM_TEXT: c_int = 10;
pub const TRANSCRIBE_ROLE_ASR: u32 = 1;

pub const TRANSCRIBE_EXT_KIND_MOONSHINE_STREAMING_STREAM: u32 = 1414746957;
pub const TRANSCRIBE_EXT_KIND_PARAKEET_STREAM: u32 = 1414744912;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct TranscribeExt {
    pub size: u64,
    pub kind: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct TranscribeMoonshineStreamingStreamExt {
    pub ext: TranscribeExt,
    pub min_decode_interval_ms: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct TranscribeParakeetStreamExt {
    pub ext: TranscribeExt,
    pub att_context_right: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct TranscribeModelLoadParams {
    pub struct_size: u64,
    pub backend: c_int,
    pub device: *mut c_void,
    pub no_mmap: bool,
    pub metadata_only: bool,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct TranscribeSessionParams {
    pub struct_size: u64,
    pub n_threads: c_int,
    pub kv_type: c_int,
    pub n_ctx: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct TranscribeRunParams {
    pub struct_size: u64,
    pub task: c_int,
    pub timestamps: c_int,
    pub pnc: c_int,
    pub itn: c_int,
    pub diarize: c_int,
    pub language: *const c_char,
    pub target_language: *const c_char,
    pub keep_special_tags: bool,
    pub family: *const TranscribeExt,
    pub spec_k_drafts: i32,
    pub vocabulary: *const *const c_char,
    pub n_vocabulary: i32,
    pub prompt: *const c_char,
    pub prefix: *const c_char,
    pub transcript_style: c_int,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct TranscribeStreamParams {
    pub struct_size: u64,
    pub family: *const TranscribeExt,
    pub commit_policy: c_int,
    pub stable_prefix_agreement_n: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct TranscribeStreamUpdate {
    pub struct_size: u64,
    pub result_changed: bool,
    pub is_final: bool,
    pub revision: i32,
    pub input_received_ms: i64,
    pub audio_committed_ms: i64,
    pub buffered_ms: i64,
    pub committed_changed: bool,
    pub tentative_changed: bool,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct TranscribeCapabilities {
    pub struct_size: u64,
    pub native_sample_rate: i32,
    pub n_languages: c_int,
    pub languages: *const *const c_char,
    pub max_timestamp_kind: c_int,
    pub supports_language_detect: bool,
    pub supports_translate: bool,
    pub supports_streaming: bool,
    pub supports_spec_decode: bool,
    pub max_audio_ms: i64,
    pub n_translate_target_languages: c_int,
    pub translate_target_languages: *const *const c_char,
}

/// What the speech runtime reports about the loaded model. Filled from transcribe.cpp's model
/// introspection API when the installed DLL exposes it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelInfo {
    pub arch: String,
    pub variant: String,
    pub name: String,
    pub languages: Vec<String>,
    pub supports_language_detect: bool,
    pub supports_streaming: bool,
    pub max_audio_ms: i64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct TranscribeStreamText {
    pub struct_size: u64,
    pub full_text: *const c_char,
    pub full_text_bytes: u64,
    pub committed_text: *const c_char,
    pub committed_text_bytes: u64,
    pub tentative_text: *const c_char,
    pub tentative_text_bytes: u64,
    pub raw_tentative_start_bytes: u64,
}

type FnAbiStructSize = unsafe extern "C" fn(c_int) -> usize;
type FnInitBackends = unsafe extern "C" fn(*const c_char) -> c_int;
type FnVersion = unsafe extern "C" fn() -> *const c_char;
type FnStatusString = unsafe extern "C" fn(c_int) -> *const c_char;
type FnModelLoadParamsInit = unsafe extern "C" fn(*mut TranscribeModelLoadParams);
type FnSessionParamsInit = unsafe extern "C" fn(*mut TranscribeSessionParams);
type FnRunParamsInit = unsafe extern "C" fn(*mut TranscribeRunParams);
type FnStreamParamsInit = unsafe extern "C" fn(*mut TranscribeStreamParams);
type FnStreamUpdateInit = unsafe extern "C" fn(*mut TranscribeStreamUpdate);
type FnStreamTextInit = unsafe extern "C" fn(*mut TranscribeStreamText);
type FnMoonshineExtInit = unsafe extern "C" fn(*mut TranscribeMoonshineStreamingStreamExt);
type FnParakeetExtInit = unsafe extern "C" fn(*mut TranscribeParakeetStreamExt);
type FnOpen = unsafe extern "C" fn(
    *const c_char,
    *const TranscribeModelLoadParams,
    *const TranscribeSessionParams,
    *mut *mut c_void,
) -> c_int;
type FnClose = unsafe extern "C" fn(*mut c_void);
type FnRun = unsafe extern "C" fn(
    *mut c_void,
    *const f32,
    c_int,
    *const TranscribeRunParams,
) -> c_int;
type FnFullText = unsafe extern "C" fn(*mut c_void) -> *const c_char;
type FnStreamBegin = unsafe extern "C" fn(
    *mut c_void,
    *const TranscribeRunParams,
    *const TranscribeStreamParams,
) -> c_int;
type FnStreamFeed = unsafe extern "C" fn(
    *mut c_void,
    *const f32,
    c_int,
    *mut TranscribeStreamUpdate,
) -> c_int;
type FnStreamFinalize =
    unsafe extern "C" fn(*mut c_void, *mut TranscribeStreamUpdate) -> c_int;
type FnStreamGetText =
    unsafe extern "C" fn(*mut c_void, *mut TranscribeStreamText) -> c_int;
type FnStreamReset = unsafe extern "C" fn(*mut c_void);
type FnGetModel = unsafe extern "C" fn(*const c_void) -> *const c_void;
type FnModelString = unsafe extern "C" fn(*const c_void) -> *const c_char;
type FnModelMeta = unsafe extern "C" fn(*const c_void, *const c_char) -> *const c_char;
type FnCapsInit = unsafe extern "C" fn(*mut TranscribeCapabilities);
type FnModelCaps =
    unsafe extern "C" fn(*const c_void, *mut TranscribeCapabilities) -> c_int;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SttModelFamily {
    CohereTranscribe2,
    MoonshineStreaming,
    ParakeetNemotron,
    ParakeetUltra,
    GigaAm,
    GigaAmMultilingual,
    Qwen3Asr,
    WhisperUrdu,
    WhisperSindhi,
    WhisperBengali,
    WhisperTurkish,
    IndicFlexBengali,
    WhisperHebrew,
    TinyAsr,
    Generic,
    /// A model added from a Hugging Face link. Decoding strategy and language come from the
    /// runtime's model introspection and the user's saved language, not from the file name.
    Custom,
}

impl SttModelFamily {
    /// Samples to collect before the first partial of a window.
    fn first_decode_len(self) -> usize {
        match self {
            // On the first ~400 ms GigaAM guesses words such as "Okay." for Russian speech.
            // From 600 ms on it returns the start of the real word, and a full "Стоп".
            Self::GigaAm => 9_600,
            // Wait 500 ms before the first Cohere 2 partial so clicks/breaths never trigger junk.
            Self::CohereTranscribe2 | Self::ParakeetUltra | Self::TinyAsr => 8_000,
            // Whisper pads even a one-second preview to 30 seconds. Sindhi can also
            // invent long continuations on incomplete audio. Let the pause, window
            // limit or finalization decode the clause once, before any preview.
            Self::WhisperSindhi => self.max_window_len(),
            // Below about a second Qwen3 turns Indonesian speech into unrelated words.
            Self::Qwen3Asr | Self::WhisperUrdu | Self::IndicFlexBengali | Self::WhisperTurkish | Self::WhisperBengali | Self::WhisperHebrew | Self::Custom => 16_000,
            _ => 0,
        }
    }

    /// Has no usable streaming mode here, so partials come from repeated `transcribe_run()` calls.
    fn is_windowed(self) -> bool {
        matches!(self, Self::CohereTranscribe2 | Self::MoonshineStreaming | Self::ParakeetUltra
            | Self::GigaAm | Self::GigaAmMultilingual | Self::Qwen3Asr | Self::WhisperUrdu | Self::WhisperSindhi | Self::IndicFlexBengali | Self::WhisperTurkish | Self::WhisperBengali | Self::WhisperHebrew
            | Self::TinyAsr | Self::Custom)
    }

    /// Moonshine is English-only and GigaAM v4 detects its two languages itself. Both reject a language tag.
    /// GigaAM Multilingual detects its 21 languages when there is none.
    /// Cohere 2 detects its 14 languages when there is none, and Parakeet Ultra always detects its 25.
    /// Qwen3 accepts one, but with "id" it translates some English speech into Indonesian.
    /// The Whisper fine-tunes only transcribe their owned language well, so they force it.
    fn language(self, cohere_vietnamese: bool, romanian: bool) -> Option<&'static CStr> {
        match self {
            Self::WhisperUrdu => Some(c"ur"),
            Self::WhisperSindhi => Some(c"sd"),
            Self::WhisperTurkish => Some(c"tr"),
            Self::WhisperBengali | Self::IndicFlexBengali => Some(c"bn"),
            // Training on Hebrew weakened its language detection, so it always needs the tag.
            Self::WhisperHebrew => Some(c"he"),
            Self::CohereTranscribe2 if cohere_vietnamese => Some(c"vi"),
            Self::GigaAmMultilingual if romanian => Some(c"ro"),
            Self::CohereTranscribe2 | Self::MoonshineStreaming | Self::ParakeetUltra | Self::GigaAm
            | Self::GigaAmMultilingual | Self::Qwen3Asr | Self::TinyAsr | Self::Custom => None,
            Self::ParakeetNemotron | Self::Generic => Some(c"en"),
        }
    }

    /// [`Self::language`], or Korean when Cohere 2 is pinned to it and not to Vietnamese.
    fn pinned_language(self, cohere_vietnamese: bool, cohere_korean: bool, romanian: bool) -> Option<&'static CStr> {
        self.language(cohere_vietnamese, romanian)
            .or((cohere_korean && self == Self::CohereTranscribe2).then_some(c"ko"))
    }

    /// When output starts looping, the engine drops the repeats and keeps the text before them.
    /// Qwen3 does this now and then on real speech, and losing the whole window would be worse.
    /// Custom models get the same salvage path because a lost window is worse than a trimmed one.
    fn has_transcript(self, status: c_int) -> bool {
        status == TRANSCRIBE_OK
            || (matches!(self, Self::Qwen3Asr | Self::Custom) && status == TRANSCRIBE_ERR_OUTPUT_REPETITION)
    }

    /// Longest window to decode in one go. Qwen3 needs over a second for 12 s of audio even on a fast CPU.
    /// GigaAM Multilingual encodes up to 25 s at once, and cutting it earlier can cost words (see below).
    fn max_window_len(self) -> usize {
        match self {
            Self::Qwen3Asr => 128_000,
            Self::GigaAmMultilingual => 400_000,
            _ => 192_000,
        }
    }

    /// Whether a window may end at a 128 ms dip between two words. GigaAM Multilingual often skips
    /// everything up to the next sentence when the sound starts in the middle of one.
    fn splits_between_words(self) -> bool {
        self != Self::GigaAmMultilingual
    }

    /// How much of the silence after the last word to decode. While the app waits to see whether the
    /// speaker goes on, Parakeet Ultra turns a correct "Derulează în sus." into "Derulea zansus.".
    fn max_quiet_tail(self) -> usize {
        match self {
            Self::ParakeetUltra => 2_048, // 128 ms @ 16kHz
            Self::GigaAmMultilingual => 4_800, // 300 ms, with 128 ms it misread two more words in long phrases
            _ => usize::MAX,
        }
    }

    fn uses_cohere_tail(self) -> bool {
        cfg!(target_os = "linux") && self == Self::CohereTranscribe2
    }

    /// Whisper Turbo needs about 5 s for each phrase on a desktop CPU and under 0.1 s on its GPU.
    fn prefers_gpu(self) -> bool {
        matches!(self, Self::WhisperHebrew)
    }

    /// Cohere on Linux, Parakeet Ultra, GigaAM Multilingual and Qwen3 wait for at least 1.5x as much new audio
    /// as the previous decode took, so synchronous partials don't build up a backlog on slower CPUs.
    fn decode_cadence(self, window_len: usize, last_decode: Duration) -> usize {
        let base = if window_len <= 48_000 {
            6_720 // 420ms @ 16kHz
        } else if window_len <= 80_000 {
            11_200 // 700ms @ 16kHz
        } else {
            16_000 // 1000ms @ 16kHz
        };
        if matches!(self, Self::ParakeetUltra | Self::GigaAmMultilingual | Self::Qwen3Asr | Self::WhisperUrdu | Self::WhisperSindhi | Self::IndicFlexBengali | Self::WhisperTurkish | Self::WhisperBengali | Self::WhisperHebrew | Self::TinyAsr | Self::Custom) || self.uses_cohere_tail() {
            base.max((last_decode.as_secs_f64() * 1.5 * 16_000.0) as usize)
        } else {
            base
        }
    }
}

fn detect_model_family_and_label(model_path: &Path) -> (SttModelFamily, String) {
    let stem = model_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Local STT");
    let lower = stem.to_ascii_lowercase();
    if let Some(language) = crate::tiny_asr::language_of(model_path) {
        let language = match language {
            "bn" => "Bengali",
            "en" => "English",
            "tr" => "Turkish",
            other => other,
        };
        (SttModelFamily::TinyAsr, format!("TinyASR ({language})"))
    } else if lower.contains("cohere") {
        let label = if lower.contains("nano") {
            "Cohere Transcribe 2 Nano"
        } else if lower.contains("2.0") || lower.contains("2-") {
            "Cohere Transcribe 2"
        } else {
            "Cohere Transcribe"
        };
        (SttModelFamily::CohereTranscribe2, label.to_string())
    } else if lower.contains("moonshine") {
        let label = if lower.contains("medium") {
            "Moonshine Medium Streaming"
        } else if lower.contains("small") {
            "Moonshine Small Streaming"
        } else if lower.contains("tiny") {
            "Moonshine Tiny Streaming"
        } else {
            "Moonshine Streaming"
        };
        (SttModelFamily::MoonshineStreaming, label.to_string())
    } else if lower.contains("gigaam-multilingual") {
        (SttModelFamily::GigaAmMultilingual, "GigaAM Multilingual v2".to_string())
    } else if lower.contains("gigaam") {
        let label = if lower.contains("v4") { "GigaAM v4" } else { "GigaAM" };
        (SttModelFamily::GigaAm, label.to_string())
    } else if lower == "whisper-small-sindhi-transcribe-q5_k_m" {
        (SttModelFamily::WhisperSindhi, "Whisper Small (Sindhi, Pakistan)".to_string())
    } else if lower == "whisper-small-q5_k_m" {
        (SttModelFamily::WhisperUrdu, "Whisper Small (Urdu, Pakistan)".to_string())
    } else if lower == "indic-transcribe-flex-q8_0" {
        (SttModelFamily::IndicFlexBengali, "Indic-Transcribe-Flex (Bengali)".to_string())
    } else if lower == "whisper-medium-q8_0" {
        (SttModelFamily::WhisperTurkish, "Whisper Medium (Türkçe)".to_string())
    } else if lower.contains("bengali") {
        (SttModelFamily::WhisperBengali, "Whisper Medium (Bengali)".to_string())
    } else if lower.contains("ivrit") {
        (SttModelFamily::WhisperHebrew, "ivrit.ai Whisper Turbo (Hebrew)".to_string())
    } else if lower.contains("qwen3-asr") {
        (SttModelFamily::Qwen3Asr, "Qwen3-ASR".to_string())
    } else if lower.contains("parakeet-ultra") {
        (SttModelFamily::ParakeetUltra, "Parakeet Ultra".to_string())
    } else if lower.contains("nemotron") {
        (
            SttModelFamily::ParakeetNemotron,
            "Nemotron 3.5 Streaming".to_string(),
        )
    } else if lower.contains("parakeet") {
        (
            SttModelFamily::ParakeetNemotron,
            "Parakeet Streaming".to_string(),
        )
    } else {
        (SttModelFamily::Generic, stem.to_string())
    }
}

/// Bounded sliding-window incremental decoder for Moonshine Streaming, GigaAM and Qwen3-ASR GGUF.
///
/// GigaAM and Qwen3-ASR have no streaming mode in transcribe.cpp, so repeated `transcribe_run()` is the only way to get partials.
///
/// `transcribe.cpp 0.6.0`'s `stream_feed()` re-runs the full Moonshine encoder on every
/// `feed()` call (~0.5x real-time on CPU), whereas `transcribe_run()` runs at ~7–8x real-time!
/// Buffering PCM and invoking `transcribe_run()` every ~800ms (with automatic clause commits at
/// >=260ms breath pauses and an 8s window cap) delivers ~2x real-time streaming with 200–600ms
/// partial latency and zero silence hallucinations.
#[derive(Default)]
struct MoonshineWindowedStream {
    committed: String,
    active_text: String,
    window_pcm: Vec<f32>,
    preroll_pcm: Vec<f32>,
    voiced_samples: usize,
    quiet_samples: usize,
    #[cfg(target_os = "linux")]
    last_voiced_end: usize,
    last_decoded_len: usize,
    last_decode: Duration,
}

impl MoonshineWindowedStream {
    // Let Cohere decode the last word during the existing VAD wait. Keep all
    // samples until the utterance ends in case the speaker continues.
    #[cfg(target_os = "linux")]
    const COHERE_TAIL: usize = 5_120; // 320 ms at 16 kHz

    fn reset(&mut self) {
        self.committed.clear();
        self.clear_window();
    }

    fn clear_window(&mut self) {
        self.active_text.clear();
        self.window_pcm.clear();
        self.preroll_pcm.clear();
        self.voiced_samples = 0;
        self.quiet_samples = 0;
        self.last_decoded_len = 0;
        #[cfg(target_os = "linux")]
        {
            self.last_voiced_end = 0;
            self.last_decode = Duration::ZERO;
        }
    }

    fn append_frame(&mut self, samples: &[f32], voiced: bool) {
        self.window_pcm.extend_from_slice(samples);
        if voiced {
            self.voiced_samples += samples.len();
            // Even soft voiced audio invalidates an earlier tail decode. The
            // RMS-based breath detector alone cannot establish that here.
            #[cfg(target_os = "linux")]
            { self.last_voiced_end = self.window_pcm.len(); }
        }
        let energy = samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32;
        if !voiced || energy.sqrt() < 0.0020 {
            self.quiet_samples += samples.len();
        } else {
            self.quiet_samples = 0;
        }
    }

    /// Samples worth decoding: everything except silence at the end that only confuses the model.
    fn speech_len(&self, family: SttModelFamily) -> usize {
        self.window_pcm.len() - self.quiet_samples.saturating_sub(family.max_quiet_tail()).min(self.window_pcm.len())
    }

    #[cfg(not(target_os = "linux"))]
    fn has_decoded_tail(&self, _: SttModelFamily) -> bool {
        false
    }

    #[cfg(target_os = "linux")]
    fn has_decoded_tail(&self, family: SttModelFamily) -> bool {
        family == SttModelFamily::CohereTranscribe2
            && self.last_decoded_len >= self.last_voiced_end + Self::COHERE_TAIL
            && !self.active_text.is_empty()
    }

    fn partial_due(&self, family: SttModelFamily) -> bool {
        let len = self.window_pcm.len();
        if self.voiced_samples < 5_120 || len < family.first_decode_len() {
            return false;
        }
        #[cfg(target_os = "linux")]
        if family == SttModelFamily::CohereTranscribe2 {
            let tail_end = self.last_voiced_end + Self::COHERE_TAIL;
            if len >= tail_end {
                // Try once per pause. An empty result still gets a full decode at finalize.
                return self.last_decoded_len < tail_end;
            }
        }
        len.saturating_sub(self.last_decoded_len) >= family.decode_cadence(len, self.last_decode)
    }

    fn combined_text(&self) -> String {
        join_clauses(&self.committed, &self.active_text)
    }

    fn push_preroll(&mut self, samples: &[f32]) {
        const MAX_PREROLL: usize = 2_560; // 160ms @ 16kHz
        self.preroll_pcm.extend_from_slice(samples);
        if self.preroll_pcm.len() > MAX_PREROLL {
            let excess = self.preroll_pcm.len() - MAX_PREROLL;
            self.preroll_pcm.drain(..excess);
        }
    }
}

fn join_clauses(left: &str, right: &str) -> String {
    let l = left.trim();
    let r = right.trim();
    match (l.is_empty(), r.is_empty()) {
        (true, true) => String::new(),
        (false, true) => l.to_string(),
        (true, false) => r.to_string(),
        (false, false) => format!("{l} {r}"),
    }
}

/// Local streaming speech recognition: the native `transcribe.dll` (Cohere, Whisper, Parakeet, etc.)
/// or the built-in TinyASR.
pub struct TranscribeEngine {
    backend: Backend,
    model_family: SttModelFamily,
    cohere_vietnamese: bool,
    cohere_korean: bool,
    romanian_speech: bool,
    model_label: String,
    stream_active: bool,
    moonshine_window: MoonshineWindowedStream,
    model_info: Option<ModelInfo>,
    custom_language: Option<CString>,
    custom_max_window: usize,
}

enum Backend {
    Native(Box<Native>),
    TinyAsr(Box<crate::tiny_asr::TinyAsr>),
}

/// A model opened in `transcribe.dll`.
struct Native {
    _lib: Library,
    session: *mut c_void,
    version: String,
    fn_status_string: FnStatusString,
    fn_run_params_init: FnRunParamsInit,
    fn_stream_params_init: FnStreamParamsInit,
    fn_stream_update_init: FnStreamUpdateInit,
    fn_stream_text_init: FnStreamTextInit,
    fn_moonshine_ext_init: Option<FnMoonshineExtInit>,
    fn_parakeet_ext_init: Option<FnParakeetExtInit>,
    fn_close: FnClose,
    fn_run: Option<FnRun>,
    fn_full_text: Option<FnFullText>,
    fn_stream_begin: FnStreamBegin,
    fn_stream_feed: FnStreamFeed,
    fn_stream_finalize: FnStreamFinalize,
    fn_stream_get_text: FnStreamGetText,
    fn_stream_reset: FnStreamReset,
}

// TranscribeEngine owns its session pointer exclusively and is accessed from a single voice worker thread.
unsafe impl Send for TranscribeEngine {}

fn custom_window_len(max_audio_ms: i64) -> usize {
    let window = if max_audio_ms > 0 {
        (max_audio_ms as u64).saturating_mul(16).min(usize::MAX as u64) as usize
    } else {
        192_000
    };
    window.clamp(16_000, 192_000)
}

fn is_custom_model_path(path: &Path) -> bool {
    path.components()
        .any(|c| c.as_os_str().to_string_lossy().eq_ignore_ascii_case("custom-models"))
}

unsafe fn read_c_string(ptr: *const c_char) -> String {
    if ptr.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(ptr) }.to_string_lossy().to_string()
    }
}

unsafe fn read_model_info(
    session: *mut c_void,
    fn_get_model: Option<FnGetModel>,
    fn_model_arch: Option<FnModelString>,
    fn_model_variant: Option<FnModelString>,
    fn_model_meta: Option<FnModelMeta>,
    fn_caps_init: Option<FnCapsInit>,
    fn_model_caps: Option<FnModelCaps>,
) -> Option<ModelInfo> {
    let get_model = fn_get_model?;
    let model = unsafe { get_model(session) };
    if model.is_null() {
        return None;
    }
    let mut info = ModelInfo::default();
    if let Some(f) = fn_model_arch {
        info.arch = unsafe { read_c_string(f(model)) };
    }
    if let Some(f) = fn_model_variant {
        info.variant = unsafe { read_c_string(f(model)) };
    }
    if let Some(f) = fn_model_meta {
        if let Ok(key) = CString::new("general.name") {
            info.name = unsafe { read_c_string(f(model, key.as_ptr())) };
        }
    }
    if let (Some(init), Some(caps_fn)) = (fn_caps_init, fn_model_caps) {
        unsafe {
            let mut caps: TranscribeCapabilities = std::mem::zeroed();
            init(&mut caps);
            if caps_fn(model, &mut caps) == TRANSCRIBE_OK {
                if !caps.languages.is_null() && caps.n_languages > 0 {
                    let langs = std::slice::from_raw_parts(caps.languages, caps.n_languages as usize);
                    info.languages = langs
                        .iter()
                        .filter_map(|ptr| {
                            let code = read_c_string(*ptr);
                            (!code.is_empty()).then_some(code)
                        })
                        .collect();
                }
                info.supports_language_detect = caps.supports_language_detect;
                info.supports_streaming = caps.supports_streaming;
                info.max_audio_ms = caps.max_audio_ms;
            }
        }
    }
    Some(info)
}

impl TranscribeEngine {
    pub fn load_for_voice(cfg: &buadive_core::VoiceConfig) -> Result<Self> {
        let model = Path::new(&cfg.stt_model_path);
        let vad = Path::new(&cfg.vad_model_path);
        let custom = cfg.active_custom_speech_model();
        let custom_path = custom.is_some() || is_custom_model_path(model);
        let mut engine = if custom_path {
            let language = custom.and_then(|m| m.resolved_language()).map(str::to_owned);
            Self::load_custom(
                Path::new(&cfg.transcribe_dll_path),
                vad,
                model,
                cfg.n_threads,
                cfg.use_vulkan,
                language.as_deref(),
            )?
        } else if crate::tiny_asr::language_of(model).is_some() {
            Self::load_tiny_asr(model, vad, cfg.n_threads)?
        } else {
            Self::load(Path::new(&cfg.transcribe_dll_path), model, cfg.n_threads, cfg.use_vulkan)?
        };
        engine.cohere_vietnamese = cfg.cohere_vietnamese;
        engine.cohere_korean = cfg.cohere_korean;
        engine.romanian_speech = cfg.romanian_speech;
        Ok(engine)
    }

    fn load_tiny_asr(model_path: &Path, vad_path: &Path, n_threads: i32) -> Result<Self> {
        let tiny = crate::tiny_asr::TinyAsr::load(model_path, vad_path, n_threads)?;
        Ok(Self::new(Backend::TinyAsr(Box::new(tiny)), model_path, None, false, None))
    }

    fn new(
        backend: Backend,
        model_path: &Path,
        model_info: Option<ModelInfo>,
        custom: bool,
        language: Option<&str>,
    ) -> Self {
        let (model_family, model_label) = if custom {
            let label = model_info
                .as_ref()
                .map(|info| info.name.trim())
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    model_path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("Custom STT")
                        .to_string()
                });
            let family = if matches!(&backend, Backend::TinyAsr(_)) {
                SttModelFamily::TinyAsr
            } else {
                SttModelFamily::Custom
            };
            (family, label)
        } else {
            detect_model_family_and_label(model_path)
        };
        let custom_language = language
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .and_then(|l| CString::new(l).ok());
        let custom_max_window = model_info
            .as_ref()
            .map(|info| custom_window_len(info.max_audio_ms))
            .unwrap_or(192_000);
        Self {
            backend,
            model_family,
            cohere_vietnamese: false,
            cohere_korean: false,
            romanian_speech: false,
            model_label,
            stream_active: false,
            moonshine_window: MoonshineWindowedStream::default(),
            model_info,
            custom_language,
            custom_max_window,
        }
    }

    /// Loads a model. A TinyASR one ignores the library and takes the VAD file next to it.
    pub fn load(dll_path: &Path, model_path: &Path, n_threads: i32, use_vulkan: bool) -> Result<Self> {
        if crate::tiny_asr::language_of(model_path).is_some() {
            return Self::load_tiny_asr(model_path, &model_path.with_file_name("silero_vad.onnx"), n_threads);
        }
        let (family, _) = detect_model_family_and_label(model_path);
        if !use_vulkan && family.prefers_gpu() && dll_path.is_file() && model_path.is_file() {
            match Self::load_on(dll_path, model_path, n_threads, GPU_BACKEND, false, None).and_then(Self::warmed_up) {
                Ok(engine) => return Ok(engine),
                Err(e) => tracing::warn!("Speech model can't use the GPU, using the CPU: {e:#}"),
            }
        }
        let backend = if use_vulkan { TRANSCRIBE_BACKEND_VULKAN } else { TRANSCRIBE_BACKEND_CPU };
        Self::load_on(dll_path, model_path, n_threads, backend, false, None)
    }

    /// The first GPU run compiles shaders for a few seconds. Do it while loading, not on the first command.
    fn warmed_up(mut self) -> Result<Self> {
        self.run_oneshot(&[0.0; 16_000])?;
        Ok(self)
    }

    /// Loads a model the user added from Hugging Face. GGUF models use the generic windowed
    /// strategy in transcribe.cpp; TinyASR .tzf models decode through the built-in Rust engine.
    /// The language comes from the saved custom-model entry.
    pub fn load_custom(
        dll_path: &Path,
        vad_path: &Path,
        model_path: &Path,
        n_threads: i32,
        use_vulkan: bool,
        language: Option<&str>,
    ) -> Result<Self> {
        if crate::tiny_asr::is_tzf(model_path) {
            let (tiny, info) =
                crate::tiny_asr::TinyAsr::load_custom(model_path, vad_path, n_threads, language)?;
            return Ok(Self::new(
                Backend::TinyAsr(Box::new(tiny)),
                model_path,
                Some(info),
                true,
                language,
            ));
        }
        let backend = if use_vulkan { TRANSCRIBE_BACKEND_VULKAN } else { TRANSCRIBE_BACKEND_CPU };
        Self::load_on(dll_path, model_path, n_threads, backend, true, language)
    }

    /// Opens a model with the runtime and returns its reported metadata without keeping it open.
    pub fn inspect_model(
        dll_path: &Path,
        vad_path: &Path,
        model_path: &Path,
        n_threads: i32,
        use_vulkan: bool,
    ) -> Result<ModelInfo> {
        if crate::tiny_asr::is_tzf(model_path) {
            return crate::tiny_asr::TinyAsr::inspect(model_path, vad_path);
        }
        let backend = if use_vulkan { TRANSCRIBE_BACKEND_VULKAN } else { TRANSCRIBE_BACKEND_CPU };
        let engine = Self::load_on(dll_path, model_path, n_threads, backend, true, None)?;
        engine.model_info.ok_or_else(|| {
            anyhow!("The installed speech library does not report model information. Update the speech runtime to add custom models.")
        })
    }

    fn load_on(
        dll_path: &Path,
        model_path: &Path,
        n_threads: i32,
        backend: c_int,
        custom: bool,
        language: Option<&str>,
    ) -> Result<Self> {
        if !dll_path.is_file() {
            return Err(anyhow!("Speech library not found at {}", dll_path.display()));
        }
        if !model_path.is_file() {
            return Err(anyhow!("STT model not found at {}", model_path.display()));
        }

        // Ensure sibling DLLs (ggml.dll, ggml-cpu-*.dll, ggml-vulkan.dll) next to transcribe.dll resolve cleanly
        #[cfg(windows)]
        if let Some(dir) = dll_path.parent() {
            let current_path = std::env::var("PATH").unwrap_or_default();
            let dir_str = dir.to_string_lossy();
            if !current_path.contains(dir_str.as_ref()) {
                unsafe {
                    std::env::set_var("PATH", format!("{};{}", dir_str, current_path));
                }
            }
        }

        let lib = unsafe {
            Library::new(dll_path)
                .with_context(|| format!("failed to load {}", dll_path.display()))?
        };

        unsafe {
            let fn_abi_size: FnAbiStructSize = *lib.get(b"transcribe_abi_struct_size\0")?;
            verify_struct_size(fn_abi_size, "transcribe_model_load_params", TRANSCRIBE_ABI_MODEL_LOAD_PARAMS, std::mem::size_of::<TranscribeModelLoadParams>())?;
            verify_struct_size(fn_abi_size, "transcribe_session_params", TRANSCRIBE_ABI_SESSION_PARAMS, std::mem::size_of::<TranscribeSessionParams>())?;
            verify_struct_size(fn_abi_size, "transcribe_run_params", TRANSCRIBE_ABI_RUN_PARAMS, std::mem::size_of::<TranscribeRunParams>())?;
            verify_struct_size(fn_abi_size, "transcribe_stream_params", TRANSCRIBE_ABI_STREAM_PARAMS, std::mem::size_of::<TranscribeStreamParams>())?;
            verify_struct_size(fn_abi_size, "transcribe_stream_update", TRANSCRIBE_ABI_STREAM_UPDATE, std::mem::size_of::<TranscribeStreamUpdate>())?;
            verify_struct_size(fn_abi_size, "transcribe_stream_text", TRANSCRIBE_ABI_STREAM_TEXT, std::mem::size_of::<TranscribeStreamText>())?;

            let fn_init_backends: FnInitBackends = *lib.get(b"transcribe_init_backends\0")?;
            let fn_version: FnVersion = *lib.get(b"transcribe_version\0")?;
            let fn_status_string: FnStatusString = *lib.get(b"transcribe_status_string\0")?;
            let fn_load_init: FnModelLoadParamsInit = *lib.get(b"transcribe_model_load_params_init\0")?;
            let fn_sess_init: FnSessionParamsInit = *lib.get(b"transcribe_session_params_init\0")?;
            let fn_run_params_init: FnRunParamsInit = *lib.get(b"transcribe_run_params_init\0")?;
            let fn_stream_params_init: FnStreamParamsInit = *lib.get(b"transcribe_stream_params_init\0")?;
            let fn_stream_update_init: FnStreamUpdateInit = *lib.get(b"transcribe_stream_update_init\0")?;
            let fn_stream_text_init: FnStreamTextInit = *lib.get(b"transcribe_stream_text_init\0")?;
            let fn_moonshine_ext_init: Option<FnMoonshineExtInit> = lib
                .get::<FnMoonshineExtInit>(b"transcribe_moonshine_streaming_stream_ext_init\0")
                .ok()
                .map(|sym| *sym);
            let fn_parakeet_ext_init: Option<FnParakeetExtInit> = lib
                .get::<FnParakeetExtInit>(b"transcribe_parakeet_stream_ext_init\0")
                .ok()
                .map(|sym| *sym);
            let fn_open: FnOpen = *lib.get(b"transcribe_open\0")?;
            let fn_close: FnClose = *lib.get(b"transcribe_close\0")?;
            let fn_run: Option<FnRun> = lib
                .get::<FnRun>(b"transcribe_run\0")
                .ok()
                .map(|sym| *sym);
            let fn_full_text: Option<FnFullText> = lib
                .get::<FnFullText>(b"transcribe_full_text\0")
                .ok()
                .map(|sym| *sym);
            let fn_stream_begin: FnStreamBegin = *lib.get(b"transcribe_stream_begin\0")?;
            let fn_stream_feed: FnStreamFeed = *lib.get(b"transcribe_stream_feed\0")?;
            let fn_stream_finalize: FnStreamFinalize = *lib.get(b"transcribe_stream_finalize\0")?;
            let fn_stream_get_text: FnStreamGetText = *lib.get(b"transcribe_stream_get_text\0")?;
            let fn_stream_reset: FnStreamReset = *lib.get(b"transcribe_stream_reset\0")?;
            let fn_get_model: Option<FnGetModel> =
                lib.get(b"transcribe_get_model\0").ok().map(|sym| *sym);
            let fn_model_arch: Option<FnModelString> =
                lib.get(b"transcribe_model_arch_string\0").ok().map(|sym| *sym);
            let fn_model_variant: Option<FnModelString> =
                lib.get(b"transcribe_model_variant_string\0").ok().map(|sym| *sym);
            let fn_model_meta: Option<FnModelMeta> =
                lib.get(b"transcribe_model_meta_val_str\0").ok().map(|sym| *sym);
            let fn_caps_init: Option<FnCapsInit> =
                lib.get(b"transcribe_capabilities_init\0").ok().map(|sym| *sym);
            let fn_model_caps: Option<FnModelCaps> =
                lib.get(b"transcribe_model_get_capabilities\0").ok().map(|sym| *sym);
            let caps_abi_ok = {
                let native = fn_abi_size(TRANSCRIBE_ABI_CAPABILITIES);
                native == 0 || native == std::mem::size_of::<TranscribeCapabilities>()
            };

            let dir_c = dll_path
                .parent()
                .map(|p| CString::new(p.to_string_lossy().as_ref()).unwrap_or_default())
                .unwrap_or_default();
            let _ = fn_init_backends(dir_c.as_ptr());

            let ver_ptr = fn_version();
            let version = if ver_ptr.is_null() {
                "unknown".to_string()
            } else {
                CStr::from_ptr(ver_ptr).to_string_lossy().to_string()
            };

            let mut load_params = std::mem::zeroed::<TranscribeModelLoadParams>();
            fn_load_init(&mut load_params);
            load_params.backend = backend;

            let mut sess_params = std::mem::zeroed::<TranscribeSessionParams>();
            fn_sess_init(&mut sess_params);
            sess_params.n_threads = n_threads.clamp(1, 16);

            let model_c = CString::new(model_path.to_string_lossy().as_ref())?;
            let mut session: *mut c_void = std::ptr::null_mut();
            let rc = fn_open(model_c.as_ptr(), &load_params, &sess_params, &mut session);
            if rc != TRANSCRIBE_OK || session.is_null() {
                let err = status_to_str(fn_status_string, rc);
                return Err(anyhow!(
                    "transcribe_open failed for {}: {} (code {})",
                    model_path.display(),
                    err,
                    rc
                ));
            }

            if custom && (fn_run.is_none() || fn_full_text.is_none()) {
                (fn_close)(session);
                return Err(anyhow!(
                    "{} has no offline transcription path in this speech library",
                    model_path.display()
                ));
            }

            let model_info = read_model_info(
                session,
                fn_get_model,
                fn_model_arch,
                fn_model_variant,
                fn_model_meta,
                if caps_abi_ok { fn_caps_init } else { None },
                if caps_abi_ok { fn_model_caps } else { None },
            );

            let native = Native {
                _lib: lib,
                session,
                version,
                fn_status_string,
                fn_run_params_init,
                fn_stream_params_init,
                fn_stream_update_init,
                fn_stream_text_init,
                fn_moonshine_ext_init,
                fn_parakeet_ext_init,
                fn_close,
                fn_run,
                fn_full_text,
                fn_stream_begin,
                fn_stream_feed,
                fn_stream_finalize,
                fn_stream_get_text,
                fn_stream_reset,
            };
            Ok(Self::new(Backend::Native(Box::new(native)), model_path, model_info, custom, language))
        }
    }

    /// What decodes the model, such as "transcribe.cpp 0.6.0".
    pub fn engine(&self) -> String {
        match &self.backend {
            Backend::Native(native) => format!("transcribe.cpp {}", native.version),
            Backend::TinyAsr(_) => "built in".into(),
        }
    }

    pub fn model_label(&self) -> &str {
        &self.model_label
    }

    pub fn model_info(&self) -> Option<&ModelInfo> {
        self.model_info.as_ref()
    }

    /// Source language currently passed to the model, when one is pinned.
    pub fn active_language(&self) -> Option<String> {
        if let Some(language) = &self.custom_language {
            return Some(language.to_string_lossy().into_owned());
        }
        if self.model_family == SttModelFamily::Custom {
            None
        } else {
            self.pinned_language().map(|l| l.to_string_lossy().into_owned())
        }
    }

    fn pinned_language(&self) -> Option<&'static CStr> {
        self.model_family.pinned_language(self.cohere_vietnamese, self.cohere_korean, self.romanian_speech)
    }

    fn run_language_ptr(&self) -> Option<*const c_char> {
        if self.model_family == SttModelFamily::Custom {
            self.custom_language.as_ref().map(|l| l.as_ptr())
        } else {
            self.pinned_language().map(|l| l.as_ptr())
        }
    }

    fn window_cap(&self) -> usize {
        if self.model_family == SttModelFamily::Custom {
            self.custom_max_window
        } else {
            self.model_family.max_window_len()
        }
    }

    /// Fuzzy name matching only knows which English words to leave alone, so it could turn an
    /// Indonesian, Hebrew or Romanian word into a similar app name.
    pub fn allows_fuzzy_names(&self) -> bool {
        if let Backend::TinyAsr(tiny) = &self.backend {
            return tiny.allows_fuzzy_names();
        }
        if self.model_family == SttModelFamily::Custom {
            let language = self.active_language().unwrap_or_default().to_ascii_lowercase();
            if !language.is_empty() {
                return language == "en" || language.starts_with("en-") || language.starts_with("en_");
            }
            return self.model_info.as_ref().is_some_and(|info| {
                !info.languages.is_empty()
                    && info.languages.iter().all(|l| {
                        let l = l.to_ascii_lowercase();
                        l == "en" || l.starts_with("en-") || l.starts_with("en_")
                    })
            });
        }
        !matches!(self.model_family,
            SttModelFamily::ParakeetUltra | SttModelFamily::GigaAmMultilingual | SttModelFamily::Qwen3Asr | SttModelFamily::WhisperUrdu | SttModelFamily::WhisperSindhi
                | SttModelFamily::IndicFlexBengali | SttModelFamily::WhisperTurkish | SttModelFamily::WhisperBengali | SttModelFamily::WhisperHebrew)
    }

    fn uses_windowed_run(&self) -> bool {
        self.model_family.is_windowed()
            && match &self.backend {
                Backend::Native(native) => native.fn_run.is_some() && native.fn_full_text.is_some(),
                Backend::TinyAsr(_) => true,
            }
    }

    fn run_oneshot(&mut self, samples_16k: &[f32]) -> Result<String> {
        if samples_16k.len() < 1_600 {
            return Ok(String::new());
        }
        let language_ptr = self.run_language_ptr();
        let native = match &self.backend {
            Backend::TinyAsr(tiny) => return Ok(tiny.transcribe(samples_16k)),
            Backend::Native(native) => native,
        };
        let fn_run = native
            .fn_run
            .ok_or_else(|| anyhow!("transcribe_run symbol unavailable"))?;
        let fn_full_text = native
            .fn_full_text
            .ok_or_else(|| anyhow!("transcribe_full_text symbol unavailable"))?;
        unsafe {
            let mut run_params = std::mem::zeroed::<TranscribeRunParams>();
            (native.fn_run_params_init)(&mut run_params);
            if let Some(language) = language_ptr {
                run_params.language = language;
            }
            let rc = fn_run(
                native.session,
                samples_16k.as_ptr(),
                samples_16k.len() as c_int,
                &run_params,
            );
            if !self.model_family.has_transcript(rc) {
                return Err(anyhow!(
                    "transcribe_run failed: {}",
                    status_to_str(native.fn_status_string, rc)
                ));
            }
            let ptr = fn_full_text(native.session);
            if ptr.is_null() {
                return Ok(String::new());
            }
            let text = CStr::from_ptr(ptr).to_string_lossy();
            if self.romanian_speech
                && matches!(self.model_family, SttModelFamily::ParakeetUltra | SttModelFamily::GigaAmMultilingual)
            {
                return Ok(buadive_core::romanian::spelled(text.trim()));
            }
            Ok(text.trim().to_string())
        }
    }

    pub fn begin_stream(&mut self) -> Result<()> {
        if self.stream_active {
            self.reset();
        }
        if self.uses_windowed_run() {
            self.moonshine_window.reset();
            self.stream_active = true;
            return Ok(());
        }
        let language_ptr = self.run_language_ptr();
        let Backend::Native(native) = &self.backend else {
            return Err(anyhow!("TinyASR decodes whole windows"));
        };
        unsafe {
            let mut run_params = std::mem::zeroed::<TranscribeRunParams>();
            (native.fn_run_params_init)(&mut run_params);
            if let Some(language) = language_ptr {
                run_params.language = language;
            }

            let mut stream_params = std::mem::zeroed::<TranscribeStreamParams>();
            (native.fn_stream_params_init)(&mut stream_params);

            let mut ms_ext = std::mem::zeroed::<TranscribeMoonshineStreamingStreamExt>();
            let mut pk_ext = std::mem::zeroed::<TranscribeParakeetStreamExt>();

            match self.model_family {
                SttModelFamily::MoonshineStreaming => {
                    if let Some(init_fn) = native.fn_moonshine_ext_init {
                        init_fn(&mut ms_ext);
                        ms_ext.min_decode_interval_ms = 600;
                        stream_params.family = &ms_ext.ext as *const TranscribeExt;
                    }
                }
                SttModelFamily::ParakeetNemotron => {
                    if let Some(init_fn) = native.fn_parakeet_ext_init {
                        init_fn(&mut pk_ext);
                        // att_context_right = 6 (560ms lookahead): high accuracy at 2x faster cadence than 1120ms.
                        pk_ext.att_context_right = 6;
                        stream_params.family = &pk_ext.ext as *const TranscribeExt;
                    }
                }
                SttModelFamily::CohereTranscribe2
                | SttModelFamily::ParakeetUltra
                | SttModelFamily::GigaAm
                | SttModelFamily::GigaAmMultilingual
                | SttModelFamily::Qwen3Asr
                | SttModelFamily::WhisperUrdu | SttModelFamily::WhisperSindhi
                | SttModelFamily::IndicFlexBengali | SttModelFamily::WhisperTurkish | SttModelFamily::WhisperBengali
                | SttModelFamily::WhisperHebrew | SttModelFamily::TinyAsr | SttModelFamily::Generic | SttModelFamily::Custom => {}
            }

            let rc = (native.fn_stream_begin)(native.session, &run_params, &stream_params);
            if rc != TRANSCRIBE_OK && !stream_params.family.is_null() {
                // Retry without family extension if this DLL/model expects default stream params
                stream_params.family = std::ptr::null();
                let rc2 = (native.fn_stream_begin)(native.session, &run_params, &stream_params);
                if rc2 != TRANSCRIBE_OK {
                    return Err(anyhow!(
                        "transcribe_stream_begin failed: {}",
                        status_to_str(native.fn_status_string, rc2)
                    ));
                }
            } else if rc != TRANSCRIBE_OK {
                return Err(anyhow!(
                    "transcribe_stream_begin failed: {}",
                    status_to_str(native.fn_status_string, rc)
                ));
            }
            self.stream_active = true;
            Ok(())
        }
    }

    pub fn feed(&mut self, samples_16k: &[f32]) -> Result<String> {
        let voiced = if samples_16k.is_empty() {
            false
        } else {
            let energy: f32 =
                samples_16k.iter().map(|s| s * s).sum::<f32>() / samples_16k.len() as f32;
            energy.sqrt() >= 0.0022
        };
        self.feed_voiced(samples_16k, voiced)
    }

    /// Feed a 16 kHz mono audio chunk together with the caller's Silero VAD `voiced` decision.
    /// For Moonshine Streaming, runs bounded sliding-window `transcribe_run()` (~2–7x real-time on CPU)
    /// and skips empty post-commit silence so no hallucinations ever appear.
    pub fn feed_voiced(&mut self, samples_16k: &[f32], voiced: bool) -> Result<String> {
        if !self.stream_active {
            self.begin_stream()?;
        }
        if self.uses_windowed_run() {
            if samples_16k.is_empty() {
                return Ok(self.moonshine_window.combined_text());
            }
            // Wait for voiced onset before opening a fresh post-commit window (keeps 160ms pre-roll
            // so leading consonants are preserved, while preventing silence hallucinations).
            if self.moonshine_window.window_pcm.is_empty() {
                if !voiced {
                    self.moonshine_window.push_preroll(samples_16k);
                    return Ok(self.moonshine_window.combined_text());
                }
                if !self.moonshine_window.preroll_pcm.is_empty() {
                    let pre = std::mem::take(&mut self.moonshine_window.preroll_pcm);
                    self.moonshine_window.window_pcm.extend_from_slice(&pre);
                }
            }

            self.moonshine_window.append_frame(samples_16k, voiced);

            let cur_len = self.moonshine_window.window_pcm.len();
            let voiced_len = self.moonshine_window.voiced_samples;
            let quiet_len = self.moonshine_window.quiet_samples;
            #[cfg(target_os = "linux")]
            let quiet_len = if self.model_family == SttModelFamily::CohereTranscribe2 {
                // A quiet correction after a pause is still part of the window.
                cur_len - self.moonshine_window.last_voiced_end
            } else {
                quiet_len
            };

            // Commit cleanly on natural breath pauses:
            // - >=224ms dip after >=3.2s of audio, OR
            // - >=128ms dip once window >=6.0s (eagerly seeks the nearest word boundary), except for GigaAM
            //   Multilingual, OR
            // - hard cap at 12.0s (8.0s for Qwen3, 25.0s for GigaAM Multilingual) if speaking nonstop without any pause.
            // TinyASR writes a full stop wherever a window ends, and is quick enough to re-decode the
            // whole utterance, so a breath doesn't split its window.
            let pause_commit = self.model_family != SttModelFamily::TinyAsr
                && ((cur_len >= 51_200 && voiced_len >= 16_000 && quiet_len >= 3_584)
                    || (self.model_family.splits_between_words()
                        && cur_len >= 96_000 && voiced_len >= 32_000 && quiet_len >= 2_048));
            let hard_commit = cur_len >= self.window_cap();
            // Padding alone can push a completed phrase past the clause threshold.
            // Keep the entire window available for a correction without re-decoding it.
            let cached_tail = self.moonshine_window.has_decoded_tail(self.model_family);
            if !hard_commit && cached_tail {
                return Ok(self.moonshine_window.combined_text());
            }
            if pause_commit || hard_commit {
                let decoded = if cached_tail {
                    std::mem::take(&mut self.moonshine_window.active_text)
                } else {
                    let len = self.moonshine_window.speech_len(self.model_family);
                    let pcm = std::mem::take(&mut self.moonshine_window.window_pcm);
                    self.run_oneshot(&pcm[..len])?
                };
                if !decoded.is_empty() {
                    self.moonshine_window.committed =
                        join_clauses(&self.moonshine_window.committed, &decoded);
                }
                self.moonshine_window.clear_window();
                return Ok(self.moonshine_window.committed.clone());
            }

            if self.moonshine_window.partial_due(self.model_family) {
                let pcm = self.moonshine_window.window_pcm[..self.moonshine_window.speech_len(self.model_family)].to_vec();
                let started = Instant::now();
                let decoded = self.run_oneshot(&pcm)?;
                self.moonshine_window.last_decode = started.elapsed();
                self.moonshine_window.active_text = decoded;
                self.moonshine_window.last_decoded_len = cur_len;
            }
            return Ok(self.moonshine_window.combined_text());
        }
        let Backend::Native(native) = &self.backend else {
            return Err(anyhow!("TinyASR decodes whole windows"));
        };
        unsafe {
            let mut update = std::mem::zeroed::<TranscribeStreamUpdate>();
            (native.fn_stream_update_init)(&mut update);
            let rc = (native.fn_stream_feed)(
                native.session,
                samples_16k.as_ptr(),
                samples_16k.len() as c_int,
                &mut update,
            );
            if rc != TRANSCRIBE_OK {
                return Err(anyhow!(
                    "transcribe_stream_feed failed: {}",
                    status_to_str(native.fn_status_string, rc)
                ));
            }
            self.current_text()
        }
    }

    /// A cadence partial may lag the user's last word. Only a decode that
    /// includes the speech tail is suitable for a shorter endpoint.
    #[cfg(target_os = "linux")]
    pub(crate) fn decoded_through_pause(&self) -> bool {
        let w = &self.moonshine_window;
        self.model_family == SttModelFamily::CohereTranscribe2
            && (w.has_decoded_tail(self.model_family)
                || (w.window_pcm.is_empty() && !w.committed.is_empty()))
    }

    pub fn finalize(&mut self) -> Result<String> {
        if !self.stream_active {
            return Ok(String::new());
        }
        if self.uses_windowed_run() {
            let cur_len = self.moonshine_window.window_pcm.len();
            if self.moonshine_window.voiced_samples >= 3_200
                && cur_len > self.moonshine_window.last_decoded_len
                && !self.moonshine_window.has_decoded_tail(self.model_family)
            {
                let len = self.moonshine_window.speech_len(self.model_family);
                let pcm = std::mem::take(&mut self.moonshine_window.window_pcm);
                if let Ok(decoded) = self.run_oneshot(&pcm[..len]) {
                    self.moonshine_window.active_text = decoded;
                }
            }
            let full = self.moonshine_window.combined_text();
            self.moonshine_window.reset();
            self.stream_active = false;
            return Ok(full);
        }
        let Backend::Native(native) = &self.backend else {
            return Err(anyhow!("TinyASR decodes whole windows"));
        };
        unsafe {
            let mut update = std::mem::zeroed::<TranscribeStreamUpdate>();
            (native.fn_stream_update_init)(&mut update);
            let _ = (native.fn_stream_finalize)(native.session, &mut update);
            let text = self.current_text().unwrap_or_default();
            (native.fn_stream_reset)(native.session);
            self.stream_active = false;
            Ok(text)
        }
    }

    pub fn reset(&mut self) {
        if self.stream_active {
            if self.uses_windowed_run() {
                self.moonshine_window.reset();
            } else if let Backend::Native(native) = &self.backend {
                unsafe {
                    (native.fn_stream_reset)(native.session);
                }
            }
            self.stream_active = false;
        }
    }

    pub fn current_text(&self) -> Result<String> {
        if self.uses_windowed_run() {
            return Ok(self.moonshine_window.combined_text());
        }
        let Backend::Native(native) = &self.backend else {
            return Err(anyhow!("TinyASR decodes whole windows"));
        };
        unsafe {
            let mut st = std::mem::zeroed::<TranscribeStreamText>();
            (native.fn_stream_text_init)(&mut st);
            let rc = (native.fn_stream_get_text)(native.session, &mut st);
            if rc != TRANSCRIBE_OK {
                return Err(anyhow!(
                    "transcribe_stream_get_text failed: {}",
                    status_to_str(native.fn_status_string, rc)
                ));
            }
            if st.full_text.is_null() {
                return Ok(String::new());
            }
            let text = if st.full_text_bytes > 0 {
                let slice =
                    std::slice::from_raw_parts(st.full_text as *const u8, st.full_text_bytes as usize);
                String::from_utf8_lossy(slice).trim().to_string()
            } else {
                CStr::from_ptr(st.full_text)
                    .to_string_lossy()
                    .trim()
                    .to_string()
            };
            Ok(text)
        }
    }
}

impl Drop for Native {
    fn drop(&mut self) {
        if !self.session.is_null() {
            unsafe {
                (self.fn_close)(self.session);
            }
            self.session = std::ptr::null_mut();
        }
    }
}

unsafe fn verify_struct_size(
    fn_abi_size: FnAbiStructSize,
    name: &str,
    abi_id: c_int,
    rust_size: usize,
) -> Result<()> {
    let native = unsafe { fn_abi_size(abi_id) };
    if native != 0 && native != rust_size {
        return Err(anyhow!(
            "ABI size mismatch for {}: rust={} vs native={}",
            name,
            rust_size,
            native
        ));
    }
    Ok(())
}

unsafe fn status_to_str(fn_status: FnStatusString, rc: c_int) -> String {
    let ptr = unsafe { fn_status(rc) };
    if ptr.is_null() {
        format!("code {}", rc)
    } else {
        unsafe { CStr::from_ptr(ptr) }.to_string_lossy().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a pinned Indic Flex model and the local transcribe runtime"]
    fn indic_flex_native_decoder_smoke() {
        let dll = std::env::var_os("BUADIVE_TEST_TRANSCRIBE").unwrap();
        let model = std::env::var_os("BUADIVE_TEST_INDIC").unwrap();
        let mut engine = TranscribeEngine::load(Path::new(&dll), Path::new(&model), 4, false).unwrap();
        assert_eq!(engine.model_family, SttModelFamily::IndicFlexBengali);
        assert!(engine.uses_windowed_run());
        engine.run_oneshot(&vec![0.0; 16_000]).unwrap();
    }

    #[test]
    #[ignore = "requires transcribe.cpp, Whisper Sindhi and a 16 kHz mono s16le speech clip"]
    fn sindhi_native_decoder_smoke() {
        let dll = std::env::var_os("BUADIVE_TEST_TRANSCRIBE").unwrap();
        let model = std::env::var_os("BUADIVE_TEST_SINDHI").unwrap();
        let pcm = std::fs::read(std::env::var_os("BUADIVE_TEST_SINDHI_PCM").unwrap()).unwrap();
        let samples: Vec<f32> = pcm.chunks_exact(2)
            .map(|pair| i16::from_le_bytes([pair[0], pair[1]]) as f32 / 32768.0)
            .collect();
        let mut engine = TranscribeEngine::load(Path::new(&dll), Path::new(&model), 4, false).unwrap();
        assert_eq!(engine.model_family, SttModelFamily::WhisperSindhi);
        assert!(engine.uses_windowed_run());
        assert!(!engine.allows_fuzzy_names());
        engine.begin_stream().unwrap();
        for frame in samples.chunks(512) {
            engine.feed(frame).unwrap();
        }
        let text = engine.finalize().unwrap();
        assert!(text.chars().any(|c| ('\u{0600}'..='\u{06ff}').contains(&c) && c.is_alphabetic()), "{text}");
    }

    #[test]
    fn model_family_comes_from_the_file_name() {
        for (file, family, label) in [
            ("cohere-transcribe-2.0-nano-Q4_K_M.gguf", SttModelFamily::CohereTranscribe2, "Cohere Transcribe 2 Nano"),
            ("cohere-transcribe-2.0-Q4_K_M.gguf", SttModelFamily::CohereTranscribe2, "Cohere Transcribe 2"),
            ("gigaam-v4-e2e-rnnt-Q8_0.gguf", SttModelFamily::GigaAm, "GigaAM v4"),
            ("gigaam-multilingual-v2-e2e-rnnt-Q4_K_M.gguf", SttModelFamily::GigaAmMultilingual, "GigaAM Multilingual v2"),
            ("indic-transcribe-flex-Q8_0.gguf", SttModelFamily::IndicFlexBengali, "Indic-Transcribe-Flex (Bengali)"),
            ("whisper-medium-Q8_0.gguf", SttModelFamily::WhisperTurkish, "Whisper Medium (Türkçe)"),
            ("bengali-whisper-medium-Q5_K_M.gguf", SttModelFamily::WhisperBengali, "Whisper Medium (Bengali)"),
            ("Qwen3-ASR-0.6B-Q4_K_M.gguf", SttModelFamily::Qwen3Asr, "Qwen3-ASR"),
            ("parakeet-ultra-Q4_K_M.gguf", SttModelFamily::ParakeetUltra, "Parakeet Ultra"),
            ("parakeet-tdt-0.6b-v3-Q4_K_M.gguf", SttModelFamily::ParakeetNemotron, "Parakeet Streaming"),
            ("moonshine-streaming-medium-Q8_0.gguf", SttModelFamily::MoonshineStreaming, "Moonshine Medium Streaming"),
        ] {
            assert_eq!(detect_model_family_and_label(Path::new(file)), (family, label.to_string()));
        }
    }

    #[test]
    fn qwen3_detects_the_language_and_decodes_short_windows() {
        let qwen = SttModelFamily::Qwen3Asr;
        assert!(qwen.is_windowed());
        assert_eq!(qwen.language(false, false), None, "a fixed language makes it translate");
        assert_eq!(qwen.first_decode_len(), 16_000);
        assert_eq!(qwen.max_window_len(), 128_000);
    }

    #[test]
    fn only_qwen3_keeps_the_text_before_a_loop() {
        let (qwen, moonshine) = (SttModelFamily::Qwen3Asr, SttModelFamily::MoonshineStreaming);
        assert!(qwen.has_transcript(TRANSCRIBE_OK) && moonshine.has_transcript(TRANSCRIBE_OK));
        assert!(qwen.has_transcript(TRANSCRIBE_ERR_OUTPUT_REPETITION));
        assert!(!moonshine.has_transcript(TRANSCRIBE_ERR_OUTPUT_REPETITION));
        assert!(!qwen.has_transcript(TRANSCRIBE_ERR_OUTPUT_REPETITION - 1));
    }

    #[test]
    fn urdu_model_transcribes_with_source_language_even_after_switching_from_vietnamese() {
        let path = Path::new("whisper-small-Q5_K_M.gguf");
        let (family, _) = detect_model_family_and_label(path);
        assert!(family.is_windowed());
        assert_eq!(family.language(false, false), Some(c"ur"));
        assert_eq!(family.language(true, false), Some(c"ur"));
        assert_eq!(family.first_decode_len(), 16_000);
    }

    #[test]
    fn sindhi_model_selects_windowed_sindhi_after_language_switch() {
        let model = buadive_core::SpeechModel::WhisperSindhi;
        assert!(buadive_core::SpeechModel::PRIMARY.contains(&model));
        assert_eq!(buadive_core::SpeechModel::from_path(model.file_name()), model);
        let (family, label) = detect_model_family_and_label(Path::new(model.file_name()));
        assert_eq!(family, SttModelFamily::WhisperSindhi);
        assert_eq!(label, "Whisper Small (Sindhi, Pakistan)");
        assert!(family.is_windowed());
        assert_eq!(family.language(false, false), Some(c"sd"));
        assert_eq!(family.language(true, false), Some(c"sd"));
        assert_eq!(family.first_decode_len(), family.max_window_len());
        assert_eq!(family.max_window_len(), 192_000);
    }

    #[test]
    fn sindhi_waits_for_clause_boundaries_without_delaying_urdu() {
        let family = SttModelFamily::WhisperSindhi;
        let mut window = MoonshineWindowedStream::default();
        window.append_frame(&vec![0.05; 16_384], true);
        assert!(!window.partial_due(family));
        assert!(window.partial_due(SttModelFamily::WhisperUrdu));
        let remaining = family.max_window_len() - 1 - window.window_pcm.len();
        window.append_frame(&vec![0.05; remaining], true);
        assert!(!window.partial_due(family));
        assert_eq!(window.speech_len(family), family.max_window_len() - 1);
    }

    #[test]
    fn bengali_model_transcribes_with_bengali_language_tag() {
        let path = Path::new("bengali-whisper-medium-Q5_K_M.gguf");
        let (family, _) = detect_model_family_and_label(path);
        assert!(family.is_windowed());
        assert_eq!(family.language(false, false), Some(c"bn"));
        assert_eq!(family.language(true, false), Some(c"bn"));
        assert_eq!(family.first_decode_len(), 16_000);
        assert_eq!(family.max_window_len(), 192_000);
    }

    #[test]
    fn hebrew_model_always_gets_the_hebrew_tag() {
        let (family, label) = detect_model_family_and_label(Path::new("ivrit-whisper-large-v3-turbo-Q8_0.gguf"));
        assert_eq!(family, SttModelFamily::WhisperHebrew);
        assert!(family.prefers_gpu() && !SttModelFamily::WhisperUrdu.prefers_gpu());
        assert!(label.contains("Hebrew") && family.is_windowed());
        assert_eq!(family.language(false, false), Some(c"he"));
        assert_eq!(family.language(true, false), Some(c"he"));
    }

    #[test]
    fn parakeet_ultra_and_gigaam_multilingual_leave_out_the_silence_after_speech() {
        let mut window = MoonshineWindowedStream::default();
        window.append_frame(&[0.1; 16_000], true);
        assert_eq!(window.speech_len(SttModelFamily::ParakeetUltra), 16_000);
        window.append_frame(&[0.0; 1_024], false);
        assert_eq!(window.speech_len(SttModelFamily::ParakeetUltra), 17_024);
        window.append_frame(&[0.0; 12_000], false);
        assert_eq!(window.speech_len(SttModelFamily::ParakeetUltra), 18_048);
        assert_eq!(window.speech_len(SttModelFamily::GigaAmMultilingual), 20_800);
        assert_eq!(window.speech_len(SttModelFamily::CohereTranscribe2), 29_024);
        // A pause inside a sentence stays.
        window.append_frame(&[0.1; 512], true);
        assert_eq!(window.speech_len(SttModelFamily::ParakeetUltra), 29_536);
    }

    #[test]
    fn vietnamese_only_changes_cohere_source_language() {
        assert_eq!(SttModelFamily::CohereTranscribe2.language(true, false), Some(c"vi"));
        for family in [
            SttModelFamily::MoonshineStreaming, SttModelFamily::GigaAm, SttModelFamily::GigaAmMultilingual,
            SttModelFamily::ParakeetUltra, SttModelFamily::Qwen3Asr, SttModelFamily::WhisperBengali,
            SttModelFamily::ParakeetNemotron,
            SttModelFamily::Generic,
        ] {
            assert_eq!(family.language(true, false), family.language(false, false));
        }
    }

    #[test]
    fn korean_only_changes_cohere_source_language() {
        let cohere = SttModelFamily::CohereTranscribe2;
        assert_eq!(cohere.pinned_language(false, true, false), Some(c"ko"));
        assert_eq!(cohere.pinned_language(false, false, false), None);
        assert_eq!(cohere.pinned_language(true, true, false), Some(c"vi"));
        for family in [
            SttModelFamily::MoonshineStreaming, SttModelFamily::GigaAm, SttModelFamily::GigaAmMultilingual,
            SttModelFamily::ParakeetUltra, SttModelFamily::Qwen3Asr, SttModelFamily::WhisperBengali,
            SttModelFamily::ParakeetNemotron, SttModelFamily::Generic, SttModelFamily::Custom,
        ] {
            assert_eq!(family.pinned_language(false, true, false), family.language(false, false), "{family:?}");
        }
    }

    #[test]
    fn gigaam_multilingual_splits_speech_only_at_real_pauses() {
        let family = SttModelFamily::GigaAmMultilingual;
        assert!(family.is_windowed() && !family.splits_between_words());
        assert_eq!((family.max_window_len(), family.language(false, false)), (400_000, None));
        for other in [SttModelFamily::GigaAm, SttModelFamily::ParakeetUltra, SttModelFamily::CohereTranscribe2] {
            assert!(other.splits_between_words(), "{other:?}");
        }
    }

    #[test]
    fn romanian_only_changes_gigaam_multilingual_source_language() {
        assert_eq!(SttModelFamily::GigaAmMultilingual.language(false, true), Some(c"ro"));
        for family in [
            SttModelFamily::CohereTranscribe2, SttModelFamily::MoonshineStreaming, SttModelFamily::GigaAm,
            SttModelFamily::ParakeetUltra, SttModelFamily::Qwen3Asr, SttModelFamily::WhisperUrdu,
            SttModelFamily::ParakeetNemotron, SttModelFamily::Generic,
        ] {
            assert_eq!(family.language(false, true), family.language(false, false));
        }
    }

    #[test]
    fn the_other_models_keep_their_language_and_window() {
        for (family, windowed, language) in [
            (SttModelFamily::CohereTranscribe2, true, None),
            (SttModelFamily::MoonshineStreaming, true, None),
            (SttModelFamily::GigaAm, true, None),
            (SttModelFamily::ParakeetUltra, true, None),
            (SttModelFamily::IndicFlexBengali, true, Some(c"bn")),
            (SttModelFamily::WhisperTurkish, true, Some(c"tr")),
            (SttModelFamily::WhisperBengali, true, Some(c"bn")),
            (SttModelFamily::ParakeetNemotron, false, Some(c"en")),
            (SttModelFamily::Generic, false, Some(c"en")),
        ] {
            assert_eq!((family.is_windowed(), family.language(false, false)), (windowed, language), "{family:?}");
            assert_eq!(family.max_window_len(), 192_000, "{family:?}");
        }
    }

    #[test]
    fn adaptive_cadence_applies_to_the_slower_models_and_linux_cohere() {
        let (fast, slow) = (Duration::from_millis(100), Duration::from_secs(1));
        for family in [SttModelFamily::Qwen3Asr, SttModelFamily::CohereTranscribe2, SttModelFamily::MoonshineStreaming] {
            for (window, expected) in [(48_000, 6_720), (80_000, 11_200), (80_001, 16_000)] {
                assert_eq!(family.decode_cadence(window, fast), expected, "{family:?}");
            }
        }
        assert_eq!(SttModelFamily::Qwen3Asr.decode_cadence(48_000, slow), 24_000);
        assert_eq!(SttModelFamily::ParakeetUltra.decode_cadence(48_000, slow), 24_000);
        assert_eq!(SttModelFamily::GigaAmMultilingual.decode_cadence(48_000, slow), 24_000);
        let cohere = if cfg!(target_os = "linux") { 24_000 } else { 6_720 };
        assert_eq!(SttModelFamily::CohereTranscribe2.decode_cadence(48_000, slow), cohere);
        assert_eq!(SttModelFamily::MoonshineStreaming.decode_cadence(48_000, slow), 6_720);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn cohere_decodes_once_during_silence_and_keeps_audio_for_corrections() {
        let family = SttModelFamily::CohereTranscribe2;
        let mut window = MoonshineWindowedStream::default();
        window.append_frame(&vec![0.05; 44_032], true);
        window.last_decoded_len = window.window_pcm.len();
        window.active_text = "workspace".into();
        window.last_decode = Duration::from_secs(1);
        window.append_frame(&[0.0; 4_608], false);
        assert!(!window.partial_due(family));
        assert!(!window.has_decoded_tail(family));
        window.append_frame(&[0.0; 512], false);
        assert!(window.partial_due(family));
        window.last_decoded_len = window.window_pcm.len();
        window.active_text = "workspace two".into();
        window.append_frame(&[0.0; 4_096], false);
        assert!(window.window_pcm.len() >= 51_200);
        assert!(window.has_decoded_tail(family));
        assert!(!window.partial_due(family));
        assert!(!window.has_decoded_tail(SttModelFamily::MoonshineStreaming));

        // Even a very soft voiced correction invalidates the previous result.
        window.append_frame(&[0.0001; 512], true);
        assert!(!window.has_decoded_tail(family));
        assert_eq!(window.window_pcm.len(), 53_760);
        window.append_frame(&[0.0; 5_120], false);
        assert!(window.partial_due(family));
        assert!(!window.has_decoded_tail(family));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn cohere_never_reuses_an_empty_decode_or_delays_the_next_utterance() {
        let family = SttModelFamily::CohereTranscribe2;
        let mut window = MoonshineWindowedStream::default();
        window.append_frame(&[0.1; 8_192], true);
        window.append_frame(&[0.0; 5_120], false);
        window.last_decoded_len = window.window_pcm.len();
        window.last_decode = Duration::from_secs(1);
        window.append_frame(&[0.0; 512], false);
        assert!(!window.has_decoded_tail(family));
        assert!(!window.partial_due(family));
        window.reset();
        window.append_frame(&[0.1; 8_192], true);
        assert!(window.partial_due(family));
        assert!(!window.has_decoded_tail(family));
    }

    #[test]
    fn custom_models_use_the_generic_windowed_strategy() {
        let custom = SttModelFamily::Custom;
        assert!(custom.is_windowed());
        assert_eq!(custom.first_decode_len(), 16_000);
        assert_eq!(custom.language(false, false), None);
        assert_eq!(custom.max_window_len(), 192_000);
        assert_eq!(custom.max_quiet_tail(), usize::MAX);
        assert!(custom.has_transcript(TRANSCRIBE_OK));
        assert!(custom.has_transcript(TRANSCRIBE_ERR_OUTPUT_REPETITION));
        assert_eq!(
            custom.decode_cadence(48_000, Duration::from_secs(1)),
            24_000,
            "slow models wait for enough new audio before the next partial"
        );
        assert!(custom.is_windowed());
        assert_eq!(custom_window_len(0), 192_000);
        assert_eq!(custom_window_len(10_000), 160_000);
        assert_eq!(custom_window_len(1_000), 16_000);
        assert_eq!(custom_window_len(60_000), 192_000);
        assert!(is_custom_model_path(&Path::new("BUADive-Computer").join("custom-models").join("whisper").join("tiny.gguf")));
        assert!(is_custom_model_path(&Path::new("BUADive-Computer").join("custom-models").join("shenava").join("shenava.tzf")));
        assert!(!is_custom_model_path(&Path::new("BUADive-Computer").join("models").join("whisper-small-Q5_K_M.gguf")));
        assert!(!is_custom_model_path(&Path::new("BUADive-Computer").join("models").join("tinyasr-en.tzf")));
    }

    #[test]
    fn ffi_struct_sizes_match_transcribe_cpp_abi() {
        assert_eq!(std::mem::size_of::<TranscribeExt>(), 16);
        assert_eq!(std::mem::size_of::<TranscribeModelLoadParams>(), 32);
        assert_eq!(std::mem::size_of::<TranscribeSessionParams>(), 24);
        assert_eq!(std::mem::size_of::<TranscribeRunParams>(), 112);
        assert_eq!(std::mem::size_of::<TranscribeStreamParams>(), 24);
        assert_eq!(std::mem::size_of::<TranscribeCapabilities>(), 56);
        assert_eq!(std::mem::size_of::<TranscribeStreamUpdate>(), 48);
        assert_eq!(std::mem::size_of::<TranscribeStreamText>(), 64);
        assert_eq!(std::mem::size_of::<TranscribeMoonshineStreamingStreamExt>(), 24);
        assert_eq!(std::mem::size_of::<TranscribeParakeetStreamExt>(), 24);
    }
}
