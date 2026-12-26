// `nodes` table — the sidebar navigation tree (feature 44).
//
// Every sidebar row is a node; `parent_id` + `position` is the single
// containment/ordering mechanism. `project` is the only container type;
// leaf types are `tab` (carries the pane layout JSON + attention
// watermarks) and `mission` (references `missions.id`). Sessions are
// never nodes — they're content behind a tab's layout slots.
//
// `pinned_position` non-NULL = pinned; the value orders the PINNED
// overlay. A pinned node keeps its parent while its tree position is
// dormant; unpinning appends it to that parent's visible scope. The tree
// owns placement/order only: `sessions.project_id` / `missions.project_id`
// stay authoritative for domain membership, so reparenting across a
// project boundary writes the pointer through (see `move_and_reorder`).

use std::collections::HashSet;

use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, Transaction};
use serde::Deserialize;
use serde_rusqlite::from_row;

use super::{de_err, select_list};

pub use runner_core::protocol::node::NodeType;

pub use runner_core::protocol::node::NodeRow;

#[derive(Debug, Clone, Deserialize)]
struct StoredLayout {
    #[serde(default)]
    slots: Vec<Option<String>>,
    #[serde(default)]
    drawer: StoredDrawer,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct StoredDrawer {
    #[serde(default)]
    shells: Vec<String>,
}

const COLUMNS: &[&str] = &[
    "id",
    "parent_id",
    "position",
    "type",
    "name",
    "ref_id",
    "layout",
    "pinned_position",
    "last_completed_at",
    "last_viewed_at",
    "created_at",
];

/// One tree query. Pinned rows form one global ordered overlay; unpinned
/// rows retain their parent-scoped `position, created_at` order.
pub fn list(conn: &Connection) -> rusqlite::Result<Vec<NodeRow>> {
    let sql = format!(
        "SELECT {} FROM nodes
         ORDER BY pinned_position IS NULL, pinned_position,
                  parent_id IS NOT NULL, parent_id,
                  position, created_at",
        select_list(COLUMNS)
    );
    let mut stmt = conn.prepare(&sql)?;
    stmt.query_map([], |row| from_row(row).map_err(de_err))?
        .collect()
}

pub fn list_with_repair(conn: &mut Connection) -> rusqlite::Result<Vec<NodeRow>> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    ensure_active_sessions(&tx)?;
    let rows = list(&tx)?;
    tx.commit()?;
    Ok(rows)
}

pub fn get(conn: &Connection, id: &str) -> rusqlite::Result<Option<NodeRow>> {
    let sql = format!("SELECT {} FROM nodes WHERE id = ?1", select_list(COLUMNS));
    conn.query_row(&sql, [id], |row| from_row(row).map_err(de_err))
        .optional()
}

pub fn upsert(conn: &Connection, row: &NodeRow) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO nodes (
             id, parent_id, position, type, name, ref_id, layout,
             pinned_position, last_completed_at, last_viewed_at, created_at
         )
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(id) DO UPDATE SET
             parent_id = excluded.parent_id,
             position = excluded.position,
             name = excluded.name,
             layout = excluded.layout",
        rusqlite::params![
            row.id,
            row.parent_id,
            row.position,
            node_type_str(row.node_type),
            row.name,
            row.ref_id,
            row.layout,
            row.pinned_position,
            row.last_completed_at,
            row.last_viewed_at,
            row.created_at,
        ],
    )?;
    Ok(())
}

fn node_type_str(node_type: NodeType) -> &'static str {
    match node_type {
        NodeType::Project => "project",
        NodeType::Tab => "tab",
        NodeType::Mission => "mission",
    }
}

/// Structural upsert for tab nodes: any member session already living in
/// another tab is moved out of it (a session renders in exactly one tab).
pub fn upsert_move_not_copy(conn: &Connection, row: &NodeRow) -> rusqlite::Result<()> {
    if let Some(layout) = row.layout.as_deref() {
        for session_id in session_ids_from_layout(layout) {
            remove_session_except(conn, &session_id, Some(&row.id))?;
        }
    }
    upsert(conn, row)
}

pub fn next_position(conn: &Connection, parent_id: Option<&str>) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COALESCE(MAX(position) + 1, 0) FROM nodes WHERE parent_id IS ?1",
        [parent_id],
        |row| row.get(0),
    )
}

/// Position for a newly created tab or mission: the top of its scope, so
/// the newest come first in a project and in RECENTS (#884).
pub fn new_node_position(conn: &Connection, parent_id: Option<&str>) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COALESCE(MIN(position) - 1, 0) FROM nodes WHERE parent_id IS ?1",
        [parent_id],
        |row| row.get(0),
    )
}

pub fn create_tab(
    conn: &Connection,
    parent_id: Option<&str>,
    name: &str,
    position: i64,
    layout: &str,
) -> rusqlite::Result<NodeRow> {
    let row = NodeRow {
        id: ulid::Ulid::new().to_string(),
        parent_id: parent_id.map(str::to_owned),
        position,
        node_type: NodeType::Tab,
        name: Some(name.to_owned()),
        ref_id: None,
        layout: Some(layout.to_owned()),
        pinned_position: None,
        last_completed_at: None,
        last_viewed_at: None,
        created_at: Utc::now().to_rfc3339(),
    };
    upsert(conn, &row)?;
    Ok(row)
}

fn create_ref_node(
    conn: &Connection,
    node_type: NodeType,
    ref_id: &str,
    parent_id: Option<&str>,
    position: i64,
) -> rusqlite::Result<NodeRow> {
    let row = NodeRow {
        id: ulid::Ulid::new().to_string(),
        parent_id: parent_id.map(str::to_owned),
        position,
        node_type,
        name: None,
        ref_id: Some(ref_id.to_owned()),
        layout: None,
        pinned_position: None,
        last_completed_at: None,
        last_viewed_at: None,
        created_at: Utc::now().to_rfc3339(),
    };
    upsert(conn, &row)?;
    Ok(row)
}

pub fn find_by_ref(
    conn: &Connection,
    node_type: NodeType,
    ref_id: &str,
) -> rusqlite::Result<Option<NodeRow>> {
    let sql = format!(
        "SELECT {} FROM nodes WHERE type = ?1 AND ref_id = ?2",
        select_list(COLUMNS)
    );
    conn.query_row(&sql, [node_type_str(node_type), ref_id], |row| {
        from_row(row).map_err(de_err)
    })
    .optional()
}

/// Project node for a project row, created at the root end if missing.
pub fn ensure_project_node(conn: &Connection, project_id: &str) -> rusqlite::Result<NodeRow> {
    match find_by_ref(conn, NodeType::Project, project_id)? {
        Some(row) => Ok(row),
        None => create_ref_node(
            conn,
            NodeType::Project,
            project_id,
            None,
            next_position(conn, None)?,
        ),
    }
}

/// Mission node, parented under the mission's project node when
/// `project_id` is set, first in its scope. Idempotent.
pub fn ensure_mission_node(
    conn: &Connection,
    mission_id: &str,
    project_id: Option<&str>,
) -> rusqlite::Result<NodeRow> {
    if let Some(row) = find_by_ref(conn, NodeType::Mission, mission_id)? {
        return Ok(row);
    }
    let parent = match project_id {
        Some(project_id) => Some(ensure_project_node(conn, project_id)?.id),
        None => None,
    };
    let position = new_node_position(conn, parent.as_deref())?;
    create_ref_node(
        conn,
        NodeType::Mission,
        mission_id,
        parent.as_deref(),
        position,
    )
}

/// Refused while the node has children, with the error the self-reference's
/// `ON DELETE RESTRICT` raises (SQLite runs it as a trigger), so a refusal
/// reads the same whether or not the pragma is on (#619).
pub fn delete(conn: &Connection, id: &str) -> rusqlite::Result<usize> {
    let has_children: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM nodes WHERE parent_id = ?1)",
        [id],
        |row| row.get(0),
    )?;
    if has_children {
        return Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CONSTRAINT_TRIGGER),
            Some("FOREIGN KEY constraint failed".to_owned()),
        ));
    }
    conn.execute("DELETE FROM nodes WHERE id = ?1", [id])
}

pub fn set_layout(conn: &Connection, id: &str, layout: &str) -> rusqlite::Result<usize> {
    conn.execute(
        "UPDATE nodes SET layout = ?2 WHERE id = ?1",
        rusqlite::params![id, layout],
    )
}

pub fn delete_mission_node(conn: &Connection, mission_id: &str) -> rusqlite::Result<usize> {
    let ids: Vec<String> = conn
        .prepare("SELECT id FROM nodes WHERE type = 'mission' AND ref_id = ?1")?
        .query_map([mission_id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut deleted = 0;
    for id in ids {
        deleted += delete(conn, &id)?;
    }
    Ok(deleted)
}

/// Remove a project's node, reparenting any children to the root end
/// first (a node with children cannot be deleted). Domain unbinding is the
/// caller's `projects` delete — `project_id` pointers go NULL there.
pub fn delete_project_node(conn: &Connection, project_id: &str) -> rusqlite::Result<()> {
    let Some(node) = find_by_ref(conn, NodeType::Project, project_id)? else {
        return Ok(());
    };
    reparent_children_to_root(conn, &node.id)?;
    delete(conn, &node.id)?;
    Ok(())
}

fn reparent_children_to_root(conn: &Connection, parent_id: &str) -> rusqlite::Result<()> {
    let children: Vec<String> = conn
        .prepare(
            "SELECT id FROM nodes WHERE parent_id = ?1
             ORDER BY position, created_at",
        )?
        .query_map([parent_id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in children {
        let position = next_position(conn, None)?;
        conn.execute(
            "UPDATE nodes SET parent_id = NULL, position = ?2 WHERE id = ?1",
            rusqlite::params![id, position],
        )?;
    }
    Ok(())
}

pub fn rename(conn: &Connection, id: &str, name: &str) -> rusqlite::Result<usize> {
    conn.execute(
        "UPDATE nodes SET name = ?2 WHERE id = ?1",
        rusqlite::params![id, name],
    )
}

/// Pin appends at the PINNED end (an already-pinned row keeps its slot).
/// Unpin appends the row to the end of its original parent's visible scope;
/// its old position may have gone stale while the row was pinned away.
pub fn set_pinned(conn: &Connection, id: &str, pinned: bool) -> rusqlite::Result<usize> {
    if pinned {
        conn.execute(
            "UPDATE nodes
             SET pinned_position = COALESCE(pinned_position,
                 (SELECT COALESCE(MAX(n2.pinned_position) + 1, 0) FROM nodes n2))
             WHERE id = ?1",
            [id],
        )
    } else {
        conn.execute(
            "UPDATE nodes
             SET position = (
                     SELECT COALESCE(MAX(position) + 1, 0)
                     FROM nodes
                     WHERE parent_id IS (SELECT parent_id FROM nodes WHERE id = ?1)
                       AND pinned_position IS NULL
                       AND id != ?1
                 ),
                 pinned_position = NULL
             WHERE id = ?1 AND pinned_position IS NOT NULL",
            [id],
        )
    }
}

/// Rewrite the global PINNED overlay order. The caller must submit every
/// currently-pinned node exactly once so a stale frontend cannot silently
/// discard or duplicate rows.
pub fn reorder_pinned(conn: &Connection, ordered_ids: &[String]) -> rusqlite::Result<()> {
    let actual: Vec<String> = conn
        .prepare("SELECT id FROM nodes WHERE pinned_position IS NOT NULL")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let expected: HashSet<&str> = actual.iter().map(String::as_str).collect();
    let provided: HashSet<&str> = ordered_ids.iter().map(String::as_str).collect();
    if ordered_ids.len() != actual.len()
        || provided.len() != ordered_ids.len()
        || provided != expected
    {
        return Err(rusqlite::Error::InvalidParameterName(
            "ordered node ids do not match pinned nodes".to_owned(),
        ));
    }
    for (position, node_id) in ordered_ids.iter().enumerate() {
        conn.execute(
            "UPDATE nodes SET pinned_position = ?2 WHERE id = ?1",
            rusqlite::params![node_id, position as i64],
        )?;
    }
    Ok(())
}

/// Companion variant of `reorder_pinned`: validates that `ordered_ids` is the
/// exact set of pinned nodes visible to companion clients (excluding host-only
/// Files-only tabs), then merges omitted Files-only tabs back into their
/// existing positions in the same transaction.
pub fn reorder_pinned_merging_hidden(
    conn: &Connection,
    ordered_ids: &[String],
) -> rusqlite::Result<()> {
    let sql = format!(
        "SELECT {} FROM nodes
         WHERE pinned_position IS NOT NULL
         ORDER BY pinned_position, created_at",
        select_list(COLUMNS)
    );
    let mut stmt = conn.prepare(&sql)?;
    let actual: Vec<NodeRow> = stmt
        .query_map([], |row| from_row(row).map_err(de_err))?
        .collect::<rusqlite::Result<_>>()?;
    let visible: Vec<&str> = actual
        .iter()
        .filter(|row| !is_app_only_tab(row))
        .map(|row| row.id.as_str())
        .collect();
    let expected: HashSet<&str> = visible.iter().copied().collect();
    let provided: HashSet<&str> = ordered_ids.iter().map(String::as_str).collect();
    if ordered_ids.len() != visible.len()
        || provided.len() != ordered_ids.len()
        || provided != expected
    {
        return Err(rusqlite::Error::InvalidParameterName(
            "ordered node ids do not match pinned nodes".to_owned(),
        ));
    }
    let mut vis_iter = ordered_ids.iter();
    let mut merged = Vec::with_capacity(actual.len());
    for row in &actual {
        if is_app_only_tab(row) {
            merged.push(row.id.clone());
        } else if let Some(next_id) = vis_iter.next() {
            merged.push(next_id.clone());
        }
    }
    merged.extend(vis_iter.cloned());
    reorder_pinned(conn, &merged)
}

/// The unified reparent/reposition op behind every sidebar drag.
///
/// Nesting is enforced here at the app layer (the schema allows a
/// general tree): projects live at root only; leaves (`tab`, `mission`)
/// live at root or under one project.
///
/// Crossing a project boundary writes the domain pointer through:
/// a tab updates its member sessions' `sessions.project_id`, a mission
/// updates `missions.project_id` plus its sessions — the pointers stay
/// authoritative for cwd binding and project scoping.
/// Returns how many mission links a cross-project move dropped.
pub fn move_and_reorder(
    tx: &Transaction<'_>,
    id: &str,
    parent_id: Option<&str>,
    ordered_ids: &[String],
) -> rusqlite::Result<usize> {
    let node = get(tx, id)?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
    let parent = match parent_id {
        Some(parent_id) => Some(get(tx, parent_id)?.ok_or(rusqlite::Error::QueryReturnedNoRows)?),
        None => None,
    };
    let parent_type = parent.as_ref().map(|p| p.node_type);
    let allowed = match node.node_type {
        NodeType::Project => parent_type.is_none(),
        NodeType::Tab | NodeType::Mission => {
            matches!(parent_type, None | Some(NodeType::Project))
        }
    };
    if !allowed {
        return Err(rusqlite::Error::InvalidParameterName(format!(
            "cannot nest a {} node under this parent",
            node_type_str(node.node_type)
        )));
    }

    let old_project = effective_project(tx, node.parent_id.as_deref())?;
    let new_project = match (&parent, parent_type) {
        (Some(p), Some(NodeType::Project)) => p.ref_id.clone(),
        _ => None,
    };
    let unlinked = if old_project != new_project {
        write_project_through(tx, &node, new_project.as_deref())?
    } else {
        0
    };

    tx.execute(
        "UPDATE nodes SET parent_id = ?2 WHERE id = ?1",
        rusqlite::params![id, parent_id],
    )?;
    let actual: Vec<String> = tx
        .prepare(
            "SELECT id FROM nodes
             WHERE parent_id IS ?1 AND pinned_position IS NULL",
        )?
        .query_map([parent_id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let expected: HashSet<&str> = actual.iter().map(String::as_str).collect();
    let provided: HashSet<&str> = ordered_ids.iter().map(String::as_str).collect();
    if ordered_ids.len() != actual.len()
        || provided.len() != ordered_ids.len()
        || provided != expected
    {
        return Err(rusqlite::Error::InvalidParameterName(
            "ordered node ids do not match destination scope".to_owned(),
        ));
    }
    for (position, node_id) in ordered_ids.iter().enumerate() {
        tx.execute(
            "UPDATE nodes SET position = ?2 WHERE id = ?1",
            rusqlite::params![node_id, position as i64],
        )?;
    }
    Ok(unlinked)
}

/// Companion variant of `move_and_reorder`: validates exact visible destination
/// membership (omitting host-only Files-only tabs) and merges omitted tabs back
/// into their existing destination positions in the same transaction.
pub fn move_and_reorder_merging_hidden(
    tx: &Transaction<'_>,
    id: &str,
    parent_id: Option<&str>,
    ordered_ids: &[String],
) -> rusqlite::Result<usize> {
    let node = get(tx, id)?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
    if is_app_only_tab(&node) {
        return Err(rusqlite::Error::InvalidParameterName(
            "cannot move a host-only Files tab from a companion client".to_owned(),
        ));
    }
    let parent = match parent_id {
        Some(parent_id) => Some(get(tx, parent_id)?.ok_or(rusqlite::Error::QueryReturnedNoRows)?),
        None => None,
    };
    let parent_type = parent.as_ref().map(|p| p.node_type);
    let allowed = match node.node_type {
        NodeType::Project => parent_type.is_none(),
        NodeType::Tab | NodeType::Mission => {
            matches!(parent_type, None | Some(NodeType::Project))
        }
    };
    if !allowed {
        return Err(rusqlite::Error::InvalidParameterName(format!(
            "cannot nest a {} node under this parent",
            node_type_str(node.node_type)
        )));
    }

    let scope_sql = format!(
        "SELECT {} FROM nodes
         WHERE parent_id IS ?1 AND pinned_position IS NULL
         ORDER BY position, created_at",
        select_list(COLUMNS)
    );
    let before_rows: Vec<NodeRow> = {
        let mut stmt = tx.prepare(&scope_sql)?;
        stmt.query_map([parent_id], |row| from_row(row).map_err(de_err))?
            .collect::<rusqlite::Result<_>>()?
    };

    let old_project = effective_project(tx, node.parent_id.as_deref())?;
    let new_project = match (&parent, parent_type) {
        (Some(p), Some(NodeType::Project)) => p.ref_id.clone(),
        _ => None,
    };
    let unlinked = if old_project != new_project {
        write_project_through(tx, &node, new_project.as_deref())?
    } else {
        0
    };

    tx.execute(
        "UPDATE nodes SET parent_id = ?2 WHERE id = ?1",
        rusqlite::params![id, parent_id],
    )?;

    let after_rows: Vec<NodeRow> = {
        let mut stmt = tx.prepare(&scope_sql)?;
        stmt.query_map([parent_id], |row| from_row(row).map_err(de_err))?
            .collect::<rusqlite::Result<_>>()?
    };
    let visible: Vec<&str> = after_rows
        .iter()
        .filter(|row| !is_app_only_tab(row))
        .map(|row| row.id.as_str())
        .collect();
    let expected: HashSet<&str> = visible.iter().copied().collect();
    let provided: HashSet<&str> = ordered_ids.iter().map(String::as_str).collect();
    if ordered_ids.len() != visible.len()
        || provided.len() != ordered_ids.len()
        || provided != expected
    {
        return Err(rusqlite::Error::InvalidParameterName(
            "ordered node ids do not match destination scope".to_owned(),
        ));
    }

    let mut vis_iter = ordered_ids.iter();
    let mut merged = Vec::with_capacity(after_rows.len());
    for row in &before_rows {
        if is_app_only_tab(row) {
            merged.push(row.id.clone());
        } else if let Some(next_id) = vis_iter.next() {
            merged.push(next_id.clone());
        }
    }
    merged.extend(vis_iter.cloned());
    for (position, node_id) in merged.iter().enumerate() {
        tx.execute(
            "UPDATE nodes SET position = ?2 WHERE id = ?1",
            rusqlite::params![node_id, position as i64],
        )?;
    }
    Ok(unlinked)
}

/// The project a node belongs to by placement: its parent when the
/// parent is a project node.
pub fn effective_project(
    conn: &Connection,
    parent_id: Option<&str>,
) -> rusqlite::Result<Option<String>> {
    let Some(parent_id) = parent_id else {
        return Ok(None);
    };
    Ok(get(conn, parent_id)?
        .filter(|p| p.node_type == NodeType::Project)
        .and_then(|p| p.ref_id))
}

/// Returns how many mission links the move dropped (#748).
fn write_project_through(
    conn: &Connection,
    node: &NodeRow,
    project_id: Option<&str>,
) -> rusqlite::Result<usize> {
    let mut unlinked = 0;
    match node.node_type {
        NodeType::Tab => {
            if let Some(layout) = node.layout.as_deref() {
                unlinked += write_layout_project(conn, layout, project_id)?;
            }
        }
        NodeType::Mission => {
            let Some(mission_id) = node.ref_id.as_deref() else {
                return Ok(0);
            };
            conn.execute(
                "UPDATE missions SET project_id = ?2 WHERE id = ?1",
                rusqlite::params![mission_id, project_id],
            )?;
            conn.execute(
                "UPDATE sessions SET project_id = ?2 WHERE mission_id = ?1",
                rusqlite::params![mission_id, project_id],
            )?;
            unlinked += super::mission::unlink_across_projects(conn)?;
            if let Some(layout) = node.layout.as_deref() {
                unlinked += write_layout_project(conn, layout, project_id)?;
            }
        }
        NodeType::Project => {}
    }
    Ok(unlinked)
}

/// Moves the layout's chats into `project_id` and returns how many mission
/// links that dropped, since a mission links only to a chat in its project.
pub fn write_layout_project(
    conn: &Connection,
    layout: &str,
    project_id: Option<&str>,
) -> rusqlite::Result<usize> {
    for session_id in session_ids_from_layout(layout) {
        conn.execute(
            "UPDATE sessions SET project_id = ?2
             WHERE id = ?1 AND mission_id IS NULL AND slot_id IS NULL",
            rusqlite::params![session_id, project_id],
        )?;
    }
    super::mission::unlink_across_projects(conn)
}

pub fn layout_has_app_panes(layout: &str) -> bool {
    runner_core::pane_layout::PaneLayout::from_layout_str("", layout)
        .is_ok_and(|parsed| parsed.has_app_panes())
}

pub fn has_app_panes(row: &NodeRow) -> bool {
    row.node_type == NodeType::Tab && row.layout.as_deref().is_some_and(layout_has_app_panes)
}

pub fn is_app_only_tab(row: &NodeRow) -> bool {
    row.node_type == NodeType::Tab
        && row.layout.as_deref().is_some_and(|layout| {
            runner_core::pane_layout::PaneLayout::from_layout_str("", layout)
                .is_ok_and(|parsed| parsed.is_app_only())
        })
}

pub fn session_ids(row: &NodeRow) -> Vec<String> {
    row.layout
        .as_deref()
        .map(session_ids_from_layout)
        .unwrap_or_default()
}

pub fn session_ids_from_layout(layout: &str) -> Vec<String> {
    serde_json::from_str::<StoredLayout>(layout)
        .map(|layout| {
            layout
                .slots
                .into_iter()
                .flatten()
                .chain(layout.drawer.shells)
                .collect()
        })
        .unwrap_or_default()
}

pub fn drawer_session_ids(row: &NodeRow) -> Vec<String> {
    row.layout
        .as_deref()
        .map(drawer_session_ids_from_layout)
        .unwrap_or_default()
}

pub fn drawer_session_ids_from_layout(layout: &str) -> Vec<String> {
    serde_json::from_str::<StoredLayout>(layout)
        .map(|layout| layout.drawer.shells)
        .unwrap_or_default()
}

pub fn find_for_session(conn: &Connection, session_id: &str) -> rusqlite::Result<Option<NodeRow>> {
    Ok(list(conn)?
        .into_iter()
        .filter(|row| row.node_type == NodeType::Tab)
        .find(|row| session_ids(row).iter().any(|id| id == session_id)))
}

pub fn find_mission_for_drawer_session(
    conn: &Connection,
    session_id: &str,
) -> rusqlite::Result<Option<NodeRow>> {
    Ok(list(conn)?
        .into_iter()
        .filter(|row| row.node_type == NodeType::Mission)
        .find(|row| drawer_session_ids(row).iter().any(|id| id == session_id)))
}

fn max_timestamp(values: &[Option<&str>], now: chrono::DateTime<Utc>) -> String {
    values
        .iter()
        .flatten()
        .filter_map(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
        .map(|value| value.with_timezone(&Utc))
        .chain(std::iter::once(now))
        .max()
        .expect("now always supplies a timestamp")
        .to_rfc3339()
}

pub fn record_completion(
    conn: &Connection,
    id: &str,
    viewed: bool,
    now: chrono::DateTime<Utc>,
) -> rusqlite::Result<Option<NodeRow>> {
    let Some(row) = get(conn, id)? else {
        return Ok(None);
    };
    let completed_at = max_timestamp(&[row.last_completed_at.as_deref()], now);
    let viewed_at = viewed.then(|| {
        max_timestamp(
            &[row.last_viewed_at.as_deref(), Some(completed_at.as_str())],
            now,
        )
    });
    conn.execute(
        "UPDATE nodes
         SET last_completed_at = ?2,
             last_viewed_at = CASE WHEN ?3 THEN ?4 ELSE last_viewed_at END
         WHERE id = ?1",
        rusqlite::params![id, completed_at, viewed, viewed_at],
    )?;
    get(conn, id)
}

pub fn restore_completion_if_matches(
    conn: &Connection,
    id: &str,
    expected_completed_at: &str,
    previous_completed_at: Option<&str>,
) -> rusqlite::Result<bool> {
    let updated = conn.execute(
        "UPDATE nodes SET last_completed_at = ?3 WHERE id = ?1 AND last_completed_at = ?2",
        rusqlite::params![id, expected_completed_at, previous_completed_at],
    )?;
    Ok(updated > 0)
}

pub fn mark_viewed(
    conn: &Connection,
    id: &str,
    now: chrono::DateTime<Utc>,
) -> rusqlite::Result<Option<NodeRow>> {
    let Some(row) = get(conn, id)? else {
        return Ok(None);
    };
    let viewed_at = max_timestamp(
        &[
            row.last_viewed_at.as_deref(),
            row.last_completed_at.as_deref(),
        ],
        now,
    );
    conn.execute(
        "UPDATE nodes SET last_viewed_at = ?2 WHERE id = ?1",
        rusqlite::params![id, viewed_at],
    )?;
    get(conn, id)
}

/// Rust mirror of the frontend's `tabHasUnreadCompletion`
/// (chatAttention.ts): parsed comparison, not string order —
/// chrono's RFC3339 fractional-second width varies.
fn has_unread_completion(completed_at: Option<&str>, viewed_at: Option<&str>) -> bool {
    let Some(completed) =
        completed_at.and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
    else {
        return false;
    };
    let Some(viewed) = viewed_at.and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
    else {
        return true;
    };
    completed > viewed
}

/// Startup sweep, run alongside the stale-`running` session demotion:
/// a completion recorded by a prior app process points at output whose
/// in-memory ring died with it, so a carried-over unread dot would
/// advertise a result the app can no longer show. Stamp those tabs
/// viewed. Returns the number of tab nodes cleared.
pub fn clear_unread_on_startup(
    conn: &Connection,
    now: chrono::DateTime<Utc>,
) -> rusqlite::Result<usize> {
    let mut cleared = 0;
    for row in list(conn)? {
        if !has_unread_completion(
            row.last_completed_at.as_deref(),
            row.last_viewed_at.as_deref(),
        ) {
            continue;
        }
        let viewed_at = max_timestamp(
            &[
                row.last_viewed_at.as_deref(),
                row.last_completed_at.as_deref(),
            ],
            now,
        );
        cleared += conn.execute(
            "UPDATE nodes SET last_viewed_at = ?2 WHERE id = ?1",
            rusqlite::params![row.id, viewed_at],
        )?;
    }
    Ok(cleared)
}

/// Invariant repair for the whole tree, run inside the caller's
/// transaction on every tree read:
///
///   - every `projects` row has a project node (created at the root
///     end); project nodes whose row is gone are removed, children
///     reparented to root;
///   - every non-archived mission has a mission node (under its
///     project node when bound); mission nodes whose mission is
///     archived or deleted are removed — this is what re-creates a
///     node on unarchive without special-case handling;
///   - every active direct session is covered by a tab or mission drawer
///     layout; uncovered sessions get a fresh single-slot tab node,
///     parented under their project's node when `project_id` is set,
///     placed by `new_node_position` (original position not
///     remembered, matching pre-node archive/restore behavior).
pub fn ensure_active_sessions(conn: &Connection) -> rusqlite::Result<()> {
    // Projects.
    let project_ids: Vec<String> = conn
        .prepare("SELECT id FROM projects ORDER BY position, created_at")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for project_id in &project_ids {
        ensure_project_node(conn, project_id)?;
    }
    let stale_projects: Vec<String> = conn
        .prepare(
            "SELECT ref_id FROM nodes
             WHERE type = 'project'
               AND ref_id NOT IN (SELECT id FROM projects)",
        )?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for project_id in &stale_projects {
        delete_project_node(conn, project_id)?;
    }

    // Missions.
    let missions: Vec<(String, Option<String>)> = conn
        .prepare(
            "SELECT id, project_id FROM missions
             WHERE archived_at IS NULL
             ORDER BY started_at, id",
        )?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (mission_id, project_id) in &missions {
        ensure_mission_node(conn, mission_id, project_id.as_deref())?;
    }
    let stale_missions: Vec<String> = conn
        .prepare(
            "SELECT id FROM nodes
             WHERE type = 'mission'
               AND ref_id NOT IN
                   (SELECT id FROM missions WHERE archived_at IS NULL)",
        )?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in &stale_missions {
        delete(conn, id)?;
    }

    // Direct sessions -> tab nodes.
    let covered: HashSet<String> = list(conn)?
        .iter()
        .filter(|row| matches!(row.node_type, NodeType::Tab | NodeType::Mission))
        .flat_map(session_ids)
        .collect();
    let mut stmt = conn.prepare(
        "SELECT id, project_id FROM sessions
         WHERE mission_id IS NULL AND slot_id IS NULL AND archived_at IS NULL
         ORDER BY COALESCE(started_at, stopped_at), id",
    )?;
    let sessions: Vec<(String, Option<String>)> = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    for (session_id, project_id) in sessions.into_iter().filter(|(id, _)| !covered.contains(id)) {
        let parent = match project_id.as_deref() {
            Some(project_id) => Some(ensure_project_node(conn, project_id)?.id),
            None => None,
        };
        let layout = serde_json::json!({
            "preset": "single",
            "slots": [session_id],
            "sizes": {},
        })
        .to_string();
        let position = new_node_position(conn, parent.as_deref())?;
        create_tab(conn, parent.as_deref(), "", position, &layout)?;
    }
    Ok(())
}

pub fn remove_session(conn: &Connection, session_id: &str) -> rusqlite::Result<()> {
    remove_session_except(conn, session_id, None)
}

fn remove_session_from_drawer_json(
    drawer: &mut serde_json::Map<String, serde_json::Value>,
    session_id: &str,
) -> (bool, bool) {
    let mut changed = false;
    let active = drawer
        .get("active")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or_default() as usize;
    let (drawer_empty, next_active) =
        if let Some(shells) = drawer.get_mut("shells").and_then(|v| v.as_array_mut()) {
            let removed = shells
                .iter()
                .position(|shell| shell.as_str() == Some(session_id));
            if let Some(index) = removed {
                shells.remove(index);
                changed = true;
            }
            let next_active = if shells.is_empty() {
                0
            } else if removed.is_some_and(|index| index <= active) {
                active.saturating_sub(1)
            } else {
                active.min(shells.len() - 1)
            };
            (shells.is_empty(), next_active)
        } else {
            (true, 0)
        };
    if drawer_empty {
        drawer.insert("open".into(), serde_json::Value::Bool(false));
    }
    drawer.insert("active".into(), serde_json::json!(next_active));
    (changed, drawer_empty)
}

pub(crate) fn remove_session_except(
    conn: &Connection,
    session_id: &str,
    preserved_node_id: Option<&str>,
) -> rusqlite::Result<()> {
    for row in list(conn)? {
        if !matches!(row.node_type, NodeType::Tab | NodeType::Mission)
            || preserved_node_id == Some(row.id.as_str())
        {
            continue;
        }
        let Some(layout_text) = row.layout.as_deref() else {
            continue;
        };
        let Ok(mut layout) = serde_json::from_str::<serde_json::Value>(layout_text) else {
            continue;
        };
        if row.node_type == NodeType::Tab && layout_has_app_panes(layout_text) {
            let Ok(mut parsed) = runner_core::pane_layout::PaneLayout::from_node_row(&row) else {
                continue;
            };
            let matching_panes: Vec<String> = parsed
                .root
                .leaves()
                .into_iter()
                .filter(|leaf| leaf.session_id.as_deref() == Some(session_id))
                .map(|leaf| leaf.id.clone())
                .collect();
            let mut mixed_changed = false;
            for pane_id in matching_panes {
                if !parsed.close_pane(&pane_id) {
                    parsed.remove_session(session_id);
                }
                mixed_changed = true;
            }
            if let Some(drawer) = layout.get_mut("drawer").and_then(|v| v.as_object_mut()) {
                let (drawer_changed, _) = remove_session_from_drawer_json(drawer, session_id);
                if drawer_changed {
                    mixed_changed = true;
                }
            }
            if !mixed_changed {
                continue;
            }
            let Ok(serialized) = parsed.serialize() else {
                continue;
            };
            let Ok(mut next_value) = serde_json::from_str::<serde_json::Value>(&serialized) else {
                continue;
            };
            if let Some(drawer) = layout.get("drawer").cloned() {
                let has_drawer_shells = drawer
                    .get("shells")
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|shells| !shells.is_empty());
                if has_drawer_shells {
                    if let Some(obj) = next_value.as_object_mut() {
                        obj.insert("drawer".into(), drawer);
                    }
                }
            }
            conn.execute(
                "UPDATE nodes SET layout = ?2 WHERE id = ?1",
                rusqlite::params![row.id, next_value.to_string()],
            )?;
            continue;
        }
        let mut changed = false;
        let slots_empty =
            if let Some(slots) = layout.get_mut("slots").and_then(|v| v.as_array_mut()) {
                for slot in slots.iter_mut() {
                    if slot.as_str() == Some(session_id) {
                        *slot = serde_json::Value::Null;
                        changed = true;
                    }
                }
                slots.iter().all(serde_json::Value::is_null)
            } else {
                true
            };
        let drawer_empty =
            if let Some(drawer) = layout.get_mut("drawer").and_then(|v| v.as_object_mut()) {
                let (drawer_changed, drawer_empty) =
                    remove_session_from_drawer_json(drawer, session_id);
                if drawer_changed {
                    changed = true;
                }
                drawer_empty
            } else {
                true
            };
        if !changed {
            continue;
        }
        if row.node_type == NodeType::Tab && slots_empty && drawer_empty {
            delete(conn, &row.id)?;
        } else {
            conn.execute(
                "UPDATE nodes SET layout = ?2 WHERE id = ?1",
                rusqlite::params![row.id, layout.to_string()],
            )?;
        }
    }
    Ok(())
}

pub(crate) fn container_tabs(
    conn: &Connection,
    container_id: &str,
) -> rusqlite::Result<Vec<NodeRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {} FROM nodes
         WHERE parent_id = ?1 AND type = 'tab'
         ORDER BY position, created_at",
        select_list(COLUMNS)
    ))?;
    stmt.query_map([container_id], |row| from_row(row).map_err(de_err))?
        .collect()
}

/// Refuse removing a container's tabs while any member session is missing,
/// bound to a mission or slot, or still running.
pub fn check_container_tabs_removable(
    conn: &Connection,
    container_id: &str,
) -> rusqlite::Result<()> {
    let session_ids: HashSet<String> = container_tabs(conn, container_id)?
        .iter()
        .flat_map(session_ids)
        .collect();
    for id in &session_ids {
        let removable: bool = conn.query_row(
            "SELECT EXISTS(
                 SELECT 1 FROM sessions
                  WHERE id = ?1 AND mission_id IS NULL AND slot_id IS NULL
                    AND status != 'running')",
            [id],
            |row| row.get(0),
        )?;
        if !removable {
            return Err(rusqlite::Error::InvalidParameterName(format!(
                "session {id} is missing or still running"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Barrier};

    use chrono::TimeZone;

    use super::NodeType;
    use crate::db;

    fn parsed(value: Option<&str>) -> chrono::DateTime<chrono::FixedOffset> {
        chrono::DateTime::parse_from_rfc3339(value.expect("timestamp")).unwrap()
    }

    fn insert_session(conn: &rusqlite::Connection, id: &str, project_id: Option<&str>) {
        conn.execute(
            "INSERT INTO sessions (id, status, project_id, archived_at)
             VALUES (?1, 'stopped', ?2, NULL)",
            rusqlite::params![id, project_id],
        )
        .unwrap();
    }

    fn insert_mission(
        conn: &rusqlite::Connection,
        id: &str,
        project_id: Option<&str>,
        archived: bool,
    ) {
        conn.execute(
            "INSERT OR IGNORE INTO crews (id, name, created_at, updated_at)
             VALUES ('c1', 'Crew', '2026-07-01T00:00:00Z', '2026-07-01T00:00:00Z')",
            [],
        )
        .unwrap();
        let archived_at = archived.then_some("2026-07-02T00:00:00Z");
        conn.execute(
            "INSERT INTO missions (id, crew_id, title, status, started_at,
                                   project_id, archived_at)
             VALUES (?1, 'c1', 'M', 'running', '2026-07-01T00:00:00Z', ?2, ?3)",
            rusqlite::params![id, project_id, archived_at],
        )
        .unwrap();
    }

    #[test]
    fn attention_watermarks_default_null_and_remain_monotonic() {
        let pool = db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();
        let row = super::create_tab(
            &conn,
            None,
            "chat",
            0,
            r#"{"preset":"single","slots":["s1"],"sizes":{}}"#,
        )
        .unwrap();
        assert_eq!(row.last_completed_at, None);
        assert_eq!(row.last_viewed_at, None);

        let first = chrono::Utc.timestamp_opt(200, 0).single().unwrap();
        let earlier = chrono::Utc.timestamp_opt(100, 0).single().unwrap();
        let later = chrono::Utc.timestamp_opt(300, 0).single().unwrap();
        let completed = super::record_completion(&conn, &row.id, false, first)
            .unwrap()
            .unwrap();
        assert_eq!(completed.last_viewed_at, None);

        let viewed = super::mark_viewed(&conn, &row.id, earlier)
            .unwrap()
            .unwrap();
        assert!(
            parsed(viewed.last_viewed_at.as_deref()) >= parsed(viewed.last_completed_at.as_deref())
        );

        let regressed = super::record_completion(&conn, &row.id, false, earlier)
            .unwrap()
            .unwrap();
        assert_eq!(
            parsed(regressed.last_completed_at.as_deref()),
            parsed(viewed.last_completed_at.as_deref())
        );

        let unread = super::record_completion(&conn, &row.id, false, later)
            .unwrap()
            .unwrap();
        assert!(
            parsed(unread.last_completed_at.as_deref()) > parsed(unread.last_viewed_at.as_deref())
        );

        let visible_completion = super::record_completion(&conn, &row.id, true, later)
            .unwrap()
            .unwrap();
        assert_eq!(
            parsed(visible_completion.last_completed_at.as_deref()),
            parsed(visible_completion.last_viewed_at.as_deref())
        );
    }

    #[test]
    fn startup_clear_stamps_only_unread_completions_viewed() {
        let pool = db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();
        let unread = super::create_tab(
            &conn,
            None,
            "unread",
            0,
            r#"{"preset":"single","slots":["s1"],"sizes":{}}"#,
        )
        .unwrap();
        let viewed = super::create_tab(
            &conn,
            None,
            "viewed",
            1,
            r#"{"preset":"single","slots":["s2"],"sizes":{}}"#,
        )
        .unwrap();
        let fresh = super::create_tab(
            &conn,
            None,
            "fresh",
            2,
            r#"{"preset":"single","slots":["s3"],"sizes":{}}"#,
        )
        .unwrap();

        let completed_at = chrono::Utc.timestamp_opt(200, 0).single().unwrap();
        super::record_completion(&conn, &unread.id, false, completed_at).unwrap();
        super::record_completion(&conn, &viewed.id, true, completed_at).unwrap();
        let viewed_before = super::get(&conn, &viewed.id).unwrap().unwrap();

        let now = chrono::Utc.timestamp_opt(300, 0).single().unwrap();
        assert_eq!(super::clear_unread_on_startup(&conn, now).unwrap(), 1);

        let unread_after = super::get(&conn, &unread.id).unwrap().unwrap();
        assert!(
            parsed(unread_after.last_viewed_at.as_deref())
                >= parsed(unread_after.last_completed_at.as_deref())
        );
        let viewed_after = super::get(&conn, &viewed.id).unwrap().unwrap();
        assert_eq!(viewed_after.last_viewed_at, viewed_before.last_viewed_at);
        let fresh_after = super::get(&conn, &fresh.id).unwrap().unwrap();
        assert_eq!(fresh_after.last_viewed_at, None);

        assert_eq!(super::clear_unread_on_startup(&conn, now).unwrap(), 0);
    }

    #[test]
    fn structural_upsert_preserves_attention_watermarks_and_pin() {
        let pool = db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();
        let mut stale = super::create_tab(
            &conn,
            None,
            "chat",
            0,
            r#"{"preset":"single","slots":["s1"],"sizes":{}}"#,
        )
        .unwrap();
        let completed_at = chrono::Utc.timestamp_opt(200, 0).single().unwrap();
        super::record_completion(&conn, &stale.id, true, completed_at).unwrap();
        super::set_pinned(&conn, &stale.id, true).unwrap();
        let before = super::get(&conn, &stale.id).unwrap().unwrap();

        stale.name = Some("renamed".into());
        stale.layout = Some(r#"{"preset":"cols-2","slots":["s1",null],"sizes":{}}"#.into());
        super::upsert_move_not_copy(&conn, &stale).unwrap();

        let project = crate::repo::project::create(&conn, "Project", Some("/tmp/project")).unwrap();
        let project_node = super::ensure_project_node(&conn, &project.id).unwrap();
        let peer = super::create_tab(
            &conn,
            Some(&project_node.id),
            "peer",
            0,
            r#"{"preset":"single","slots":["s2"],"sizes":{}}"#,
        )
        .unwrap();
        let mut conn = conn;
        let tx = conn.transaction().unwrap();
        super::move_and_reorder(&tx, &stale.id, Some(&project_node.id), &[peer.id]).unwrap();
        tx.commit().unwrap();

        let after = super::get(&conn, &stale.id).unwrap().unwrap();
        assert_eq!(after.name.as_deref(), Some("renamed"));
        assert_eq!(after.layout, stale.layout);
        assert_eq!(after.parent_id, Some(project_node.id));
        assert_eq!(after.position, before.position);
        assert_eq!(after.last_completed_at, before.last_completed_at);
        assert_eq!(after.last_viewed_at, before.last_viewed_at);
        assert_eq!(after.pinned_position, before.pinned_position);
        assert!(after.pinned_position.is_some());
    }

    #[test]
    fn ensure_active_sessions_creates_stable_single_tabs_once() {
        let pool = db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();
        insert_session(&conn, "s1", None);
        super::ensure_active_sessions(&conn).unwrap();
        let first = super::list(&conn).unwrap();
        super::ensure_active_sessions(&conn).unwrap();
        let second = super::list(&conn).unwrap();
        assert_eq!(first, second);
        assert_eq!(super::session_ids(&first[0]), ["s1"]);
    }

    #[test]
    fn ensure_active_sessions_parents_project_bound_chats_under_their_project() {
        let pool = db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();
        let project = crate::repo::project::create(&conn, "A", Some("/tmp/a")).unwrap();
        insert_session(&conn, "s1", Some(&project.id));
        insert_session(&conn, "s2", None);

        super::ensure_active_sessions(&conn).unwrap();

        let rows = super::list(&conn).unwrap();
        let project_node = rows
            .iter()
            .find(|row| row.node_type == NodeType::Project)
            .expect("project node repaired");
        assert_eq!(project_node.ref_id.as_deref(), Some(project.id.as_str()));
        let bound = rows
            .iter()
            .find(|row| super::session_ids(row) == ["s1"])
            .unwrap();
        assert_eq!(bound.parent_id.as_deref(), Some(project_node.id.as_str()));
        let loose = rows
            .iter()
            .find(|row| super::session_ids(row) == ["s2"])
            .unwrap();
        assert_eq!(loose.parent_id, None);
    }

    #[test]
    fn new_tabs_and_missions_open_first_and_projects_join_the_end() {
        let pool = db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();
        let project = crate::repo::project::create(&conn, "A", Some("/tmp/a")).unwrap();
        let project_node = super::ensure_project_node(&conn, &project.id).unwrap();
        for (session_id, mission_id) in [("s1", "m1"), ("s2", "m2")] {
            insert_session(&conn, session_id, Some(&project.id));
            insert_session(&conn, &format!("root-{session_id}"), None);
            super::ensure_active_sessions(&conn).unwrap();
            insert_mission(&conn, mission_id, Some(&project.id), false);
            insert_mission(&conn, &format!("root-{mission_id}"), None, false);
            super::ensure_active_sessions(&conn).unwrap();
        }
        let second = crate::repo::project::create(&conn, "B", Some("/tmp/b")).unwrap();
        let second_node = super::ensure_project_node(&conn, &second.id).unwrap();

        let rows = super::list(&conn).unwrap();
        let label = |row: &super::NodeRow| match row.node_type {
            NodeType::Tab => super::session_ids(row)[0].clone(),
            _ => row.ref_id.clone().unwrap(),
        };
        let scope = |parent_id: Option<&str>| {
            rows.iter()
                .filter(|row| row.parent_id.as_deref() == parent_id)
                .filter(|row| row.node_type != NodeType::Project)
                .map(label)
                .collect::<Vec<_>>()
        };
        assert_eq!(scope(Some(&project_node.id)), ["m2", "s2", "m1", "s1"]);
        assert_eq!(scope(None), ["root-m2", "root-s2", "root-m1", "root-s1"]);
        let projects = rows
            .iter()
            .filter(|row| row.node_type == NodeType::Project)
            .map(|row| row.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            projects,
            [project_node.id.as_str(), second_node.id.as_str()]
        );
    }

    #[test]
    fn ensure_active_sessions_repairs_mission_nodes() {
        let pool = db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();
        let project = crate::repo::project::create(&conn, "A", Some("/tmp/a")).unwrap();
        insert_mission(&conn, "m-live", Some(&project.id), false);
        insert_mission(&conn, "m-arch", None, true);
        // Stale node for the archived mission, as if archive crashed
        // before removing it.
        super::ensure_mission_node(&conn, "m-arch", None).unwrap();
        conn.execute(
            "UPDATE missions SET archived_at = '2026-07-02T00:00:00Z' WHERE id = 'm-arch'",
            [],
        )
        .unwrap();

        super::ensure_active_sessions(&conn).unwrap();

        let live = super::find_by_ref(&conn, NodeType::Mission, "m-live")
            .unwrap()
            .expect("live mission node repaired");
        let project_node = super::find_by_ref(&conn, NodeType::Project, &project.id)
            .unwrap()
            .unwrap();
        assert_eq!(live.parent_id.as_deref(), Some(project_node.id.as_str()));
        assert!(super::find_by_ref(&conn, NodeType::Mission, "m-arch")
            .unwrap()
            .is_none());
    }

    #[test]
    fn concurrent_tree_reads_seed_one_tab() {
        let dir = tempfile::tempdir().unwrap();
        let pool = db::open_pool(&dir.path().join("runner.db")).unwrap();
        {
            let conn = pool.get().unwrap();
            insert_session(&conn, "s1", None);
        }

        let barrier = Arc::new(Barrier::new(3));
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let pool = pool.clone();
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    let mut conn = pool.get().unwrap();
                    barrier.wait();
                    super::list_with_repair(&mut conn).unwrap()
                })
            })
            .collect();
        barrier.wait();
        for handle in handles {
            let rows = handle.join().unwrap();
            assert_eq!(
                rows.iter().flat_map(super::session_ids).collect::<Vec<_>>(),
                ["s1"]
            );
        }

        let conn = pool.get().unwrap();
        let rows = super::list(&conn).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(super::session_ids(&rows[0]), ["s1"]);
    }

    #[test]
    fn remove_session_deletes_empty_tab_and_preserves_other_members() {
        let pool = db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();
        let row = super::create_tab(
            &conn,
            None,
            "pair",
            0,
            r#"{"preset":"cols-2","slots":["a","b"],"sizes":{}}"#,
        )
        .unwrap();
        super::remove_session(&conn, "a").unwrap();
        assert_eq!(
            super::session_ids(&super::get(&conn, &row.id).unwrap().unwrap()),
            ["b"]
        );
        super::remove_session(&conn, "b").unwrap();
        assert!(super::get(&conn, &row.id).unwrap().is_none());
    }

    #[test]
    fn drawer_shells_are_members_for_coverage_and_removal() {
        let pool = db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();
        insert_session(&conn, "chat", None);
        insert_session(&conn, "drawer-shell", None);
        let tab = super::create_tab(
            &conn,
            None,
            "chat",
            0,
            r#"{"preset":"single","slots":["chat"],"sizes":{},"drawer":{"open":true,"height":280,"shells":["drawer-shell"],"active":0}}"#,
        )
        .unwrap();

        super::ensure_active_sessions(&conn).unwrap();
        let rows = super::list(&conn).unwrap();
        assert_eq!(
            rows.iter()
                .filter(|row| row.node_type == NodeType::Tab)
                .count(),
            1
        );
        assert_eq!(super::session_ids(&tab), ["chat", "drawer-shell"]);
        assert_eq!(super::drawer_session_ids(&tab), ["drawer-shell"]);

        super::remove_session(&conn, "drawer-shell").unwrap();
        let stored = super::get(&conn, &tab.id).unwrap().unwrap();
        let layout: serde_json::Value =
            serde_json::from_str(stored.layout.as_deref().unwrap()).unwrap();
        assert_eq!(layout["drawer"]["shells"], serde_json::json!([]));
        assert_eq!(layout["drawer"]["open"], false);
        assert_eq!(super::session_ids(&stored), ["chat"]);
    }

    #[test]
    fn mission_drawer_shells_are_covered_without_becoming_tabs() {
        let pool = db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();
        insert_mission(&conn, "mission-1", None, false);
        insert_session(&conn, "drawer-shell", None);
        let mission = super::ensure_mission_node(&conn, "mission-1", None).unwrap();
        conn.execute(
            "UPDATE nodes SET layout = ?2 WHERE id = ?1",
            rusqlite::params![
                mission.id,
                r#"{"drawer":{"open":true,"height":280,"shells":["drawer-shell"],"active":0}}"#
            ],
        )
        .unwrap();

        super::ensure_active_sessions(&conn).unwrap();

        let rows = super::list(&conn).unwrap();
        assert_eq!(
            rows.iter()
                .filter(|row| row.node_type == NodeType::Tab)
                .count(),
            0
        );
        let stored = super::get(&conn, &mission.id).unwrap().unwrap();
        assert_eq!(super::session_ids(&stored), ["drawer-shell"]);
        assert_eq!(super::drawer_session_ids(&stored), ["drawer-shell"]);

        super::remove_session(&conn, "drawer-shell").unwrap();
        let stored = super::get(&conn, &mission.id).unwrap().unwrap();
        let layout: serde_json::Value =
            serde_json::from_str(stored.layout.as_deref().unwrap()).unwrap();
        assert_eq!(layout["drawer"]["shells"], serde_json::json!([]));
        assert_eq!(layout["drawer"]["open"], false);
    }

    #[test]
    fn remove_session_keeps_slot_changes_when_a_drawer_has_no_shell_list() {
        let pool = db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();
        insert_session(&conn, "chat", None);
        let tab = super::create_tab(
            &conn,
            None,
            "chat",
            0,
            r#"{"preset":"single","slots":["chat"],"sizes":{},"drawer":{"open":false,"height":280,"active":0}}"#,
        )
        .unwrap();

        super::remove_session(&conn, "chat").unwrap();

        assert!(super::get(&conn, &tab.id).unwrap().is_none());
    }

    #[test]
    fn node_with_children_is_refused_with_the_schema_error() {
        use crate::test_support::{foreign_keys_off, row_count};
        let pool = db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();
        let project = crate::repo::project::create(&conn, "P", Some("/tmp/p")).unwrap();
        let parent = super::ensure_project_node(&conn, &project.id).unwrap();
        let child = super::create_tab(&conn, Some(&parent.id), "", 0, "{}").unwrap();
        let schema_error = conn
            .execute("DELETE FROM nodes WHERE id = ?1", [&parent.id])
            .unwrap_err();

        foreign_keys_off(&conn);
        let refused = super::delete(&conn, &parent.id).unwrap_err();
        assert_eq!(refused, schema_error);
        assert_eq!(refused.to_string(), "FOREIGN KEY constraint failed");
        assert_eq!(
            row_count(&conn, "SELECT COUNT(*) FROM nodes"),
            2,
            "nothing written"
        );

        assert_eq!(super::delete(&conn, &child.id).unwrap(), 1);
        assert_eq!(super::delete(&conn, &parent.id).unwrap(), 1);
        assert_eq!(row_count(&conn, "SELECT COUNT(*) FROM nodes"), 0);
    }

    #[test]
    fn delete_project_node_reparents_children_with_foreign_keys_off() {
        use crate::test_support::foreign_keys_off;
        let pool = db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();
        foreign_keys_off(&conn);
        insert_session(&conn, "chat", None);
        let project = crate::repo::project::create(&conn, "Project", Some("/tmp/project")).unwrap();
        let project_node = super::ensure_project_node(&conn, &project.id).unwrap();
        let tab = super::create_tab(
            &conn,
            Some(&project_node.id),
            "",
            0,
            r#"{"preset":"single","slots":["chat"],"sizes":{}}"#,
        )
        .unwrap();
        insert_mission(&conn, "m1", Some(&project.id), false);
        let mission = super::ensure_mission_node(&conn, "m1", Some(&project.id)).unwrap();

        super::delete_project_node(&conn, &project.id).unwrap();

        assert!(super::get(&conn, &project_node.id).unwrap().is_none());
        for child in [&tab.id, &mission.id] {
            let row = super::get(&conn, child).unwrap().unwrap();
            assert_eq!(row.parent_id, None, "{child} moved to the root first");
        }
    }

    #[test]
    fn upsert_moves_sessions_out_of_other_tabs() {
        let pool = db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();
        let source = super::create_tab(
            &conn,
            None,
            "source",
            0,
            r#"{"preset":"cols-2","slots":["a","b"],"sizes":{}}"#,
        )
        .unwrap();
        let mut target = super::create_tab(
            &conn,
            None,
            "target",
            1,
            r#"{"preset":"single","slots":[null],"sizes":{}}"#,
        )
        .unwrap();
        target.layout = Some(r#"{"preset":"single","slots":["b"],"sizes":{}}"#.to_owned());
        super::upsert_move_not_copy(&conn, &target).unwrap();

        assert_eq!(
            super::session_ids(&super::get(&conn, &source.id).unwrap().unwrap()),
            ["a"]
        );
        assert_eq!(
            super::session_ids(&super::get(&conn, &target.id).unwrap().unwrap()),
            ["b"]
        );
    }

    #[test]
    fn move_and_reorder_changes_scope_and_persists_exact_order() {
        let pool = db::open_in_memory().unwrap();
        let mut conn = pool.get().unwrap();
        let project = crate::repo::project::create(&conn, "Project", Some("/tmp/project")).unwrap();
        let project_node = super::ensure_project_node(&conn, &project.id).unwrap();
        let a = super::create_tab(
            &conn,
            None,
            "A",
            0,
            r#"{"preset":"single","slots":["a"],"sizes":{}}"#,
        )
        .unwrap();
        let b = super::create_tab(
            &conn,
            None,
            "B",
            1,
            r#"{"preset":"single","slots":["b"],"sizes":{}}"#,
        )
        .unwrap();
        let c = super::create_tab(
            &conn,
            Some(&project_node.id),
            "C",
            0,
            r#"{"preset":"single","slots":["c"],"sizes":{}}"#,
        )
        .unwrap();

        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        super::move_and_reorder(
            &tx,
            &b.id,
            Some(&project_node.id),
            &[b.id.clone(), c.id.clone()],
        )
        .unwrap();
        tx.commit().unwrap();

        let rows = super::list(&conn).unwrap();
        let grouped: Vec<_> = rows
            .iter()
            .filter(|row| row.parent_id.as_deref() == Some(project_node.id.as_str()))
            .map(|row| row.id.as_str())
            .collect();
        assert_eq!(grouped, [b.id.as_str(), c.id.as_str()]);
        assert_eq!(
            rows.iter()
                .filter(|row| row.parent_id.is_none() && row.node_type == NodeType::Tab)
                .map(|row| row.id.as_str())
                .collect::<Vec<_>>(),
            [a.id.as_str()]
        );

        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        assert!(super::move_and_reorder(
            &tx,
            &a.id,
            Some(&project_node.id),
            std::slice::from_ref(&a.id),
        )
        .is_err());
        drop(tx);
        assert!(super::get(&conn, &a.id)
            .unwrap()
            .unwrap()
            .parent_id
            .is_none());
    }

    #[test]
    fn move_into_and_out_of_project_writes_session_pointer_through() {
        let pool = db::open_in_memory().unwrap();
        let mut conn = pool.get().unwrap();
        let project = crate::repo::project::create(&conn, "A", Some("/tmp/a")).unwrap();
        let project_node = super::ensure_project_node(&conn, &project.id).unwrap();
        insert_session(&conn, "s1", None);
        insert_session(&conn, "s2", None);
        let tab = super::create_tab(
            &conn,
            None,
            "pair",
            0,
            r#"{"preset":"cols-2","slots":["s1","s2"],"sizes":{}}"#,
        )
        .unwrap();

        let tx = conn.transaction().unwrap();
        super::move_and_reorder(
            &tx,
            &tab.id,
            Some(&project_node.id),
            std::slice::from_ref(&tab.id),
        )
        .unwrap();
        tx.commit().unwrap();
        for id in ["s1", "s2"] {
            let project_id: Option<String> = conn
                .query_row("SELECT project_id FROM sessions WHERE id = ?1", [id], |r| {
                    r.get(0)
                })
                .unwrap();
            assert_eq!(project_id.as_deref(), Some(project.id.as_str()));
        }

        let root_ids: Vec<String> = {
            let rows = super::list(&conn).unwrap();
            rows.iter()
                .filter(|row| row.parent_id.is_none() && row.id != tab.id)
                .map(|row| row.id.clone())
                .chain(std::iter::once(tab.id.clone()))
                .collect()
        };
        let tx = conn.transaction().unwrap();
        super::move_and_reorder(&tx, &tab.id, None, &root_ids).unwrap();
        tx.commit().unwrap();
        for id in ["s1", "s2"] {
            let project_id: Option<String> = conn
                .query_row("SELECT project_id FROM sessions WHERE id = ?1", [id], |r| {
                    r.get(0)
                })
                .unwrap();
            assert_eq!(project_id, None);
        }
    }

    #[test]
    fn moving_a_mission_across_a_project_boundary_writes_pointers_through() {
        let pool = db::open_in_memory().unwrap();
        let mut conn = pool.get().unwrap();
        let project = crate::repo::project::create(&conn, "A", Some("/tmp/a")).unwrap();
        let project_node = super::ensure_project_node(&conn, &project.id).unwrap();
        insert_mission(&conn, "m1", None, false);
        conn.execute(
            "INSERT INTO sessions (id, mission_id, status) VALUES ('ms1', 'm1', 'stopped')",
            [],
        )
        .unwrap();
        let node = super::ensure_mission_node(&conn, "m1", None).unwrap();

        let tx = conn.transaction().unwrap();
        super::move_and_reorder(
            &tx,
            &node.id,
            Some(&project_node.id),
            std::slice::from_ref(&node.id),
        )
        .unwrap();
        tx.commit().unwrap();

        let mission_project: Option<String> = conn
            .query_row("SELECT project_id FROM missions WHERE id = 'm1'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(mission_project.as_deref(), Some(project.id.as_str()));
        let session_project: Option<String> = conn
            .query_row(
                "SELECT project_id FROM sessions WHERE id = 'ms1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(session_project.as_deref(), Some(project.id.as_str()));
    }

    #[test]
    fn nesting_stays_within_todays_shapes() {
        let pool = db::open_in_memory().unwrap();
        let mut conn = pool.get().unwrap();
        let outer_project = crate::repo::project::create(&conn, "A", Some("/tmp/a")).unwrap();
        let outer_node = super::ensure_project_node(&conn, &outer_project.id).unwrap();
        let inner_project = crate::repo::project::create(&conn, "B", Some("/tmp/b")).unwrap();
        let inner_node = super::ensure_project_node(&conn, &inner_project.id).unwrap();
        insert_mission(&conn, "m1", None, false);
        let mission_node = super::ensure_mission_node(&conn, "m1", None).unwrap();

        let tx = conn.transaction().unwrap();
        assert!(super::move_and_reorder(
            &tx,
            &inner_node.id,
            Some(&outer_node.id),
            std::slice::from_ref(&inner_node.id),
        )
        .is_err());
        drop(tx);

        // Projects contain leaves.
        let tx = conn.transaction().unwrap();
        super::move_and_reorder(
            &tx,
            &mission_node.id,
            Some(&outer_node.id),
            std::slice::from_ref(&mission_node.id),
        )
        .unwrap();
        tx.commit().unwrap();
        assert_eq!(
            super::get(&conn, &mission_node.id)
                .unwrap()
                .unwrap()
                .parent_id
                .as_deref(),
            Some(outer_node.id.as_str())
        );

        // Root contains both projects and leaves.
        let root_ids = [
            outer_node.id.clone(),
            inner_node.id.clone(),
            mission_node.id.clone(),
        ];
        let tx = conn.transaction().unwrap();
        super::move_and_reorder(&tx, &mission_node.id, None, &root_ids).unwrap();
        tx.commit().unwrap();
        let mission_project: Option<String> = conn
            .query_row("SELECT project_id FROM missions WHERE id = 'm1'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(mission_project, None);
    }

    /// The finalization boundary of archive-all container deletes: a
    /// child that "arrived late" (missed by the pre-delete archive
    /// sweep, e.g. moved in by another window) must fail the guarded
    /// container delete via the self-FK's ON DELETE RESTRICT — never
    /// be silently detached or dropped.
    #[test]
    fn pinned_reorder_requires_the_complete_pinned_set() {
        let pool = db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();
        let a = super::create_tab(
            &conn,
            None,
            "A",
            0,
            r#"{"preset":"single","slots":["a"],"sizes":{}}"#,
        )
        .unwrap();
        let b = super::create_tab(
            &conn,
            None,
            "B",
            1,
            r#"{"preset":"single","slots":["b"],"sizes":{}}"#,
        )
        .unwrap();
        let c = super::create_tab(
            &conn,
            None,
            "C",
            2,
            r#"{"preset":"single","slots":["c"],"sizes":{}}"#,
        )
        .unwrap();

        super::set_pinned(&conn, &a.id, true).unwrap();
        super::set_pinned(&conn, &c.id, true).unwrap();

        assert!(super::reorder_pinned(&conn, std::slice::from_ref(&c.id)).is_err());
        assert!(super::reorder_pinned(&conn, &[c.id.clone(), c.id.clone()]).is_err());
        assert!(super::reorder_pinned(&conn, &[c.id.clone(), b.id.clone()]).is_err());

        super::reorder_pinned(&conn, &[c.id.clone(), a.id.clone()]).unwrap();
        let pinned: Vec<_> = super::list(&conn)
            .unwrap()
            .into_iter()
            .filter_map(|row| row.pinned_position.map(|position| (row.id, position)))
            .collect();
        assert_eq!(pinned, [(c.id, 0), (a.id, 1)]);
    }

    #[test]
    fn unpin_appends_to_the_end_of_the_original_parent() {
        let pool = db::open_in_memory().unwrap();
        let mut conn = pool.get().unwrap();
        let a = super::create_tab(
            &conn,
            None,
            "A",
            0,
            r#"{"preset":"single","slots":["a"],"sizes":{}}"#,
        )
        .unwrap();
        let b = super::create_tab(
            &conn,
            None,
            "B",
            1,
            r#"{"preset":"single","slots":["b"],"sizes":{}}"#,
        )
        .unwrap();
        let c = super::create_tab(
            &conn,
            None,
            "C",
            2,
            r#"{"preset":"single","slots":["c"],"sizes":{}}"#,
        )
        .unwrap();

        super::set_pinned(&conn, &a.id, true).unwrap();
        let tx = conn.transaction().unwrap();
        super::move_and_reorder(&tx, &b.id, None, &[c.id.clone(), b.id.clone()]).unwrap();
        tx.commit().unwrap();
        super::set_pinned(&conn, &a.id, false).unwrap();

        let root_tabs: Vec<_> = super::list(&conn)
            .unwrap()
            .into_iter()
            .filter(|row| row.parent_id.is_none() && row.node_type == NodeType::Tab)
            .map(|row| (row.id, row.position))
            .collect();
        assert_eq!(root_tabs, [(c.id, 0), (b.id, 1), (a.id.clone(), 2)]);

        assert_eq!(super::set_pinned(&conn, &a.id, false).unwrap(), 0);
        assert_eq!(super::get(&conn, &a.id).unwrap().unwrap().position, 2);
    }

    #[test]
    fn pinned_project_tab_returns_after_newly_reordered_siblings() {
        let pool = db::open_in_memory().unwrap();
        let mut conn = pool.get().unwrap();
        let project = crate::repo::project::create(&conn, "Project", Some("/tmp/project")).unwrap();
        let parent = super::ensure_project_node(&conn, &project.id).unwrap();
        let pinned = super::create_tab(
            &conn,
            Some(&parent.id),
            "Pinned",
            0,
            r#"{"preset":"single","slots":["pinned"],"sizes":{}}"#,
        )
        .unwrap();
        let sibling = super::create_tab(
            &conn,
            Some(&parent.id),
            "Sibling",
            1,
            r#"{"preset":"single","slots":["sibling"],"sizes":{}}"#,
        )
        .unwrap();

        super::set_pinned(&conn, &pinned.id, true).unwrap();
        let added = super::create_tab(
            &conn,
            Some(&parent.id),
            "Added",
            super::next_position(&conn, Some(&parent.id)).unwrap(),
            r#"{"preset":"single","slots":["added"],"sizes":{}}"#,
        )
        .unwrap();
        let tx = conn.transaction().unwrap();
        super::move_and_reorder(
            &tx,
            &sibling.id,
            Some(&parent.id),
            &[added.id.clone(), sibling.id.clone()],
        )
        .unwrap();
        tx.commit().unwrap();

        super::set_pinned(&conn, &pinned.id, false).unwrap();
        let children: Vec<_> = super::list(&conn)
            .unwrap()
            .into_iter()
            .filter(|row| row.parent_id.as_deref() == Some(parent.id.as_str()))
            .map(|row| row.id)
            .collect();
        assert_eq!(children, [added.id, sibling.id, pinned.id]);
    }

    #[test]
    fn root_project_reorder_excludes_a_pinned_root_tab() {
        let pool = db::open_in_memory().unwrap();
        let mut conn = pool.get().unwrap();
        let project_a = crate::repo::project::create(&conn, "A", Some("/tmp/a")).unwrap();
        let project_b = crate::repo::project::create(&conn, "B", Some("/tmp/b")).unwrap();
        let node_a = super::ensure_project_node(&conn, &project_a.id).unwrap();
        let node_b = super::ensure_project_node(&conn, &project_b.id).unwrap();
        let tab = super::create_tab(
            &conn,
            None,
            "Pinned",
            2,
            r#"{"preset":"single","slots":["pinned"],"sizes":{}}"#,
        )
        .unwrap();
        super::set_pinned(&conn, &tab.id, true).unwrap();
        let before = super::get(&conn, &tab.id).unwrap().unwrap();

        let tx = conn.transaction().unwrap();
        super::move_and_reorder(
            &tx,
            &node_b.id,
            None,
            &[node_b.id.clone(), node_a.id.clone()],
        )
        .unwrap();
        tx.commit().unwrap();

        let after = super::get(&conn, &tab.id).unwrap().unwrap();
        assert_eq!(after.parent_id, before.parent_id);
        assert_eq!(after.position, before.position);
        assert_eq!(after.pinned_position, before.pinned_position);
        let projects: Vec<_> = super::list(&conn)
            .unwrap()
            .into_iter()
            .filter(|row| row.node_type == NodeType::Project)
            .map(|row| row.id)
            .collect();
        assert_eq!(projects, [node_b.id, node_a.id]);
    }

    #[test]
    fn repinning_keeps_the_existing_pinned_slot() {
        let pool = db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();
        let tab = super::create_tab(
            &conn,
            None,
            "Pinned",
            0,
            r#"{"preset":"single","slots":["pinned"],"sizes":{}}"#,
        )
        .unwrap();
        super::set_pinned(&conn, &tab.id, true).unwrap();

        // Re-pinning keeps the slot.
        super::set_pinned(&conn, &tab.id, true).unwrap();
        assert_eq!(
            super::get(&conn, &tab.id).unwrap().unwrap().pinned_position,
            Some(0)
        );
    }
}
