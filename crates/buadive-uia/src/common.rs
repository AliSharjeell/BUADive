//! Helpers shared by the Windows and macOS engines.
use crate::types::{Rect, WindowInfo};

#[derive(Debug, Clone)]
pub struct UiaActionResult {
    pub used_pattern: bool,
    pub message: String,
    pub center: Option<(i32, i32)>,
}

pub(crate) fn is_primary_action_name(name: &str) -> bool {
    let low = name.trim().to_ascii_lowercase();
    if low.is_empty() {
        return false;
    }
    [
        "send", "submit", "post", "reply", "comment", "compose", "search", "message", "save",
        "apply", "confirm", "continue", "play", "pause", "like", "share", "new ",
    ]
    .iter()
    .any(|kw| low.contains(kw))
}

pub(crate) fn rect_intersects_viewport(rect: &Rect, win: &Rect) -> bool {
    if win.is_empty() {
        return true;
    }
    let margin = 24;
    rect.right >= win.left - margin
        && rect.left <= win.right + margin
        && rect.bottom >= win.top - margin
        && rect.top <= win.bottom + margin
}

/// Returns true for OpenGL/Vulkan/DirectX 3D viewport apps that do not expose a UIA tree
/// and would otherwise block `FindAllBuildCache` for seconds during rendering.
pub fn is_zero_uia_gpu_process(process_name: &str) -> bool {
    let p = process_name.trim().to_ascii_lowercase();
    (cfg!(target_os = "macos") && matches!(p.as_str(), "blender" | "unity"))
        || ["blender.exe", "unity.exe", "godot", "unrealeditor"]
            .iter()
            .any(|k| p.contains(k))
}

/// Returns true for desktop web browsers whose open tabs can be enumerated and switched via UIA.
pub fn is_browser_process(process_name: &str) -> bool {
    let p = process_name.trim().to_ascii_lowercase();
    if p.is_empty() || p.contains("webview") {
        return false;
    }
    let names = ["dia", "chrome", "msedge", "arc", "brave", "firefox", "opera", "vivaldi", "zen"];
    if cfg!(target_os = "macos") {
        // App names are plain words here, and "arc" must not match "Archive Utility".
        return p.split(|c: char| !c.is_alphanumeric())
            .any(|word| names.contains(&word) || matches!(word, "safari" | "edge" | "chromium"));
    }
    names.iter().any(|k| p.contains(k))
}

pub fn score_browser_tab_match(tab_title: &str, queries: &[String]) -> usize {
    let title_low = tab_title.trim().to_ascii_lowercase();
    if title_low.is_empty() {
        return 0;
    }
    let mut best = 0usize;
    for raw_q in queries {
        let q = raw_q.trim().to_ascii_lowercase();
        if q.len() < 2 {
            continue;
        }
        let score = if title_low == q {
            100
        } else if title_low.starts_with(&q) || title_low.ends_with(&q) {
            88
        } else if title_low.contains(&q) {
            74
        } else {
            let words: Vec<&str> = q
                .split(|c: char| !c.is_alphanumeric())
                .filter(|w| w.len() >= 2)
                .collect();
            if !words.is_empty() && words.iter().all(|w| title_low.contains(w)) {
                60
            } else {
                0
            }
        };
        if score > best {
            best = score;
        }
    }
    best
}

/// Returns true for any window belonging to BUA Dive itself (`buadive.exe`, companion window,
/// Dynamic Notch, ghost cursor, or annotation overlay) so the agent NEVER targets or focuses itself.
pub fn is_self_window(info: &WindowInfo) -> bool {
    let proc_low = info.process_name.trim().to_ascii_lowercase();
    if matches!(proc_low.as_str(), "buadive.exe" | "buadive" | "bua dive") {
        return true;
    }
    let title_low = info.title.trim().to_ascii_lowercase();
    matches!(
        title_low.as_str(),
        "bua dive" | "buadive" | "buadive cursor" | "buadive dynamic notch" | "buadive annotations"
    )
}
