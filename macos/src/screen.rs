//! Running apps with windows, and screenshots.

use anyhow::{Context, Result, bail};
use core_foundation::array::CFArray;
use core_foundation::base::{CFType, TCFType};
use core_foundation::dictionary::CFDictionary;
use core_foundation::number::CFNumber;
use core_foundation::string::CFString;
use core_graphics::display::CGDisplay;
use core_graphics::window::{
    CGWindowListCopyWindowInfo, kCGNullWindowID, kCGWindowListExcludeDesktopElements,
    kCGWindowListOptionOnScreenOnly,
};
use std::path::Path;
use std::process::Command;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
}

pub fn can_capture() -> bool {
    unsafe { CGPreflightScreenCaptureAccess() }
}

pub struct App {
    pub pid: i32,
    pub name: String,
}

/// Apps owning a normal (layer 0) window, frontmost first.
pub fn apps() -> Vec<App> {
    let options = kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements;
    let raw = unsafe { CGWindowListCopyWindowInfo(options, kCGNullWindowID) };
    if raw.is_null() {
        return Vec::new();
    }
    let windows: CFArray<CFDictionary<CFString, CFType>> =
        unsafe { CFArray::wrap_under_create_rule(raw) };
    let mut out: Vec<App> = Vec::new();
    for window in windows.iter() {
        let get = |key: &'static str| window.find(CFString::from_static_string(key)).map(|v| v.clone());
        let number = |key| get(key).and_then(|v| v.downcast::<CFNumber>()).and_then(|n| n.to_i32());
        if number("kCGWindowLayer") != Some(0) {
            continue;
        }
        let (Some(pid), Some(name)) = (
            number("kCGWindowOwnerPID"),
            get("kCGWindowOwnerName").and_then(|v| v.downcast::<CFString>()),
        ) else {
            continue;
        };
        if out.iter().all(|app| app.pid != pid) {
            out.push(App { pid, name: name.to_string() });
        }
    }
    out
}

pub fn find_app(name: Option<&str>) -> Result<App> {
    let mut apps = apps().into_iter();
    match name {
        None => apps.next().context("no app has a window on screen"),
        Some(wanted) => apps
            .find(|app| app.name.eq_ignore_ascii_case(wanted))
            .with_context(|| format!("no on-screen window for app '{wanted}' (see `apps`)")),
    }
}

pub fn capture(path: &Path) -> Result<()> {
    let width = CGDisplay::main().bounds().size.width as u32;
    grab(path, &["-m".into()], width)
}

/// Just one window, one pixel per point, so image positions map onto clicks.
pub fn capture_region(path: &Path, [left, top, right, bottom]: [i32; 4]) -> Result<()> {
    let (w, h) = (right - left, bottom - top);
    if w <= 0 || h <= 0 {
        bail!("the window has no size");
    }
    grab(path, &[format!("-R{left},{top},{w},{h}")], w as u32)
}

fn grab(path: &Path, extra: &[String], width: u32) -> Result<()> {
    if !can_capture() {
        bail!("Screen Recording permission is off (System Settings > Privacy & Security).");
    }
    // Absolute paths keep a file name starting with '-' from being read as an option.
    let path = std::path::absolute(path)?;
    let run = |program: &str, command: &mut Command| -> Result<()> {
        let status = command.status().with_context(|| format!("could not run {program}"))?;
        if !status.success() {
            bail!("{program} failed: {status}");
        }
        Ok(())
    };
    run(
        "screencapture",
        Command::new("/usr/sbin/screencapture").args(["-x", "-t", "png"]).args(extra).arg(&path),
    )?;
    // Retina captures are larger than the point grid that clicks use.
    run(
        "sips",
        Command::new("/usr/bin/sips")
            .args(["--resampleWidth", &width.to_string()])
            .arg(&path)
            .stdout(std::process::Stdio::null()),
    )
}
