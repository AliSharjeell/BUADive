//! macOS builds run from wherever the user keeps them, so there is nothing to install.
use anyhow::Result;

pub fn report_error(error: &anyhow::Error) {
    let message = format!("{error:#}").replace(['\\', '"'], "'");
    eprintln!("BUA Dive: {message}");
    let script = format!("display alert \"BUA Dive\" message \"{message}\" as critical");
    let _ = std::process::Command::new("/usr/bin/osascript").args(["-e", &script]).status();
}

/// Finder starts apps with a bare PATH that hides the AI command-line tools. Take the login
/// shell's instead. Call before any thread starts.
pub fn adopt_shell_path() -> Result<()> {
    if !std::env::current_exe()?.to_string_lossy().contains(".app/Contents/MacOS") {
        return Ok(());
    }
    const MARK: &str = "__BUADIVE_PATH__";
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    let (tx, rx) = std::sync::mpsc::channel();
    // A thread, because a shell profile can wait for input forever.
    std::thread::spawn(move || {
        let out = std::process::Command::new(shell)
            .args(["-ilc", &format!("printf '\\n{MARK}%s\\n' \"$PATH\"")])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output();
        let _ = tx.send(out);
    });
    let out = rx.recv_timeout(std::time::Duration::from_secs(4))??;
    let text = String::from_utf8_lossy(&out.stdout);
    if let Some(path) = text.lines().find_map(|l| l.strip_prefix(MARK)).filter(|p| !p.is_empty()) {
        // The shell thread has finished and nothing else is running yet.
        unsafe { std::env::set_var("PATH", path) };
    }
    Ok(())
}
