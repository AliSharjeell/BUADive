//! First macOS port of BUA Dive: read the screen, click and type from the command line.

mod agent;
mod ax;
mod input;
mod keys;
mod provider;
mod screen;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "buadive-mac", version, about = "Read the screen, click and type on macOS")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Carry out a task, using Claude Code CLI as the model
    Run {
        task: String,
        /// claude or opencode
        #[arg(long, default_value = "claude")]
        provider: String,
        /// Blank uses sonnet for Claude, and OpenCode's own default
        #[arg(long, default_value = "")]
        model: String,
        /// Path to the provider's command-line tool
        #[arg(long)]
        cli: Option<std::path::PathBuf>,
        #[arg(long, default_value_t = 25)]
        max_steps: usize,
    },
    /// Show which macOS permissions this process has
    Doctor,
    /// List apps with on-screen windows, frontmost first
    Apps,
    /// List the controls of an app's focused window (default: frontmost app)
    Dump {
        #[arg(long)]
        app: Option<String>,
        #[arg(long, default_value_t = 200)]
        max: usize,
        #[arg(long)]
        json: bool,
    },
    /// Save the main display as a PNG whose pixels match click coordinates
    Screenshot { path: std::path::PathBuf },
    /// Click at a point
    Click {
        x: f64,
        y: f64,
        #[arg(long)]
        right: bool,
        #[arg(long, conflicts_with = "right")]
        double: bool,
    },
    /// Type text into the focused field
    Type { text: String },
    /// Press a key or combination, such as enter or cmd+l
    Key { combo: String },
    /// Scroll at a point; positive amounts scroll down
    Scroll {
        x: f64,
        y: f64,
        #[arg(allow_negative_numbers = true)]
        amount: i32,
    },
}

fn require_accessibility() -> Result<()> {
    if !ax::is_trusted() {
        bail!(
            "Accessibility permission is off. Allow your terminal app under System Settings > \
             Privacy & Security > Accessibility, then restart it."
        );
    }
    Ok(())
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Run { task, provider, model, cli, max_steps } => {
            require_accessibility()?;
            if let Err(error) = provider::Provider::new(&provider, &model, cli)
                .and_then(|p| agent::run(&task, p, max_steps)) {
                println!("{}", serde_json::json!({"event": "error", "text": format!("{error:#}")}));
                std::process::exit(1);
            }
        }
        Command::Doctor => {
            let mark = |ok| if ok { "ok" } else { "MISSING" };
            println!("Accessibility (dump, click, type): {}", mark(ax::is_trusted()));
            println!("Screen Recording (screenshot, window titles): {}", mark(screen::can_capture()));
        }
        Command::Apps => {
            for app in screen::apps() {
                println!("{}\t{}", app.pid, app.name);
            }
        }
        Command::Dump { app, max, json } => {
            require_accessibility()?;
            let target = screen::find_app(app.as_deref())?;
            let snapshot = ax::snapshot(target.pid, &target.name, max)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&snapshot)?);
            } else {
                print!("{}", snapshot.to_text());
            }
        }
        Command::Screenshot { path } => screen::capture(&path)?,
        Command::Click { x, y, right, double } => {
            require_accessibility()?;
            input::click(x, y, right, if double { 2 } else { 1 })?;
        }
        Command::Type { text } => {
            require_accessibility()?;
            if ax::focused_is_secure() {
                bail!("The focused field is a password field. Type that yourself.");
            }
            input::type_text(&text)?;
        }
        Command::Key { combo } => {
            require_accessibility()?;
            input::press(keys::parse(&combo)?)?;
        }
        Command::Scroll { x, y, amount } => {
            require_accessibility()?;
            input::scroll(x, y, amount)?;
        }
    }
    Ok(())
}
