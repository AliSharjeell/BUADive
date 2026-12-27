//! macOS engine: maps the Accessibility tree onto the same snapshot model as Windows UIA.
pub use crate::common::*;
use crate::types::{BrowserTab, Rect, UiAction, UiNode, UiSnapshot, WindowInfo};
use anyhow::{Result, anyhow, bail};
use buadive_macos::ax::{self, AttributeSet, Element};
use buadive_macos::cf::Cf;
use buadive_macos::windows::{self, Window};
use buadive_macos::{CGRect, require_accessibility};
use std::collections::{HashMap, HashSet};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

type Cache = HashMap<String, (Element, Rect)>;
type Job = Box<dyn FnOnce(&mut Worker) + Send>;

const WALK_BUDGET: Duration = Duration::from_millis(2200);
const MAX_VISITED: usize = 2400;

/// Thread-safe handle to the worker that owns every Accessibility element.
#[derive(Clone)]
pub struct UiaEngine {
    tx: mpsc::Sender<Job>,
}

/// Keeps an element's ID for as long as the engine lives and never reuses one.
///
/// The agent plans several steps from one snapshot, and the tree is read again after each step.
/// Numbering by position would point the later steps at whatever moved into that slot.
#[derive(Default)]
struct Ids {
    known: HashMap<Element, usize>,
    last: usize,
}

impl Ids {
    fn get(&mut self, el: &Element) -> String {
        const MAX_KNOWN: usize = 8000;
        if self.known.len() >= MAX_KNOWN {
            self.known.clear();
        }
        let id = *self.known.entry(el.clone()).or_insert_with(|| {
            self.last += 1;
            self.last
        });
        format!("e{id}")
    }
}

struct Worker {
    cache: Cache,
    ids: Ids,
    woken: HashSet<i32>,
}

impl UiaEngine {
    pub fn start() -> Result<Self> {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::Builder::new().name("buadive-ax-worker".into()).spawn(move || {
            let mut worker = Worker { cache: HashMap::new(), ids: Ids::default(), woken: HashSet::new() };
            while let Ok(job) = rx.recv() {
                job(&mut worker);
            }
        })?;
        Ok(Self { tx })
    }

    async fn call<T: Send + 'static>(
        &self, op: &str, limit_ms: u64, job: impl FnOnce(&mut Worker) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(Box::new(move |worker| {
            // Skip work whose caller already timed out, so a late click can never land.
            if !reply.is_closed() {
                let _ = reply.send(require_accessibility().and_then(|()| job(worker)));
            }
        })).map_err(|_| anyhow!("Accessibility worker disconnected"))?;
        match tokio::time::timeout(Duration::from_millis(limit_ms), rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(anyhow!("Accessibility {op} cancelled")),
            Err(_) => Err(anyhow!("Accessibility {op} timed out after {limit_ms}ms")),
        }
    }

    /// Read short text rows including scrolled history without exposing offscreen click targets.
    pub async fn read_text_rows(&self, element_id: String) -> Result<Vec<String>> {
        self.call("read_text_rows", 2500, move |w| {
            let (root, _) = w.cache.get(&element_id).ok_or_else(|| anyhow!("Text container is no longer available"))?;
            let mut rows = Vec::new();
            collect_text(root, 12, 640, Instant::now() + Duration::from_millis(2000), &mut rows);
            rows.retain(|r| r.len() <= 96);
            Ok(rows)
        }).await
    }

    pub async fn snapshot_foreground(&self, max_nodes: usize) -> Result<UiSnapshot> {
        self.capture_foreground(max_nodes, false).await
    }

    // Watcher snapshots must never replace the agent's ID -> element bindings.
    pub(crate) async fn capture_foreground(&self, max_nodes: usize, observe_only: bool) -> Result<UiSnapshot> {
        self.call("snapshot_foreground", 4500, move |w| {
            let mut scratch = HashMap::new();
            let window = windows::foreground();
            let cache = if observe_only { &mut scratch } else { &mut w.cache };
            Ok(snapshot(window, max_nodes, cache, &mut w.ids, &mut w.woken))
        }).await
    }

    pub async fn snapshot_window(&self, hwnd: isize, max_nodes: usize) -> Result<UiSnapshot> {
        self.call("snapshot_window", 4500, move |w| {
            let window = windows::find(hwnd as u32).ok_or_else(|| anyhow!("Window is no longer open"))?;
            Ok(snapshot(Some(window), max_nodes, &mut w.cache, &mut w.ids, &mut w.woken))
        }).await
    }

    pub async fn list_windows(&self) -> Result<Vec<WindowInfo>> {
        self.call("list_windows", 3000, |_| Ok(enumerate_visible_windows())).await
    }

    pub async fn list_browser_tabs(&self, hwnd: isize) -> Result<Vec<BrowserTab>> {
        self.call("list_browser_tabs", 2500, move |_| {
            Ok(browser_tabs(hwnd).into_iter().map(|(tab, _)| tab).collect())
        }).await
    }

    pub async fn activate_browser_tab(&self, hwnd: isize, queries: Vec<String>) -> Result<Option<BrowserTab>> {
        self.call("activate_browser_tab", 2500, move |_| {
            let best = browser_tabs(hwnd).into_iter()
                .map(|(tab, el)| (score_browser_tab_match(&tab.title, &queries), tab, el))
                .filter(|(score, ..)| *score > 0)
                .reduce(|a, b| if b.0 > a.0 { b } else { a });
            let Some((_, tab, el)) = best else { return Ok(None) };
            if tab.is_selected || el.perform("AXPress") == 0 {
                return Ok(Some(tab));
            }
            Err(anyhow!("Matched browser tab '{}' but could not press it", tab.title))
        }).await
    }

    async fn on_element(
        &self, op: &'static str, id: &str,
        act: impl FnOnce(&Element) -> Result<Option<&'static str>> + Send + 'static,
    ) -> Result<UiaActionResult> {
        let id = id.to_string();
        self.call(op, 2500, move |w| {
            let (el, rect) = w.cache.get(&id).ok_or_else(|| anyhow!("element '{id}' not in latest snapshot"))?;
            let done = act(el)?;
            Ok(UiaActionResult {
                used_pattern: done.is_some(),
                message: match done {
                    Some(how) => format!("{how} {id}"),
                    None => format!("{op} is unavailable on {id}; use a coordinate click"),
                },
                center: Some(rect.center()),
            })
        }).await
    }

    pub async fn invoke(&self, element_id: &str) -> Result<UiaActionResult> {
        self.on_element("invoke", element_id, |el| {
            let actions = el.actions();
            for name in ["AXPress", "AXPick", "AXConfirm"] {
                if actions.iter().any(|a| a == name) && dispatched(el.perform(name)) {
                    return Ok(Some("Pressed"));
                }
            }
            Ok(select(el).then_some("Selected"))
        }).await
    }

    pub async fn set_value(&self, element_id: &str, value: &str) -> Result<UiaActionResult> {
        let value = value.to_string();
        self.on_element("set_value", element_id, move |el| {
            el.set("AXFocused", &Cf::boolean(true));
            // Web views accept the write but ignore it, so only trust a value that reads back.
            let ok = el.is_settable("AXValue")
                && el.set("AXValue", &Cf::string(&value)) == 0
                && el.text("AXValue").as_deref() == Some(value.as_str());
            Ok(ok.then_some("Set value on"))
        }).await
    }

    pub async fn toggle(&self, element_id: &str) -> Result<UiaActionResult> {
        self.on_element("toggle", element_id, |el| Ok(dispatched(el.perform("AXPress")).then_some("Toggled"))).await
    }

    pub async fn select(&self, element_id: &str) -> Result<UiaActionResult> {
        self.on_element("select", element_id, |el| {
            Ok((select(el) || dispatched(el.perform("AXPress"))).then_some("Selected"))
        }).await
    }

    pub async fn expand(&self, element_id: &str, expand: bool) -> Result<UiaActionResult> {
        self.on_element("expand", element_id, move |el| {
            let done = if expand { "Expanded" } else { "Collapsed" };
            if let Some(open) = el.flag("AXExpanded") {
                if open == expand || el.set("AXExpanded", &Cf::boolean(expand)) == 0 {
                    return Ok(Some(done));
                }
            }
            let action = if expand { "AXShowMenu" } else { "AXCancel" };
            Ok((dispatched(el.perform("AXPress")) || dispatched(el.perform(action))).then_some(done))
        }).await
    }

    pub async fn focus(&self, element_id: &str) -> Result<UiaActionResult> {
        self.on_element("focus", element_id, |el| {
            if el.set("AXFocused", &Cf::boolean(true)) != 0 {
                bail!("Could not focus typing target");
            }
            Ok(Some("Focused"))
        }).await
    }

    pub async fn scroll(&self, element_id: &str, direction: &str) -> Result<UiaActionResult> {
        let action = match direction.to_ascii_lowercase().as_str() {
            "up" => "AXScrollUpByPage",
            "left" => "AXScrollLeftByPage",
            "right" => "AXScrollRightByPage",
            _ => "AXScrollDownByPage",
        };
        self.on_element("scroll", element_id, move |el| Ok((el.perform(action) == 0).then_some("Scrolled"))).await
    }
}

/// A press that opens a modal dialog blocks until the request times out, yet it was delivered.
fn dispatched(code: i32) -> bool {
    code == 0 || code == ax::CANNOT_COMPLETE
}

fn select(el: &Element) -> bool {
    el.is_settable("AXSelected") && el.set("AXSelected", &Cf::boolean(true)) == 0
}

fn to_rect(r: CGRect) -> Rect {
    Rect {
        left: r.origin.x.round() as i32,
        top: r.origin.y.round() as i32,
        right: (r.origin.x + r.size.width).round() as i32,
        bottom: (r.origin.y + r.size.height).round() as i32,
    }
}

fn to_info(w: Window) -> WindowInfo {
    let rect = to_rect(w.frame);
    WindowInfo {
        hwnd: w.id as isize,
        title: w.title,
        process_name: w.app,
        class_name: String::new(),
        rect,
        is_minimized: w.minimized,
        is_maximized: false,
        is_foreground: w.foreground,
    }
}

pub fn enumerate_visible_windows() -> Vec<WindowInfo> {
    windows::list().into_iter().map(to_info).filter(|w| !is_self_window(w)).collect()
}

fn snapshot(
    window: Option<Window>, max_nodes: usize, cache: &mut Cache, ids: &mut Ids, woken: &mut HashSet<i32>,
) -> UiSnapshot {
    let start = Instant::now();
    cache.clear();
    let open_windows = enumerate_visible_windows();
    let Some(window) = window else {
        return UiSnapshot { open_windows, is_sparse: true, ..Default::default() };
    };
    let app = Element::application(window.pid);
    let info = to_info(window.clone());
    let mut nodes = Vec::new();
    let mut tabs = Vec::new();
    let own_window = window.pid == std::process::id() as i32;
    if !own_window && !is_zero_uia_gpu_process(&info.process_name) {
        // Chromium and Electron build their web tree only after an assistive client asks.
        if woken.insert(window.pid) {
            app.set("AXManualAccessibility", &Cf::boolean(true));
            if is_browser_process(&info.process_name) {
                app.set("AXEnhancedUserInterface", &Cf::boolean(true));
            }
        }
        let mut walk = Walk::new(info.rect, max_nodes, start + WALK_BUDGET);
        let root = windows::ax_window(&window);
        // Open menus belong to the app rather than the window and take the user's next click.
        walk.menus(&app);
        if let Some(root) = &root {
            walk.visit(root, 0);
            if is_browser_process(&info.process_name) {
                tabs = tabs_in(root, info.hwnd, &info.process_name).into_iter().map(|(t, _)| t).collect();
            }
        }
        walk.menu_bar(&app);
        nodes = walk.finish(cache, ids);
    }
    let interactive = nodes.iter().filter(|n| n.is_interactive() && n.role != "menu").count();
    UiSnapshot {
        window: info,
        open_windows,
        browser_tabs: tabs,
        nodes,
        captured_ms: start.elapsed().as_millis() as u64,
        is_sparse: interactive < 3,
    }
}

const ATTRIBUTES: [&str; 15] = [
    "AXRole", "AXSubrole", "AXTitle", "AXDescription", "AXValue", "AXIdentifier", "AXPosition", "AXSize",
    "AXEnabled", "AXFocused", "AXSelected", "AXExpanded", "AXChildren", "AXHelp", "AXPlaceholderValue",
];

/// One element's attributes, fetched in a single round trip.
struct Props {
    values: Vec<Option<Cf>>,
}

impl Props {
    fn load(el: &Element, names: &AttributeSet) -> Option<Self> {
        let values = el.attrs(names);
        (values.len() == ATTRIBUTES.len()).then_some(Self { values })
    }
    fn get(&self, name: &str) -> Option<&Cf> {
        self.values[ATTRIBUTES.iter().position(|a| *a == name)?].as_ref()
    }
    fn text(&self, name: &str) -> String {
        self.get(name).and_then(Cf::to_text).map(|s| s.trim().to_string()).unwrap_or_default()
    }
    fn flag(&self, name: &str) -> Option<bool> {
        self.get(name).and_then(Cf::to_bool)
    }
    fn rect(&self) -> Option<Rect> {
        let origin = ax::to_point(self.get("AXPosition")?)?;
        let size = ax::to_size(self.get("AXSize")?)?;
        Some(to_rect(CGRect { origin, size }))
    }
}

struct Walk {
    names: AttributeSet,
    viewport: Rect,
    deadline: Instant,
    visited: usize,
    max_nodes: usize,
    items: usize,
    repeated: HashMap<(String, Option<(i32, i32)>), usize>,
    kept: Vec<(UiNode, Element)>,
}

impl Walk {
    fn new(viewport: Rect, max_nodes: usize, deadline: Instant) -> Self {
        Self {
            names: AttributeSet::new(&ATTRIBUTES), viewport, deadline, visited: 0, max_nodes,
            items: 0, repeated: HashMap::new(), kept: Vec::new(),
        }
    }

    fn exhausted(&self) -> bool {
        self.visited >= MAX_VISITED || self.kept.len() >= self.max_nodes || Instant::now() >= self.deadline
    }

    fn visit(&mut self, el: &Element, depth: usize) {
        if depth > 48 || self.exhausted() {
            return;
        }
        self.visited += 1;
        let Some(props) = Props::load(el, &self.names) else { return };
        let role = props.text("AXRole");
        let rect = props.rect().unwrap_or_default();
        // Scrolled-away rows report real positions, so their whole subtree can be skipped.
        if depth > 0 && !rect.is_empty() && !rect_intersects_viewport(&rect, &self.viewport) {
            return;
        }
        let mut has_label = false;
        if depth > 0 {
            if let Some(node) = describe(el, &props, &role, rect) {
                has_label = !node.name.is_empty();
                self.keep(node, el);
            }
        }
        // The label already covers these, and their inner text only repeats it.
        if has_label && matches!(role.as_str(), "AXButton" | "AXCheckBox" | "AXRadioButton" | "AXPopUpButton" | "AXLink") {
            return;
        }
        let visible = match role.as_str() {
            "AXTable" | "AXOutline" => el.elements("AXVisibleRows"),
            "AXList" => el.elements("AXVisibleChildren"),
            _ => Vec::new(),
        };
        let children = if visible.is_empty() {
            props.get("AXChildren").map(ax::elements_of).unwrap_or_default()
        } else { visible };
        for child in children {
            self.visit(&child, depth + 1);
        }
    }

    /// Same budget as the Windows engine: long lists must not crowd out inputs and primary buttons.
    fn keep(&mut self, node: UiNode, el: &Element) {
        let max = self.max_nodes;
        let compose = (max / 5).clamp(12, 18);
        let controls = (max / 4).min(24);
        let essential = node.has_focus || matches!(node.role.as_str(), "edit" | "combo" | "doc")
            || (node.role == "btn" && is_primary_action_name(&node.name));
        let priority = essential || matches!(node.role.as_str(), "btn" | "chk" | "rad" | "slider" | "menu");
        let used = self.kept.len();
        if used >= max
            || (used >= max.saturating_sub(compose) && !essential)
            || (used >= max.saturating_sub(compose + controls) && !priority)
        {
            return;
        }
        if !node.has_focus {
            let repeat_key = match node.role.as_str() {
                "btn" if !node.name.is_empty() && !is_primary_action_name(&node.name) => Some((node.name.clone(), None)),
                "text" => Some((node.name.clone(), Some(node.center()))),
                _ => None,
            };
            if let Some(key) = repeat_key {
                let seen = self.repeated.entry(key).or_default();
                *seen += 1;
                if *seen > 2 {
                    return;
                }
            }
            if node.role == "item" {
                if node.name.is_empty() || self.items >= (max / 5).max(12) {
                    return;
                }
                self.items += 1;
            }
            // Row and link labels are assembled from the text beneath them.
            if node.role == "text" && self.kept.iter().rev().take(4).any(|(prev, _)| {
                prev.is_interactive() && prev.name.contains(&node.name)
                    && prev.rect.left <= node.rect.left && prev.rect.right >= node.rect.right
                    && prev.rect.top <= node.rect.top && prev.rect.bottom >= node.rect.bottom
            }) {
                return;
            }
        }
        self.kept.push((node, el.clone()));
    }

    /// Context menus and the currently open menu bar menu.
    fn menus(&mut self, app: &Element) {
        let context = app.elements("AXChildren").into_iter().filter(|c| c.text("AXRole").as_deref() == Some("AXMenu"));
        let opened = app.element("AXMenuBar").into_iter().flat_map(|bar| bar.elements("AXChildren"))
            .filter(|title| title.flag("AXSelected") == Some(true))
            .flat_map(|title| title.elements("AXChildren"));
        let open: Vec<Element> = context.chain(opened).collect();
        if open.is_empty() {
            return;
        }
        let window = std::mem::take(&mut self.viewport); // menus may extend past the window
        for menu in open {
            self.visit(&menu, 0);
        }
        self.viewport = window;
    }

    fn menu_bar(&mut self, app: &Element) {
        let Some(bar) = app.element("AXMenuBar") else { return };
        // The first entry is the Apple menu.
        for title in bar.elements("AXChildren").into_iter().skip(1).take(10) {
            if self.kept.len() >= self.max_nodes || Instant::now() >= self.deadline {
                return;
            }
            let Some(props) = Props::load(&title, &self.names) else { continue };
            if let Some(node) = describe(&title, &props, "AXMenuBarItem", props.rect().unwrap_or_default()) {
                self.kept.push((node, title));
            }
        }
    }

    fn finish(self, cache: &mut Cache, ids: &mut Ids) -> Vec<UiNode> {
        self.kept.into_iter().map(|(mut node, el)| {
            node.id = ids.get(&el);
            cache.insert(node.id.clone(), (el, node.rect));
            node
        }).collect()
    }
}

fn short_role(role: &str, subrole: &str) -> &'static str {
    match (role, subrole) {
        (_, "AXTabButton") => "tab",
        ("AXCheckBox", _) => "chk",
        ("AXRadioButton", _) => "rad",
        ("AXButton" | "AXMenuButton" | "AXDisclosureTriangle" | "AXIncrementor", _) => "btn",
        ("AXTextField" | "AXTextArea", _) => "edit",
        ("AXComboBox" | "AXPopUpButton", _) => "combo",
        ("AXLink", _) => "link",
        ("AXMenuItem" | "AXMenuBarItem", _) => "menu",
        ("AXRow" | "AXCell", _) => "item",
        ("AXList" | "AXTable", _) => "list",
        ("AXOutline", _) => "tree",
        ("AXStaticText" | "AXHeading", _) => "text",
        ("AXImage", _) => "img",
        ("AXWebArea", _) => "doc",
        ("AXSlider", _) => "slider",
        ("AXWindow" | "AXSheet", _) => "win",
        ("AXScrollArea" | "AXSplitGroup", _) => "pane",
        ("AXToolbar", _) => "toolbar",
        ("AXGroup" | "AXTabGroup" | "AXRadioGroup", _) => "group",
        _ => "custom",
    }
}

fn describe(el: &Element, props: &Props, ax_role: &str, rect: Rect) -> Option<UiNode> {
    if rect.width() < 2 || rect.height() < 2 {
        return None;
    }
    let subrole = props.text("AXSubrole");
    let role = short_role(ax_role, &subrole);
    let secret = subrole == "AXSecureTextField";
    let raw_value = if secret { None } else {
        props.get("AXValue").and_then(|v| v.to_text().or_else(|| v.to_f64().map(|n| n.to_string())))
            .map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
    };

    let mut name = ["AXTitle", "AXDescription"].iter().map(|a| props.text(a)).find(|s| !s.is_empty()).unwrap_or_default();
    let mut value = raw_value;
    if role == "text" && name.is_empty() {
        name = value.take().unwrap_or_default();
    }
    if name.is_empty() && role == "edit" {
        name = props.text("AXPlaceholderValue");
    }
    if name.is_empty() && matches!(role, "item" | "link" | "btn" | "group" | "menu") {
        // Rows usually carry their label in nested text instead of on the row itself.
        if matches!(role, "item" | "link") {
            let mut parts = Vec::new();
            collect_text(el, 4, 4, Instant::now() + Duration::from_millis(60), &mut parts);
            name = parts.join(" · ");
        } else if role == "btn" {
            name = props.text("AXHelp");
        }
    }

    let is_container = matches!(role, "pane" | "group" | "win" | "toolbar" | "custom" | "list" | "tree");
    let has_focus = props.flag("AXFocused").unwrap_or(false);
    let mut actions = Vec::new();
    match role {
        "btn" | "link" | "menu" | "rad" | "tab" => actions.push(UiAction::Invoke),
        "chk" => actions.extend([UiAction::Invoke, UiAction::Toggle]),
        "combo" => actions.extend([UiAction::Invoke, UiAction::Expand]),
        "edit" | "slider" => actions.push(UiAction::Value),
        "item" => actions.push(UiAction::Select),
        "pane" | "list" | "tree" | "doc" => actions.push(UiAction::Scroll),
        // Only labelled elements are worth the extra request.
        _ if !name.is_empty() && el.actions().iter().any(|a| a == "AXPress") => actions.push(UiAction::Invoke),
        _ => {}
    }

    let is_enabled = props.flag("AXEnabled").unwrap_or(true);
    let mut states = Vec::new();
    if !is_enabled {
        states.push("disabled");
    }
    if secret {
        states.push("password");
    }
    let on = props.get("AXValue").and_then(Cf::to_i64).map(|v| v != 0);
    match role {
        "chk" => {
            states.push(if on == Some(true) { "checked" } else { "unchecked" });
            value = None;
        }
        "rad" | "tab" => {
            if on == Some(true) || props.flag("AXSelected") == Some(true) {
                states.push("selected");
            }
            value = None;
        }
        "item" if props.flag("AXSelected") == Some(true) => states.push("selected"),
        _ => {}
    }
    match props.flag("AXExpanded") {
        Some(true) => states.push("expanded"),
        Some(false) if matches!(role, "combo" | "item" | "btn") => states.push("collapsed"),
        _ => {}
    }

    if is_container && !has_focus && (name.is_empty() || (actions.is_empty() && name.len() < 4)) {
        return None;
    }
    let large_canvas = rect.width() >= 260 && rect.height() >= 260;
    if name.is_empty() && value.is_none() && !has_focus {
        match role {
            "link" | "text" | "item" | "menu" => return None,
            "img" if !large_canvas => return None,
            _ => {}
        }
    }

    Some(UiNode {
        id: String::new(),
        role: role.into(),
        name,
        automation_id: props.text("AXIdentifier"),
        value,
        state: (!states.is_empty()).then(|| states.join(",")),
        rect,
        actions,
        has_focus,
        is_enabled,
        runtime_id: Vec::new(),
    })
}

/// Gathers visible text beneath an element in reading order.
fn collect_text(el: &Element, depth: usize, limit: usize, deadline: Instant, out: &mut Vec<String>) {
    for child in el.elements("AXChildren") {
        if out.len() >= limit || Instant::now() >= deadline {
            return;
        }
        let text = match child.text("AXRole").as_deref() {
            Some("AXStaticText") => child.text("AXValue").or_else(|| child.text("AXTitle")),
            Some("AXTextField") if child.text("AXSubrole").as_deref() != Some("AXSecureTextField") => child.text("AXValue"),
            _ => None,
        };
        match text.map(|t| t.trim().to_string()).filter(|t| !t.is_empty()) {
            Some(text) => out.push(text),
            None if depth > 1 => collect_text(&child, depth - 1, limit, deadline, out),
            None => {}
        }
    }
}

fn browser_tabs(hwnd: isize) -> Vec<(BrowserTab, Element)> {
    let Some(window) = windows::find(hwnd as u32) else { return Vec::new() };
    windows::ax_window(&window).map(|root| tabs_in(&root, hwnd, &window.app)).unwrap_or_default()
}

/// Shallow walk of the browser chrome that never enters page content.
fn tabs_in(root: &Element, hwnd: isize, process_name: &str) -> Vec<(BrowserTab, Element)> {
    fn walk(el: &Element, names: &AttributeSet, depth: usize, budget: &mut usize, out: &mut Vec<(String, bool, Element)>) {
        for child in el.elements("AXChildren") {
            if *budget == 0 || out.len() >= 48 {
                return;
            }
            *budget -= 1;
            let Some(props) = Props::load(&child, names) else { continue };
            let role = props.text("AXRole");
            if props.text("AXSubrole") == "AXTabButton" {
                let title = Some(props.text("AXTitle")).filter(|t| !t.is_empty()).unwrap_or_else(|| props.text("AXDescription"));
                if !title.is_empty() && !title.eq_ignore_ascii_case("New Tab") {
                    let selected = props.get("AXValue").and_then(Cf::to_i64) == Some(1) || props.flag("AXSelected") == Some(true);
                    out.push((title, selected, child));
                }
            } else if depth < 9 && !matches!(role.as_str(), "AXWebArea" | "AXButton" | "AXTextField" | "AXStaticText" | "AXImage" | "AXPopUpButton") {
                walk(&child, names, depth + 1, budget, out);
            }
        }
    }
    let mut found = Vec::new();
    walk(root, &AttributeSet::new(&ATTRIBUTES), 0, &mut 220, &mut found);
    let keys: Vec<(&str, bool)> = found.iter().map(|(title, selected, _)| (title.as_str(), *selected)).collect();
    let unique = without_repeats(&keys);
    found.truncate(unique);
    found.into_iter().map(|(title, is_selected, el)| {
        (BrowserTab { title, is_selected, hwnd, process_name: process_name.into() }, el)
    }).collect()
}

/// Full-screen Chrome exposes its whole tab strip several times. Returns the length of the first
/// copy. A real strip has one selected tab, so a repeat that includes it cannot be genuine.
fn without_repeats(tabs: &[(&str, bool)]) -> usize {
    (1..=tabs.len() / 2)
        .find(|&n| tabs[..n].iter().any(|t| t.1) && tabs.iter().enumerate().all(|(i, t)| *t == tabs[i % n]))
        .unwrap_or(tabs.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_tab_strips_collapse_but_equal_titles_stay() {
        let strip = [("Notion", false), ("Video", true), ("YouTube", false), ("YouTube", false)];
        assert_eq!(without_repeats(&strip), 4);
        assert_eq!(without_repeats(&strip.repeat(3)), 4);
        // The walk can stop part way through a copy.
        assert_eq!(without_repeats(&strip.repeat(3)[..10]), 4);
        assert_eq!(without_repeats(&[]), 0);
    }

    #[test]
    fn maps_roles_and_rounds_frames() {
        assert_eq!(short_role("AXRadioButton", "AXTabButton"), "tab");
        assert_eq!(short_role("AXTextArea", ""), "edit");
        assert_eq!(short_role("AXSomethingNew", ""), "custom");
        let mut r = CGRect::default();
        r.origin.x = -10.4;
        r.size.width = 20.0;
        r.size.height = 5.0;
        assert_eq!(to_rect(r), Rect { left: -10, top: 0, right: 10, bottom: 5 });
    }

    #[test]
    fn ids_follow_the_element_and_are_never_reused() {
        let (a, b, c) = (Element::application(101), Element::application(102), Element::application(103));
        let mut ids = Ids::default();
        assert_eq!((ids.get(&a), ids.get(&b)), ("e1".into(), "e2".into()));
        // A new element ahead of `b`, read through a fresh reference, must not shift it.
        assert_eq!((ids.get(&c), ids.get(&Element::application(102))), ("e3".into(), "e2".into()));
        ids.known.clear();
        assert_eq!(ids.get(&a), "e4");
    }

    #[test]
    fn a_huge_list_leaves_room_for_the_compose_box() {
        let el = Element::application(std::process::id() as i32);
        let mut walk = Walk::new(Rect::default(), 60, Instant::now() + WALK_BUDGET);
        let node = |role: &str, i: i32| UiNode {
            id: String::new(), role: role.into(), name: format!("{role} {i}"), automation_id: String::new(),
            value: None, state: None, rect: Rect { left: 0, top: i * 20, right: 50, bottom: i * 20 + 18 },
            actions: vec![], has_focus: false, is_enabled: true, runtime_id: vec![],
        };
        for i in 0..500 {
            walk.keep(node("item", i), &el);
            walk.keep(node("text", i), &el);
        }
        walk.keep(node("edit", 1), &el);
        let nodes = walk.finish(&mut HashMap::new(), &mut Ids::default());
        assert!(nodes.len() <= 60);
        assert_eq!(nodes.iter().filter(|n| n.role == "item").count(), 12);
        assert_eq!(nodes.last().unwrap().role, "edit");
    }
}
