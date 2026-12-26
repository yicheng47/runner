use thiserror::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoleRejection {
    NotRunning,
    SpawnPending,
    HandleInUse,
    HandleRemoved,
    FirstTurnTooLarge,
    NotInMission,
    AlreadyRemoved,
    NoSession,
    Resuming,
}

impl RoleRejection {
    pub(crate) const ALL: [Self; 9] = [
        Self::NotRunning,
        Self::SpawnPending,
        Self::HandleInUse,
        Self::HandleRemoved,
        Self::FirstTurnTooLarge,
        Self::NotInMission,
        Self::AlreadyRemoved,
        Self::NoSession,
        Self::Resuming,
    ];

    pub fn safe_companion_message(message: &str) -> Option<&'static str> {
        Self::ALL
            .into_iter()
            .map(Self::companion_message)
            .find(|allowed| *allowed == message)
    }

    pub(crate) const fn companion_message(self) -> &'static str {
        match self {
            Self::NotRunning => "The mission is not running.",
            Self::SpawnPending => {
                "A session in this mission is still starting; try again once it is up."
            }
            Self::HandleInUse => "That handle is already in use in this mission.",
            Self::HandleRemoved => {
                "That handle was already removed from this mission; choose another handle."
            }
            Self::FirstTurnTooLarge => "The mission brief is too large to launch that role.",
            Self::NotInMission => "That role is not in this mission.",
            Self::AlreadyRemoved => "That role was already removed from this mission.",
            Self::NoSession => "That role has no session in this mission.",
            Self::Resuming => "That role is being resumed or restarted; try again once it is up.",
        }
    }
}

#[derive(Debug, Error)]
pub enum Error {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("sqlite pool: {0}")]
    Pool(#[from] r2d2::Error),

    #[error("json: {0}")]
    Json(#[from] serde_json::Error),

    #[error("io: {0}")]
    Io(#[from] std::io::Error),

    #[error("direct input timed out after {timeout_ms} ms waiting for session {session_id}")]
    DirectInputTimeout { session_id: String, timeout_ms: u64 },

    #[error("path unavailable ({reason}): {}", path.display())]
    PathUnavailable {
        path: std::path::PathBuf,
        reason: &'static str,
    },

    #[error("git {subcommand} timed out after {timeout_ms} ms in {}", dir.display())]
    GitTimeout {
        subcommand: String,
        dir: std::path::PathBuf,
        timeout_ms: u64,
    },

    #[error(transparent)]
    RuntimeVersionGate(#[from] runner_core::protocol::runtime::RuntimeVersionGate),

    #[error("{0}")]
    Wsl(String),

    #[error("{message}")]
    RoleRejected {
        kind: RoleRejection,
        message: String,
    },

    #[error("{message}")]
    Worktree {
        error: runner_core::protocol::WorktreeError,
        message: String,
    },

    #[error(transparent)]
    RemoteRequest(Box<runner_core::protocol::ClientError>),

    #[error("{0}")]
    RemoteUpload(#[from] runner_core::attachments::RemoteUploadError),

    #[error("{0}")]
    Msg(String),
}

impl Error {
    pub fn role_rejected(kind: RoleRejection, message: impl Into<String>) -> Self {
        Self::RoleRejected {
            kind,
            message: message.into(),
        }
    }

    pub fn worktree(
        error: runner_core::protocol::WorktreeError,
        message: impl Into<String>,
    ) -> Self {
        Self::Worktree {
            error,
            message: message.into(),
        }
    }

    pub fn context(self, context: &str) -> Self {
        match self {
            Self::RemoteRequest(_)
            | Self::RuntimeVersionGate(_)
            | Self::PathUnavailable { .. }
            | Self::GitTimeout { .. } => self,
            Self::Worktree { error, message } => Self::Worktree {
                error,
                message: format!("{context}: {message}"),
            },
            Self::Wsl(msg) => Self::Wsl(format!("{context}: {msg}")),
            error => Self::msg(format!("{context}: {error}")),
        }
    }

    pub fn into_client_error(self) -> runner_core::protocol::ClientError {
        if let Self::RemoteRequest(error) = self {
            return *error;
        }
        let message = self.to_string();
        let wsl_settings_hint = matches!(self, Self::Wsl(_));
        let (version_gate, worktree_error, upload_error) = match self {
            Self::RuntimeVersionGate(gate) => (Some(gate), None, None),
            Self::Worktree { error, .. } => (None, Some(error), None),
            Self::RemoteUpload(error) => (None, None, Some(error)),
            _ => (None, None, None),
        };
        runner_core::protocol::ClientError {
            message,
            version_gate,
            worktree_error: worktree_error.map(Box::new),
            upload_error: upload_error.map(Box::new),
            remote_dispatch: None,
            wsl_settings_hint,
        }
    }

    pub fn msg(s: impl Into<String>) -> Self {
        Error::Msg(s.into())
    }

    pub fn wsl(s: impl Into<String>) -> Self {
        Error::Wsl(s.into())
    }

    pub fn is_path_unavailable(&self) -> bool {
        matches!(self, Self::PathUnavailable { .. })
    }

    pub fn is_timeout(&self) -> bool {
        matches!(
            self,
            Self::PathUnavailable { .. }
                | Self::GitTimeout { .. }
                | Self::DirectInputTimeout { .. }
        )
    }
}

// Lift shared-core errors into the app error so command code can `?` across
// the boundary. We flatten to existing variants rather than adding a `Core`
// wrapper that'd need its own Display.
impl From<runner_core::Error> for Error {
    fn from(e: runner_core::Error) -> Self {
        match e {
            runner_core::Error::Io(err) => Error::Io(err),
            runner_core::Error::Json(err) => Error::Json(err),
            runner_core::Error::Msg(s) => Error::Msg(s),
        }
    }
}

impl serde::Serialize for Error {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl From<runner_core::protocol::ClientError> for Error {
    fn from(error: runner_core::protocol::ClientError) -> Self {
        if error.remote_dispatch.is_some() {
            Self::RemoteRequest(Box::new(error))
        } else if let Some(gate) = error.version_gate {
            Self::RuntimeVersionGate(gate)
        } else if let Some(worktree_error) = error.worktree_error {
            Self::Worktree {
                error: *worktree_error,
                message: error.message,
            }
        } else if let Some(upload_error) = error.upload_error {
            Self::RemoteUpload(*upload_error)
        } else if error.wsl_settings_hint {
            Self::Wsl(error.message)
        } else {
            Self::msg(error.message)
        }
    }
}
