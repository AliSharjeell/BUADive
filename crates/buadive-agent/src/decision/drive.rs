//! The `drive` tool: the planner's routine steps, carried out without waiting on the planner.
//! A step that names one control on screen is done as written; from the first that needs looking,
//! Dive-Vision reads the control tree, once per screen, and gives every action that screen allows.
//! It hands back when it can't tell what to do. It can only name controls on the screen, type
//! words from the request or the plan, and goes through the same approval as the planner.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{ensure, Result};
use buadive_core::{AppConfig, SteeringHub};
use buadive_providers::local::driver::driver_request;
use buadive_providers::{PlannedStep, ReflexDecision};
use buadive_uia::{UiAction, UiNode, UiSnapshot};
use serde_json::{json, Value};

use crate::executor::ToolExecutor;

pub(crate) type Confirm = Arc<dyn Fn(&str, &str, &str) -> bool + Send + Sync>;

/// Waits in a row on an unchanged screen before handing back.
const WAITS: usize = 8;

/// Looks in a row that each pressed one control before handing back.
const LONE_PRESSES: usize = 3;

/// What the driver did and why it stopped.
pub(crate) struct Report {
    pub done: Vec<String>,
    pub ended: Ended,
    pub elapsed: Duration,
}

pub(crate) enum Ended {
    Finished(String),
    HandedBack(String),
    Refused(String),
}

impl std::fmt::Display for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let seconds = self.elapsed.as_secs_f64();
        match self.done.as_slice() {
            [] => write!(f, "Drive did nothing ({seconds:.1}s). ")?,
            done => write!(f, "Drive did ({seconds:.1}s): {}. ", done.join("; "))?,
        }
        match &self.ended {
            Ended::Finished(summary) => write!(f, "It says the steps are done: {summary}. Check the screen before reporting."),
            Ended::HandedBack(why) => write!(f, "It handed back: {why}. Finish the rest yourself."),
            Ended::Refused(what) => write!(f, "The user refused {what}. Don't try it again."),
        }
    }
}

/// Whether the planner is told about `drive`: Dive-Vision is switched on and has its adapter.
pub(crate) fn offered(cfg: &AppConfig) -> bool {
    (cfg.local_reflex_enabled || cfg.onejev_enabled) && buadive_providers::driver_adapter().is_some()
}

/// The steps a `drive` call asks for.
pub(crate) fn steps(args: &Value) -> Result<Vec<String>> {
    let steps: Vec<String> = args["steps"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    ensure!(!steps.is_empty() && steps.len() <= 20, "drive needs \"steps\": 1 to 20 short instructions");
    Ok(steps)
}

/// Runs the planner's steps. `looked` hears every command the model gave and how long it took.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run(
    executor: &ToolExecutor,
    confirm: Option<Confirm>,
    cfg: &AppConfig,
    hub: &SteeringHub,
    goal: &str,
    steps: &[String],
    mut looked: impl FnMut(&str, u64),
) -> Result<Report> {
    let started = Instant::now();
    let redirects = hub.redirect_epoch();
    let redirected = || hub.is_cancelled() || hub.redirect_epoch() != redirects;
    let budget = steps.len() * 3 + 5;
    let mut done: Vec<String> = Vec::new();
    let process = executor.uia.snapshot_foreground(160).await?.window.process_name;
    let mut last: Option<(String, String)> = None;
    let (mut waits, mut actions) = (0, 0);
    let (mut looks, mut lone) = (0, 0);

    // The plan's own words first: no model is needed while each step names one control on screen.
    let mut plain = 0;
    let mut ended = None;
    for step in steps {
        let Some(step) = spelled(step) else { break };
        let Some((view, action)) = await_control(executor, &step, &process).await? else { break };
        if redirected() {
            ended = Some(Ended::HandedBack("the user changed the request".into()));
            break;
        }
        if let Some(action) = action {
            let click = action.tool == "click";
            if let Err(why) = act(executor, &confirm, cfg, hub, &view, &action, false, &mut done).await {
                ended = Some(why);
                break;
            }
            actions += 1;
            if click {
                changed(executor, &view.to_driver_prompt(60)).await?;
            }
        }
        plain += 1;
    }
    if plain == steps.len() {
        ended = Some(Ended::Finished("every step is done".into()));
    }

    // The model takes over from the first step that needs looking.
    let ended = 'drive: loop {
        if let Some(ended) = ended.take() {
            break ended;
        }
        if redirected() {
            break Ended::HandedBack("the user changed the request".into());
        }
        let snap = executor.uia.snapshot_foreground(160).await?;
        if snap.window.process_name != process {
            break Ended::HandedBack(format!("{} came to the front", snap.window.process_name));
        }
        let screen = snap.to_driver_prompt(60);
        let (ids, fields) = shown_ids(&screen);
        let request = driver_request(goal, steps, &done, &screen);
        let model = buadive_providers::shared_onejev();
        if let Err(e) = model.ready().await {
            break Ended::HandedBack(format!("the local model didn't start: {e:#}"));
        }
        let reply = match tokio::time::timeout(Duration::from_secs(6), model.infer_driver(&request, &ids, &fields)).await {
            Ok(Ok(reply)) => reply,
            Ok(Err(e)) => break Ended::HandedBack(format!("the local model failed: {e:#}")),
            Err(_) => break Ended::HandedBack("the local model took too long".into()),
        };
        looked(&reply.raw_ril, reply.elapsed_ms);

        match reply.commands.as_slice() {
            [ReflexDecision::Noop] => {
                waits += 1;
                if waits > WAITS {
                    break Ended::HandedBack("the screen stayed the same".into());
                }
                done.push("wait".into());
                changed(executor, &screen).await?;
                continue;
            }
            [ReflexDecision::Done(summary)] => break Ended::Finished(summary.clone()),
            [ReflexDecision::Escalate { reason, .. }] => break Ended::HandedBack(reason.clone()),
            _ => {}
        }
        waits = 0;
        // The same reply on the same screen did nothing the first time.
        let command = (screen.clone(), reply.raw_ril.clone());
        if last.as_ref() == Some(&command) {
            break Ended::HandedBack(format!("{} changed nothing", reply.raw_ril));
        }
        last = Some(command);
        looks += 1;
        lone = if lone_press(&reply.commands) { lone + 1 } else { 0 };

        let mut may_navigate = false;
        for (at, decision) in reply.commands.into_iter().enumerate() {
            if redirected() {
                break 'drive Ended::HandedBack("the user changed the request".into());
            }
            let (planned, asked) = match decision {
                ReflexDecision::Confirm(action) => (vec![action.step], true),
                ReflexDecision::Actions { steps, .. } => (steps.into_iter().map(|s| s.step).collect(), false),
                _ => break 'drive Ended::HandedBack(format!("{} is not a driving command", reply.raw_ril)),
            };
            let Some(mut action) = merge(planned) else {
                break 'drive Ended::HandedBack(format!("{} is more than one step", reply.raw_ril));
            };
            // Later commands were chosen before the earlier ones ran: find their control again,
            // and look afresh if it went or something came up over it.
            let newer = match at {
                0 => None,
                _ => Some(executor.uia.snapshot_foreground(160).await?),
            };
            if let (Some(newer), Some(id)) = (&newer, action.args["id"].as_str()) {
                let Some(id) = refind(&snap, newer, id) else { break };
                action.args["id"] = id.into();
            }
            let view = newer.as_ref().unwrap_or(&snap);
            if let Some(text) = action.args["text"].as_str() {
                if !said(text, goal, steps) {
                    break 'drive Ended::HandedBack(format!("it wanted to type \"{text}\", which nobody asked for"));
                }
                if action.args["id"].is_null() && !view.nodes.iter().any(|n| n.has_focus && n.role == "edit") {
                    break 'drive Ended::HandedBack("it wanted to type with no field focused".into());
                }
            }
            if let Err(why) = act(executor, &confirm, cfg, hub, view, &action, asked, &mut done).await {
                break 'drive why;
            }
            actions += 1;
            if actions >= budget {
                break 'drive Ended::HandedBack("it was taking too many steps".into());
            }
            // A button may bring up another screen, so nothing chosen on this one follows it.
            if matches!(action.tool.as_str(), "click" | "select") {
                may_navigate = true;
                break;
            }
        }
        if may_navigate {
            changed(executor, &screen).await?;
        } else {
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
        // A look takes about 2 s on a laptop GPU. One control a look, as when it keeps opening
        // a dropdown, or far more looks than steps, is slower than the planner doing the rest.
        if lone >= LONE_PRESSES || looks >= steps.len() + 2 {
            break Ended::HandedBack("it was slow going".into());
        }
    };
    Ok(Report { done, ended, elapsed: started.elapsed() })
}

/// Whether a reply only presses one control: work the planner does faster, several at once.
fn lone_press(commands: &[ReflexDecision]) -> bool {
    let press = |step: &PlannedStep| matches!(step.tool.as_str(), "click" | "select");
    match commands {
        [ReflexDecision::Confirm(action)] => press(&action.step),
        [ReflexDecision::Actions { steps, .. }] => matches!(steps.as_slice(), [only] if press(&only.step)),
        _ => false,
    }
}

/// One action on `view`, after approval when it needs it, written into the history. The error
/// says why driving ends.
#[allow(clippy::too_many_arguments)]
async fn act(
    executor: &ToolExecutor,
    confirm: &Option<Confirm>,
    cfg: &AppConfig,
    hub: &SteeringHub,
    view: &UiSnapshot,
    action: &PlannedStep,
    asked: bool,
    done: &mut Vec<String>,
) -> std::result::Result<(), Ended> {
    let target = action.args["id"].as_str().and_then(|id| view.find_node(Some(id), None));
    let label = target.map(|n| short(&n.name)).unwrap_or_default();
    if cfg.confirm_dialog_enabled {
        let risk = executor.approval_label(&action.tool, &action.args, Some(view));
        if let Some(what) = risk.or_else(|| asked.then(|| label.clone())) {
            if !approved(confirm, action, &what, view).await {
                return Err(Ended::Refused(what));
            }
        }
    }
    let ran = executor.execute_observed(&action.tool, &action.args, Some(view), cfg, false, Some(hub.clone())).await;
    let failed = |e: anyhow::Error| Ended::HandedBack(format!("{} failed: {e:#}", history(action, &label)));
    let ran = ran.map_err(failed)?;
    tracing::debug!("drive {}: {}", history(action, &label), ran.output);
    if !landed(executor, cfg, hub, view, action).await.map_err(failed)? {
        return Err(Ended::HandedBack(format!("the text didn't go into \"{label}\"")));
    }
    done.push(history(action, &label));
    Ok(())
}

/// Reads a filled field back and types once more if the text isn't there: a screen still
/// settling can swallow the keys. False when it still isn't.
async fn landed(
    executor: &ToolExecutor,
    cfg: &AppConfig,
    hub: &SteeringHub,
    view: &UiSnapshot,
    action: &PlannedStep,
) -> Result<bool> {
    // Only typing that replaces the field: typing again can't double it.
    let (Some(id), Some(text), true) =
        (action.args["id"].as_str(), action.args["text"].as_str(), action.args["clear"] == true)
    else {
        return Ok(true);
    };
    let now = executor.uia.snapshot_foreground(160).await?;
    if holds(view, &now, id, text) {
        return Ok(true);
    }
    let Some(id) = refind(view, &now, id) else { return Ok(true) };
    let mut again = action.args.clone();
    again["id"] = id.as_str().into();
    tracing::debug!("drive typing \"{text}\" again");
    executor.execute_observed(&action.tool, &again, Some(&now), cfg, false, Some(hub.clone())).await?;
    let after = executor.uia.snapshot_foreground(160).await?;
    Ok(holds(&now, &after, &id, text))
}

/// Whether the field `id` of `before` now holds `text`. True when there is no saying: it went,
/// something came up over it, or it shows no value.
fn holds(before: &UiSnapshot, now: &UiSnapshot, id: &str, text: &str) -> bool {
    let Some(node) = refind(before, now, id).and_then(|id| now.find_node(Some(&id), None)) else { return true };
    match &node.value {
        Some(value) => value.contains(text.trim()),
        None => node.is_protected || !node.actions.contains(&UiAction::Value),
    }
}

/// A step the planner spelled out well enough to carry out without asking the model.
#[derive(Debug, PartialEq)]
enum Spelled {
    Click(String),
    Tick(String, bool),
    Fill { field: String, text: String },
}

/// Reads `Click Save`, `Tick "Direct only"` or `Type London into To`. Anything else is for the model.
fn spelled(step: &str) -> Option<Spelled> {
    let step = step.trim().trim_end_matches('.');
    let lower = step.to_ascii_lowercase();
    let quoted = |s: &str| {
        let s = s.trim();
        s.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(s).to_owned()
    };
    let control = |s: &str| {
        let s = s.trim();
        let s = if s.to_ascii_lowercase().starts_with("the ") { &s[4..] } else { s };
        Some(quoted(s)).filter(|s| !s.is_empty())
    };
    let after = |verb: &str| lower.starts_with(verb).then(|| &step[verb.len()..]);
    if let Some(rest) = ["click ", "press ", "hit ", "tap "].into_iter().find_map(after) {
        return control(rest).map(Spelled::Click);
    }
    for (verbs, on) in [
        (["tick ", "check ", "turn on ", "enable "], true),
        (["untick ", "uncheck ", "turn off ", "disable "], false),
    ] {
        if let Some(rest) = verbs.into_iter().find_map(after) {
            return control(rest).map(|name| Spelled::Tick(name, on));
        }
    }
    let rest = ["type ", "enter "].into_iter().find_map(after)?;
    let lower = rest.to_ascii_lowercase();
    let (at, joint) = lower.rfind(" into ").map(|at| (at, 6)).or_else(|| lower.rfind(" in ").map(|at| (at, 4)))?;
    let text = quoted(&rest[..at]);
    control(&rest[at + joint..]).filter(|_| !text.is_empty()).map(|field| Spelled::Fill { field, text })
}

/// The one control of these roles with this name, allowing for a trailing "button" or "field".
fn named<'a>(snap: &'a UiSnapshot, roles: &[&str], name: &str) -> Option<&'a UiNode> {
    let plain = |s: &str| s.trim().trim_end_matches([':', '…', '*']).trim().to_lowercase();
    let full = plain(name);
    let short = [" button", " link", " field", " box", " checkbox", " tab"]
        .iter()
        .find_map(|kind| full.strip_suffix(kind));
    // Something over the page comes first: a step meant for the page waits for the model.
    let covered = snap.nodes.iter().any(|n| n.layer.is_some());
    [Some(full.as_str()), short].into_iter().flatten().find_map(|wanted| {
        let mut found = snap
            .driver_nodes()
            .into_iter()
            .filter(|n| roles.contains(&n.role.as_str()) && plain(&n.name) == wanted && (!covered || n.layer.is_some()));
        match (found.next(), found.next()) {
            (Some(only), None) => Some(only),
            _ => None,
        }
    })
}

/// The action a spelled-out step means on this screen. `Some(None)` when the screen already has
/// what it asks for, `None` when the screen doesn't name exactly one control for it.
fn ground(snap: &UiSnapshot, step: &Spelled) -> Option<Option<PlannedStep>> {
    let planned = |tool: &str, args: Value| PlannedStep { tool: tool.into(), args };
    Some(match step {
        Spelled::Click(name) => {
            let node = named(snap, &["btn", "link", "tab", "item", "menu"], name)?;
            Some(planned("click", json!({"id": node.id})))
        }
        Spelled::Tick(name, on) => {
            let node = named(snap, &["chk"], name)?;
            let already = node.state.as_deref() == Some(if *on { "checked" } else { "unchecked" });
            (!already).then(|| planned("toggle", json!({"id": node.id})))
        }
        Spelled::Fill { field, text } => {
            let node = named(snap, &["edit"], field)?;
            let already = node.value.as_deref() == Some(text.as_str());
            (!already).then(|| planned("type_text", json!({"id": node.id, "text": text, "clear": true})))
        }
    })
}

/// Looks for the control a spelled-out step names, giving a screen that is still loading a second.
async fn await_control(
    executor: &ToolExecutor,
    step: &Spelled,
    process: &str,
) -> Result<Option<(UiSnapshot, Option<PlannedStep>)>> {
    let until = Instant::now() + Duration::from_secs(1);
    loop {
        let snap = executor.uia.snapshot_foreground(160).await?;
        if snap.window.process_name != process {
            return Ok(None);
        }
        if let Some(action) = ground(&snap, step) {
            return Ok(Some((snap, action)));
        }
        if Instant::now() >= until {
            return Ok(None);
        }
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
}

/// Waits until the screen reads differently from `seen` and then holds still, so nothing acts on
/// a screen that is still reacting. A browser fills its tree in bit by bit, so a late control of
/// the old screen looks like a change. Focus moving doesn't count. Gives up after 1.5 seconds.
async fn changed(executor: &ToolExecutor, seen: &str) -> Result<()> {
    let until = Instant::now() + Duration::from_millis(1500);
    let seen = unfocused(seen);
    let (mut previous, mut since) = (String::new(), Instant::now());
    loop {
        tokio::time::sleep(Duration::from_millis(60)).await;
        let now = unfocused(&executor.uia.snapshot_foreground(160).await?.to_driver_prompt(60));
        if now != previous {
            (previous, since) = (now, Instant::now());
        }
        let held = previous != seen && since.elapsed() >= Duration::from_millis(250);
        if held || Instant::now() >= until {
            return Ok(());
        }
    }
}

fn unfocused(screen: &str) -> String {
    screen.replace(" *FOCUS*", "")
}

/// The control `id` of `before` in a newer snapshot: the same role and name, counted in order.
/// `None` when it is gone, or a menu or dialog has come up that wasn't there.
fn refind(before: &UiSnapshot, now: &UiSnapshot, id: &str) -> Option<String> {
    let seen: HashSet<String> = before.nodes.iter().map(UiNode::fingerprint).collect();
    if now.nodes.iter().any(|n| n.layer.is_some() && !seen.contains(&n.fingerprint())) {
        return None;
    }
    let target = before.find_node(Some(id), None)?;
    let key = target.fingerprint();
    let nth = before.nodes.iter().filter(|n| n.fingerprint() == key).position(|n| n.id == target.id)?;
    now.nodes.iter().filter(|n| n.fingerprint() == key).nth(nth).map(|n| n.id.clone())
}

async fn approved(confirm: &Option<Confirm>, action: &PlannedStep, what: &str, snap: &UiSnapshot) -> bool {
    let Some(handler) = confirm.clone() else { return false };
    let mut shown = action.args.clone();
    shown["name"] = what.into();
    let caption = crate::executor::action_caption(&action.tool, &shown);
    let window = snap.window.title.clone();
    let detail = shown.to_string();
    tokio::task::spawn_blocking(move || handler(&caption, &window, &detail)).await.unwrap_or(false)
}

/// A click and the typing after it are one field being filled.
fn merge(mut planned: Vec<PlannedStep>) -> Option<PlannedStep> {
    match planned.len() {
        1 => planned.pop(),
        2 if planned[0].tool == "click" && planned[1].tool == "type_text" => {
            let text = planned[1].args["text"].clone();
            let id = planned[0].args["id"].clone();
            Some(PlannedStep { tool: "type_text".into(), args: json!({"id": id, "text": text, "clear": true}) })
        }
        _ => None,
    }
}

/// Typed text has to come from the request or the plan.
fn said(text: &str, goal: &str, steps: &[String]) -> bool {
    let flat = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    let wanted = flat(text);
    !wanted.is_empty() && (flat(goal).contains(&wanted) || steps.iter().any(|s| flat(s).contains(&wanted)))
}

/// The ids the model was shown, and those among them that take text.
fn shown_ids(screen: &str) -> (Vec<&str>, Vec<&str>) {
    let shown: Vec<(&str, &str)> = screen
        .lines()
        .filter_map(|line| {
            let line = match line.strip_prefix('[') {
                Some(rest) => rest.split_once("] ")?.1,
                None => line,
            };
            let mut words = line.split(' ');
            let id = words.next()?;
            (id.len() > 1 && id.starts_with('e') && id[1..].bytes().all(|b| b.is_ascii_digit()))
                .then(|| (id, words.next().unwrap_or_default()))
        })
        .collect();
    let fields = shown.iter().filter(|(_, role)| matches!(*role, "edit" | "combo")).map(|(id, _)| *id).collect();
    (shown.into_iter().map(|(id, _)| id).collect(), fields)
}

/// A label or value as the training history wrote it.
fn short(text: &str) -> String {
    let text: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let text = text.trim();
    match text.char_indices().nth(40) {
        None => text.to_owned(),
        Some(_) => text.chars().take(39).chain(['…']).collect(),
    }
}

/// The action as the training history wrote it.
fn history(action: &PlannedStep, label: &str) -> String {
    let arg = |key: &str| action.args[key].as_str().unwrap_or_default();
    match action.tool.as_str() {
        "type_text" => format!("type \"{}\" in \"{label}\"", short(arg("text"))),
        "scroll" => format!("scroll {}", arg("direction")),
        "hotkey" => format!("press {}", arg("keys")),
        tool => format!("{tool} \"{label}\""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use buadive_uia::UiLayer;

    #[test]
    fn a_click_then_typing_fills_one_field() {
        let step = |tool: &str, args: Value| PlannedStep { tool: tool.into(), args };
        let filled = merge(vec![step("click", json!({"id": "e5"})), step("type_text", json!({"text": "London"}))]).unwrap();
        assert_eq!((filled.tool.as_str(), filled.args["id"].as_str()), ("type_text", Some("e5")));
        assert_eq!(history(&filled, "To"), r#"type "London" in "To""#);
        assert!(merge(vec![step("click", json!({"id": "e1"})), step("click", json!({"id": "e2"}))]).is_none());
    }

    #[test]
    fn a_lone_press_is_told_from_a_filled_form() {
        let reply = |tools: &[&str]| {
            let steps = tools
                .iter()
                .map(|tool| buadive_providers::stream_parser::StreamedAction {
                    seq: 0,
                    step: PlannedStep { tool: (*tool).into(), args: json!({"id": "e1"}) },
                    invalidates_elements: false,
                    is_consequential: false,
                })
                .collect();
            ReflexDecision::Actions { steps, done_summary: None }
        };
        assert!(lone_press(&[reply(&["click"])]) && lone_press(&[reply(&["select"])]));
        assert!(!lone_press(&[reply(&["type_text"])]) && !lone_press(&[reply(&["click", "type_text"])]));
        assert!(!lone_press(&[reply(&["type_text"]), reply(&["click"])]));
    }

    #[test]
    fn a_batch_finds_its_controls_again_and_stops_for_a_dialog() {
        let node = |id: &str, name: &str| UiNode { id: id.into(), role: "btn".into(), name: name.into(), ..Default::default() };
        let snap = |nodes: Vec<UiNode>| UiSnapshot { nodes, ..Default::default() };
        let before = snap(vec![node("e1", "Add"), node("e2", "Add"), node("e3", "Save")]);
        let shifted = snap(vec![node("e4", "Add"), node("e6", "Add"), node("e9", "Save")]);
        assert_eq!(refind(&before, &shifted, "e2").as_deref(), Some("e6"));
        assert_eq!(refind(&before, &shifted, "e3").as_deref(), Some("e9"));
        assert_eq!(refind(&before, &snap(vec![node("e1", "Add")]), "e3"), None);
        let mut popup = shifted.clone();
        popup.nodes.push(UiNode { layer: Some(UiLayer::Dialog), ..node("e10", "Discard?") });
        assert_eq!(refind(&before, &popup, "e3"), None);
    }

    #[test]
    fn spelled_out_steps_need_no_model() {
        let fill = |field: &str, text: &str| Some(Spelled::Fill { field: field.into(), text: text.into() });
        assert_eq!(spelled("Type London into To."), fill("To", "London"));
        assert_eq!(spelled("Enter \"meet in Paris\" in the Notes field"), fill("Notes field", "meet in Paris"));
        assert_eq!(spelled("Click the Submit button"), Some(Spelled::Click("Submit button".into())));
        assert_eq!(spelled("Untick Direct flights only"), Some(Spelled::Tick("Direct flights only".into(), false)));
        assert_eq!(spelled("Set Priority to Low"), None);
        assert_eq!(spelled("Type London"), None);
    }

    #[test]
    fn a_spelled_step_acts_only_on_the_one_control_it_names() {
        let node = |id: &str, role: &str, name: &str| {
            UiNode { id: id.into(), role: role.into(), name: name.into(), ..Default::default() }
        };
        let mut snap = UiSnapshot {
            nodes: vec![
                node("e1", "edit", "To:"),
                UiNode { state: Some("checked".into()), ..node("e2", "chk", "Direct only") },
                node("e3", "btn", "Submit"),
                node("e4", "btn", "Choose"),
                node("e5", "btn", "Choose"),
            ],
            ..Default::default()
        };
        let act = |step: &str, snap: &UiSnapshot| ground(snap, &spelled(step).unwrap());
        assert_eq!(act("Type Rome into To", &snap).flatten().unwrap().args["id"], "e1");
        assert_eq!(act("Click the Submit button", &snap).flatten().unwrap().args["id"], "e3");
        assert!(matches!(act("Tick Direct only", &snap), Some(None)), "already ticked");
        assert!(act("Click Choose", &snap).is_none(), "two of them");
        assert!(act("Click Continue", &snap).is_none());
        snap.nodes.push(UiNode { layer: Some(UiLayer::Dialog), ..node("e6", "btn", "Accept all") });
        assert!(act("Click Submit", &snap).is_none(), "behind a dialog");
        assert!(act("Click Accept all", &snap).is_some());
    }

    #[test]
    fn a_filled_field_is_read_back() {
        let field = |value: Option<&str>| UiSnapshot {
            nodes: vec![UiNode {
                id: "e1".into(),
                role: "edit".into(),
                name: "Name".into(),
                value: value.map(Into::into),
                actions: vec![UiAction::Value],
                ..Default::default()
            }],
            ..Default::default()
        };
        let before = field(None);
        assert!(holds(&before, &field(Some("Sam Lee")), "e1", "Sam Lee"));
        assert!(!holds(&before, &field(None), "e1", "Sam Lee"), "still empty");
        assert!(!holds(&before, &field(Some("Sa")), "e1", "Sam Lee"), "cut short");
        assert!(holds(&before, &UiSnapshot::default(), "e1", "Sam Lee"), "the field went");
    }

    #[test]
    fn only_asked_for_words_are_typed() {
        let plan = vec!["Type London into To".to_owned()];
        assert!(said("london", "find flights", &plan));
        assert!(said("Dubai", "flights to  Dubai please", &[]));
        assert!(!said("hunter2", "find flights", &plan));
        assert!(!said("", "find flights", &plan));
    }

    /// Scores the installed adapter on held-out examples through the app's own request path:
    /// `BUADIVE_DRIVER_EVAL=val_unseen.jsonl cargo test -p buadive-agent --release --lib
    /// driver_on_examples -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore = "needs the driver adapter, a llama-server and BUADIVE_DRIVER_EVAL"]
    async fn driver_on_examples() {
        let path = std::env::var("BUADIVE_DRIVER_EVAL").expect("BUADIVE_DRIVER_EVAL");
        let limit = std::env::var("BUADIVE_DRIVER_LIMIT").ok().and_then(|v| v.parse().ok()).unwrap_or(200);
        let rows: Vec<Value> = std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .take(limit)
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let model = buadive_providers::shared_onejev();
        let (mut right, mut times, mut kinds) = (0, Vec::new(), std::collections::BTreeMap::new());
        for row in &rows {
            let request = row["user"].as_str().unwrap();
            let (ids, fields) = shown_ids(request.split_once("SCREEN:\n").unwrap().1);
            let started = Instant::now();
            let got = model.infer_driver(request, &ids, &fields).await;
            times.push(started.elapsed().as_millis() as u64);
            let got = got.map(|reply| reply.raw_ril).unwrap_or_else(|e| format!("error: {e:#}"));
            let target = row["target"].as_str().unwrap();
            let ok = got == target;
            right += usize::from(ok);
            let kind = kinds.entry(row["kind"].as_str().unwrap_or("?").to_owned()).or_insert((0, 0));
            kind.0 += usize::from(ok);
            kind.1 += 1;
            if !ok {
                println!("want {target}\n got {got}");
            }
        }
        model.shutdown().await; // or the test waits on the server's error output forever
        times.sort_unstable();
        println!(
            "exact {right}/{} ({:.1}%), p50 {} ms, p90 {} ms, by kind {kinds:?}",
            rows.len(),
            100.0 * right as f64 / rows.len().max(1) as f64,
            times[times.len() / 2],
            times[times.len() * 9 / 10],
        );
    }

    /// Drives the window in front: `BUADIVE_DRIVE_STEPS` is a JSON list of steps and
    /// `BUADIVE_DRIVE_GOAL` the request.
    #[tokio::test]
    #[ignore = "acts on the window in front"]
    async fn drive_front_window() {
        let _ = tracing_subscriber::fmt().with_env_filter("buadive_agent::drive=debug").try_init();
        let steps: Vec<String> = serde_json::from_str(&std::env::var("BUADIVE_DRIVE_STEPS").expect("steps")).unwrap();
        let goal = std::env::var("BUADIVE_DRIVE_GOAL").expect("goal");
        let uia = buadive_uia::UiaEngine::start().unwrap();
        let executor = ToolExecutor::new(uia, None, buadive_cursor::AppCatalog::new_indexed());
        let mut cfg = AppConfig::default();
        cfg.animate_cursor = false;
        cfg.onejev_enabled = true;
        let hub = SteeringHub::new();
        let looked = |command: &str, ms: u64| println!("model {ms} ms: {command}");
        // Loaded beforehand, as a run does while the planner thinks.
        buadive_providers::shared_onejev().ready().await.unwrap();
        let report = run(&executor, None, &cfg, &hub, &goal, &steps, looked).await.unwrap();
        println!("{report}");
        buadive_providers::shared_onejev().shutdown().await;
    }

    #[test]
    fn ids_come_from_the_screen_text() {
        let screen = "WIN: \"e9 e10\" (chrome.exe)\n[dialog] e12 btn \"OK\"\ne3 edit \"e4\"\n... (+5 more)\n";
        assert_eq!(shown_ids(screen), (vec!["e12", "e3"], vec!["e3"]));
        assert_eq!(short(&"x".repeat(50)).chars().count(), 40);
    }
}
