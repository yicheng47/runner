use serde::{Deserialize, Serialize};

pub use runner_core::protocol::model::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptLayout {
    Native,
    FirstTurn,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptDeliverySnapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<PromptLayout>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member_instructions: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_developer_prefix: Option<String>,
}

impl PromptDeliverySnapshot {
    pub fn is_empty(&self) -> bool {
        self.layout.is_none()
            && self.member_instructions.is_none()
            && self.codex_developer_prefix.is_none()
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
    pub prompt_delivery: PromptDeliverySnapshot,
}
