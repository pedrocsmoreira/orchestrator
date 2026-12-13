use crate::{HarnessConfig, IdePreset, TerminalPreset};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Auto-detection result for a built-in ACP harness preset on a host machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedHarness {
    pub preset: HarnessConfig,
    pub installed: bool,
    pub resolved_path: Option<PathBuf>,
}

/// Auto-detection result for an installed IDE or external terminal preset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedTool<T> {
    pub preset: T,
    pub installed: bool,
    pub resolved_path: Option<PathBuf>,
}

/// Snapshot of installed ACP CLIs, IDEs, and external terminals on a host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DetectedEnvironment {
    pub harnesses: Vec<DetectedHarness>,
    pub ides: Vec<DetectedTool<IdePreset>>,
    pub terminals: Vec<DetectedTool<TerminalPreset>>,
}

/// Outcome of a live ACP v1 `initialize` connection test for a harness config.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessTestResult {
    pub ok: bool,
    pub resolved_path: Option<PathBuf>,
    pub agent_name: Option<String>,
    pub agent_version: Option<String>,
    pub protocol_version: Option<String>,
    pub elapsed_ms: u64,
    pub message: String,
}
