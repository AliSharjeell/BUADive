//! Releases only carry a Windows installer, so macOS builds are updated from source.
use anyhow::Result;

pub async fn check() -> Result<String> {
    Ok("Built from source. Pull and rebuild to update.".into())
}

pub fn ready() -> bool {
    false
}

pub fn restart() {}

pub fn finish() -> Result<()> {
    Ok(())
}
