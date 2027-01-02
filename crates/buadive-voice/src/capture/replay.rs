//! Exercise the production mic loop using local synthetic audio, without touching the desktop.
use super::*;
use buadive_core::{AppCommand, VoiceFeedbackMode};
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};

fn audio(phrase: &str) -> Result<Vec<f32>> {
    let dir = std::env::var_os("BUADIVE_PIPER_TEST_DIR")
        .map(std::path::PathBuf::from)
        .ok_or_else(|| anyhow!("Set BUADIVE_PIPER_TEST_DIR to the installed Piper folder"))?;
    let mut child = Command::new(dir.join("piper/piper.exe"))
        .args(["--model", "en_US-lessac-low.onnx", "--output_raw"])
        .args(["--noise_scale", "0", "--noise_w", "0"])
        .current_dir(dir)
        .creation_flags(0x08000000)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    writeln!(child.stdin.take().unwrap(), "{phrase}")?;
    let output = child.wait_with_output()?;
    anyhow::ensure!(output.status.success() && output.stdout.len() > 1024);
    let mut samples = vec![0.; 4096];
    samples.extend(
        output
            .stdout
            .chunks_exact(2)
            .map(|p| f32::from(i16::from_le_bytes([p[0], p[1]])) / 32768.),
    );
    samples.resize(samples.len() + 24000, 0.);
    Ok(samples)
}

#[test]
#[ignore = "Requires installed local STT and BUADIVE_PIPER_TEST_DIR. No mic, speakers or network."]
fn spoken_controls_loopback() -> Result<()> {
    let cfg = VoiceConfig::default();
    let mut stt = TranscribeEngine::load_for_voice(&cfg)?;
    let mut vad =
        VadEngine::load_or_fallback(Path::new(&cfg.vad_model_path), cfg.vad_silence_ms, 32);
    for (phrase, playback, silence, wake, dismiss, task) in [
        ("Hey Dive!", false, false, true, false, false),
        (
            "Hey Dive, what does this mean?",
            false,
            false,
            true,
            false,
            true,
        ),
        ("Open the app.", false, false, false, false, false),
        ("Hide the output.", false, false, false, true, false),
        ("Quiet.", true, true, false, false, false),
        ("Shush!", true, true, false, false, false),
        ("Josh.", true, false, false, false, false),
        (
            "Hey Dive, what does this mean?",
            true,
            false,
            false,
            false,
            false,
        ),
    ] {
        let pcm = audio(phrase)?;
        let (tx, rx) = mpsc::channel();
        for block in pcm.chunks(512) {
            tx.send(block.to_vec())?;
        }
        drop(tx);
        let hub = SteeringHub::new();
        let mut events = hub.subscribe();
        let mut commands = hub.subscribe_app_commands();
        let active = Arc::new(AtomicBool::new(false));
        let ui = Arc::new(RwLock::new(VoiceUiState::default()));
        let feedback = SpeechFeedbackGuard::new(VoiceFeedbackMode::Conversational);
        if playback {
            feedback.begin_utterance("Example answer.", 2000);
        }
        stt.reset();
        vad.reset();
        run_continuous_listening(
            &mut stt,
            &mut IncrementalWordSteerer::new(3),
            &mut vad,
            &hub,
            &ui,
            &active,
            &Arc::new(AtomicBool::new(false)),
            &Arc::new(RwLock::new(String::new())),
            &mpsc::channel().1,
            &mut None,
            true,
            &rx,
            false,
            &ContextSpeechCorrector::new(),
            &mut SpeakerVerifier::new(false, 0.7, None),
            &feedback,
            || ReplyEcho::Audible,
        )?;
        println!("Tested {phrase:?} (playback={playback})");
        assert_eq!(active.load(Ordering::SeqCst), wake, "{phrase}");
        assert_eq!(feedback.is_speaking(), playback && !silence, "{phrase}");
        assert_eq!(
            commands.try_recv().ok(),
            dismiss.then_some(AppCommand::HideOutput)
        );
        if wake {
            assert_eq!(events.try_recv()?.signal, SteerSignal::PrepareSession);
        }
        if task {
            let event = events.try_recv()?;
            assert!(event.is_user_intent() && event.is_final);
            assert!(
                event.text.to_lowercase().starts_with("what does this mean"),
                "{}",
                event.text
            );
        } else {
            assert!(ui.read().last_heard.is_empty());
        }
        assert!(events.try_recv().is_err() && commands.try_recv().is_err());
        assert!(!hub.is_cancelled());
    }
    Ok(())
}

/// A 16 kHz mono 16-bit WAV, padded so the utterance starts and ends in silence.
fn wav(path: &std::path::Path) -> Result<Vec<f32>> {
    let bytes = std::fs::read(path)?;
    let at = bytes.windows(4).position(|w| w == b"data").ok_or_else(|| anyhow!("no data chunk"))? + 8;
    let mut samples = vec![0.; 4096];
    samples.extend(bytes[at..].chunks_exact(2).map(|p| f32::from(i16::from_le_bytes([p[0], p[1]])) / 32768.));
    samples.resize(samples.len() + 24000, 0.);
    Ok(samples)
}

#[test]
#[ignore = "Requires installed local STT and BUADIVE_SPEECH_WAV, a spoken command. No mic, speakers or network."]
fn talking_over_a_reply() -> Result<()> {
    let path = std::env::var_os("BUADIVE_SPEECH_WAV").ok_or_else(|| anyhow!("Set BUADIVE_SPEECH_WAV"))?;
    let pcm = wav(Path::new(&path))?;
    let cfg = VoiceConfig::default();
    let mut stt = TranscribeEngine::load_for_voice(&cfg)?;
    let mut vad = VadEngine::load_or_fallback(Path::new(&cfg.vad_model_path), cfg.vad_silence_ms, 32);
    for heard_back in [ReplyEcho::None, ReplyEcho::Audible] {
        let (tx, rx) = mpsc::channel();
        for block in pcm.chunks(512) {
            tx.send(block.to_vec())?;
        }
        drop(tx);
        let hub = SteeringHub::new();
        let mut events = hub.subscribe();
        let feedback = SpeechFeedbackGuard::new(VoiceFeedbackMode::Conversational);
        feedback.begin_utterance("I found three flights to Dubai, the cheapest one leaves at nine.", 10_000);
        stt.reset();
        vad.reset();
        run_continuous_listening(
            &mut stt,
            &mut IncrementalWordSteerer::new(3),
            &mut vad,
            &hub,
            &Arc::new(RwLock::new(VoiceUiState::default())),
            &Arc::new(AtomicBool::new(true)),
            &Arc::new(AtomicBool::new(false)),
            &Arc::new(RwLock::new(String::new())),
            &mpsc::channel().1,
            &mut None,
            true,
            &rx,
            false,
            &ContextSpeechCorrector::new(),
            &mut SpeakerVerifier::new(false, 0.7, None),
            &feedback,
            || heard_back,
        )?;
        let mut said = Vec::new();
        while let Ok(event) = events.try_recv() {
            if event.is_user_intent() {
                said.push(event.text);
            }
        }
        println!("{heard_back:?}: heard {said:?}, still speaking {}", feedback.is_speaking());
        match heard_back {
            ReplyEcho::Audible => assert!(said.is_empty() && feedback.is_speaking()),
            _ => assert!(!said.is_empty() && !feedback.is_speaking()),
        }
    }
    Ok(())
}
