// Cross-window coordination registry (impl 0018, spec 12; updated for #1563).
//
// Runner is a single backend process that can drive several GPUI windows at
// once. The backend stays the single source of truth: one
// `SessionManager`, one `RouterRegistry`, one `BusRegistry`. The only thing
// the windows need to *coordinate* is which subject (mission / direct chat /
// remote chat / remote mission) each is looking at, so two windows never
// write to the same PTY stdin.
//
// This module owns that map. Explicit subject ownership (`owners`) is tracked
// separately from OS focus recency (`focused` / `focused_at`): the first
// visible window to display a subject owns it; OS window focus never steals
// ownership. Control moves only on explicit `claim_subjects`
// (`window_take_control`) or when the current owner closes (`unregister`),
// hides (`mark_hidden`), or navigates away (`set_subjects`), at which point
// the surviving visible holder (tiebroken by `focused_at`) is promoted
// immediately.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use chrono::{DateTime, Utc};

pub use runner_core::protocol::window::Subject;

pub use runner_core::protocol::window::WindowEntry;

#[derive(Default)]
struct RegistryState {
    entries: HashMap<String, WindowEntry>,
    owners: HashMap<Subject, String>,
    hidden: HashSet<String>,
}

impl RegistryState {
    fn promote_subject(&mut self, subject: &Subject) {
        let best = self
            .entries
            .values()
            .filter(|entry| entry.subjects.contains(subject))
            .max_by(|a, b| {
                let a_visible = !self.hidden.contains(&a.label);
                let b_visible = !self.hidden.contains(&b.label);
                a_visible
                    .cmp(&b_visible)
                    .then_with(|| a.focused_at.cmp(&b.focused_at))
                    .then_with(|| b.label.cmp(&a.label))
            })
            .map(|entry| entry.label.clone());
        match best {
            Some(owner) => {
                self.owners.insert(subject.clone(), owner);
            }
            None => {
                self.owners.remove(subject);
            }
        }
    }

    fn owner_is_hidden(&self, subject: &Subject) -> bool {
        self.owners
            .get(subject)
            .is_some_and(|owner| self.hidden.contains(owner))
    }
}

/// In-memory coordination registry for open desktop windows, mirroring the
/// shape used by `BusRegistry` and `RouterRegistry`.
pub struct WindowRegistry {
    state: Mutex<RegistryState>,
}

impl WindowRegistry {
    pub fn new() -> Self {
        WindowRegistry {
            state: Mutex::new(RegistryState::default()),
        }
    }

    /// Insert a freshly-created window with no subject. Called the moment a
    /// GPUI window is built so the snapshot reflects it before the window
    /// surface has reported anything.
    pub fn register(&self, label: &str) {
        self.register_at(label, Utc::now());
    }

    /// Remove a window. Keyed off `WindowEvent::Destroyed` so it fires for the
    /// genuine close of a window. Any subject it owned immediately promotes
    /// the surviving visible holder (tiebroken by `focused_at`).
    pub fn unregister(&self, label: &str) {
        let mut state = self.state.lock().unwrap();
        state.entries.remove(label);
        state.hidden.remove(label);
        let dropped: Vec<Subject> = state
            .owners
            .iter()
            .filter(|(_, owner)| owner.as_str() == label)
            .map(|(subject, _)| subject.clone())
            .collect();
        for subject in dropped {
            state.promote_subject(&subject);
        }
    }

    /// Update a window's subjects without touching `focused_at` — navigating
    /// between routes (or re-arranging panes) is not a focus change. Upserts
    /// so a report that races ahead of `register` still lands.
    ///
    /// Adds a subject with no current visible owner to `label` automatically,
    /// leaves existing visible owners untouched, and promotes survivors for
    /// any owned subject `label` navigated away from.
    pub fn set_subjects(&self, label: &str, subjects: Vec<Subject>) {
        let mut state = self.state.lock().unwrap();
        match state.entries.get_mut(label) {
            Some(entry) => {
                if entry
                    .viewed_session_id
                    .as_ref()
                    .is_some_and(|id| !subjects.contains(&Subject::DirectChat(id.clone())))
                {
                    entry.viewed_session_id = None;
                }
                entry.subjects = subjects.clone();
            }
            None => {
                state.entries.insert(
                    label.to_string(),
                    WindowEntry {
                        label: label.to_string(),
                        subjects: subjects.clone(),
                        owned_subjects: Vec::new(),
                        viewed_session_id: None,
                        focused_at: Utc::now(),
                        focused: false,
                    },
                );
            }
        }
        let dropped: Vec<Subject> = state
            .owners
            .iter()
            .filter(|(subject, owner)| owner.as_str() == label && !subjects.contains(subject))
            .map(|(subject, _)| subject.clone())
            .collect();
        for subject in dropped {
            state.promote_subject(&subject);
        }
        let label_visible = !state.hidden.contains(label);
        for subject in subjects {
            let take = !state.owners.contains_key(&subject)
                || (label_visible && state.owner_is_hidden(&subject));
            if take {
                state.owners.insert(subject, label.to_string());
            }
        }
    }

    /// Explicitly transfer ownership of all listed subjects currently held by
    /// `label` (a whole tab or mission) to `label`.
    pub fn claim_subjects(&self, label: &str, subjects: &[Subject]) {
        let mut state = self.state.lock().unwrap();
        let Some(held) = state.entries.get(label).map(|entry| entry.subjects.clone()) else {
            return;
        };
        state.hidden.remove(label);
        for subject in subjects {
            if held.contains(subject) {
                state.owners.insert(subject.clone(), label.to_string());
            }
        }
    }

    pub fn set_viewed_session(&self, label: &str, session_id: Option<&str>) {
        if let Some(entry) = self.state.lock().unwrap().entries.get_mut(label) {
            entry.viewed_session_id = session_id
                .filter(|id| {
                    entry
                        .subjects
                        .contains(&Subject::DirectChat((*id).to_owned()))
                })
                .map(str::to_owned);
        }
    }

    /// Bump a window's `focused_at` to now — OS focus updates attention and
    /// cascade ordering, but never steals explicit subject ownership from
    /// another visible window.
    pub fn mark_focused(&self, label: &str) {
        self.mark_focused_at(label, Utc::now());
    }

    pub fn mark_blurred(&self, label: &str) {
        if let Some(entry) = self.state.lock().unwrap().entries.get_mut(label) {
            entry.focused = false;
        }
    }

    /// Demote a hidden window and promote any surviving visible holder for
    /// subjects it owned, while keeping its subjects intact so it stays
    /// primary if it is the sole holder.
    pub fn mark_hidden(&self, label: &str) {
        let mut state = self.state.lock().unwrap();
        state.hidden.insert(label.to_string());
        if let Some(entry) = state.entries.get_mut(label) {
            entry.focused_at = DateTime::<Utc>::MIN_UTC;
            entry.focused = false;
        }
        let owned: Vec<Subject> = state
            .owners
            .iter()
            .filter(|(_, owner)| owner.as_str() == label)
            .map(|(subject, _)| subject.clone())
            .collect();
        for subject in owned {
            state.promote_subject(&subject);
        }
    }

    /// Snapshot of every registered window, for the `window_focus_map`
    /// broadcast and the `window_list_subjects` hydrate-on-mount path.
    pub fn snapshot(&self) -> Vec<WindowEntry> {
        let state = self.state.lock().unwrap();
        let mut out: Vec<WindowEntry> = state
            .entries
            .values()
            .map(|entry| {
                let mut cloned = entry.clone();
                let mut owned = Vec::new();
                for subject in &cloned.subjects {
                    if state.owners.get(subject).map(String::as_str) == Some(cloned.label.as_str())
                        && !owned.contains(subject)
                    {
                        owned.push(subject.clone());
                    }
                }
                cloned.owned_subjects = owned;
                cloned
            })
            .collect();
        // Stable order so the broadcast payload is deterministic across
        // mutations (HashMap iteration order is not).
        out.sort_by(|a, b| a.label.cmp(&b.label));
        out
    }

    /// The explicit control owner for a subject, or `None` if no window holds it.
    pub fn primary_for(&self, subject: &Subject) -> Option<String> {
        self.state.lock().unwrap().owners.get(subject).cloned()
    }

    pub fn focused_direct_sessions(&self, label: &str) -> Vec<String> {
        self.state
            .lock()
            .unwrap()
            .entries
            .get(label)
            .filter(|entry| entry.focused)
            .into_iter()
            .filter_map(|entry| entry.viewed_session_id.clone())
            .collect()
    }

    pub fn any_focused_displaying(&self, session_ids: &[String]) -> bool {
        self.state.lock().unwrap().entries.values().any(|entry| {
            entry.focused
                && entry
                    .viewed_session_id
                    .as_ref()
                    .is_some_and(|id| session_ids.contains(id))
        })
    }

    // --- internals / test seams -----------------------------------------

    fn register_at(&self, label: &str, focused_at: DateTime<Utc>) {
        let mut state = self.state.lock().unwrap();
        state.hidden.remove(label);
        state.entries.insert(
            label.to_string(),
            WindowEntry {
                label: label.to_string(),
                subjects: Vec::new(),
                owned_subjects: Vec::new(),
                viewed_session_id: None,
                focused_at,
                focused: false,
            },
        );
    }

    /// `mark_focused` with an explicit timestamp. Upserts: a focus event for a
    /// window we somehow never registered still produces an entry rather than
    /// being dropped. Split out so tests can assert ordering without sleeping.
    fn mark_focused_at(&self, label: &str, focused_at: DateTime<Utc>) {
        let mut state = self.state.lock().unwrap();
        state.hidden.remove(label);
        let held = match state.entries.get_mut(label) {
            Some(entry) => {
                entry.focused_at = focused_at;
                entry.focused = true;
                entry.subjects.clone()
            }
            None => {
                state.entries.insert(
                    label.to_string(),
                    WindowEntry {
                        label: label.to_string(),
                        subjects: Vec::new(),
                        owned_subjects: Vec::new(),
                        viewed_session_id: None,
                        focused_at,
                        focused: true,
                    },
                );
                Vec::new()
            }
        };
        for subject in held {
            if !state.owners.contains_key(&subject) || state.owner_is_hidden(&subject) {
                state.owners.insert(subject, label.to_string());
            }
        }
    }
}

impl Default for WindowRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use runner_core::protocol::window::{is_secondary_for, SecondaryState};

    fn ts(secs: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(secs, 0).single().expect("valid ts")
    }

    #[test]
    fn register_unregister_round_trip() {
        let reg = WindowRegistry::new();
        reg.register("main");
        assert_eq!(reg.snapshot().len(), 1);
        assert_eq!(reg.snapshot()[0].label, "main");
        assert!(reg.snapshot()[0].subjects.is_empty());
        assert!(reg.snapshot()[0].owned_subjects.is_empty());

        reg.unregister("main");
        assert!(reg.snapshot().is_empty());
    }

    #[test]
    fn set_subjects_preserves_focused_at_and_assigns_first_owner() {
        let reg = WindowRegistry::new();
        reg.register_at("main", ts(100));
        reg.set_subjects("main", vec![Subject::Mission("m1".into())]);

        let snap = reg.snapshot();
        assert_eq!(snap[0].subjects, vec![Subject::Mission("m1".into())]);
        assert_eq!(snap[0].owned_subjects, vec![Subject::Mission("m1".into())]);
        // subject change is not a focus change — timestamp untouched.
        assert_eq!(snap[0].focused_at, ts(100));
    }

    #[test]
    fn mark_focused_bumps_timestamp() {
        let reg = WindowRegistry::new();
        reg.register_at("main", ts(100));
        reg.mark_focused_at("main", ts(200));
        assert_eq!(reg.snapshot()[0].focused_at, ts(200));
        assert!(reg.snapshot()[0].focused);
        reg.mark_blurred("main");
        assert!(!reg.snapshot()[0].focused);
        assert_eq!(reg.snapshot()[0].focused_at, ts(200));
    }

    #[test]
    fn only_focused_windows_count_as_viewing_direct_chats() {
        let reg = WindowRegistry::new();
        reg.register_at("main", ts(100));
        reg.register_at("window-a", ts(100));
        reg.set_subjects(
            "main",
            vec![
                Subject::DirectChat("a".into()),
                Subject::DirectChat("b".into()),
            ],
        );
        reg.set_subjects("window-a", vec![Subject::DirectChat("b".into())]);
        reg.set_viewed_session("main", Some("a"));
        reg.set_viewed_session("window-a", Some("b"));

        reg.mark_focused_at("main", ts(200));
        assert!(reg.any_focused_displaying(&["a".into()]));
        assert!(!reg.any_focused_displaying(&["b".into()]));
        assert_eq!(reg.focused_direct_sessions("main"), ["a"]);
        assert_eq!(
            reg.primary_for(&Subject::DirectChat("b".into())),
            Some("main".into())
        );

        reg.mark_blurred("main");
        assert!(!reg.any_focused_displaying(&["a".into(), "b".into()]));
        assert!(reg.focused_direct_sessions("main").is_empty());

        // Focusing window-a updates viewed attention without stealing ownership of b from main.
        reg.mark_focused_at("window-a", ts(300));
        assert!(!reg.any_focused_displaying(&["a".into()]));
        assert!(reg.any_focused_displaying(&["b".into()]));
        assert_eq!(
            reg.primary_for(&Subject::DirectChat("b".into())),
            Some("main".into())
        );
    }

    #[test]
    fn tab_switch_replaces_focused_visibility_and_promotes_dropped_subject() {
        let reg = WindowRegistry::new();
        reg.register_at("main", ts(100));
        reg.register_at("window-a", ts(90));
        reg.mark_focused_at("main", ts(200));
        reg.set_subjects("main", vec![Subject::DirectChat("a".into())]);
        reg.set_subjects("window-a", vec![Subject::DirectChat("a".into())]);
        reg.set_viewed_session("main", Some("a"));
        assert!(reg.any_focused_displaying(&["a".into()]));
        assert_eq!(
            reg.primary_for(&Subject::DirectChat("a".into())),
            Some("main".into())
        );

        reg.set_subjects(
            "main",
            vec![
                Subject::DirectChat("b".into()),
                Subject::DirectChat("c".into()),
            ],
        );
        assert!(!reg.any_focused_displaying(&["a".into()]));
        assert!(reg.focused_direct_sessions("main").is_empty());
        assert_eq!(
            reg.primary_for(&Subject::DirectChat("a".into())),
            Some("window-a".into())
        );
        reg.set_viewed_session("main", Some("b"));
        assert!(reg.any_focused_displaying(&["b".into()]));
        assert!(!reg.any_focused_displaying(&["c".into()]));
    }

    #[test]
    fn focus_does_not_steal_ownership_and_claim_subjects_transfers_atomically() {
        let reg = WindowRegistry::new();
        reg.register_at("main", ts(100));
        reg.register_at("window-a", ts(100));
        let subject = Subject::Mission("m1".into());
        reg.set_subjects("main", vec![subject.clone()]);
        reg.set_subjects("window-a", vec![subject.clone()]);

        // First holder owns m1; focusing window-a does NOT steal ownership.
        reg.mark_focused_at("main", ts(200));
        reg.mark_focused_at("window-a", ts(400));
        assert_eq!(reg.primary_for(&subject), Some("main".to_string()));
        let snap = reg.snapshot();
        assert_eq!(
            is_secondary_for(&snap, "window-a", &subject),
            SecondaryState {
                secondary: true,
                primary_label: Some("main".into()),
            }
        );
        assert_eq!(
            is_secondary_for(&snap, "main", &subject),
            SecondaryState::default()
        );

        // Explicit claim transfers ownership to window-a.
        reg.claim_subjects("window-a", std::slice::from_ref(&subject));
        assert_eq!(reg.primary_for(&subject), Some("window-a".to_string()));
        let snap = reg.snapshot();
        assert_eq!(
            is_secondary_for(&snap, "main", &subject),
            SecondaryState {
                secondary: true,
                primary_label: Some("window-a".into()),
            }
        );
        assert_eq!(
            is_secondary_for(&snap, "window-a", &subject),
            SecondaryState::default()
        );
    }

    #[test]
    fn claim_subjects_ignores_subjects_not_held_by_caller() {
        let reg = WindowRegistry::new();
        let a = Subject::DirectChat("a".into());
        let b = Subject::DirectChat("b".into());
        reg.register_at("main", ts(100));
        reg.register_at("window-a", ts(100));
        reg.set_subjects("main", vec![a.clone(), b.clone()]);
        reg.set_subjects("window-a", vec![a.clone()]);

        reg.claim_subjects("window-a", &[a.clone(), b.clone()]);
        assert_eq!(reg.primary_for(&a), Some("window-a".to_string()));
        assert_eq!(reg.primary_for(&b), Some("main".to_string()));
    }

    #[test]
    fn primary_promotes_most_recently_focused_survivor_when_primary_closes() {
        let reg = WindowRegistry::new();
        let subject = Subject::DirectChat("s1".into());
        reg.register_at("main", ts(100));
        reg.register_at("window-a", ts(100));
        reg.register_at("window-b", ts(100));
        reg.set_subjects("main", vec![subject.clone()]);
        reg.set_subjects("window-a", vec![subject.clone()]);
        reg.set_subjects("window-b", vec![subject.clone()]);
        reg.mark_focused_at("window-a", ts(200));
        reg.mark_focused_at("window-b", ts(350));
        reg.mark_focused_at("main", ts(500));
        assert_eq!(reg.primary_for(&subject), Some("main".to_string()));

        // Primary closes → most-recently-focused surviving visible holder is promoted.
        reg.unregister("main");
        assert_eq!(reg.primary_for(&subject), Some("window-b".to_string()));
    }

    #[test]
    fn mark_hidden_promotes_visible_holder_and_keeps_subject_without_focus_theft_on_reshow() {
        let reg = WindowRegistry::new();
        let subject = Subject::Mission("m1".into());
        reg.register_at("main", ts(500));
        reg.register_at("window-a", ts(300));
        reg.set_subjects("main", vec![subject.clone()]);
        reg.set_subjects("window-a", vec![subject.clone()]);
        assert_eq!(reg.primary_for(&subject), Some("main".to_string()));

        // main hidden on close → visible window-a is promoted immediately.
        reg.mark_hidden("main");
        assert_eq!(reg.primary_for(&subject), Some("window-a".to_string()));

        // Subject preserved on hidden main.
        let main_entry = reg
            .snapshot()
            .into_iter()
            .find(|e| e.label == "main")
            .expect("main still registered");
        assert_eq!(main_entry.subjects, vec![subject.clone()]);
        assert!(main_entry.owned_subjects.is_empty());

        // Reshow + focus does NOT steal from visible window-a; explicit claim does.
        reg.mark_focused_at("main", ts(600));
        assert_eq!(reg.primary_for(&subject), Some("window-a".to_string()));
        reg.claim_subjects("main", std::slice::from_ref(&subject));
        assert_eq!(reg.primary_for(&subject), Some("main".to_string()));
    }

    #[test]
    fn mark_hidden_sole_holder_stays_primary_until_visible_holder_arrives() {
        let reg = WindowRegistry::new();
        let subject = Subject::Mission("m1".into());
        reg.register_at("main", ts(500));
        reg.set_subjects("main", vec![subject.clone()]);
        // No visible duplicate to hand off to → hidden main remains primary.
        reg.mark_hidden("main");
        assert_eq!(reg.primary_for(&subject), Some("main".to_string()));

        // A newly visible window displaying the same subject takes ownership over the hidden sole holder.
        reg.register_at("window-a", ts(600));
        reg.set_subjects("window-a", vec![subject.clone()]);
        assert_eq!(reg.primary_for(&subject), Some("window-a".to_string()));
    }

    #[test]
    fn empty_subjects_never_counts_as_primary() {
        let reg = WindowRegistry::new();
        reg.register_at("main", ts(100));
        reg.register_at("window-a", ts(200));
        assert_eq!(reg.primary_for(&Subject::Mission("m1".into())), None);
        assert_eq!(reg.primary_for(&Subject::DirectChat("s1".into())), None);
    }

    #[test]
    fn split_window_owns_every_visible_pane_session_and_whole_tab_claim_transfers_all() {
        let reg = WindowRegistry::new();
        let a = Subject::DirectChat("a".into());
        let b = Subject::DirectChat("b".into());
        reg.register_at("main", ts(200));
        reg.register_at("window-a", ts(100));
        reg.set_subjects("main", vec![a.clone(), b.clone()]);
        reg.set_subjects("window-a", vec![a.clone(), b.clone()]);

        assert_eq!(reg.primary_for(&a), Some("main".to_string()));
        assert_eq!(reg.primary_for(&b), Some("main".to_string()));

        // Focusing window-a does not steal either pane.
        reg.mark_focused_at("window-a", ts(300));
        assert_eq!(reg.primary_for(&a), Some("main".to_string()));
        assert_eq!(reg.primary_for(&b), Some("main".to_string()));

        // Whole-tab claim transfers both subjects atomically.
        reg.claim_subjects("window-a", &[a.clone(), b.clone()]);
        assert_eq!(reg.primary_for(&a), Some("window-a".to_string()));
        assert_eq!(reg.primary_for(&b), Some("window-a".to_string()));
    }

    #[test]
    fn subject_serializes_adjacently_tagged() {
        let json = serde_json::to_value(Subject::Mission("m1".into())).unwrap();
        assert_eq!(
            json,
            serde_json::json!({ "type": "Mission", "value": "m1" })
        );
        let json = serde_json::to_value(Subject::DirectChat("s1".into())).unwrap();
        assert_eq!(
            json,
            serde_json::json!({ "type": "DirectChat", "value": "s1" })
        );
        let json = serde_json::to_value(Subject::RemoteChat {
            computer: "host".into(),
            session: "s1".into(),
        })
        .unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "type": "RemoteChat",
                "value": { "computer": "host", "session": "s1" }
            })
        );
        let json = serde_json::to_value(Subject::RemoteMission {
            computer: "host".into(),
            mission: "m1".into(),
        })
        .unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "type": "RemoteMission",
                "value": { "computer": "host", "mission": "m1" }
            })
        );
    }

    #[test]
    fn remote_chat_and_mission_arbitrate_per_computer_and_stay_out_of_local_viewed_sessions() {
        let reg = WindowRegistry::new();
        let host_a = Subject::RemoteChat {
            computer: "host-a".into(),
            session: "shared-id".into(),
        };
        let host_b = Subject::RemoteChat {
            computer: "host-b".into(),
            session: "shared-id".into(),
        };
        let mission_a = Subject::RemoteMission {
            computer: "host-a".into(),
            mission: "m1".into(),
        };
        let mission_b = Subject::RemoteMission {
            computer: "host-b".into(),
            mission: "m1".into(),
        };
        let local = Subject::DirectChat("shared-id".into());

        reg.register_at("main", ts(300));
        reg.register_at("window-a", ts(200));
        reg.register_at("window-b", ts(400));

        reg.set_subjects("main", vec![host_a.clone(), mission_a.clone()]);
        reg.set_viewed_session("main", Some("shared-id"));
        reg.mark_focused_at("main", ts(300));

        reg.set_subjects("window-a", vec![host_a.clone(), mission_a.clone()]);
        reg.set_subjects("window-b", vec![host_b.clone(), mission_b.clone()]);
        reg.mark_focused_at("window-b", ts(400));

        assert_eq!(reg.primary_for(&host_a), Some("main".into()));
        assert_eq!(reg.primary_for(&host_b), Some("window-b".into()));
        assert_eq!(reg.primary_for(&mission_a), Some("main".into()));
        assert_eq!(reg.primary_for(&mission_b), Some("window-b".into()));
        assert_eq!(reg.primary_for(&local), None);
        assert!(!reg.any_focused_displaying(&["shared-id".into()]));
        assert!(reg.focused_direct_sessions("main").is_empty());

        // Focus does not steal; explicit claim transfers per-computer remote subjects.
        reg.mark_focused_at("window-a", ts(500));
        assert_eq!(reg.primary_for(&host_a), Some("main".into()));
        assert_eq!(reg.primary_for(&mission_a), Some("main".into()));

        reg.claim_subjects("window-a", &[host_a.clone(), mission_a.clone()]);
        assert_eq!(reg.primary_for(&host_a), Some("window-a".into()));
        assert_eq!(reg.primary_for(&mission_a), Some("window-a".into()));
        assert_eq!(reg.primary_for(&mission_b), Some("window-b".into()));

        reg.set_subjects("main", vec![local.clone()]);
        reg.set_viewed_session("main", Some("shared-id"));
        reg.mark_focused_at("main", ts(600));
        assert_eq!(reg.primary_for(&local), Some("main".into()));
        assert_eq!(reg.primary_for(&host_a), Some("window-a".into()));
        assert!(reg.any_focused_displaying(&["shared-id".into()]));

        reg.set_subjects("main", vec![host_a.clone()]);
        assert!(!reg.any_focused_displaying(&["shared-id".into()]));
        assert!(reg.focused_direct_sessions("main").is_empty());
    }
}
