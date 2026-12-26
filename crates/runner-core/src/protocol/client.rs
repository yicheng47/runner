use super::{Request, Response};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteDispatch {
    Unsent,
    PossiblyDispatched,
    HostError(crate::companion::ErrorCode),
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, thiserror::Error)]
#[error("{message}")]
pub struct ClientError {
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_dispatch: Option<Box<RemoteDispatch>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_gate: Option<super::runtime::RuntimeVersionGate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_error: Option<Box<super::worktree::WorktreeError>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_error: Option<Box<crate::attachments::RemoteUploadError>>,
    /// True when the error comes from WSL2 configuration/preflight/version
    /// checks so the desktop UI can offer `Open Settings → Agents` without
    /// substring matching (#988).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wsl_settings_hint: bool,
}
impl ClientError {
    pub fn msg(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            version_gate: None,
            worktree_error: None,
            upload_error: None,
            remote_dispatch: None,
            wsl_settings_hint: false,
        }
    }

    pub fn remote_unsent(message: impl Into<String>) -> Self {
        Self {
            remote_dispatch: Some(Box::new(RemoteDispatch::Unsent)),
            ..Self::msg(message)
        }
    }

    pub fn wsl_msg(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            version_gate: None,
            worktree_error: None,
            upload_error: None,
            remote_dispatch: None,
            wsl_settings_hint: true,
        }
    }

    pub fn upload(error: crate::attachments::RemoteUploadError) -> Self {
        Self {
            message: error.to_string(),
            version_gate: None,
            worktree_error: None,
            upload_error: Some(Box::new(error)),
            remote_dispatch: None,
            wsl_settings_hint: false,
        }
    }

    pub fn worktree_error(&self) -> Option<&super::worktree::WorktreeError> {
        self.worktree_error.as_deref()
    }

    pub fn upload_error(&self) -> Option<&crate::attachments::RemoteUploadError> {
        self.upload_error.as_deref()
    }
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct ClientEvent {
    pub name: String,
    pub payload: serde_json::Value,
}
impl std::fmt::Debug for ClientEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut event = f.debug_struct("ClientEvent");
        event.field("name", &self.name);
        if self.name.starts_with("remote/") || self.name == "session/clipboard" {
            event.field("payload", &"[redacted]");
        } else {
            event.field("payload", &self.payload);
        }
        event.finish()
    }
}

#[derive(Debug)]
pub enum EventError {
    Lagged(u64),
    Closed,
}
pub trait EventSubscription: Send {
    fn recv(
        &mut self,
    ) -> Pin<Box<dyn Future<Output = Result<ClientEvent, EventError>> + Send + '_>>;
}
pub trait Transport: Send + Sync {
    fn call(&self, request: Request) -> Result<Response, ClientError>;
    fn subscribe(&self) -> Box<dyn EventSubscription>;
    fn reconnect(&self) -> Result<(), ClientError> {
        Err(ClientError::msg("manual recovery is unavailable"))
    }
    fn attach(
        &self,
        _session_id: &str,
    ) -> Result<super::terminal::TerminalAttachment, ClientError> {
        Err(ClientError::msg("terminal attachment is unavailable"))
    }
    fn attach_with_graphics(
        &self,
        session_id: &str,
        _claim_graphics: bool,
        _replaces_subscriber: u64,
    ) -> Result<super::terminal::TerminalAttachment, ClientError> {
        self.attach(session_id)
    }
    fn attach_remote(
        &self,
        _config: crate::remote::RemoteTerminal,
    ) -> Result<super::terminal::TerminalAttachment, ClientError> {
        Err(ClientError::msg(
            "remote terminal attachment is unavailable",
        ))
    }
    fn input(&self, _session_id: &str, _bytes: &[u8]) -> Result<(), ClientError> {
        Err(ClientError::msg("terminal input is unavailable"))
    }
    fn typed_input(
        &self,
        session_id: &str,
        input: super::terminal::InputEvent,
        bytes: &[u8],
    ) -> Result<(), ClientError> {
        let _ = self.call(Request::terminal_observe_input {
            session_id: session_id.to_owned(),
            input,
        });
        self.input(session_id, bytes)
    }
    fn observe_terminals(
        &self,
        _observer: std::sync::Weak<dyn super::terminal::TerminalLifecycle>,
    ) {
    }
    fn resize(
        &self,
        _session_id: &str,
        _subscriber_id: u64,
        _cols: u16,
        _rows: u16,
        _cell_width: u16,
        _cell_height: u16,
    ) {
    }
    fn graphics_ack(&self, _session_id: &str, _ack: super::terminal::GraphicsAck) {}
}
#[derive(Clone)]
pub struct DaemonClient {
    pub(super) transport: Arc<dyn Transport>,
}
impl DaemonClient {
    pub fn new(transport: Arc<dyn Transport>) -> Self {
        Self { transport }
    }
    pub fn subscribe(&self) -> Box<dyn EventSubscription> {
        self.transport.subscribe()
    }
    pub fn reconnect(&self) -> Result<(), ClientError> {
        self.transport.reconnect()
    }
    pub fn attach(
        &self,
        session_id: &str,
    ) -> Result<super::terminal::TerminalAttachment, ClientError> {
        self.transport.attach(session_id)
    }
    pub fn attach_with_graphics(
        &self,
        session_id: &str,
        claim_graphics: bool,
        replaces_subscriber: u64,
    ) -> Result<super::terminal::TerminalAttachment, ClientError> {
        self.transport
            .attach_with_graphics(session_id, claim_graphics, replaces_subscriber)
    }
    pub fn attach_remote(
        &self,
        config: crate::remote::RemoteTerminal,
    ) -> Result<super::terminal::TerminalAttachment, ClientError> {
        self.transport.attach_remote(config)
    }
    pub fn input(&self, session_id: &str, bytes: &[u8]) -> Result<(), ClientError> {
        self.transport.input(session_id, bytes)
    }
    pub fn typed_input(
        &self,
        session_id: &str,
        input: super::terminal::InputEvent,
        bytes: &[u8],
    ) -> Result<(), ClientError> {
        self.transport.typed_input(session_id, input, bytes)
    }
    pub fn observe_terminals(
        &self,
        observer: std::sync::Weak<dyn super::terminal::TerminalLifecycle>,
    ) {
        self.transport.observe_terminals(observer);
    }
    pub fn resize(
        &self,
        session_id: &str,
        subscriber_id: u64,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
    ) {
        self.transport.resize(
            session_id,
            subscriber_id,
            cols,
            rows,
            cell_width,
            cell_height,
        );
    }
    pub fn graphics_ack(&self, session_id: &str, ack: super::terminal::GraphicsAck) {
        self.transport.graphics_ack(session_id, ack);
    }
}

pub type ClientResult<T> = Result<T, ClientError>;

impl From<String> for ClientError {
    fn from(message: String) -> Self {
        Self::msg(message)
    }
}
impl From<&str> for ClientError {
    fn from(message: &str) -> Self {
        Self::msg(message)
    }
}
