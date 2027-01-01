use super::*;
use buadive_core::CustomSpeechModel;
use crate::install::custom::{HfModelFile, HfModelListing};
use crate::install::storage::Downloaded;

impl CompanionState {
    pub(super) fn active_custom_model(&self) -> Option<&CustomSpeechModel> {
        let id = self.active_custom_speech.as_deref()?;
        self.cfg_snapshot.voice.custom_speech_model(id)
    }

    pub(super) fn check_custom_speech_link(&mut self) {
        if self.custom_speech_checking
            || self.custom_speech_installing.is_some()
            || self.installing.is_some()
        {
            return;
        }
        let input = self.custom_speech_edit.text.trim().to_string();
        if input.is_empty() {
            self.custom_speech_error = Some(tr(self.lang(), "Paste a Hugging Face model link.").to_string());
            return;
        }
        if let Err(error) = crate::install::custom::parse_hf_link(&input) {
            self.custom_speech_error = Some(format!("{error:#}"));
            return;
        }
        let (Some(deps), Some(handle)) = (self.deps.clone(), self.app_handle.clone()) else {
            self.custom_speech_error = Some(tr(self.lang(), "Link checks need the running app.").to_string());
            return;
        };
        self.custom_speech_checking = true;
        self.custom_speech_error = None;
        self.custom_speech_listing = None;
        self.custom_speech_selected = None;
        deps.runtime.spawn(async move {
            let result = crate::install::custom::list_hf_models(&input).await;
            handle.update(move |s, _| s.finish_custom_speech_check(result));
        });
    }

    fn finish_custom_speech_check(&mut self, result: anyhow::Result<HfModelListing>) {
        self.custom_speech_checking = false;
        match result {
            Ok(listing) => {
                self.custom_speech_selected = listing
                    .files
                    .iter()
                    .find(|file| file.recommended)
                    .or_else(|| listing.files.first())
                    .map(|file| file.path.clone());
                self.custom_speech_listing = Some(listing);
                self.custom_speech_error = None;
            }
            Err(error) => {
                self.custom_speech_listing = None;
                self.custom_speech_selected = None;
                self.custom_speech_error = Some(format!("{error:#}"));
            }
        }
    }

    pub(super) fn select_custom_speech_file(&mut self, path: String) {
        self.custom_speech_selected = Some(path);
        self.custom_speech_error = None;
    }

    pub(super) fn download_custom_speech_model(&mut self) {
        if self.custom_speech_installing.is_some()
            || self.custom_speech_checking
            || self.installing.is_some()
        {
            return;
        }
        let Some(listing) = self.custom_speech_listing.clone() else {
            self.custom_speech_error = Some(tr(self.lang(), "Check the Hugging Face link first.").to_string());
            return;
        };
        let Some(file) = listing
            .files
            .iter()
            .find(|file| Some(file.path.as_str()) == self.custom_speech_selected.as_deref())
            .cloned()
        else {
            self.custom_speech_error = Some(tr(self.lang(), "Choose a model file first.").to_string());
            return;
        };
        let (Some(deps), Some(handle)) = (self.deps.clone(), self.app_handle.clone()) else {
            return;
        };
        let mut voice = self.cfg_snapshot.voice.clone();
        self.custom_speech_installing = Some(0);
        self.custom_speech_error = None;
        deps.runtime.spawn(async move {
            let result = crate::install::custom::install_custom_model(
                &mut voice,
                &listing,
                &file,
                |percent| {
                    handle.update(move |s, _| {
                        s.custom_speech_installing = Some(percent);
                    });
                },
            )
            .await;
            handle.update(move |s, _| s.finish_custom_speech_install(voice, result));
        });
    }

    fn finish_custom_speech_install(
        &mut self,
        voice: buadive_core::VoiceConfig,
        result: anyhow::Result<CustomSpeechModel>,
    ) {
        self.custom_speech_installing = None;
        match result {
            Ok(mut model) => {
                // The download worked on a copy taken when it started. Take only what it changed,
                // so settings picked while it ran are kept.
                let current = &mut self.cfg_snapshot.voice;
                if let Some(existing) = current.custom_speech_model(&model.id) {
                    model.language = existing.language.clone();
                }
                current.transcribe_dll_path = voice.transcribe_dll_path;
                current.vad_model_path = voice.vad_model_path;
                current.upsert_custom_speech_model(model.clone());
                current.stt_model_path = model.path.clone();
                current.enabled = true;
                self.active_custom_speech = Some(model.id.clone());
                self.speech_installed = true;
                self.setup_error = None;
                self.custom_speech_listing = None;
                self.custom_speech_selected = None;
                self.custom_speech_edit = TextEdit::new("");
                self.custom_speech_error = None;
                self.commit_config(true);
                if let Some(deps) = &self.deps {
                    deps.voice.reload(self.cfg_snapshot.voice.clone());
                    self.voice_ui.last_error = None;
                    self.voice_ui.backend_label =
                        i18n::loading_speech_model(self.lang(), &model.display_name);
                }
                self.toast = Some(i18n::speech_model_status(self.lang(), &model.display_name, true));
                self.refresh_downloads();
            }
            Err(error) => {
                self.custom_speech_error = Some(format!("{error:#}"));
                self.refresh_downloads();
            }
        }
    }

    pub(super) fn choose_custom_speech_model(&mut self, id: &str) {
        if self.installing.is_some() || self.custom_speech_installing.is_some() {
            return;
        }
        let Some(model) = self.cfg_snapshot.voice.custom_speech_model(id).cloned() else {
            return;
        };
        if !model.is_installed() {
            self.custom_speech_error = Some(
                tr(self.lang(), "The model file is missing. Remove it and add the link again.")
                    .to_string(),
            );
            return;
        }
        self.active_custom_speech = Some(model.id.clone());
        self.cfg_snapshot.voice.stt_model_path = model.path.clone();
        self.cfg_snapshot.voice.enabled = true;
        self.speech_installed = true;
        self.setup_error = None;
        self.custom_speech_error = None;
        self.commit_config(true);
        if let Some(deps) = &self.deps {
            deps.voice.reload(self.cfg_snapshot.voice.clone());
            self.voice_ui.last_error = None;
            self.voice_ui.backend_label = i18n::loading_speech_model(self.lang(), &model.display_name);
        }
        self.toast = Some(i18n::speech_model_status(self.lang(), &model.display_name, false));
    }

    pub(super) fn set_custom_speech_language(&mut self, id: &str, code: &str) {
        let code = code.trim();
        let Some(entry) = self.cfg_snapshot.voice.custom_speech_model_mut(id) else {
            return;
        };
        entry.language = (!code.is_empty()).then(|| code.to_string());
        self.commit_config(true);
        if self.active_custom_speech.as_deref() == Some(id) {
            if let Some(deps) = &self.deps {
                deps.voice.reload(self.cfg_snapshot.voice.clone());
                self.voice_ui.last_error = None;
            }
        }
    }

    /// Removes a custom model from config and switches away from it when it was active.
    /// Returns whether the entry existed.
    pub(super) fn detach_custom_speech_model(&mut self, id: &str) -> bool {
        let was_active = self.active_custom_speech.as_deref() == Some(id);
        if self.cfg_snapshot.voice.remove_custom_speech_model(id).is_none() {
            return false;
        }
        if was_active {
            self.active_custom_speech = None;
            let fallback = SpeechModel::Cohere2Nano
                .installed_path()
                .or_else(|| SpeechModel::ALL.iter().find_map(|model| model.installed_path()))
                .unwrap_or_default();
            self.cfg_snapshot.voice.stt_model_path = fallback.clone();
            self.speech_model = SpeechModel::from_path(&fallback);
            self.speech_installed = SpeechModel::from_path(&fallback).installed_path().is_some();
        }
        self.commit_config(true);
        if was_active {
            if let Some(deps) = &self.deps {
                deps.voice.reload(self.cfg_snapshot.voice.clone());
                self.voice_ui.last_error = None;
            }
        }
        true
    }

    pub(super) fn remove_custom_speech_model(&mut self, id: &str) {
        if !self.detach_custom_speech_model(id) {
            return;
        }
        let item = Downloaded::CustomSpeech(id.to_string());
        if let (Some(deps), Some(handle)) = (self.deps.clone(), self.app_handle.clone()) {
            let runtime = deps.runtime.clone();
            runtime.spawn(async move {
                let result = super::delete_when_released(item).await;
                handle.update(move |s, _| s.finish_custom_speech_delete(result));
            });
        }
        self.refresh_downloads();
    }

    fn finish_custom_speech_delete(&mut self, result: anyhow::Result<()>) {
        if let Err(error) = result {
            let lang = self.lang();
            self.custom_speech_error = Some(i18n::could_not_delete(lang, &format!("{error:#}")));
        }
        self.refresh_downloads();
    }

    pub(super) fn custom_speech_file_selected(&self, file: &HfModelFile) -> bool {
        self.custom_speech_selected.as_deref() == Some(file.path.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_finished_download_keeps_settings_changed_while_it_ran() {
        let mut state = CompanionState::preview_demo();
        // The download works on a copy of the voice settings taken when it started.
        let mut voice = state.cfg_snapshot.voice.clone();
        let model = CustomSpeechModel {
            id: "tiny".into(),
            display_name: "Tiny".into(),
            repo: "owner/tiny".into(),
            revision: "abc".into(),
            file: "tiny.gguf".into(),
            path: "custom-models/tiny/tiny.gguf".into(),
            size: 4,
            sha256: None,
            arch: String::new(),
            variant: String::new(),
            languages: Vec::new(),
            language: None,
            supports_language_detect: true,
            supports_streaming: false,
            max_audio_ms: 0,
            added_at: 1,
        };
        voice.upsert_custom_speech_model(model.clone());
        voice.stt_model_path = model.path.clone();
        state.cfg_snapshot.voice.speech_volume = 50;

        state.finish_custom_speech_install(voice, Ok(model.clone()));

        assert_eq!(state.cfg_snapshot.voice.speech_volume, 50);
        assert_eq!(state.cfg_snapshot.voice.stt_model_path, model.path);
        assert_eq!(state.cfg_snapshot.voice.custom_speech_models, vec![model]);
        assert_eq!(state.active_custom_speech.as_deref(), Some("tiny"));
    }
}
