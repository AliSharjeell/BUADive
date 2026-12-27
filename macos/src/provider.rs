//! The model behind the agent: a command-line tool with its own tools switched off.

use crate::agent::SYSTEM;
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

pub enum Provider {
    Claude { cli: PathBuf, model: String },
    OpenCode { cli: PathBuf, model: String },
}

impl Provider {
    pub fn new(name: &str, model: &str, explicit: Option<PathBuf>) -> Result<Self> {
        let home = std::env::var("HOME").unwrap_or_default();
        let (binary, own_dir) = match name {
            "claude" => ("claude", ".local/bin"),
            "opencode" => ("opencode", ".opencode/bin"),
            other => bail!("unknown provider '{other}'"),
        };
        let cli = explicit
            .into_iter()
            .chain([
                PathBuf::from(format!("{home}/{own_dir}/{binary}")),
                PathBuf::from(format!("/opt/homebrew/bin/{binary}")),
                PathBuf::from(format!("/usr/local/bin/{binary}")),
            ])
            .find(|path| path.is_file())
            .with_context(|| format!("{binary} not found. Install it, or set its path in Settings."))?;
        Ok(match name {
            "claude" => {
                let model = if model.is_empty() { "sonnet" } else { model };
                Self::Claude { cli, model: model.into() }
            }
            _ => Self::OpenCode { cli, model: model.into() },
        })
    }
}

/// Runs the tool with `input` on stdin and returns (succeeded, stdout, stderr).
fn finish(mut command: Command, input: &[u8]) -> Result<(bool, String, String)> {
    let mut child = command
        .current_dir(std::env::temp_dir())
        .env_remove("CLAUDECODE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("could not start the model tool")?;
    let mut out = child.stdout.take().context("no stdout")?;
    let mut err = child.stderr.take().context("no stderr")?;
    let out = std::thread::spawn(move || {
        let mut s = String::new();
        out.read_to_string(&mut s).map(|_| s)
    });
    let err = std::thread::spawn(move || {
        let mut s = String::new();
        err.read_to_string(&mut s).map(|_| s)
    });
    child.stdin.take().context("no stdin")?.write_all(input)?;
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() > Duration::from_secs(120) {
            child.kill()?;
            bail!("the model did not answer within 2 minutes");
        }
        sleep(Duration::from_millis(50));
    };
    let out = out.join().map_err(|_| anyhow!("reader failed"))??;
    let err = err.join().map_err(|_| anyhow!("reader failed"))??;
    Ok((status.success(), out, err))
}

pub fn ask(provider: &Provider, prompt: &str, picture: Option<&[u8]>) -> Result<String> {
    match provider {
        Provider::Claude { cli, model } => ask_claude(cli, model, prompt, picture),
        Provider::OpenCode { cli, model } => ask_opencode(cli, model, prompt, picture),
    }
}

fn ask_claude(cli: &PathBuf, model: &str, prompt: &str, picture: Option<&[u8]>) -> Result<String> {
    let mut content = vec![json!({"type": "text", "text": prompt})];
    if let Some(png) = picture {
        let data = base64::engine::general_purpose::STANDARD.encode(png);
        content.push(json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": data}}));
    }
    let message = json!({"type": "user", "message": {"role": "user", "content": content}});
    let mut command = Command::new(cli);
    command
        .args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"])
        .args(["--model", model])
        // No tools, hooks, plugins or MCP servers: the model can only answer with text.
        .args(["--tools", "", "--safe-mode", "--strict-mcp-config", "--no-session-persistence"])
        .args(["--system-prompt", SYSTEM]);
    let (ok, out, err) = finish(command, format!("{message}\n").as_bytes())?;
    let envelope = out
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|v| v["type"] == "result")
        .unwrap_or(Value::Null);
    let result = envelope["result"].as_str().unwrap_or("");
    if !ok || envelope["is_error"].as_bool() != Some(false) {
        let detail = if result.is_empty() { err.trim() } else { result };
        bail!("Claude Code failed: {detail}");
    }
    Ok(result.to_string())
}

fn ask_opencode(cli: &PathBuf, model: &str, prompt: &str, picture: Option<&[u8]>) -> Result<String> {
    let config = json!({
        "agent": {"buadive": {"mode": "primary", "prompt": SYSTEM, "tools": {"*": false}, "permission": {"*": "deny"}}},
        "permission": {"*": "deny"},
        "share": "disabled",
    });
    let mut command = Command::new(cli);
    command
        .args(["run", "--pure", "--agent", "buadive", "--format", "json", "--title", "BUA Dive"])
        .env("OPENCODE_CONFIG_CONTENT", config.to_string());
    if !model.is_empty() {
        command.args(["--model", model]);
    }
    let file = std::env::temp_dir().join(format!("buadive-attach-{}.png", std::process::id()));
    if let Some(png) = picture {
        std::fs::write(&file, png)?;
        command.arg("--file").arg(&file);
    }
    let answer = finish(command, prompt.as_bytes());
    let _ = std::fs::remove_file(&file);
    let (ok, out, err) = answer?;
    let mut text = String::new();
    for event in out.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok()) {
        match event["type"].as_str() {
            Some("text") => text.push_str(event["part"]["text"].as_str().unwrap_or("")),
            // Every tool is denied; if one shows up anyway, do not carry on.
            Some("tool_use") => bail!("OpenCode tried to use a tool, so the run was stopped"),
            Some("error") => bail!("OpenCode failed: {}", event["error"]),
            _ => {}
        }
    }
    if !ok || text.is_empty() {
        bail!("OpenCode failed: {}", err.trim());
    }
    Ok(text)
}
