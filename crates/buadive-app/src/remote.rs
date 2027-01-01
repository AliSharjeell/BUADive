//! Phone remote: a small JSON API on loopback for a companion iPhone app. Runs inside the desktop
//! app when `remote.json` sits next to its config:
//!
//! `{"bind": "127.0.0.1:8787", "key_file": "…", "local_model": "…", "local_brain": "…"}`
//!
//! Both are optional. `local_brain` is a script taking start, stop or status for the server behind
//! `local_model`. The phone also offers the models already set up in BUA Dive.
//!
//! It lists the front window's controls, clicks and types, captures the screen, and runs goals with
//! approvals answered on the phone. Every request needs the bearer key, `excluded_apps` stays
//! hidden, and an unanswered approval is a denial. Publish it with `tailscale serve`, which keeps
//! it inside the tailnet; the server itself refuses to bind anything but loopback.

use crate::mcp::{constant_time_eq, parse_http_request_full};
use anyhow::{anyhow, Context, Result};
use base64::Engine as _;
use buadive_agent::{AgentHarness, ToolExecutor};
use buadive_core::{config::ProviderAccount, AppConfig, ProviderKind, SteerEvent, SteeringHub, TraceEventKind, TraceStore};
use buadive_cursor::screenshot::{capture_screenshot, ScreenResolution, ScreenshotScope};
use buadive_cursor::{AppCatalog, CursorAnimator, EaseCurve};
use buadive_providers::ProviderEngine;
use buadive_uia::{UiSnapshot, UiaEngine, UiaEventWatcher, WindowInfo};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const MAX_NODES: usize = 200;
const MAX_REQUEST: usize = 256 * 1024;
const APPROVAL_TIMEOUT: Duration = Duration::from_secs(180);
const MAX_QUEUE: usize = 20;
/// Finished runs kept, so the phone can't miss a result when the next task starts right away.
const MAX_DONE: usize = 10;
/// What a tap on the phone may do. Goals go through the harness, which has the full catalog.
const DIRECT_TOOLS: [&str; 7] =
    ["click", "type_text", "hotkey", "scroll", "open_app", "open_url", "window_control"];

struct Pending {
    id: u64,
    action: String,
    target: String,
    answer: mpsc::Sender<bool>,
}

#[derive(Clone)]
struct Task {
    id: u64,
    goal: String,
    brain: String,
}

/// A model the phone can pick. `pick` is None for the Mac's own selection and the local model.
struct Choice<'a> {
    id: String,
    model: String,
    source: &'a str,
    pick: Option<(ProviderKind, Option<&'a ProviderAccount>)>,
}

/// The Mac's current model, the local one, then whatever else is saved in BUA Dive.
fn choices<'a>(cfg: &'a AppConfig, local: Option<&str>) -> Vec<Choice<'a>> {
    let is_local = |kind: &ProviderKind, model: &str| *kind == ProviderKind::OpenAiByok && Some(model) == local;
    let mut found = vec![Choice { id: "main".into(), model: cfg.model.clone(), source: cfg.provider.short_name(), pick: None }];
    if let Some(model) = local.filter(|m| !is_local(&cfg.provider, &cfg.model) || *m != cfg.model) {
        found.push(Choice { id: "local".into(), model: model.into(), source: "Local", pick: None });
    }
    for a in &cfg.accounts {
        if (a.kind == cfg.provider && a.selected) || is_local(&a.kind, &a.model) {
            continue;
        }
        let id = format!("{}:{}", a.kind.id(), a.id);
        found.push(Choice { id, model: a.model.clone(), source: &a.name, pick: Some((a.kind.clone(), Some(a))) });
    }
    for kind in ProviderKind::all() {
        let Some((model, _)) = cfg.default_models.get(kind) else { continue };
        if *kind == cfg.provider || cfg.accounts.iter().any(|a| a.kind == *kind) || is_local(kind, model) {
            continue;
        }
        found.push(Choice { id: kind.id().into(), model: model.clone(), source: kind.short_name(), pick: Some((kind.clone(), None)) });
    }
    found
}

/// What the phone shows: the model, plus where it comes from when two share a name.
fn choice_list(found: &[Choice]) -> Vec<Value> {
    found
        .iter()
        .map(|c| {
            let name = if c.model.is_empty() {
                c.source.to_string()
            } else if found.iter().filter(|o| o.model == c.model).count() > 1 {
                format!("{} ({})", c.model, c.source)
            } else {
                c.model.clone()
            };
            json!({ "id": c.id, "name": name })
        })
        .collect()
}

/// Points this run's copy of the settings at the chosen model. Nothing is saved.
fn use_choice(cfg: &mut AppConfig, id: &str, local: Option<&str>) -> Result<()> {
    if id == "local" {
        cfg.model = local.context("No local model is set up for remote mode")?.into();
        cfg.provider = ProviderKind::OpenAiByok;
        return Ok(());
    }
    let pick = choices(cfg, local)
        .into_iter()
        .find(|c| c.id == id)
        .context("That model is no longer set up on the Mac")?
        .pick
        .map(|(kind, account)| (kind, account.map(|a| a.id)));
    if let Some((kind, account)) = pick {
        cfg.select_account(kind, account, "");
    }
    Ok(())
}

/// The goal in progress, or the last one.
struct Run {
    id: u64,
    goal: String,
    brain: String,
    traces: TraceStore,
    result: Option<(bool, String)>,
}

struct Remote {
    key: String,
    setup: Setup,
    hub: SteeringHub,
    uia: UiaEngine,
    executor: ToolExecutor,
    cursor: Option<CursorAnimator>,
    /// The controls the phone is showing, so a tap acts on exactly what was listed.
    shown: Mutex<Option<(u64, UiSnapshot)>>,
    run: Mutex<Option<Run>>,
    running: AtomicBool,
    /// Tasks waiting their turn. Its lock also guards the handover to the next one.
    queue: Mutex<VecDeque<Task>>,
    done: Mutex<VecDeque<Value>>,
    pending: Mutex<Option<Pending>>,
    next_id: AtomicU64,
    kept_awake: Mutex<Option<Instant>>,
}

struct Reply {
    status: &'static str,
    content_type: &'static str,
    headers: String,
    body: Vec<u8>,
}

impl Reply {
    fn json(status: &'static str, body: Value) -> Self {
        Self { status, content_type: "application/json", headers: String::new(), body: body.to_string().into_bytes() }
    }
    fn ok(body: Value) -> Self {
        Self::json("200 OK", body)
    }
    fn error(status: &'static str, message: impl Into<String>) -> Self {
        Self::json(status, json!({ "error": message.into() }))
    }
    fn conflict(message: impl Into<String>) -> Self {
        Self::error("409 Conflict", message)
    }
}

#[derive(serde::Deserialize)]
struct Setup {
    bind: std::net::SocketAddr,
    key_file: String,
    local_model: Option<String>,
    local_brain: Option<String>,
}

/// Serves until the app quits. Returns at once when the remote is not set up.
pub async fn serve_if_configured(cursor: Option<CursorAnimator>) -> Result<()> {
    let Ok(setup) = std::fs::read(AppConfig::config_path().with_file_name("remote.json")) else {
        return Ok(());
    };
    let setup: Setup = serde_json::from_slice(&setup).context("Cannot read remote.json")?;
    anyhow::ensure!(setup.bind.ip().is_loopback(), "Remote mode only listens on loopback. Publish it with `tailscale serve`.");
    let key = std::fs::read_to_string(&setup.key_file)
        .with_context(|| format!("Cannot read the key file {}", setup.key_file))?
        .trim()
        .to_string();
    anyhow::ensure!(key.len() >= 32, "The remote key is too short (32 characters minimum)");

    let addr = setup.bind;
    let hub = SteeringHub::new();
    let uia = UiaEngine::start()?;
    let remote = Arc::new(Remote {
        key,
        setup,
        executor: ToolExecutor::new(uia.clone(), cursor.clone(), AppCatalog::new_indexed()),
        hub,
        uia,
        cursor,
        shown: Mutex::new(None),
        run: Mutex::new(None),
        running: AtomicBool::new(false),
        queue: Mutex::new(VecDeque::new()),
        done: Mutex::new(VecDeque::new()),
        pending: Mutex::new(None),
        next_id: AtomicU64::new(1),
        kept_awake: Mutex::new(None),
    });

    let listener = TcpListener::bind(addr).await.with_context(|| format!("Failed to bind {addr}"))?;
    tracing::info!("phone remote listening on http://{addr}");
    loop {
        let (stream, _) = match listener.accept().await {
            Ok(conn) => conn,
            Err(e) => {
                tracing::warn!("remote accept failed: {e}");
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        let remote = Arc::clone(&remote);
        tokio::spawn(async move { serve(stream, remote).await });
    }
}

async fn serve(mut stream: TcpStream, remote: Arc<Remote>) {
    let reply = match read_request(&mut stream).await.as_deref().and_then(parse_http_request_full) {
        None => Reply::error("400 Bad Request", "Malformed request"),
        // Browsers send Origin. The phone app never does.
        Some(req) if req.origin.is_some() => Reply::error("403 Forbidden", "Browser requests are not allowed"),
        Some(req) if !authorized(req.authorization.as_deref(), &remote.key) => {
            Reply::error("401 Unauthorized", "Wrong or missing key")
        }
        Some(req) if req.method != "POST" => Reply::error("405 Method Not Allowed", "Use POST"),
        Some(req) => {
            let body = if req.body.is_empty() { Ok(json!({})) } else { serde_json::from_slice(&req.body) };
            match body {
                Err(e) => Reply::error("400 Bad Request", format!("Bad JSON: {e}")),
                Ok(body) => route(&remote, &req.path, body)
                    .await
                    .unwrap_or_else(|e| Reply::error("500 Internal Server Error", format!("{e:#}"))),
            }
        }
    };
    let head = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\n{}Cache-Control: no-store\r\nConnection: close\r\n\r\n",
        reply.status, reply.content_type, reply.body.len(), reply.headers
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(&reply.body).await;
    let _ = stream.shutdown().await;
}

async fn read_request(stream: &mut TcpStream) -> Option<Vec<u8>> {
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    let mut total: Option<usize> = None;
    loop {
        let n = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut tmp)).await.ok()?.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if total.is_none() {
            if let Some(split) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..split]);
                let length = head
                    .lines()
                    .filter_map(|l| l.split_once(':'))
                    .find(|(k, _)| k.trim().eq_ignore_ascii_case("content-length"))
                    .map_or(Some(0), |(_, v)| v.trim().parse::<usize>().ok())?;
                total = Some(split.checked_add(4)?.checked_add(length)?);
            }
        }
        if total.unwrap_or(buf.len()) > MAX_REQUEST {
            return None;
        }
        if total.is_some_and(|t| buf.len() >= t) {
            return Some(buf);
        }
    }
}

fn authorized(header: Option<&str>, key: &str) -> bool {
    header
        .and_then(|h| h.strip_prefix("Bearer "))
        .is_some_and(|given| constant_time_eq(given.trim().as_bytes(), key.as_bytes()))
}

async fn route(remote: &Arc<Remote>, path: &str, body: Value) -> Result<Reply> {
    match path {
        // None of these need the display.
        "/v1/run/status" => return Ok(Reply::ok(remote.run_status(body["after"].as_u64().unwrap_or(0) as usize))),
        "/v1/run/unqueue" => {
            let id = body["id"].as_u64().ok_or_else(|| anyhow!("Missing task id"))?;
            remote.queue.lock().retain(|t| t.id != id);
            return Ok(Reply::ok(json!({ "ok": true })));
        }
        "/v1/run/stop" => {
            // Stop means stop: nothing waiting starts afterwards.
            remote.queue.lock().clear();
            remote.hub.request_cancel();
            remote.answer(None, false);
            return Ok(Reply::ok(json!({ "ok": true })));
        }
        "/v1/run/approve" => {
            let id = body["id"].as_u64().ok_or_else(|| anyhow!("Missing approval id"))?;
            return Ok(if remote.answer(Some(id), body["approve"] == true) {
                Reply::ok(json!({ "ok": true }))
            } else {
                Reply::conflict("That request already expired")
            });
        }
        "/v1/brain" => return remote.local_brain(body["action"].as_str().unwrap_or("status")).await,
        _ => {}
    }
    if !remote.wake().await {
        return Ok(Reply::error("423 Locked", "The Mac is locked. Unlock it to keep going."));
    }
    match path {
        "/v1/status" => remote.status().await,
        "/v1/observe" => remote.observe().await,
        "/v1/act" => remote.act(&body).await,
        "/v1/screen" => remote.screen(&body).await,
        "/v1/apps" => remote.apps(&body).await,
        "/v1/focus" => remote.focus(&body).await,
        "/v1/pointer" => remote.pointer(&body).await,
        "/v1/run" => remote.start_run(&body),
        _ => Ok(Reply::error("404 Not Found", "Unknown endpoint")),
    }
}

impl Remote {
    fn answer(&self, id: Option<u64>, approve: bool) -> bool {
        let mut pending = self.pending.lock();
        if pending.as_ref().is_some_and(|p| id.is_none_or(|id| id == p.id)) {
            return pending.take().is_some_and(|p| p.answer.send(approve).is_ok());
        }
        false
    }

    /// Turns the display on and keeps it on while the phone is in use. A sleeping display hides
    /// every window behind loginwindow, even with no password set. False means really locked.
    async fn wake(&self) -> bool {
        let asleep = display_asleep();
        let due = {
            let mut last = self.kept_awake.lock();
            let due = asleep || last.is_none_or(|t| t.elapsed() > Duration::from_secs(45));
            if due {
                *last = Some(Instant::now());
            }
            due
        };
        if due {
            keep_awake(120);
        }
        if !asleep && !at_login_window() {
            return true;
        }
        for _ in 0..25 {
            tokio::time::sleep(Duration::from_millis(200)).await;
            if !display_asleep() && !at_login_window() {
                // The window server needs a moment to put the windows back.
                tokio::time::sleep(Duration::from_millis(400)).await;
                return true;
            }
        }
        false
    }

    async fn status(&self) -> Result<Reply> {
        let cfg = AppConfig::load();
        let front = self.uia.foreground_window_info().await.unwrap_or_default();
        Ok(Reply::ok(json!({
            "version": env!("CARGO_PKG_VERSION"),
            "front": window_json(&front, &cfg),
            "main_model": cfg.model,
            "local_model": self.setup.local_model,
            "local_control": self.setup.local_brain.is_some(),
            "models": choice_list(&choices(&cfg, self.setup.local_model.as_deref())),
            "running": self.running.load(Ordering::SeqCst),
        })))
    }

    async fn observe(&self) -> Result<Reply> {
        let cfg = AppConfig::load();
        let snap = self.uia.snapshot_foreground(MAX_NODES).await?;
        if snap.is_excluded_window || cfg.is_app_excluded(&snap.window.process_name, &snap.window.title) {
            *self.shown.lock() = None;
            return Ok(Reply::error("403 Forbidden", "This app is on BUA Dive's private list, so it stays hidden."));
        }
        let nodes: Vec<Value> = snap
            .nodes
            .iter()
            .filter(|n| n.is_interactive() || !n.name.trim().is_empty())
            .map(|n| {
                json!({
                    "id": n.id, "role": n.role, "name": n.name, "help": n.help, "state": n.state,
                    "value": if n.is_protected { None } else { n.value.as_deref().map(|v| clip(v, 300)) },
                    "interactive": n.is_interactive(), "enabled": n.is_enabled, "focused": n.has_focus,
                    "protected": n.is_protected, "group": n.dialog_title,
                    "x": n.rect.left, "y": n.rect.top, "w": n.rect.width(), "h": n.rect.height(),
                })
            })
            .collect();
        let rev = self.next_id.fetch_add(1, Ordering::SeqCst);
        let reply = json!({ "snapshot": rev, "window": window_json(&snap.window, &cfg), "sparse": snap.is_sparse, "nodes": nodes });
        *self.shown.lock() = Some((rev, snap));
        Ok(Reply::ok(reply))
    }

    async fn act(&self, body: &Value) -> Result<Reply> {
        if self.running.load(Ordering::SeqCst) {
            return Ok(Reply::conflict("A task is running. Stop it before tapping."));
        }
        let tool = body["tool"].as_str().unwrap_or("");
        if !DIRECT_TOOLS.contains(&tool) {
            return Ok(Reply::error("400 Bad Request", format!("'{tool}' is not available from the phone")));
        }
        let args = &body["args"];
        let cfg = AppConfig::load();
        let front = self.uia.foreground_window_info().await?;

        let snap = if args.get("id").is_some() {
            // Ids only mean something inside the list the phone is showing.
            let shown = self.shown.lock().clone();
            match shown {
                Some((rev, snap)) if body["snapshot"].as_u64() == Some(rev) && snap.window.hwnd == front.hwnd => Some(snap),
                _ => return Ok(Reply::conflict("The Mac moved on to something else. Refreshing.")),
            }
        } else {
            self.uia.snapshot_foreground(MAX_NODES).await.ok()
        };

        let point = args["x"].as_i64().zip(args["y"].as_i64()).map(|(x, y)| (x as i32, y as i32));
        let under = point.and_then(|(x, y)| buadive_uia::window_hit_at(x, y)).and_then(|h| buadive_uia::window_info(h.id));
        let opens_elsewhere = matches!(tool, "open_app" | "open_url");
        if !opens_elsewhere
            && std::iter::once(&front).chain(under.as_ref()).any(|w| cfg.is_app_excluded(&w.process_name, &w.title))
        {
            return Ok(Reply::error("403 Forbidden", "This app is on BUA Dive's private list, so it stays hands-off."));
        }
        if cfg.confirm_dialog_enabled && body["approved"] != true {
            // The owner sees the spot they tapped, so a control with no name isn't worth asking about.
            let label = self.executor.approval_label(tool, args, snap.as_ref()).filter(|l| l != "unlabeled control");
            if let Some(label) = label {
                return Ok(Reply::ok(json!({ "ok": false, "needs_approval": label })));
            }
        }
        // A tapped spot means "whatever is there", including menus and windows behind the front one.
        let target = if point.is_some() { None } else { snap.as_ref() };
        self.hub.reset_for_run();
        Ok(match self.executor.execute(tool, args, target, &cfg).await {
            Ok(done) => Reply::ok(json!({ "ok": true, "summary": done.summary })),
            Err(e) => {
                let message = format!("{e:#}");
                if message.contains("stale_target") {
                    Reply::conflict("That control moved. Refreshing.")
                } else {
                    Reply::error("422 Unprocessable Entity", message)
                }
            }
        })
    }

    async fn screen(&self, body: &Value) -> Result<Reply> {
        let cfg = AppConfig::load();
        // A private window counts even when another app is in front of it.
        let private = self
            .uia
            .list_windows()
            .await?
            .into_iter()
            .find(|w| !w.is_minimized && cfg.is_app_excluded(&w.process_name, &w.title));
        if let Some(w) = private {
            return Ok(Reply::error(
                "403 Forbidden",
                format!("{} is open and on BUA Dive's private list. Minimize it to see the screen.", w.process_name),
            ));
        }
        let int = |k: &str| body[k].as_i64().map(|v| v as i32);
        let scope = match (int("x"), int("y"), int("w"), int("h")) {
            (Some(left), Some(top), Some(width), Some(height)) if width > 0 && height > 0 => {
                ScreenshotScope::Region { left, top, width, height }
            }
            _ => ScreenshotScope::Screen,
        };
        // macOS can take a few seconds to list a display again after it wakes.
        let started = Instant::now();
        let shot = loop {
            match tokio::task::spawn_blocking(move || capture_screenshot(ScreenResolution::P720, scope, &[])).await? {
                Err(_) if started.elapsed() < Duration::from_secs(4) => {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
                result => break result?,
            }
        };
        let jpeg = base64::engine::general_purpose::STANDARD.decode(shot.base64_data)?;
        let mut hasher = DefaultHasher::new();
        (&jpeg, shot.orig_left, shot.orig_top, shot.orig_width, shot.orig_height).hash(&mut hasher);
        let frame = format!("{:x}", hasher.finish());
        let mut headers = format!(
            "X-Screen-Rect: {},{},{},{}\r\nX-Frame: {frame}\r\n",
            shot.orig_left, shot.orig_top, shot.orig_width, shot.orig_height
        );
        // The capture leaves the pointer out, so the phone draws it.
        if let Some((x, y)) = buadive_cursor::cursor_pos() {
            headers += &format!("X-Pointer: {x},{y}\r\n");
        }
        // Live view sends back the last frame it got, so a still screen costs almost nothing.
        let same = body["since"].as_str() == Some(frame.as_str());
        Ok(Reply {
            status: if same { "204 No Content" } else { "200 OK" },
            content_type: "image/jpeg",
            headers,
            body: if same { Vec::new() } else { jpeg },
        })
    }

    /// Trackpad motion, and the drag that ends a press-and-hold. Clicks and scrolls go through
    /// `act`, which has the guards for them.
    async fn pointer(&self, body: &Value) -> Result<Reply> {
        if self.running.load(Ordering::SeqCst) {
            return Ok(Reply::conflict("A task is running. Stop it before using the trackpad."));
        }
        let int = |v: &Value| v.as_i64().map(|v| v.clamp(-20_000, 20_000) as i32);
        let (dx, dy) = (int(&body["dx"]).unwrap_or(0), int(&body["dy"]).unwrap_or(0));
        let from = int(&body["from"][0]).zip(int(&body["from"][1]));
        if from.is_some() {
            let cfg = AppConfig::load();
            let front = self.uia.foreground_window_info().await?;
            let ends = [from, buadive_cursor::cursor_pos()];
            let under = ends
                .into_iter()
                .flatten()
                .filter_map(|(x, y)| buadive_uia::window_hit_at(x, y))
                .filter_map(|h| buadive_uia::window_info(h.id));
            if std::iter::once(front).chain(under).any(|w| cfg.is_app_excluded(&w.process_name, &w.title)) {
                return Ok(Reply::error("403 Forbidden", "This app is on BUA Dive's private list, so it stays hands-off."));
            }
        }
        let at = tokio::task::spawn_blocking(move || -> Result<(i32, i32)> {
            let lost = || anyhow!("macOS did not report the pointer position");
            if let Some((fx, fy)) = from {
                let (tx, ty) = buadive_cursor::cursor_pos().ok_or_else(lost)?;
                buadive_cursor::mouse_drag(0, fx, fy, tx, ty)?;
            } else {
                buadive_cursor::relative_move(0, dx, dy, 16, EaseCurve::Linear, || false)?;
            }
            buadive_cursor::cursor_pos().ok_or_else(lost)
        })
        .await??;
        Ok(Reply::ok(json!({ "x": at.0, "y": at.1 })))
    }

    async fn apps(&self, body: &Value) -> Result<Reply> {
        let cfg = AppConfig::load();
        let windows: Vec<Value> = self
            .uia
            .list_windows()
            .await?
            .iter()
            .filter(|w| !buadive_uia::is_self_window(w) && !cfg.is_app_excluded(&w.process_name, &w.title))
            .map(|w| window_json(w, &cfg))
            .collect();
        let query = body["query"].as_str().map(str::trim).filter(|q| !q.is_empty()).map(str::to_string);
        let found = match query {
            Some(q) => tokio::task::spawn_blocking(move || AppCatalog::new_indexed().search(Some(&q), 20)).await?,
            None => Vec::new(),
        };
        let found: Vec<Value> = found
            .iter()
            .filter(|a| !cfg.is_app_excluded(&a.name, ""))
            .map(|a| json!({ "name": a.name, "target": a.launch_target }))
            .collect();
        Ok(Reply::ok(json!({ "windows": windows, "apps": found })))
    }

    async fn focus(&self, body: &Value) -> Result<Reply> {
        if self.running.load(Ordering::SeqCst) {
            return Ok(Reply::conflict("A task is running. Stop it before switching apps."));
        }
        let id = body["id"].as_i64().ok_or_else(|| anyhow!("Missing window id"))? as isize;
        self.executor.focus_hwnd(id)?;
        tokio::time::sleep(Duration::from_millis(250)).await;
        Ok(Reply::ok(json!({ "ok": true })))
    }

    fn start_run(self: &Arc<Self>, body: &Value) -> Result<Reply> {
        let goal = body["goal"].as_str().unwrap_or("").trim().to_string();
        if goal.is_empty() {
            return Ok(Reply::error("400 Bad Request", "Type a task first"));
        }
        let task = Task { id: self.next_id.fetch_add(1, Ordering::SeqCst), goal, brain: body["brain"].as_str().unwrap_or("main").to_string() };
        {
            let mut queue = self.queue.lock();
            if self.running.swap(true, Ordering::SeqCst) {
                if queue.len() >= MAX_QUEUE {
                    return Ok(Reply::conflict("The queue is full"));
                }
                queue.push_back(task);
                return Ok(Reply::ok(json!({ "ok": true, "queued": true })));
            }
        }
        let remote = Arc::clone(self);
        tokio::spawn(async move {
            let mut next = Some(task);
            while let Some(task) = next {
                next = remote.run_task(task).await;
            }
        });
        Ok(Reply::ok(json!({ "ok": true })))
    }

    /// Runs one task and hands back the next one waiting, if any.
    async fn run_task(self: &Arc<Self>, task: Task) -> Option<Task> {
        let traces = TraceStore::new();
        *self.run.lock() = Some(Run {
            id: task.id,
            goal: task.goal.clone(),
            brain: task.brain.clone(),
            traces: traces.clone(),
            result: None,
        });
        // A second task, so a panic inside a run still ends it for the phone.
        let work = tokio::spawn(Arc::clone(self).run_goal(task.goal.clone(), task.brain.clone(), traces));
        let result = match work.await {
            Ok(Ok(done)) => done,
            Ok(Err(e)) => (false, format!("{e:#}")),
            Err(e) => (false, format!("The task crashed: {e}")),
        };
        {
            let mut done = self.done.lock();
            done.push_front(json!({ "id": task.id, "goal": task.goal, "success": result.0, "summary": result.1 }));
            done.truncate(MAX_DONE);
        }
        if let Some(run) = self.run.lock().as_mut() {
            run.result = Some(result);
        }
        self.answer(None, false);
        let mut queue = self.queue.lock();
        let next = queue.pop_front();
        if next.is_none() {
            self.running.store(false, Ordering::SeqCst);
        }
        next
    }

    async fn run_goal(self: Arc<Self>, goal: String, brain: String, traces: TraceStore) -> Result<(bool, String)> {
        let mut cfg = AppConfig::load();
        let local = self.setup.local_model.as_deref();
        use_choice(&mut cfg, &brain, local)?;
        if self.setup.local_brain.is_some() && cfg.provider == ProviderKind::OpenAiByok && Some(cfg.model.as_str()) == local {
            self.brain_command("start").await?;
        }
        let _awake = StayAwake::start();
        // Its own engine: the phone refreshing its list must not expire the ids this run is using.
        let uia = UiaEngine::start()?;
        let watcher = UiaEventWatcher::start(
            uia.clone(),
            self.hub.clone(),
            cfg.dom_debounce_ms,
            tokio::runtime::Handle::current(),
        )
        .ok();
        let mut executor = ToolExecutor::new(uia, self.cursor.clone(), AppCatalog::new_indexed());
        if let Some(ref w) = watcher {
            executor = executor.with_uia_signal(w.change_signal());
            w.set_task_active(true);
        }
        let providers = ProviderEngine::new();
        let asker = Arc::clone(&self);
        let confirm = cfg.confirm_dialog_enabled;
        let harness = AgentHarness::new(providers.clone(), executor, traces, self.hub.clone())
            .with_confirm_handler(move |action, target, _| !confirm || asker.ask_phone(action, target));
        let mut events = self.hub.subscribe();
        let words = goal.split_whitespace().count();
        let outcome = harness
            .run_with_events(SteerEvent::text_final(&goal, words), cfg, None, None, &mut events)
            .await;
        providers.shutdown_all().await;
        let outcome = outcome?;
        Ok((outcome.success, outcome.summary))
    }

    /// Blocks the run until the phone answers. Silence and Stop both mean no.
    fn ask_phone(&self, action: &str, target: &str) -> bool {
        let (tx, rx) = mpsc::channel();
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        *self.pending.lock() = Some(Pending { id, action: action.into(), target: target.into(), answer: tx });
        let deadline = Instant::now() + APPROVAL_TIMEOUT;
        let approved = loop {
            match rx.recv_timeout(Duration::from_millis(250)) {
                Ok(answer) => break answer,
                Err(mpsc::RecvTimeoutError::Disconnected) => break false,
                Err(mpsc::RecvTimeoutError::Timeout) if self.hub.is_cancelled() || Instant::now() >= deadline => break false,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        };
        let mut pending = self.pending.lock();
        if pending.as_ref().is_some_and(|p| p.id == id) {
            *pending = None;
        }
        approved && !self.hub.is_cancelled()
    }

    async fn brain_command(&self, action: &str) -> Result<String> {
        let script = self.setup.local_brain.as_ref().context("No local model is set up for remote mode")?;
        let out = tokio::time::timeout(
            Duration::from_secs(100),
            tokio::process::Command::new(script).arg(action).stdin(std::process::Stdio::null()).output(),
        )
        .await
        .context("The local model took too long")??;
        let text = String::from_utf8_lossy(if out.status.success() { &out.stdout } else { &out.stderr }).trim().to_string();
        anyhow::ensure!(out.status.success(), "Local model: {text}");
        Ok(text)
    }

    async fn local_brain(&self, action: &str) -> Result<Reply> {
        if !matches!(action, "start" | "stop" | "status") {
            return Ok(Reply::error("400 Bad Request", "Use start, stop or status"));
        }
        let text = self.brain_command(action).await?;
        let loaded = match action {
            "start" => true,
            "stop" => false,
            _ => text.starts_with("running"),
        };
        Ok(Reply::ok(json!({ "loaded": loaded, "text": text })))
    }

    fn run_status(&self, after: usize) -> Value {
        let pending = self
            .pending
            .lock()
            .as_ref()
            .map(|p| json!({ "id": p.id, "action": p.action, "target": p.target }));
        let running = self.running.load(Ordering::SeqCst);
        let queue: Vec<Value> = self
            .queue
            .lock()
            .iter()
            .map(|t| json!({ "id": t.id, "goal": t.goal, "brain": t.brain }))
            .collect();
        let done: Vec<Value> = self.done.lock().iter().cloned().collect();
        let run = self.run.lock();
        let Some(run) = run.as_ref() else {
            return json!({ "running": running, "pending": pending, "steps": [], "next": 0, "queue": queue, "done": done });
        };
        let events = run.traces.latest_run().map(|t| t.events).unwrap_or_default();
        let steps: Vec<Value> = events
            .iter()
            .enumerate()
            .skip(after)
            // Results carry the readable line ("Clicking "Send""), calls only the tool name.
            .filter(|(_, e)| matches!(e.kind, TraceEventKind::ToolResult | TraceEventKind::Error))
            .map(|(n, e)| json!({ "n": n, "kind": e.kind, "title": clip(&e.title, 160) }))
            .collect();
        json!({
            "running": running, "pending": pending, "goal": run.goal, "brain": run.brain,
            "run": run.id, "queue": queue, "done": done,
            "steps": steps, "next": events.len().max(after),
            "success": run.result.as_ref().map(|r| r.0), "summary": run.result.as_ref().map(|r| r.1.as_str()),
        })
    }
}

fn window_json(w: &WindowInfo, cfg: &AppConfig) -> Value {
    let private = cfg.is_app_excluded(&w.process_name, &w.title);
    json!({
        "id": w.hwnd, "app": w.process_name, "title": if private { "" } else { w.title.as_str() },
        "front": w.is_foreground, "minimized": w.is_minimized,
    })
}

fn clip(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &s[..end]),
        None => s.to_string(),
    }
}

fn at_login_window() -> bool {
    buadive_uia::foreground_window().is_some_and(|w| w.process_name.eq_ignore_ascii_case("loginwindow"))
}

#[cfg(target_os = "macos")]
fn display_asleep() -> bool {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGMainDisplayID() -> u32;
        fn CGDisplayIsAsleep(display: u32) -> u32;
    }
    // SAFETY: both only read the display state.
    unsafe { CGDisplayIsAsleep(CGMainDisplayID()) != 0 }
}

#[cfg(not(target_os = "macos"))]
fn display_asleep() -> bool {
    false
}

fn caffeinate(args: &[&str]) -> Option<tokio::process::Child> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    tokio::process::Command::new("/usr/bin/caffeinate").args(args).kill_on_drop(false).spawn().ok()
}

fn keep_awake(seconds: u32) {
    if let Some(mut child) = caffeinate(&["-d", "-u", "-t", &seconds.to_string()]) {
        tokio::spawn(async move {
            let _ = child.wait().await;
        });
    }
}

/// Holds the display on for one run, even with the phone app closed.
struct StayAwake(Option<tokio::process::Child>);

impl StayAwake {
    fn start() -> Self {
        // `-w` ends it with this process if the run never gets to clean up.
        Self(caffeinate(&["-d", "-w", &std::process::id().to_string()]))
    }
}

impl Drop for StayAwake {
    fn drop(&mut self) {
        if let Some(child) = self.0.as_mut() {
            let _ = child.start_kill();
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn models_come_from_the_mac_settings() {
        use super::*;
        let mut cfg = AppConfig { provider: ProviderKind::Claude, model: "a".into(), ..AppConfig::default() };
        cfg.accounts.clear();
        cfg.default_models = [(ProviderKind::Codex, ("b".into(), cfg.reasoning_effort))].into();
        let ids = |cfg: &AppConfig, local| choices(cfg, local).into_iter().map(|c| c.id).collect::<Vec<_>>();
        assert_eq!(ids(&cfg, None), ["main", "codex"]);
        assert_eq!(ids(&cfg, Some("q")), ["main", "local", "codex"]);
        use_choice(&mut cfg, "codex", None).unwrap();
        assert_eq!((cfg.provider.clone(), cfg.model.as_str()), (ProviderKind::Codex, "b"));
        assert!(use_choice(&mut cfg, "grok", None).is_err());
    }

    use super::*;

    #[test]
    fn the_key_has_to_match_exactly() {
        let key = "0123456789abcdef0123456789abcdef";
        assert!(authorized(Some(&format!("Bearer {key}")), key));
        assert!(!authorized(Some("Bearer 0123"), key));
        assert!(!authorized(Some(key), key));
        assert!(!authorized(None, key));
    }

    #[test]
    fn clip_respects_character_boundaries() {
        assert_eq!(clip("héllo", 2), "hé…");
        assert_eq!(clip("héllo", 5), "héllo");
    }
}
