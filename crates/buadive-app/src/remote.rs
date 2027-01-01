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
//! hidden, and an unanswered approval is a denial. This listener speaks plain HTTP, so it refuses to
//! bind anything but loopback. Publish it with `tailscale serve`, which keeps it inside the tailnet.
//! On macOS, `phone_access.rs` serves the same API to phones paired from Settings.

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
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinSet;

const MAX_NODES: usize = 200;
const MAX_REQUEST: usize = 256 * 1024;
const MAX_HEAD: usize = 8 * 1024;
/// For the whole request, so a client can't hold a connection by trickling bytes.
const READ_TIMEOUT: Duration = Duration::from_secs(10);
/// For the whole reply, so a client can't hold a connection by not reading it.
const SEND_TIMEOUT: Duration = Duration::from_secs(15);
/// How much of an unread body to throw away after an early reply. Closing with bytes waiting resets
/// the connection, and the phone would see that instead of the reply.
const MAX_DISCARD: u64 = 64 * 1024;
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
    access: Arc<Access>,
}

/// One listener's key. Every request and task carries it, so cutting the phones off also reaches
/// work that was let in just before.
pub(crate) struct Access {
    pub(crate) key: String,
    live: AtomicBool,
}

impl Access {
    pub(crate) fn new(key: String) -> Arc<Self> {
        Arc::new(Self { key, live: AtomicBool::new(true) })
    }

    pub(crate) fn live(&self) -> bool {
        self.live.load(Ordering::SeqCst)
    }

    pub(crate) fn revoke(&self) {
        self.live.store(false, Ordering::SeqCst);
    }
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

pub(crate) struct Remote {
    local_model: Option<String>,
    local_brain: Option<String>,
    hub: SteeringHub,
    uia: UiaEngine,
    executor: ToolExecutor,
    cursor: Option<CursorAnimator>,
    /// The controls the phone is showing, so a tap acts on exactly what was listed.
    shown: Mutex<Option<(u64, UiSnapshot)>>,
    run: Mutex<Option<Run>>,
    running: AtomicBool,
    /// Whose task is running. Changes only under the queue's lock.
    working_for: Mutex<Option<Arc<Access>>>,
    /// Held during a tap or typing. A task waits for it before starting.
    hands: tokio::sync::Mutex<()>,
    /// Whose tap or typing is under way. Set only under the queue's lock.
    acting_for: Mutex<Option<Arc<Access>>>,
    /// Tasks waiting their turn. Its lock also guards the handover to the next one.
    queue: Mutex<VecDeque<Task>>,
    done: Mutex<VecDeque<Value>>,
    pending: Mutex<Option<Pending>>,
    next_id: AtomicU64,
    kept_awake: Mutex<Option<Instant>>,
}

pub(crate) struct Reply {
    status: &'static str,
    content_type: &'static str,
    headers: String,
    body: Vec<u8>,
}

impl Reply {
    fn json(status: &'static str, body: Value) -> Self {
        Self { status, content_type: "application/json", headers: String::new(), body: body.to_string().into_bytes() }
    }
    pub(crate) fn ok(body: Value) -> Self {
        Self::json("200 OK", body)
    }
    pub(crate) fn error(status: &'static str, message: impl Into<String>) -> Self {
        Self::json(status, json!({ "error": message.into() }))
    }
    fn conflict(message: impl Into<String>) -> Self {
        Self::error("409 Conflict", message)
    }
    pub(crate) fn unauthorized() -> Self {
        Self::error("401 Unauthorized", "Wrong or missing key")
    }
}

#[derive(serde::Deserialize)]
struct Setup {
    bind: std::net::SocketAddr,
    key_file: String,
    local_model: Option<String>,
    local_brain: Option<String>,
}

fn setup_path() -> std::path::PathBuf {
    AppConfig::config_path().with_file_name("remote.json")
}

/// Whether the user set up remote access by hand.
pub(crate) fn is_set_up() -> bool {
    setup_path().is_file()
}

impl Setup {
    fn load() -> Result<Option<Self>> {
        let Ok(setup) = std::fs::read(setup_path()) else {
            return Ok(None);
        };
        serde_json::from_slice(&setup).context("Cannot read remote.json").map(Some)
    }
}

/// Makes the one `Remote` every listener shares, the first time a listener needs it.
pub(crate) struct Host {
    cursor: Option<CursorAnimator>,
    remote: Mutex<Option<Arc<Remote>>>,
}

impl Host {
    pub(crate) fn new(cursor: Option<CursorAnimator>) -> Arc<Self> {
        Arc::new(Self { cursor, remote: Mutex::new(None) })
    }

    pub(crate) fn remote(&self) -> Result<Arc<Remote>> {
        let mut remote = self.remote.lock();
        if let Some(remote) = &*remote {
            return Ok(Arc::clone(remote));
        }
        let (model, brain) = Setup::load().ok().flatten().map_or((None, None), |s| (s.local_model, s.local_brain));
        Ok(Arc::clone(remote.insert(Remote::new(self.cursor.clone(), UiaEngine::start()?, model, brain))))
    }
}

/// Serves until the app quits. Returns at once when the remote is not set up.
pub(crate) async fn serve_if_configured(host: &Host) -> Result<()> {
    let Some(setup) = Setup::load()? else {
        return Ok(());
    };
    anyhow::ensure!(setup.bind.ip().is_loopback(), "Remote mode only listens on loopback. Publish it with `tailscale serve`.");
    let key = std::fs::read_to_string(&setup.key_file)
        .with_context(|| format!("Cannot read the key file {}", setup.key_file))?
        .trim()
        .to_string();
    anyhow::ensure!(key.len() >= 32, "The remote key is too short (32 characters minimum)");

    let addr = setup.bind;
    let access = Access::new(key);
    let remote = host.remote()?;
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
        let (remote, access) = (Arc::clone(&remote), Arc::clone(&access));
        tokio::spawn(async move {
            let (remote, held) = (&remote, &access);
            serve(stream, held, None, |path, body| async move { route(remote, held, &path, body).await }).await;
        });
    }
}

/// Answers one request. `handle` gets the path and body once the key has been checked. Only the
/// path `keyless` may come without one.
pub(crate) async fn serve<S, F, Fut>(mut stream: S, access: &Access, keyless: Option<&str>, handle: F)
where
    S: AsyncRead + AsyncWrite + Unpin,
    F: FnOnce(String, Value) -> Fut,
    Fut: Future<Output = Result<Reply>>,
{
    let request = tokio::time::timeout(READ_TIMEOUT, read_request(&mut stream, access, keyless)).await;
    let (reply, unread) = match request.unwrap_or_else(|_| Err(malformed())) {
        Err(refused) => (refused, true),
        Ok((path, body)) => {
            let body = if body.is_empty() { Ok(json!({})) } else { serde_json::from_slice(&body) };
            let reply = match body {
                Err(e) => Reply::error("400 Bad Request", format!("Bad JSON: {e}")),
                Ok(body) => handle(path, body)
                    .await
                    .unwrap_or_else(|e| Reply::error("500 Internal Server Error", format!("{e:#}"))),
            };
            (reply, false)
        }
    };
    let head = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\n{}Cache-Control: no-store\r\nConnection: close\r\n\r\n",
        reply.status, reply.content_type, reply.body.len(), reply.headers
    );
    let sent = tokio::time::timeout(SEND_TIMEOUT, async {
        stream.write_all(head.as_bytes()).await?;
        stream.write_all(&reply.body).await?;
        stream.shutdown().await
    });
    if sent.await.is_err() {
        return;
    }
    if unread {
        let mut rest = stream.take(MAX_DISCARD);
        let _ = tokio::time::timeout(Duration::from_secs(1), tokio::io::copy(&mut rest, &mut tokio::io::sink())).await;
    }
}

fn malformed() -> Reply {
    Reply::error("400 Bad Request", "Malformed request")
}

/// Reads the path and body. The key is checked from the headers, before any of the body is read.
async fn read_request<S: AsyncRead + Unpin>(
    stream: &mut S,
    access: &Access,
    keyless: Option<&str>,
) -> Result<(String, Vec<u8>), Reply> {
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    let split = loop {
        if let Some(split) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break split + 4;
        }
        if buf.len() >= MAX_HEAD {
            return Err(malformed());
        }
        match stream.read(&mut tmp).await {
            Ok(n) if n > 0 => buf.extend_from_slice(&tmp[..n]),
            _ => return Err(malformed()),
        }
    };
    let mut body = buf.split_off(split);
    let req = parse_http_request_full(&buf).filter(|_| split <= MAX_HEAD).ok_or_else(malformed)?;
    // Browsers send Origin. The phone app never does.
    if req.origin.is_some() {
        return Err(Reply::error("403 Forbidden", "Browser requests are not allowed"));
    }
    let admitted = keyless == Some(req.path.as_str()) || authorized(req.authorization.as_deref(), &access.key);
    if !access.live() || !admitted {
        return Err(Reply::unauthorized());
    }
    if req.method != "POST" {
        return Err(Reply::error("405 Method Not Allowed", "Use POST"));
    }
    let length = String::from_utf8_lossy(&buf)
        .lines()
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case("content-length"))
        .map_or(Some(0), |(_, v)| v.trim().parse::<usize>().ok())
        .filter(|length| *length <= MAX_REQUEST)
        .ok_or_else(malformed)?;
    while body.len() < length {
        match stream.read(&mut tmp).await {
            Ok(n) if n > 0 => body.extend_from_slice(&tmp[..n]),
            _ => return Err(malformed()),
        }
    }
    body.truncate(length);
    Ok((req.path, body))
}

fn authorized(header: Option<&str>, key: &str) -> bool {
    header
        .and_then(|h| h.strip_prefix("Bearer "))
        .is_some_and(|given| constant_time_eq(given.trim().as_bytes(), key.as_bytes()))
}

pub(crate) async fn route(remote: &Arc<Remote>, access: &Arc<Access>, path: &str, body: Value) -> Result<Reply> {
    // The phone may have been cut off while its request was still arriving.
    if !access.live() {
        return Ok(Reply::unauthorized());
    }
    match path {
        // None of these need the display.
        "/v1/run/status" => return Ok(Reply::ok(remote.run_status(body["after"].as_u64().unwrap_or(0) as usize))),
        "/v1/run/unqueue" => {
            let id = body["id"].as_u64().ok_or_else(|| anyhow!("Missing task id"))?;
            remote.queue.lock().retain(|t| t.id != id);
            return Ok(Reply::ok(json!({ "ok": true })));
        }
        "/v1/run/stop" => {
            remote.stop();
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
    remote.handle(access, path, &body).await
}

/// One tap or piece of typing from the phone, while it has the Mac.
struct Acting<'a> {
    remote: &'a Remote,
    _hands: tokio::sync::MutexGuard<'a, ()>,
    _escape: JoinSet<()>,
}

impl Drop for Acting<'_> {
    fn drop(&mut self) {
        *self.remote.acting_for.lock() = None;
    }
}

impl Remote {
    fn new(cursor: Option<CursorAnimator>, uia: UiaEngine, local_model: Option<String>, local_brain: Option<String>) -> Arc<Self> {
        let hub = SteeringHub::new();
        // Otherwise a Stop at the Mac would keep refusing the phone's taps.
        let cursor = cursor.map(|c| c.with_hub(hub.clone()));
        Arc::new(Self {
            local_model,
            local_brain,
            hub,
            executor: ToolExecutor::new(uia.clone(), cursor.clone(), AppCatalog::new_indexed()),
            uia,
            cursor,
            shown: Mutex::new(None),
            run: Mutex::new(None),
            running: AtomicBool::new(false),
            working_for: Mutex::new(None),
            hands: tokio::sync::Mutex::new(()),
            acting_for: Mutex::new(None),
            queue: Mutex::new(VecDeque::new()),
            done: Mutex::new(VecDeque::new()),
            pending: Mutex::new(None),
            next_id: AtomicU64::new(1),
            kept_awake: Mutex::new(None),
        })
    }

    /// The endpoints that need the display, once it is on. Waking it takes long enough for the
    /// phone to have been cut off.
    async fn handle(self: &Arc<Self>, access: &Arc<Access>, path: &str, body: &Value) -> Result<Reply> {
        if !access.live() {
            return Ok(Reply::unauthorized());
        }
        match path {
            "/v1/status" => self.status().await,
            "/v1/observe" => self.observe().await,
            "/v1/act" => self.act(access, body).await,
            "/v1/screen" => self.screen(body).await,
            "/v1/apps" => self.apps(body).await,
            "/v1/focus" => self.focus(body).await,
            "/v1/pointer" => self.pointer(access, body).await,
            "/v1/run" => self.start_run(access, body),
            _ => Ok(Reply::error("404 Not Found", "Unknown endpoint")),
        }
    }

    /// Stop means stop: nothing waiting starts afterwards.
    fn stop(&self) {
        {
            // Cancelled under the same lock, so no task can leave the queue in between.
            let mut queue = self.queue.lock();
            queue.clear();
            self.hub.request_cancel();
        }
        self.answer(None, false);
    }

    /// Ends what one listener's phones started, and leaves the other's alone. Revoke `access` first.
    pub(crate) fn cut_off(&self, access: &Arc<Access>) {
        let mut queue = self.queue.lock();
        queue.retain(|t| !Arc::ptr_eq(&t.access, access));
        if [&self.working_for, &self.acting_for].iter().any(|a| a.lock().as_ref().is_some_and(|a| Arc::ptr_eq(a, access))) {
            self.hub.request_cancel();
            self.answer(None, false);
        }
    }

    /// Whether a task from this listener is running or waiting.
    pub(crate) fn busy_for(&self, access: &Arc<Access>) -> bool {
        let queue = self.queue.lock();
        queue.iter().map(|t| &t.access).chain(self.working_for.lock().as_ref()).any(|a| Arc::ptr_eq(a, access))
    }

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
            "local_model": self.local_model,
            "local_control": self.local_brain.is_some(),
            "models": choice_list(&choices(&cfg, self.local_model.as_deref())),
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

    async fn act(&self, access: &Arc<Access>, body: &Value) -> Result<Reply> {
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
        let _acting = match self.begin_act(access).await {
            Ok(acting) => acting,
            Err(refused) => return Ok(refused),
        };
        Ok(match self.executor.execute_observed(tool, args, target, &cfg, true, Some(self.hub.clone())).await {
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

    /// Waits for an earlier tap to finish, then claims the Mac for this one.
    async fn begin_act(&self, access: &Arc<Access>) -> Result<Acting<'_>, Reply> {
        let epoch = self.hub.cancel_epoch();
        let hands = self.hands.lock().await;
        // Under the queue's lock, so the reset can't wipe a Stop meant for a task or for this tap.
        let _queue = self.queue.lock();
        if !access.live() {
            return Err(Reply::unauthorized());
        }
        if self.running.load(Ordering::SeqCst) {
            return Err(Reply::conflict("A task is running. Stop it before tapping."));
        }
        if epoch != self.hub.cancel_epoch() {
            return Err(Reply::conflict("Stopped"));
        }
        self.hub.reset_for_run();
        *self.acting_for.lock() = Some(Arc::clone(access));
        Ok(Acting { remote: self, _hands: hands, _escape: self.watch_escape() })
    }

    /// Lets Escape at the Mac stop the phone's work, until the result is dropped.
    fn watch_escape(&self) -> JoinSet<()> {
        let hub = self.hub.clone();
        let mut watch = JoinSet::new();
        watch.spawn(async move {
            loop {
                if buadive_cursor::panel::escape_down() && !buadive_cursor::is_synthetic_escape_active() {
                    hub.request_cancel();
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        });
        watch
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
    async fn pointer(&self, access: &Access, body: &Value) -> Result<Reply> {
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
        if !access.live() {
            return Ok(Reply::unauthorized());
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

    fn start_run(self: &Arc<Self>, access: &Arc<Access>, body: &Value) -> Result<Reply> {
        let goal = body["goal"].as_str().unwrap_or("").trim().to_string();
        if goal.is_empty() {
            return Ok(Reply::error("400 Bad Request", "Type a task first"));
        }
        let task = Task {
            id: self.next_id.fetch_add(1, Ordering::SeqCst),
            goal,
            brain: body["brain"].as_str().unwrap_or("main").to_string(),
            access: Arc::clone(access),
        };
        let started = match self.accept(task) {
            Ok(Some(started)) => started,
            Ok(None) => return Ok(Reply::ok(json!({ "ok": true, "queued": true }))),
            Err(refused) => return Ok(refused),
        };
        let remote = Arc::clone(self);
        tokio::spawn(async move {
            let mut next = Some(started);
            while let Some((task, epoch)) = next {
                remote.run_task(task, epoch).await;
                next = remote.next_task();
            }
        });
        Ok(Reply::ok(json!({ "ok": true })))
    }

    /// Hands the task back with the cancel count if it can start now, or queues it.
    fn accept(&self, task: Task) -> Result<Option<(Task, u64)>, Reply> {
        let mut queue = self.queue.lock();
        if !task.access.live() {
            return Err(Reply::unauthorized());
        }
        if !self.running.swap(true, Ordering::SeqCst) {
            *self.working_for.lock() = Some(Arc::clone(&task.access));
            return Ok(Some((task, self.hub.cancel_epoch())));
        }
        if queue.len() >= MAX_QUEUE {
            return Err(Reply::conflict("The queue is full"));
        }
        queue.push_back(task);
        Ok(None)
    }

    /// The next task waiting, if any. The cancel count is read here and not when the task was
    /// queued, so stopping one task leaves the ones behind it alone.
    fn next_task(&self) -> Option<(Task, u64)> {
        let mut queue = self.queue.lock();
        while let Some(task) = queue.pop_front() {
            if task.access.live() {
                *self.working_for.lock() = Some(Arc::clone(&task.access));
                return Some((task, self.hub.cancel_epoch()));
            }
        }
        *self.working_for.lock() = None;
        self.running.store(false, Ordering::SeqCst);
        None
    }

    async fn run_task(self: &Arc<Self>, task: Task, epoch: u64) {
        let traces = TraceStore::new();
        *self.run.lock() = Some(Run {
            id: task.id,
            goal: task.goal.clone(),
            brain: task.brain.clone(),
            traces: traces.clone(),
            result: None,
        });
        // No tap can begin once a task is running, so only one in progress is worth waiting for.
        drop(self.hands.lock().await);
        let _escape = self.watch_escape();
        // A second task, so a panic inside a run still ends it for the phone.
        let work = tokio::spawn(Arc::clone(self).run_goal(AppConfig::load(), task.clone(), epoch, traces));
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
    }

    /// `epoch` is the cancel count from when the task left the queue. A Stop since then ends it.
    async fn run_goal(self: Arc<Self>, mut cfg: AppConfig, task: Task, epoch: u64, traces: TraceStore) -> Result<(bool, String)> {
        let local = self.local_model.as_deref();
        use_choice(&mut cfg, &task.brain, local)?;
        if self.local_brain.is_some() && cfg.provider == ProviderKind::OpenAiByok && Some(cfg.model.as_str()) == local {
            self.brain_command("start").await?;
            anyhow::ensure!(epoch == self.hub.cancel_epoch(), "Cancelled by user.");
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
        let mut input = SteerEvent::text_final(&task.goal, task.goal.split_whitespace().count());
        input.queued_epoch = Some(epoch);
        let outcome = harness.run_with_events(input, cfg, None, None, &mut events).await;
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
        let script = self.local_brain.as_ref().context("No local model is set up for remote mode")?;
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

fn display_asleep() -> bool {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGMainDisplayID() -> u32;
        fn CGDisplayIsAsleep(display: u32) -> u32;
    }
    // SAFETY: both only read the display state.
    unsafe { CGDisplayIsAsleep(CGMainDisplayID()) != 0 }
}

fn caffeinate(args: &[&str]) -> Option<tokio::process::Child> {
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
pub(crate) mod tests {
    use super::*;

    #[test]
    fn models_come_from_the_mac_settings() {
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

    const KEY: &str = "0123456789abcdef0123456789abcdef";

    /// Sends `sent`, keeps the connection open and returns the reply.
    async fn reply_to(sent: &str, access: &Access) -> String {
        let (mut phone, mac) = tokio::io::duplex(64 * 1024);
        phone.write_all(sent.as_bytes()).await.unwrap();
        let mut reply = String::new();
        let handler = |path: String, body: Value| async move { Ok(Reply::ok(json!({ "path": path, "body": body }))) };
        tokio::join!(serve(mac, access, Some("/v1/open"), handler), async { phone.read_to_string(&mut reply).await.unwrap() });
        reply
    }

    fn request(key: &str, extra: &str, body: &str) -> String {
        format!("POST /v1/x HTTP/1.1\r\nHost: mac\r\nAuthorization: Bearer {key}\r\n{extra}Content-Length: {}\r\n\r\n{body}", body.len())
    }

    #[tokio::test(start_paused = true)]
    async fn only_the_right_key_reaches_the_handler() {
        let access = Access::new(KEY.into());
        let reply = reply_to(&request(KEY, "", r#"{"a":1}"#), &access).await;
        assert!(reply.starts_with("HTTP/1.1 200") && reply.contains(r#""path":"/v1/x""#) && reply.contains(r#""a":1"#), "{reply}");
        assert!(reply_to(&request("wrong", "", ""), &access).await.starts_with("HTTP/1.1 401"));
        assert!(reply_to("POST /v1/x HTTP/1.1\r\n\r\n", &access).await.starts_with("HTTP/1.1 401"));
        assert!(reply_to(&request(KEY, "Origin: http://a\r\n", ""), &access).await.starts_with("HTTP/1.1 403"));
        access.revoke();
        assert!(reply_to(&request(KEY, "", ""), &access).await.starts_with("HTTP/1.1 401"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_wrong_key_is_refused_before_the_body_arrives() {
        let access = Access::new(KEY.into());
        let started = tokio::time::Instant::now();
        let reply = reply_to("POST /v1/x HTTP/1.1\r\nAuthorization: Bearer wrong\r\nContent-Length: 200000\r\n\r\n", &access).await;
        assert!(reply.starts_with("HTTP/1.1 401"), "{reply}");
        assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
    }

    #[tokio::test(start_paused = true)]
    async fn oversized_requests_are_refused() {
        let access = Access::new(KEY.into());
        let long = format!("X-Long: {}\r\n", "a".repeat(MAX_HEAD));
        assert!(reply_to(&request(KEY, &long, ""), &access).await.starts_with("HTTP/1.1 400"));
        let head = format!("POST /v1/x HTTP/1.1\r\nAuthorization: Bearer {KEY}\r\nContent-Length: {}\r\n\r\n", MAX_REQUEST + 1);
        assert!(reply_to(&head, &access).await.starts_with("HTTP/1.1 400"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_trickling_client_is_dropped() {
        let (mut phone, mac) = tokio::io::duplex(1024);
        let access = Access::new(KEY.into());
        let started = tokio::time::Instant::now();
        let trickle = async {
            while phone.write_all(b"P").await.is_ok() {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        };
        tokio::join!(serve(mac, &access, None, |_, _| async { unreachable!() }), trickle);
        assert!(started.elapsed() <= READ_TIMEOUT + Duration::from_secs(2), "{:?}", started.elapsed());
    }

    /// Starting several UI Automation engines at once fails, so the tests share one.
    pub(crate) fn test_remote(local_brain: Option<String>) -> Arc<Remote> {
        static UIA: std::sync::OnceLock<UiaEngine> = std::sync::OnceLock::new();
        let uia = UIA.get_or_init(|| UiaEngine::start().unwrap()).clone();
        Remote::new(None, uia, Some("local-test".into()), local_brain)
    }

    pub(crate) fn test_host() -> Arc<Host> {
        Arc::new(Host { cursor: None, remote: Mutex::new(Some(test_remote(None))) })
    }

    /// Leaves a phone's task waiting.
    pub(crate) fn queue_task(remote: &Remote, access: &Arc<Access>) {
        assert!(remote.accept(task(1, access)).is_ok());
    }

    fn task(id: u64, access: &Arc<Access>) -> Task {
        Task { id, goal: "Check the first item".into(), brain: "local".into(), access: Arc::clone(access) }
    }

    #[tokio::test]
    async fn stop_empties_the_queue_and_refuses_the_waiting_approval() {
        let (remote, access) = (test_remote(None), Access::new(KEY.into()));
        let (_, epoch) = remote.accept(task(1, &access)).ok().flatten().unwrap();
        assert!(remote.accept(task(2, &access)).ok().unwrap().is_none());
        let (tx, rx) = mpsc::channel();
        *remote.pending.lock() = Some(Pending { id: 9, action: "click".into(), target: "Send".into(), answer: tx });
        remote.stop();
        assert_eq!(rx.try_recv(), Ok(false));
        assert_ne!(epoch, remote.hub.cancel_epoch());
        assert!(remote.next_task().is_none());
        assert!(!remote.running.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn stopping_one_task_leaves_the_next_one_alone() {
        let (remote, access) = (test_remote(None), Access::new(KEY.into()));
        remote.accept(task(1, &access)).ok().flatten().unwrap();
        assert!(remote.accept(task(2, &access)).ok().unwrap().is_none());
        remote.hub.request_cancel();
        let (next, epoch) = remote.next_task().unwrap();
        assert_eq!((next.id, epoch), (2, remote.hub.cancel_epoch()));
    }

    #[tokio::test]
    async fn nothing_from_a_phone_that_was_cut_off_starts() {
        let remote = test_remote(None);
        let (gone, other) = (Access::new(KEY.into()), Access::new(KEY.into()));
        remote.accept(task(1, &other)).ok().flatten().unwrap();
        assert!(remote.accept(task(2, &gone)).ok().unwrap().is_none());
        assert!(remote.accept(task(3, &other)).ok().unwrap().is_none());
        gone.revoke();
        assert_eq!(remote.next_task().unwrap().0.id, 3);
        for path in ["/v1/act", "/v1/pointer", "/v1/focus", "/v1/run", "/v1/screen"] {
            let reply = remote.handle(&gone, path, &json!({ "goal": "x" })).await.unwrap();
            assert_eq!(reply.status, "401 Unauthorized", "{path}");
        }
        for path in ["/v1/run/approve", "/v1/run/stop", "/v1/brain"] {
            let reply = route(&remote, &gone, path, json!({ "id": 1 })).await.unwrap();
            assert_eq!(reply.status, "401 Unauthorized", "{path}");
        }
        assert_eq!(remote.accept(task(4, &gone)).err().unwrap().status, "401 Unauthorized");
    }

    #[tokio::test]
    async fn cutting_off_one_listener_leaves_the_other_alone() {
        let remote = test_remote(None);
        let (gone, other) = (Access::new(KEY.into()), Access::new(KEY.into()));
        let (_, epoch) = remote.accept(task(1, &other)).ok().flatten().unwrap();
        assert!(remote.accept(task(2, &gone)).ok().unwrap().is_none());
        assert!(remote.busy_for(&gone));
        gone.revoke();
        remote.cut_off(&gone);
        assert!(!remote.busy_for(&gone));
        assert_eq!(epoch, remote.hub.cancel_epoch());
        other.revoke();
        remote.cut_off(&other);
        assert_ne!(epoch, remote.hub.cancel_epoch());
    }

    #[tokio::test]
    async fn only_the_open_path_works_without_a_key() {
        let access = Access::new(KEY.into());
        let open = "POST /v1/open HTTP/1.1\r\nHost: mac\r\nContent-Length: 2\r\n\r\n{}";
        assert!(reply_to(open, &access).await.starts_with("HTTP/1.1 200"));
        assert!(reply_to(&open.replace("open", "run"), &access).await.starts_with("HTTP/1.1 401"));
        access.revoke();
        assert!(reply_to(open, &access).await.starts_with("HTTP/1.1 401"));
        let paired = test_remote(None).handle(&Access::new(KEY.into()), "/v1/pair", &json!({})).await.unwrap();
        assert_eq!(paired.status, "404 Not Found");
    }

    #[tokio::test]
    async fn a_stop_while_the_local_model_loads_ends_the_task() {
        use std::os::unix::fs::PermissionsExt as _;
        let script = std::env::temp_dir().join(format!("buadive-slow-model-{}", std::process::id()));
        std::fs::write(&script, "#!/bin/sh\nsleep 1\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let (remote, access) = (test_remote(Some(script.display().to_string())), Access::new(KEY.into()));
        let (task, epoch) = remote.accept(task(1, &access)).ok().flatten().unwrap();
        let run = Arc::clone(&remote).run_goal(AppConfig::default(), task, epoch, TraceStore::new());
        let (result, ()) = tokio::join!(run, async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            remote.stop();
        });
        std::fs::remove_file(script).unwrap();
        assert!(result.unwrap_err().to_string().contains("Cancelled"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_that_never_reads_is_let_go() {
        let access = Access::new(KEY.into());
        let (mut phone, mac) = tokio::io::duplex(1024);
        phone.write_all(request(KEY, "", "").as_bytes()).await.unwrap();
        let handler = |_, _| async { Ok(Reply::ok(json!({ "long": "a".repeat(10_000) }))) };
        tokio::time::timeout(SEND_TIMEOUT * 2, serve(mac, &access, None, handler)).await.unwrap();
    }

    #[tokio::test]
    async fn a_tap_never_wipes_a_stop_or_runs_beside_a_task() {
        let remote = test_remote(None);
        let access = Arc::new(Access::new(KEY.into()));

        let first = remote.begin_act(&access).await.ok().unwrap();
        let (second, ()) = tokio::join!(remote.begin_act(&access), async {
            remote.stop();
            assert!(remote.hub.is_cancelled());
            drop(first);
        });
        assert!(second.is_err() && remote.hub.is_cancelled());

        remote.running.store(true, Ordering::SeqCst);
        assert!(remote.begin_act(&access).await.is_err() && remote.hub.is_cancelled());
        remote.running.store(false, Ordering::SeqCst);
        assert!(remote.begin_act(&access).await.is_ok() && !remote.hub.is_cancelled());
    }

    #[tokio::test]
    async fn turning_access_off_stops_typing_under_way() {
        let remote = test_remote(None);
        let access = Arc::new(Access::new(KEY.into()));
        let other = Arc::new(Access::new("other".into()));
        let acting = remote.begin_act(&access).await.ok().unwrap();
        remote.cut_off(&other);
        assert!(!remote.hub.is_cancelled());
        access.revoke();
        remote.cut_off(&access);
        assert!(remote.hub.is_cancelled());
        drop(acting);
        assert!(remote.begin_act(&access).await.is_err());
    }
}
