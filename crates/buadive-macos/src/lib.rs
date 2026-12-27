//! Thin macOS layer: Accessibility tree, window lookup, synthetic input and screen capture.
//!
//! Every coordinate is a global display point with a top-left origin. Accessibility rects, input
//! events and capture regions share that space, so Retina scaling never reaches the callers.
#![cfg(target_os = "macos")]

pub mod app;
pub mod ax;
pub mod capture;
pub mod cf;
pub mod input;
mod objc;
pub mod panel;
pub mod windows;

use anyhow::{Result, bail};
use std::ffi::c_void;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CGPoint {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CGSize {
    pub width: f64,
    pub height: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CGRect {
    pub origin: CGPoint,
    pub size: CGSize,
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> u8;
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
}

pub fn accessibility_granted() -> bool {
    unsafe { AXIsProcessTrusted() != 0 }
}

pub fn screen_capture_granted() -> bool {
    unsafe { CGPreflightScreenCaptureAccess() }
}

/// Shows the system permission prompts. macOS attributes them to the app that launched this
/// process, which is the terminal for command-line use.
pub fn request_permissions() {
    unsafe {
        let options = cf::prompt_options();
        AXIsProcessTrustedWithOptions(options.as_ptr());
        CGRequestScreenCaptureAccess();
    }
}

/// Tells the user which app to enable: the bundle when run from one, otherwise the terminal.
pub fn permission_help(pane: &str) -> String {
    let bundled = std::env::current_exe().is_ok_and(|p| p.to_string_lossy().contains(".app/Contents/MacOS"));
    if bundled {
        format!("macOS {pane} permission is missing for BUA Dive. In System Settings > Privacy & Security > {pane}, turn on \"BUA Dive\" (not Terminal), then quit and reopen BUA Dive. If it is already on, remove it with the minus button and add it again")
    } else {
        format!("macOS {pane} permission is missing. Enable your terminal app in System Settings > Privacy & Security > {pane}, then restart it")
    }
}

/// Without this permission macOS silently drops synthetic events, so fail loudly instead.
pub fn require_accessibility() -> Result<()> {
    if accessibility_granted() {
        return Ok(());
    }
    bail!(permission_help("Accessibility"))
}
