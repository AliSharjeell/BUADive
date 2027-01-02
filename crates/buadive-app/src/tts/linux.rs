//! Linux spoken feedback. Only accepted user turns and published replies reach the speaker.
use anyhow::{Context, Result};
use buadive_agent::{AgentHarness, AgentRunOutcome};
use buadive_core::{AppConfig, SteeringHub, VoiceFeedbackMode};
use buadive_voice::{
    SpeechFeedbackGuard, VoiceEngine,
    kokoro::{self, Kokoro},
    play_kokoro,
    speech_out::SpeechRequest,
};
use parking_lot::RwLock;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot};

fn pack() -> Result<std::path::PathBuf> {
    Ok(crate::install::models_folder()?.join("kokoro"))
}

pub fn available_voices() -> Vec<(String, String)> {
    let Ok(root) = pack() else {
        return Vec::new();
    };
    kokoro::available_voices(&root)
        .into_iter()
        .map(|stem| {
            let label = kokoro::voice_label(&stem);
            (stem, label)
        })
        .collect()
}

pub fn installed() -> bool {
    pack().is_ok_and(|root| {
        [
            "kokoro-v1.0.int8.onnx",
            "am_michael.f32",
            "config.json",
            buadive_core::paths::ONNX_LIB,
        ]
        .iter()
        .all(|name| root.join(name).is_file())
    })
}

// Never read back a trailing offer, a follow-up question or an unbounded transcript.
fn brief(summary: &str, success: bool, mode: VoiceFeedbackMode) -> Option<&str> {
    let summary = summary.trim();
    if summary.is_empty() {
        return None;
    }
    if !success {
        return Some("I couldn't finish that.");
    }
    let end = summary
        .char_indices()
        .find_map(|(i, ch)| {
            let end = i + ch.len_utf8();
            match ch {
                '\n' | '!' | '?' => Some(end),
                '.' if summary[end..].starts_with(char::is_whitespace) => Some(end),
                _ => None,
            }
        })
        .unwrap_or(summary.len());
    let sentence = summary[..end].trim();
    if sentence.ends_with('?') {
        return Some("I need your input.");
    }
    let limit = match mode {
        VoiceFeedbackMode::Brief => 90,
        VoiceFeedbackMode::Conversational => 150,
        VoiceFeedbackMode::Silent => return None,
    };
    if sentence.chars().count() > limit || sentence.contains("://") || sentence.contains('`') {
        return Some("The details are on screen.");
    }
    Some(sentence)
}

enum Message {
    Speak {
        text: String,
        epoch: u64,
        request: SpeechRequest,
        queued: Instant,
        interim: bool,
    },
    Drain(oneshot::Sender<()>),
}

#[derive(Clone)]
pub struct Speaker {
    guard: SpeechFeedbackGuard,
    hub: SteeringHub,
    tx: mpsc::Sender<Message>,
}

impl Speaker {
    pub fn attach(
        harness: &mut AgentHarness,
        guard: SpeechFeedbackGuard,
        voice: Option<VoiceEngine>,
        settings: Arc<RwLock<AppConfig>>,
    ) -> Self {
        let (tx, mut rx) = mpsc::channel(4);
        let hub = harness.hub.clone();
        let speaker = Self {
            guard: guard.clone(),
            hub: hub.clone(),
            tx,
        };
        let listener = speaker.clone();
        harness.reply_available = installed;
        harness.on_reply = Some(Arc::new(move |text| {
            listener.stop();
            listener.enqueue(text, true);
        }));
        let result = std::thread::Builder::new()
            .name("buadive-kokoro".into())
            .spawn(move || {
                let mut model = None;
                while let Some(message) = rx.blocking_recv() {
                    let (text, epoch, request, queued, interim) = match message {
                        Message::Speak {
                            text,
                            epoch,
                            request,
                            queued,
                            interim,
                        } => (text, epoch, request, queued, interim),
                        Message::Drain(done) => {
                            let _ = done.send(());
                            continue;
                        }
                    };
                    let stale = || {
                        !request.is_current() || epoch != hub.cancel_epoch() || hub.is_cancelled()
                    };
                    if stale() {
                        continue;
                    }
                    let (rate, gain, preferred_voice) = {
                        let config = settings.read();
                        (
                            config.voice.speech_rate(),
                            config.voice.speech_gain(),
                            config.voice.selected_speech_voice().map(str::to_owned),
                        )
                    };
                    // Keep the microphone available during model load and inference.
                    let synthesized = (|| -> Result<Option<Vec<i16>>> {
                        let root = pack()?;
                        if model.is_none() {
                            model = Some(Kokoro::load_with_voice(&root, preferred_voice.as_deref())?);
                        } else if let Some(kokoro) = model.as_mut() {
                            kokoro.set_voice(&root, preferred_voice.as_deref())?;
                        }
                        if stale() {
                            return Ok(None);
                        }
                        let samples = model
                            .as_mut()
                            .context("Missing Kokoro session")?
                            .synthesize(&text, rate)?;
                        anyhow::ensure!(!samples.is_empty(), "Kokoro returned no samples");
                        Ok(Some(samples))
                    })();
                    let samples = match synthesized {
                        Ok(Some(samples)) => samples,
                        Ok(None) => continue,
                        Err(e) => {
                            tracing::warn!("Kokoro synthesis failed: {e:#}");
                            continue;
                        }
                    };
                    if stale() || !request.begin_playback(&text) {
                        continue;
                    }
                    if !stale() {
                        if let Some(voice) = &voice {
                            voice.monitor_feedback();
                            crate::notch::wake();
                        }
                        tracing::info!(
                            interim,
                            ready_ms = queued.elapsed().as_millis() as u64,
                            samples = samples.len(),
                            "Kokoro playback"
                        );
                        if let Err(e) = play_kokoro(samples, guard.clone(), gain) {
                            tracing::warn!("Kokoro playback failed: {e:#}");
                        }
                    }
                    request.finish_playback();
                    if voice.is_some() {
                        crate::notch::wake();
                    }
                }
            });
        if let Err(e) = result {
            tracing::warn!("Could not start Kokoro: {e}");
        }
        speaker
    }

    fn enqueue(&self, text: &str, interim: bool) {
        let epoch = self.hub.cancel_epoch();
        if self.hub.is_cancelled() {
            return;
        }
        let Some(request) = self.guard.queue_utterance() else {
            return;
        };
        let message = Message::Speak {
            text: text.to_owned(),
            epoch,
            request,
            queued: Instant::now(),
            interim,
        };
        if self.tx.try_send(message).is_err() {
            tracing::warn!("Kokoro queue unavailable");
        }
    }

    pub fn stop(&self) {
        self.guard.cancel_on_barge_in();
    }

    pub fn complete(&self, harness: &AgentHarness, outcome: &AgentRunOutcome) {
        let live = harness.status();
        if live.output_updated_at.is_some()
            && !live.output_quiet
            && let Some(line) = brief(&live.output_text, outcome.success, self.guard.mode())
        {
            self.enqueue(line, false);
        }
    }

    pub async fn drain(&self) {
        let (tx, rx) = oneshot::channel();
        let wait = async {
            if self.tx.send(Message::Drain(tx)).await.is_ok() {
                let _ = rx.await;
            }
        };
        if tokio::time::timeout(Duration::from_secs(24), wait)
            .await
            .is_err()
        {
            self.stop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_questions_and_no_false_success_on_failures() {
        let brief = |s, ok| super::brief(s, ok, VoiceFeedbackMode::Conversational);
        assert_eq!(
            brief("Saved notes.odt. Read it?", true),
            Some("Saved notes.odt.")
        );
        assert_eq!(
            super::brief(&"x".repeat(91), true, VoiceFeedbackMode::Brief),
            Some("The details are on screen.")
        );
        assert_eq!(
            brief("Saved the document. Do you want me to read it?", true),
            Some("Saved the document.")
        );
        assert_eq!(brief("Which account?", true), Some("I need your input."));
        assert_eq!(brief("Saved.", false), Some("I couldn't finish that."));
        assert_eq!(brief("", true), None);
    }
}
