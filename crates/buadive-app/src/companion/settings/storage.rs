//! Downloaded models, each with a button that deletes it after a second press.

use super::super::*;
use crate::install::storage::Downloaded;

/// A card listing the downloads `shown` picks, or nothing when none of them is on disk.
pub(super) fn downloads_card(
    s: &CompanionState,
    k: &Kit,
    shown: impl Fn(&Downloaded) -> bool,
    stack: bool,
) -> Option<El> {
    let lang = s.lang();
    let items: Vec<(Downloaded, u64)> =
        s.downloads.iter().filter(|(item, _)| shown(item)).cloned().collect();
    if items.is_empty() {
        return None;
    }
    // A download in progress must not have its files pulled out from under it.
    let busy = s.installing.is_some()
        || s.custom_speech_installing.is_some()
        || s.reflex_installing.is_some()
        || s.onejev_installing.is_some()
        || s.ultra_fast_installing.is_some();
    let mut list = col().w_full().gap(10.);
    for (item, bytes) in items {
        let (key, name) = describe(s, &item);
        let size = size_label(bytes);
        let line = if stack { col().w_full().gap(6.) } else { row().w_full().items_center().justify_between().gap(12.) };
        list = list.child(if s.confirm_delete.as_ref() == Some(&item) {
            let confirm_item = item.clone();
            line.child(field_label(&i18n::confirm_delete(lang, &name, &size)).grow(1.).shrink().min_w(0.))
                .child(row().gap(6.)
                    .child(Button::new(tr(lang, "Keep"))
                        .variant(ButtonVariant::Neutral).control_size(ControlSize::Small)
                        .on_press(|s: &mut CompanionState| s.confirm_delete = None)
                        .build(k).key(format!("keep-{key}")))
                    .child(Button::new(tr(lang, "Delete"))
                        .variant(ButtonVariant::Contrast).control_size(ControlSize::Small)
                        .on_press(move |s: &mut CompanionState| s.delete_download(confirm_item.clone()))
                        .build(k).key(format!("confirm-delete-{key}"))))
        } else {
            let confirm_item = item.clone();
            line.child(col().grow(1.).shrink().min_w(0.).gap(2.)
                    .child(text(name.clone()).font(style_for_text(&name, 13., 500.).lh(18.)).color(text_primary()).wrap())
                    .child(field_label(&size)))
                .child(Button::new(tr(lang, "Delete"))
                    .variant(ButtonVariant::GhostMuted).control_size(ControlSize::Small)
                    .disabled(busy)
                    .on_press(move |s: &mut CompanionState| s.confirm_delete = Some(confirm_item.clone()))
                    .build(k).key(format!("delete-{key}")))
        });
    }
    Some(section_card(
        tr(lang, "Downloaded models"),
        col().w_full().gap(12.)
            .child(field_label(tr(lang, "Delete what you don't use to free disk space. You can download it again.")))
            .child(list),
    ))
}

/// A stable element key and the name shown for a download.
fn describe(s: &CompanionState, item: &Downloaded) -> (String, String) {
    let lang = s.lang();
    match item {
        Downloaded::Speech(model) => (model.file_name().to_string(), i18n::speech_display_name(lang, *model).to_string()),
        Downloaded::CustomSpeech(id) => {
            let name = s
                .cfg_snapshot
                .voice
                .custom_speech_model(id)
                .map(|model| model.display_name.clone())
                .unwrap_or_else(|| id.clone());
            (format!("custom-{id}"), name)
        }
        Downloaded::ReplyVoice => ("reply-voice".into(), tr(lang, "Reply voice (Piper · Lessac, English)").into()),
        Downloaded::DiveVision => ("dive-vision".into(), "Dive-Vision 0.8B".into()),
        Downloaded::OneJev => ("onejev".into(), "OneJev-0.8B".into()),
        Downloaded::Reflex => ("reflex".into(), "Dive Reflex 0.6B".into()),
    }
}

fn size_label(bytes: u64) -> String {
    if bytes >= 1 << 30 {
        format!("{:.1} GB", bytes as f64 / (1u64 << 30) as f64)
    } else {
        format!("{} MB", bytes >> 20)
    }
}
