use anyhow::{Context, Result, anyhow, ensure};
use base64::Engine;
use buadive_agent::{AgentHarness, ToolExecutor};
use buadive_core::{AppConfig, ProviderKind, ReasoningEffort, SteerEvent, SteeringHub, TraceStore};
use buadive_cursor::{AppCatalog, CursorAnimator, ScreenResolution, ScreenshotScope, capture_screenshot};
use buadive_providers::ProviderEngine;
use buadive_uia::{UiaEngine, UiaEventWatcher, WindowInfo};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "buadive-mac", version, about = "BUA Dive computer-use agent for macOS (command line)")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Show whether macOS allows control and screenshots
    Permissions {
        /// Open the macOS permission prompts
        #[arg(long)]
        request: bool,
    },
    /// List open windows
    Windows,
    /// Print the controls the agent sees
    Dump {
        /// Read this app's window without bringing it forward
        #[arg(long)]
        app: Option<String>,
        #[arg(long, default_value_t = 60)]
        max_nodes: usize,
    },
    /// Save a screenshot as the agent sees it
    Shot {
        out: String,
        #[arg(long, default_value = "720p")]
        resolution: String,
        #[arg(long)]
        screen: bool,
    },
    /// Run a task. Hold Esc to stop it
    Run {
        goal: String,
        #[arg(long, default_value = "claude")]
        provider: String,
        #[arg(long)]
        model: Option<String>,
        #[arg(long, default_value = "low")]
        effort: String,
        /// Stop after this many planning turns
        #[arg(long, default_value_t = 20)]
        max_steps: usize,
        #[arg(long)]
        trace_out: Option<String>,
    },
}

pub fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()))
        .init();
    let command = Cli::parse().command;
    // The cursor and highlights are windows, which macOS serves from the main thread.
    buadive_macos::app::run_with_overlays(move || dispatch(command))?
}

fn dispatch(command: Commands) -> Result<()> {
    tokio::runtime::Builder::new_multi_thread().enable_all().build()?.block_on(async {
        match command {
            Commands::Permissions { request } => permissions(request),
            Commands::Windows => {
                for w in UiaEngine::start()?.list_windows().await? {
                    println!("{}", describe(&w));
                }
                Ok(())
            }
            Commands::Dump { app, max_nodes } => dump(app, max_nodes).await,
            Commands::Shot { out, resolution, screen } => {
                let scope = if screen { ScreenshotScope::Screen } else { ScreenshotScope::Window };
                let shot = capture_screenshot(ScreenResolution::from_str_loose(&resolution), scope, &[])?;
                std::fs::write(&out, base64::engine::general_purpose::STANDARD.decode(&shot.base64_data)?)?;
                println!("Saved {}x{} screenshot to {out}", shot.img_width, shot.img_height);
                Ok(())
            }
            Commands::Run { goal, provider, model, effort, max_steps, trace_out } => {
                run(goal, provider, model, effort, max_steps, trace_out).await
            }
        }
    })
}

fn permissions(request: bool) -> Result<()> {
    if request {
        buadive_macos::request_permissions();
    }
    let state = |ok| if ok { "granted" } else { "missing" };
    println!("Accessibility:    {}", state(buadive_macos::accessibility_granted()));
    println!("Screen Recording: {}", state(buadive_macos::screen_capture_granted()));
    if !buadive_macos::accessibility_granted() || !buadive_macos::screen_capture_granted() {
        println!("\nEnable your terminal app under System Settings > Privacy & Security, then restart the terminal.");
    }
    Ok(())
}

fn describe(w: &WindowInfo) -> String {
    let r = w.rect;
    let mark = if w.is_foreground { "*" } else if w.is_minimized { "-" } else { " " };
    format!("{mark} {:<8} {:<22} \"{}\" [{},{}..{},{}]", w.hwnd, w.process_name, w.title, r.left, r.top, r.right, r.bottom)
}

async fn dump(app: Option<String>, max_nodes: usize) -> Result<()> {
    let uia = UiaEngine::start()?;
    let snap = match app {
        Some(app) => {
            let query = app.to_lowercase();
            let window = uia.list_windows().await?.into_iter()
                .find(|w| w.process_name.to_lowercase().contains(&query))
                .ok_or_else(|| anyhow!("no open window belongs to '{app}'"))?;
            uia.snapshot_window(window.hwnd, max_nodes).await?
        }
        None => uia.snapshot_foreground(max_nodes).await?,
    };
    print!("{}", snap.to_compact_prompt(max_nodes));
    Ok(())
}

async fn run(
    goal: String, provider: String, model: Option<String>, effort: String, max_steps: usize, trace_out: Option<String>,
) -> Result<()> {
    buadive_macos::require_accessibility()?;
    let mut cfg = AppConfig::load();
    cfg.provider = ProviderKind::from_id(&provider).with_context(|| format!("unknown provider '{provider}'"))?;
    cfg.reasoning_effort = ReasoningEffort::from_str_loose(&effort).with_context(|| format!("unknown effort '{effort}'"))?;
    cfg.max_steps = max_steps;
    if let Some(model) = model {
        cfg.model = model;
    }
    cfg.normalize_model_variant();

    let hub = SteeringHub::new();
    let traces = TraceStore::new();
    let uia = UiaEngine::start()?;
    buadive_cursor::watch_escape(hub.clone());
    let cursor = CursorAnimator::start(hub.clone(), cfg.human_override_enabled)?;
    let providers = ProviderEngine::new();
    let executor = ToolExecutor::new(uia.clone(), Some(cursor), AppCatalog::new_indexed());
    let harness = AgentHarness::new(providers.clone(), executor, traces.clone(), hub.clone());
    let watcher = UiaEventWatcher::start(uia, hub.clone(), cfg.dom_debounce_ms, tokio::runtime::Handle::current())?;
    let harness = harness.with_dom_watch_flag(watcher.active_flag());

    println!("{} | {} ({})\nGoal: {goal}\nHold Esc to stop.\n", cfg.provider.display_name(), cfg.model, cfg.reasoning_effort.label());
    let mut events = hub.subscribe();
    let words = goal.split_whitespace().count();
    let outcome = harness.run_with_events(SteerEvent::text_final(&goal, words), cfg, None, None, &mut events).await;
    providers.shutdown_all().await;
    let outcome = outcome?;

    if let Some(run) = traces.get_run(&outcome.run_id) {
        let trace = run.to_markdown();
        match trace_out {
            Some(path) => {
                std::fs::write(&path, trace)?;
                println!("Trace saved to {path}");
            }
            None => println!("{trace}"),
        }
    }
    println!("\n{}", outcome.summary);
    ensure!(outcome.success, "the task did not finish successfully");
    Ok(())
}
