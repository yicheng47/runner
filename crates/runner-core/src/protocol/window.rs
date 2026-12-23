use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
/// What a window is currently looking at. Granularity is mission-id /
/// session-id, not full URL — two windows on the same mission but different
/// inner tabs are still "looking at the same mission" (spec decision 1).
///
/// Serialized adjacently-tagged as
/// `{ "type": "Mission", "value": "<id>" }` so the shape survives in
/// persisted window state.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", content = "value")]
pub enum Subject {
    Mission(String),
    DirectChat(String),
    /// The in-memory registry scopes a remote session to its host fingerprint.
    RemoteChat {
        computer: String,
        session: String,
    },
    /// The in-memory registry scopes a remote mission to its host fingerprint.
    RemoteMission {
        computer: String,
        mission: String,
    },
}

/// One window's row in the registry. `owned_subjects` records the explicit
/// control owners chosen by the daemon (`WindowRegistry`), while `focused_at`
/// records OS focus recency for attention/cascade and serves only as a legacy
/// fallback when no entry explicitly owns `subject`. `subjects` is every
/// subject the window has on screen — one for a single-pane surface, one per
/// pane in a split tab.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowEntry {
    pub label: String,
    pub subjects: Vec<Subject>,
    #[serde(default)]
    pub owned_subjects: Vec<Subject>,
    #[serde(default)]
    pub viewed_session_id: Option<String>,
    pub focused_at: DateTime<Utc>,
    pub focused: bool,
}
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct SecondaryState {
    pub secondary: bool,
    pub primary_label: Option<String>,
}

pub fn allocate_label() -> String {
    format!("window-{}", ulid::Ulid::new())
}

pub fn cascade_reference(entries: &[WindowEntry], new_label: &str) -> Option<String> {
    entries
        .iter()
        .filter(|entry| entry.label != new_label)
        .max_by(|left, right| left.focused_at.cmp(&right.focused_at))
        .map(|entry| entry.label.clone())
}

pub fn is_secondary_for(
    entries: &[WindowEntry],
    my_label: &str,
    subject: &Subject,
) -> SecondaryState {
    if entries
        .iter()
        .any(|entry| entry.label == my_label && entry.owned_subjects.contains(subject))
    {
        return SecondaryState::default();
    }
    if let Some(owner) = entries
        .iter()
        .find(|entry| entry.label != my_label && entry.owned_subjects.contains(subject))
    {
        return SecondaryState {
            secondary: true,
            primary_label: Some(owner.label.clone()),
        };
    }

    let mut primary_focus = entries
        .iter()
        .find(|entry| entry.label == my_label)
        .map(|entry| entry.focused_at);
    let mut primary_label = None;
    for entry in entries {
        if entry.label == my_label || !entry.subjects.contains(subject) {
            continue;
        }
        if primary_focus.is_none_or(|focused_at| entry.focused_at > focused_at) {
            primary_focus = Some(entry.focused_at);
            primary_label = Some(entry.label.clone());
        }
    }
    SecondaryState {
        secondary: primary_label.is_some(),
        primary_label,
    }
}
