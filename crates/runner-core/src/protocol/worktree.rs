use super::files::WorktreeKind;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Requested git worktree for a new chat, terminal, or mission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct WorktreeSpec {
    pub branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
}

/// Default base ref used when creating a worktree without an explicit base.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeDefaultBase {
    /// Display name, e.g. `"origin/main"`, `"main"`, or `"HEAD"`.
    pub branch: String,
    pub main_checkout: PathBuf,
}

/// Result of checking a candidate worktree branch name before creation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum WorktreeNameCheck {
    NewBranch { base: String, path: PathBuf },
    ExistingBranch { commit: String, path: PathBuf },
    AlreadyCheckedOut { path: PathBuf },
    Invalid { reason: String },
}

/// A repository worktree reported by `worktree_list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeItem {
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    pub kind: WorktreeKind,
    pub locked: bool,
    pub prunable: bool,
    /// True for linked worktrees directly inside `<main_checkout>/.worktrees/`.
    pub managed: bool,
}

/// Result of `worktree_list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeList {
    pub main_checkout: PathBuf,
    pub worktrees: Vec<WorktreeItem>,
}

/// Result of `worktree_create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeCreated {
    pub path: PathBuf,
    pub branch: String,
    pub main_checkout: PathBuf,
    /// True when a new worktree folder was added; false when reusing an existing checkout.
    pub created: bool,
}

/// Result of `worktree_remove`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeRemoved {
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

/// How a missing worktree's branch resolves for restore.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingWorktreeBranchState {
    Surviving,
    Ambiguous,
    Gone,
}

/// Checkout state of a working directory, including missing worktrees.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum WorktreeCheckout {
    Git {
        top: PathBuf,
        main_checkout: PathBuf,
        kind: WorktreeKind,
        managed: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        commit: Option<String>,
        missing: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        missing_branch: Option<MissingWorktreeBranchState>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        candidate_branches: Vec<String>,
    },
    Plain {
        missing: bool,
    },
}

/// Typed worktree failure category preserved from the host through Companion and `ClientError`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorktreeErrorKind {
    #[serde(rename = "branchGone")]
    BranchGone,
    #[serde(rename = "branchAmbiguous")]
    BranchAmbiguous,
    #[serde(rename = "recreateFailed")]
    RecreateFailed,
    #[serde(rename = "checkoutReappeared")]
    CheckoutReappeared,
    #[serde(rename = "siblingBusy")]
    SiblingBusy,
    #[serde(rename = "invalidInput")]
    InvalidInput,
    #[serde(rename = "occupied")]
    Occupied,
    #[serde(rename = "dirty")]
    Dirty,
    #[serde(rename = "staleTarget")]
    StaleTarget,
    #[serde(untagged)]
    Unrecognized(String),
}

/// Structured worktree failure carried over Companion and `ClientError` without raw command output.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeError {
    pub kind: WorktreeErrorKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidate_branches: Vec<String>,
}

impl WorktreeError {
    pub fn branch_gone() -> Self {
        Self {
            kind: WorktreeErrorKind::BranchGone,
            candidate_branches: Vec::new(),
        }
    }

    pub fn branch_ambiguous(candidate_branches: Vec<String>) -> Self {
        Self {
            kind: WorktreeErrorKind::BranchAmbiguous,
            candidate_branches,
        }
    }

    pub fn recreate_failed() -> Self {
        Self {
            kind: WorktreeErrorKind::RecreateFailed,
            candidate_branches: Vec::new(),
        }
    }

    pub fn checkout_reappeared() -> Self {
        Self {
            kind: WorktreeErrorKind::CheckoutReappeared,
            candidate_branches: Vec::new(),
        }
    }

    pub fn sibling_busy() -> Self {
        Self {
            kind: WorktreeErrorKind::SiblingBusy,
            candidate_branches: Vec::new(),
        }
    }

    pub fn invalid_input() -> Self {
        Self {
            kind: WorktreeErrorKind::InvalidInput,
            candidate_branches: Vec::new(),
        }
    }

    pub fn occupied() -> Self {
        Self {
            kind: WorktreeErrorKind::Occupied,
            candidate_branches: Vec::new(),
        }
    }

    pub fn dirty() -> Self {
        Self {
            kind: WorktreeErrorKind::Dirty,
            candidate_branches: Vec::new(),
        }
    }

    pub fn stale_target() -> Self {
        Self {
            kind: WorktreeErrorKind::StaleTarget,
            candidate_branches: Vec::new(),
        }
    }

    pub fn safe_message(&self) -> String {
        match &self.kind {
            WorktreeErrorKind::BranchGone => {
                "The worktree's branch no longer exists on the host.".into()
            }
            WorktreeErrorKind::BranchAmbiguous => {
                "Multiple local branches match the missing worktree on the host.".into()
            }
            WorktreeErrorKind::RecreateFailed => {
                "The host could not recreate the missing worktree.".into()
            }
            WorktreeErrorKind::CheckoutReappeared => {
                "That worktree checkout exists again on the host; try resuming normally.".into()
            }
            WorktreeErrorKind::SiblingBusy => {
                "Stop all mission members and wait until they are idle before restoring in the main checkout.".into()
            }
            WorktreeErrorKind::InvalidInput => {
                "Choose a valid branch name, base, and Git checkout on the host.".into()
            }
            WorktreeErrorKind::Occupied => {
                "The worktree is still in use by another chat, terminal, or mission on the host."
                    .into()
            }
            WorktreeErrorKind::Dirty => {
                "The worktree has uncommitted changes on the host and was not removed.".into()
            }
            WorktreeErrorKind::StaleTarget => {
                "The worktree changed, is locked, or is no longer eligible on the host.".into()
            }
            WorktreeErrorKind::Unrecognized(_) => {
                "The remote computer refused the worktree request.".into()
            }
        }
    }
}
