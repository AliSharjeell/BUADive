pub mod annotate;
pub mod annotation;
pub mod apps;
mod caption;
mod placement;
#[cfg(target_os = "macos")]
mod capture_macos;
#[cfg(windows)]
mod capture_windows;
pub mod clipboard;
pub mod cv_watch;
pub mod gesture;
#[cfg_attr(target_os = "macos", path = "input_macos.rs")]
pub mod input;
pub mod overlay;
pub mod screenshot;
#[cfg_attr(windows, path = "surface_windows.rs")]
#[cfg_attr(target_os = "macos", path = "surface_macos.rs")]
mod surface;
pub mod typography;

pub use caption::{clear_caption, reading_time, show_caption, stream_caption};
pub use annotate::{clear_screen_annotations, show_screen_annotations, AnnotationItem};
pub use apps::{AppCatalog, FileEntry, InstalledApp};
pub use clipboard::{
    clipboard_read, clipboard_write_files, clipboard_write_image_file, clipboard_write_image_rgba,
    clipboard_write_text, ClipboardContent,
};
pub use cv_watch::{
    capture_cv_frame, capture_cv_region, wait_for_visual_transition,
    wait_for_visual_transition_cancellable, CvTransitionReport, FrameDelta, LumaFrame,
};
pub use input::{
    catmull_rom_resample, compute_relative_drag_steps, focus_window_by_hwnd,
    foreground_window_rect, generate_arc_points, generate_ellipse_points, generate_star_points,
    hover_point, is_synthetic_escape_active, manage_window_hwnd, mouse_click, mouse_drag,
    mouse_drag_drop, mouse_drag_ext, mouse_draw_strokes, mouse_scroll, send_hotkey,
    subdivide_polyline, type_unicode_text, BatchCursorScope, DragOptions, MouseButton,
    WindowAction,
};
pub use overlay::{CursorAnimator, CursorState};
pub use screenshot::{
    capture_screenshot, capture_snippet, capture_snippet_sized, ScreenResolution, ScreenshotResult,
    ScreenshotScope, SnippetResult,
};

/// Turns Esc into a stop request while a command-line task runs. The app's notch does this itself.
#[cfg(target_os = "macos")]
pub fn watch_escape(hub: buadive_core::SteeringHub) {
    std::thread::spawn(move || loop {
        if surface::is_escape_pressed() {
            hub.request_cancel();
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    });
}

/// Translates a shortcut the agent sends on its own behalf into the platform's equivalent.
/// Shortcuts chosen by the model are sent exactly as written.
pub fn native_shortcut(windows_keys: &'static str) -> &'static str {
    if !cfg!(target_os = "macos") {
        return windows_keys;
    }
    match windows_keys {
        "ctrl+a" => "cmd+a",
        "ctrl+v" => "cmd+v",
        "ctrl+r" => "cmd+r",
        "ctrl+t" => "cmd+t",
        "ctrl+w" => "cmd+w",
        "alt+left" => "cmd+[",
        "alt+right" => "cmd+]",
        other => other,
    }
}
