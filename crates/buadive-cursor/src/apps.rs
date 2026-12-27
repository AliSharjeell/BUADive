use anyhow::{anyhow, Context, Result};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::process::Command;
use std::sync::Arc;

#[cfg(windows)]
#[path = "launch_windows.rs"]
mod launch;
#[cfg(target_os = "macos")]
#[path = "launch_macos.rs"]
mod launch;
use launch::shell_execute;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledApp {
    pub name: String,
    pub launch_target: String,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size_bytes: u64,
    #[serde(default)]
    pub modified_secs: u64,
}

/// Fast in-memory catalog of installed Windows Win32, Start Menu `.lnk`, App Paths, and UWP Store apps.
#[derive(Clone, Default)]
pub struct AppCatalog {
    apps: Arc<RwLock<Vec<InstalledApp>>>,
}

impl AppCatalog {
    pub fn new_indexed() -> Self {
        let catalog = Self::default();
        catalog.refresh_fast();
        // Also populate UWP / Microsoft Store AUMIDs in a non-blocking background thread
        #[cfg(windows)]
        let bg = catalog.clone();
        #[cfg(windows)]
        std::thread::Builder::new()
            .name("buadive-uwp-index".into())
            .spawn(move || {
                bg.index_start_apps_uwp();
            })
            .ok();
        catalog
    }

    pub fn refresh_fast(&self) {
        let mut map: HashMap<String, InstalledApp> = HashMap::new();

        // 1. Built-in instant apps & aliases
        for &(name, target) in launch::BUILTINS {
            map.insert(
                name.to_ascii_lowercase(),
                InstalledApp {
                    name: name.to_string(),
                    launch_target: target.to_string(),
                    source: "builtin".to_string(),
                },
            );
        }

        // 2. Start Menu .lnk shortcuts or .app bundles (instant directory walk, <25ms)
        launch::index_installed(&mut map);

        let mut list: Vec<InstalledApp> = map.into_values().collect();
        list.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
        *self.apps.write() = list;
    }

    #[cfg(windows)]
    fn index_start_apps_uwp(&self) {
        let output = Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Get-StartApps | ForEach-Object { \"$($_.Name)|$($_.AppID)\" }",
            ])
            .output();
        let Ok(out) = output else { return };
        if !out.status.success() {
            return;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let mut guard = self.apps.write();
        let mut existing: HashMap<String, usize> = guard
            .iter()
            .enumerate()
            .map(|(i, a)| (a.name.to_ascii_lowercase(), i))
            .collect();

        for line in text.lines() {
            let Some((name, app_id)) = line.split_once('|') else {
                continue;
            };
            let name = name.trim();
            let app_id = app_id.trim();
            if name.is_empty() || app_id.is_empty() {
                continue;
            }
            let key = name.to_ascii_lowercase();
            if is_self_app_name(&key) {
                continue;
            }
            let target = format!(r"shell:appsFolder\{}", app_id);
            if !existing.contains_key(&key) {
                existing.insert(key, guard.len());
                guard.push(InstalledApp {
                    name: name.to_string(),
                    launch_target: target,
                    source: "start-apps".to_string(),
                });
            }
        }
        guard.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    }

    pub fn search(&self, query: Option<&str>, limit: usize) -> Vec<InstalledApp> {
        let guard = self.apps.read();
        let Some(q) = query.map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty()) else {
            return guard.iter().take(limit).cloned().collect();
        };
        let mut scored: Vec<(i32, &InstalledApp)> = guard
            .iter()
            .filter_map(|app| {
                let name_l = app.name.to_ascii_lowercase();
                let target_l = app.launch_target.to_ascii_lowercase();
                let score = if name_l == q {
                    100
                } else if name_l.starts_with(&q) {
                    80
                } else if name_l.contains(&q) {
                    60
                } else if target_l.contains(&q) {
                    40
                } else {
                    return None;
                };
                Some((score, app))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
        scored.into_iter().take(limit).map(|(_, a)| a.clone()).collect()
    }

    /// Resolves a user-friendly app name ("spotify", "vs code", "calc", "chrome") and launches it instantly.
    pub fn launch_app(&self, app_query: &str, args: Option<&str>) -> Result<String> {
        let q = app_query.trim();
        if q.is_empty() {
            return Err(anyhow!("app name is empty"));
        }
        if is_self_app_name(q) {
            return Err(anyhow!(
                "BUA Dive is already running as your overlay agent; do not launch or focus BUA Dive's own window"
            ));
        }

        // Direct path or exe/uri?
        if Path::new(q).exists() || q.contains("://") || q.starts_with("ms-") || q.starts_with("shell:") {
            shell_execute(q, args)?;
            return Ok(format!("Launched '{}'", q));
        }

        // Friendly aliases
        let alias = launch::alias(&q.to_ascii_lowercase());
        if let Some(target) = alias {
            let target = match self.search(Some(target), 1).into_iter().next() {
                Some(app) if cfg!(target_os = "macos") => app.launch_target,
                _ => target.to_string(),
            };
            if shell_execute(&target, args).is_ok() {
                return Ok(format!("Launched '{}' via {}", q, target));
            }
        }

        // Fuzzy lookup in indexed installed apps catalog
        if let Some(best) = self.search(Some(q), 1).into_iter().next() {
            shell_execute(&best.launch_target, args)?;
            return Ok(format!("Launched '{}' ({})", best.name, best.launch_target));
        }

        // Final fallback: let Windows ShellExecute resolve via App Paths / PATH
        shell_execute(q, args)?;
        Ok(format!("Launched '{}'", q))
    }

    pub fn open_url(url: &str) -> Result<String> {
        let trimmed = url.trim();
        let normalized = if trimmed.contains("://") || trimmed.starts_with("mailto:") || trimmed.starts_with("ms-") {
            trimmed.to_string()
        } else {
            format!("https://{}", trimmed)
        };
        shell_execute(&normalized, None)?;
        Ok(format!("Opened URL {}", normalized))
    }

    /// Launches a fresh incognito / private browser window directly to `url` (Chrome `--incognito`,
    /// Edge `--inprivate`, or Firefox `-private-window`) — ideal for clean sessions or daily web
    /// games already completed in the user's primary browser.
    pub fn open_url_incognito(url: &str) -> Result<String> {
        let trimmed = url.trim();
        let normalized = if trimmed.contains("://") {
            trimmed.to_string()
        } else {
            format!("https://{}", trimmed)
        };
        if let Some(opened) = launch::open_private(&normalized)? {
            return Ok(opened);
        }
        Self::open_url(&normalized)
    }

    pub fn resolve_known_path(raw: &str) -> PathBuf {
        let trimmed = raw.trim().trim_matches('"');
        let home = home_dir();
        let userprofile = home.to_string_lossy().into_owned();
        let lower = trimmed.to_ascii_lowercase();
        match lower.as_str() {
            "" | "~" | "home" | "user" => return PathBuf::from(&userprofile),
            "desktop" => return PathBuf::from(&userprofile).join("Desktop"),
            "downloads" => return PathBuf::from(&userprofile).join("Downloads"),
            "documents" | "docs" => return PathBuf::from(&userprofile).join("Documents"),
            "pictures" | "photos" => return PathBuf::from(&userprofile).join("Pictures"),
            "videos" => return home.join(if cfg!(target_os = "macos") { "Movies" } else { "Videos" }),
            #[cfg(target_os = "macos")]
            "applications" | "apps" => return PathBuf::from("/Applications"),
            "music" => return PathBuf::from(&userprofile).join("Music"),
            _ => {}
        }
        if let Some(rest) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix(r"~\")) {
            return PathBuf::from(&userprofile).join(rest);
        }
        // The prompt shows Windows separators, so accept them in relative and home paths.
        #[cfg(target_os = "macos")]
        let trimmed = &trimmed.replace('\\', "/");
        #[cfg(target_os = "macos")]
        if let Some((folder, rest)) = trimmed.split_once('/') {
            let root = Self::resolve_known_path(folder);
            if root.is_absolute() && !folder.is_empty() {
                return root.join(rest);
            }
        }
        // Expand %USERPROFILE% / %APPDATA% / %LOCALAPPDATA%
        let expanded = trimmed
            .replace("%USERPROFILE%", &userprofile)
            .replace(
                "%APPDATA%",
                &std::env::var("APPDATA").unwrap_or_default(),
            )
            .replace(
                "%LOCALAPPDATA%",
                &std::env::var("LOCALAPPDATA").unwrap_or_default(),
            );
        PathBuf::from(expanded)
    }

    pub fn open_path(raw_path: &str) -> Result<String> {
        let resolved = Self::resolve_known_path(raw_path);
        if !resolved.exists() {
            return Err(anyhow!("path does not exist: {}", resolved.display()));
        }
        let s = resolved.to_string_lossy().to_string();
        shell_execute(&s, None)?;
        Ok(format!("Opened path {}", s))
    }

    pub fn list_files(
        raw_path: Option<&str>,
        query: Option<&str>,
        max_results: usize,
    ) -> Result<(PathBuf, Vec<FileEntry>)> {
        let default_newest = raw_path
            .is_some_and(|p| p.trim().eq_ignore_ascii_case("downloads"));
        Self::list_files_sorted(raw_path, query, max_results, default_newest)
    }

    pub fn list_files_sorted(
        raw_path: Option<&str>,
        query: Option<&str>,
        max_results: usize,
        sort_newest: bool,
    ) -> Result<(PathBuf, Vec<FileEntry>)> {
        let root = Self::resolve_known_path(raw_path.unwrap_or("Desktop"));
        if !root.exists() {
            return Err(anyhow!("directory not found: {}", root.display()));
        }
        let q = query.map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty());
        let mut entries = Vec::new();
        let max_depth = if q.is_some() { 3 } else { 1 };
        // Scan up to 240 candidates before sorting by modified_secs so the newest file is NEVER missed!
        let scan_cap = if sort_newest {
            max_results.clamp(1, 80).max(240)
        } else {
            max_results.clamp(1, 80)
        };
        collect_files(&root, 0, max_depth, q.as_deref(), scan_cap, &mut entries);
        if sort_newest {
            entries.sort_by(|a, b| {
                b.modified_secs
                    .cmp(&a.modified_secs)
                    .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
            });
        } else {
            entries.sort_by(|a, b| {
                b.is_dir
                    .cmp(&a.is_dir)
                    .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
            });
        }
        entries.truncate(max_results.clamp(1, 80));
        Ok((root, entries))
    }

    pub fn read_file_preview(raw_path: &str, max_chars: usize) -> Result<String> {
        let resolved = Self::resolve_known_path(raw_path);
        let bytes = std::fs::read(&resolved)
            .with_context(|| format!("failed to read {}", resolved.display()))?;
        let text = String::from_utf8_lossy(&bytes);
        let limit = max_chars.clamp(100, 4000);
        if text.chars().count() <= limit {
            Ok(text.into_owned())
        } else {
            let truncated: String = text.chars().take(limit).collect();
            Ok(format!("{}\n... [truncated]", truncated))
        }
    }
}

/// The signed-in user's home folder.
pub(crate) fn home_dir() -> PathBuf {
    let (var, fallback) = if cfg!(windows) { ("USERPROFILE", r"C:\Users\Public") } else { ("HOME", "/Users/Shared") };
    std::env::var_os(var).map(PathBuf::from).unwrap_or_else(|| fallback.into())
}

/// Name the launched app shows in its window or process, for spotting when it is ready.
pub fn window_name(query: &str) -> &str {
    match query {
        "calc" => "calculator",
        "wt" => "terminal",
        "vscode" | "vs code" if cfg!(target_os = "macos") => "code",
        "vscode" | "vs code" => "visual studio code",
        #[cfg(target_os = "macos")]
        other => launch::alias(other).unwrap_or(other),
        #[cfg(windows)]
        other => other,
    }
}

fn is_self_app_name(name: &str) -> bool {
    let low = name.trim().to_ascii_lowercase();
    let compact: String = low.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    compact == "buadive" || compact == "buadiveexe" || compact == "buadivecomputer"
}

fn collect_files(
    dir: &Path,
    depth: usize,
    max_depth: usize,
    query: Option<&str>,
    limit: usize,
    out: &mut Vec<FileEntry>,
) {
    if depth >= max_depth || out.len() >= limit {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        if out.len() >= limit {
            break;
        }
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name.eq_ignore_ascii_case("node_modules") || name.eq_ignore_ascii_case("target") {
            continue;
        }
        let meta = entry.metadata().ok();
        let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
        let size_bytes = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let modified_secs = meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let matches = match query {
            Some(q) => name.to_ascii_lowercase().contains(q),
            None => true,
        };
        if matches {
            out.push(FileEntry {
                name,
                path: path.to_string_lossy().to_string(),
                is_dir,
                size_bytes,
                modified_secs,
            });
        }
        if is_dir && depth + 1 < max_depth {
            collect_files(&path, depth + 1, max_depth, query, limit, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_catalog_indexes_builtins_and_resolves_known_folders() {
        let cat = AppCatalog::default();
        cat.refresh_fast();
        let calc = cat.search(Some("calc"), 3);
        assert!(!calc.is_empty());
        assert_eq!(calc[0].name, "Calculator");

        let desktop = AppCatalog::resolve_known_path("Desktop");
        assert!(desktop.ends_with("Desktop"));
        assert!(is_self_app_name("BUA Dive"));
        assert!(is_self_app_name("buadive.exe"));
        assert!(cat.launch_app("BUA Dive", None).is_err());
    }
}
