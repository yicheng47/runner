pub use runner_core::protocol::model::*;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptDelivery {
    #[default]
    Legacy,
    NativeFile,
    FirstTurn,
}

impl PromptDelivery {
    pub fn is_legacy(&self) -> bool {
        matches!(self, Self::Legacy)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchDefinition {
    pub claude_account: Option<runner_core::protocol::ClaudeSessionAccount>,
    pub command: String,
    pub args: Vec<String>,
    pub env: std::collections::BTreeMap<String, String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub codex_speed: Option<CodexSpeed>,
    pub system_prompt: Option<String>,
    pub prompt_delivery: PromptDelivery,
    pub native_member_instructions: Option<String>,
    pub execution_target: runner_core::wsl_paths::ExecutionTarget,
}
