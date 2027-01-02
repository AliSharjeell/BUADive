#[cfg(target_os = "linux")]
pub mod audience;
pub mod capture;
pub mod corrector;
pub mod custom_stt;
#[cfg(target_os = "macos")]
mod echo;
pub mod ffi;
#[cfg(windows)]
pub mod raw_mic;
mod reply_echo;
pub mod resampler;
pub mod ring;
pub mod silero;
#[cfg(target_os = "linux")]
pub mod kokoro;
pub mod speaker;
pub mod speech_out;
mod playback;
pub use playback::play_speech;
#[cfg(target_os = "linux")]
pub use playback::play_kokoro;
pub mod steerer;
mod tiny_asr;
pub mod vad;
#[cfg(windows)]
pub mod windows_voice;

pub use capture::{list_input_devices, probe_microphone, VoiceEngine, VoiceUiState};
pub use corrector::{ContextSpeechCorrector, CorrectionContext, CorrectionOutcome};
#[cfg(target_os = "macos")]
pub use echo::{microphone_access, show_microphone_modes};
pub use ffi::TranscribeEngine;
pub use resampler::Resampler16k;
pub use ring::{AudioRingBuffer, TimestampedFrame};
pub use silero::{onnx_environment, SileroVad, VadEngine};
pub use speaker::{extract_voice_embedding, SpeakerProfile, SpeakerVerdict, SpeakerVerifier};
pub use speech_out::SpeechFeedbackGuard;
pub use steerer::{
    classify_dormant_wake, classify_speech_signal, DormantWakeDecision, FinalizedSpeech,
    IncrementalWordSteerer, SteerDecision,
};
pub use vad::SimpleVad;

pub use steerer::next_session;
