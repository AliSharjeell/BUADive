//! Runs a vendor's own sign-in in Terminal, so credentials never pass through this app.
use anyhow::{Context, Result, ensure};
use std::collections::HashMap;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

fn script(exe: &Path, args: &[&str], env: &HashMap<String, String>, done: &Path) -> String {
    let mut lines = vec!["#!/bin/sh".to_string()];
    // Only what selects this account. Everything else comes from the user's own shell.
    let mut names: Vec<_> = env.keys()
        .filter(|k| matches!(k.as_str(), "CODEX_HOME" | "CLAUDE_CONFIG_DIR" | "GEMINI_HOME") || k.starts_with("AGY_"))
        .collect();
    names.sort();
    for name in names {
        lines.push(format!("export {name}={}", quote(&env[name])));
    }
    // Scripts such as npm shims need to find node.
    if let Some(path) = env.get("PATH") {
        lines.push(format!("export PATH={}", quote(path)));
    }
    let command = std::iter::once(exe.to_string_lossy().into_owned())
        .chain(args.iter().map(|a| a.to_string()))
        .map(|a| quote(&a))
        .collect::<Vec<_>>()
        .join(" ");
    lines.push("clear".into());
    lines.push(command);
    lines.push(format!("echo $? > {}", quote(&done.to_string_lossy())));
    lines.push("echo; echo 'Finished. You can close this window.'".into());
    lines.join("\n") + "\n"
}

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Returns whether the vendor command reported success.
pub async fn run(exe: &Path, args: &[&str], env: &HashMap<String, String>) -> Result<bool> {
    let folder = Folder(std::env::temp_dir().join(format!("buadive-sign-in-{}", buadive_core::Uuid::new_v4())));
    std::fs::DirBuilder::new().mode(0o700).create(&folder.0)?;
    let (file, done) = (folder.0.join("BUA Dive sign-in.command"), folder.0.join("done"));
    std::fs::OpenOptions::new().write(true).create_new(true).mode(0o700).open(&file)?
        .write_all(script(exe, args, env, &done).as_bytes())?;
    let status = tokio::process::Command::new("/usr/bin/open").arg(&file).status().await
        .context("Could not open Terminal")?;
    ensure!(status.success(), "Could not open Terminal for sign-in");
    for _ in 0..600 {
        if let Ok(code) = std::fs::read_to_string(&done) {
            if !code.trim().is_empty() {
                return Ok(code.trim() == "0");
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    anyhow::bail!("Sign-in is still open in Terminal. Finish it, then refresh models.")
}

#[test]
fn sign_in_script_quotes_paths_and_reports_the_exit_code() {
    let dir = std::env::temp_dir().join(format!("buadive it's {}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let (exe, done, out) = (dir.join("fake cli"), dir.join("done"), dir.join("out"));
    std::fs::write(&exe, "#!/bin/sh\nprintf '%s|%s|%s' \"$CODEX_HOME\" \"$1\" \"${SECRET:-none}\" > \"$(dirname \"$0\")/out\"\nexit 3\n").unwrap();
    std::fs::set_permissions(&exe, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let env = HashMap::from([
        ("CODEX_HOME".to_string(), "/a b/it's $HOME".to_string()),
        ("SECRET".to_string(), "leak".to_string()),
    ]);
    let file = dir.join("s.command");
    std::fs::write(&file, script(&exe, &["log in"], &env, &done)).unwrap();
    std::process::Command::new("/bin/sh").arg(&file).env("TERM", "dumb").output().unwrap();
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "/a b/it's $HOME|log in|none");
    assert_eq!(std::fs::read_to_string(&done).unwrap().trim(), "3");
    std::fs::remove_dir_all(dir).unwrap();
}
