//! The `drive` tool: Dive-Vision does the planner's routine steps itself from the control tree,
//! one look and one command at a time, and hands back when it can't tell what to do. It can only
//! name controls on the screen, type words from the request or the plan, and goes through the
//! same approval as the planner.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{ensure, Result};
use buadive_core::{AppConfig, SteeringHub};
use buadive_providers::local::driver::driver_request;
use buadive_providers::{PlannedStep, ReflexDecision};
use buadive_uia::UiSnapshot;
use serde_json::{json, Value};

use crate::executor::ToolExecutor;

pub(crate) type Confirm = Arc<dyn Fn(&str, &str, &str) -> bool + Send + Sync>;

/// Waits in a row on an unchanged screen before handing back.
const WAITS: usize = 8;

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
    let budget = steps.len() * 3 + 5;
    let mut done: Vec<String> = Vec::new();
    let mut process: Option<String> = None;
    let mut last: Option<(String, String)> = None;
    let (mut waits, mut actions) = (0, 0);
    let ended = loop {
        if hub.is_cancelled() || hub.redirect_epoch() != redirects {
            break Ended::HandedBack("the user changed the request".into());
        }
        let snap = executor.uia.snapshot_foreground(160).await?;
        match &process {
            None => process = Some(snap.window.process_name.clone()),
            Some(first) if *first != snap.window.process_name => {
                break Ended::HandedBack(format!("{} came to the front", snap.window.process_name));
            }
            Some(_) => {}
        }
        let screen = snap.to_driver_prompt(60);
        let ids = shown_ids(&screen);
        let request = driver_request(goal, steps, &done, &screen);
        let model = buadive_providers::shared_onejev();
        let reply = match tokio::time::timeout(Duration::from_secs(6), model.infer_driver(&request, &ids)).await {
            Ok(Ok(reply)) => reply,
            Ok(Err(e)) => break Ended::HandedBack(format!("the local model failed: {e:#}")),
            Err(_) => break Ended::HandedBack("the local model took too long".into()),
        };
        looked(&reply.raw_ril, reply.elapsed_ms);

        let (planned, asked) = match reply.decision {
            ReflexDecision::Noop => {
                waits += 1;
                if waits > WAITS {
                    break Ended::HandedBack("the screen stayed the same".into());
                }
                done.push("wait".into());
                tokio::time::sleep(Duration::from_millis(250)).await;
                continue;
            }
            ReflexDecision::Done(summary) => break Ended::Finished(summary),
            ReflexDecision::Escalate { reason, .. } => break Ended::HandedBack(reason),
            ReflexDecision::Confirm(action) => (vec![action.step], true),
            ReflexDecision::Actions { steps, .. } => (steps.into_iter().map(|s| s.step).collect(), false),
            _ => break Ended::HandedBack(format!("{} is not a driving command", reply.raw_ril)),
        };
        waits = 0;
        // The same command on the same screen did nothing the first time.
        let command = (screen, reply.raw_ril.clone());
        if last.as_ref() == Some(&command) {
            break Ended::HandedBack(format!("{} changed nothing", reply.raw_ril));
        }
        last = Some(command);

        let Some(action) = merge(planned) else {
            break Ended::HandedBack(format!("{} is more than one step", reply.raw_ril));
        };
        if let Some(text) = action.args["text"].as_str() {
            if !said(text, goal, steps) {
                break Ended::HandedBack(format!("it wanted to type \"{text}\", which nobody asked for"));
            }
            if action.args["id"].is_null() && !snap.nodes.iter().any(|n| n.has_focus && n.role == "edit") {
                break Ended::HandedBack("it wanted to type with no field focused".into());
            }
        }
        let target = action.args["id"].as_str().and_then(|id| snap.find_node(Some(id), None));
        let label = target.map(|n| short(&n.name)).unwrap_or_default();
        if cfg.confirm_dialog_enabled {
            let risk = executor.approval_label(&action.tool, &action.args, Some(&snap));
            if let Some(what) = risk.or_else(|| asked.then(|| label.clone())) {
                if !approved(&confirm, &action, &what, &snap).await {
                    break Ended::Refused(what);
                }
            }
        }
        if let Err(e) = executor
            .execute_observed(&action.tool, &action.args, Some(&snap), cfg, false, Some(hub.clone()))
            .await
        {
            break Ended::HandedBack(format!("{} failed: {e:#}", history(&action, &label)));
        }
        done.push(history(&action, &label));
        actions += 1;
        if actions >= budget {
            break Ended::HandedBack("it was taking too many steps".into());
        }
        // Long enough for the app to react before the next look.
        tokio::time::sleep(Duration::from_millis(80)).await;
    };
    Ok(Report { done, ended, elapsed: started.elapsed() })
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

/// The ids the model was shown.
fn shown_ids(screen: &str) -> Vec<&str> {
    screen
        .lines()
        .filter_map(|line| {
            let line = match line.strip_prefix('[') {
                Some(rest) => rest.split_once("] ")?.1,
                None => line,
            };
            let id = line.split(' ').next()?;
            (id.len() > 1 && id.starts_with('e') && id[1..].bytes().all(|b| b.is_ascii_digit())).then_some(id)
        })
        .collect()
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

    #[test]
    fn a_click_then_typing_fills_one_field() {
        let step = |tool: &str, args: Value| PlannedStep { tool: tool.into(), args };
        let filled = merge(vec![step("click", json!({"id": "e5"})), step("type_text", json!({"text": "London"}))]).unwrap();
        assert_eq!((filled.tool.as_str(), filled.args["id"].as_str()), ("type_text", Some("e5")));
        assert_eq!(history(&filled, "To"), r#"type "London" in "To""#);
        assert!(merge(vec![step("click", json!({"id": "e1"})), step("click", json!({"id": "e2"}))]).is_none());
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
            let screen = request.split_once("SCREEN:\n").unwrap().1;
            let started = Instant::now();
            let got = model.infer_driver(request, &shown_ids(screen)).await;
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
        times.sort_unstable();
        println!(
            "exact {right}/{} ({:.1}%), p50 {} ms, p90 {} ms, by kind {kinds:?}",
            rows.len(),
            100.0 * right as f64 / rows.len().max(1) as f64,
            times[times.len() / 2],
            times[times.len() * 9 / 10],
        );
    }

    #[test]
    fn ids_come_from_the_screen_text() {
        let screen = "WIN: \"e9 e10\" (chrome.exe)\n[dialog] e12 btn \"OK\"\ne3 edit \"e4\"\n... (+5 more)\n";
        assert_eq!(shown_ids(screen), ["e12", "e3"]);
        assert_eq!(short(&"x".repeat(50)).chars().count(), 40);
    }
}
