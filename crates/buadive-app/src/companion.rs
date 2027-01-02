mod accounts;
mod custom_speech;
mod layout;
mod providers;
mod settings;
#[cfg(target_os = "macos")]
pub(crate) use settings::permissions::reset_after_update;
mod shell;
mod timeline;
mod welcome;
use crate::i18n::{self, tr};
use buadive_agent::{
    run_sandbox_deterministic_tests, run_test_case, AgentHarness, LiveStatus, TestCaseResult,
    TestMode,
};
use buadive_core::trace::CompletedRun;
use buadive_core::{
    AppConfig, NotchMode, ProviderKind, ReasoningEffort, RunTrace, SpeechModel, SpeechOutput,
    SteerEvent, SteeringHub, SttBackend, TraceEventKind, UiLanguage, Uuid,
};
use buadive_providers::{
    discovery::fallback_models, probe_all_providers, test_byok_connection, ModelInfo, ProviderStatus,
};
use buadive_voice::{
    list_input_devices, IncrementalWordSteerer, SteerDecision, VoiceEngine, VoiceUiState,
};
#[cfg(target_os = "linux")]
mod jev;
use parking_lot::RwLock;
use rune::{
    col, el, icon, row, text, App, AppHandle, AppSpec, CloseResponse, Color, ColorScheme, Cx, El, Icon, Key,
    KeyEvent, ScrollSpec, TextEdit, TextStyle, Titlebar, Tx,
};
use rune_kit::{
    Button, ButtonSkin, ButtonVariant, ControlSize, IconButton, Kit, SegmentedControl, Switch,
    Select, SelectAppearance, SelectOption, SelectState, TextInput,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

// Crisp 16x16 minimal Lucide-style vector icons
static ICON_NEW: Icon = Icon {
    name: "dive-add",
    view: 16.,
    body: r#"<path d="M8 3v10M3 8h10" stroke="currentColor" stroke-width="1.45" stroke-linecap="round"/>"#,
};
static ICON_TIMELINE: Icon = Icon {
    name: "dive-history",
    view: 16.,
    body: r#"<path d="M2 6a6 6 0 1 1 .55 5M2 2.5V6h3.5M8 4.8V8l2.25 1.5" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
static ICON_MODELS: Icon = Icon {
    name: "dive-settings",
    view: 16.,
    body: r#"<path d="M2 5h2m4 0h6M2 11h6m4 0h2" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/><g stroke="currentColor" stroke-width="1.3" fill="none"><circle cx="6" cy="5" r="2"/><circle cx="10" cy="11" r="2"/></g>"#,
};
static ICON_NEXT: Icon = Icon {
    name: "dive-next",
    view: 16.,
    body: r#"<path d="m6.5 4 4 4-4 4" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
static ICON_CHEVRON_DOWN: Icon = Icon {
    name: "dive-chevron-down",
    view: 16.,
    body: r#"<path d="m4 6 4 4 4-4" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
static ICON_THOUGHT: Icon = Icon {
    name: "dive-thought",
    view: 16.,
    body: r#"<path d="M8 3.4a2 2 0 0 0-2 1.9 2 2 0 0 0-1.5 3.1 2 2 0 0 0 1.3 3.2 2 2 0 0 0 2.2 1.4V3.4Z" stroke="currentColor" stroke-width="1.15" stroke-linejoin="round" fill="none"/><path d="M8 3.4a2 2 0 0 1 2 1.9 2 2 0 0 1 1.5 3.1 2 2 0 0 1-1.3 3.2 2 2 0 0 1-2.2 1.4V3.4Z" stroke="currentColor" stroke-width="1.15" stroke-linejoin="round" fill="none"/><path d="M5.6 6.2h1.3M9.1 6.2h1.3M5.2 9.1h1.6M9.2 9.1h1.6M8 13v.9" stroke="currentColor" stroke-width="1.0" stroke-linecap="round"/>"#,
};
static ICON_CHECK_CIRCLE: Icon = Icon {
    name: "dive-check-circle",
    view: 16.,
    body: r#"<circle cx="8" cy="8" r="6.2" stroke="currentColor" stroke-width="1.4" fill="none"/><path d="m5.2 8.2 1.9 1.9 3.7-4" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
static ICON_TOOL: Icon = Icon {
    name: "dive-tool",
    view: 16.,
    body: r#"<path d="M10.4 2.6a3 3 0 0 0-3.3 4L2.7 11a1.25 1.25 0 1 0 1.8 1.8l4.4-4.4a3 3 0 0 0 4-3.3L11 7.1 9.4 7 9.3 5.4l1.1-2.8Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" stroke-linecap="round" fill="none"/>"#, 
};
static ICON_TERMINAL: Icon = Icon {
    name: "dive-terminal",
    view: 16.,
    body: r#"<path d="M2 3.5 6.5 8 2 12.5M8.5 12.5H14" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
static ICON_BOLT: Icon = Icon {
    name: "dive-bolt",
    view: 16.,
    body: r#"<path d="M9.3 1.7 3.6 9.1h4.1L6.7 14.3l5.7-7.4H8.3l1.0-5.2Z" stroke="currentColor" stroke-width="1.35" stroke-linejoin="round" stroke-linecap="round" fill="none"/>"#,
};
#[allow(dead_code)]
static ICON_TESTS: Icon = Icon {
    name: "buadive-tests",
    view: 16.0,
    body: r#"<path d="M5.5 3H10.5M6.5 3V6.5L3.4 11.6C2.9 12.4 3.5 13.4 4.4 13.4H11.6C12.5 13.4 13.1 12.4 12.6 11.6L9.5 6.5V3" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
static ICON_MIC: Icon = Icon {
    name: "buadive-mic",
    view: 16.0,
    body: r#"<rect x="6" y="2.2" width="4" height="6.8" rx="2" stroke="currentColor" stroke-width="1.3" fill="none"/><path d="M3.8 7.6A4.2 4.2 0 0 0 12.2 7.6M8 11.8V14M5.8 14H10.2" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" fill="none"/>"#,
};
static ICON_COPY: Icon = Icon {
    name: "buadive-copy",
    view: 16.0,
    body: r#"<rect x="5.5" y="5.5" width="7.5" height="7.5" rx="1.5" stroke="currentColor" stroke-width="1.25" fill="none"/><path d="M3.5 10.5H3A1.2 1.2 0 0 1 1.8 9.3V3A1.2 1.2 0 0 1 3 1.8H9.3A1.2 1.2 0 0 1 10.5 3V3.5" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" fill="none"/>"#,
};
static ICON_RUN: Icon = Icon {
    name: "dive-run",
    view: 16.,
    body: r#"<path d="M8 13.5V2.5M2.75 7.75 8 2.5l5.25 5.25" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
static ICON_STOP: Icon = Icon {
    name: "buadive-stop",
    view: 16.0,
    body: r#"<rect x="4" y="4" width="8" height="8" rx="1.6" fill="currentColor"/>"#,
};
static ICON_WIN_MIN: Icon = Icon {
    name: "buadive-win-min",
    view: 16.0,
    body: r#"<path d="M3.5 8.5H12.5" stroke="currentColor" stroke-width="1.25" stroke-linecap="round"/>"#,
};
static ICON_WIN_MAX: Icon = Icon {
    name: "buadive-win-max",
    view: 16.0,
    body: r#"<rect x="4" y="4" width="8" height="8" rx="1.2" stroke="currentColor" stroke-width="1.2" fill="none"/>"#,
};
static ICON_WIN_CLOSE: Icon = Icon {
    name: "buadive-win-close",
    view: 16.0,
    body: r#"<path d="M4.2 4.2L11.8 11.8M11.8 4.2L4.2 11.8" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/>"#,
};

const FEEDBACK_FORM_URL: &str = "https://forms.gle/5bHhbgA2NSRwJCUM9";
const APP_SHORT_VERSION: &str = "v7.0";

static ICON_FEEDBACK: Icon = Icon {
    name: "buadive-feedback",
    view: 16.0,
    body: r#"<path d="M2.5 3.2h11a1 1 0 0 1 1 1v7.1a1 1 0 0 1-1 1H6.2l-3.2 2.2v-2.2h-.5a1 1 0 0 1-1-1V4.2a1 1 0 0 1 1-1Z" stroke="currentColor" stroke-width="1.25" stroke-linejoin="round" fill="none"/><path d="M5.2 6.8h5.6M5.2 9.4h3.6" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"/>"#,
};
static ICON_EXTERNAL: Icon = Icon {
    name: "buadive-external",
    view: 16.0,
    body: r#"<path d="M9.5 3h3.5v3.5M13 3l-5.5 5.5M6.5 4.2H4a1.2 1.2 0 0 0-1.2 1.2V12A1.2 1.2 0 0 0 4 13.2h6.6a1.2 1.2 0 0 0 1.2-1.2V9.5" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

// Companion palette. The overlay owns its own colours and text metrics.
fn bg_void() -> Color { Color::srgb(0x000000) }
fn bg_sidebar() -> Color { Color::srgb(0x050506) }
fn bg_surface() -> Color { Color::srgb(0x09090B) }
fn bg_elevated() -> Color { Color::srgb(0x111113) }
fn bg_hover() -> Color { Color::srgb(0x1C1C1F) }
fn bg_code() -> Color { Color::srgb(0x040405) }
fn border_subtle() -> Color { Color::srgb(0x1D1D20) }
fn border_strong() -> Color { Color::srgb(0x303034) }
fn text_primary() -> Color { Color::srgb(0xF4F4F5) }
fn text_muted() -> Color { Color::srgb(0xB8B8C0) }
fn text_dim() -> Color { Color::srgb(0x94949D) }
fn accent() -> Color { Color::srgb(0xE4E4E7) }
fn success_color() -> Color { Color::srgb(0x81D7BC) }
fn warning_color() -> Color { Color::srgb(0xF3AB9E) }
fn timing_color() -> Color { Color::srgb(0x6E6E77) }

fn run_color(success: Option<bool>) -> Color {
    match success {
        Some(true) => success_color(),
        Some(false) => warning_color(),
        None => accent(),
    }
}

fn logo(size: f32) -> El {
    static IMAGE: std::sync::OnceLock<rune::Pixels> = std::sync::OnceLock::new();
    let pixels = IMAGE.get_or_init(|| rune::Pixels::from_rgba(256, 256,
        include_bytes!(concat!(env!("OUT_DIR"), "/logo.rgba")).to_vec()));
    el().size(size,size).pixels(pixels)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveTab {
    Timeline,
    Models,
    Tests,
}

pub struct AppDeps {
    pub harness: AgentHarness,
    pub voice: VoiceEngine,
    pub hub: SteeringHub,
    pub config: Arc<RwLock<AppConfig>>,
    pub runtime: tokio::runtime::Handle,
    pub open_companion_signal: Arc<AtomicBool>,
    pub quit_signal: Arc<AtomicBool>,
    pub instance: Arc<crate::instance::Instance>,
    pub new_session_signal: Arc<AtomicBool>,
    /// Set when a settings change should move the session to a new provider conversation.
    pub reconfigured_signal: Arc<AtomicBool>,
    pub start_in_background: bool,
}

// The capture thread may still be draining audio after a mute request.
fn capture_state(mut state: VoiceUiState, enabled: bool) -> VoiceUiState {
    state.listening &= enabled;
    if !state.listening {
        state.partial_transcript.clear();
        state.rms_level = 0.;
        state.waveform.fill(0.);
    }
    state
}

impl AppDeps {
    fn companion_voice(&self) -> VoiceUiState {
        capture_state(self.voice.ui_state(), self.voice.is_listening())
    }
}

/// One clipboard owner that lives as long as the app.
///
/// X11 clipboard contents are served by the owning process. Creating a fresh
/// `arboard::Clipboard` per copy meant its owner window was destroyed right after
/// arboard's 100 ms handover wait, so Klipper — which reads the clipboard
/// synchronously on plasmashell's main thread — could miss it and stall the whole
/// shell in `QXcbClipboard::waitForClipboardEvent()` (KDE bug 446581). A single
/// long-lived owner answers clipboard-manager requests immediately and keeps the
/// copied text available after the click.
static CLIPBOARD: parking_lot::Mutex<Option<arboard::Clipboard>> = parking_lot::Mutex::new(None);

fn with_clipboard<T>(
    f: impl FnOnce(&mut arboard::Clipboard) -> Result<T, arboard::Error>,
) -> Result<T, arboard::Error> {
    let mut guard = CLIPBOARD.lock();
    if guard.is_none() {
        *guard = Some(arboard::Clipboard::new()?);
    }
    let clipboard = guard.as_mut().expect("clipboard was just initialized");
    f(clipboard)
}

#[cfg(windows)]
pub(crate) fn read_clipboard() -> Result<String, arboard::Error> {
    with_clipboard(arboard::Clipboard::get_text)
}

pub(crate) fn write_clipboard(text: &str) -> Result<(), arboard::Error> {
    with_clipboard(|clipboard| {
    #[cfg(target_os = "linux")]
        {
            use arboard::SetExtLinux;
            // Keep large run data out of Klipper's history (KDE's password-manager hint).
            clipboard.set().exclude_from_history().text(text.to_owned())
        }
    #[cfg(not(target_os = "linux"))]
        clipboard.set_text(text.to_owned())
    })
}

#[cfg(all(windows, target_arch = "x86_64"))]
enum SpeechPack {
    Missing,
    Installing(u8),
    Ready,
    Failed(String),
}

/// How many fallback Gemini keys have a field. The credential store limits how much one entry holds.
const GEMINI_FALLBACKS: usize = 9;

/// Windows keeps at most 1280 characters in one credential.
const GEMINI_KEYS_MAX_CHARS: usize = 1200;

/// Finds Gemini keys in pasted text: one per line, in a list, or as `NAME=key`.
fn gemini_keys_in(text: &str) -> Vec<&str> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || "-_.".contains(c)))
        .filter(|word| word.len() >= 30 && word.contains(|c: char| c.is_ascii_digit()))
        .collect()
}

/// The field for one saved Gemini key. Keys beyond the last field stay together in it.
fn gemini_key_field(api: &buadive_core::config::ByokConfig, index: usize) -> TextEdit {
    let keys = api.gemini_keys();
    let text = if index == GEMINI_FALLBACKS {
        keys.get(index..).unwrap_or_default().join(",")
    } else {
        keys.get(index).copied().unwrap_or_default().to_string()
    };
    TextEdit::new(&text)
}

pub struct CompanionState {
    deps: Option<Arc<AppDeps>>,
    app_handle: Option<AppHandle<CompanionState>>,

    tab: ActiveTab,
    menu_open: bool,
    goal_edit: TextEdit,
    custom_test_edit: TextEdit,
    model_edit: TextEdit,
    hotkey_edit: TextEdit,
    mic_recorder: rune_kit::ShortcutRecorderState,
    openai_key_edit: TextEdit,
    openai_url_edit: TextEdit,
    anthropic_key_edit: TextEdit,
    anthropic_url_edit: TextEdit,
    gemini_key_edit: TextEdit,
    gemini_fallback_edits: [TextEdit; GEMINI_FALLBACKS],
    freebuff_key_edit: TextEdit,
    elevenlabs_key_edit: TextEdit,
    elevenlabs_voice_edit: TextEdit,
    gemini_url_edit: TextEdit,
    custom_stt_endpoint_edit: TextEdit,
    custom_stt_model_edit: TextEdit,
    custom_stt_language_edit: TextEdit,
    custom_stt_key_env_edit: TextEdit,
    custom_stt_test_status: Option<(bool, String)>,
    #[cfg(target_os = "linux")]
    jev_key: jev::KeyForm,

    recording_hotkey: bool,
    hotkey_error: Option<String>,
    byok_test_id: Option<Uuid>,
    byok_test_status: Option<(bool, String)>,
    trace_engine: providers::trace_engine::TraceEngineState,
    network_checking: bool,
    network_summary: Option<String>,
    preview_startup: Option<ProviderKind>,
    active_lens_label: Option<String>,
    /// Speech model picked in Settings. It becomes active once its file is installed.
    speech_model: SpeechModel,
    speech_installed: bool,
    /// Custom speech model currently active (by id), when `stt_model_path` points at one.
    active_custom_speech: Option<String>,
    custom_speech_edit: TextEdit,
    custom_speech_checking: bool,
    custom_speech_listing: Option<crate::install::custom::HfModelListing>,
    custom_speech_selected: Option<String>,
    custom_speech_installing: Option<u8>,
    custom_speech_error: Option<String>,
    custom_language_picker: SelectState,

    text_steerer: IncrementalWordSteerer,
    text_session: u64,
    selected_run_id: Option<String>,
    pending_clear_recent: Vec<CompletedRun>,
    recent_search_edit: TextEdit,
    fresh_session: bool,
    details: bool,
    open_trace: Option<String>,
    chat_thumb_h: rune::Live<f32>,
    chat_thumb_y: rune::Live<[f32; 2]>,
    chat_far: bool,
    settings_page: usize,
    #[cfg(target_os = "macos")]
    permissions: settings::permissions::Permissions,
    provider_picker: SelectState,
    model_picker: SelectState,
    microphone_picker: SelectState,
    legacy_speech_picker: SelectState,
    #[cfg(any(target_os = "linux", target_os = "macos", all(windows, target_arch = "x86_64")))]
    speech_voice_picker: SelectState,
    #[cfg(any(target_os = "linux", target_os = "macos", all(windows, target_arch = "x86_64")))]
    speech_voices: Vec<(String, String)>,
    update_status: String,
    checking: bool,
    connecting: Option<ProviderKind>,
    signout_confirm: Option<ProviderKind>,
    logging_out: bool,
    account_name: TextEdit,
    adding_account: Option<ProviderKind>,
    remove_confirm: bool,
    discovery_version: u64,
    connection_note: Option<String>,
    installing: Option<u8>,
    setup_error: Option<String>,
    /// Downloads on disk with their sizes, for their delete buttons.
    downloads: Vec<(crate::install::storage::Downloaded, u64)>,
    /// The download waiting for a second press before it is deleted.
    confirm_delete: Option<crate::install::storage::Downloaded>,
    #[cfg(all(windows, target_arch = "x86_64"))]
    speech_pack: SpeechPack,
    /// Windows can read Hebrew replies aloud
    #[cfg(all(windows, target_arch = "x86_64"))]
    hebrew_voice: bool,
    onejev_installing: Option<u8>,
    onejev_error: Option<String>,
    reflex_installing: Option<u8>,
    reflex_error: Option<String>,
    ultra_fast_installing: Option<u8>,
    ultra_fast_error: Option<String>,
    vision_update_dismissed: bool,
    preview_vision_update: bool,
    /// Download size a preview pretends an earlier local install still lacks.
    preview_local_update: u64,
    setup_page: Option<usize>,
    intro_seconds: f32,
    toast: Option<String>,

    // Cached snapshots updated from background events / sync tick
    cfg_snapshot: AppConfig,
    live_status: LiveStatus,
    voice_ui: VoiceUiState,
    input_devices: Vec<String>,
    runs: Vec<RunTrace>,
    providers: Vec<ProviderStatus>,
    discovering_providers: bool,
    test_results: Vec<TestCaseResult>,
    test_running: bool,
}

impl CompanionState {
    fn from_deps(deps: Arc<AppDeps>, handle: Option<AppHandle<CompanionState>>) -> Self {
        let cfg = deps.config.read().clone();
        let stride = cfg.voice.steer_word_stride;
        let runs = deps.harness.traces.runs();
        let fresh_session = !runs.is_empty();
        let active_custom = cfg.voice.active_custom_speech_model().cloned();
        let speech_model = SpeechModel::from_path(&cfg.voice.stt_model_path);
        let speech_installed = match &active_custom {
            Some(model) => model.is_installed(),
            None => speech_model.installed_path().is_some(),
        };
        Self {
            tab: ActiveTab::Timeline,
            menu_open: false,
            fresh_session,
            goal_edit: TextEdit::new(""),
            custom_test_edit: TextEdit::new("Open Calculator and compute 57 * 8"),
            model_edit: TextEdit::new(&cfg.model),
            hotkey_edit: TextEdit::new(&cfg.hotkeys.toggle_notch),
            mic_recorder: rune_kit::ShortcutRecorderState::new(cfg.hotkeys.toggle_notch.parse().ok()),
            openai_key_edit: TextEdit::new(&cfg.api().openai_api_key),
            openai_url_edit: TextEdit::new(&cfg.api().openai_base_url),
            anthropic_key_edit: TextEdit::new(&cfg.api().anthropic_api_key),
            anthropic_url_edit: TextEdit::new(&cfg.api().anthropic_base_url),
            gemini_key_edit: gemini_key_field(cfg.api(), 0),
            gemini_fallback_edits: std::array::from_fn(|i| gemini_key_field(cfg.api(), i + 1)),
            freebuff_key_edit: TextEdit::new(&cfg.api().freebuff_api_key),
            elevenlabs_key_edit: TextEdit::new(&cfg.voice.elevenlabs_api_key),
            elevenlabs_voice_edit: TextEdit::new(&cfg.voice.elevenlabs_voice_id),
            gemini_url_edit: TextEdit::new(&cfg.api().gemini_base_url),
            custom_stt_endpoint_edit: TextEdit::new(&cfg.voice.custom_stt_api.endpoint),
            custom_stt_model_edit: TextEdit::new(&cfg.voice.custom_stt_api.model),
            custom_stt_language_edit: TextEdit::new(cfg.voice.custom_stt_api.language.as_deref().unwrap_or("")),
            custom_stt_key_env_edit: TextEdit::new(&cfg.voice.custom_stt_api.api_key_env),
            custom_stt_test_status: None,
            #[cfg(target_os = "linux")]
            jev_key: jev::KeyForm::new(),
            recording_hotkey: false,
            hotkey_error: None,
            byok_test_id: None,
            byok_test_status: None,
            trace_engine: Default::default(),
            network_checking: false,
            network_summary: None,
            preview_startup: None,
            active_lens_label: None,
            speech_model,
            speech_installed,
            active_custom_speech: active_custom.map(|model| model.id),
            custom_speech_edit: TextEdit::new(""),
            custom_speech_checking: false,
            custom_speech_listing: None,
            custom_speech_selected: None,
            custom_speech_installing: None,
            custom_speech_error: None,
            custom_language_picker: SelectState::new(),
            text_session: buadive_voice::next_session(),
            text_steerer: IncrementalWordSteerer::new(stride),
            details: false,
            open_trace: None,
            chat_thumb_h: rune::Live::new(0.0),
            chat_thumb_y: rune::Live::new([0.0, 0.0]),
            chat_far: false,
            settings_page: 0,
            #[cfg(target_os = "macos")]
            permissions: settings::permissions::Permissions::check(),
            provider_picker: SelectState::new(),
            model_picker: SelectState::new(),
            microphone_picker: SelectState::new(),
            legacy_speech_picker: SelectState::new(),
            #[cfg(any(target_os = "linux", target_os = "macos", all(windows, target_arch = "x86_64")))]
            speech_voice_picker: SelectState::new(),
            #[cfg(any(target_os = "linux", target_os = "macos", all(windows, target_arch = "x86_64")))]
            speech_voices: settings::voice::list_speech_voices(),
            update_status: if cfg.automatic_updates {
                "Automatic updates enabled".into()
            } else {
                "Automatic updates disabled".into()
            },
            checking: false,
            connecting: None,
            signout_confirm: None,
            logging_out: false,
            account_name: TextEdit::new(""),
            adding_account: None,
            remove_confirm: false,
            discovery_version: 0,
            connection_note: None,
            installing: None,
            setup_error: None,
            downloads: crate::install::storage::downloaded(&cfg.voice),
            confirm_delete: None,
            #[cfg(all(windows, target_arch = "x86_64"))]
            hebrew_voice: settings::voice::has_hebrew_voice(),
            #[cfg(all(windows, target_arch = "x86_64"))]
            speech_pack: if crate::install::piper::directory().is_ok_and(|p| crate::install::piper::ready(&p)) {
                SpeechPack::Ready
            } else { SpeechPack::Missing },
            onejev_installing: None,
            onejev_error: None,
            reflex_installing: None,
            reflex_error: None,
            ultra_fast_installing: None,
            ultra_fast_error: None,
            vision_update_dismissed: false,
            preview_vision_update: false,
            preview_local_update: 0,
            setup_page: (!welcome_marker().is_file()).then_some(0),
            intro_seconds: 0.,
            selected_run_id: None,
            pending_clear_recent: Vec::new(),
            recent_search_edit: TextEdit::new(""),
            toast: None,
            live_status: deps.harness.status(),
            voice_ui: deps.companion_voice(),
            input_devices: list_input_devices(),
            runs,
            providers: Vec::new(),
            discovering_providers: true,
            test_results: Vec::new(),
            test_running: false,
            cfg_snapshot: cfg,
            deps: Some(deps),
            app_handle: handle,
        }
    }

    /// Demo / preview state used for headless `--snap` visual verification.
    pub fn preview_demo() -> Self {
        let cfg = AppConfig::default();
        let mut demo_run = RunTrace::new(
            "open youtube and go to mrbeast",
            "antigravity",
            "gemini-helium",
            "low",
        );
        demo_run.events.push(
            buadive_core::TraceEvent::new(
                0,
                TraceEventKind::DomSnapshot,
                "Initial UIA DOM (42 nodes)",
                "WIN: \"Calculator\" (ApplicationFrameHost.exe)\ne8 text \"Display is 456\" @(1706,533)\ne19 btn \"Clear\" @(1784,727) [inv]",
            )
            .with_duration(64),
        );
        demo_run.events.push(buadive_core::TraceEvent::new(
            1,
            TraceEventKind::WordSteer,
            "Live 3-Word Steer (6 words)",
            "Full: \"open youtube and go to mrbeast\" | New: \"go to mrbeast\"",
        ));
        demo_run.events.push(
            buadive_core::TraceEvent::new(
                1,
                TraceEventKind::ModelThought,
                "Plan Thought",
                "Open MrBeast channel videos directly via fast-path URL.",
            )
            .with_duration(1820),
        );
        demo_run.events.push(
            buadive_core::TraceEvent::new(1, TraceEventKind::ToolCall, "Tool: open_url", "")
                .with_tool(
                    "open_url",
                    serde_json::json!({ "url": "https://www.youtube.com/@MrBeast/videos" }),
                ),
        );
        demo_run.events.push(
            buadive_core::TraceEvent::new(
                1,
                TraceEventKind::ToolResult,
                "Opening youtube.com/@MrBeast (485ms)",
                "Opened URL https://www.youtube.com/@MrBeast/videos",
            )
            .with_duration(485),
        );
        demo_run.events.push(
            buadive_core::TraceEvent::new(
                2,
                TraceEventKind::DomChangeSteer,
                "Live UIA DOM Change",
                "~ window changed: \"Main: MrBeast - YouTube\" (Dia.exe)\n+ e25 text \"MrBeast, verified\"\n+ e26 text \"@MrBeast\"",
            )
            .with_duration(88),
        );
        demo_run.events.push(
            buadive_core::TraceEvent::new(
                2,
                TraceEventKind::RunCompleted,
                "Done",
                "Opened YouTube and navigated to MrBeast's channel videos.",
            )
            .with_duration(6420),
        );
        demo_run.total_ms = Some(6420);
        demo_run.success = Some(true);
        let rid = demo_run.run_id.clone();

        Self {
            deps: None,
            app_handle: None,
            tab: ActiveTab::Timeline,
            menu_open: false,
            fresh_session: false,
            goal_edit: TextEdit::new(""),
            custom_test_edit: TextEdit::new("Open Calculator and compute 57 * 8"),
            model_edit: TextEdit::new(&cfg.model),
            hotkey_edit: TextEdit::new(&cfg.hotkeys.toggle_notch),
            mic_recorder: rune_kit::ShortcutRecorderState::new(cfg.hotkeys.toggle_notch.parse().ok()),
            openai_key_edit: TextEdit::new(""),
            openai_url_edit: TextEdit::new(""),
            anthropic_key_edit: TextEdit::new(""),
            anthropic_url_edit: TextEdit::new(""),
            gemini_key_edit: TextEdit::new(""),
            gemini_fallback_edits: std::array::from_fn(|_| TextEdit::new("")),
            freebuff_key_edit: TextEdit::new(""),
            elevenlabs_key_edit: TextEdit::new(""),
            elevenlabs_voice_edit: TextEdit::new(""),
            gemini_url_edit: TextEdit::new(""),
            custom_stt_endpoint_edit: TextEdit::new(&cfg.voice.custom_stt_api.endpoint),
            custom_stt_model_edit: TextEdit::new(&cfg.voice.custom_stt_api.model),
            custom_stt_language_edit: TextEdit::new(cfg.voice.custom_stt_api.language.as_deref().unwrap_or("")),
            custom_stt_key_env_edit: TextEdit::new(&cfg.voice.custom_stt_api.api_key_env),
            custom_stt_test_status: None,
            #[cfg(target_os = "linux")]
            jev_key: jev::KeyForm::new(),
            recording_hotkey: false,
            hotkey_error: None,
            byok_test_id: None,
            byok_test_status: None,
            trace_engine: Default::default(),
            network_checking: false,
            network_summary: Some("Online · 24 ms".into()),
            preview_startup: None,
            active_lens_label: None,
            speech_model: SpeechModel::Cohere2Nano,
            speech_installed: true,
            active_custom_speech: None,
            custom_speech_edit: TextEdit::new(""),
            custom_speech_checking: false,
            custom_speech_listing: None,
            custom_speech_selected: None,
            custom_speech_installing: None,
            custom_speech_error: None,
            custom_language_picker: SelectState::new(),
            text_session: buadive_voice::next_session(),
            text_steerer: IncrementalWordSteerer::new(3),
            details: false,
            open_trace: None,
            chat_thumb_h: rune::Live::new(0.0),
            chat_thumb_y: rune::Live::new([0.0, 0.0]),
            chat_far: false,
            settings_page: 0,
            #[cfg(target_os = "macos")]
            permissions: settings::permissions::Permissions::preview(true),
            provider_picker: SelectState::new(),
            model_picker: SelectState::new(),
            microphone_picker: SelectState::new(),
            legacy_speech_picker: SelectState::new(),
            #[cfg(any(target_os = "linux", target_os = "macos", all(windows, target_arch = "x86_64")))]
            speech_voice_picker: SelectState::new(),
            #[cfg(any(target_os = "linux", target_os = "macos", all(windows, target_arch = "x86_64")))]
            speech_voices: Vec::new(),
            update_status: if cfg.automatic_updates {
                "Automatic updates enabled".into()
            } else {
                "Automatic updates disabled".into()
            },
            checking: false,
            connecting: None,
            signout_confirm: None,
            logging_out: false,
            account_name: TextEdit::new(""),
            adding_account: None,
            remove_confirm: false,
            discovery_version: 0,
            connection_note: None,
            installing: None,
            setup_error: None,
            downloads: Vec::new(),
            confirm_delete: None,
            #[cfg(all(windows, target_arch = "x86_64"))]
            hebrew_voice: false,
            #[cfg(all(windows, target_arch = "x86_64"))]
            speech_pack: SpeechPack::Missing,
            onejev_installing: None,
            onejev_error: None,
            reflex_installing: None,
            reflex_error: None,
            ultra_fast_installing: None,
            ultra_fast_error: None,
            vision_update_dismissed: false,
            preview_vision_update: false,
            preview_local_update: 0,
            setup_page: None,
            intro_seconds: 3.,
            selected_run_id: Some(rid.clone()),
            pending_clear_recent: Vec::new(),
            recent_search_edit: TextEdit::new(""),
            toast: None,
            live_status: LiveStatus {
                running: false,
                step: 2,
                goal: "open youtube and go to mrbeast".into(),
                status_text: "Ready · Cohere Transcribe 2 Nano · Alt+Shift+Space".into(),
                last_run_id: None,
                thinking_text: "Open MrBeast channel videos directly via fast-path URL.".into(),
                tool_text: "Opening youtube.com/@MrBeast (485ms)".into(),
                tool_history: vec!["Opening youtube.com/@MrBeast (485ms)".into()],
                output_text: "Opened YouTube and navigated to MrBeast's channel videos.".into(),
                output_updated_at: None,
                ..LiveStatus::default()
            },
            voice_ui: VoiceUiState {
                ready: true,
                listening: false,
                mic_name: "Microphone (Brio 105)".into(),
                backend_label: "Cohere Transcribe 2 Nano (0.6.0)".into(),
                last_heard: "open youtube and go to mrbeast".into(),
                rms_level: 0.012,
                ..Default::default()
            },
            input_devices: vec![
                "Microphone (Brio 105)".into(),
                "Microphone Array (Intel Smart Sound Technology)".into(),
            ],
            runs: vec![demo_run],
            providers: vec![
                ProviderStatus {
                    kind: ProviderKind::Antigravity,
                    id: "antigravity".into(),
                    label: "Antigravity (agy acp)".into(),
                    short_label: "Antigravity".into(),
                    command: "agy".into(),
                    installed: true,
                    outdated: None,
                    signed_in: Some(true),
                    account_email: None,
                    executable_path: Some(r"C:\Users\alish\AppData\Local\agy\bin\agy.EXE".into()),
                    protocol: "acp-stdio (warm)".into(),
                    login_command: "agy login".into(),
                    supports_effort: true,
                    effort_levels: vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()],
                    supports_vision: true,
                    models: vec![
                        ModelInfo {
                            id: "gemini-helium".into(),
                            name: "Gemini Helium".into(),
                            description: "Ultra-fast default".into(),
                            supported_efforts: vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()],
                        },
                        ModelInfo {
                            id: "gemini-4-neon".into(),
                            name: "Gemini Neon".into(),
                            description: "Balanced reasoning".into(),
                            supported_efforts: vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()],
                        },
                        ModelInfo {
                            id: "gemini-4-carbon".into(),
                            name: "Gemini Carbon".into(),
                            description: "Deep reasoning".into(),
                            supported_efforts: vec!["low".into(), "medium".into(), "high".into()],
                        },
                    ],
                    source: "live-acp".into(),
                },
                ProviderStatus {
                    kind: ProviderKind::Codex,
                    id: "codex".into(),
                    label: "OpenAI Codex".into(),
                    short_label: "Codex".into(),
                    command: "codex".into(),
                    installed: true,
                    outdated: None,
                    signed_in: Some(true),
                    account_email: None,
                    executable_path: Some(r"C:\Users\alish\AppData\Roaming\npm\codex.cmd".into()),
                    protocol: "codex exec".into(),
                    login_command: "codex login".into(),
                    supports_effort: true,
                    effort_levels: vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()],
                    supports_vision: true,
                    models: vec![ModelInfo {
                        id: "gpt-6.3-astra".into(),
                        name: "GPT-6.3-Astra".into(),
                        description: "OpenAI Codex flagship".into(),
                        supported_efforts: vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()],
                    }],
                    source: "live-rpc".into(),
                },
                ProviderStatus {
                    kind: ProviderKind::Claude,
                    id: "claude".into(),
                    label: "Claude Code".into(),
                    short_label: "Claude".into(),
                    command: "claude".into(),
                    installed: true,
                    outdated: None,
                    signed_in: Some(true),
                    account_email: None,
                    executable_path: Some(r"C:\Users\alish\AppData\Roaming\npm\claude.cmd".into()),
                    protocol: "stream-json".into(),
                    login_command: "claude auth login".into(),
                    supports_effort: true,
                    effort_levels: vec!["low".into(), "medium".into(), "high".into()],
                    supports_vision: true,
                    models: vec![ModelInfo {
                        id: "sonnet".into(),
                        name: "Claude Sonnet".into(),
                        description: "Fast Claude model".into(),
                        supported_efforts: vec!["low".into(), "medium".into(), "high".into()],
                    }],
                    source: "catalog".into(),
                },
            ],
            discovering_providers: false,
            test_results: vec![
                TestCaseResult {
                    name: "Live Calculator (57 * 8 = 456)".into(),
                    mode: TestMode::Live,
                    passed: true,
                    steps: 2,
                    duration_ms: 11720,
                    details: "Batched Clear + 57*8 + Enter, verified Display is 456 via UIA DOM.".into(),
                    run_id: Some(rid.clone()),
                },
                TestCaseResult {
                    name: "3-Word Mid-Flight Voice Steer (YouTube -> MrBeast)".into(),
                    mode: TestMode::Live,
                    passed: true,
                    steps: 3,
                    duration_ms: 16610,
                    details: "Steered mid-flight after 1.2s; Chromium UIA woke Dia.exe and navigated to @MrBeast/videos.".into(),
                    run_id: Some(rid.clone()),
                },
            ],
            test_running: false,
            cfg_snapshot: cfg,
        }
    }

    // Startup guards can enter and leave without a trace event. Never reuse a
    // previous provider's label while the user switches models.
    fn cli_starting(&self) -> bool {
        let provider = &self.cfg_snapshot.provider;
        if let Some(deps) = &self.deps {
            deps.harness.providers.startup_status_for(provider).is_some()
        } else {
            self.preview_startup.as_ref() == Some(provider)
        }
    }

    fn lang(&self) -> UiLanguage {
        self.cfg_snapshot.ui_language
    }

    fn set_ui_language(&mut self, lang: UiLanguage) {
        if self.cfg_snapshot.ui_language == lang {
            return;
        }
        self.cfg_snapshot.ui_language = lang;
        self.commit_config(true);
        crate::notch::wake();
    }

    fn sync_from_live(&mut self) {
        let Some(ref deps) = self.deps else { return };
        let lang = self.lang();
        self.live_status = deps.harness.status();
        self.voice_ui = deps.companion_voice();
        self.active_lens_label = deps.harness.lens.current().map(|sel| {
            let win = if sel.window_title.is_empty() {
                tr(lang, "selected region").to_string()
            } else {
                truncate(&sel.window_title, 28)
            };
            format!("Dive Lens ({:?}) · {}", sel.mode, win)
        });
        self.sync_runs(deps.harness.traces.runs());
    }

    fn sync_runs(&mut self, runs: Vec<RunTrace>) {
        let previous = self.runs.last();
        let latest = runs.last();
        let new_run = previous.map(|r| &r.run_id) != latest.map(|r| &r.run_id);
        if new_run {
            self.fresh_session = false;
        }
        // A follow-up reuses the run ID. Batched updates can skip the idle state between commands.
        let follow_up = previous.zip(latest).is_some_and(|(old, new)| new.command_count > old.command_count);
        if new_run || follow_up || self.selected_run_id.is_none() {
            self.selected_run_id = latest.map(|r| r.run_id.clone());
        }
        self.runs = runs;
    }

    fn copy_text(&mut self, payload: &str, label: &str) {
        let lang = self.lang();
        match write_clipboard(payload) {
            Ok(_) => self.toast = Some(i18n::copied_to_clipboard(lang, label)),
            Err(e) => self.toast = Some(i18n::clipboard_error(lang, e)),
        }
    }

    fn handle_goal_changed(&mut self) {
        if self.goal_edit.text.trim().is_empty() {
            self.text_steerer.reset();
            self.text_session = buadive_voice::next_session();
            return;
        }
        if !self.cfg_snapshot.live_word_steer { return; }
        if let SteerDecision::EmitPartial { full, delta, word_count, .. } =
            self.text_steerer.on_partial(&self.goal_edit.text, true)
        {
            if let Some(deps) = &self.deps {
                deps.hub.send(SteerEvent::text_partial(full, delta, word_count).in_session(self.text_session));
            }
        }
    }

    fn submit_goal(&mut self) {
        let raw = self.goal_edit.text.trim();
        if raw.is_empty() { return; }
        if let Some(commands) = buadive_core::app_command::parse(raw).filter(|_| !self.text_steerer.has_started()) {
            if let Some(deps) = &self.deps {
                deps.hub.send_app_commands(&commands);
            }
            self.goal_edit = TextEdit::new("");
            return;
        }
        if let Some(fin) = self.text_steerer.finalize_utterance(raw)
            && let Some(deps) = &self.deps
        {
            submit_typed_final(&deps.hub, fin, self.text_session);
        }
        self.tab = ActiveTab::Timeline;
        self.text_session = buadive_voice::next_session();
        self.goal_edit = TextEdit::new("");
    }

    fn finish_setup(&mut self, settings: bool) {
        let path = welcome_marker();
        if let Err(err) = std::fs::create_dir_all(path.parent().unwrap()).and_then(|_| std::fs::write(path, "1")) {
            self.toast = Some(i18n::could_not_remember_setup(self.lang(), err));
        }
        self.setup_page = None;
        self.tab = if settings { ActiveTab::Models } else { ActiveTab::Timeline };
        self.settings_page = 0;
    }

    fn connect_provider(&mut self, kind: ProviderKind, installed: bool, logout: bool) {
        let (Some(deps), Some(handle)) = (self.deps.clone(), self.app_handle.clone()) else { return };
        if self.connecting.is_some() || deps.harness.status().running { return; }
        let lang = self.lang();
        if logout && self.signout_confirm.as_ref() != Some(&kind) {
            self.signout_confirm = Some(kind.clone());
            self.connection_note = Some(if self.cfg_snapshot.account(&kind).is_none() {
                i18n::sign_out_shared_account(lang, kind.short_name())
            } else {
                i18n::sign_out_this_account(lang, kind.short_name())
            });
            return;
        }
        self.signout_confirm = None;
        self.logging_out = logout;
        self.discovery_version += 1;
        self.discovering_providers = false;
        self.connection_note = if kind == ProviderKind::OpenCode && !logout {
            Some(tr(lang, "Choose a provider in the OpenCode terminal. For local models, skip sign-in, configure OpenCode and refresh models here.").into())
        } else if kind == ProviderKind::Pi {
            Some(tr(lang, "Use /login or /logout in Pi, then close the terminal.").into())
        } else { None };
        let id = self.cfg_snapshot.account_id(&kind);
        let engine = deps.harness.providers.for_account(id);
        self.connecting = Some(kind.clone());
        let onboarding = self.setup_page.is_some();
        let last = self.providers.clone();
        deps.runtime.spawn(async move {
            engine.disconnect(&kind).await;
            let result = crate::dependencies::setup(&kind, installed, id, logout).await;
            engine.disconnect(&kind).await;
            let list = probe_all_providers(false, &last).await;
            handle.update(move |s, _| {
                s.connecting = None;
                s.logging_out = false;
                s.set_providers(list);
                if result.is_ok() && installed { s.reconfigure_session(); }
                if onboarding && result.is_ok() && s.setup_page.is_some() {
                    if s.providers.iter().any(|p| p.kind == kind && p.installed) {
                        s.choose_account(kind, id);
                    }
                }
                s.connection_note = match result {
                    Ok(_) if installed && !logout => {
                        s.prewarm_selected_provider();
                        s.trigger_provider_discovery(true);
                        None
                    }
                    other => Some(other.unwrap_or_else(|e| format!("{e:#}"))),
                };
            });
        });
    }

    fn check_updates(&mut self, force: bool) {
        let (Some(deps), Some(handle)) = (self.deps.clone(), self.app_handle.clone()) else { return };
        if self.checking { return; }
        if !force && !self.cfg_snapshot.automatic_updates {
            self.update_status = "Automatic updates disabled".into();
            return;
        }
        self.checking = true;
        deps.runtime.spawn(async move {
            let result = crate::updates::check().await;
            handle.update(move |s, _| {
                s.checking = false;
                s.update_status = result.unwrap_or_else(|e| i18n::check_updates_failed(s.lang(), e));
            });
        });
    }

    fn restart_for_update(&mut self) {
        if let (Some(deps), Some(app)) = (&self.deps, &self.app_handle) {
            if deps.harness.status().running || deps.voice.is_listening() || self.test_running || self.connecting.is_some() || self.installing.is_some() {
                tracing::info!("restart_for_update skipped: busy");
                return;
            }
            tracing::info!("restart_for_update: requesting orderly quit to apply staged update");
            self.update_status = "Installing update and restarting…".into();
            crate::updates::restart();
            app.quit();
        }
    }

    /// Switch the recognition language. A model that is not on disk yet only offers its download.
    fn choose_speech_model(&mut self, model: SpeechModel) {
        if self.installing.is_some() || self.custom_speech_installing.is_some() { return; }
        if model == self.speech_model && self.active_custom_speech.is_none() { return; }
        self.speech_model = model;
        self.active_custom_speech = None;
        self.setup_error = None;
        let path = model.installed_path();
        self.speech_installed = path.is_some();
        if let Some(path) = path {
            self.cfg_snapshot.voice.stt_model_path = path;
            self.activate_speech_model(false);
        }
    }

    fn commit_custom_stt_settings(&mut self) {
        let api = &mut self.cfg_snapshot.voice.custom_stt_api;
        api.endpoint = self.custom_stt_endpoint_edit.text.trim().to_string();
        api.model = self.custom_stt_model_edit.text.trim().to_string();
        let lang = self.custom_stt_language_edit.text.trim();
        api.language = (!lang.is_empty()).then(|| lang.to_string());
        api.api_key_env = self.custom_stt_key_env_edit.text.trim().to_string();
        if api.api_key_env.is_empty() {
            api.api_key_env = "BUADIVE_STT_API_KEY".to_string();
            self.custom_stt_key_env_edit = TextEdit::new(&api.api_key_env);
        }
        self.custom_stt_test_status = None;
        self.commit_config(true);
        if let Some(deps) = &self.deps {
            deps.voice.reload(self.cfg_snapshot.voice.clone());
        }
    }

    fn test_custom_stt_connection(&mut self) {
        self.commit_custom_stt_settings();
        let (Some(deps), Some(handle)) = (self.deps.clone(), self.app_handle.clone()) else {
            self.custom_stt_test_status =
                Some((false, "Connection test is unavailable in preview mode.".into()));
            return;
        };
        let config = self.cfg_snapshot.voice.custom_stt_api.clone();
        self.custom_stt_test_status = Some((false, "Testing endpoint and API key…".into()));
        deps.runtime.spawn(async move {
            let result = buadive_voice::custom_stt::test_connection(&config).await;
            handle.update(move |state, _| {
                state.custom_stt_test_status = Some(match result {
                    Ok(()) => (true, "Connection successful".into()),
                    Err(error) => (false, format!("Connection failed: {error:#}")),
                });
            });
        });
    }

    fn activate_speech_model(&mut self, installed_now: bool) {
        let lang = self.lang();
        let label = self.speech_model.label();
        self.active_custom_speech = None;
        self.cfg_snapshot.voice.enabled = true;
        self.speech_installed = true;
        self.commit_config(true);
        if let Some(d) = &self.deps {
            d.voice.reload(self.cfg_snapshot.voice.clone());
            self.voice_ui.last_error = None;
            self.voice_ui.backend_label = i18n::loading_speech_model(lang, label);
        }
        self.toast = Some(i18n::speech_model_status(lang, label, installed_now));
    }

    fn refresh_downloads(&mut self) {
        if self.deps.is_some() {
            self.downloads = crate::install::storage::downloaded(&self.cfg_snapshot.voice);
        }
    }

    /// Deletes a download to free disk space, after letting go of its files.
    fn delete_download(&mut self, item: crate::install::storage::Downloaded) {
        use crate::install::storage::Downloaded;
        self.confirm_delete = None;
        if let Downloaded::CustomSpeech(id) = &item {
            let id = id.clone();
            self.detach_custom_speech_model(&id);
            self.refresh_downloads();
        }
        let (Some(deps), Some(handle)) = (self.deps.clone(), self.app_handle.clone()) else { return };
        match &item {
            // The voice engine holds the model in use open: unload it first.
            Downloaded::Speech(model) if *model == self.speech_model => {
                let mut off = self.cfg_snapshot.voice.clone();
                off.enabled = false;
                deps.voice.reload(off);
            }
            #[cfg(any(target_os = "macos", all(windows, target_arch = "x86_64")))]
            Downloaded::ReplyVoice => self.read_replies(false),
            _ => {}
        }
        let runtime = deps.runtime.clone();
        runtime.spawn(async move {
            if matches!(item, Downloaded::DiveVision | Downloaded::OneJev | Downloaded::Reflex) {
                buadive_providers::shared_onejev().shutdown().await;
                deps.harness.local_reflex.shutdown().await;
            }
            let result = delete_when_released(item.clone()).await;
            handle.update(move |s, _| s.finish_delete(item, result));
        });
    }

    fn finish_delete(&mut self, item: crate::install::storage::Downloaded, result: anyhow::Result<()>) {
        use crate::install::storage::Downloaded;
        let lang = self.lang();
        self.toast = Some(match result {
            Ok(()) => tr(lang, "Deleted from this computer").into(),
            Err(e) => i18n::could_not_delete(lang, &format!("{e:#}")),
        });
        match item {
            Downloaded::Speech(model) if model == self.speech_model => {
                // Use a copy kept elsewhere, such as the Hugging Face cache, or offer the download again.
                let copy = model.installed_path();
                self.speech_installed = copy.is_some();
                if let Some(path) = copy {
                    self.cfg_snapshot.voice.stt_model_path = path;
                }
                if let Some(deps) = &self.deps {
                    deps.voice.reload(self.cfg_snapshot.voice.clone());
                }
            }
            #[cfg(all(windows, target_arch = "x86_64"))]
            Downloaded::ReplyVoice => self.speech_pack = SpeechPack::Missing,
            Downloaded::DiveVision | Downloaded::OneJev | Downloaded::Reflex => {
                if buadive_providers::discover_local_reflex().model_path.is_none() {
                    self.cfg_snapshot.local_reflex_enabled = false;
                }
                if !buadive_providers::discover_onejev().is_installed() {
                    self.cfg_snapshot.onejev_enabled = false;
                }
                self.commit_config(true);
            }
            Downloaded::CustomSpeech(_) => {}
            _ => {}
        }
        self.refresh_downloads();
    }

    fn install_voice(&mut self) {
        let (Some(deps), Some(handle)) = (self.deps.clone(), self.app_handle.clone()) else { return };
        if self.installing.is_some() { return; }
        let model = self.speech_model;
        let current_runtime = self.cfg_snapshot.voice.transcribe_dll_path.contains("voice-0.6")
            || self.voice_ui.backend_label.contains("0.6.");
        let runtime_ready = crate::install::runtime_ready(&self.cfg_snapshot.voice)
            && (current_runtime || !matches!(model, SpeechModel::Cohere2Nano | SpeechModel::GigaAmMultilingual));
        self.installing = Some(0);
        self.setup_error = None;
        deps.runtime.spawn(async move {
            let result = if runtime_ready {
                let p = crate::install::download_model(model, |percent| {
                    handle.update(move |s, _| { s.installing = Some(percent); });
                }).await;
                p.map(|model_path| (None, Some(model_path)))
            } else {
                async {
                    crate::dependencies::speech_runtime().await?;
                    let dir = crate::install::folder()?;
                    crate::install::download(&dir, model, |percent| {
                        handle.update(move |s, _| { s.installing = Some(percent); });
                    }).await?;
                    Ok::<_, anyhow::Error>((Some(dir), None))
                }.await
            };
            handle.update(move |s, _| {
                s.installing = None;
                s.refresh_downloads();
                match result {
                    Ok((Some(dir), _)) => {
                        crate::install::configure(&mut s.cfg_snapshot.voice, &dir, model);
                        s.activate_speech_model(true);
                    }
                    Ok((None, Some(model_path))) => {
                        s.cfg_snapshot.voice.stt_model_path = model_path.to_string_lossy().into_owned();
                        s.activate_speech_model(true);
                    }
                    Ok((None, None)) => {}
                    Err(e) => s.setup_error = Some(format!("{e:#}")),
                }
            });
        });
    }

    fn toggle_ultra_fast(&mut self) {
        let next = !self.cfg_snapshot.ultra_fast_mode;
        self.cfg_snapshot.set_ultra_fast_mode(next);
        self.commit_config(true);
        self.reconfigure_session();
        if next {
            let missing_mb = crate::install::ultra_fast_missing_mb();
            let runtime_missing = buadive_providers::discover_dive_vision().server_exe.is_none();
            if (missing_mb > 0 && crate::install::local_update_mb() == 0) || runtime_missing {
                self.tab = ActiveTab::Models;
                self.settings_page = 0;
                self.menu_open = false;
            } else if let Some(ref deps) = self.deps {
                let reflex = deps.harness.local_reflex.clone();
                deps.runtime.spawn(async move {
                    let _ = reflex.warm_up().await;
                });
            }
            self.prewarm_selected_provider();
        }
    }

    fn install_reflex(&mut self) {
        let (Some(deps), Some(handle)) = (self.deps.clone(), self.app_handle.clone()) else { return };
        if self.reflex_installing.is_some() || self.ultra_fast_installing.is_some() { return; }
        self.reflex_installing = Some(0);
        self.reflex_error = None;
        let warm_reflex = deps.harness.local_reflex.clone();
        deps.runtime.spawn(async move {
            let result = crate::install::download_reflex(|percent| {
                handle.update(move |s, _| {
                    s.reflex_installing = Some(percent);
                });
            })
            .await;
            if result.is_ok() {
                let _ = warm_reflex.warm_up().await;
            }
            handle.update(move |s, _| {
                s.reflex_installing = None;
                s.refresh_downloads();
                match result {
                    Ok(_) => {
                        s.cfg_snapshot.local_reflex_enabled = true;
                        s.commit_config(true);
                        s.toast = Some(tr(s.lang(), "Dive Reflex 0.6B installed and warm").into());
                    }
                    Err(e) => {
                        s.reflex_error = Some(format!("{e:#}"));
                    }
                }
            });
        });
    }

    fn install_ultra_fast_packs(&mut self, enable_local_models: bool) {
        let (Some(deps), Some(handle)) = (self.deps.clone(), self.app_handle.clone()) else { return };
        if self.ultra_fast_installing.is_some() || self.reflex_installing.is_some() || self.onejev_installing.is_some() {
            return;
        }
        self.ultra_fast_installing = Some(0);
        self.ultra_fast_error = None;
        let warm_reflex = deps.harness.local_reflex.clone();
        deps.runtime.spawn(async move {
            let result = async {
                crate::dependencies::ensure_llama_server().await?;
                crate::install::download_ultra_fast_packs(|percent| {
                    handle.update(move |s, _| {
                        s.ultra_fast_installing = Some(percent);
                    });
                })
                .await
            }
            .await;
            if result.is_ok() {
                let _ = warm_reflex.warm_up().await;
            }
            handle.update(move |s, _| {
                s.ultra_fast_installing = None;
                s.refresh_downloads();
                match result {
                    Ok(_) => {
                        if enable_local_models {
                            s.cfg_snapshot.local_reflex_enabled = true;
                            s.cfg_snapshot.onejev_enabled = true;
                            s.commit_config(true);
                        }
                        s.toast = Some(tr(s.lang(), "Dive-Vision 0.8B v2.5 installed and ready").into());
                    }
                    Err(e) => {
                        s.ultra_fast_error = Some(format!("{e:#}"));
                    }
                }
            });
        });
    }

    #[cfg(any(target_os = "linux", target_os = "macos", all(windows, target_arch = "x86_64")))]
    fn read_replies(&mut self, enabled: bool) {
        #[cfg(target_os = "linux")]
        if enabled && !crate::tts::installed() {
            self.toast = Some(tr(self.lang(), "Install the Kokoro voice pack to enable spoken replies.").into());
            return;
        }
        use buadive_core::VoiceFeedbackMode::{Conversational, Silent};
        #[cfg(target_os = "macos")]
        {
            let voice = &mut self.cfg_snapshot.voice;
            if voice.narrate_task_execution.is_none() {
                voice.narrate_task_execution = Some(voice.narrates_task_execution());
            }
        }
        let mode = if enabled { Conversational } else { Silent };
        self.cfg_snapshot.voice.feedback_mode = mode;
        #[cfg(target_os = "linux")]
        if !enabled {
            self.cfg_snapshot.voice.codex_task_replies = false;
        }
        if let Some(deps) = &self.deps {
            deps.voice.speech_guard().set_mode(self.cfg_snapshot.voice.speech_guard_mode());
        }
        self.commit_config(true);
    }

    #[cfg(target_os = "macos")]
    fn narrate_task_execution(&mut self, enabled: bool) {
        self.cfg_snapshot.voice.narrate_task_execution = Some(enabled);
        self.commit_config(true);
        if let Some(deps) = &self.deps {
            deps.voice.speech_guard().set_mode(self.cfg_snapshot.voice.speech_guard_mode());
            if enabled {
                crate::tts::warm_action_voice(&deps.runtime, &deps.voice, &deps.config);
            }
        }
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    fn install_speech_pack(&mut self) {
        use crate::install::piper;
        let (Some(deps), Some(handle)) = (self.deps.clone(), self.app_handle.clone()) else { return };
        if matches!(self.speech_pack, SpeechPack::Installing(_)) { return; }
        self.speech_pack = SpeechPack::Installing(0);
        deps.runtime.spawn(async move {
            let result = async {
                piper::install(piper::directory()?, |percent| {
                    handle.update(move |s, _| s.speech_pack = SpeechPack::Installing(percent));
                }).await
            }.await;
            handle.update(move |s, _| {
                s.refresh_downloads();
                match result {
                    Ok(()) => {
                        s.speech_pack = SpeechPack::Ready;
                        s.read_replies(true);
                    }
                    Err(e) => s.speech_pack = SpeechPack::Failed(format!("{e:#}")),
                }
            });
        });
    }

    fn install_onejev(&mut self) {
        let (Some(deps), Some(handle)) = (self.deps.clone(), self.app_handle.clone()) else { return };
        if self.onejev_installing.is_some() || self.ultra_fast_installing.is_some() { return; }
        self.onejev_installing = Some(0);
        self.onejev_error = None;
        deps.runtime.spawn(async move {
            let result = crate::install::download_onejev(|percent| {
                handle.update(move |s, _| {
                    s.onejev_installing = Some(percent);
                });
            })
            .await;
            handle.update(move |s, _| {
                s.onejev_installing = None;
                s.refresh_downloads();
                match result {
                    Ok(_) => {
                        s.cfg_snapshot.onejev_enabled = true;
                        s.commit_config(true);
                        s.toast = Some(tr(s.lang(), "OneJev-0.8B installed and active (Vision + Text)").into());
                    }
                    Err(e) => {
                        s.onejev_error = Some(format!("{e:#}"));
                    }
                }
            });
        });
    }

    /// Adds every Gemini key found in `text` after the saved ones. The status only says how many.
    fn add_gemini_keys(&mut self, text: &str) {
        self.commit_config(false);
        let lang = self.lang();
        let mut keys: Vec<String> = self.cfg_snapshot.api().gemini_keys().into_iter().map(Into::into).collect();
        let (mut added, mut skipped) = (0, 0);
        for key in gemini_keys_in(text) {
            if keys.iter().any(|k| k == key) {
                continue;
            }
            if keys.iter().map(|k| k.len() + 1).sum::<usize>() + key.len() > GEMINI_KEYS_MAX_CHARS {
                skipped += 1;
                continue;
            }
            keys.push(key.to_string());
            added += 1;
        }
        if added > 0 {
            self.gemini_key_edit = TextEdit::new(&keys.join(","));
            self.gemini_fallback_edits = std::array::from_fn(|_| TextEdit::new(""));
            self.commit_config(true);
            self.reset_byok_test();
        }
        self.byok_test_status = Some(if skipped > 0 {
            (false, format!("{} {added}. {} {skipped}.", tr(lang, "Keys added:"), tr(lang, "No room for:")))
        } else if added > 0 {
            (true, format!("{} {added}.", tr(lang, "Keys added:")))
        } else {
            (false, tr(lang, "No new Gemini keys in the clipboard.").into())
        });
    }

    fn paste_gemini_keys(&mut self) {
        let text = arboard::Clipboard::new().and_then(|mut c| c.get_text()).unwrap_or_default();
        self.add_gemini_keys(&text);
    }

    fn reset_byok_test(&mut self) {
        self.byok_test_id = None;
        if let Some((_, message)) = self.byok_test_status.take()
            && self.toast.as_ref() == Some(&message)
        {
            self.toast = None;
        }
    }

    fn begin_byok_test(&mut self) -> Uuid {
        let id = Uuid::new_v4();
        self.byok_test_id = Some(id);
        self.byok_test_status = None;
        id
    }

    fn test_current_byok(&mut self) {
        let (Some(deps), Some(handle)) = (self.deps.clone(), self.app_handle.clone()) else { return };
        if self.byok_test_id.is_some() { return; }
        self.commit_config(true);
        let id = self.begin_byok_test();
        let kind = self.cfg_snapshot.provider.clone();
        let byok = self.cfg_snapshot.api().clone();
        let model = self.cfg_snapshot.model.clone();
        deps.runtime.spawn(async move {
            let res = test_byok_connection(&kind, &byok, &model).await;
            handle.update(move |s, _| s.finish_byok_test(id, res));
        });
    }

    fn finish_byok_test(&mut self, id: Uuid, result: anyhow::Result<String>) {
        // An edit can invalidate this request and let the user start another one.
        if self.byok_test_id != Some(id) { return; }
        self.byok_test_id = None;
        let (ok, message) = match result {
            Ok(msg) => (true, msg),
            Err(e) => (false, format!("{e:#}")),
        };
        self.byok_test_status = Some((ok, message.clone()));
        self.toast = Some(message);
    }

    fn start_recording_hotkey(&mut self) {
        self.recording_hotkey = !self.recording_hotkey;
        self.hotkey_error = None;
        if self.recording_hotkey {
            self.toast = Some(tr(self.lang(), "Press your new shortcut combination (Esc to cancel)").into());
        }
    }

    fn apply_typed_hotkey(&mut self) {
        let typed = self.hotkey_edit.text.trim()
            .replace('⌘', "Cmd+").replace('⌥', "Alt+")
            .replace('⇧', "Shift+").replace('⌃', "Ctrl+");
        let chord = typed.split('+').map(str::trim).filter(|part| !part.is_empty())
            .map(|part| match part.to_ascii_lowercase().as_str() {
                "command" | "cmd" => "Cmd",
                "option" | "opt" | "alt" => "Alt",
                "control" | "ctrl" => "Ctrl",
                "shift" => "Shift",
                _ => part,
            }).collect::<Vec<_>>().join("+");
        self.apply_recorded_hotkey(chord);
    }

    fn apply_recorded_hotkey(&mut self, chord: String) {
        self.recording_hotkey = false;
        self.hotkey_error = None;
        if self.deps.is_some() {
            if let Err(e) = crate::notch::rebind(&self.cfg_snapshot.hotkeys.toggle_notch, &chord) {
                let msg = e.to_string();
                self.hotkey_error = Some(msg.clone());
                self.toast = Some(msg);
                return;
            }
        }
        self.cfg_snapshot.hotkeys.toggle_notch = chord.clone();
        self.hotkey_edit = TextEdit::new(&chord);
        self.mic_recorder = rune_kit::ShortcutRecorderState::new(chord.parse().ok());
        self.commit_config(true);
        if self.toast.as_deref().is_some_and(|message| {
            message.starts_with("Save error:") || message.starts_with("保存失败：")
        }) {
            return;
        }
        self.toast = Some(i18n::shortcut_updated(self.lang(), &chord));
    }

    fn select_effort(&mut self, effort: ReasoningEffort) {
        self.cfg_snapshot.reasoning_effort = effort;
        self.commit_config(true);
        self.prewarm_selected_provider();
    }

    fn selected_outdated(&self) -> bool {
        self.providers.iter().any(|p| p.kind == self.cfg_snapshot.provider && p.outdated.is_some())
    }

    /// Does nothing while the selected CLI is known to be too old to start.
    fn prewarm_selected_provider(&self) {
        let Some(ref deps) = self.deps else { return };
        if self.selected_outdated() { return; }
        let providers = deps
            .harness
            .providers
            .for_account(self.cfg_snapshot.account_id(&self.cfg_snapshot.provider))
            .with_cli_isolation(self.cfg_snapshot.cli_isolation_enabled());
        let kind = self.cfg_snapshot.provider.clone();
        let model = self.cfg_snapshot.model.clone();
        let effort = self.cfg_snapshot.reasoning_effort;
        let prompt = buadive_agent::harness::standby_system_prompt(&self.cfg_snapshot);
        deps.runtime.spawn(async move {
            let _ = providers
                .warm_up_session(kind, &model, effort, &prompt)
                .await;
        });
    }

    fn toggle_voice(&mut self) {
        if !self.voice_ui.ready {
            self.tab = ActiveTab::Models;
            self.settings_page = 1;
            return;
        }
        if let Some(ref deps) = self.deps {
            let listening = deps.voice.toggle_listening();
            if cfg!(target_os = "linux") && listening && !deps.harness.status().running {
                deps.hub.send(SteerEvent::prepare_session(""));
            }
            crate::notch::wake();
            self.voice_ui = deps.companion_voice();
        }
    }

    fn select_microphone(&mut self, device: Option<String>) {
        self.cfg_snapshot.voice.input_device = device.clone();
        if let Some(ref deps) = self.deps {
            deps.voice.set_input_device(device.clone());
            crate::notch::wake();
            self.voice_ui = deps.companion_voice();
        }
        self.commit_config(true);
        self.toast = Some(i18n::microphone_selected(self.lang(), device.as_deref()));
    }

    fn refresh_microphones(&mut self) {
        self.input_devices = list_input_devices();
        self.toast = Some(i18n::found_microphones(self.lang(), self.input_devices.len()));
    }

    fn stop_active(&mut self) {
        if let Some(ref deps) = self.deps {
            let lang = self.lang();
            let _ = buadive_cursor::emergency_release_all_inputs();
            deps.harness.lens.clear();
            deps.hub.request_cancel();
            deps.voice.speech_guard().cancel_on_barge_in();
            deps.voice.stop_listening();
            self.voice_ui = deps.companion_voice();
            crate::notch::wake();
            self.toast = Some(tr(
                lang,
                if self.cfg_snapshot.voice.wake_on_hey_dive {
                    "Stopped · Back in wake standby"
                } else {
                    "Stopped · Microphone muted"
                },
            ).into());
        }
    }

    fn close_sidebar(&mut self) {
        self.menu_open = false;
        self.pending_clear_recent.clear();
    }

    fn remove_recent(&mut self, entries: &[CompletedRun]) {
        self.pending_clear_recent.clear();
        self.toast = None;
        if let Some(deps) = &self.deps {
            if let Err(err) = deps.harness.traces.remove_completed(entries) {
                self.toast = Some(i18n::could_not_delete(self.lang(), &err.to_string()));
                return;
            }
            self.runs = deps.harness.traces.runs();
        } else {
            self.runs.retain(|r| !entries.iter().any(|entry| entry.matches(r)));
        }
        if self.selected_run_id.as_ref().is_some_and(|id| !self.runs.iter().any(|r| r.run_id == *id)) {
            self.selected_run_id = self.runs.last().map(|r| r.run_id.clone());
            self.open_trace = None;
            self.details = false;
        }
    }

    fn clear_memory(&mut self) {
        let lang = self.lang();
        let store = buadive_core::MemoryStore::new_default();
        match store.clear_all() {
            Ok(_) => {
                if let Some(ref deps) = self.deps {
                    let result = deps.harness.traces.clear();
                    // The saved session was cleared separately from recent activity.
                    self.reset_session();
                    if let Err(e) = result {
                        self.toast = Some(i18n::could_not_clear_recent_activity(lang, e));
                        return;
                    }
                }
                self.runs.clear();
                self.selected_run_id = None;
                self.fresh_session = true;
                self.pending_clear_recent.clear();
                self.toast = Some(
                    tr(
                        lang,
                        "Cleared saved memory, scratchpad, session log, recent activity, and recent tabs",
                    )
                    .into(),
                );
            }
            Err(e) => {
                self.toast = Some(i18n::could_not_clear_memory(lang, format_args!("{e:#}")));
            }
        }
    }

    fn clear_lens(&mut self) {
        if let Some(ref deps) = self.deps {
            deps.harness.lens.clear();
        }
        self.active_lens_label = None;
        self.toast = Some(tr(self.lang(), "Cleared Dive Lens selection").into());
    }

    fn check_network_now(&mut self) {
        let (Some(deps), Some(handle)) = (self.deps.clone(), self.app_handle.clone()) else {
            return;
        };
        if self.network_checking {
            return;
        }
        self.network_checking = true;
        let cfg = self.cfg_snapshot.clone();
        let rt = deps.runtime.clone();
        rt.spawn(async move {
            let snap = deps.harness.refresh_network_status(&cfg, true).await;
            crate::notch::wake();
            handle.update(move |s, _| {
                let lang = s.lang();
                let summary = match &snap.status {
                    buadive_core::NetworkStatus::Healthy { rtt_ms } => i18n::network_online(lang, *rtt_ms),
                    buadive_core::NetworkStatus::Degraded { rtt_ms, loss_pct, .. } => {
                        i18n::network_degraded(lang, *rtt_ms, *loss_pct)
                    }
                    buadive_core::NetworkStatus::Offline { .. } => {
                        tr(lang, "Offline · no internet reachability").into()
                    }
                    buadive_core::NetworkStatus::Unknown => tr(lang, "Not checked").into(),
                };
                let toast = snap.user_prompt().unwrap_or_else(|| i18n::network_healthy_toast(lang, &summary));
                s.network_checking = false;
                s.network_summary = Some(summary);
                s.toast = Some(toast);
                s.sync_from_live();
            });
        });
    }

    /// Hides the window to the tray when that setting is on. Returns `false` when the window
    /// should close as usual, including when there is no tray icon to bring it back.
    fn hide_to_tray(&self, tray_ready: bool) -> bool {
        // Both ways to close the window come here, and a hidden window may not rebuild its view.
        self.trace_engine.cancel();
        let Some(app) = &self.app_handle else { return false };
        if !self.cfg_snapshot.close_to_tray || !tray_ready {
            return false;
        }
        app.hide();
        true
    }

    // The notch thread can move or lock the panel between companion updates.
    // Only explicit placement controls should replace those live preferences.
    fn change_notch_placement(&mut self, change: impl FnOnce(&mut AppConfig)) {
        if let Some(deps) = &self.deps {
            let mut cfg = deps.config.write();
            change(&mut cfg);
            self.cfg_snapshot.notch_anchor = cfg.notch_anchor;
            self.cfg_snapshot.notch_locked = cfg.notch_locked;
            self.cfg_snapshot.bottom_notch = cfg.bottom_notch;
            self.cfg_snapshot.floating_notch = cfg.floating_notch;
            self.toast = cfg.save().err().map(|e| i18n::save_error(self.lang(), e));
            drop(cfg);
            crate::notch::wake();
        } else {
            change(&mut self.cfg_snapshot);
        }
    }

    fn commit_config(&mut self, save_to_disk: bool) {
        self.cfg_snapshot.voice.elevenlabs_api_key = self.elevenlabs_key_edit.text.trim().to_string();
        self.cfg_snapshot.voice.elevenlabs_voice_id = self.elevenlabs_voice_edit.text.trim().to_string();
        self.cfg_snapshot.model = self.model_edit.text.trim().to_string();
        self.cfg_snapshot.normalize_model_variant();
        self.model_edit = TextEdit::new(&self.cfg_snapshot.model);
        self.cfg_snapshot.save_model();
        let api = self.cfg_snapshot.accounts.iter_mut()
            .find(|a| a.kind.is_byok() && a.kind == self.cfg_snapshot.provider && a.selected)
            .map_or(&mut self.cfg_snapshot.byok, |a| &mut a.api);
        api.openai_api_key = self.openai_key_edit.text.trim().to_string();
        api.openai_base_url = self.openai_url_edit.text.trim().to_string();
        api.anthropic_api_key = self.anthropic_key_edit.text.trim().to_string();
        api.anthropic_base_url = self.anthropic_url_edit.text.trim().to_string();
        api.gemini_api_key = std::iter::once(&self.gemini_key_edit)
            .chain(&self.gemini_fallback_edits)
            .map(|edit| edit.text.trim())
            .filter(|key| !key.is_empty())
            .collect::<Vec<_>>()
            .join(",");
        // Several keys in one field spread over the free ones.
        let fields = std::iter::once(&mut self.gemini_key_edit).chain(&mut self.gemini_fallback_edits);
        for (i, edit) in fields.enumerate() {
            let saved = gemini_key_field(api, i);
            if edit.text != saved.text {
                *edit = saved;
            }
        }
        api.freebuff_api_key = self.freebuff_key_edit.text.trim().to_string();
        api.gemini_base_url = self.gemini_url_edit.text.trim().to_string();

        if let Some(ref deps) = self.deps {
            let account = self.cfg_snapshot.account_id(&self.cfg_snapshot.provider);
            deps.harness
                .providers
                .for_account(account)
                .invalidate_readiness(&self.cfg_snapshot.provider);
            let mut cfg = deps.config.write();
            self.cfg_snapshot.notch_anchor = cfg.notch_anchor;
            self.cfg_snapshot.notch_locked = cfg.notch_locked;
            *cfg = self.cfg_snapshot.clone();
            if save_to_disk {
                self.toast = cfg.save().err().map(|e| i18n::save_error(self.lang(), e));
            }
            drop(cfg);
            crate::notch::wake();
        }
    }

    fn trigger_provider_discovery(&mut self, live: bool) {
        let Some(deps) = self.deps.clone() else { return };
        let Some(handle) = self.app_handle.clone() else { return };
        self.discovery_version += 1;
        let version = self.discovery_version;
        self.discovering_providers = true;
        if live {
            self.toast = Some(tr(self.lang(), "Looking for installed providers…").into());
        }
        let last = self.providers.clone();
        deps.runtime.spawn(async move {
            let list = probe_all_providers(live, &last).await;
            handle.update(move |s, _| {
                if version != s.discovery_version { return; }
                s.set_providers(list);
                s.connection_note = None;
                s.discovering_providers = false;
                if live {
                    s.toast = Some(tr(s.lang(), "Discovered live subscription models").into());
                }
            });
        });
    }

    /// Every full refresh ends here, so prewarming resumes once the selected CLI is confirmed
    /// supported. Returns whether it did.
    fn set_providers(&mut self, list: Vec<ProviderStatus>) -> bool {
        let held = self.selected_outdated();
        self.providers = list;
        let model_updated = self.reconcile_live_cli_model();
        let resumed = held && !self.selected_outdated();
        if resumed || model_updated {
            self.prewarm_selected_provider();
        }
        resumed
    }

    /// When live CLI discovery returns the account's actual model list and the selected preset
    /// default (e.g. `gpt-6.3-astra` on a plan without access) is absent, switch to the account's
    /// first discovered model while never overwriting a user-entered custom model ID.
    fn reconcile_live_cli_model(&mut self) -> bool {
        if self.live_status.running || self.cfg_snapshot.provider.is_byok() {
            return false;
        }
        let current = self.cfg_snapshot.model.trim();
        let Some(p) = self.providers.iter().find(|p| p.kind == self.cfg_snapshot.provider) else {
            return false;
        };
        if p.source != "CLI" || p.models.is_empty() {
            return false;
        }
        if !current.is_empty() && p.models.iter().any(|m| m.id == current) {
            return false;
        }
        let is_preset = current.is_empty()
            || buadive_providers::discovery::fallback_models(&p.kind)
                .iter()
                .any(|m| m.id == current);
        if !is_preset {
            return false;
        }
        let replacement = p.models[0].id.clone();
        self.cfg_snapshot.model = replacement.clone();
        self.model_edit = TextEdit::new(&replacement);
        self.cfg_snapshot.save_model();
        if self.deps.is_some() {
            self.commit_config(true);
            self.reconfigure_session();
        }
        true
    }

    fn apply_recheck(&mut self, fresh: ProviderStatus) -> bool {
        let mut list = self.providers.clone();
        let Some(old) = list.iter_mut().find(|p| p.kind == fresh.kind) else { return false };
        if old.installed == fresh.installed && old.outdated == fresh.outdated { return false; }
        *old = fresh;
        self.connection_note = None;
        self.set_providers(list)
    }

    /// Picks up a CLI the user updated in their own terminal. Also covers one that went missing
    /// while outdated, since an updater can remove the old copy before adding the new one.
    fn recheck_outdated(&mut self) {
        let (Some(deps), Some(handle)) = (self.deps.clone(), self.app_handle.clone()) else { return };
        if self.connecting.is_some() || self.discovering_providers || self.live_status.running { return; }
        let version = self.discovery_version;
        for (kind, known) in self.providers.iter().filter_map(|p| Some((p.kind.clone(), p.outdated.clone()?))) {
            let handle = handle.clone();
            deps.runtime.spawn(async move {
                let fresh = buadive_providers::discover_provider(kind, false, Some(known)).await;
                handle.update(move |s, _| {
                    if version != s.discovery_version || s.connecting.is_some() { return; }
                    s.apply_recheck(fresh);
                });
            });
        }
    }

    fn run_deterministic_sandbox(&mut self) {
        let Some(deps) = self.deps.clone() else { return };
        let Some(handle) = self.app_handle.clone() else { return };
        if self.test_running {
            return;
        }
        self.test_running = true;
        let cfg = deps.config.read().clone();
        let rt = deps.runtime.clone();
        rt.spawn(async move {
            let res = run_sandbox_deterministic_tests(&deps.harness, &cfg).await;
            handle.update(move |s, _| {
                s.test_results.extend(res);
                s.test_running = false;
            });
        });
    }

    fn run_single_test(&mut self, name: &'static str, goal: String, mode: TestMode) {
        let Some(deps) = self.deps.clone() else { return };
        let Some(handle) = self.app_handle.clone() else { return };
        if self.test_running {
            return;
        }
        self.test_running = true;
        let cfg = deps.config.read().clone();
        let rt = deps.runtime.clone();
        rt.spawn(async move {
            let res = run_test_case(&deps.harness, &cfg, name, goal, mode).await;
            handle.update(move |s, _| {
                s.test_results.push(res);
                s.test_running = false;
                s.sync_from_live();
            });
        });
    }
}

// Use the bundled Inter variable face plus one system CJK fallback font (when installed)
// so Simplified Chinese glyphs render natively on macOS, Windows, and Linux with zero binary
// bloat and without changing Latin/English typography (which resolves directly from Inter).
fn load_system_cjk_font() -> Option<Vec<u8>> {
    #[cfg(target_os = "macos")]
    let candidates: &[&str] = &[
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        "/System/Library/Fonts/STHeiti Medium.ttc",
        "/System/Library/Fonts/STHeiti Light.ttc",
        "/System/Library/Fonts/Supplemental/Songti.ttc",
        "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
    ];
    #[cfg(windows)]
    let candidates: &[&str] = &[
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\msyhbd.ttc",
        r"C:\Windows\Fonts\simhei.ttf",
        r"C:\Windows\Fonts\simsun.ttc",
    ];
    #[cfg(not(any(target_os = "macos", windows)))]
    let candidates: &[&str] = &[
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansSC-Regular.otf",
        "/usr/share/fonts/truetype/noto/NotoSansSC-Regular.otf",
        "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            if !bytes.is_empty() {
                return Some(bytes);
            }
        }
    }
    None
}

fn load_system_bengali_font() -> Option<Vec<u8>> {
    #[cfg(target_os = "macos")]
    let candidates: &[&str] = &[
        "/System/Library/Fonts/Supplemental/Bangla Sangam MN.ttc",
        "/System/Library/Fonts/Supplemental/Kohinoor Bangla.ttc",
        "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
    ];
    #[cfg(windows)]
    let candidates: &[&str] = &[
        r"C:\Windows\Fonts\nirmala.ttc",
        r"C:\Windows\Fonts\Nirmala.ttf",
        r"C:\Windows\Fonts\NirmalaB.ttf",
        r"C:\Windows\Fonts\nirmalab.ttf",
    ];
    #[cfg(not(any(target_os = "macos", windows)))]
    let candidates: &[&str] = &[
        "/usr/share/fonts/truetype/noto/NotoSansBengali-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSansBengali-Medium.ttf",
        "/usr/share/fonts/truetype/lohit-bengali/Lohit-Bengali.ttf",
        "/usr/share/fonts/truetype/freefont/FreeSans.ttf",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            if !bytes.is_empty() {
                return Some(bytes);
            }
        }
    }
    None
}

fn load_system_korean_font() -> Option<Vec<u8>> {
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            for rel in [
                "Library/Fonts/PretendardVariable.ttf",
                "Library/Fonts/Pretendard-Regular.otf",
                "Library/Fonts/Pretendard-Regular.ttf",
            ] {
                let path = std::path::Path::new(&home).join(rel);
                if let Ok(bytes) = std::fs::read(path) {
                    if !bytes.is_empty() {
                        return Some(bytes);
                    }
                }
            }
        }
    }
    #[cfg(windows)]
    {
        if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
            for rel in [
                r"Microsoft\Windows\Fonts\PretendardVariable.ttf",
                r"Microsoft\Windows\Fonts\Pretendard-Regular.otf",
                r"Microsoft\Windows\Fonts\Pretendard-Regular.ttf",
                r"Microsoft\Windows\Fonts\Pretendard-Medium.otf",
                r"Microsoft\Windows\Fonts\Pretendard-Medium.ttf",
            ] {
                let path = std::path::Path::new(&local_app_data).join(rel);
                if let Ok(bytes) = std::fs::read(path) {
                    if !bytes.is_empty() {
                        return Some(bytes);
                    }
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    let candidates: &[&str] = &[
        "/Library/Fonts/PretendardVariable.ttf",
        "/Library/Fonts/Pretendard-Regular.otf",
        "/Library/Fonts/Pretendard-Regular.ttf",
        "/System/Library/Fonts/AppleSDGothicNeo.ttc",
        "/Library/Fonts/NanumGothic.ttf",
        "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
    ];
    #[cfg(windows)]
    let candidates: &[&str] = &[
        r"C:\Windows\Fonts\PretendardVariable.ttf",
        r"C:\Windows\Fonts\Pretendard-Regular.otf",
        r"C:\Windows\Fonts\Pretendard-Regular.ttf",
        r"C:\Windows\Fonts\Pretendard-Medium.otf",
        r"C:\Windows\Fonts\Pretendard-Medium.ttf",
        r"C:\Windows\Fonts\malgun.ttf",
        r"C:\Windows\Fonts\malgunbd.ttf",
        r"C:\Windows\Fonts\gulim.ttc",
    ];
    #[cfg(not(any(target_os = "macos", windows)))]
    let candidates: &[&str] = &[
        "/usr/share/fonts/opentype/pretendard/PretendardVariable.ttf",
        "/usr/share/fonts/truetype/pretendard/PretendardVariable.ttf",
        "/usr/share/fonts/opentype/pretendard/Pretendard-Regular.otf",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansKR-Regular.otf",
        "/usr/share/fonts/truetype/noto/NotoSansKR-Regular.ttf",
        "/usr/share/fonts/truetype/nanum/NanumGothic.ttf",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            if !bytes.is_empty() {
                return Some(bytes);
            }
        }
    }
    None
}

fn companion_fonts() -> &'static [&'static [u8]] {
    static LOADED: std::sync::OnceLock<&'static [&'static [u8]]> = std::sync::OnceLock::new();
    LOADED.get_or_init(|| {
        let mut list: Vec<&'static [u8]> = vec![rune_theme_opencode::FONTS[0]];
        if let Some(bytes) = load_system_korean_font() {
            list.push(Box::leak(bytes.into_boxed_slice()));
        }
        if let Some(bytes) = load_system_cjk_font() {
            list.push(Box::leak(bytes.into_boxed_slice()));
        }
        if let Some(bytes) = load_system_bengali_font() {
            list.push(Box::leak(bytes.into_boxed_slice()));
        }
        Box::leak(list.into_boxed_slice())
    })
}
const FAMILIES: (&str, &str) = ("Inter", "Inter");

fn inter_style(size: f32, weight: f32) -> TextStyle {
    // Lighter text across the whole UI.
    TextStyle::new(size, (weight - 100.).max(350.)).tracking(-0.06 * size)
}

fn ui_style(lang: UiLanguage, size: f32, weight: f32) -> TextStyle {
    match i18n::typography(lang) {
        crate::locales::Typography::Latin => inter_style(size, weight),
        crate::locales::Typography::Script => TextStyle::new(size, (weight - 100.).max(350.)),
    }
}

fn companion_kit(lang: UiLanguage) -> Kit {
    let mut k = rune_theme_opencode::kit(true).clone();
    let ty = &mut k.ty;
    for style in [&mut ty.ui, &mut ty.ui_medium, &mut ty.ui_compact, &mut ty.small,
        &mut ty.small_medium, &mut ty.body, &mut ty.body_medium, &mut ty.text_small,
        &mut ty.text_small_medium, &mut ty.text_xsmall, &mut ty.text_xsmall_medium, &mut ty.mono] {
        *style = ui_style(lang, style.size, style.weight).lh(style.line_height);
    }
    k.c.page = bg_void();
    k.c.bg_base = bg_surface();
    k.c.bg_deep = bg_code();
    k.c.layer_01 = bg_surface();
    k.c.layer_02 = bg_elevated();
    k.c.layer_03 = bg_hover();
    k.c.layer_04 = Color::srgb(0x262629);
    k.c.bg_button_neutral = bg_elevated();
    k.c.bg_contrast = accent();
    k.c.text_contrast = Color::srgb(0x0A0A0A);
    k.c.icon_contrast = Color::srgb(0x0A0A0A);
    k.c.border_muted = border_subtle();
    k.c.border_base = border_subtle();
    k.c.border_strong = border_strong();
    k.c.border_focus = accent();
    k.c.text_base = text_primary();
    k.c.text_muted = text_muted();
    k.c.text_faint = text_dim();
    k.c.bg_accent = accent();
    k.c.text_accent = accent();
    k.c.icon_base = text_primary();
    k.c.icon_muted = text_muted();
    k.c.icon_accent = accent();
    k
}

fn welcome_marker() -> std::path::PathBuf {
    AppConfig::config_path().with_file_name("welcome-v1")
}

pub fn view(s: &CompanionState, cx: &mut Cx<CompanionState>) -> El {
    s.cancel_hidden_trace_engine();
    let k = companion_kit(s.lang());

    let layout = layout::Layout::new(cx.window_size());
    let root = col().w_full().h_full();
    let insets = cx.chrome_insets();
    let leading = if layout.compact || s.setup_page.is_some() { insets.leading } else { 0. };
    let titlebar = shell::build_custom_titlebar(s, leading, insets.trailing);
    if let Some(page) = s.setup_page {
        return root.fill(bg_void())
            .child(titlebar)
            .child(welcome::welcome(s, page, &k, cx.window_size()).grow(1.).shrink().min_h(0.));
    }

    let mut content = col().key("workspace").grow(1.).shrink().min_w(0.).h_full()
        .fill(bg_void()).child(titlebar);
    if layout.compact {
        content = content.child(layout::navigation(s));
        if s.menu_open {
            return content.child(shell::build_sidebar(s, &k, false, false).w_full().grow(1.).shrink().min_h(0.))
                .children(toast_banner(s, true));
        }
    }
    if let Some(banner) = welcome::speech_model_banner(s, &k) {
        content = content.child(banner);
    }
    if let Some(banner) = welcome::vision_model_update_banner(s, &k) {
        content = content.child(banner);
    }
    // Keep the notification out of layout and above a docked command bar.
    let mut notice = s.cli_starting().then(|| welcome::startup_notice(s.lang(), &s.cfg_snapshot.provider, cx.window_size()));
    content = content.child(match s.tab {
        ActiveTab::Timeline => {
            let input = timeline::composer(s, &k, layout.stack);
            if s.runs.is_empty() || (s.fresh_session && !s.live_status.running) {
                layout.home(s, &k, !cx.is_reduced_motion() && cx.window_focused(), input)
            } else {
                col().w_full().grow(1.).shrink().min_h(0.)
                    .child(timeline::build_timeline_pane(s, &k, layout.stack).children(notice.take()))
                    .child(input)
            }
        }
        ActiveTab::Models => settings::model::build_models_pane(s, &k, layout.stack),
        ActiveTab::Tests => settings::tests::build_tests_pane(s, &k),
    }).children(notice);
    if let Some(banner) = toast_banner(s, layout.compact) {
        content = content.child(banner);
    }
    if layout.compact {
        root.child(content)
    } else {
        let glass = (cx.window_backdrop().is_active() || cfg!(target_os = "macos"))
            && !cx.system_reduced_transparency();
        let sidebar = shell::build_sidebar(s, &k, glass, cfg!(target_os = "macos"));
        row().w_full().h_full().child(sidebar).child(content)
    }
}

fn style_for_text(label: &str, size: f32, weight: f32) -> TextStyle {
    if label.chars().any(|c| c >= '\u{2E80}') {
        TextStyle::new(size, (weight - 100.).max(350.))
    } else {
        inter_style(size, weight)
    }
}

/// Retries while whatever had the files open lets go: Windows refuses to delete an open file.
async fn delete_when_released(item: crate::install::storage::Downloaded) -> anyhow::Result<()> {
    let mut attempt = 0;
    loop {
        let item = item.clone();
        let result = tokio::task::spawn_blocking(move || crate::install::storage::delete(&item)).await?;
        attempt += 1;
        if result.is_ok() || attempt == 20 {
            return result;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

fn section_card(title: &str, content: El) -> El {
    col().w_full().gap(13.).px(19.).py(18.).radius(14.)
        .fill(bg_surface()).border(1., border_subtle())
        .child(text(title.to_owned()).font(style_for_text(title, 16., 570.).lh(22.)).color(text_primary()))
        .child(content)
}

fn field_label(label: &str) -> El {
    text(label.to_owned()).font(style_for_text(label, 13., 460.).lh(18.)).color(text_muted()).wrap()
}

fn pill_badge(label: &str, color: Color) -> El {
    row().px(8.).py(4.).radius(6.).fill(color.alpha(0.08))
        .child(text(label.to_owned()).font(style_for_text(label, 12., 510.).lh(15.)).color(color))
}

fn code_block(content: &str, color: Color) -> El {
    el().w_full().px(14.).py(11.).radius(8.).fill(bg_code())
        .child(text(content.to_owned()).font(style_for_text(content, 13., 420.).lh(19.)).color(color).wrap())
}

fn toggle_row(
    title: &str,
    subtitle: &str,
    checked: bool,
    key: &'static str,
    on_toggle: impl Fn(&mut CompanionState) + 'static,
    k: &Kit,
) -> El {
    row().w_full().py(6.).items_center().justify_between().gap(18.)
        .child(col().grow(1.).shrink().min_w(0.).gap(4.)
            .child(text(title.to_owned()).w_full().wrap()
                .font(style_for_text(title, 14., 510.).lh(19.)).color(text_primary()))
            .child(text(subtitle.to_owned()).w_full().wrap()
                .font(style_for_text(subtitle, 12.5, 420.).lh(18.)).color(text_dim())))
        .child(Switch::new(checked).key(key).label(title).hide_label()
            .track_on_color(Color::srgb(0x0A84FF)).on_toggle(on_toggle).build(k))
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(max.saturating_sub(1)).collect::<String>())
    }
}

/// Display name for a model id, as shown in the model picker (e.g. `GPT-6-Luna`).
fn sidebar_model_name(s: &CompanionState, model_id: &str) -> String {
    if model_id == s.cfg_snapshot.model && !s.cfg_snapshot.provider.is_byok() {
        let listed = s.providers.iter()
            .filter(|p| p.kind == s.cfg_snapshot.provider)
            .flat_map(|p| p.models.iter())
            .find(|m| m.id == model_id)
            .map(|m| m.name.clone())
            .or_else(|| fallback_models(&s.cfg_snapshot.provider).into_iter()
                .find(|m| m.id == model_id).map(|m| m.name));
        if let Some(name) = listed { return name; }
    }
    let listed = s.providers.iter()
        .flat_map(|p| p.models.iter())
        .find(|m| m.id == model_id)
        .map(|m| m.name.clone())
        .or_else(|| ProviderKind::all().iter()
            .flat_map(fallback_models)
            .find(|m| m.id == model_id)
            .map(|m| m.name));
    listed.unwrap_or_else(|| {
        if model_id == s.cfg_snapshot.model {
            s.cfg_snapshot.model_display_name()
        } else {
            model_id.to_string()
        }
    })
}

fn sidebar_model_effort_label(s: &CompanionState) -> String {
    let name = sidebar_model_name(s, &s.cfg_snapshot.model);
    if s.cfg_snapshot.model.contains("orchestrator") || s.cfg_snapshot.provider.is_byok() {
        name
    } else {
        format!("{} · {}", name, i18n::effort_label(s.lang(), s.cfg_snapshot.reasoning_effort))
    }
}

/// Top popup banner for short notices (toasts).
fn toast_banner(s: &CompanionState, compact: bool) -> Option<El> {
    let message = s.toast.as_ref()?;
    let lang = s.lang();
    Some(
        row()
            .pin(Some(0.), Some(if compact { 88. } else { 8. }), Some(0.), None)
            .justify_center()
            .child(
                row()
                    .key("toast-banner")
                    .role("status")
                    .label(message.clone())
                    .px(16.)
                    .py(10.)
                    .radius(12.)
                    .fill(bg_elevated())
                    .border(1., border_strong())
                    .shadow(5., 18., bg_void().alpha(0.45))
                    .child(
                        text(message.clone())
                            .font(ui_style(lang, 13., 460.))
                            .color(text_primary())
                            .truncate(),
                    ),
            ),
    )
}

/// Captures a live key chord when interactive shortcut recording is active.
fn handle_key_capture(s: &mut CompanionState, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    if !s.recording_hotkey {
        return false;
    }
    #[cfg(target_os = "linux")]
    if s.tab == ActiveTab::Models && s.settings_page == 3 && s.jev_key.edit.focused {
        // A shortcut recording left open in Controls must not capture key entry or paste.
        s.recording_hotkey = false;
        return false;
    }
    let lang = s.lang();
    if ev.key == Key::Escape {
        s.recording_hotkey = false;
        s.hotkey_error = None;
        s.toast = Some(tr(lang, "Shortcut recording cancelled").into());
        return true;
    }
    if matches!(ev.key, Key::Modifier { .. }) {
        return true;
    }

    let key_part = match &ev.key {
        Key::Text(t) if t == " " => Some("Space".to_string()),
        Key::Text(t) if t.len() == 1 && t.as_bytes()[0].is_ascii_alphanumeric() => {
            Some(t.to_ascii_uppercase())
        }
        Key::Command(' ') => Some("Space".to_string()),
        Key::Command(c) if c.is_ascii_alphanumeric() => Some(c.to_ascii_uppercase().to_string()),
        Key::Function(n) if (1..=24).contains(n) && *n != 12 => Some(format!("F{}", n)),
        _ => None,
    };

    let Some(key_name) = key_part else {
        s.hotkey_error = Some(tr(lang, if cfg!(target_os = "macos") {
            s.recording_hotkey = false;
            "Couldn’t capture this key. Type the shortcut below, for example Cmd+Shift+K."
        } else {
            "Use Ctrl, Alt, or Shift + Space, letter, digit, or F1–F11"
        }).into());
        return true;
    };

    let mut parts = Vec::new();
    #[cfg(target_os = "macos")]
    if ev.mods.cmd {
        parts.push("Cmd".to_string());
    }
    if ev.mods.ctrl || (ev.mods.cmd && cfg!(not(target_os = "macos"))) {
        parts.push("Ctrl".to_string());
    }
    if ev.mods.alt {
        parts.push("Alt".to_string());
    }
    if ev.mods.shift {
        parts.push("Shift".to_string());
    }
    if parts.is_empty() {
        s.hotkey_error = Some(tr(lang, if cfg!(target_os = "macos") {
            "Hold Cmd, Ctrl, Option or Shift with the key"
        } else {
            "Hold Ctrl, Alt or Shift with the key"
        }).into());
        return true;
    }
    parts.push(key_name);
    let chord = parts.join("+");
    s.apply_recorded_hotkey(chord);
    true
}

/// Handles closes that come from the system, such as Alt+F4, Cmd+W or the taskbar's Close window.
fn handle_close_request(s: &mut CompanionState, _tx: &mut Tx) -> CloseResponse {
    if s.hide_to_tray(crate::notch::tray_ready()) {
        CloseResponse::Defer
    } else {
        CloseResponse::Close
    }
}

/// Applies the executable's embedded BUA PNG icon (`buadive.ico` resource #1) to our Win32 window
/// so the Windows taskbar and Alt-Tab switcher show the crisp BUA Dive logo instead of a generic exe icon.
#[cfg(windows)]
fn apply_window_icon_from_exe() {
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, LoadImageW, SendMessageW, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTCOLOR,
        WM_SETICON,
    };
    unsafe {
        let hwnd = FindWindowW(PCWSTR::null(), w!("BUA Dive")).unwrap_or_default();
        if hwnd.0.is_null() {
            return;
        }
        let Ok(hmod) = GetModuleHandleW(None) else { return };
        let res_id = PCWSTR(1usize as *const u16);
        if let Ok(sm) = LoadImageW(hmod, res_id, IMAGE_ICON, 16, 16, LR_DEFAULTCOLOR) {
            if !sm.is_invalid() {
                let _ = SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_SMALL as usize), LPARAM(sm.0 as isize));
            }
        }
        if let Ok(lg) = LoadImageW(hmod, res_id, IMAGE_ICON, 64, 64, LR_DEFAULTCOLOR) {
            if !lg.is_invalid() {
                let _ = SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_BIG as usize), LPARAM(lg.0 as isize));
            }
        }
    }
}

#[cfg(windows)]
fn windows_supports_acrylic_gpu() -> bool {
    let cpu_only = std::env::var("RUNE_CPU_FIRST")
        .is_ok_and(|v| v.trim().eq_ignore_ascii_case("only"));
    if cpu_only {
        return false;
    }
    let instance = rune::gpu::Instance::new(
        rune::gpu::InstanceDescriptor::new_without_display_handle(),
    );
    rune::gpu::pick::pick_quiet_with_requirement(&instance, None, true, true).is_ok()
}

/// Launches the pure-Rust GPU-rendered Rune Companion App window.
pub fn run_rune_companion(deps: Arc<AppDeps>) {
    // Rune's default fast exit ends the process via TerminateProcess/_exit without returning
    // from `App::run()`, which would skip `updates::finish()`, hotkey cleanup, and instance release.
    rune::orderly_exit();
    let spec = AppSpec::<CompanionState> {
        fonts: companion_fonts(),
        families: FAMILIES,
        ..AppSpec::new(
            "BUA Dive",
            (1140.0, 720.0),
            CompanionState::preview_demo,
            view,
        )
    };

    let titlebar = Titlebar::new(34.0).controls(false);

    let app = App::new(spec)
        .color_scheme(ColorScheme::Dark)
        .titlebar(titlebar)
        .on_key_capture(handle_key_capture)
        .on_close_request(handle_close_request);
    // Keep the workspace opaque. Only the sidebar reveals the system surface.
    // On Windows systems without a qualifying hardware DX12 GPU (such as older pre-DX12 GPUs,
    // Basic Display Adapter, or headless VMs), skip transparent Acrylic so Rune stays on its
    // opaque CPU renderer instead of hitting repeated DX12/WARP surface loss (#217).
    #[cfg(windows)]
    let app = if windows_supports_acrylic_gpu() {
        app.transparent(true).window_backdrop(rune::WindowBackdrop::Acrylic)
    } else {
        tracing::info!(
            "No qualifying hardware DX12 GPU detected (or RUNE_CPU_FIRST=only); using opaque window"
        );
        app
    };
    #[cfg(target_os = "linux")]
    let app = app.transparent(true).window_backdrop(rune::WindowBackdrop::Blur);
    #[cfg(target_os = "macos")]
    let app = app.transparent(true);
    let handle = app.handle();
    {
        // Refresh the companion as startup guards enter and leave, even while idle.
        let startup_handle = handle.clone();
        deps.harness.providers.set_startup_notify(move || {
            crate::notch::wake();
            startup_handle.update(|_, _| {});
        });
    }
    let ready_handle = handle.clone();
    let init_handle = handle.clone();
    let init_deps = Arc::clone(&deps);
    let ready_deps = Arc::clone(&deps);

    app.init(move || CompanionState::from_deps(Arc::clone(&init_deps), Some(init_handle.clone())))
        .on_ready(move |_| {
            #[cfg(windows)]
            apply_window_icon_from_exe();
            if ready_deps.start_in_background && crate::notch::tray_ready() {
                ready_handle.hide();
            }
            #[cfg(unix)]
            crate::notch::attach(ready_handle.clone());
            if !welcome_marker().is_file() {
                let intro = ready_handle.clone();
                ready_deps.runtime.spawn(async move {
                    let start = std::time::Instant::now();
                    loop {
                        let seconds = start.elapsed().as_secs_f32();
                        intro.update(move |s, _| s.intro_seconds = seconds);
                        if seconds >= 1.45 { break; }
                        tokio::time::sleep(Duration::from_millis(16)).await;
                    }
                });
            }
            let updates = ready_handle.clone();
            ready_deps.runtime.spawn(async move {
                loop {
                    updates.update(|s, _| s.check_updates(false));
                    tokio::time::sleep(Duration::from_secs(6 * 60 * 60)).await;
                }
            });
            let vision_mig = ready_handle.clone();
            ready_deps.runtime.spawn(async move {
                if let Ok(true) = crate::install::migrate_legacy_vision_pack_if_current().await {
                    vision_mig.update(|_, _| {});
                }
            });
            // Reconcile external CLI sign-ins as well as browser callbacks after the login terminal exits.
            let auth_handle = ready_handle.clone();
            let auth_deps = Arc::clone(&ready_deps);
            ready_deps.runtime.spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(15)).await;
                    let (tx, outdated) = tokio::sync::oneshot::channel();
                    auth_handle.update(move |s, _| {
                        s.recheck_outdated();
                        let _ = tx.send(s.selected_outdated());
                    });
                    // Only the recheck above may probe a CLI that is known to be outdated.
                    if outdated.await.unwrap_or(true) { continue; }
                    let kind = ProviderKind::Antigravity;
                    let cfg = auth_deps.config.read().clone();
                    if cfg.provider != kind || auth_deps.harness.status().running { continue; }
                    let id = cfg.account_id(&kind);
                    let fresh = buadive_providers::discovery::discover_provider(kind.clone(), false, None).await;
                    if fresh.signed_in.is_none() { continue; }
                    auth_handle.update(move |s, _| {
                        if s.connecting.is_some() || s.live_status.running || s.cfg_snapshot.provider != kind
                            || s.cfg_snapshot.account_id(&kind) != id || s.selected_outdated() { return; }
                        let Some(old) = s.providers.iter_mut().find(|p| p.kind == kind) else { return };
                        if old.signed_in == fresh.signed_in && old.account_email == fresh.account_email {return;}
                        *old = fresh;
                        s.connection_note = None;
                        s.reconfigure_session();
                        if let Some(deps) = &s.deps {
                            let engine = deps.harness.providers.for_account(id);
                            deps.runtime.spawn(async move { engine.disconnect(&kind).await; });
                        }
                        s.trigger_provider_discovery(true);
                    });
                }
            });
            // 1. Initial fast CLI probe + automatic background live model discovery
            let probe_handle = ready_handle.clone();
            let probe_deps = Arc::clone(&ready_deps);
            probe_deps.runtime.spawn(async move {
                let quick = probe_all_providers(false, &[]).await;
                let last = quick.clone();
                probe_handle.update(move |s, _| {
                    if s.discovery_version != 0 { return; }
                    s.set_providers(quick);
                    s.discovering_providers = false;
                });
                let live = probe_all_providers(true, &last).await;
                probe_handle.update(move |s, _| {
                    if s.discovery_version != 0 { return; }
                    s.set_providers(live);
                });
            });

            // 2. Reactive TraceStore event stream -> pushes UI updates immediately (0% idle spin!)
            let trace_handle = ready_handle.clone();
            let trace_deps = Arc::clone(&ready_deps);
            let trace_rt = trace_deps.runtime.clone();
            trace_rt.spawn(async move {
                let mut rx = trace_deps.harness.traces.subscribe();
                while !matches!(rx.recv().await, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                    while rx.try_recv().is_ok() {}
                    trace_handle.update(|s, _| s.sync_from_live());
                }
            });

            // 3. Lightweight heartbeat ONLY while voice/agent is active or Notch requested Companion focus
            let pulse_handle = ready_handle.clone();
            let pulse_deps = Arc::clone(&ready_deps);
            let pulse_rt = pulse_deps.runtime.clone();
            pulse_rt.spawn(async move {
                let mut was_active = false;
                let mut was_running = false;
                let mut voice_state = None;
                #[cfg(target_os = "linux")]
                let mut last_meter = (0u8, String::new(), false, false);
                let notch_visibility = || {
                    let cfg = pulse_deps.config.read();
                    (cfg.hide_notch, cfg.speech_only_notch, cfg.notch_locked, cfg.notch_anchor)
                };
                let mut notch_hidden = notch_visibility();
                loop {
                    tokio::time::sleep(Duration::from_millis(120)).await;
                    if pulse_deps.quit_signal.load(Ordering::SeqCst) {
                        pulse_handle.quit();
                        break;
                    }
                    let running = pulse_deps.harness.status().running;
                    let listening = pulse_deps.voice.is_listening();
                    let open_req = pulse_deps
                        .open_companion_signal
                        .swap(false, Ordering::SeqCst)
                        | pulse_deps.instance.open_requested();

                    if open_req { pulse_handle.open(); }
                    if (running || listening) && !was_active { crate::notch::wake(); }
                    let pulse_voice = pulse_deps.companion_voice();
                    // The status text and load count too: a reload can end in the same state it started in,
                    // and leaving either out left the UI on "Checking speech files…" (#97).
                    let next = (pulse_voice.ready, pulse_voice.listening, pulse_voice.monitoring, pulse_voice.last_error.clone(),
                        pulse_voice.backend_label.clone(), pulse_voice.revision);
                    let voice_changed = voice_state.as_ref() != Some(&next);
                    if voice_changed { crate::notch::wake(); }
                    voice_state = Some(next);
                    // Voice, dragging the notch and its tray menu change these settings.
                    // Without this, the next save here would undo them.
                    let hidden = notch_visibility();
                    if std::mem::replace(&mut notch_hidden, hidden) != hidden {
                        pulse_handle.update(move |s, _| {
                            s.cfg_snapshot.hide_notch = hidden.0;
                            s.cfg_snapshot.speech_only_notch = hidden.1;
                            s.cfg_snapshot.notch_locked = hidden.2;
                            s.cfg_snapshot.notch_anchor = hidden.3;
                        });
                    }
                    #[cfg(target_os = "linux")]
                    let needs_pulse = {
                        // Don't rebuild the companion for silent microphone frames.
                        let meter = ((layout::level(&pulse_voice) * 10.) as u8,
                            pulse_voice.partial_transcript.clone(), listening, running);
                        let changed = meter != last_meter;
                        last_meter = meter;
                        running || was_running || (changed && (listening || was_active))
                    };
                    #[cfg(not(target_os = "linux"))]
                    let needs_pulse = running || listening || was_active;
                    if needs_pulse || open_req || voice_changed {
                        let pulse_deps_status = pulse_deps.harness.status();
                        pulse_handle.update(move |s, _| {
                            s.live_status = pulse_deps_status;
                            // A queued frame must not relight the mic after Stop.
                            if let Some(deps) = &s.deps {
                                s.voice_ui = capture_state(pulse_voice, deps.voice.is_listening());
                            }
                            if !running && was_running { s.sync_from_live(); }
                        });
                    }
                    was_active = running || listening;
                    was_running = running;
                }
            });
        })
        .run();
}

fn preview_runtime(state: CompanionState, size: (f32, f32), scale: f32) -> rune::Runtime<CompanionState> {
    let mut rt = rune::Runtime::new(state, view, size, rune::Env::new(true, scale));
    for font in companion_fonts() {
        rt.add_font(font.to_vec());
    }
    rt.set_font_families(FAMILIES.0, FAMILIES.1);
    rt
}

/// Paint a sample companion window without starting the agent, voice or tray.
pub fn render_headless_snap(out_path: &str, tab: ActiveTab, screen: &str, lang: Option<UiLanguage>) -> anyhow::Result<()> {
    use rune::render::cpu_boot::{CpuPainter, Scene, Target};

    let mut state = CompanionState::preview_demo();
    state.tab = tab;
    if let Some(lang) = lang {
        state.cfg_snapshot.ui_language = lang;
    }
    match screen {
        "paused-tasks" => {
            let run = state.runs.last_mut().expect("preview run");
            run.goal = "Open Calculator".into();
            run.success = None;
            run.total_ms = None;
            run.events.clear();
            run.events.push(buadive_core::TraceEvent::new(
                0, TraceEventKind::RunStarted, "Run started", "Goal: Open Calculator",
            ));
            state.live_status.running = true;
            state.live_status.goal = run.goal.clone();
            state.live_status.last_run_id = Some(run.run_id.clone());
            state.live_status.status_text.clear();
            state.live_status.thinking_text.clear();
            state.live_status.tool_text.clear();
            state.live_status.paused_tasks = vec![
                buadive_agent::PausedTaskStatus::new("Find a Rust tutorial on YouTube"),
                buadive_agent::PausedTaskStatus::new("Draft notes in TextEdit"),
            ];
        }
        "welcome" => state.setup_page = Some(0),
        "setup" => {state.setup_page = Some(1); state.voice_ui.ready = false; state.voice_ui.listening = false;}
        "ready" => state.setup_page = Some(2),
        "fresh" => {
            state.setup_page = Some(2);
            for p in &mut state.providers {p.installed = false; p.signed_in = None;}
        }
        "outdated" | "outdated-model" | "outdated-providers" => {
            for p in state.providers.iter_mut().filter(|p| p.kind != ProviderKind::Claude) {
                let (installed, required, update_command) = if p.kind == ProviderKind::Codex {
                    ("0.1.2504161551", "0.100.0", "npm install -g --prefix /Users/you/.npm-global @openai/codex@latest")
                } else {
                    ("1.5.10", "1.5.28", "/Users/you/.gemini/bin/agy update")
                };
                p.signed_in = None;
                p.outdated = Some(buadive_providers::OutdatedCli {
                    installed: installed.into(), required: required.into(), update_command: update_command.into(),
                });
            }
            if screen == "outdated" {
                state.setup_page = Some(2);
            } else {
                state.tab = ActiveTab::Models;
                state.settings_page = if screen == "outdated-model" { 0 } else { 3 };
                state.cfg_snapshot.provider = ProviderKind::Codex;
            }
        }
        "local-update" => {
            state.preview_local_update = 67;
            state.runs.clear();
            state.live_status.running = false;
            state.voice_ui.listening = false;
            state.voice_ui.partial_transcript.clear();
        }
        "home" => {
            state.runs.clear();
            state.live_status.running = false;
            state.voice_ui.listening = false;
            state.voice_ui.partial_transcript.clear();
        }
        "startup" | "startup-timeline" | "startup-settings" => {
            state.preview_startup = Some(state.cfg_snapshot.provider.clone());
            if screen == "startup" {
                state.runs.clear();
            } else if screen == "startup-settings" {
                state.tab = ActiveTab::Models;
            }
        }
        "home-ultra" => {
            state.runs.clear();
            state.live_status.running = false;
            state.voice_ui.listening = false;
            state.voice_ui.partial_transcript.clear();
            state.cfg_snapshot.provider = ProviderKind::Codex;
            state.cfg_snapshot.model = "gpt-6-luna".into();
            state.cfg_snapshot.set_ultra_fast_mode(true);
        }
        "models-ultra" => {
            state.tab = ActiveTab::Models;
            state.settings_page = 0;
            state.cfg_snapshot.provider = ProviderKind::Codex;
            state.cfg_snapshot.model = "gpt-6-luna".into();
            state.model_edit = TextEdit::new("gpt-6-luna");
            state.cfg_snapshot.set_ultra_fast_mode(true);
        }
        "listening" => {
            state.runs.clear();
            state.live_status.running = false;
            state.voice_ui.listening = true;
        }
        "details" => state.details = true,
        "provider-menu" => { state.tab = ActiveTab::Models; state.provider_picker.open(); }
        "model-menu" => { state.tab = ActiveTab::Models; state.model_picker.open(); }
        "microphone-menu" => {
            state.tab = ActiveTab::Models;
            state.settings_page = 1;
            state.microphone_picker.open();
        }
        "providers" => { state.tab = ActiveTab::Models; state.settings_page = 3; }
        #[cfg(target_os = "linux")]
        "jev" => {
            state.tab = ActiveTab::Models;
            state.settings_page = 3;
            state.jev_key.edit.paste("demo-only-masked-input");
        }
        "add-provider" => {
            state.tab = ActiveTab::Models;
            state.settings_page = 3;
            state.adding_account = Some(ProviderKind::Codex);
            state.account_name = TextEdit::new("Work");
        }
        "accounts" => {
            state.tab = ActiveTab::Models;
            state.settings_page = 3;
            state.cfg_snapshot.add_account(ProviderKind::Codex, "Work", "gpt-6-luna")?;
            if let Some(p) = state.providers.iter_mut().find(|p| p.kind == ProviderKind::Codex) {
                p.signed_in = Some(false);
            }
        }
        "updates" => { state.tab = ActiveTab::Models; state.settings_page = 4; }
        #[cfg(target_os = "macos")]
        "permissions" | "permissions-missing" => {
            state.tab = ActiveTab::Models;
            state.settings_page = 5;
            state.permissions = settings::permissions::Permissions::preview(screen == "permissions");
        }
        "controls" => { state.tab = ActiveTab::Models; state.settings_page = 2; }
        "byok-gemini" => {
            state.tab = ActiveTab::Models;
            state.settings_page = 0;
            state.cfg_snapshot.provider = ProviderKind::GeminiByok;
            state.cfg_snapshot.model = "gemini-helium".into();
            state.model_edit = TextEdit::new("gemini-helium");
            state.add_gemini_keys("demo-only-key-number-one-0000001 demo-only-key-number-two-0000002 demo-only-key-number-three-0003");
        }
        "byok" | "trace-engine" => {
            state.tab = ActiveTab::Models;
            state.settings_page = 0;
            state.cfg_snapshot.provider = ProviderKind::OpenAiByok;
            state.cfg_snapshot.model = "gpt-5.4-mini".into();
            state.model_edit = TextEdit::new("gpt-5.4-mini");
            if screen == "trace-engine" {
                state.live_status.running = false;
                providers::trace_engine::preview_waiting(&mut state);
            }
        }
        "voice" | "voice-ready" | "voice-elevenlabs" => {
            state.tab = ActiveTab::Models;
            state.settings_page = 1;
            state.live_status.running = false;
            #[cfg(all(windows, target_arch = "x86_64"))]
            if screen == "voice-elevenlabs" {
                state.cfg_snapshot.voice.speech_output = SpeechOutput::ElevenLabs;
                state.cfg_snapshot.voice.feedback_mode = buadive_core::VoiceFeedbackMode::Conversational;
                state.elevenlabs_voice_edit = TextEdit::new("demo123456789");
            }
            if screen == "voice-ready" {
                state.cfg_snapshot.voice.wake_on_hey_dive = true;
                state.voice_ui.monitoring = true;
                #[cfg(all(windows, target_arch = "x86_64"))]
                {
                    state.speech_pack = SpeechPack::Ready;
                    state.cfg_snapshot.voice.feedback_mode = buadive_core::VoiceFeedbackMode::Conversational;
                }
            }
        }
        _ => {}
    }
    let w_pt = 1180.0f32;
    let h_pt = 740.0f32;
    let scale = 1.5f32;
    let (w_pt, h_pt, scale) = match std::env::var("BUADIVE_SNAP_SIZE") {
        Ok(value) => {
            let (w, h) = value.split_once('x').ok_or_else(|| anyhow::anyhow!("Expected WIDTHxHEIGHT"))?;
            (w.parse::<u16>()?.clamp(240, 3840) as f32, h.parse::<u16>()?.clamp(200, 2160) as f32, 1.0f32)
        }
        Err(_) => (w_pt, h_pt, scale),
    };
    let mut rt = preview_runtime(state, (w_pt, h_pt), scale);
    rt.frame(0.0);
    rt.frame(0.1);
    let px_w = (w_pt * scale).round() as u32;
    let px_h = (h_pt * scale).round() as u32;
    let stride = px_w as usize * 4;
    let mut bgra = vec![0u8; stride * px_h as usize];
    let mut painter = CpuPainter::new(2);
    {
        let core = rt.core_mut();
        painter.fill_masks(&mut core.text.atlas);
        let scene = Scene::new(
            &core.instances,
            &core.text.atlas,
            &core.images,
            (px_w, px_h),
            core.clear_color(),
        )
        .srgb_blend(core.srgb_blend())
        .fade_stops(core.fade_stops())
        .font_smoothing(core.font_smoothing())
        .spatial_nodes(core.spatial_nodes());
        painter
            .paint(&scene, &mut Target::with_stride(&mut bgra, px_w, px_h, stride))
            .map_err(|e| anyhow::anyhow!("Rune CpuPainter failed: {:?}", e))?;
    }

    // Convert BGRA (premultiplied) -> straight RGBA for FramePixels::to_png()
    let mut rgba = vec![0u8; bgra.len()];
    for (src, dst) in bgra.chunks_exact(4).zip(rgba.chunks_exact_mut(4)) {
        let a = src[3];
        if a == 255 {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = 255;
        } else if a > 0 {
            let af = a as f32 / 255.0;
            dst[0] = ((src[2] as f32 / af).round().clamp(0.0, 255.0)) as u8;
            dst[1] = ((src[1] as f32 / af).round().clamp(0.0, 255.0)) as u8;
            dst[2] = ((src[0] as f32 / af).round().clamp(0.0, 255.0)) as u8;
            dst[3] = a;
        }
    }

    let fp = rune::FramePixels {
        width: px_w,
        height: px_h,
        scale,
        rgba: rgba.into(),
    };
    let png = fp
        .to_png()
        .ok_or_else(|| anyhow::anyhow!("FramePixels::to_png returned None"))?;
    std::fs::write(out_path, png)?;
    Ok(())
}

fn submit_typed_final(hub: &SteeringHub, fin: buadive_voice::steerer::FinalizedSpeech, session: u64) {
    let event = SteerEvent::text_final(fin.full, fin.word_count).in_session(session);
    if fin.text_changed {
        hub.send(event);
    } else {
        hub.try_question(&event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runtime(close_to_tray: bool) -> rune::Runtime<CompanionState> {
        let app = App::new(AppSpec::new(
            "BUA Dive test",
            (1140.0, 720.0),
            CompanionState::preview_demo,
            view,
        ));
        let handle = app.handle();
        app.init(move || {
            let mut state = CompanionState::preview_demo();
            state.app_handle = Some(handle);
            state.cfg_snapshot.close_to_tray = close_to_tray;
            state
        })
        .headless_runtime((1140.0, 720.0), rune::Env::new(true, 1.0))
    }

    #[cfg(unix)]
    #[test]
    fn update_warning_and_prewarming_wait_for_a_supported_version() {
        use std::os::unix::fs::PermissionsExt;
        const ROOT: &str = "BUADIVE_RECHECK_TEST";
        let Some(root) = std::env::var_os(ROOT).map(std::path::PathBuf::from) else {
            // Use a new process so no other tests inherit the fixture PATH.
            let root = std::env::temp_dir().join(format!("buadive-recheck-{}", buadive_core::Uuid::new_v4()));
            std::fs::create_dir(&root).unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "companion::tests::update_warning_and_prewarming_wait_for_a_supported_version"])
                .env("PATH", format!("{}:/usr/bin:/bin", root.display())).env("HOME", &root).env(ROOT, &root)
                .status().unwrap();
            std::fs::remove_dir_all(root).unwrap();
            assert!(status.success());
            return;
        };
        let (cli, version, calls) = (root.join("codex"), root.join("version"), root.join("calls"));
        std::fs::write(&cli, format!("#!/bin/sh\necho \"$*\" >> '{}'\ncat '{}'\n", calls.display(), version.display())).unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();

        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut state = CompanionState::preview_demo();
        state.cfg_snapshot.provider = ProviderKind::Codex;
        // Returns whether prewarming resumed, whether it is blocked, and what the CLI was asked.
        let mut step = |output: &str| {
            std::fs::write(&version, output).unwrap();
            let _ = std::fs::remove_file(&calls);
            let codex = state.providers.iter().find(|p| p.kind == ProviderKind::Codex).unwrap();
            let fresh = rt.block_on(buadive_providers::discover_provider(ProviderKind::Codex, false, codex.outdated.clone()));
            let resumed = state.apply_recheck(fresh);
            (resumed, state.selected_outdated(), std::fs::read_to_string(&calls).unwrap())
        };
        assert_eq!(step("codex-cli 0.99.0"), (false, true, "--version\n".into()));
        assert_eq!(step("updating"), (false, true, "--version\n".into()));
        assert_eq!(step("codex-cli 0.180.0"), (true, false, "--version\nlogin status\n".into()));
        assert_eq!(step("codex-cli 0.180.0"), (false, false, "--version\nlogin status\n".into()));
    }

    fn byok_card() -> rune::Runtime<CompanionState> {
        let mut state = CompanionState::preview_demo();
        state.tab = ActiveTab::Models;
        state.settings_page = 0;
        state.choose_account(ProviderKind::OpenAiByok, None);
        state.openai_url_edit = TextEdit::new("https://a.example/v1");
        state.commit_config(false);
        let mut rt = preview_runtime(state, (1140., 1000.), 1.);
        rt.frame(0.);
        rt
    }

    #[test]
    fn byok_test_result_clears_on_edit_before_the_endpoint_is_saved() {
        let mut rt = byok_card();
        rt.update(|s, _| {
            s.byok_test_status = Some((true, "Connected".into()));
            s.toast = Some("Connected".into());
        });
        rt.frame(0.1);
        rt.click_by_role("textbox", "Custom endpoint");
        rt.key(Key::Command('a').into());
        assert!(rt.state.byok_test_status.is_some());
        rt.paste("https://b.example/v1");
        rt.frame(0.2);
        assert_eq!(rt.state.openai_url_edit.text, "https://b.example/v1");
        assert_eq!(rt.state.cfg_snapshot.api().openai_base_url, "https://a.example/v1");
        assert!(rt.state.byok_test_status.is_none());
        assert!(rt.state.toast.is_none());
        rt.click_by_role("textbox", "Model ID");
        assert_eq!(rt.state.cfg_snapshot.api().openai_base_url, "https://b.example/v1");
    }

    #[test]
    fn byok_test_key_and_model_edits_clear_only_the_test_error() {
        let mut rt = byok_card();
        let failed = |s: &mut CompanionState, _: &mut Tx| {
            s.byok_test_status = Some((false, "Offline".into()));
            s.toast = Some("Saved settings".into());
        };
        rt.update(failed);
        rt.frame(0.1);
        rt.click("byok-access-key");
        rt.paste("replacement");
        rt.frame(0.2);
        assert_eq!(rt.state.openai_key_edit.text, "replacement");
        assert!(rt.state.byok_test_status.is_none());
        assert_eq!(rt.state.toast.as_deref(), Some("Saved settings"));

        rt.update(failed);
        rt.frame(0.3);
        rt.click_by_role("textbox", "Model ID");
        rt.key(Key::Text("x".into()).into());
        rt.frame(0.4);
        assert!(rt.state.byok_test_status.is_none());
    }

    #[test]
    fn byok_test_ignores_late_answers_after_a_preset_or_account_change() {
        let mut rt = byok_card();
        let old = rt.state.begin_byok_test();
        rt.invalidate();
        rt.frame(0.1);
        assert!(rt.find_by_role("button", "Testing…").unwrap().disabled);
        rt.click("byok-preset-OpenRouter");
        rt.frame(0.2);
        assert!(!rt.find_by_role("button", "Test connection").unwrap().disabled);
        let s = &mut rt.state;
        let current = s.begin_byok_test();
        s.toast = Some("Unrelated notice".into());
        s.finish_byok_test(old, Ok("Connected".into()));
        assert_eq!(s.byok_test_id, Some(current));
        assert!(s.byok_test_status.is_none());
        assert_eq!(s.toast.as_deref(), Some("Unrelated notice"));
        s.finish_byok_test(current, Err(anyhow::anyhow!("Offline")));
        assert!(s.byok_test_id.is_none());
        assert_eq!(s.byok_test_status, Some((false, "Offline".into())));
        assert_eq!(s.toast.as_deref(), Some("Offline"));

        let pending = s.begin_byok_test();
        s.use_byok_account(ProviderKind::OpenAiByok, "Work", "other-model", |_| {}).unwrap();
        assert!(s.byok_test_id.is_none());
        let latest = s.begin_byok_test();
        s.finish_byok_test(latest, Ok("Connected".into()));
        s.finish_byok_test(pending, Err(anyhow::anyhow!("Late failure")));
        assert_eq!(s.byok_test_status, Some((true, "Connected".into())));
        assert_eq!(s.toast.as_deref(), Some("Connected"));
    }

    #[test]
    fn deepinfra_and_opencode_go_are_openai_compatible_presets() {
        for (label, host, path) in [
            ("1Endpoint", "1endpoint.dev", "/api/v1"),
            ("DeepInfra", "api.deepinfra.com", "/v1/openai"),
            ("OpenCode Go", "opencode.ai", "/inference/go/openai/v1"),
            ("QuickSilver Pro", "api.quicksilverpro.io", "/v1"),
        ] {
            let url = providers::openai::PRESETS.iter().find(|(l, _)| *l == label).unwrap().1;
            let parsed = reqwest::Url::parse(url).unwrap();
            assert_eq!(parsed.scheme(), "https");
            assert_eq!(parsed.host_str(), Some(host));
            assert_eq!(parsed.path(), path);
        }
        // The already-shipped presets stay untouched.
        assert!(providers::openai::PRESETS.iter().any(|(l, u)| *l == "Groq (Fast)" && u.contains("api.groq.com")));
        assert!(providers::openai::PRESETS.iter().any(|(l, u)| *l == "OpenRouter" && u.contains("openrouter.ai")));
    }

    #[test]
    fn aimlapi_preset_sets_only_the_openai_byok_endpoint() {
        let url = providers::openai::PRESETS.iter().find(|(label, _)| *label == "AI/ML API").unwrap().1;
        let parsed = reqwest::Url::parse(url).unwrap();
        assert_eq!(parsed.scheme(), "https");
        assert_eq!(parsed.host_str(), Some("api.aimlapi.com"));
        assert_eq!(parsed.path(), "/v1");

        let mut state = CompanionState::preview_demo();
        state.tab = ActiveTab::Models;
        state.settings_page = 0;
        state.cfg_snapshot.provider = ProviderKind::OpenAiByok;
        state.model_edit = TextEdit::new("openai/gpt-4.1-mini");
        state.openai_key_edit = TextEdit::new("test-key");
        let mut rt = preview_runtime(state, (1140., 720.), 1.);
        rt.frame(0.);
        assert_eq!(rt.state.cfg_snapshot.byok.openai_base_url, "");

        rt.click("byok-preset-AI/ML API");
        rt.frame(0.1);
        let cfg = &rt.state.cfg_snapshot;
        assert_eq!(cfg.byok.openai_base_url, "https://api.aimlapi.com/v1");
        assert_eq!(cfg.byok.openai_api_key, "test-key");
        assert_eq!(cfg.model, "openai/gpt-4.1-mini");
        assert_eq!(cfg.provider, ProviderKind::OpenAiByok);
    }

    #[test]
    fn gemini_fallback_keys_have_their_own_fields_and_survive_a_round_trip() {
        let mut state = CompanionState::preview_demo();
        state.tab = ActiveTab::Models;
        state.settings_page = 0;
        state.cfg_snapshot.provider = ProviderKind::GeminiByok;
        state.model_edit = TextEdit::new("gemini-helium");
        state.gemini_key_edit = TextEdit::new("key-one");
        state.gemini_fallback_edits[0] = TextEdit::new("key-two, key-three");
        state.gemini_fallback_edits[2] = TextEdit::new(" key-four ");
        let mut rt = preview_runtime(state, (1140., 1200.), 1.);
        rt.frame(0.);
        rt.click("sw-gemini-free-key");
        rt.frame(0.1);
        let api = rt.state.cfg_snapshot.byok.clone();
        assert!(api.gemini_free_key);
        assert_eq!(api.gemini_keys(), ["key-one", "key-two", "key-three", "key-four"]);
        let shown: Vec<String> = (0..=GEMINI_FALLBACKS).map(|i| gemini_key_field(&api, i).text.to_string()).collect();
        assert_eq!(&shown[..5], ["key-one", "key-two", "key-three", "key-four", ""]);

        // More keys than fields are kept, not dropped.
        let many: Vec<String> = (0..13).map(|i| format!("k{i}")).collect();
        let api = buadive_core::config::ByokConfig { gemini_api_key: many.join(","), ..Default::default() };
        assert_eq!(gemini_key_field(&api, GEMINI_FALLBACKS).text.to_string(), "k9,k10,k11,k12");
    }

    #[test]
    fn pasted_gemini_keys_fill_the_fields_in_any_layout() {
        let key = |c: &str| format!("AIzaTest0-_{}", c.repeat(28));
        let (a, b, c, d) = (key("a"), key("b"), key("c"), key("d"));
        let mut state = CompanionState::preview_demo();
        state.cfg_snapshot.provider = ProviderKind::GeminiByok;
        state.gemini_key_edit = TextEdit::new(&a);
        state.add_gemini_keys(&format!("# my keys\r\nGEMINI_API_KEY_FOR_PROJECT_NUMBER=\"{b}\"\r\n{c}, {a}; {d}\n"));
        assert_eq!(state.cfg_snapshot.byok.gemini_keys(), [&a, &b, &c, &d]);
        assert_eq!(state.gemini_key_edit.text.to_string(), a);
        assert_eq!(state.gemini_fallback_edits[2].text.to_string(), d);
        let status = state.byok_test_status.clone().unwrap();
        assert!(status.0 && status.1.contains('3') && !status.1.contains("AIza"), "{status:?}");

        state.add_gemini_keys("nothing useful");
        assert!(!state.byok_test_status.clone().unwrap().0);
        assert_eq!(state.cfg_snapshot.byok.gemini_keys().len(), 4);

        let many: Vec<String> = (10..60).map(|i| format!("AIzaMany{i}{}", "x".repeat(29))).collect();
        state.add_gemini_keys(&many.join("\n"));
        assert!(!state.byok_test_status.clone().unwrap().0);
        assert!(state.cfg_snapshot.byok.gemini_api_key.len() <= GEMINI_KEYS_MAX_CHARS);
    }

    #[test]
    fn martllm_preset_sets_only_the_openai_byok_endpoint() {
        let url = providers::openai::PRESETS
            .iter()
            .find(|(label, _)| *label == "MartLLM")
            .unwrap()
            .1;
        let parsed = reqwest::Url::parse(url).unwrap();
        assert_eq!(parsed.scheme(), "https");
        assert_eq!(parsed.host_str(), Some("api.martllm.com"));
        assert_eq!(parsed.path(), "/v1");

        let mut state = CompanionState::preview_demo();
        state.tab = ActiveTab::Models;
        state.settings_page = 0;
        state.cfg_snapshot.provider = ProviderKind::OpenAiByok;
        state.model_edit = TextEdit::new("google/gemini-3.1-flash-lite");
        state.openai_key_edit = TextEdit::new("test-key");
        let mut rt = preview_runtime(state, (1140., 720.), 1.);
        rt.frame(0.);
        assert_eq!(rt.state.cfg_snapshot.byok.openai_base_url, "");

        rt.click("byok-preset-MartLLM");
        rt.frame(0.1);
        let cfg = &rt.state.cfg_snapshot;
        assert_eq!(cfg.byok.openai_base_url, "https://api.martllm.com/v1");
        assert_eq!(cfg.byok.openai_api_key, "test-key");
        assert_eq!(cfg.model, "google/gemini-3.1-flash-lite");
        assert_eq!(cfg.provider, ProviderKind::OpenAiByok);
    }

    #[test]
    fn aiapi_network_preset_sets_the_endpoint_and_drops_another_services_key() {
        let url = providers::openai::PRESETS
            .iter()
            .find(|(label, _)| *label == "AI API (aiapi.network)")
            .unwrap()
            .1;
        let parsed = reqwest::Url::parse(url).unwrap();
        assert_eq!(parsed.scheme(), "https");
        assert_eq!(parsed.host_str(), Some("api.aiapi.network"));
        assert_eq!(parsed.path(), "/v1");

        let mut state = CompanionState::preview_demo();
        state.tab = ActiveTab::Models;
        state.settings_page = 0;
        state.cfg_snapshot.provider = ProviderKind::OpenAiByok;
        state.model_edit = TextEdit::new("gpt-6.1-terra");
        state.openai_key_edit = TextEdit::new("test-key");
        let mut rt = preview_runtime(state, (1140., 720.), 1.);
        rt.frame(0.);
        assert_eq!(rt.state.cfg_snapshot.byok.openai_base_url, "");

        rt.click("byok-preset-AI API (aiapi.network)");
        rt.frame(0.1);
        let cfg = &rt.state.cfg_snapshot;
        assert_eq!(cfg.byok.openai_base_url, "https://api.aiapi.network/v1");
        assert_eq!(cfg.byok.openai_api_key, "");
        assert_eq!(cfg.model, "gpt-6.1-terra");
        assert_eq!(cfg.provider, ProviderKind::OpenAiByok);

        // Clicking the active preset again keeps the AI API key.
        rt.state.openai_key_edit = TextEdit::new("aiapi-key");
        rt.click("byok-preset-AI API (aiapi.network)");
        rt.frame(0.2);
        assert_eq!(rt.state.cfg_snapshot.byok.openai_api_key, "aiapi-key");
    }

    #[test]
    fn startup_notice_tracks_selection_without_moving_the_prompt() {
        let mut state = CompanionState::preview_demo();
        state.runs.clear();
        state.cfg_snapshot.provider = ProviderKind::Codex;
        state.preview_startup = Some(ProviderKind::Codex);
        let mut rt = preview_runtime(state, (1140., 720.), 1.);
        rt.frame(0.);
        let [x, y, w, h] = rt.find_by_role("status", "Starting Codex CLI").unwrap().rect;
        assert_eq!(x + w, 1140. - 18.);
        assert_eq!(y + h, 720. - 18.);
        let composer = |rt: &rune::Runtime<CompanionState>| {
            rt.elements().iter().find(|e| e.key.as_deref() == Some("composer-frame")).unwrap().rect
        };
        let prompt = composer(&rt);
        assert!(y > prompt[1] + prompt[3]);

        rt.update(|s, _| s.cfg_snapshot.provider = ProviderKind::Antigravity);
        rt.frame(0.1);
        assert!(rt.find("cli-startup").is_none());
        assert_eq!(composer(&rt), prompt);

        rt.click("nav-models");
        rt.update(|s, _| s.preview_startup = Some(ProviderKind::Antigravity));
        rt.frame(0.2);
        assert!(rt.find_by_role("status", "Starting Antigravity CLI").is_ok());
        rt.update(|s, _| s.preview_startup = None);
        rt.frame(0.3);
        assert!(rt.find("cli-startup").is_none());
    }

    #[test]
    fn provider_startup_leaves_the_input_and_speed_controls_clear() {
        for size in [(390., 300.), (600., 390.), (390., 400.), (390., 510.), (800., 500.)] {
            let mut state = CompanionState::preview_demo();
            state.runs.clear();
            state.preview_startup = Some(state.cfg_snapshot.provider.clone());
            let mut rt = preview_runtime(state, size, 1.);
            rt.frame(0.);
            let elements = rt.elements();
            let notice = elements.iter().find(|el| el.key.as_deref() == Some("cli-startup")).unwrap();
            for el in &elements {
                if matches!(el.key.as_deref(), Some("composer-frame" | "home-ultra-fast")) {
                    assert!(el.rect[1] + el.rect[3] <= notice.rect[1], "{size:?} {:?}", el.key);
                }
            }
        }
    }

    #[test]
    fn mute_wins_over_a_late_capture_frame() {
        let mut state = CompanionState::preview_demo();
        state.runs.clear();
        let frame = VoiceUiState {
            ready: true,
            listening: true,
            partial_transcript: "previous phrase".into(),
            rms_level: 0.8,
            waveform: [0.8; 16],
            ..Default::default()
        };
        state.voice_ui = capture_state(frame.clone(), true);
        let mut rt = preview_runtime(state, (1140., 720.), 1.);
        rt.frame(0.);
        assert!(rt.find("voice-level").is_some());
        assert!(rt.find("titlebar-kill-switch").is_some());

        rt.update(move |s, _| s.voice_ui = capture_state(frame, false));
        rt.frame(0.15);
        assert!(!rt.state.voice_ui.listening);
        assert!(rt.state.voice_ui.partial_transcript.is_empty());
        assert_eq!(rt.state.voice_ui.rms_level, 0.);
        assert!(rt.find("voice-level").is_none());
        assert!(rt.find("titlebar-kill-switch").is_none());
        assert!(!capture_state(VoiceUiState::default(), true).listening);
    }

    #[test]
    fn timeline_keeps_history_open_during_live_updates() {
        for size in [(1140., 720.), (390., 700.)] {
            let mut state = CompanionState::preview_demo();
            let history = state.runs[0].sanitized_for_history();
            let mut live = RunTrace::new("Open Calculator", "codex", "gpt-6-luna", "low");
            live.command_count = 1;
            state.live_status.running = true;
            state.live_status.last_run_id = Some(live.run_id.clone());
            state.live_status.goal = live.goal.clone();
            state.sync_runs(vec![history.clone(), live.clone()]);
            assert_eq!(state.selected_run_id.as_ref(), Some(&live.run_id));

            let mut rt = preview_runtime(state, size, 1.);
            rt.frame(0.);
            if size.0 < 800. {
                rt.click("mobile-recent");
                rt.frame(0.1);
            }
            rt.click(&format!("run-{}", history.run_id));
            rt.frame(0.1);
            assert!(rt.find("restored-run-note").is_some());

            let event = buadive_core::TraceEvent::new(1, TraceEventKind::ToolResult, "Calculator", "Opened");
            let event_key = format!("event-{}", event.id);
            live.events.push(event);
            rt.update(|s, _| s.sync_runs(vec![history, live]));
            rt.frame(0.1);
            assert!(rt.find("restored-run-note").is_some());
            assert!(rt.find(&event_key).is_none());

            rt.click_by_role("button", "Back to running task");
            rt.frame(0.1);
            assert!(rt.find(&event_key).is_some());
            assert!(rt.find_by_role("button", "Back to running task").is_err());
        }
    }

    #[test]
    fn timeline_follows_a_new_command_but_not_completion() {
        let mut state = CompanionState::preview_demo();
        let history = state.runs[0].run_id.clone();
        let mut run = RunTrace::new("Open Calculator", "codex", "gpt-6-luna", "low");
        run.command_count = 1;
        state.runs.push(run);
        let mut runs = state.runs.clone();
        runs[1].success = Some(true);
        state.sync_runs(runs.clone());
        assert_eq!(state.selected_run_id.as_ref(), Some(&history));

        // The next command can finish before the next refresh.
        runs[1].command_count += 1;
        state.sync_runs(runs);
        assert_eq!(state.selected_run_id.as_ref(), Some(&state.runs[1].run_id));
    }

    #[test]
    fn paused_tasks_render_with_cancel_buttons_on_the_live_run_only() {
        for size in [(1140., 720.), (390., 700.)] {
            let mut state = CompanionState::preview_demo();
            let run = state.runs.last_mut().unwrap();
            run.success = None;
            state.live_status.running = true;
            state.live_status.last_run_id = Some(run.run_id.clone());
            state.live_status.paused_tasks = vec![
                buadive_agent::PausedTaskStatus::new("A long paused task title ".repeat(12)),
                buadive_agent::PausedTaskStatus::new("An older paused task"),
            ];
            let key = format!("cancel-paused-{}", state.live_status.paused_tasks[0].id);
            let older_key = format!("cancel-paused-{}", state.live_status.paused_tasks[1].id);

            let mut rt = preview_runtime(state, size, 1.);
            rt.frame(0.);
            let elements = rt.elements();
            let bounds = |key: &str| {
                elements.iter().find(|e| e.key.as_deref() == Some(key)).unwrap().rect
            };
            let [x, y, w, h] = bounds(&key);
            assert!(x >= 0. && x + w <= size.0);
            assert!(y + h <= bounds(&older_key)[1]);
            assert!(bounds(&older_key)[1] < bounds("composer-frame")[1]);

            rt.update(|s, _| s.live_status.last_run_id = Some("another-run".into()));
            rt.frame(0.);
            assert!(rt.find(&key).is_none());

            rt.update(|s, _| {
                s.live_status.last_run_id = s.runs.last().map(|r| r.run_id.clone());
                s.live_status.running = false;
            });
            rt.frame(0.);
            assert!(rt.find(&key).is_none());
        }
    }

    #[test]
    fn sidebar_spans_the_window_and_leaves_the_caption_buttons_clear() {
        let mut rt = preview_runtime(CompanionState::preview_demo(), (1140., 720.), 1.);
        rt.frame(0.);
        let elements = rt.elements();
        let bounds = |key| elements.iter().find(|e| e.key.as_deref() == Some(key)).unwrap().rect;
        assert_eq!(bounds("sidebar"), [0., 0., layout::SIDEBAR, 720.]);
        assert_eq!(bounds("custom-titlebar")[0], layout::SIDEBAR);
        #[cfg(target_os = "macos")]
        {
            let height = bounds("custom-titlebar")[3];
            assert_eq!(bounds("sidebar-titlebar")[3], height);
            assert_eq!(bounds("sidebar-brand")[1], height);
            let draggable = |x, y| rt.core().primary_target(x, y)
                .is_some_and(|target| rt.core().bare_drag_region(target));
            for x in [120., layout::SIDEBAR - 1., layout::SIDEBAR + 12.] {
                for y in [1., 17., height - 1.] {
                    assert!(draggable(x, y), "expected draggable strip at ({x}, {y})");
                }
                assert!(!draggable(x, height + 1.));
            }
            assert!(!draggable(120., 62.));
            for key in ["win-close", "win-min", "win-max"] {
                assert!(rt.find(key).is_some());
            }
        }
        assert!(bounds("win-close")[0] > 1080.);
        rt.click("new-session-btn");
        assert!(rt.find("home").is_some());
        assert_eq!(rt.state.runs.len(), 1);
        rt.click("nav-timeline");
        assert!(rt.find("details").is_some());
        rt.click("details");
        assert!(rt.state.details);
    }

    #[test]
    fn typing_spaces_keeps_the_draft_local_by_default() {
        let mut state = CompanionState::preview_demo();
        state.goal_edit = TextEdit::new("open the document ");
        state.handle_goal_changed();
        assert!(!state.text_steerer.has_started());
        assert_eq!(state.goal_edit.text, "open the document ");
        state.cfg_snapshot.live_word_steer = true;
        state.handle_goal_changed();
        assert!(state.text_steerer.has_started());
    }

    #[test]
    fn home_arrow_stays_centered_and_submits_by_accessible_name() {
        for size in [(1140., 720.), (390., 700.)] {
            let mut state = CompanionState::preview_demo();
            state.runs.clear();
            state.voice_ui.listening = false;
            state.goal_edit = TextEdit::new("Open calculator");
            let mut rt = preview_runtime(state, size, 1.);
            rt.frame(0.);
            let elements = rt.elements();
            let bounds = |key| elements.iter().find(|e| e.key.as_deref() == Some(key)).unwrap().rect;
            let [x, y, w, h] = bounds("composer-frame");
            let [bx, by, bw, bh] = bounds("btn-run");
            assert_eq!(bw, bh);
            assert_eq!(by - y, x + w - bx - bw);
            assert_eq!(by - y, y + h - by - bh);
            rt.click_by_role("button", "Run");
            assert!(rt.state.goal_edit.text.is_empty());
        }
    }

    #[test]
    fn compact_navigation_can_open_recent_tasks_and_return_to_settings() {
        let mut rt = preview_runtime(CompanionState::preview_demo(), (390., 700.), 1.);
        rt.frame(0.);
        assert!(rt.find("sidebar").is_none());
        rt.click("mobile-recent");
        assert!(rt.state.menu_open);
        rt.click("sidebar-model");
        assert!(!rt.state.menu_open);
        assert_eq!(rt.state.tab, ActiveTab::Models);
        rt.click("settings-page-1");
        assert_eq!(rt.state.settings_page, 1);
        rt.click("mobile-timeline");
        assert!(rt.find("composer-frame").is_some());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn permissions_page_offers_fixes_only_for_missing_access() {
        for (allowed, size) in [(true, (1140., 720.)), (false, (1140., 720.)), (false, (390., 700.))] {
            let mut state = CompanionState::preview_demo();
            state.tab = ActiveTab::Models;
            state.permissions = settings::permissions::Permissions::preview(allowed);
            let mut rt = preview_runtime(state, size, 1.);
            rt.frame(0.);
            rt.click("settings-page-5");
            rt.frame(0.1);
            assert!(rt.find("permission-ScreenCapture").is_some());
            assert_eq!(rt.find("permission-reset-ScreenCapture").is_some(), !allowed);
            assert_eq!(rt.find("permission-open-ScreenCapture").is_some(), !allowed);
            assert!(rt.find("permission-reset-Accessibility").is_none());
        }
    }

    #[test]
    fn typed_shortcut_normalizes_mac_symbols_and_spaces() {
        let mut s = CompanionState::preview_demo();
        for (typed, expected) in [("Command + Option + K", "Cmd+Alt+K"),
            ("\u{2318}+\u{21e7}+K", "Cmd+Shift+K"), ("⌘⇧K", "Cmd+Shift+K"), (" Ctrl + Alt + Space ", "Ctrl+Alt+Space")] {
            s.hotkey_edit = TextEdit::new(typed);
            s.apply_typed_hotkey();
            assert_eq!(s.cfg_snapshot.hotkeys.toggle_notch, expected);
            assert_eq!(s.hotkey_edit.text, expected);
        }
    }

    fn scroll_voice_control_into_view(rt: &mut rune::Runtime<CompanionState>, role: &str, name: &str) {
        let [_, y, _, height] = rt.find_by_role(role, name).unwrap().rect;
        let viewport = rt.elements().into_iter()
            .find(|element| element.key.as_deref() == Some("settings-content-1"))
            .expect("missing Voice settings scroll viewport");
        let [left, top, width, viewport_height] = viewport.rect;
        if y + height > top + viewport_height {
            let center = top + viewport_height / 2.;
            rt.wheel(left + width / 2., center, center - (y + height / 2.));
            rt.frame(0.25);
        }
    }

    #[test]
    fn welcome_switches_to_an_already_signed_in_provider() {
        let mut state = CompanionState::preview_demo();
        state.setup_page = Some(2);
        let cfg = &mut state.cfg_snapshot;
        cfg.add_account(ProviderKind::Codex, "Work", "saved-codex-model").unwrap();
        let work = cfg.account_id(&ProviderKind::Codex).unwrap();
        cfg.select_account(ProviderKind::Antigravity, None, "gemini-helium");
        let mut rt = preview_runtime(state, (1140., 720.), 1.);
        rt.frame(0.);

        assert_eq!(rt.state.cfg_snapshot.provider, ProviderKind::Antigravity);
        assert!(rt.find_by_role("button", "Signed in  ·  Antigravity").unwrap().disabled);
        assert!(!rt.find_by_role("button", "Use provider  ·  Codex").unwrap().disabled);
        rt.click("welcome-codex");
        rt.frame(0.1);

        let cfg = &rt.state.cfg_snapshot;
        assert_eq!(cfg.provider, ProviderKind::Codex);
        assert_eq!(cfg.account_id(&ProviderKind::Codex), Some(work));
        assert_eq!(cfg.model, "saved-codex-model");
        assert_eq!(rt.state.setup_page, Some(2));
        assert!(rt.find_by_role("button", "Signed in  ·  Codex").unwrap().disabled);
        assert!(!rt.find_by_role("button", "Use provider  ·  Antigravity").unwrap().disabled);

        rt.state.discovering_providers = true;
        rt.invalidate();
        rt.frame(0.1);
        assert!(rt.find_by_role("button", "Use provider  ·  Antigravity").unwrap().disabled);
    }

    #[test]
    fn provider_model_and_microphone_menus_open_above_settings() {
        for (label, page) in [
            ("Provider", 0),
            ("Model", 0),
            ("Input device", 1),
            ("Legacy models", 1),
        ] {
            let mut state = CompanionState::preview_demo();
            state.tab = ActiveTab::Models;
            state.settings_page = page;
            let mut rt = preview_runtime(state, (1140., 720.), 1.);
            rt.frame(0.);
            if page == 1 {
                scroll_voice_control_into_view(&mut rt, "combobox", label);
            }
            rt.click_by_role("combobox", label);
            rt.frame(0.25);
            assert!(rt.elements().iter().any(|e| e.role == "listbox"), "{label}");
            assert!(rt.elements().iter().any(|e| e.role == "option"), "{label}");
        }
    }

    #[test]
    fn voice_settings_keep_the_speech_banner_until_installation_finishes() {
        for size in [(1140., 720.), (390., 700.)] {
            let mut state = CompanionState::preview_demo();
            state.tab = ActiveTab::Models;
            state.speech_model = SpeechModel::Moonshine;
            state.speech_installed = false;
            let mut rt = preview_runtime(state, size, 1.);
            rt.frame(0.);
            assert!(rt.find("banner-install-speech").is_some());
            rt.click("settings-page-1");
            rt.frame(0.1);
            assert_eq!(rt.state.settings_page, 1);
            assert!(rt.find("banner-install-speech").is_some());

            rt.state.installing = Some(42);
            rt.invalidate();
            rt.frame(0.1);
            assert!(rt.find("speech-model-banner").is_some());
            assert!(rt.find("banner-install-speech").is_none());

            rt.state.installing = None;
            rt.state.speech_installed = true;
            rt.invalidate();
            rt.frame(0.1);
            assert!(rt.find("speech-model-banner").is_none());
        }
    }

    #[test]
    fn enter_after_live_typing_answers_once_and_does_not_repeat_commands() {
        let hub = SteeringHub::new();
        let mut rx = hub.subscribe();
        let (tx, replies) = std::sync::mpsc::channel();
        hub.set_question_handler(Some(std::sync::Arc::new(move |ev| {
            if !buadive_core::steer::task_question(&ev.text) { return false; }
            if ev.is_final { tx.send(ev.text.clone()).unwrap(); }
            true
        })));
        let mut steerer = IncrementalWordSteerer::new(3);
        for text in ["What changed here?", "Open the document."] {
            let SteerDecision::EmitPartial { full, delta, word_count, .. } = steerer.on_partial(text, true)
                else { panic!("expected a completed partial for {text}") };
            hub.send(SteerEvent::text_partial(full, delta, word_count));
            let fin = steerer.finalize_utterance(text).unwrap();
            assert!(!fin.text_changed);
            submit_typed_final(&hub, fin, 1);
        }
        assert_eq!(replies.try_recv().unwrap(), "What changed here?");
        assert!(replies.try_recv().is_err());
        assert_eq!(rx.try_recv().unwrap().text, "Open the document.");
        assert!(rx.is_empty());
    }

    #[test]
    fn notch_sliders_adjust_size_and_text_independently() {
        let mut state = CompanionState::preview_demo();
        state.tab = ActiveTab::Models;
        state.settings_page = 2;
        state.cfg_snapshot.overlay_scale.size_percent = 100;
        state.cfg_snapshot.overlay_scale.text_percent = 100;
        let mut rt = preview_runtime(state, (1140., 900.), 1.);
        rt.frame(0.);
        rt.click("notch-size");
        assert_eq!(rt.state.cfg_snapshot.overlay_scale.size_percent, 125);
        assert_eq!(rt.state.cfg_snapshot.overlay_scale.text_percent, 100);
        rt.frame(0.3);
        rt.click("notch-text");
        assert!(rt.state.cfg_snapshot.overlay_scale.text_percent > 100);
        assert_eq!(rt.state.cfg_snapshot.overlay_scale.size_percent, 125);
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn notch_lock_and_reset_change_only_the_notch_position() {
        let mut state = CompanionState::preview_demo();
        state.tab = ActiveTab::Models;
        state.settings_page = 2;
        state.cfg_snapshot.notch_locked = false;
        state.cfg_snapshot.notch_anchor = None;
        let mut rt = preview_runtime(state, (1140., 1400.), 1.);
        rt.frame(0.);
        assert!(rt.find("btn-reset-notch").is_none(), "nothing to reset before a drag");
        rt.click("sw-lock-notch");
        assert!(rt.state.cfg_snapshot.notch_locked);
        rt.frame(0.3);
        rt.click("sw-lock-notch");
        assert!(!rt.state.cfg_snapshot.notch_locked);

        rt.state.cfg_snapshot.notch_anchor = Some((400, 700));
        rt.invalidate();
        rt.frame(0.6);
        rt.click("btn-reset-notch");
        assert_eq!(rt.state.cfg_snapshot.notch_anchor, None);
        assert!(!rt.state.cfg_snapshot.notch_locked);

        // Choosing an edge also puts a dragged notch back on it.
        rt.state.cfg_snapshot.notch_anchor = Some((400, 700));
        let bottom = rt.state.cfg_snapshot.bottom_notch;
        rt.invalidate();
        rt.frame(0.9);
        rt.click("sw-bottom-notch");
        assert_eq!(rt.state.cfg_snapshot.bottom_notch, !bottom);
        assert_eq!(rt.state.cfg_snapshot.notch_anchor, None);
    }

    #[test]
    fn wake_and_pointer_settings_are_independent_of_reading_aloud() {
        let mut state = CompanionState::preview_demo();
        state.tab = ActiveTab::Models;
        state.settings_page = 1;
        state.cfg_snapshot.voice.always_listening = true;
        let mut rt = preview_runtime(state, (1140., 1180.), 1.);
        rt.frame(0.);
        rt.click("sw-wake");
        assert!(rt.state.cfg_snapshot.voice.wake_on_hey_dive);
        assert!(!rt.state.cfg_snapshot.voice.always_listening);
        rt.frame(0.3);
        rt.click("sw-pointer-context");
        assert!(!rt.state.cfg_snapshot.pointer_context);
        rt.frame(0.3);
        rt.click("sw-always-listen");
        assert!(rt.state.cfg_snapshot.voice.always_listening);
        assert!(!rt.state.cfg_snapshot.voice.wake_on_hey_dive);
        #[cfg(all(windows, target_arch = "x86_64"))]
        {
            use buadive_core::VoiceFeedbackMode::{Conversational, Silent};
            assert!(rt.find("install-piper").is_some());
            assert!(rt.find("sw-read-hebrew").is_none());
            rt.update(|s, _| s.hebrew_voice = true);
            rt.frame(0.3);
            rt.click("sw-read-hebrew");
            assert_eq!(rt.state.cfg_snapshot.voice.feedback_mode, Conversational);
            rt.frame(0.3);
            rt.click("sw-read-hebrew");
            assert_eq!(rt.state.cfg_snapshot.voice.feedback_mode, Silent);
            rt.update(|s, _| s.speech_pack = SpeechPack::Ready);
            rt.frame(0.3);
            rt.click("sw-read-replies");
            assert_eq!(rt.state.cfg_snapshot.voice.feedback_mode, Conversational);
            rt.frame(0.3);
            rt.click("sw-read-replies");
            assert_eq!(rt.state.cfg_snapshot.voice.feedback_mode, Silent);
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            use buadive_core::VoiceFeedbackMode::{Conversational, Silent};
            rt.frame(0.3);
            rt.click("sw-read-replies");
            #[cfg(target_os = "linux")]
            if !crate::tts::installed() {
                assert_eq!(rt.state.cfg_snapshot.voice.feedback_mode, Silent);
                assert!(rt.state.toast.as_deref().unwrap().contains("Kokoro"));
                // Simulate loading a saved speech setting without installing model files.
                rt.state.cfg_snapshot.voice.feedback_mode = Conversational;
            }
            assert_eq!(rt.state.cfg_snapshot.voice.feedback_mode, Conversational);
            #[cfg(target_os = "macos")]
            {
                assert!(!rt.state.cfg_snapshot.voice.narrates_task_execution());
                rt.frame(0.3);
                rt.click("sw-narrate-tasks");
                assert!(rt.state.cfg_snapshot.voice.narrates_task_execution());
                assert_eq!(rt.state.cfg_snapshot.voice.feedback_mode, Conversational);
                rt.frame(0.3);
                rt.click("sw-read-replies");
                assert_eq!(rt.state.cfg_snapshot.voice.feedback_mode, Silent);
                assert!(rt.state.cfg_snapshot.voice.narrates_task_execution());
                assert_eq!(rt.state.cfg_snapshot.voice.speech_guard_mode(), Conversational);
                rt.frame(0.3);
                rt.click("sw-narrate-tasks");
                assert_eq!(rt.state.cfg_snapshot.voice.speech_guard_mode(), Silent);
            }
            #[cfg(target_os = "linux")]
            {
                assert!(!rt.state.cfg_snapshot.voice.codex_task_replies);
                rt.frame(0.3);
                rt.click("sw-codex-task-replies");
                assert!(rt.state.cfg_snapshot.voice.codex_task_replies);
                rt.frame(0.3);
                rt.click("sw-read-replies");
                assert_eq!(rt.state.cfg_snapshot.voice.feedback_mode, Silent);
                assert!(!rt.state.cfg_snapshot.voice.codex_task_replies);
            }
        }
    }

    #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
    #[test]
    fn speaking_speed_and_volume_appear_once_replies_are_read() {
        let mut state = CompanionState::preview_demo();
        state.tab = ActiveTab::Models;
        state.settings_page = 1;
        let mut rt = preview_runtime(state, (1140., 1600.), 1.);
        rt.frame(0.);
        assert!(rt.find("seg-speech-volume").is_none());
        rt.update(|s, _| s.cfg_snapshot.voice.feedback_mode = buadive_core::VoiceFeedbackMode::Conversational);
        rt.frame(0.3);
        rt.try_click_by_role_in("seg-speech-speed", "radio", "1.5×").unwrap();
        rt.frame(0.3);
        rt.try_click_by_role_in("seg-speech-volume", "radio", "50%").unwrap();
        assert_eq!((rt.state.cfg_snapshot.voice.speech_speed, rt.state.cfg_snapshot.voice.speech_volume), (150, 50));
    }

    #[cfg(any(target_os = "linux", target_os = "macos", all(windows, target_arch = "x86_64")))]
    #[test]
    fn speech_voice_picker_appears_once_replies_are_read_and_persists_choice() {
        let mut state = CompanionState::preview_demo();
        state.tab = ActiveTab::Models;
        state.settings_page = 1;
        state.speech_voices = vec![
            ("am_michael".into(), "Michael (en-US)".into()),
            ("voice-two".into(), "Voice Two (en-GB)".into()),
        ];
        #[cfg(all(windows, target_arch = "x86_64"))]
        {
            state.speech_pack = SpeechPack::Ready;
        }
        let mut rt = preview_runtime(state, (1140., 1800.), 1.);
        rt.frame(0.);
        assert!(rt.find("speech-voice-picker").is_none());
        rt.update(|s, _| s.cfg_snapshot.voice.feedback_mode = buadive_core::VoiceFeedbackMode::Conversational);
        rt.frame(0.3);
        rt.click_by_role("combobox", "Voice");
        rt.frame(0.25);
        rt.click_by_role("option", "Voice Two (en-GB)");
        rt.frame(0.25);
        assert_eq!(rt.state.cfg_snapshot.voice.selected_speech_voice(), Some("voice-two"));

        #[cfg(all(windows, target_arch = "x86_64"))]
        {
            // Without Piper installed, turning on a Windows voice selects the first installed voice.
            let mut win_state = CompanionState::preview_demo();
            win_state.tab = ActiveTab::Models;
            win_state.settings_page = 1;
            win_state.speech_voices = vec![("win-default".into(), "Microsoft David (en-US)".into())];
            let mut win_rt = preview_runtime(win_state, (1140., 1600.), 1.);
            win_rt.frame(0.);
            win_rt.click("sw-read-windows");
            win_rt.frame(0.25);
            assert_eq!(
                win_rt.state.cfg_snapshot.voice.feedback_mode,
                buadive_core::VoiceFeedbackMode::Conversational
            );
            assert_eq!(
                win_rt.state.cfg_snapshot.voice.selected_speech_voice(),
                Some("win-default")
            );
        }
    }

    #[test]
    fn custom_stt_api_backend_toggles_cleanly_in_voice_settings() {
        let mut state = CompanionState::preview_demo();
        state.tab = ActiveTab::Models;
        state.settings_page = 1;
        let mut rt = preview_runtime(state, (1140., 1600.), 1.);
        rt.frame(0.);

        assert_eq!(rt.state.cfg_snapshot.voice.stt_backend, SttBackend::Local);
        assert!(rt.find("seg-speech-model").is_some());
        assert!(rt.find("custom-stt-endpoint").is_none());

        rt.try_click_by_role_in("seg-stt-backend", "radio", "Custom API").unwrap();
        rt.frame(0.3);
        assert_eq!(rt.state.cfg_snapshot.voice.stt_backend, SttBackend::CustomApi);
        assert!(rt.find("seg-speech-model").is_none());
        assert!(rt.find("custom-stt-endpoint").is_some());
        assert!(rt.find("custom-stt-model").is_some());
        assert!(rt.find("btn-test-custom-stt").is_some());

        rt.try_click_by_role_in("seg-stt-backend", "radio", "Local").unwrap();
        rt.frame(0.3);
        assert_eq!(rt.state.cfg_snapshot.voice.stt_backend, SttBackend::Local);
        assert!(rt.find("seg-speech-model").is_some());
        assert!(rt.find("custom-stt-endpoint").is_none());
    }

    #[test]
    fn voice_tab_shows_model_names_with_languages_and_retires_moonshine_to_legacy_dropdown() {
        let mut state = CompanionState::preview_demo();
        state.tab = ActiveTab::Models;
        state.settings_page = 1;
        let mut rt = preview_runtime(state, (1140., 720.), 1.);
        rt.frame(0.);
        assert_eq!(rt.state.speech_model, SpeechModel::Cohere2Nano);
        // Primary buttons show exact model names + bracketed languages; Moonshine is retired from primary chips.
        for model in SpeechModel::PRIMARY {
            assert!(
                rt.find(&format!("speech-{}", model.file_name())).is_some(),
                "missing primary chip for {}",
                model.display_name()
            );
        }
        assert!(
            rt.find(&format!("speech-{}", SpeechModel::Moonshine.file_name())).is_none(),
            "Moonshine must be retired out of primary chips into Legacy models dropdown"
        );
        // Selecting Moonshine via the Legacy models dropdown still works cleanly.
        scroll_voice_control_into_view(&mut rt, "combobox", "Legacy models");
        rt.click_by_role("combobox", "Legacy models");
        rt.frame(0.25);
        rt.click_by_role("option", "Moonshine Medium (English) · Retired");
        rt.frame(0.1);
        assert_eq!(rt.state.speech_model, SpeechModel::Moonshine);
        // Selecting a model changes the speech banner and can move the controls below the viewport.
        let name = welcome::speech_label(UiLanguage::English, SpeechModel::Cohere2Nano);
        scroll_voice_control_into_view(&mut rt, "button", name);
        rt.click_by_role("button", name);
        assert_eq!(rt.state.speech_model, SpeechModel::Cohere2Nano);
    }

    #[test]
    fn qwen3_asr_chip_advertises_chinese_and_fits_voice_settings() {
        assert_eq!(
            welcome::speech_label(UiLanguage::English, SpeechModel::Qwen3Asr),
            "Qwen3-ASR (Chinese, Indonesian + English)"
        );
        assert_eq!(
            welcome::speech_help(UiLanguage::English, SpeechModel::Qwen3Asr),
            "Chinese, Indonesian + English, runs locally"
        );
        for size in [(1140., 720.), (390., 1000.)] {
            let mut state = CompanionState::preview_demo();
            state.tab = ActiveTab::Models;
            state.settings_page = 1;
            let mut rt = preview_runtime(state, size, 1.);
            rt.frame(0.);
            let qwen_key = format!("speech-{}", SpeechModel::Qwen3Asr.file_name());
            let chip = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(qwen_key.as_str()))
                .expect("missing Qwen3-ASR speech chip");
            assert!(
                chip.rect[2] > 0. && chip.rect[0] >= 0. && chip.rect[0] + chip.rect[2] <= size.0,
                "Qwen3-ASR chip overflows window {size:?}: {:?}",
                chip.rect
            );
            let name = "Qwen3-ASR (Chinese, Indonesian + English)";
            scroll_voice_control_into_view(&mut rt, "button", name);
            rt.click_by_role("button", name);
            assert_eq!(rt.state.speech_model, SpeechModel::Qwen3Asr);
        }
    }

    #[test]
    fn custom_speech_models_can_be_picked_and_removed_from_voice_settings() {
        let path = std::env::temp_dir().join(format!(
            "buadive-custom-ui-{}.gguf",
            buadive_core::Uuid::new_v4()
        ));
        std::fs::write(&path, b"GGUF").unwrap();
        let make_state = || {
            let mut state = CompanionState::preview_demo();
            state.tab = ActiveTab::Models;
            state.settings_page = 1;
            let model = buadive_core::CustomSpeechModel {
                id: "whisper-tiny-abc".into(),
                display_name: "Whisper Tiny".into(),
                repo: "handy-computer/whisper-tiny-gguf".into(),
                revision: "abc1234567890".into(),
                file: "whisper-tiny-Q8_0.gguf".into(),
                path: path.to_string_lossy().into_owned(),
                size: 46 * 1024 * 1024,
                sha256: None,
                arch: "whisper".into(),
                variant: "tiny".into(),
                languages: vec!["en".into(), "fr".into(), "fa".into()],
                language: None,
                supports_language_detect: true,
                supports_streaming: false,
                max_audio_ms: 0,
                added_at: 1,
            };
            state.cfg_snapshot.voice.custom_speech_models.push(model.clone());
            state.cfg_snapshot.voice.stt_model_path = model.path.clone();
            state.active_custom_speech = Some(model.id.clone());
            state.custom_speech_listing = Some(crate::install::custom::HfModelListing {
                repo: model.repo.clone(),
                revision: model.revision.clone(),
                name: "handy-computer/whisper-tiny-gguf".into(),
                gated: false,
                files: vec![
                    crate::install::custom::HfModelFile {
                        path: "whisper-tiny-Q4_K_M.gguf".into(),
                        size: 30 * 1024 * 1024,
                        sha256: None,
                        label: "Q4_K_M".into(),
                        recommended: false,
                    },
                    crate::install::custom::HfModelFile {
                        path: "whisper-tiny-Q8_0.gguf".into(),
                        size: 46 * 1024 * 1024,
                        sha256: None,
                        label: "Q8_0".into(),
                        recommended: true,
                    },
                ],
            });
            state.custom_speech_selected = Some("whisper-tiny-Q8_0.gguf".into());
            state
        };
        for size in [(1140., 1800.), (390., 2800.)] {
            let mut rt = preview_runtime(make_state(), size, 1.);
            rt.frame(0.);
            assert!(rt.find("custom-speech-link").is_some());
            assert!(rt.find("btn-check-custom-speech").is_some());
            assert!(rt.find("btn-download-custom-speech").is_some());
            assert!(rt.find("custom-speech-file-0").is_some());
            assert!(rt.find("custom-model-whisper-tiny-abc").is_some());
            assert!(rt.find("custom-language-picker-trigger").is_some());

            rt.click("custom-speech-file-0");
            assert_eq!(
                rt.state.custom_speech_selected.as_deref(),
                Some("whisper-tiny-Q4_K_M.gguf")
            );

            rt.click_by_role("combobox", "Speech language");
            rt.frame(0.25);
            rt.click_by_role("option", "French (fr)");
            rt.frame(0.1);
            assert_eq!(
                rt.state.cfg_snapshot.voice.custom_speech_models[0].language.as_deref(),
                Some("fr")
            );

            rt.click("remove-custom-whisper-tiny-abc");
            assert!(rt.state.cfg_snapshot.voice.custom_speech_models.is_empty());
            assert!(rt.state.active_custom_speech.is_none());
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn closing_only_hides_to_tray_when_enabled_and_recoverable() {
        assert!(runtime(true).state.hide_to_tray(true));
        assert!(!runtime(false).state.hide_to_tray(true), "off by default: close still quits");
        assert!(!runtime(true).state.hide_to_tray(false), "never hide without a tray icon to return from");

        let mut detached = CompanionState::preview_demo();
        detached.cfg_snapshot.close_to_tray = true;
        assert!(!detached.hide_to_tray(true), "nothing to hide without a window");
    }

    #[test]
    fn ultra_fast_mode_toggles_from_compact_home_sidebar_and_settings() {
        let mut state = CompanionState::preview_demo();
        state.runs.clear();
        let mut rt = preview_runtime(state, (1140., 720.), 1.);
        rt.frame(0.);
        assert!(!rt.state.cfg_snapshot.ultra_fast_mode);
        assert!(rt.find("home-ultra-fast").is_none());
        rt.click("sidebar-ultra-fast");
        assert!(rt.state.cfg_snapshot.ultra_fast_mode);
        assert!(rt.state.cfg_snapshot.realtime_mode);
        assert!(rt.state.cfg_snapshot.local_reflex_enabled);
        assert!(rt.state.cfg_snapshot.onejev_enabled);

        rt.click("sidebar-ultra-fast");
        assert!(!rt.state.cfg_snapshot.ultra_fast_mode);

        rt.click("nav-models");
        rt.frame(0.);
        let mut compact = CompanionState::preview_demo();
        compact.runs.clear();
        let mut small = preview_runtime(compact, (390., 700.), 1.);
        small.frame(0.);
        assert!(small.find("sidebar-ultra-fast").is_none());
        small.click("home-ultra-fast");
        assert!(small.state.cfg_snapshot.ultra_fast_mode);

        assert!(rt.find("ultra-fast-settings").is_some());
        rt.click("sw-ultra-fast");
        assert!(rt.state.cfg_snapshot.ultra_fast_mode);
    }

    #[test]
    fn system_close_request_quits_when_the_tray_icon_is_missing() {
        // No notch thread runs in tests, so there is no tray icon.
        let mut rt = runtime(true);
        let mut response = CloseResponse::Defer;
        rt.update(|s, tx| response = handle_close_request(s, tx));
        assert_eq!(response, CloseResponse::Close);
    }

    #[test]
    fn sidebar_shows_v5_brand_and_feedback_button_below_model_selection() {
        assert_eq!(APP_SHORT_VERSION, "v7.0");
        assert_eq!(FEEDBACK_FORM_URL, "https://forms.gle/5bHhbgA2NSRwJCUM9");
        let mut rt = preview_runtime(CompanionState::preview_demo(), (1140., 720.), 1.);
        rt.frame(0.);
        let elements = rt.elements();
        let rect = |key| elements.iter().find(|e| e.key.as_deref() == Some(key)).unwrap().rect;
        let model_r = rect("sidebar-model");
        let fb_r = rect("sidebar-feedback");
        assert!(
            fb_r[1] >= model_r[1] + model_r[3],
            "feedback button ({fb_r:?}) must sit below model selector ({model_r:?})"
        );
        rt.click("sidebar-feedback");
        assert!(rt.state.toast.as_deref().is_some_and(|t| t.contains("Feedback / Complaints")));
    }

    #[test]
    fn an_earlier_local_install_is_offered_the_new_files_in_one_click() {
        let mut state = CompanionState::preview_demo();
        state.preview_local_update = 67;
        let mut rt = preview_runtime(state, (1140., 720.), 1.);
        rt.frame(0.);
        assert!(rt.find("banner-update-vision").is_some());
        rt.click("banner-dismiss-vision");
        rt.frame(0.1);
        assert!(rt.find("vision-update-banner").is_none());
    }

    #[test]
    fn vision_v2_5_upgrade_banner_and_settings_prompt_show_and_dismiss() {
        let mut state = CompanionState::preview_demo();
        state.preview_vision_update = true;
        let mut rt = preview_runtime(state, (1140., 720.), 1.);
        rt.frame(0.);
        assert!(rt.find("vision-update-banner").is_some());
        assert!(rt.find("banner-update-vision").is_some());

        // Settings -> Model also surfaces the v2.5 upgrade CTA on Ultra-fast card.
        rt.click("nav-models");
        rt.update(|s, _| s.cfg_snapshot.ultra_fast_mode = true);
        rt.frame(0.1);
        assert!(rt.find("ultra-fast-setup").is_some());
        assert!(rt.find("btn-install-ultra-fast").is_some());

        // Clicking Later dismisses the top banner for the current session.
        rt.click("banner-dismiss-vision");
        rt.frame(0.2);
        assert!(rt.state.vision_update_dismissed);
        assert!(rt.find("vision-update-banner").is_none());
    }

    #[test]
    fn ui_language_switcher_updates_welcome_and_settings_live() {
        let mut state = CompanionState::preview_demo();
        state.setup_page = Some(0);
        assert_eq!(state.cfg_snapshot.ui_language, UiLanguage::English);

        let mut rt = preview_runtime(state, (1140., 720.), 1.);
        rt.frame(0.);
        assert!(rt.find("welcome-ui-lang").is_some());
        assert!(rt.find_by_role("button", "Get started").is_ok());

        // Switch to Simplified Chinese directly from the Welcome wizard toggle.
        rt.try_click_by_role_in("welcome-ui-lang", "radio", "简体中文")
            .expect("Simplified Chinese option in welcome language toggle");
        rt.frame(0.1);
        assert_eq!(rt.state.cfg_snapshot.ui_language, UiLanguage::ChineseSimplified);
        assert!(rt.find_by_role("button", "开始使用").is_ok());

        // Open Settings -> Controls and verify Chinese chrome + all tabs render cleanly.
        rt.update(|s, _| {
            s.setup_page = None;
            s.tab = ActiveTab::Models;
            s.settings_page = 2;
        });
        rt.frame(0.1);
        assert!(rt.find("seg-ui-language").is_some());
        assert!(rt.find_by_role("button", "新建会话").is_ok());
        assert!(rt.find_by_role("button", "时间线").is_ok());
        assert!(rt.find_by_role("button", "设置").is_ok());

        // Exercise every Settings tab, Timeline, and Welcome step in Simplified Chinese.
        let max_page = if cfg!(target_os = "macos") { 5 } else { 4 };
        for page in 0..=max_page {
            rt.update(|s, _| s.settings_page = page);
            rt.frame(0.1);
        }
        rt.update(|s, _| s.tab = ActiveTab::Timeline);
        rt.frame(0.1);
        assert!(rt.find("composer-frame").is_some());
        for step in 0..3 {
            rt.update(|s, _| s.setup_page = Some(step));
            rt.frame(0.1);
            assert!(rt.find("welcome-ui-lang").is_some());
        }

        // Return to Settings -> Controls and switch back to English live.
        rt.update(|s, _| {
            s.setup_page = None;
            s.tab = ActiveTab::Models;
            s.settings_page = 2;
        });
        rt.frame(0.1);
        rt.try_click_by_role_in("seg-ui-language", "radio", "বাংলা")
            .expect("Bengali option in Controls language toggle");
        rt.frame(0.1);
        assert_eq!(rt.state.cfg_snapshot.ui_language, UiLanguage::Bengali);
        assert!(rt.find_by_role("button", "নতুন সেশন").is_ok());
        assert!(rt.find_by_role("button", "টাইমলাইন").is_ok());
        assert!(rt.find_by_role("button", "সেটিংস").is_ok());

        rt.try_click_by_role_in("seg-ui-language", "radio", "Türkçe")
            .expect("Turkish option in Controls language toggle");
        rt.frame(0.1);
        assert_eq!(rt.state.cfg_snapshot.ui_language, UiLanguage::Turkish);
        assert!(rt.find_by_role("button", "Yeni oturum").is_ok());
        assert!(rt.find_by_role("button", "Zaman çizelgesi").is_ok());
        assert!(rt.find_by_role("button", "Ayarlar").is_ok());

        rt.try_click_by_role_in("seg-ui-language", "radio", "한국어")
            .expect("Korean option in Controls language toggle");
        rt.frame(0.1);
        assert_eq!(rt.state.cfg_snapshot.ui_language, UiLanguage::Korean);
        assert!(rt.find_by_role("button", "새 세션").is_ok());
        assert!(rt.find_by_role("button", "타임라인").is_ok());
        assert!(rt.find_by_role("button", "설정").is_ok());

        rt.try_click_by_role_in("seg-ui-language", "radio", "English")
            .expect("English option in Controls language toggle");
        rt.frame(0.1);
        assert_eq!(rt.state.cfg_snapshot.ui_language, UiLanguage::English);
        assert!(rt.find_by_role("button", "New session").is_ok());
        assert!(rt.find_by_role("button", "Timeline").is_ok());
        assert!(rt.find_by_role("button", "Settings").is_ok());
    }

    #[test]
    fn recent_activity_search_filters_titles_and_summaries_without_changing_selection() {
        for size in [(1140., 720.), (390., 700.)] {
            let mut state = CompanionState::preview_demo();
            let run = |id: &str, goal: &str, summary: Option<&str>| RunTrace {
                run_id: id.into(),
                success: Some(true),
                summary: summary.map(str::to_owned),
                ..RunTrace::new(goal, "codex", "test", "low")
            };
            state.runs = vec![
                run("title", "Open YouTube", None),
                run("summary", "Find a tutorial", Some("Found a video on YouTube.")),
                run("selected", "Open Calculator", None),
            ];
            state.selected_run_id = Some("selected".into());
            state.fresh_session = false;
            let mut rt = preview_runtime(state, size, 1.);
            rt.frame(0.);
            if layout::Layout::new(size).compact {
                rt.click("mobile-recent");
            }

            rt.click_by_role("textbox", "Search recent activity");
            rt.paste("  YOUTUBE  ");
            rt.frame(0.1);
            let (_, summary_y) = rt.find("run-summary").expect("summary match");
            let (_, title_y) = rt.find("run-title").expect("title match");
            assert!(summary_y < title_y);
            assert!(rt.find("run-selected").is_none());
            assert_eq!(rt.state.selected_run_id.as_deref(), Some("selected"));
            assert_eq!(rt.state.runs.len(), 3);

            rt.paste("missing");
            rt.frame(0.1);
            assert!(rt.find("run-summary").is_none());
            assert!(rt.elements().iter().any(|element| {
                element.text.as_deref() == Some("No matching runs")
            }));

            rt.click_by_role("button", "Clear search");
            assert!(rt.state.recent_search_edit.text.is_empty());
            assert!(rt.find("run-selected").is_some());

            rt.click_by_role("textbox", "Search recent activity");
            rt.paste("tutorial");
            rt.frame(0.1);
            rt.click("run-summary");
            assert_eq!(rt.state.selected_run_id.as_deref(), Some("summary"));
        }
    }

    #[test]
    fn recent_activity_can_scroll_to_and_open_the_oldest_run() {
        for size in [(1140., 720.), (390., 700.)] {
            let mut state = CompanionState::preview_demo();
            state.runs = (1..=50)
                .map(|i| RunTrace {
                    run_id: i.to_string(),
                    success: Some(true),
                    ..RunTrace::new(format!("Run {i}"), "codex", "test", "low")
                })
                .collect();
            state.selected_run_id = None;
            state.fresh_session = true;

            let mut rt = preview_runtime(state, size, 1.);
            rt.frame(0.);
            if layout::Layout::new(size).compact {
                rt.click("mobile-recent");
            }

            let (x, y) = rt.find("run-50").expect("newest run");
            rt.wheel(x, y, -10_000.);
            rt.click("run-1");
            assert_eq!(rt.state.selected_run_id.as_deref(), Some("1"));
        }
    }

    #[test]
    fn summary_messages_copy_selected_plain_text() {
        let mut state = CompanionState::preview_demo();
        let reply = "Files:\nα.txt\nβ.txt";
        state.runs.last_mut().unwrap().events = vec![
            buadive_core::TraceEvent::new(0, TraceEventKind::RunStarted, "Start", "Goal: Show files"),
            buadive_core::TraceEvent::new(1, TraceEventKind::RunCompleted, "Done", reply),
        ];
        let mut rt = preview_runtime(state, (1140., 720.), 1.);
        let clipboard = rune::clipboard::memory();
        rt.use_clipboard(&clipboard);
        rt.frame(0.);
        for (body, expected) in [("Show files", "Show files"), (reply, "α.txt\nβ.txt")] {
            let message = rt.elements().into_iter().find(|e| e.text.as_deref() == Some(body)).unwrap();
            let start = body.len() - expected.len();
            rt.update(|_, tx| tx.select_text(message.path, start..body.len()));
            rt.frame(0.1);
            rt.key(KeyEvent { key: Key::Command('c'), mods: rune::Mods { cmd: true, ..Default::default() } });
            rt.frame(0.1);
            assert_eq!(clipboard.text().as_deref().map(String::as_str), Some(expected));
        }
        assert_eq!(rt.find_all_by_role("button", "Copy message").len(), 2);
    }

    #[test]
    fn restored_sanitized_runs_render_cleanly_in_sidebar_and_timeline() {
        let mut with_summary = RunTrace::new(
            "Open YouTube and find MrBeast",
            "antigravity",
            "gemini-helium",
            "low",
        );
        with_summary.events.push(buadive_core::TraceEvent::new(
            0,
            TraceEventKind::RunStarted,
            "Run started",
            "Goal: Open YouTube",
        ));
        with_summary.events.push(buadive_core::TraceEvent::new(
            1,
            TraceEventKind::RunStarted,
            "Run started",
            "Goal: Go to MrBeast",
        ));
        with_summary.events.push(buadive_core::TraceEvent::new(
            1,
            TraceEventKind::DomSnapshot,
            "DOM",
            "sensitive dom tree",
        ));
        with_summary.total_ms = Some(3200);
        with_summary.success = Some(true);
        with_summary.summary = Some("Navigated to MrBeast videos.".into());
        let with_summary = with_summary.sanitized_for_history();
        assert!(with_summary.events.is_empty());
        assert_eq!(with_summary.command_count(), 2);

        let mut without_summary = RunTrace::new("Quick stopped run", "codex", "gpt-6-luna", "low");
        without_summary.success = Some(false);
        let without_summary = without_summary.sanitized_for_history();

        let id_with = with_summary.run_id.clone();
        let id_without = without_summary.run_id.clone();

        for size in [(1140., 720.), (390., 700.)] {
            let mut state = CompanionState::preview_demo();
            state.runs = vec![without_summary.clone(), with_summary.clone()];
            state.selected_run_id = None;
            state.fresh_session = true;
            state.live_status.running = false;
            let mut rt = preview_runtime(state, size, 1.);
            rt.frame(0.);
            assert!(rt.find("home").is_some());

            if size.0 < 800. {
                rt.click("mobile-recent");
                rt.frame(0.1);
            }
            rt.click(&format!("run-{id_with}"));
            rt.frame(0.1);
            assert!(!rt.state.fresh_session);
            assert_eq!(rt.state.selected_run_id.as_deref(), Some(id_with.as_str()));
            assert!(rt.find("restored-run-summary").is_some());
            rt.update(|_, tx| tx.select_all_text("restored-run-summary"));
            rt.frame(0.1);
            assert_eq!(rt.selected_text(), with_summary.summary);
            assert!(rt.find_by_role_in("restored-run-summary", "button", "Copy message").is_ok());
            assert!(rt.find("restored-run-note").is_some());

            // Switching to Details mode must also degrade cleanly with zero events.
            rt.click("details");
            rt.frame(0.1);
            assert!(rt.state.details);
            assert!(rt.find("restored-run-summary").is_some());
            assert!(rt.find("restored-run-note").is_some());

            if size.0 < 800. {
                rt.click("mobile-recent");
                rt.frame(0.1);
            }
            rt.click(&format!("run-{id_without}"));
            rt.frame(0.1);
            assert!(rt.find("restored-run-summary").is_none());
            assert!(rt.find("restored-run-note").is_some());
        }
    }

    #[test]
    fn recent_activity_controls_remove_only_completed_runs() {
        for size in [(1140., 720.), (390., 700.)] {
            let mut state = CompanionState::preview_demo();
            let run = |id: &str, success| RunTrace {
                run_id: id.into(), success, ..RunTrace::new(id, "test", "model", "low")
            };
            state.runs = vec![run("first", Some(true)), run("second", Some(false)), run("active", None)];
            state.selected_run_id = Some("second".into());
            let mut rt = preview_runtime(state, size, 1.);
            rt.frame(0.);
            if layout::Layout::new(size).compact {
                rt.click("mobile-recent");
            }
            assert!(rt.find("remove-run-active").is_none());
            if layout::Layout::new(size).compact {
                let (x, y) = rt.find("run-active").expect("newest run");
                rt.wheel(x, y, -10_000.);
            }
            rt.click("remove-run-first");
            assert!(rt.find("run-first").is_none());
            assert_eq!(rt.state.selected_run_id.as_deref(), Some("second"));

            rt.click("clear-recent");
            rt.click("cancel-clear-recent");
            assert!(rt.find("run-second").is_some());
            if layout::Layout::new(size).compact {
                rt.click("clear-recent");
                rt.click("mobile-timeline");
                rt.click("mobile-recent");
                assert!(rt.find("confirm-clear-recent").is_none());
            }
            rt.click("clear-recent");
            // The running task finishes while the confirmation is open.
            rt.update(|s, _| s.runs.last_mut().unwrap().success = Some(true));
            rt.click("confirm-clear-recent");
            assert_eq!(rt.state.runs.len(), 1);
            assert_eq!(rt.state.selected_run_id.as_deref(), Some("active"));
            rt.click("remove-run-active");
            assert!(rt.state.selected_run_id.is_none());
            assert!(rt.find("clear-recent").is_none());
        }
    }

    #[test]
    fn live_codex_discovery_reconciles_unavailable_preset_default_model() {
        let mut state = CompanionState::preview_demo();
        state.live_status.running = false;
        state.cfg_snapshot.provider = ProviderKind::Codex;
        state.cfg_snapshot.model = "gpt-6.3-astra".into();
        state.model_edit = TextEdit::new("gpt-6.3-astra");

        let mut list = state.providers.clone();
        let codex = list.iter_mut().find(|p| p.kind == ProviderKind::Codex).unwrap();
        codex.source = "CLI".into();
        codex.models = vec![buadive_providers::ModelInfo {
            id: "gpt-5.6-luna".into(),
            name: "GPT-5.6-Luna".into(),
            description: String::new(),
            supported_efforts: vec!["low".into(), "medium".into()],
        }];

        state.set_providers(list.clone());
        assert_eq!(state.cfg_snapshot.model, "gpt-5.6-luna");
        assert_eq!(state.model_edit.text, "gpt-5.6-luna");

        // Never overwrite an explicitly typed custom model ID.
        state.cfg_snapshot.model = "my-custom-codex-model".into();
        state.model_edit = TextEdit::new("my-custom-codex-model");
        state.set_providers(list);
        assert_eq!(state.cfg_snapshot.model, "my-custom-codex-model");
    }

    #[test]
    fn voice_settings_surface_runtime_error_until_voice_is_ready() {
        let mut state = CompanionState::preview_demo();
        state.tab = ActiveTab::Models;
        state.settings_page = 1;
        state.voice_ui.ready = false;
        state.voice_ui.last_error = Some("Failed to load speech library: wrong architecture".into());
        let mut rt = preview_runtime(state, (1140., 1180.), 1.);
        rt.frame(0.);
        assert!(rt.find("voice-last-error").is_some());

        rt.update(|s, _| s.voice_ui.ready = true);
        rt.frame(0.3);
        assert!(rt.find("voice-last-error").is_none());
    }
}
