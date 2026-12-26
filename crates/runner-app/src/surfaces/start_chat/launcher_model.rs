use std::{collections::BTreeMap, fs, path::Path};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) enum EntryKey {
    Agent(String),
    Role(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct RecentEntry {
    pub(crate) key: EntryKey,
    pub(crate) used_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct RecentCrew {
    pub(crate) id: String,
    pub(crate) used_at: i64,
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct RecentStore {
    computers: BTreeMap<String, Vec<RecentEntry>>,
    #[serde(default)]
    crews: BTreeMap<String, Vec<RecentCrew>>,
}

const FILE: &str = "launcher-recent.json";

fn merge_recent_entries(existing: &mut Vec<RecentEntry>, incoming: Vec<RecentEntry>) {
    for item in incoming {
        if let Some(current) = existing.iter_mut().find(|entry| entry.key == item.key) {
            current.used_at = match (current.used_at, item.used_at) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };
        } else {
            existing.push(item);
        }
    }
    existing.sort_by_key(|a| std::cmp::Reverse(a.used_at));
}

fn merge_recent_crews(existing: &mut Vec<RecentCrew>, incoming: Vec<RecentCrew>) {
    for item in incoming {
        if let Some(current) = existing.iter_mut().find(|crew| crew.id == item.id) {
            current.used_at = current.used_at.max(item.used_at);
        } else {
            existing.push(item);
        }
    }
    existing.sort_by_key(|a| std::cmp::Reverse(a.used_at));
}

fn migrate_remote_keys<T>(
    entries: &mut BTreeMap<String, Vec<T>>,
    merge: impl Fn(&mut Vec<T>, Vec<T>),
) -> bool {
    let legacy: Vec<_> = entries
        .extract_if(.., |key, _| {
            key.strip_prefix("remote:")
                .and_then(|key| key.split_once(':'))
                .is_some_and(|(id, fp)| {
                    id.parse::<u64>().is_ok() && runner_core::remote::valid_fingerprint(fp)
                })
        })
        .collect();
    if legacy.is_empty() {
        return false;
    }
    for (key, value) in legacy {
        let (_, fingerprint) = key.rsplit_once(':').unwrap();
        let target = entries.entry(format!("remote:{fingerprint}")).or_default();
        merge(target, value);
    }
    true
}

impl RecentStore {
    pub(crate) fn load(directory: &Path) -> Self {
        if let Ok(text) = fs::read_to_string(directory.join(FILE)) {
            let mut store: Self = serde_json::from_str(&text).unwrap_or_default();
            let computers = migrate_remote_keys(&mut store.computers, merge_recent_entries);
            let crews = migrate_remote_keys(&mut store.crews, merge_recent_crews);
            if computers || crews {
                let _ = store.save(directory);
            }
            return store;
        }
        let mut store = Self::default();
        if let Ok(text) = fs::read_to_string(directory.join("start-chat-recent-runtimes")) {
            let entries = store.computers.entry("local".into()).or_default();
            for runtime in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
                let key = EntryKey::Agent(runtime.into());
                if !entries.iter().any(|entry| entry.key == key) {
                    entries.push(RecentEntry { key, used_at: None });
                }
            }
            let _ = store.save(directory);
        }
        store
    }

    pub(crate) fn entries(&self, computer: &str) -> &[RecentEntry] {
        self.computers
            .get(computer)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    pub(crate) fn record(&mut self, computer: &str, key: EntryKey, now: i64) {
        let entries = self.computers.entry(computer.into()).or_default();
        entries.retain(|entry| entry.key != key);
        entries.insert(
            0,
            RecentEntry {
                key,
                used_at: Some(now),
            },
        );
    }

    pub(crate) fn crews(&self, computer: &str) -> &[RecentCrew] {
        self.crews
            .get(computer)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    pub(crate) fn record_crew(&mut self, computer: &str, id: String, now: i64) {
        let entries = self.crews.entry(computer.into()).or_default();
        entries.retain(|entry| entry.id != id);
        entries.insert(0, RecentCrew { id, used_at: now });
    }

    pub(crate) fn save(&self, directory: &Path) -> std::io::Result<()> {
        use std::io::Write;
        let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
        temporary.write_all(&serde_json::to_vec(self)?)?;
        temporary
            .persist(directory.join(FILE))
            .map_err(|error| error.error)?;
        Ok(())
    }
}

pub(crate) struct SearchEntry {
    pub(crate) key: EntryKey,
    pub(crate) name: String,
    pub(crate) runtime: String,
    pub(crate) handle: String,
}

pub(crate) fn match_rank(entry: &SearchEntry, query: &str) -> Option<u8> {
    text_rank(&entry.name, &entry.handle, &entry.runtime, query)
}

fn text_rank(name: &str, handle: &str, runtime: &str, query: &str) -> Option<u8> {
    let query = query.to_lowercase();
    let name = name.to_lowercase();
    let handle = handle.to_lowercase();
    if name.starts_with(&query) || handle.starts_with(&query) {
        Some(0)
    } else if [&name, &handle].iter().any(|text| {
        text.split(|c: char| !c.is_alphanumeric())
            .any(|word| word.starts_with(&query))
    }) {
        Some(1)
    } else if name.contains(&query)
        || handle.contains(&query)
        || runtime.to_lowercase().contains(&query)
    {
        Some(2)
    } else {
        None
    }
}

/// A crew the launcher can start a mission with. `roles` is how many of
/// its slots have a role; a crew with none can't start.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CrewEntry {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) handles: Vec<String>,
    pub(crate) roles: usize,
    /// The slots shown on the goal step, when they come with the crew (a
    /// host's catalog) rather than loaded once it's picked.
    pub(crate) slots: Option<Vec<SlotLine>>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SlotLine {
    pub(crate) handle: String,
    pub(crate) role: String,
    pub(crate) setup: String,
}

/// Crews matching `query`, best match first; with no query, by last use and
/// then in the order they came.
pub(crate) fn ranked_crews<'a>(
    crews: &'a [CrewEntry],
    recent: &[RecentCrew],
    query: &str,
) -> Vec<&'a CrewEntry> {
    let recency = |id: &str| {
        recent
            .iter()
            .position(|entry| entry.id == id)
            .unwrap_or(usize::MAX)
    };
    let rank = |crew: &CrewEntry| text_rank(&crew.name, &crew.handles.join(" "), "", query);
    let mut found = crews
        .iter()
        .filter(|crew| rank(crew).is_some())
        .collect::<Vec<_>>();
    if query.is_empty() {
        found.sort_by_key(|crew| recency(&crew.id));
    } else {
        found.sort_by(|a, b| {
            rank(a)
                .cmp(&rank(b))
                .then_with(|| recency(&a.id).cmp(&recency(&b.id)))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
    }
    found
}

/// The title a mission started from the launcher takes: the goal's first
/// non-empty line, trimmed and cut at 60 characters, else the crew's name
/// and `date`, else "Mission" and `date`.
pub(crate) fn mission_title(goal: &str, crew: Option<&str>, date: chrono::NaiveDate) -> String {
    goal.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| {
            line.chars()
                .take(60)
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .unwrap_or_else(|| format!("{} {}", crew.unwrap_or("Mission"), date.format("%Y-%m-%d")))
}

pub(crate) fn ranked<'a>(
    entries: &'a [SearchEntry],
    recent: &[RecentEntry],
    default: &str,
    query: &str,
) -> Vec<&'a SearchEntry> {
    let recency = |key: &EntryKey| {
        recent
            .iter()
            .position(|entry| &entry.key == key)
            .unwrap_or(usize::MAX)
    };
    let mut found = entries
        .iter()
        .filter(|entry| match_rank(entry, query).is_some())
        .collect::<Vec<_>>();
    if query.is_empty() {
        found.sort_by(|a, b| {
            let fill = |entry: &SearchEntry| match &entry.key {
                EntryKey::Agent(key) if key == default => 0,
                EntryKey::Agent(_) => 1,
                EntryKey::Role(_) => 2,
            };
            recency(&a.key)
                .cmp(&recency(&b.key))
                .then_with(|| fill(a).cmp(&fill(b)))
                .then_with(|| {
                    if matches!(a.key, EntryKey::Role(_)) && matches!(b.key, EntryKey::Role(_)) {
                        a.name.to_lowercase().cmp(&b.name.to_lowercase())
                    } else {
                        std::cmp::Ordering::Equal
                    }
                })
        });
    } else {
        found.sort_by(|a, b| {
            match_rank(a, query)
                .cmp(&match_rank(b, query))
                .then_with(|| recency(&a.key).cmp(&recency(&b.key)))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
    }
    found
}

pub(crate) const MAX_VISIBLE_ROWS: usize = 6;
pub(crate) const COMPACT_PADDING: f32 = 8.;
pub(crate) const COMPACT_SEARCH: f32 = 32.;
pub(crate) const COMPACT_GAP: f32 = 8.;
pub(crate) const COMPACT_ROW: f32 = 30.;
const CARD_CHROME: f32 = 10.;
const DIVIDER: f32 = 9.;

/// How many ranked rows fit in the scroll area (at most `MAX_VISIBLE_ROWS`)
/// and how many pinned rows show below it in a split pane of `height` (16-px
/// rems): the scroll area gives way first down to one row, then the pinned
/// rows, then the last row, leaving the search field alone.
pub(crate) fn fit_rows(height: f32, ranked: usize, pinned: usize) -> (usize, usize) {
    let fits = |ranked: usize, pinned: usize| {
        let rows = ranked + pinned;
        let card = if rows == 0 {
            0.
        } else {
            let divider = if ranked > 0 && pinned > 0 {
                DIVIDER
            } else {
                0.
            };
            COMPACT_GAP + CARD_CHROME + COMPACT_ROW * rows as f32 + divider
        };
        2. * COMPACT_PADDING + COMPACT_SEARCH + card <= height
    };
    let (mut ranked, mut pinned) = (ranked.min(MAX_VISIBLE_ROWS), pinned);
    while ranked > 1 && !fits(ranked, pinned) {
        ranked -= 1;
    }
    if !fits(ranked, pinned) {
        pinned = 0;
    }
    if !fits(ranked, pinned) {
        ranked = 0;
    }
    (ranked, pinned)
}

/// Whether a split pane is too short to pad the search field.
pub(crate) fn search_is_tight(height: f32) -> bool {
    height < 2. * COMPACT_PADDING + COMPACT_SEARCH
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PromotedTool {
    Files,
    Changes,
    Terminal,
}

/// Exact case-insensitive tool queries (and Simplified Chinese equivalents)
/// promoted to row 1 of the B2 launcher so pressing Return launches them (#1817).
pub(crate) fn exact_tool_promotion(query: &str) -> Option<PromotedTool> {
    match query.trim().to_lowercase().as_str() {
        "files" | "文件" => Some(PromotedTool::Files),
        "changes" | "diff" | "更改" | "差异" => Some(PromotedTool::Changes),
        "terminal" | "终端" => Some(PromotedTool::Terminal),
        _ => None,
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum KeyResult {
    Select(usize),
    Start(usize),
    Clear,
    Text,
}

#[cfg(test)]
pub(crate) fn key_result(
    key: &str,
    query_empty: bool,
    selected: usize,
    ranked: usize,
    pinned: usize,
) -> KeyResult {
    key_result_with_footer(key, query_empty, selected, ranked, pinned, false)
}

pub(crate) fn key_result_with_footer(
    key: &str,
    query_empty: bool,
    selected: usize,
    ranked: usize,
    pinned: usize,
    horizontal_footer: bool,
) -> KeyResult {
    let count = ranked + pinned;
    match key {
        "up" if count > 0 => KeyResult::Select((selected + count - 1) % count),
        "down" if count > 0 => KeyResult::Select((selected + 1) % count),
        "left" if horizontal_footer && pinned > 1 && selected >= ranked && selected < count => {
            let offset = selected - ranked;
            KeyResult::Select(ranked + (offset + pinned - 1) % pinned)
        }
        "right" if horizontal_footer && pinned > 1 && selected >= ranked && selected < count => {
            let offset = selected - ranked;
            KeyResult::Select(ranked + (offset + 1) % pinned)
        }
        "enter" if count > 0 => KeyResult::Start(selected.min(count - 1)),
        "escape" if !query_empty => KeyResult::Clear,
        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" if query_empty => {
            let index = key.parse::<usize>().unwrap() - 1;
            if index < ranked {
                KeyResult::Start(index)
            } else {
                KeyResult::Text
            }
        }
        _ => KeyResult::Text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn agent(key: &str, name: &str) -> SearchEntry {
        SearchEntry {
            key: EntryKey::Agent(key.into()),
            name: name.into(),
            runtime: key.into(),
            handle: String::new(),
        }
    }
    fn names(entries: Vec<&SearchEntry>) -> Vec<&str> {
        entries
            .into_iter()
            .map(|entry| entry.name.as_str())
            .collect()
    }
    #[test]
    fn fills_default_then_catalog_then_roles_and_skips_stale_recents() {
        let mut entries = vec![agent("b", "Beta"), agent("a", "Alpha")];
        entries.push(SearchEntry {
            key: EntryKey::Role("r".into()),
            name: "Role".into(),
            runtime: "b".into(),
            handle: "coder".into(),
        });
        let recent = vec![
            RecentEntry {
                key: EntryKey::Agent("gone".into()),
                used_at: None,
            },
            RecentEntry {
                key: EntryKey::Role("r".into()),
                used_at: None,
            },
        ];
        assert_eq!(
            names(ranked(&entries, &recent, "a", "")),
            ["Role", "Alpha", "Beta"]
        );
        assert_eq!(
            names(ranked(&entries, &[], "a", "")),
            ["Alpha", "Beta", "Role"]
        );
        assert_eq!(names(ranked(&entries, &[], "a", "CODE")), ["Role"]);
    }
    #[test]
    fn search_ranks_prefix_word_substring_then_recency_then_name() {
        let entries = vec![
            agent("a", "Team codex"),
            agent("b", "Decode"),
            agent("c", "Codex"),
            agent("d", "Coder"),
        ];
        let recent = vec![RecentEntry {
            key: entries[3].key.clone(),
            used_at: Some(1),
        }];
        assert_eq!(
            names(ranked(&entries, &recent, "", "cod")),
            ["Coder", "Codex", "Team codex", "Decode"]
        );
    }
    #[test]
    fn v021_remote_launcher_history_uses_the_embedded_fingerprint_without_a_relay_list() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(FILE);
        fs::write(
            &path,
            r#"{
            "computers": {
                "local":[{"key":{"Agent":"codex"},"used_at":1}],
                "remote:2:300c 9c96 03b9 2a4b 39ed":[{"key":{"Role":"reviewer"},"used_at":2},{"key":{"Agent":"codex"},"used_at":6}],
                "remote:9:300c 9c96 03b9 2a4b 39ed":[{"key":{"Role":"coder"},"used_at":8},{"key":{"Role":"reviewer"},"used_at":4}],
                "remote:4:1111 2222 3333 4444 5555":[{"key":{"Role":"legacy"},"used_at":3}],
                "remote:1111 2222 3333 4444 5555":[{"key":{"Role":"current"},"used_at":7}]
            },
            "crews": {
                "remote:2:300c 9c96 03b9 2a4b 39ed":[{"id":"duo","used_at":3}],
                "remote:9:300c 9c96 03b9 2a4b 39ed":[{"id":"trio","used_at":9},{"id":"duo","used_at":6}],
                "remote:4:1111 2222 3333 4444 5555":[{"id":"old","used_at":4}],
                "remote:1111 2222 3333 4444 5555":[{"id":"new","used_at":5}]
            }
        }"#,
        )
        .unwrap();
        let store = RecentStore::load(directory.path());
        let host = "remote:300c 9c96 03b9 2a4b 39ed";
        let merged = "remote:1111 2222 3333 4444 5555";
        assert_eq!(
            store
                .entries(host)
                .iter()
                .map(|e| (&e.key, e.used_at))
                .collect::<Vec<_>>(),
            vec![
                (&EntryKey::Role("coder".into()), Some(8)),
                (&EntryKey::Agent("codex".into()), Some(6)),
                (&EntryKey::Role("reviewer".into()), Some(4)),
            ]
        );
        assert_eq!(
            store
                .crews(host)
                .iter()
                .map(|c| (c.id.as_str(), c.used_at))
                .collect::<Vec<_>>(),
            vec![("trio", 9), ("duo", 6)]
        );
        assert_eq!(
            store
                .entries(merged)
                .iter()
                .map(|e| (&e.key, e.used_at))
                .collect::<Vec<_>>(),
            vec![
                (&EntryKey::Role("current".into()), Some(7)),
                (&EntryKey::Role("legacy".into()), Some(3)),
            ]
        );
        assert_eq!(
            store
                .crews(merged)
                .iter()
                .map(|c| (c.id.as_str(), c.used_at))
                .collect::<Vec<_>>(),
            vec![("new", 5), ("old", 4)]
        );
        assert_eq!(store.entries("local")[0].used_at, Some(1));
        let reloaded = RecentStore::load(directory.path());
        assert_eq!(reloaded.computers.len(), 3);
        assert_eq!(reloaded.crews.len(), 2);
        assert_eq!(
            reloaded
                .entries(merged)
                .iter()
                .map(|e| (&e.key, e.used_at))
                .collect::<Vec<_>>(),
            vec![
                (&EntryKey::Role("current".into()), Some(7)),
                (&EntryKey::Role("legacy".into()), Some(3)),
            ]
        );
        assert_eq!(
            reloaded
                .crews(merged)
                .iter()
                .map(|c| (c.id.as_str(), c.used_at))
                .collect::<Vec<_>>(),
            vec![("new", 5), ("old", 4)]
        );
        let saved: RecentStore = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(saved.crews(host)[0].used_at, 9);
        assert_eq!(saved.crews(host)[1].used_at, 6);
    }

    #[test]
    fn migration_preserves_order_and_computers_are_isolated() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(
            directory.path().join("start-chat-recent-runtimes"),
            " codex\nclaude-code\ncodex\n",
        )
        .unwrap();
        let mut store = RecentStore::load(directory.path());
        assert_eq!(store.entries("local").len(), 2);
        assert_eq!(
            store.entries("local")[0].key,
            EntryKey::Agent("codex".into())
        );
        assert!(store.entries("host").is_empty());
        store.record("host", EntryKey::Role("r".into()), 10);
        store.record("local", EntryKey::Role("local-role".into()), 11);
        store.save(directory.path()).unwrap();
        let store = RecentStore::load(directory.path());
        assert_eq!(store.entries("host")[0].used_at, Some(10));
        assert_eq!(
            store.entries("local")[0].key,
            EntryKey::Role("local-role".into())
        );
    }
    #[test]
    fn ranked_and_ranked_crews_keep_every_matching_row_past_four() {
        let entries = (1..=10)
            .map(|n| agent(&format!("agent-{n}"), &format!("Agent {n:02}")))
            .collect::<Vec<_>>();
        assert_eq!(ranked(&entries, &[], "agent-1", "").len(), 10);
        assert_eq!(ranked(&entries, &[], "agent-1", "agent").len(), 10);

        let crews = (1..=10)
            .map(|n| crew(&format!("c-{n}"), &format!("Crew {n:02}"), &["coder"]))
            .collect::<Vec<_>>();
        let recent = vec![RecentCrew {
            id: "c-10".into(),
            used_at: 1,
        }];
        let ordered = ranked_crews(&crews, &recent, "");
        assert_eq!(ordered.len(), 10);
        assert_eq!(ordered[0].id, "c-10");
        assert_eq!(ordered[9].id, "c-9");
        assert_eq!(ranked_crews(&crews, &recent, "crew").len(), 10);
    }

    #[test]
    fn short_panes_shrink_scroll_height_to_one_then_drop_pinned_then_hide_the_card() {
        assert_eq!(fit_rows(500., 10, 1), (6, 1));
        assert_eq!(fit_rows(285., 10, 1), (6, 1));
        assert_eq!(fit_rows(284., 10, 1), (5, 1));
        assert_eq!(fit_rows(250., 4, 1), (4, 1));
        assert_eq!(fit_rows(225., 4, 1), (4, 1));
        assert_eq!(fit_rows(224., 4, 1), (3, 1));
        assert_eq!(fit_rows(224., 10, 1), (3, 1));
        assert_eq!(fit_rows(160., 10, 1), (1, 1));
        assert_eq!(fit_rows(120., 10, 1), (1, 0));
        assert_eq!(fit_rows(96., 10, 1), (1, 0));
        assert_eq!(fit_rows(95., 10, 1), (0, 0));
        assert_eq!(fit_rows(30., 10, 1), (0, 0));
        assert_eq!(fit_rows(96., 0, 1), (0, 1));
        assert_eq!(fit_rows(95., 0, 1), (0, 0));
        assert_eq!(fit_rows(200., 2, 0), (2, 0));
        assert!(!search_is_tight(48.));
        assert!(search_is_tight(47.));
    }

    #[test]
    fn the_title_is_the_goals_first_line_cut_at_sixty_else_the_crew_or_mission_and_date() {
        let date = chrono::NaiveDate::from_ymd_opt(2026, 11, 1).unwrap();
        assert_eq!(
            mission_title("  Ship it  \nthen review", Some("Duo"), date),
            "Ship it"
        );
        assert_eq!(
            mission_title("\n  \n\tFix the bug\nmore", None, date),
            "Fix the bug"
        );
        let long = "修复".repeat(40);
        let title = mission_title(&long, Some("Duo"), date);
        assert_eq!(title.chars().count(), 60);
        assert!(long.starts_with(&title));
        assert_eq!(
            mission_title(&format!("{} tail", "a".repeat(59)), None, date),
            "a".repeat(59),
            "a cut that ends on a space drops it"
        );
        for goal in ["", " \n\t\n"] {
            assert_eq!(
                mission_title(goal, Some("Codex trio"), date),
                "Codex trio 2026-11-01"
            );
            assert_eq!(mission_title(goal, None, date), "Mission 2026-11-01");
        }
    }

    fn crew(id: &str, name: &str, handles: &[&str]) -> CrewEntry {
        CrewEntry {
            id: id.into(),
            name: name.into(),
            handles: handles.iter().map(|handle| (*handle).into()).collect(),
            roles: handles.len(),
            slots: None,
        }
    }

    #[test]
    fn crews_rank_by_last_use_and_search_their_names_and_handles() {
        let crews = vec![
            crew("trio", "Codex trio", &["impl", "reviewer", "qa"]),
            crew("duo", "Codex duo", &["impl", "reviewer"]),
            crew("promo", "Promotion", &["scout", "writer"]),
        ];
        let ids = |found: Vec<&CrewEntry>| {
            found
                .into_iter()
                .map(|crew| crew.id.clone())
                .collect::<Vec<_>>()
        };
        let recent = vec![RecentCrew {
            id: "promo".into(),
            used_at: 1,
        }];
        assert_eq!(
            ids(ranked_crews(&crews, &recent, "")),
            ["promo", "trio", "duo"]
        );
        assert_eq!(ids(ranked_crews(&crews, &recent, "codex")), ["duo", "trio"]);
        assert_eq!(ids(ranked_crews(&crews, &recent, "scout")), ["promo"]);
        assert!(ranked_crews(&crews, &recent, "nothing").is_empty());
    }

    #[test]
    fn recent_crews_are_kept_per_computer_beside_older_files() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(
            directory.path().join(FILE),
            r#"{"computers":{"local":[{"key":{"Agent":"codex"},"used_at":1}]}}"#,
        )
        .unwrap();
        let mut store = RecentStore::load(directory.path());
        assert_eq!(store.entries("local").len(), 1, "an older file still loads");
        assert!(store.crews("local").is_empty());
        store.record_crew("local", "a".into(), 1);
        store.record_crew("local", "b".into(), 2);
        store.record_crew("local", "a".into(), 3);
        store.record_crew("host", "c".into(), 4);
        store.save(directory.path()).unwrap();
        let store = RecentStore::load(directory.path());
        let ids = |computer| {
            store
                .crews(computer)
                .iter()
                .map(|crew| crew.id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids("local"), ["a", "b"]);
        assert_eq!(ids("host"), ["c"]);
    }

    #[test]
    fn keys_walk_all_rows_and_start_one_through_nine_when_search_is_empty() {
        assert_eq!(key_result("down", true, 9, 10, 2), KeyResult::Select(10));
        assert_eq!(key_result("down", true, 11, 10, 2), KeyResult::Select(0));
        assert_eq!(key_result("up", true, 0, 10, 2), KeyResult::Select(11));
        for digit in 1..=9 {
            assert_eq!(
                key_result(&digit.to_string(), true, 0, 10, 2),
                KeyResult::Start(digit - 1)
            );
            assert_eq!(
                key_result(&digit.to_string(), false, 0, 10, 2),
                KeyResult::Text
            );
        }
        assert_eq!(key_result("0", true, 0, 10, 2), KeyResult::Text);
        assert_eq!(key_result("6", true, 0, 5, 2), KeyResult::Text);
        assert_eq!(key_result("escape", false, 0, 10, 2), KeyResult::Clear);
        assert_eq!(key_result("enter", false, 11, 10, 2), KeyResult::Start(11));
    }
}
