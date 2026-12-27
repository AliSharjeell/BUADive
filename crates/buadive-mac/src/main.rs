//! Command-line BUA Dive for macOS.
#[cfg(target_os = "macos")]
mod cli;

#[cfg(target_os = "macos")]
fn main() -> anyhow::Result<()> {
    cli::main()
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("buadive-mac only runs on macOS. Use buadive on Windows.");
    std::process::exit(1);
}
