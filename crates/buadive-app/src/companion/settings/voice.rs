use super::super::*;

fn local_copy(lang: UiLanguage, en: &'static str, ko: &'static str) -> &'static str {
    if lang == UiLanguage::Korean { ko } else { tr(lang, en) }
}

pub(super) fn voice_settings(s: &CompanionState, k: &Kit, stack: bool, overlays: &mut Vec<El>) -> El {
    let lang = s.lang();
    let line = || if stack { col().w_full().gap(8.) } else { row().w_full().items_center().justify_between().gap(12.) };
    let label_column = || if stack { col().w_full() } else { col().grow(1.).shrink().min_w(0.) };
    let devices = std::iter::once(SelectOption::new("", tr(lang, "System default")))
        .chain(s.input_devices.iter().map(|name| SelectOption::new(name, name)));
    let current = s.cfg_snapshot.voice.input_device.as_deref().unwrap_or_default().trim();
    let microphone = Select::options("microphone-picker", devices)
        .current(Some(current)).placeholder(tr(lang, "Device unavailable")).label(tr(lang, "Input device"))
        .appearance(SelectAppearance::Field).fill().match_trigger_width().control_size(ControlSize::Large)
        .open_state(&s.microphone_picker, |s: &mut CompanionState| &mut s.microphone_picker)
        .on_choose(|s: &mut CompanionState, name, _| {
            s.select_microphone((!name.is_empty()).then(|| name.to_owned()));
        }).build(k, overlays);
    let meter_width = if stack { 60. } else { 136. };
    let listening = s.voice_ui.listening;
    let mic_status = tr(lang, if listening { "Listening" }
        else if !s.voice_ui.monitoring { "Muted" }
        else if s.cfg_snapshot.voice.wake_on_hey_dive { "Wake standby" }
        else { "Voice controls" });
    let level = if listening { (s.voice_ui.rms_level * 1800.).clamp(0., meter_width) } else { 0. };
    let name = if s.voice_ui.mic_name.is_empty() { tr(lang, "Waiting for microphone…") } else { &s.voice_ui.mic_name };
    let input = section_card(tr(lang, "Microphone"), col().w_full().gap(14.)
        .child(row().w_full().gap(12.).items_center()
            .child(col().grow(1.).shrink().min_w(0.).child(microphone))
            .child(Button::new(tr(lang, "Refresh")).variant(ButtonVariant::GhostMuted)
                .on_press(|s: &mut CompanionState| s.refresh_microphones())
                .build(k).key("btn-refresh-mics")))
        .child(row().w_full().gap(10.).items_center()
            .child(pill_badge(mic_status,
                if listening { success_color() } else { text_muted() }))
            .child(text(name.to_owned()).grow(1.).min_w(0.).shrink().truncate()
                .font(ui_style(lang, 13., 440.)).color(text_muted()))
            .child(row().w(meter_width).h(5.).radius(3.).fill(bg_hover())
                .child(el().w(level).h_full().radius(3.).fill(success_color()))))
        .children((!s.voice_ui.ready)
            .then(|| s.voice_ui.last_error.as_deref().map(str::trim).filter(|e| !e.is_empty()))
            .flatten()
            .map(|err| {
                text(err.to_owned())
                    .key("voice-last-error")
                    .font(ui_style(lang, 11.5, 450.).lh(15.))
                    .color(warning_color())
                    .wrap()
            }))
            .children(cfg!(target_os = "macos").then(|| {
                row()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(10.0)
                    .child(
                        text(tr(lang, "Sound from this Mac is left out. To leave out other people and noise, start listening and choose Voice Isolation."))
                            .font(ui_style(lang, 12.0, 400.0).lh(15.0))
                            .color(text_muted()),
                    )
                    .child(
                        Button::new(tr(lang, "Voice Isolation"))
                            .variant(ButtonVariant::GhostMuted)
                            .control_size(ControlSize::Small)
                            .on_press(|_: &mut CompanionState| {
                                #[cfg(target_os = "macos")]
                                buadive_voice::show_microphone_modes();
                            })
                            .build(k)
                            .key("btn-mic-modes"),
                    )
            }))
    );
    let legacy_speech = Select::options(
        "legacy-speech-picker",
        SpeechModel::LEGACY
            .iter()
            .map(|m| SelectOption::new(m.file_name(), i18n::legacy_model_option(lang, *m))),
    )
    .label(tr(lang, "Legacy models"))
    .placeholder(tr(lang, "Legacy models (Moonshine Medium · Retired)"))
    .current((s.active_custom_speech.is_none() && s.speech_model.is_legacy()).then(|| s.speech_model.file_name()))
    .appearance(SelectAppearance::Field)
    .fill()
    .match_trigger_width()
    .control_size(ControlSize::Regular)
    .open_state(&s.legacy_speech_picker, |s: &mut CompanionState| {
        &mut s.legacy_speech_picker
    })
    .on_choose(|s: &mut CompanionState, file, _| {
        let picked = SpeechModel::from_path(file);
        s.choose_speech_model(picked);
    })
    .build(k, overlays);
    let custom_api = s.cfg_snapshot.voice.stt_backend == SttBackend::CustomApi;
    let mut voice_body = col().w_full().gap(12.);
    if custom_api {
        let model = s.cfg_snapshot.voice.custom_stt_api.model.trim();
        let summary = if model.is_empty() {
            "Speech recognition uses Custom STT API. Audio is sent in batches after pauses; live partial steering is disabled.".to_string()
        } else {
            format!("Speech recognition uses Custom STT API ({model}). Audio is sent in batches after pauses; live partial steering is disabled.")
        };
        voice_body = voice_body.child(field_label(&summary));
    } else {
        voice_body = voice_body
            .child(legacy_speech)
            .child(super::super::welcome::speech_options(s, k, "seg-speech-model", stack))
            .child(field_label(tr(lang, "Cohere Transcribe 2 Nano is the main model. Speech is transcribed locally on this computer.")))
            .children((s.active_custom_speech.is_none()
                && matches!(s.speech_model, SpeechModel::GigaAmMultilingual | SpeechModel::ParakeetUltra)).then(|| {
                toggle_row(
                    tr(lang, "Romanian speech (Română)"),
                    tr(lang, "Write what you say with Romanian letters. Turn off for languages other than Romanian and English."),
                    s.cfg_snapshot.voice.romanian_speech,
                    "sw-romanian-speech",
                    |s: &mut CompanionState| {
                        s.cfg_snapshot.voice.romanian_speech = !s.cfg_snapshot.voice.romanian_speech;
                        s.commit_config(true);
                        if let Some(ref deps) = s.deps {
                            deps.voice.reload(s.cfg_snapshot.voice.clone());
                        }
                    },
                    k,
                )
            }))
            .children((s.active_custom_speech.is_none() && matches!(s.speech_model, SpeechModel::Cohere2Nano | SpeechModel::Cohere2Q6 | SpeechModel::Cohere2Q8)).then(|| {
                let options = std::iter::once(SelectOption::new("", local_copy(lang, "Auto-detect (14 languages)", "자동 감지 (14개 언어)")))
                    .chain(buadive_core::COHERE_LANGUAGES.iter().map(|(code, label)| SelectOption::new(*code, *label)));
                let current = s.cfg_snapshot.voice.resolved_cohere_language().unwrap_or("");
                let picker = Select::options("cohere-language-picker", options)
                    .current(Some(current))
                    .label(local_copy(lang, "Cohere language", "Cohere 인식 언어"))
                    .appearance(SelectAppearance::Field)
                    .fill()
                    .match_trigger_width()
                    .control_size(ControlSize::Regular)
                    .open_state(&s.cohere_language_picker, |s: &mut CompanionState| &mut s.cohere_language_picker)
                    .on_choose(|s: &mut CompanionState, code, _| {
                        let pinned = (!code.is_empty()).then(|| code.to_owned());
                        s.cfg_snapshot.voice.cohere_vietnamese = pinned.as_deref() == Some("vi");
                        s.cfg_snapshot.voice.cohere_language = pinned;
                        s.commit_config(true);
                        if let Some(ref deps) = s.deps {
                            deps.voice.reload(s.cfg_snapshot.voice.clone());
                        }
                    })
                    .build(k, overlays);
                col().w_full().gap(4.)
                    .child(picker)
                    .child(field_label(local_copy(lang, "Pin one language for Cohere Transcribe 2, or choose Auto-detect.", "Cohere Transcribe 2에서 인식할 언어를 고정하거나 자동 감지를 선택하세요.")))
            }));
    }
    voice_body = voice_body.child(toggle_row(
                tr(lang, "Listen on startup"),
                tr(lang, "The shortcut toggles listening. Stop cancels the task."),
                s.cfg_snapshot.voice.always_listening,
                "sw-always-listen",
                |s: &mut CompanionState| {
                    s.cfg_snapshot.voice.always_listening = !s.cfg_snapshot.voice.always_listening;
                    if s.cfg_snapshot.voice.always_listening {
                        if s.cfg_snapshot.voice.wake_on_hey_dive {
                            s.cfg_snapshot.voice.wake_on_hey_dive = false;
                            if let Some(deps) = &s.deps {
                                deps.voice.reload(s.cfg_snapshot.voice.clone());
                            }
                        }
                        if let Some(ref deps) = s.deps {
                            deps.voice.start_listening();
                        }
                    } else if let Some(ref deps) = s.deps {
                        deps.voice.stop_listening();
                    }
                    if let Some(ref deps) = s.deps {
                        s.voice_ui = deps.companion_voice();
                    }
                    s.commit_config(true);
                },
                k,
            ));
    if !custom_api {
        voice_body = voice_body.child(
            line()
                .child(
                    label_column()
                        .gap(2.0)
                        .child(
                            text(local_copy(lang, "Silence timeout", "무음 대기 시간"))
                                .font(ui_style(lang, 13.0, 500.0).lh(16.0))
                                .color(text_primary()),
                        )
                        .child(
                            text(local_copy(lang, "How long to wait after you stop speaking before finalizing. Raise this if sentences get cut off.", "말을 멈춘 뒤 문장을 확정하기까지 기다리는 시간입니다. 문장이 자주 끊기면 늘려보세요."))
                                .font(ui_style(lang, 11.5, 400.0).lh(15.0))
                                .color(text_dim())
                                .wrap(),
                        ),
                )
                .child({
                    const VAD_SILENCE_MS: [u64; 5] = [550, 780, 1100, 1500, 2200];
                    const VAD_LABELS: [&str; 5] = ["550ms", "780ms", "1.1s", "1.5s", "2.2s"];
                    let current = s.cfg_snapshot.voice.vad_silence_ms;
                    let silence_idx = VAD_SILENCE_MS
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, v)| v.abs_diff(current))
                        .map(|(i, _)| i)
                        .unwrap_or(1);
                    SegmentedControl::new(&VAD_LABELS, Some(silence_idx))
                        .key("seg-vad-silence")
                        .fit()
                        .on_pick(|s: &mut CompanionState, idx: usize, _| {
                            s.cfg_snapshot.voice.vad_silence_ms = VAD_SILENCE_MS[idx];
                            s.commit_config(true);
                            if let Some(ref deps) = s.deps {
                                deps.voice.reload(s.cfg_snapshot.voice.clone());
                            }
                        })
                        .build(k)
                }),
        );
    }
    if !custom_api {
        voice_body = voice_body.child(
                line()
                    .child(
                        label_column()
                            .gap(2.0)
                            .child(
                                text(tr(lang, "Unload speech model when idle"))
                                    .font(ui_style(lang, 13.0, 500.0).lh(16.0))
                                    .color(text_primary()),
                            )
                            .child(
                                text(tr(lang, "Free memory after a pause. The shortcut reloads the model."))
                                    .font(ui_style(lang, 11.5, 400.0).lh(15.0))
                                    .color(text_dim())
                                    .wrap(),
                            ),
                    )
                    .child({
                        const IDLE_SECS: [u64; 5] = [0, 60, 300, 900, 1800];
                        let idle_idx = IDLE_SECS
                            .iter()
                            .position(|&v| v == s.cfg_snapshot.voice.idle_unload_secs)
                            .unwrap_or(2);
                        SegmentedControl::new(&i18n::idle_unload_labels(lang), Some(idle_idx))
                            .key("seg-voice-idle-unload")
                            .fit()
                            .on_pick(|s: &mut CompanionState, idx: usize, _| {
                                s.cfg_snapshot.voice.idle_unload_secs = IDLE_SECS[idx];
                                s.commit_config(true);
                                if let Some(ref deps) = s.deps {
                                    deps.voice.reload(s.cfg_snapshot.voice.clone());
                                }
                            })
                            .build(k)
                    }),
            );
    }
    let voice_card = section_card(tr(lang, "Speech recognition"), voice_body);

    #[cfg(target_os = "linux")]
    let voice_card = voice_card.child(toggle_row(
        tr(lang, "Read replies aloud"),
        tr(lang, "Kokoro speaks a short result on this device. Stop interrupts playback."),
        s.cfg_snapshot.voice.feedback_mode != buadive_core::VoiceFeedbackMode::Silent,
        "sw-read-replies",
        |s| s.read_replies(s.cfg_snapshot.voice.feedback_mode == buadive_core::VoiceFeedbackMode::Silent),
        k,
    ));
    #[cfg(target_os = "linux")]
    let voice_card = if s.cfg_snapshot.voice.feedback_mode != buadive_core::VoiceFeedbackMode::Silent {
        let card = voice_card.child(toggle_row(
            tr(lang, "Answer during tasks with Codex"),
            tr(lang, "Extra Codex requests use tokens and send recent activity and, for questions, a task screenshot. Takes effect on the next task."),
            s.cfg_snapshot.voice.codex_task_replies,
            "sw-codex-task-replies",
            |s: &mut CompanionState| {
                s.cfg_snapshot.voice.codex_task_replies = !s.cfg_snapshot.voice.codex_task_replies;
                s.commit_config(true);
            },
            k,
        ).key("codex-task-replies-row"));
        let card = if !s.speech_voices.is_empty() {
            card.child(speech_voice_picker(s, k, None, Some(buadive_voice::kokoro::DEFAULT_VOICE), overlays))
        } else {
            card
        };
        card.child(speech_pace(s, k, true))
    } else { voice_card };
    #[cfg(target_os = "linux")]
    let voice_card = voice_card.child(toggle_row(
        tr(lang, "Filter side conversations with Jev"),
        tr(
            lang,
            if s.deps.is_some() && buadive_providers::jev::is_configured() {
                "When the intended listener is unclear, BUA Dive sends the final transcript to TypeSafe. Usage charges may apply. Manage the key under Providers."
            } else {
                "When the intended listener is unclear, BUA Dive sends the final transcript to TypeSafe. Usage charges may apply. Unavailable until you add a key under Providers or set TYPESAFE_API_KEY."
            },
        ),
        s.cfg_snapshot.jev_voice_filter,
        "sw-jev-voice-filter",
        |s: &mut CompanionState| {
            s.cfg_snapshot.jev_voice_filter = !s.cfg_snapshot.jev_voice_filter;
            s.commit_config(true);
        },
        k,
    ));
    let controls = col().w_full().gap(10.)
            .child(toggle_row(
                tr(lang, "Use my pointer for questions"),
                tr(lang, "Point at a control and ask “What does this mean?” Its position and accessible label help the model answer."),
                s.cfg_snapshot.pointer_context,
                "sw-pointer-context",
                |s: &mut CompanionState| {
                    s.cfg_snapshot.pointer_context = !s.cfg_snapshot.pointer_context;
                    s.commit_config(true);
                },
                k,
            ))
            .child(toggle_row(
                tr(lang, "Wake with “Hey Dive”"),
                tr(lang, "Keeps the mic and local speech model on in standby. Say “Hey Dive” alone or before a task. Stop returns to standby."),
                s.cfg_snapshot.voice.wake_on_hey_dive,
                "sw-wake",
                |s: &mut CompanionState| {
                    let voice = &mut s.cfg_snapshot.voice;
                    voice.wake_on_hey_dive = !voice.wake_on_hey_dive;
                    if voice.wake_on_hey_dive { voice.always_listening = false; }
                    if let Some(deps) = &s.deps {
                        deps.voice.stop_listening();
                        deps.voice.reload(voice.clone());
                    }
                    s.commit_config(true);
                },
                k,
            ));
    #[cfg(all(windows, target_arch = "x86_64"))]
    let controls = controls.child(spoken_replies(s, k, stack, overlays));
    let page = col().w_full().gap(16.).child(input)
        .child(section_card(tr(lang, "Voice and pointer"), controls));
    #[cfg(target_os = "macos")]
    let page = {
        let mut mac_output = col().w_full().gap(12.)
            .child(toggle_row(
                tr(lang, "Read replies aloud"),
                tr(lang, "Speak replies and final task results in your Mac’s system voice."),
                s.cfg_snapshot.voice.feedback_mode != buadive_core::VoiceFeedbackMode::Silent,
                "sw-read-replies",
                |s| s.read_replies(s.cfg_snapshot.voice.feedback_mode == buadive_core::VoiceFeedbackMode::Silent),
                k,
            ))
            .child(toggle_row(
                tr(lang, "Narrate task execution"),
                tr(lang, "Announce actions such as opening apps and switching tabs."),
                s.cfg_snapshot.voice.narrates_task_execution(),
                "sw-narrate-tasks",
                |s| s.narrate_task_execution(!s.cfg_snapshot.voice.narrates_task_execution()),
                k,
            ));
        if s.cfg_snapshot.voice.feedback_mode != buadive_core::VoiceFeedbackMode::Silent && !s.speech_voices.is_empty() {
            mac_output = mac_output.child(speech_voice_picker(s, k, Some("System default"), None, overlays));
        }
        page.child(section_card(tr(lang, "Voice Output"), mac_output))
    };
    let backend_card = custom_stt_api_card(s, k, stack);
    let page = page.child(voice_card).child(backend_card);
    if custom_api {
        page
    } else {
        page.child(super::custom_speech::custom_speech_card(s, k, stack, overlays))
    }
}

fn custom_stt_api_card(s: &CompanionState, k: &Kit, stack: bool) -> El {
    let lang = s.lang();
    let custom_api = s.cfg_snapshot.voice.stt_backend == SttBackend::CustomApi;
    let picker = SegmentedControl::new(&["Local", "Custom API"], Some(usize::from(custom_api)))
        .key("seg-stt-backend")
        .fit()
        .on_pick(|s: &mut CompanionState, idx: usize, _| {
            s.cfg_snapshot.voice.stt_backend = if idx == 1 {
                SttBackend::CustomApi
            } else {
                SttBackend::Local
            };
            s.custom_stt_test_status = None;
            s.commit_config(true);
            if let Some(deps) = &s.deps {
                deps.voice.reload(s.cfg_snapshot.voice.clone());
            }
        })
        .build(k);

    let mut body = col().w_full().gap(12.).child(
        (if stack { col().w_full().gap(8.) } else { row().w_full().items_center().justify_between().gap(12.) })
            .child(
                (if stack { col().w_full() } else { col().grow(1.).shrink().min_w(0.) })
                    .gap(2.)
                    .child(
                        text("Speech recognition backend")
                            .font(ui_style(lang, 13., 500.).lh(16.))
                            .color(text_primary()),
                    )
                    .child(
                        text("Use local on-device models or an OpenAI-compatible /audio/transcriptions API.")
                            .font(ui_style(lang, 11.5, 400.).lh(15.))
                            .color(text_dim())
                            .wrap(),
                    ),
            )
            .child(picker),
    );

    if custom_api {
        body = body
            .child(
                TextInput::new(&s.custom_stt_endpoint_edit)
                    .width(None)
                    .placeholder("https://api.openai.com/v1/audio/transcriptions")
                    .on_edit(|s: &mut CompanionState| &mut s.custom_stt_endpoint_edit)
                    .on_blur(|s: &mut CompanionState, _| s.commit_custom_stt_settings())
                    .label("Endpoint URL")
                    .build(k)
                    .key("custom-stt-endpoint"),
            )
            .child(
                TextInput::new(&s.custom_stt_model_edit)
                    .width(None)
                    .placeholder("whisper-1")
                    .on_edit(|s: &mut CompanionState| &mut s.custom_stt_model_edit)
                    .on_blur(|s: &mut CompanionState, _| s.commit_custom_stt_settings())
                    .label("Model")
                    .build(k)
                    .key("custom-stt-model"),
            )
            .child(
                TextInput::new(&s.custom_stt_language_edit)
                    .width(None)
                    .placeholder("Auto (optional, e.g. en, es, ja)")
                    .on_edit(|s: &mut CompanionState| &mut s.custom_stt_language_edit)
                    .on_blur(|s: &mut CompanionState, _| s.commit_custom_stt_settings())
                    .label("Language (optional)")
                    .build(k)
                    .key("custom-stt-language"),
            )
            .child(
                TextInput::new(&s.custom_stt_key_env_edit)
                    .width(None)
                    .placeholder("BUADIVE_STT_API_KEY")
                    .on_edit(|s: &mut CompanionState| &mut s.custom_stt_key_env_edit)
                    .on_blur(|s: &mut CompanionState, _| s.commit_custom_stt_settings())
                    .label("API key environment variable")
                    .build(k)
                    .key("custom-stt-key-env"),
            )
            .child(field_label(
                "The API key is read from this environment variable at request time and is never saved to config.json.",
            ))
            .child(
                row()
                    .w_full()
                    .items_center()
                    .gap(12.)
                    .child(
                        Button::new("Test connection")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Regular)
                            .on_press(|s: &mut CompanionState| s.test_custom_stt_connection())
                            .build(k)
                            .key("btn-test-custom-stt"),
                    )
                    .children(s.custom_stt_test_status.as_ref().map(|(ok, msg)| {
                        text(msg.clone())
                            .grow(1.)
                            .shrink()
                            .min_w(0.)
                            .wrap()
                            .font(ui_style(lang, 12., 440.).lh(16.))
                            .color(if *ok { success_color() } else { warning_color() })
                    })),
            );
    }

    section_card("Custom STT API", body)
}

#[cfg(any(target_os = "linux", target_os = "macos", all(windows, target_arch = "x86_64")))]
fn speech_voice_picker(
    s: &CompanionState,
    k: &Kit,
    default_label: Option<&'static str>,
    default_value: Option<&'static str>,
    overlays: &mut Vec<El>,
) -> El {
    let lang = s.lang();
    let options = default_label
        .into_iter()
        .map(|label| SelectOption::new("", tr(lang, label)))
        .chain(s.speech_voices.iter().map(|(id, label)| SelectOption::new(id, label)));
    let current = s
        .cfg_snapshot
        .voice
        .selected_speech_voice()
        .or(default_value)
        .unwrap_or_default();
    col()
        .w_full()
        .gap(6.)
        .child(field_label(tr(lang, "Voice")))
        .child(
            Select::options("speech-voice-picker", options)
                .current(Some(current))
                .placeholder(tr(lang, "Voice unavailable"))
                .label(tr(lang, "Voice"))
                .appearance(SelectAppearance::Field)
                .fill()
                .match_trigger_width()
                .control_size(ControlSize::Regular)
                .open_state(&s.speech_voice_picker, |s: &mut CompanionState| {
                    &mut s.speech_voice_picker
                })
                .on_choose(move |s: &mut CompanionState, id, _| {
                    let is_default = id.is_empty() || default_value == Some(id);
                    s.cfg_snapshot.voice.speech_voice = (!is_default).then(|| id.to_owned());
                    s.commit_config(true);
                })
                .build(k, overlays),
        )
}

/// Speaking speed and volume of spoken replies.
#[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
fn speech_pace(s: &CompanionState, k: &Kit, speed: bool) -> El {
    const SPEEDS: [(&str, u16); 4] = [("0.8×", 80), ("1×", 100), ("1.25×", 125), ("1.5×", 150)];
    const VOLUMES: [(&str, u16); 4] = [("25%", 25), ("50%", 50), ("75%", 75), ("100%", 100)];
    let lang = s.lang();
    let voice = &s.cfg_snapshot.voice;
    let mut block = col().w_full().gap(6.);
    if speed {
        let current = SPEEDS.iter().position(|(_, percent)| *percent == voice.speech_speed);
        block = block.child(field_label(tr(lang, "Speaking speed"))).child(
            SegmentedControl::new(&SPEEDS.map(|(label, _)| label), current)
                .key("seg-speech-speed")
                .fit()
                .on_pick(|s: &mut CompanionState, i: usize, _| {
                    s.cfg_snapshot.voice.speech_speed = SPEEDS[i].1;
                    s.commit_config(true);
                })
                .build(k),
        );
    }
    let current = VOLUMES.iter().position(|(_, percent)| *percent == voice.speech_volume);
    block.child(field_label(tr(lang, "Volume"))).child(
        SegmentedControl::new(&VOLUMES.map(|(label, _)| label), current)
            .key("seg-speech-volume")
            .fit()
            .on_pick(|s: &mut CompanionState, i: usize, _| {
                s.cfg_snapshot.voice.speech_volume = VOLUMES[i].1;
                s.commit_config(true);
            })
            .build(k),
    )
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(in crate::companion) fn has_hebrew_voice() -> bool {
    buadive_voice::windows_voice::spoken_languages().iter().any(|language| language == "he")
}

#[cfg(any(target_os = "linux", target_os = "macos", all(windows, target_arch = "x86_64")))]
pub(in crate::companion) fn list_speech_voices() -> Vec<(String, String)> {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        buadive_voice::windows_voice::installed_voices()
            .into_iter()
            .map(|voice| {
                let label = voice.label();
                (voice.id, label)
            })
            .collect()
    }
    #[cfg(target_os = "macos")]
    {
        crate::tts::system_voices()
    }
    #[cfg(target_os = "linux")]
    {
        crate::tts::available_voices()
    }
}

/// Hebrew replies use a voice installed in Windows, with or without the English Piper voice.
#[cfg(all(windows, target_arch = "x86_64"))]
fn spoken_replies(s: &CompanionState, k: &Kit, stack: bool, overlays: &mut Vec<El>) -> El {
    let lang = s.lang();
    let on = s.cfg_snapshot.voice.feedback_mode != buadive_core::VoiceFeedbackMode::Silent;
    let selected = usize::from(s.cfg_snapshot.voice.speech_output == SpeechOutput::ElevenLabs);
    let choice = SegmentedControl::new(&[tr(lang, "On-device Piper"), tr(lang, "ElevenLabs")], Some(selected))
        .key("seg-speech-output")
        .fit()
        .on_pick(|s: &mut CompanionState, idx: usize, _| {
            s.cfg_snapshot.voice.speech_output = if idx == 0 { SpeechOutput::Piper } else { SpeechOutput::ElevenLabs };
            s.read_replies(false);
        })
        .build(k);
    let cloud = selected == 1;
    let replies = if cloud {
        elevenlabs_replies(s, k, choice)
    } else {
        col().w_full().gap(10.).child(choice).child(english_replies(s, k, stack))
    };
    let piper_ready = matches!(s.speech_pack, SpeechPack::Ready);
    let mut block = col().w_full().gap(6.).child(replies);
    if !cloud && s.hebrew_voice && !piper_ready {
        block = block.child(toggle_row(
            tr(lang, "Read Hebrew replies aloud"),
            tr(lang, "Uses the Hebrew voice installed in Windows. Say “שקט” to silence it."),
            on, "sw-read-hebrew", move |s| s.read_replies(!on), k,
        ));
    } else if !cloud && !piper_ready && !s.speech_voices.is_empty() {
        block = block.child(toggle_row(
            tr(lang, "Use a Windows voice"),
            tr(lang, "Speak replies with a voice already installed in Windows, without downloading Piper."),
            on,
            "sw-read-windows",
            move |s| {
                if !on && s.cfg_snapshot.voice.selected_speech_voice().is_none() {
                    s.cfg_snapshot.voice.speech_voice = s.speech_voices.first().map(|(id, _)| id.clone());
                }
                s.read_replies(!on);
            },
            k,
        ));
    } else if s.speech_model == SpeechModel::WhisperHebrew {
        block = block.child(field_label(tr(lang, if s.hebrew_voice {
            "Hebrew replies use the Hebrew voice installed in Windows. Say “שקט” to silence it."
        } else {
            "To hear Hebrew replies, add a Hebrew voice under Windows Settings → Time & language → Speech → Add voices."
        })));
    }
    if on {
        if !cloud && !s.speech_voices.is_empty() {
            let default_label = if piper_ready {
                Some("Automatic (Piper · Lessac)")
            } else if s.hebrew_voice {
                Some("Automatic")
            } else {
                None
            };
            block = block.child(speech_voice_picker(s, k, default_label, None, overlays));
        }
        // ElevenLabs keeps the pace its voice was designed with.
        block = block.child(speech_pace(s, k, !cloud));
    }
    block
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn elevenlabs_replies(s: &CompanionState, k: &Kit, choice: El) -> El {
    let lang = s.lang();
    let on = s.cfg_snapshot.voice.feedback_mode != buadive_core::VoiceFeedbackMode::Silent;
    col().w_full().gap(10.)
        .child(field_label(tr(lang, "Spoken replies · ElevenLabs Flash v2.5 (0.5 credit per character). Requires internet.")))
        .child(choice)
        .child(TextInput::new(&s.elevenlabs_key_edit)
            .secure().width(None).placeholder(tr(lang, "ElevenLabs API key"))
            .on_edit(|s: &mut CompanionState| &mut s.elevenlabs_key_edit)
            .on_blur(|s: &mut CompanionState, _| s.commit_config(true))
            .label(tr(lang, "API key")).build(k))
        .child(TextInput::new(&s.elevenlabs_voice_edit)
            .width(None).placeholder(tr(lang, "Voice Design voice ID"))
            .on_edit(|s: &mut CompanionState| &mut s.elevenlabs_voice_edit)
            .on_blur(|s: &mut CompanionState, _| s.commit_config(true))
            .label(tr(lang, "Voice ID")).build(k))
        .child(field_label(tr(lang, "On the free plan, create a voice with ElevenLabs Voice Design and copy its ID from My Voices. Saved Voice Library voices require a paid plan for API use. Reply text is sent to ElevenLabs.")))
        .child(toggle_row(tr(lang, "Read replies aloud"), tr(lang, "Speak each completed reply."), on,
            "sw-read-replies", move |s| {
                if !on && (s.elevenlabs_key_edit.text.trim().is_empty() || s.elevenlabs_voice_edit.text.trim().is_empty()) {
                    s.toast = Some(tr(lang, "Add an ElevenLabs API key and voice ID first").into());
                } else {
                    s.read_replies(!on);
                }
            }, k))
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn english_replies(s: &CompanionState, k: &Kit, stack: bool) -> El {
    let lang = s.lang();
    let on = s.cfg_snapshot.voice.feedback_mode != buadive_core::VoiceFeedbackMode::Silent;
    if matches!(s.speech_pack, SpeechPack::Ready) {
        return toggle_row(
            tr(lang, "Read replies aloud"),
            tr(lang, "Piper · Lessac, English. The mic listens for “shush” or “quiet” during playback when speech recognition is ready."),
            on, "sw-read-replies", move |s| s.read_replies(!on), k,
        );
    }
    let mut line = if stack { col().w_full() } else { row().w_full().items_center().justify_between() };
    line = line.gap(14.).py(6.).child(col().min_w(0.).shrink().grow(1.).gap(4.)
        .child(text(tr(lang, "Read replies aloud")).font(ui_style(lang, 14., 510.)).color(text_primary()))
        .child(text(tr(lang, "Piper · Lessac, English · 86 MB. Runs locally. The mic listens for “shush” or “quiet” during playback."))
            .w_full().wrap().font(ui_style(lang, 12.5, 420.).lh(18.)).color(text_dim())));
    match &s.speech_pack {
        SpeechPack::Installing(percent) => line.child(field_label(&i18n::installing_percent(lang, *percent))),
        status => {
            let failed = matches!(status, SpeechPack::Failed(_));
            let action = Button::new(tr(lang, if failed { "Retry" } else { "Install and enable" }))
                .variant(ButtonVariant::Contrast).control_size(ControlSize::Small)
                .on_press(|s: &mut CompanionState| s.install_speech_pack()).build(k).key("install-piper");
            let mut block = col().w_full().child(line.child(action));
            if let SpeechPack::Failed(message) = status {
                block = block.child(field_label(&i18n::could_not_install_voice(lang, message)));
            }
            block
        }
    }
}
