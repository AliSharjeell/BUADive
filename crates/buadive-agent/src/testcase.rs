//! End-to-end test cases driven by the configured model.
use crate::harness::AgentHarness;
use crate::sandbox::SandboxHandle;
use buadive_core::AppConfig;
use serde::{Deserialize, Serialize};
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TestMode {
    Sandbox,
    Live,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestCaseResult {
    pub name: String,
    pub mode: TestMode,
    pub passed: bool,
    pub steps: usize,
    pub duration_ms: u64,
    pub details: String,
    pub run_id: Option<String>,
}

/// Runs an end-to-end LLM-driven test case in either Sandbox or Live Desktop mode.
pub async fn run_test_case(
    harness: &AgentHarness,
    cfg: &AppConfig,
    name: impl Into<String>,
    goal: impl Into<String>,
    mode: TestMode,
) -> TestCaseResult {
    let name = name.into();
    let goal = goal.into();
    let started = Instant::now();

    let sandbox = if mode == TestMode::Sandbox {
        SandboxHandle::spawn().ok()
    } else {
        None
    };
    if mode == TestMode::Sandbox && sandbox.is_none() {
        return TestCaseResult {
            name, mode, passed: false, steps: 0,
            duration_ms: started.elapsed().as_millis() as u64,
            details: "Could not open the sandbox. Desktop left untouched.".into(),
            run_id: None,
        };
    }
    let pinned = sandbox.as_ref().map(|s| s.hwnd);

    let outcome = harness.run_task(&goal, cfg.clone(), pinned).await;

    let mut passed = false;
    let details;
    let mut steps = 0;
    let mut run_id = None;

    match outcome {
        Ok(out) => {
            steps = out.steps_taken;
            run_id = Some(out.run_id);
            if let Some(ref sb) = sandbox {
                let st = sb.state();
                passed = out.success
                    && (!st.submitted_text.is_empty() || st.counter > 0 || st.turbo_enabled);
                details = format!("Agent: {} | Sandbox: {}", out.summary, st.status_label);
            } else {
                passed = out.success;
                details = out.summary;
            }
        }
        Err(e) => {
            details = format!("Error: {e:#}");
        }
    }

    if let Some(sb) = sandbox {
        sb.close();
    }

    TestCaseResult {
        name,
        mode,
        passed,
        steps,
        duration_ms: started.elapsed().as_millis() as u64,
        details,
        run_id,
    }
}
