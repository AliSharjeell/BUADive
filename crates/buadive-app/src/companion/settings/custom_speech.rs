use super::super::*;

pub(super) fn custom_speech_card(
    s: &CompanionState,
    k: &Kit,
    stack: bool,
    overlays: &mut Vec<El>,
) -> El {
    let lang = s.lang();
    let busy = s.custom_speech_checking || s.custom_speech_installing.is_some() || s.installing.is_some();
    let link = col()
        .grow(1.)
        .shrink()
        .min_w(0.)
        .gap(4.)
        .child(field_label(tr(lang, "Hugging Face link")))
        .child(
            TextInput::new(&s.custom_speech_edit)
                .width(None)
                .placeholder("https://huggingface.co/owner/model")
                .on_edit(|s: &mut CompanionState| &mut s.custom_speech_edit)
                .on_submit(|s: &mut CompanionState, _| s.check_custom_speech_link())
                .label(tr(lang, "Hugging Face link"))
                .build(k)
                .key("custom-speech-link"),
        );
    let check = Button::new(tr(
        lang,
        if s.custom_speech_checking { "Checking…" } else { "Check link" },
    ))
    .variant(ButtonVariant::Neutral)
    .control_size(ControlSize::Regular)
    .disabled(busy)
    .on_press(|s: &mut CompanionState| s.check_custom_speech_link())
    .build(k)
    .key("btn-check-custom-speech");
    let input_row = if stack {
        col().w_full().gap(8.).child(link).child(check)
    } else {
        row().w_full().gap(10.).items_end().child(el().grow(1.).shrink().min_w(0.).child(link)).child(check)
    };

    let mut body = col()
        .w_full()
        .gap(12.)
        .child(field_label(tr(
            lang,
            "Add a GGUF or TinyASR TZF speech model from Hugging Face. It runs locally like the built-in models.",
        )))
        .child(input_row);

    if let Some(error) = &s.custom_speech_error {
        body = body.child(
            text(error.clone())
                .w_full()
                .wrap()
                .font(ui_style(lang, 12., 440.).lh(16.))
                .color(warning_color()),
        );
    }

    if let Some(percent) = s.custom_speech_installing {
        let label = if percent >= 100 {
            tr(lang, "Validating model…").to_string()
        } else {
            i18n::custom_downloading(lang, percent)
        };
        body = body.child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(12.)
                .child(text(label).font(ui_style(lang, 12.5, 500.)).color(text_primary()))
                .child(
                    row()
                        .w(160.)
                        .h(5.)
                        .radius(2.5)
                        .fill(bg_hover())
                        .child(el().w(1.6 * percent as f32).h(5.).radius(2.5).fill(text_primary())),
                ),
        );
    }

    if let Some(listing) = &s.custom_speech_listing {
        if s.custom_speech_installing.is_none() {
            let revision: String = listing.revision.chars().take(7).collect();
            body = body.child(field_label(&format!("{} · {revision}", listing.name)));
            let mut files = col().w_full().gap(6.);
            for (index, file) in listing.files.iter().enumerate() {
                let selected = s.custom_speech_file_selected(file);
                let path = file.path.clone();
                let mut line = row()
                    .key(format!("custom-speech-file-{index}"))
                    .role("button")
                    .label(file.path.clone())
                    .w_full()
                    .items_center()
                    .gap(10.)
                    .px(10.)
                    .py(8.)
                    .radius(8.)
                    .fill(if selected { bg_hover() } else { Color::TRANSPARENT })
                    .border(1., if selected { accent() } else { border_subtle() })
                    .on_press(move |s: &mut CompanionState| s.select_custom_speech_file(path.clone()))
                    .child(el().size(10., 10.).radius(5.).fill(if selected { accent() } else { border_subtle() }))
                    .child(
                        col()
                            .grow(1.)
                            .shrink()
                            .min_w(0.)
                            .gap(2.)
                            .child(
                                text(file.path.clone())
                                    .font(ui_style(lang, 12.5, 500.))
                                    .color(text_primary())
                                    .truncate(),
                            )
                            .child(field_label(&format!(
                                "{} · {}",
                                file.label,
                                size_label(file.size)
                            ))),
                    );
                if file.recommended {
                    line = line.child(pill_badge(tr(lang, "Recommended"), success_color()));
                }
                files = files.child(line);
            }
            body = body.child(files).child(
                Button::new(tr(lang, "Download and use"))
                    .variant(ButtonVariant::Contrast)
                    .control_size(ControlSize::Regular)
                    .disabled(busy || s.custom_speech_selected.is_none())
                    .on_press(|s: &mut CompanionState| s.download_custom_speech_model())
                    .build(k)
                    .key("btn-download-custom-speech"),
            );
        }
    }

    let mut installed = col().w_full().gap(8.);
    if s.cfg_snapshot.voice.custom_speech_models.is_empty() {
        installed = installed.child(field_label(tr(lang, "No custom speech models yet.")));
    }
    for model in &s.cfg_snapshot.voice.custom_speech_models {
        let active = s.active_custom_speech.as_deref() == Some(model.id.as_str());
        let file_ready = model.is_installed();
        let meta = if file_ready {
            let arch = if model.arch.is_empty() { "Model".to_string() } else { model.arch.clone() };
            let variant = if model.variant.is_empty() {
                String::new()
            } else {
                format!(" · {}", model.variant)
            };
            format!("{arch}{variant} · {}", size_label(model.size))
        } else {
            tr(lang, "File missing").to_string()
        };
        let mut line = row()
            .key(format!("custom-model-{}", model.id))
            .w_full()
            .items_center()
            .gap(10.)
            .child(
                col()
                    .grow(1.)
                    .shrink()
                    .min_w(0.)
                    .gap(2.)
                    .child(
                        row()
                            .gap(6.)
                            .items_center()
                            .child(
                                text(model.display_name.clone())
                                    .font(ui_style(lang, 13., 500.))
                                    .color(text_primary())
                                    .shrink()
                                    .truncate(),
                            )
                            .children(active.then(|| pill_badge(tr(lang, "Active"), success_color()))),
                    )
                    .child(field_label(&meta)),
            );
        if !active && file_ready {
            let id = model.id.clone();
            line = line.child(
                Button::new(tr(lang, "Use"))
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Small)
                    .disabled(busy)
                    .on_press(move |s: &mut CompanionState| s.choose_custom_speech_model(&id))
                    .build(k)
                    .key(format!("use-custom-{}", model.id)),
            );
        }
        let id = model.id.clone();
        line = line.child(
            Button::new(tr(lang, "Remove"))
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .disabled(busy)
                .on_press(move |s: &mut CompanionState| s.remove_custom_speech_model(&id))
                .build(k)
                .key(format!("remove-custom-{}", model.id)),
        );
        installed = installed.child(line);
    }
    body = body
        .child(field_label(tr(lang, "Installed custom models")))
        .child(installed);

    if let Some(model) = s.active_custom_model() {
        let mut options = Vec::new();
        if model.supports_language_detect {
            options.push(SelectOption::new("", tr(lang, "Auto-detect")));
        }
        for code in &model.languages {
            options.push(SelectOption::new(code.clone(), language_option_label(lang, code)));
        }
        if options.is_empty() {
            options.push(SelectOption::new("", tr(lang, "Model default")));
        }
        let current = model.language.clone().unwrap_or_else(|| {
            if model.supports_language_detect {
                String::new()
            } else {
                model.resolved_language().unwrap_or("").to_string()
            }
        });
        let id = model.id.clone();
        let picker = Select::options("custom-language-picker", options)
            .label(tr(lang, "Speech language"))
            .placeholder(tr(lang, "Choose a language"))
            .current(Some(current.as_str()))
            .appearance(SelectAppearance::Field)
            .fill()
            .match_trigger_width()
            .control_size(ControlSize::Regular)
            .open_state(&s.custom_language_picker, |s: &mut CompanionState| {
                &mut s.custom_language_picker
            })
            .on_choose(move |s: &mut CompanionState, code, _| {
                s.set_custom_speech_language(&id, code);
            })
            .build(k, overlays);
        body = body.child(picker);
        if model.needs_language_choice() {
            body = body.child(field_label(tr(
                lang,
                "Pick the language you will speak. This model cannot detect it by itself.",
            )));
        }
    }

    section_card(tr(lang, "Custom speech models"), body)
}

fn language_option_label(lang: UiLanguage, code: &str) -> String {
    let key = code.to_ascii_lowercase();
    let name = match key.as_str() {
        "en" => Some("English"),
        "fa" => Some("Persian"),
        "ar" => Some("Arabic"),
        "fr" => Some("French"),
        "de" => Some("German"),
        "es" => Some("Spanish"),
        "it" => Some("Italian"),
        "pt" => Some("Portuguese"),
        "ru" => Some("Russian"),
        "tr" => Some("Turkish"),
        "zh" => Some("Chinese"),
        "ja" => Some("Japanese"),
        "ko" => Some("Korean"),
        "hi" => Some("Hindi"),
        "bn" => Some("Bengali"),
        "ur" => Some("Urdu"),
        "sd" => Some("Sindhi"),
        "id" => Some("Indonesian"),
        "vi" => Some("Vietnamese"),
        "uk" => Some("Ukrainian"),
        "pl" => Some("Polish"),
        "nl" => Some("Dutch"),
        "sv" => Some("Swedish"),
        "he" => Some("Hebrew"),
        "th" => Some("Thai"),
        "el" => Some("Greek"),
        "cs" => Some("Czech"),
        "ro" => Some("Romanian"),
        "hu" => Some("Hungarian"),
        "fi" => Some("Finnish"),
        "da" => Some("Danish"),
        "no" => Some("Norwegian"),
        "ms" => Some("Malay"),
        "ta" => Some("Tamil"),
        "te" => Some("Telugu"),
        "ml" => Some("Malayalam"),
        "mr" => Some("Marathi"),
        "gu" => Some("Gujarati"),
        "pa" => Some("Punjabi"),
        "ne" => Some("Nepali"),
        "si" => Some("Sinhala"),
        "kk" => Some("Kazakh"),
        "uz" => Some("Uzbek"),
        "az" => Some("Azerbaijani"),
        "ka" => Some("Georgian"),
        "hy" => Some("Armenian"),
        "sw" => Some("Swahili"),
        "tl" => Some("Filipino"),
        "my" => Some("Burmese"),
        "km" => Some("Khmer"),
        "lo" => Some("Lao"),
        "mn" => Some("Mongolian"),
        _ => None,
    };
    match name {
        Some(name) => format!("{} ({key})", tr(lang, name)),
        None => code.to_string(),
    }
}

fn size_label(bytes: u64) -> String {
    if bytes >= 1 << 30 {
        format!("{:.1} GB", bytes as f64 / (1u64 << 30) as f64)
    } else {
        format!("{} MB", bytes >> 20)
    }
}
