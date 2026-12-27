//! Places files on the macOS pasteboard, like Cmd+C in Finder.
use anyhow::{Context, Result};
use arboard::Clipboard;
use std::path::PathBuf;

pub(super) fn write(files: &[PathBuf]) -> Result<()> {
    Clipboard::new().and_then(|mut cb| cb.set().file_list(files)).context("failed to copy files to the clipboard")
}
