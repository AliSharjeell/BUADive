//! macOS app discovery and launching through `open`.
use super::{InstalledApp, home_dir, is_self_app_name};
use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

pub(super) const BUILTINS: &[(&str, &str)] = &[
    ("Finder", "/System/Library/CoreServices/Finder.app"),
    ("Safari", "/Applications/Safari.app"),
];

pub(super) fn index_installed(map: &mut HashMap<String, InstalledApp>) {
    let roots = [
        PathBuf::from("/Applications"), "/Applications/Utilities".into(), "/System/Applications".into(),
        "/System/Applications/Utilities".into(), home_dir().join("Applications"),
    ];
    for path in roots.iter().filter_map(|r| std::fs::read_dir(r).ok()).flat_map(|dir| dir.flatten()).map(|e| e.path()) {
        let Some(name) = path.file_stem().and_then(|n| n.to_str()) else { continue };
        if path.extension().is_none_or(|e| e != "app") || is_self_app_name(name) {
            continue;
        }
        map.entry(name.to_ascii_lowercase()).or_insert_with(|| InstalledApp {
            name: name.into(), launch_target: path.to_string_lossy().into_owned(), source: "applications".into(),
        });
    }
}

/// Friendly names, including the Windows ones the shared prompt mentions.
pub(super) fn alias(query: &str) -> Option<&'static str> {
    Some(match query {
        "calc" | "calculator" => "calculator",
        "notepad" | "text editor" => "textedit",
        "explorer" | "file explorer" | "files" => "finder",
        "chrome" => "google chrome",
        "edge" => "microsoft edge",
        "settings" | "system preferences" => "system settings",
        "terminal" | "wt" | "cmd" | "command prompt" | "powershell" => "terminal",
        "vscode" | "vs code" => "visual studio code",
        "app store" => "app store",
        _ => return None,
    })
}

pub(super) fn open_private(url: &str) -> Result<Option<String>> {
    for (app, flag) in [("Google Chrome", "--incognito"), ("Microsoft Edge", "--inprivate"), ("Brave Browser", "--incognito")] {
        if Path::new("/Applications").join(format!("{app}.app")).exists() {
            run(&["-na", app, "--args", flag, "--new-window", url])?;
            return Ok(Some(format!("Opened {url} in a private {app} window")));
        }
    }
    bail!("No browser with a scriptable private window is installed")
}

/// Opens a URL, path, app bundle or app name.
pub(super) fn shell_execute(target: &str, args: Option<&str>) -> Result<()> {
    let args = args.map(str::trim).filter(|a| !a.is_empty());
    let is_bundle = target.ends_with(".app");
    if !is_bundle && (target.contains("://") || target.starts_with("mailto:") || Path::new(target).is_absolute()) {
        return run(&["--", target]);
    }
    let mut command = vec!["-a", target];
    match args {
        // A document or link is something for the app to open, not a flag.
        Some(a) if a.contains("://") || Path::new(a).is_absolute() => command.push(a),
        Some(a) => {
            command.push("--args");
            command.extend(a.split_whitespace());
        }
        None => {}
    }
    run(&command)
}

fn run(args: &[&str]) -> Result<()> {
    let out = Command::new("/usr/bin/open").args(args).output().context("could not run /usr/bin/open")?;
    if !out.status.success() {
        bail!("macOS could not open it: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}
