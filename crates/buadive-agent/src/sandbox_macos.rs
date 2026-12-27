//! The sandbox target is a Win32 window. On macOS only live desktop tests are available.
use crate::harness::AgentHarness;
use crate::testcase::{TestCaseResult, TestMode};
use anyhow::{Result, bail};
use buadive_core::AppConfig;
use std::path::Path;

#[derive(Debug, Clone, Default)]
pub struct SandboxState {
    pub submitted_text: String,
    pub turbo_enabled: bool,
    pub counter: i32,
    pub status_label: String,
}

pub struct SandboxHandle {
    pub hwnd: isize,
}

impl SandboxHandle {
    pub fn spawn() -> Result<Self> {
        bail!("The sandbox window is only available on Windows")
    }

    pub fn state(&self) -> SandboxState {
        SandboxState::default()
    }

    pub fn close(self) {}
}

pub fn run_sandbox_window_process(_state_file: &Path) -> Result<()> {
    bail!("The sandbox window is only available on Windows")
}

pub async fn run_sandbox_deterministic_tests(_harness: &AgentHarness, _cfg: &AppConfig) -> Vec<TestCaseResult> {
    vec![TestCaseResult {
        name: "Sandbox controls".into(), mode: TestMode::Sandbox, passed: false, steps: 0, duration_ms: 0,
        details: "The sandbox window is only available on Windows.".into(), run_id: None,
    }]
}
