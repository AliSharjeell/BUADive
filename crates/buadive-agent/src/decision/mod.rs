//! Deterministic local decision making that answers before any cloud LLM turn:
//! the GS1 controller, the shortcut router, the numbered-control engine and the
//! optional Linux navigation decision model (`jev_navigation`), the `drive` tool's local
//! model and the rules that find the control a plan step names.

pub mod controller;
pub(crate) mod drive;
#[cfg(target_os = "linux")]
pub(crate) mod jev_navigation;
pub(crate) mod local;
pub mod numbers;
pub mod resolve;
