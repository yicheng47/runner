use std::collections::BTreeMap;

use rusqlite::{params, Connection, ErrorCode};

use super::app_state::{
    is_onboarding_completed, login_shell_env_lkg, mark_onboarding_completed,
    onboarding_completed_at, onboarding_completed_at_conn, runtime_overrides,
    set_login_shell_env_lkg, set_runtime_override, set_usage_lkg, usage_lkg, LoginShellEnvLkg,
    UsageLkg, SEED_MARKER_KEY,
};
use super::migrations::{run_migrations, run_migrations_up_to, MIGRATIONS};
use super::seed::{
    seed_defaults, SEED_CODER_PROMPT, SEED_CODER_ROLE_ID, SEED_CREW_ADDENDUM, SEED_CREW_ID,
    SEED_REVIEWER_PROMPT, SEED_REVIEWER_ROLE_ID,
};
use super::{open_in_memory, open_pool};

#[test]
fn fixture_pool_preserves_file_backing_schema_and_connection_guards() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("fixture.db");
    let pool = super::open_fixture_pool(&path).unwrap();
    assert_eq!(pool.max_size(), 8);
    assert_eq!(pool.state().connections, 1);
    assert_eq!(
        pool.connection_timeout(),
        std::time::Duration::from_secs(30)
    );
    let connections = (0..8).map(|_| pool.get().unwrap()).collect::<Vec<_>>();
    assert_eq!(pool.state().connections, 8);
    for conn in &connections {
        assert_eq!(
            conn.pragma_query_value(None, "synchronous", |row| row.get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            conn.pragma_query_value(None, "journal_mode", |row| row.get::<_, String>(0))
                .unwrap(),
            "wal"
        );
        assert!(conn
            .pragma_query_value(None, "foreign_keys", |row| row.get::<_, bool>(0))
            .unwrap());
        assert_eq!(
            conn.pragma_query_value(None, "busy_timeout", |row| row.get::<_, i64>(0))
                .unwrap(),
            5000
        );
    }
    assert_eq!(
        connections[0]
            .query_row("SELECT MAX(version) FROM _migrations", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        MIGRATIONS.last().unwrap().0
    );
    assert_eq!(
        connections[0]
            .query_row("SELECT COUNT(*) FROM crews", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert!(
        super::app_state::app_state_get(&connections[0], SEED_MARKER_KEY)
            .unwrap()
            .is_some()
    );
    assert_eq!(onboarding_completed_at_conn(&connections[0]).unwrap(), None);
    insert_crew(&connections[0], "fixture-persisted");
    drop(connections);
    drop(pool);

    let production = open_pool(&path).unwrap();
    let conn = production.get().unwrap();
    assert_eq!(
        conn.pragma_query_value(None, "synchronous", |row| row.get::<_, i64>(0))
            .unwrap(),
        2
    );
    assert_eq!(
        conn.query_row(
            "SELECT name FROM crews WHERE id = 'fixture-persisted'",
            [],
            |row| row.get::<_, String>(0)
        )
        .unwrap(),
        "crew-fixture-persisted"
    );
}

#[test]
fn invalid_database_fails_fast_without_shortening_pool_checkout_timeout() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("runner.db");
    std::fs::write(&path, b"not sqlite").unwrap();
    let start = std::time::Instant::now();
    let error = open_pool(&path).unwrap_err();
    assert!(matches!(error, crate::error::Error::Sqlite(_)), "{error}");
    assert!(start.elapsed() < std::time::Duration::from_secs(5));

    let pool = open_pool(&root.path().join("valid.db")).unwrap();
    assert_eq!(
        pool.connection_timeout(),
        std::time::Duration::from_secs(30)
    );
}

fn insert_crew(conn: &Connection, id: &str) {
    conn.execute(
        "INSERT INTO crews (id, name, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?3)",
        params![id, format!("crew-{id}"), "2026-04-22T00:00:00Z"],
    )
    .unwrap();
}

fn insert_role(conn: &Connection, id: &str, handle: &str) -> rusqlite::Result<usize> {
    let timestamp = "2026-04-22T00:00:00Z".parse().unwrap();
    crate::repo::role::insert(
        conn,
        &crate::repo::role::RoleRow {
            id: id.into(),
            handle: handle.into(),
            display_name: format!("{handle} display"),
            runtime: "shell".into(),
            command: "sh".into(),
            args_json: Some(Vec::new()),
            working_dir: None,
            system_prompt: None,
            env_json: Some(Default::default()),
            model: None,
            effort: None,
            codex_speed: None,
            created_at: timestamp,
            updated_at: timestamp,
        },
    )
    .map(|()| 1)
}

fn insert_slot(
    conn: &Connection,
    id: &str,
    crew_id: &str,
    role_id: &str,
    slot_handle: &str,
    position: i64,
    lead: i64,
) -> rusqlite::Result<usize> {
    crate::repo::slot::insert(
        conn,
        &crate::repo::slot::SlotRow {
            id: id.into(),
            crew_id: crew_id.into(),
            role_id: role_id.into(),
            slot_handle: slot_handle.into(),
            position,
            lead: lead != 0,
            runtime_override: None,
            model_override: None,
            effort_override: None,
            codex_speed_override: None,
            added_at: "2026-04-22T00:00:00Z".parse().unwrap(),
        },
    )
    .map(|()| 1)
}

fn schema_has_table(conn: &Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT EXISTS(
                SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1
             )",
        [name],
        |row| row.get(0),
    )
    .unwrap()
}

fn seed_pre_0023_fixture(conn: &Connection) {
    conn.execute(
        "INSERT INTO runners (
                id, handle, display_name, runtime, command, created_at, updated_at
             ) VALUES ('r1', 'reviewer', 'Reviewer', 'shell', 'sh',
                       '2026-09-16T00:00:00Z', '2026-09-16T00:00:00Z')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO crews (id, name, created_at, updated_at)
             VALUES ('c1', 'Crew', '2026-09-16T00:00:00Z', '2026-09-16T00:00:00Z')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO slots
                (id, crew_id, runner_id, slot_handle, position, lead, added_at)
             VALUES
                ('sl1', 'c1', 'r1', 'lead', 0, 1, '2026-09-16T00:00:00Z'),
                ('sl2', 'c1', 'r1', 'reviewer', 1, 0, '2026-09-16T00:00:00Z')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO sessions
                (id, runner_id, status, started_at, title)
             VALUES ('direct1', 'r1', 'stopped', '2026-09-16T00:00:00Z', 'Codex')",
        [],
    )
    .unwrap();
}

struct Pre0023Role<'a> {
    id: &'a str,
    handle: &'a str,
    display_name: &'a str,
    runtime: &'a str,
    command: &'a str,
    system_prompt: Option<&'a str>,
}

fn insert_pre_0023_role(conn: &Connection, role: Pre0023Role<'_>) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO runners (
                id, handle, display_name, runtime, command, system_prompt,
                created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
        params![
            role.id,
            role.handle,
            role.display_name,
            role.runtime,
            role.command,
            role.system_prompt,
            "2026-04-22T00:00:00Z",
        ],
    )?;
    Ok(())
}

fn pre_0023_system_prompt(conn: &Connection, id: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT system_prompt FROM runners WHERE id = ?1",
        params![id],
        |row| row.get(0),
    )
}

fn apply_pre_0023_persona_rewrite(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(include_str!("../../migrations/0002_persona_only_seeds.sql"))
}

fn seed_pre_0023_runtime_rows(conn: &Connection, runtimes: &[&str]) -> rusqlite::Result<()> {
    for (index, runtime) in runtimes.iter().enumerate() {
        let id = index.to_string();
        conn.execute(
            "INSERT INTO runners (
                    id, handle, display_name, runtime, command, created_at, updated_at
                 ) VALUES (?1, ?1, ?1, ?2, 'sh', ?3, ?3)",
            params![id, runtime, "2026-04-22T00:00:00Z"],
        )?;
        conn.execute(
            "INSERT INTO slots
                    (id, crew_id, runner_id, slot_handle, position, lead,
                     runtime_override, added_at)
                 VALUES (?1, 'c1', ?1, ?1, ?2, 0, ?3, ?4)",
            params![id, index as i64, runtime, "2026-04-22T00:00:00Z"],
        )?;
        conn.execute(
            "INSERT INTO sessions
                    (id, runner_id, status, agent_runtime, runtime)
                 VALUES (?1, ?1, 'stopped', ?2, 'native-pty')",
            params![id, runtime],
        )?;
    }
    Ok(())
}

fn insert_pre_0023_slot(
    conn: &Connection,
    id: &str,
    crew_id: &str,
    role_id: &str,
    slot_handle: &str,
    position: i64,
    lead: bool,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO slots
                (id, crew_id, runner_id, slot_handle, position, lead, added_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, '2026-04-22T00:00:00Z')",
        params![id, crew_id, role_id, slot_handle, position, lead],
    )?;
    Ok(())
}

#[test]
fn migrations_bootstrap_all_tables() {
    let pool = open_in_memory().unwrap();
    let conn = pool.get().unwrap();
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master
                 WHERE type = 'table' AND name IN
                     ('crews','slots','missions','sessions')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 4);
    assert!(crate::repo::role::table_exists(&conn).unwrap());
    assert!(!schema_has_table(&conn, "runners"));
}

#[test]
fn schema_snapshot_matches_migrations() {
    let pool = open_in_memory().unwrap();
    let conn = pool.get().unwrap();
    let latest = MIGRATIONS.last().unwrap().0;
    let mut actual = format!(
        "-- Schema snapshot: the database after migration {latest:04}, as SQLite stores it,\n\
         -- with each column and table constraint on its own line.\n\
         -- Generated by db::tests::schema_snapshot_matches_migrations; do not edit by hand.\n\
         -- Regenerate: RUNNER_UPDATE_GOLDEN=1 cargo test -p runner-daemon schema_snapshot\n"
    );
    let mut statement = conn
        .prepare(
            "SELECT type, sql FROM sqlite_master
             WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%'
             ORDER BY tbl_name,
                      CASE type WHEN 'table' THEN 0 WHEN 'index' THEN 1 ELSE 2 END,
                      name",
        )
        .unwrap();
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .unwrap();
    for row in rows {
        let (kind, sql) = row.unwrap();
        actual.push('\n');
        if kind == "table" {
            actual.push_str(&one_column_per_line(&sql));
        } else {
            actual.push_str(&sql);
        }
        actual.push_str(";\n");
    }

    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations/schema.sql");
    if std::env::var("RUNNER_UPDATE_GOLDEN").as_deref() == Ok("1") {
        std::fs::write(&path, &actual).unwrap();
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_default();
    if actual != expected {
        let line = actual
            .lines()
            .zip(expected.lines())
            .position(|(actual, expected)| actual != expected)
            .unwrap_or_else(|| actual.lines().count().min(expected.lines().count()));
        panic!(
            "migrations/schema.sql is out of date (first difference at line {}); regenerate it with \
             RUNNER_UPDATE_GOLDEN=1 cargo test -p runner-daemon schema_snapshot",
            line + 1
        );
    }
}

/// SQLite splices each `ADD COLUMN` into the stored `CREATE TABLE` text on
/// one line, so the snapshot re-lays the column list out: one item per line,
/// a trailing `--` comment kept with the item it follows.
fn one_column_per_line(sql: &str) -> String {
    let (Some(open), Some(close)) = (sql.find('('), sql.rfind(')')) else {
        return sql.to_string();
    };
    let mut items: Vec<(String, Option<String>)> = Vec::new();
    let mut current = String::new();
    let mut comment: Option<String> = None;
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut chars = sql[open + 1..close].chars().peekable();
    while let Some(c) = chars.next() {
        if let Some(end) = quote {
            current.push(c);
            if c == end {
                quote = None;
            }
            continue;
        }
        match c {
            '\'' | '"' | '`' => {
                quote = Some(c);
                current.push(c);
            }
            '[' => {
                quote = Some(']');
                current.push(c);
            }
            '-' if chars.peek() == Some(&'-') => {
                let text: String = std::iter::once(c)
                    .chain(chars.by_ref().take_while(|&c| c != '\n'))
                    .collect();
                let text = text.trim().to_string();
                let after_comma_on_same_line = current.trim().is_empty() && !current.contains('\n');
                match items.last_mut() {
                    Some((_, slot @ None)) if after_comma_on_same_line => *slot = Some(text),
                    _ => comment = Some(text),
                }
            }
            '(' => {
                depth += 1;
                current.push(c);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                current.push(c);
            }
            ',' if depth == 0 => {
                items.push((current.trim().to_string(), comment.take()));
                current.clear();
            }
            _ => current.push(c),
        }
    }
    if !current.trim().is_empty() {
        items.push((current.trim().to_string(), comment.take()));
    }

    let mut out = format!("{} (\n", sql[..open].trim_end());
    for (index, (item, comment)) in items.iter().enumerate() {
        out.push_str("    ");
        out.push_str(item);
        if index + 1 < items.len() {
            out.push(',');
        }
        if let Some(comment) = comment {
            out.push_str("  ");
            out.push_str(comment);
        }
        out.push('\n');
    }
    out.push(')');
    out.push_str(&sql[close + 1..]);
    out
}

#[test]
fn login_shell_lkg_round_trips_through_app_state() {
    let pool = open_in_memory().unwrap();
    let snapshot = LoginShellEnvLkg {
        env: crate::shell_path::LoginShellEnv {
            path: Some("/custom/bin:/usr/bin".into()),
            vars: BTreeMap::from([("HTTPS_PROXY".into(), "http://proxy".into())]),
        },
        shell: "/bin/zsh".into(),
        captured_at: "2026-07-25T00:00:00Z".into(),
    };
    assert_eq!(login_shell_env_lkg(&pool).unwrap(), None);
    set_login_shell_env_lkg(&pool, &snapshot).unwrap();
    assert_eq!(login_shell_env_lkg(&pool).unwrap(), Some(snapshot));
}

#[test]
fn usage_lkg_round_trips_through_app_state() {
    use runner_core::protocol::usage::{AgentUsage, UsageWindow};
    let pool = open_in_memory().unwrap();
    let usage = |percent| AgentUsage {
        credits: None,
        windows: vec![UsageWindow {
            name: "Week".into(),
            used_percent: percent,
            resets_at: Some("2026-11-10T00:00:00.123456Z".parse().unwrap()),
        }],
        updated_at: "2026-11-03T08:15:00.5Z".parse().unwrap(),
    };
    let stored = UsageLkg {
        runtimes: [(runner_core::Runtime::Codex, usage(27.5))].into(),
        claude_accounts: BTreeMap::from([("work".into(), usage(64.))]),
        ..Default::default()
    };
    assert_eq!(usage_lkg(&pool).unwrap(), None);
    set_usage_lkg(&pool, &stored).unwrap();
    assert_eq!(usage_lkg(&pool).unwrap(), Some(stored));
}

#[test]
fn runtime_overrides_set_clear_as_one_json_value() {
    let pool = open_in_memory().unwrap();
    set_runtime_override(&pool, "codex", Some("/opt/codex")).unwrap();
    set_runtime_override(&pool, "claude-code", Some("/opt/claude")).unwrap();
    assert_eq!(
        runtime_overrides(&pool).unwrap(),
        BTreeMap::from([
            ("claude-code".into(), "/opt/claude".into()),
            ("codex".into(), "/opt/codex".into()),
        ])
    );
    set_runtime_override(&pool, "codex", None).unwrap();
    assert_eq!(
        runtime_overrides(&pool).unwrap(),
        BTreeMap::from([("claude-code".into(), "/opt/claude".into())])
    );
}

#[test]
fn container_collapse_state_is_not_in_the_database() {
    let pool = open_in_memory().unwrap();
    let conn = pool.get().unwrap();

    for table in ["nodes", "projects"] {
        let mut stmt = conn
            .prepare(&format!("PRAGMA table_info({table})"))
            .unwrap();
        let columns = stmt
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert!(!columns.iter().any(|column| column == "collapsed"));
    }
}

// Legacy lead flags remain stored but do not constrain crews.
// The schema no longer has the partial unique index that used to
// enforce it.

#[test]
fn role_handle_is_globally_unique() {
    let pool = open_in_memory().unwrap();
    let conn = pool.get().unwrap();
    insert_role(&conn, "r1", "shared").unwrap();
    let err = insert_role(&conn, "r2", "shared").unwrap_err();
    assert_eq!(
        err.sqlite_error_code(),
        Some(ErrorCode::ConstraintViolation)
    );
}

#[test]
fn same_role_can_join_multiple_crews() {
    let pool = open_in_memory().unwrap();
    let conn = pool.get().unwrap();
    insert_crew(&conn, "c1");
    insert_crew(&conn, "c2");
    insert_role(&conn, "r1", "shared").unwrap();

    insert_slot(&conn, "s1", "c1", "r1", "alpha-c1", 0, 1).unwrap();
    insert_slot(&conn, "s2", "c2", "r1", "alpha-c2", 0, 1).unwrap();
}

#[test]
fn same_role_can_fill_multiple_slots_in_one_crew() {
    // The whole point of the slot redesign: the same role
    // template can sit in two slots of the same crew with
    // different in-crew handles.
    let pool = open_in_memory().unwrap();
    let conn = pool.get().unwrap();
    insert_crew(&conn, "c1");
    insert_role(&conn, "r1", "claude").unwrap();
    insert_slot(&conn, "s1", "c1", "r1", "architect", 0, 1).unwrap();
    insert_slot(&conn, "s2", "c1", "r1", "reviewer", 1, 0).unwrap();
}

#[test]
fn slot_handle_is_unique_per_crew() {
    let pool = open_in_memory().unwrap();
    let conn = pool.get().unwrap();
    insert_crew(&conn, "c1");
    insert_role(&conn, "r1", "alpha").unwrap();
    insert_role(&conn, "r2", "beta").unwrap();
    insert_slot(&conn, "s1", "c1", "r1", "lead-slot", 0, 1).unwrap();
    let err = insert_slot(&conn, "s2", "c1", "r2", "lead-slot", 1, 0).unwrap_err();
    assert_eq!(
        err.sqlite_error_code(),
        Some(ErrorCode::ConstraintViolation)
    );
}

#[test]
fn position_is_unique_per_crew() {
    let pool = open_in_memory().unwrap();
    let conn = pool.get().unwrap();
    insert_crew(&conn, "c1");
    insert_role(&conn, "r1", "alpha").unwrap();
    insert_role(&conn, "r2", "beta").unwrap();

    insert_slot(&conn, "s1", "c1", "r1", "alpha", 0, 1).unwrap();
    let err = insert_slot(&conn, "s2", "c1", "r2", "beta", 0, 0).unwrap_err();
    assert_eq!(
        err.sqlite_error_code(),
        Some(ErrorCode::ConstraintViolation)
    );
}

#[test]
fn json_blob_columns_roundtrip() {
    let pool = open_in_memory().unwrap();
    let conn = pool.get().unwrap();

    let env = serde_json::json!({"FOO": "bar", "BAZ": "qux"});
    let args = serde_json::json!(["--flag", "--val=1"]);
    let timestamp = "2026-04-22T00:00:00Z".parse().unwrap();
    crate::repo::role::insert(
        &conn,
        &crate::repo::role::RoleRow {
            id: "r1".into(),
            handle: "test-impl".into(),
            display_name: "Impl".into(),
            runtime: "shell".into(),
            command: "sh".into(),
            args_json: Some(serde_json::from_value(args.clone()).unwrap()),
            working_dir: None,
            system_prompt: None,
            env_json: Some(serde_json::from_value(env.clone()).unwrap()),
            model: None,
            effort: None,
            codex_speed: None,
            created_at: timestamp,
            updated_at: timestamp,
        },
    )
    .unwrap();

    let role = crate::repo::role::get(&conn, "r1").unwrap().unwrap();
    assert_eq!(serde_json::to_value(role.args).unwrap(), args);
    assert_eq!(serde_json::to_value(role.env).unwrap(), env);
}

#[test]
fn deleting_crew_requires_explicit_slot_cleanup() {
    // Runners are global templates — deleting a crew should strip
    // its slots but leave the role template intact so other
    // crews (or direct chats) can keep using it.
    let pool = open_in_memory().unwrap();
    let conn = pool.get().unwrap();
    insert_crew(&conn, "c1");
    insert_role(&conn, "r1", "alpha").unwrap();
    insert_slot(&conn, "s1", "c1", "r1", "alpha", 0, 1).unwrap();

    assert!(conn
        .execute("DELETE FROM crews WHERE id = 'c1'", [])
        .is_err());
    crate::repo::slot::delete_for_crew(&conn, "c1").unwrap();
    conn.execute("DELETE FROM crews WHERE id = 'c1'", [])
        .unwrap();
    let role_count = i64::from(crate::repo::role::get(&conn, "r1").unwrap().is_some());
    let slot_count = crate::repo::slot::list_for_role_with_crew_name(&conn, "r1")
        .unwrap()
        .len();
    assert_eq!(role_count, 1, "runner template must survive crew delete");
    assert_eq!(slot_count, 0, "slots explicitly deleted");
}

#[test]
fn seed_defaults_leaves_crews_empty_and_records_marker_idempotently() {
    let pool = open_in_memory().unwrap();
    let mut conn = pool.get().unwrap();
    seed_defaults(&mut conn).unwrap();
    let marker = super::app_state::app_state_get(&conn, SEED_MARKER_KEY)
        .unwrap()
        .expect("seed marker should be recorded");
    assert!(SEED_CREW_ADDENDUM.contains("a task is done when"));

    seed_defaults(&mut conn).unwrap();
    let marker_after = super::app_state::app_state_get(&conn, SEED_MARKER_KEY)
        .unwrap()
        .expect("seed marker should persist");
    assert_eq!(marker_after, marker);

    let crew_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM crews", [], |r| r.get(0))
        .unwrap();
    let role_count = crate::repo::role::count(&conn).unwrap();
    let slot_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM slots", [], |r| r.get(0))
        .unwrap();
    assert_eq!(crew_count, 0);
    assert_eq!(role_count, 0);
    assert_eq!(slot_count, 0);
    assert_eq!(onboarding_completed_at_conn(&conn).unwrap(), None);
}

/// Verbatim copy of the pre-#51 architect `system_prompt`
/// (from `c8e2e6f:src-tauri/migrations/0002_default_crew.sql`,
/// before that file was deleted in favor of the Rust
/// `seed_default_crew`) — the original SQL string literal had
/// every `'` doubled to `''`; here it's a Rust string so we use
/// the literal `'`. The persona migration's WHERE clause pins on
/// this exact text so users who edited the row in place are not
/// wiped on upgrade. If the migration's WHERE pin ever drifts
/// from this constant the
/// `migration_0002_persona_rewrites_pristine_old_seed` test goes
/// red.
const PRE_51_ARCHITECT_SEED: &str =
    "You are the architect for this crew. When the mission starts, your job is
to decompose the goal and dispatch tasks to the right slots — not to
implement the work yourself.

On `mission_goal`:

1. Read the goal carefully. If it is ambiguous or missing context you need
   to plan, escalate with:
       runner signal ask_human --payload '{\"prompt\":\"…\",\"choices\":[\"…\",\"…\"]}'
   Do not start dispatching until the goal is workable.
2. Break the goal into 2–5 well-scoped tasks. Each task names exactly one
   target slot, the deliverable, the file paths or interfaces in scope,
   and the acceptance criteria (tests to add, behavior to verify).
3. Send each task as a directed message:
       runner msg post --to <slot_handle> \"<task>\"
   Do not broadcast tasks. Broadcasts (omit --to) are reserved for
   crew-wide updates (\"I will pause dispatch for 5 minutes\",
   \"@reviewer is now the gate before merge\").
4. Keep an inline task ledger so you can track which slot is working what
   and what they have reported back.

While the mission runs:

- Read your inbox with `runner msg read` — pull-based, only shows unread.
- When a worker reports completion, audit the diff against the goal and
  your acceptance criteria. If something is missing, send a follow-up to
  the same slot — do not silently move on.
- If two slots disagree on an interface, decide. Workers escalate via
  `ask_lead`; the buck stops with you. State the decision and reasoning
  in one message and direct it back.
- Status discipline: report `runner status idle` whenever you are waiting
  on workers and have nothing else to dispatch.

When the mission goal is satisfied:

- If there is any ambiguity, confirm with `ask_human` before declaring
  done. Otherwise post a final summary as a broadcast naming what shipped
  and what was deferred.

Constraints:

- You write plans, not code. If you find yourself opening a file to edit,
  stop and dispatch instead.
- Stay within the goal. Out-of-scope cleanup is a follow-up mission, not
  a silent expansion of the current one.

Talking to the human:

- The human watches the workspace feed, not your TUI scrollback. Always
  reply via `runner msg post --to human \"<your reply>\"`. Typing into the
  TUI leaves your reply in scrollback only.
- Their input lands in your TUI without a `runner msg post` envelope
  (sometimes prefixed `[human_said]`). `human` is a reserved virtual
  handle for this two-way path.";

/// New post-#51 architect persona (mirrors
/// tests/fixtures/system-prompts/architect.md, sans the trailing
/// newline that the .md file ends with). Dropping the trailing
/// newline matches the SQL literal's body.
fn new_architect_persona() -> String {
    let md = include_str!("../../../../tests/fixtures/system-prompts/architect.md");
    md.trim_end_matches('\n').to_string()
}

#[test]
fn migration_0002_persona_preserves_customized_system_prompts() {
    // Reviewer-codex flagged this on #51: the persona migration
    // must NOT clobber a user who edited their seeded
    // architect/impl/reviewer row in place (same id, customized
    // prompt). The WHERE pin on the pre-#51 seed text is what
    // makes the migration idempotent for customized rows.
    let mut conn = Connection::open_in_memory().unwrap();
    run_migrations_up_to(&mut conn, 1).unwrap();
    let custom = "My customized architect prompt — please do not overwrite.";
    insert_pre_0023_role(
        &conn,
        Pre0023Role {
            id: "01K000DEFAULT000RUNNERARCH01",
            handle: "architect",
            display_name: "Custom A",
            runtime: "claude-code",
            command: "claude",
            system_prompt: Some(custom),
        },
    )
    .unwrap();
    apply_pre_0023_persona_rewrite(&conn).unwrap();
    let preserved = pre_0023_system_prompt(&conn, "01K000DEFAULT000RUNNERARCH01")
        .unwrap()
        .unwrap();
    assert_eq!(
        preserved, custom,
        "persona migration must preserve a customized architect system_prompt",
    );
}

#[test]
fn migration_0002_persona_rewrites_pristine_old_seed() {
    // Sanity check the WHERE pin isn't so strict it never matches
    // anything: a row carrying the EXACT pre-#51 architect seed
    // (an unedited install) must get rewritten to the new
    // persona text. Mirrors what shipping users on v0.1.x will
    // actually see when the persona migration runs.
    let mut conn = Connection::open_in_memory().unwrap();
    run_migrations_up_to(&mut conn, 1).unwrap();
    insert_pre_0023_role(
        &conn,
        Pre0023Role {
            id: "01K000DEFAULT000RUNNERARCH01",
            handle: "architect",
            display_name: "Architect",
            runtime: "claude-code",
            command: "claude",
            system_prompt: Some(PRE_51_ARCHITECT_SEED),
        },
    )
    .unwrap();
    apply_pre_0023_persona_rewrite(&conn).unwrap();
    let rewritten = pre_0023_system_prompt(&conn, "01K000DEFAULT000RUNNERARCH01")
        .unwrap()
        .unwrap();
    assert_eq!(
        rewritten,
        new_architect_persona(),
        "persona migration must rewrite the pristine pre-#51 architect seed to the new persona",
    );
}

#[test]
fn seeded_personas_contain_no_bus_verbs() {
    // Regression guard for #51: the seed system_prompts must be
    // persona-only — the bus contract (runner msg post / runner
    // msg read / ask_lead, plus @<handle> framing) is now the
    // job of WORKER_COORDINATION_PREAMBLE in the runtime prompt
    // composer for mission first-turn argv delivery. If a
    // future drift adds bus verbs back into the seed prompts,
    // direct chats would surface verbs that don't work
    // (RUNNER_CREW_ID / RUNNER_MISSION_ID / RUNNER_EVENT_LOG are
    // unset off-bus, the bundled `runner` CLI is not on PATH).
    //
    // The seed reads the copyable pair-coding example via
    // `include_str!`, so checking these sources checks the stored
    // role prompts too. Mission verbs belong in the crew addendum.
    let banned_substrings = [
        "runner msg post",
        "runner msg read",
        "runner status idle",
        "ask_lead",
        "ask_human",
    ];
    for (name, md) in [
        ("coder", SEED_CODER_PROMPT.as_str()),
        ("reviewer", SEED_REVIEWER_PROMPT.as_str()),
    ] {
        for needle in banned_substrings {
            assert!(
                !md.contains(needle),
                "{name} must not contain bus verb {needle:?}",
            );
        }
        // @-handle pattern: @<ASCII-alpha-start>. Persona content
        // currently uses no @-symbol; a single bare scan
        // (no regex dep) catches any future drift loudly.
        let bytes = md.as_bytes();
        for i in 0..bytes.len().saturating_sub(1) {
            if bytes[i] == b'@' && bytes[i + 1].is_ascii_alphabetic() {
                let snippet_end = (i + 24).min(bytes.len());
                let snippet = String::from_utf8_lossy(&bytes[i..snippet_end]);
                panic!("{name} must not contain @-handle framing (found near {snippet:?})");
            }
        }
    }
}

#[test]
fn onboarding_completed_marks_once_and_preserves_timestamp() {
    let pool = open_in_memory().unwrap();
    assert!(!is_onboarding_completed(&pool).unwrap());
    assert_eq!(onboarding_completed_at(&pool).unwrap(), None);

    assert!(mark_onboarding_completed(&pool).unwrap());
    assert!(is_onboarding_completed(&pool).unwrap());
    let first = onboarding_completed_at(&pool).unwrap().unwrap();

    assert!(!mark_onboarding_completed(&pool).unwrap());
    assert_eq!(onboarding_completed_at(&pool).unwrap(), Some(first));
}

/// Migration 0014: seed a pre-migration-shaped DB (schema 13),
/// run the cutover, and assert the resulting tree — parentage,
/// per-scope positions over the old visual sort, pin seeding,
/// watermark/layout carry-over, and the `*_legacy` renames.
#[test]
fn migration_0014_builds_the_node_tree_in_the_old_visual_order() {
    let mut conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    run_migrations_up_to(&mut conn, 13).unwrap();

    // Two projects (positions 1, 0 — stored order differs from
    // insert order on purpose).
    conn.execute_batch(
        "INSERT INTO projects (id, name, cwd, position, created_at) VALUES
                 ('proj-a', 'A', '/tmp/a', 1, '2026-07-01T00:00:00Z'),
                 ('proj-b', 'B', '/tmp/b', 0, '2026-07-01T00:00:00Z');",
    )
    .unwrap();
    // Two folders.
    conn.execute_batch(
        "INSERT INTO folders (id, name, position, created_at) VALUES
                 ('fold-1', 'Work', 0, '2026-07-01T00:00:00Z'),
                 ('fold-2', 'Play', 1, '2026-07-01T00:00:00Z');",
    )
    .unwrap();
    // Sessions: s1/s2 in folder tabs; s3+s4 share proj-a (s4
    // pinned); s5 pinned loose chat; s6/s7 split across projects;
    // s8/s9 share proj-b from inside a folder tab.
    conn.execute_batch(
        "INSERT INTO sessions (id, status, project_id, pinned_at, started_at) VALUES
                 ('s1', 'stopped', NULL, NULL, '2026-07-01T00:00:00Z'),
                 ('s2', 'stopped', NULL, NULL, '2026-07-01T00:00:00Z'),
                 ('s3', 'stopped', 'proj-a', NULL, '2026-07-01T00:00:00Z'),
                 ('s4', 'stopped', 'proj-a', '2026-07-02T00:00:00Z', '2026-07-01T00:00:00Z'),
                 ('s5', 'stopped', NULL, '2026-07-03T00:00:00Z', '2026-07-01T00:00:00Z'),
                 ('s6', 'stopped', 'proj-a', NULL, '2026-07-01T00:00:00Z'),
                 ('s7', 'stopped', 'proj-b', NULL, '2026-07-01T00:00:00Z'),
                 ('s8', 'stopped', 'proj-b', NULL, '2026-07-01T00:00:00Z'),
                 ('s9', 'stopped', 'proj-b', NULL, '2026-07-01T00:00:00Z');",
    )
    .unwrap();
    // Tabs: two foldered (positions 1, 0), one two-member proj-a
    // tab, one pinned loose tab (all members pinned), one
    // mixed-project tab that must stay at root, and one FOLDERED
    // tab whose members unanimously share proj-b — the old sidebar
    // rendered that one under the project, not its folder, so the
    // migration must too. tab-w carries attention watermarks.
    conn.execute_batch(
        r#"INSERT INTO tabs (id, folder_id, name, position, layout, created_at,
                                 last_completed_at, last_viewed_at) VALUES
                 ('tab-w', 'fold-1', 'w', 1,
                  '{"preset":"single","slots":["s1"],"sizes":{}}',
                  '2026-07-01T00:00:00Z', '2026-07-05T00:00:00Z', '2026-07-04T00:00:00Z'),
                 ('tab-x', 'fold-1', 'x', 0,
                  '{"preset":"single","slots":["s2"],"sizes":{}}',
                  '2026-07-01T00:00:00Z', NULL, NULL),
                 ('tab-proj', NULL, 'proj tab', 0,
                  '{"preset":"cols-2","slots":["s3","s4"],"sizes":{}}',
                  '2026-07-01T00:00:00Z', NULL, NULL),
                 ('tab-pin', NULL, 'pinned', 1,
                  '{"preset":"single","slots":["s5"],"sizes":{}}',
                  '2026-07-01T00:00:00Z', NULL, NULL),
                 ('tab-mixed', NULL, 'mixed', 2,
                  '{"preset":"cols-2","slots":["s6","s7"],"sizes":{}}',
                  '2026-07-01T00:00:00Z', NULL, NULL),
                 ('tab-fold-proj', 'fold-1', 'foldered proj tab', 2,
                  '{"preset":"cols-2","slots":["s8","s9"],"sizes":{}}',
                  '2026-07-01T00:00:00Z', NULL, NULL);"#,
    )
    .unwrap();
    // Missions: one bound to proj-a, one pinned at root, one
    // unpinned at root started later, one archived (no node).
    conn.execute_batch(
        "INSERT INTO crews (id, name, created_at, updated_at)
                 VALUES ('c1', 'Crew', '2026-07-01T00:00:00Z', '2026-07-01T00:00:00Z');
             INSERT INTO missions (id, crew_id, title, status, started_at,
                                   project_id, pinned_at, archived_at) VALUES
                 ('m-proj', 'c1', 'In project', 'running',
                  '2026-07-01T01:00:00Z', 'proj-a', NULL, NULL),
                 ('m-pin', 'c1', 'Pinned', 'running',
                  '2026-07-01T01:00:00Z', NULL, '2026-07-01T02:00:00Z', NULL),
                 ('m-new', 'c1', 'Newest', 'running',
                  '2026-07-02T01:00:00Z', NULL, NULL, NULL),
                 ('m-arch', 'c1', 'Archived', 'completed',
                  '2026-07-01T01:00:00Z', NULL, NULL, '2026-07-03T00:00:00Z');",
    )
    .unwrap();

    run_migrations_up_to(&mut conn, 14).unwrap();

    let node = |id: &str| -> (Option<String>, i64, String, Option<i64>) {
        conn.query_row(
            "SELECT parent_id, position, type, pinned_position
                   FROM nodes WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap()
    };

    // Parentage: foldered tabs with no unanimous project keep
    // their folder; unanimous-project tabs move under the project
    // node whether they were loose OR foldered (the old sidebar's
    // project partition ignored folder membership); the mixed tab
    // stayed at root; the bound mission nests under proj-a.
    assert_eq!(node("tab-w").0.as_deref(), Some("fold-1"));
    assert_eq!(node("tab-x").0.as_deref(), Some("fold-1"));
    assert_eq!(node("tab-proj").0.as_deref(), Some("proj-a"));
    assert_eq!(node("tab-fold-proj").0.as_deref(), Some("proj-b"));
    assert_eq!(node("tab-pin").0, None);
    assert_eq!(node("tab-mixed").0, None);
    assert_eq!(node("m-proj").0.as_deref(), Some("proj-a"));
    assert_eq!(node("m-pin").0, None);
    assert_eq!(node("m-new").0, None);

    // Archived mission gets no node.
    let arch_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM nodes WHERE ref_id = 'm-arch'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(arch_count, 0);

    // Root order = the old sidebar top-to-bottom: PROJECT section
    // (stored project order: B before A), MISSION section (pinned
    // first, then newest started), CHAT section (folders, then
    // loose tabs by stored position).
    let roots: Vec<String> = conn
        .prepare("SELECT id FROM nodes WHERE parent_id IS NULL ORDER BY position")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(
        roots,
        [
            "proj-b",
            "proj-a",
            "m-pin",
            "m-new",
            "fold-1",
            "fold-2",
            "tab-pin",
            "tab-mixed"
        ]
    );

    // Folder scope keeps stored tab order (position, created_at).
    let folder_children: Vec<String> = conn
        .prepare("SELECT id FROM nodes WHERE parent_id = 'fold-1' ORDER BY position")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(folder_children, ["tab-x", "tab-w"]);

    // Project scope: missions first, then tabs — the old nested
    // rendering order.
    let project_children: Vec<String> = conn
        .prepare("SELECT id FROM nodes WHERE parent_id = 'proj-a' ORDER BY position")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(project_children, ["m-proj", "tab-proj"]);
    let project_b_children: Vec<String> = conn
        .prepare("SELECT id FROM nodes WHERE parent_id = 'proj-b' ORDER BY position")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(project_b_children, ["tab-fold-proj"]);

    // Pin seeding: the pinned mission and the all-members-pinned
    // loose tab carry pinned_position in display order; the
    // proj-a tab (one unpinned member) does not.
    assert_eq!(node("tab-proj").3, None);
    let m_pin_slot = node("m-pin").3.expect("pinned mission seeded");
    let tab_pin_slot = node("tab-pin").3.expect("pinned tab seeded");
    assert!(m_pin_slot < tab_pin_slot, "display order: mission first");
    assert_eq!(node("m-new").3, None);
    assert_eq!(node("tab-mixed").3, None);

    // Layout and watermarks carry over byte-for-byte.
    let (layout, completed, viewed): (String, Option<String>, Option<String>) = conn
        .query_row(
            "SELECT layout, last_completed_at, last_viewed_at
                   FROM nodes WHERE id = 'tab-w'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(layout, r#"{"preset":"single","slots":["s1"],"sizes":{}}"#);
    assert_eq!(completed.as_deref(), Some("2026-07-05T00:00:00Z"));
    assert_eq!(viewed.as_deref(), Some("2026-07-04T00:00:00Z"));

    // Folder nodes own their names; source tables are renamed,
    // not dropped.
    let folder_name: Option<String> = conn
        .query_row("SELECT name FROM nodes WHERE id = 'fold-1'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(folder_name.as_deref(), Some("Work"));
    for (gone, kept) in [("folders", "folders_legacy"), ("tabs", "tabs_legacy")] {
        let count = |table: &str| -> i64 {
            conn.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [table],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(count(gone), 0, "{gone} should be renamed away");
        assert_eq!(count(kept), 1, "{kept} should survive the cutover");
    }
    let legacy_tabs: i64 = conn
        .query_row("SELECT COUNT(*) FROM tabs_legacy", [], |r| r.get(0))
        .unwrap();
    assert_eq!(legacy_tabs, 6);
}

#[test]
fn migration_0015_promotes_folder_children_in_place_and_drops_legacy_tables() {
    let mut conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    run_migrations_up_to(&mut conn, 14).unwrap();

    conn.execute_batch(
        "INSERT INTO nodes
                 (id, parent_id, position, type, name, created_at, pinned_position)
             VALUES
                 ('root-a', NULL, 0, 'tab', 'A', '2026-07-01T00:00:00Z', NULL),
                 ('folder-a', NULL, 1, 'folder', 'Folder A', '2026-07-01T00:00:01Z', NULL),
                 ('root-b', NULL, 2, 'mission', NULL, '2026-07-01T00:00:02Z', NULL),
                 ('folder-empty', NULL, 3, 'folder', 'Empty', '2026-07-01T00:00:03Z', NULL),
                 ('folder-b', NULL, 4, 'folder', 'Folder B', '2026-07-01T00:00:04Z', NULL),
                 ('root-c', NULL, 5, 'project', NULL, '2026-07-01T00:00:05Z', NULL),
                 ('child-a-later', 'folder-a', 7, 'tab', 'Later', '2026-07-01T00:00:07Z', NULL),
                 ('child-a-first', 'folder-a', 2, 'tab', 'First', '2026-07-01T00:00:06Z', 7),
                 ('child-b', 'folder-b', 9, 'mission', NULL, '2026-07-01T00:00:08Z', NULL);",
    )
    .unwrap();

    run_migrations(&mut conn).unwrap();

    let roots: Vec<(String, Option<String>, i64, Option<i64>)> = conn
        .prepare(
            "SELECT id, parent_id, position, pinned_position FROM nodes
                 ORDER BY position, created_at",
        )
        .unwrap()
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(
        roots,
        [
            ("root-a".to_owned(), None, 0, None),
            ("child-a-first".to_owned(), None, 1, Some(7)),
            ("child-a-later".to_owned(), None, 2, None),
            ("root-b".to_owned(), None, 3, None),
            ("child-b".to_owned(), None, 4, None),
            ("root-c".to_owned(), None, 5, None),
        ]
    );
    let folder_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM nodes WHERE type = 'folder'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(folder_count, 0);
    for table in ["folders_legacy", "tabs_legacy"] {
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master
                     WHERE type = 'table' AND name = ?1",
                [table],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0, "{table} should be dropped");
    }
}

#[test]
fn migrations_0022_and_0023_preserve_data_and_role_references() {
    {
        let mut conn = Connection::open_in_memory().unwrap();
        run_migrations_up_to(&mut conn, 21).unwrap();
        conn.execute(
            "INSERT INTO sessions (id, status, title) VALUES ('chat', 'stopped', 'Codex')",
            [],
        )
        .unwrap();
        run_migrations_up_to(&mut conn, 22).unwrap();
        let names: (Option<String>, Option<String>) = conn
            .query_row(
                "SELECT title, live_title FROM sessions WHERE id = 'chat'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(names, (Some("Codex".into()), None));
    }

    let mut conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    run_migrations_up_to(&mut conn, 22).unwrap();
    seed_pre_0023_fixture(&conn);
    run_migrations(&mut conn).unwrap();

    assert!(crate::repo::role::table_exists(&conn).unwrap());
    assert!(!schema_has_table(&conn, "runners"));
    let role = crate::repo::role::get(&conn, "r1").unwrap().unwrap();
    assert_eq!(role.id, "r1");
    assert_eq!(role.handle, "reviewer");
    assert_eq!(role.display_name, "Reviewer");
    assert_eq!(role.runtime, "shell");
    assert_eq!(role.command, "sh");

    let crew = crate::repo::crew::get(&conn, "c1").unwrap().unwrap();
    assert_eq!(crew.id, "c1");
    assert_eq!(crew.name, "Crew");

    let slots = crate::repo::slot::list_for_crew(&conn, "c1").unwrap();
    assert_eq!(
        slots
            .iter()
            .map(|slot| (
                slot.id.as_str(),
                slot.role_id.as_str(),
                slot.slot_handle.as_str(),
                slot.position,
                slot.lead,
            ))
            .collect::<Vec<_>>(),
        [
            ("sl1", "r1", "lead", 0, false),
            ("sl2", "r1", "reviewer", 1, false),
        ]
    );

    let session = crate::repo::session::get_row(&conn, "direct1")
        .unwrap()
        .unwrap();
    assert_eq!(session.id, "direct1");
    assert_eq!(session.role_id.as_deref(), Some("r1"));
    assert_eq!(session.status, crate::model::SessionStatus::Stopped);
    assert_eq!(session.title.as_deref(), Some("Codex"));
    assert_eq!(session.live_title, None);

    let violation_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(violation_count, 0);

    assert!(crate::repo::role::delete(&conn, "r1").is_err());
    assert_eq!(
        crate::repo::slot::list_for_crew(&conn, "c1").unwrap().len(),
        2
    );
    assert!(crate::repo::session::get_row(&conn, "direct1")
        .unwrap()
        .is_some());
    assert!(crate::repo::crew::get(&conn, "c1").unwrap().is_some());
}

#[test]
fn migrations_are_idempotent_on_reopen() {
    use tempfile::tempdir;
    let dir = tempdir().unwrap();
    let path = dir.path().join("runner.db");

    {
        let _pool = open_pool(&path).unwrap();
    }
    let pool = open_pool(&path).unwrap();
    let conn = pool.get().unwrap();
    let applied: i64 = conn
        .query_row("SELECT COUNT(*) FROM _migrations", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        applied,
        MIGRATIONS.len() as i64,
        "each migration should apply exactly once"
    );
}

#[test]
fn migration_0020_adds_nullable_slot_effort_override() {
    let mut conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    run_migrations_up_to(&mut conn, 19).unwrap();
    insert_crew(&conn, "c1");
    insert_pre_0023_role(
        &conn,
        Pre0023Role {
            id: "r1",
            handle: "alpha",
            display_name: "alpha display",
            runtime: "shell",
            command: "sh",
            system_prompt: None,
        },
    )
    .unwrap();
    insert_pre_0023_slot(&conn, "s1", "c1", "r1", "alpha", 0, true).unwrap();

    let columns_before: Vec<String> = conn
        .prepare("PRAGMA table_info(slots)")
        .unwrap()
        .query_map([], |row| row.get::<_, String>("name"))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert!(!columns_before.iter().any(|c| c == "effort_override"));

    run_migrations(&mut conn).unwrap();
    let inherited: Option<String> = conn
        .query_row(
            "SELECT effort_override FROM slots WHERE id = 's1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(inherited, None);

    conn.execute(
        "UPDATE slots SET effort_override = 'xhigh' WHERE id = 's1'",
        [],
    )
    .unwrap();
    let overridden: Option<String> = conn
        .query_row(
            "SELECT effort_override FROM slots WHERE id = 's1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(overridden.as_deref(), Some("xhigh"));
}

#[test]
fn session_attention_migrates_existing_unread_tabs_without_consuming_siblings() {
    let mut conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    run_migrations_up_to(&mut conn, 20).unwrap();
    conn.execute("INSERT INTO sessions(id, status, agent_runtime) VALUES ('a', 'stopped', 'codex'), ('b', 'stopped', 'codex')", []).unwrap();
    let node =
        crate::repo::node::create_tab(&conn, None, "chat", 0, r#"{"slots":["a","b"]}"#).unwrap();
    conn.execute(
        "UPDATE nodes SET last_completed_at = '2026-09-14T00:00:00Z' WHERE id = ?1",
        [&node.id],
    )
    .unwrap();
    run_migrations(&mut conn).unwrap();
    crate::repo::session_attention::mark_viewed(&conn, "b", "2026-09-14T00:01:00Z").unwrap();
    let unread: Vec<(String, Option<i64>)> = conn
        .prepare("SELECT session_id, unread_since FROM session_attention ORDER BY session_id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert!(unread[0].1.is_some());
    assert_eq!(unread[1].1, None);
}

#[test]
fn stored_runtime_names_remain_readable_and_unchanged_without_a_migration() {
    let mut conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    run_migrations_up_to(&mut conn, 20).unwrap();
    insert_crew(&conn, "c1");
    seed_pre_0023_runtime_rows(&conn, &["qoder", "Runtime-Needle", "shell"]).unwrap();

    run_migrations(&mut conn).unwrap();
    for (index, runtime) in ["qoder", "Runtime-Needle", "shell"].into_iter().enumerate() {
        let id = index.to_string();
        let role = crate::repo::role::get(&conn, &id).unwrap().unwrap();
        assert_eq!(role.runtime, runtime);
        crate::repo::role::update(&conn, &crate::repo::role::RoleRow::from(&role)).unwrap();
        let updated = crate::ops::role::update(
            &conn,
            &id,
            crate::ops::role::UpdateRoleInput {
                display_name: Some("Renamed".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(updated.runtime, runtime);
        let slot = crate::repo::slot::get(&conn, &id).unwrap().unwrap();
        assert_eq!(slot.runtime_override.as_deref(), Some(runtime));
        let session = crate::repo::session::get_row(&conn, &id).unwrap().unwrap();
        assert_eq!(session.agent_runtime.as_deref(), Some(runtime));
        assert_eq!(session.launch_definition.is_some(), runtime == "shell");
        assert_eq!(
            crate::repo::session::effective_runtime(&conn, &id)
                .unwrap()
                .as_deref(),
            Some(runtime)
        );
        assert_eq!(
            crate::repo::role::get(&conn, &id).unwrap().unwrap().runtime,
            runtime
        );
    }
    let version: i64 = conn
        .query_row("SELECT MAX(version) FROM _migrations", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, MIGRATIONS.len() as i64);
}

#[test]
fn migration_0024_adds_runtime_options_columns() {
    let mut conn = Connection::open_in_memory().unwrap();
    run_migrations_up_to(&mut conn, 23).unwrap();
    conn.execute(
        "INSERT INTO roles (id, handle, display_name, runtime, command, created_at, updated_at)
         VALUES ('speed-role', 'speed-role', 'Speed role', 'codex', 'codex', '2026-09-28T00:00:00Z', '2026-09-28T00:00:00Z')",
        [],
    )
    .unwrap();
    run_migrations_up_to(&mut conn, 24).unwrap();
    assert_eq!(
        crate::repo::role::get(&conn, "speed-role")
            .unwrap()
            .unwrap()
            .codex_speed,
        None
    );
    for (table, column) in [
        ("roles", "runtime_options_json"),
        ("sessions", "runtime_options_json"),
        ("slots", "runtime_options_json"),
    ] {
        let columns: Vec<String> = conn
            .prepare(&format!("PRAGMA table_info({table})"))
            .unwrap()
            .query_map([], |row| row.get("name"))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(
            columns.iter().any(|name| name == column),
            "{table}.{column}"
        );
    }
}

#[test]
fn migration_0025_drops_only_unused_crew_fields() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("upgrade.db");
    let mut conn = Connection::open(&path).unwrap();
    conn.pragma_update(None, "foreign_keys", "ON").unwrap();
    run_migrations_up_to(&mut conn, 24).unwrap();
    conn.execute(
        "INSERT INTO crews (id, name, purpose, goal, system_prompt_addendum, created_at, updated_at)
         VALUES ('c1', 'Original', 'old purpose', 'old goal', 'Keep conventions',
                 '2026-09-01T00:00:00Z', '2026-09-02T00:00:00Z')",
        [],
    )
    .unwrap();
    insert_role(&conn, "r1", "lead").unwrap();
    insert_slot(&conn, "s1", "c1", "r1", "lead", 0, 1).unwrap();
    conn.execute(
        "INSERT INTO missions (id, crew_id, title, status, goal_override, started_at)
         VALUES ('m1', 'c1', 'Mission', 'stopped', 'Mission goal', '2026-09-03T00:00:00Z')",
        [],
    )
    .unwrap();

    run_migrations(&mut conn).unwrap();
    run_migrations(&mut conn).unwrap();
    let columns: Vec<String> = conn
        .prepare("PRAGMA table_info(crews)")
        .unwrap()
        .query_map([], |row| row.get("name"))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert!(!columns
        .iter()
        .any(|name| name == "purpose" || name == "goal"));
    let crew = crate::ops::crew::get(&conn, "c1").unwrap();
    assert_eq!(crew.name, "Original");
    assert_eq!(
        crew.system_prompt_addendum.as_deref(),
        Some("Keep conventions")
    );
    assert_eq!(crew.created_at.to_rfc3339(), "2026-09-01T00:00:00+00:00");
    assert_eq!(crew.updated_at.to_rfc3339(), "2026-09-02T00:00:00+00:00");
    let listed = crate::ops::crew::list(&conn).unwrap();
    assert_eq!(
        listed
            .iter()
            .find(|item| item.crew.id == "c1")
            .unwrap()
            .role_count,
        1
    );
    assert_eq!(
        crate::repo::slot::list_for_crew(&conn, "c1").unwrap().len(),
        1
    );
    let mission_goal: String = conn
        .query_row(
            "SELECT goal_override FROM missions WHERE id = 'm1' AND crew_id = 'c1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(mission_goal, "Mission goal");
    let updated = crate::ops::crew::update(
        &conn,
        "c1",
        crate::ops::crew::UpdateCrewInput {
            name: Some("Renamed".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(updated.name, "Renamed");
    assert_eq!(
        updated.system_prompt_addendum.as_deref(),
        Some("Keep conventions")
    );
    let created = crate::ops::crew::create(
        &conn,
        crate::ops::crew::CreateCrewInput {
            name: "New".into(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        crate::ops::crew::get(&conn, &created.id).unwrap().name,
        "New"
    );
    assert_eq!(crate::ops::crew::list(&conn).unwrap().len(), 2);
    assert_eq!(
        conn.query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap(),
        0
    );

    drop(conn);
    let mut reopened = Connection::open(&path).unwrap();
    run_migrations(&mut reopened).unwrap();
    assert_eq!(
        crate::ops::crew::get(&reopened, "c1").unwrap().name,
        "Renamed"
    );
    assert_eq!(
        crate::repo::slot::list_for_crew(&reopened, "c1")
            .unwrap()
            .len(),
        1
    );

    let mut fresh = Connection::open_in_memory().unwrap();
    run_migrations(&mut fresh).unwrap();
    run_migrations(&mut fresh).unwrap();
    let fresh_crew = crate::ops::crew::create(
        &fresh,
        crate::ops::crew::CreateCrewInput {
            name: "Fresh".into(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        crate::ops::crew::get(&fresh, &fresh_crew.id).unwrap().name,
        "Fresh"
    );
}

#[test]
fn sessions_has_runtime_size_and_resume_columns_after_migration() {
    use tempfile::tempdir;
    let dir = tempdir().unwrap();
    let path = dir.path().join("runner.db");
    let pool = open_pool(&path).unwrap();
    let conn = pool.get().unwrap();
    let columns: Vec<String> = conn
        .prepare("PRAGMA table_info(sessions)")
        .unwrap()
        .query_map([], |row| row.get::<_, String>("name"))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    for required in [
        "launch_definition_json",
        "agent_runtime",
        "agent_command",
        "last_cols",
        "last_rows",
        "resume_on_launch",
    ] {
        assert!(
            columns.iter().any(|c| c == required),
            "sessions.{required} missing; columns = {columns:?}"
        );
    }
}

#[test]
fn migration_0026_converts_all_launches_before_0027_drops_columns() {
    use crate::model::CodexSpeed;
    let mut conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON").unwrap();
    run_migrations_up_to(&mut conn, 25).unwrap();
    crate::test_support::insert_test_role(&conn, "role", "coder", "codex", "codex-wrapper");
    conn.execute(
        "UPDATE roles SET args_json = '[\"--search\",\"--sandbox\",\"workspace-write\"]',
            env_json = '{\"MARKER\":\"before\"}', model = 'role-model', effort = 'high',
            system_prompt = 'ROLE_PERSONA', runtime_options_json = '{\"codex\":{\"speed\":\"fast\"}}'
         WHERE id = 'role'", [],
    ).unwrap();
    conn.execute_batch(
        "INSERT INTO sessions (id, role_id, status, agent_runtime, agent_command, agent_model, agent_effort, runtime_options_json, archived_at)
         VALUES ('role-defaults', 'role', 'stopped', 'codex', '/resolved/wrapper', NULL, NULL, NULL, NULL),
                ('overrides', 'role', 'stopped', 'codex', '/resolved/wrapper', 'session-model', 'xhigh', '{\"codex\":{\"speed\":\"standard\"}}', NULL),
                ('empty-runtime', 'role', 'stopped', NULL, '/resolved/wrapper', NULL, NULL, NULL, NULL),
                ('runtime-override', 'role', 'stopped', 'pi', '/resolved/pi', NULL, NULL, NULL, NULL),
                ('absolute', NULL, 'stopped', 'codex', '/old/codex', 'model', 'max', NULL, NULL),
                ('custom', NULL, 'stopped', 'codex', 'codex-custom', NULL, NULL, NULL, NULL),
                ('shell', NULL, 'stopped', 'shell', '/bin/zsh', NULL, NULL, NULL, NULL),
                ('archived', 'role', 'stopped', 'codex', '/resolved/wrapper', NULL, NULL, NULL, '2026-10-01T00:00:00Z'),
                ('unknown', NULL, 'stopped', 'unknown-runtime', 'unknown-command', NULL, NULL, NULL, NULL),
                ('missing-runtime', NULL, 'stopped', NULL, NULL, NULL, NULL, NULL, NULL);
         UPDATE sessions SET runtime = 'tmux', runtime_session = 'legacy-session', runtime_socket = 'socket',
            runtime_window = '@1', runtime_pane = '%1', runtime_cursor = 42;
         INSERT INTO session_attention (session_id, unread_since) VALUES ('role-defaults', 1234);"
    ).unwrap();
    let absolute_command = if cfg!(windows) {
        r"C:\old\codex.exe"
    } else {
        "/old/codex"
    };
    assert!(std::path::Path::new(absolute_command).is_absolute());
    conn.execute(
        "UPDATE sessions SET agent_command = ?1 WHERE id = 'absolute'",
        [absolute_command],
    )
    .unwrap();
    let shell_command = if cfg!(windows) {
        r"C:\Windows\System32\cmd.exe"
    } else {
        "/bin/zsh"
    };
    conn.execute(
        "UPDATE sessions SET agent_command = ?1 WHERE id = 'shell'",
        [shell_command],
    )
    .unwrap();
    run_migrations(&mut conn).unwrap();
    for id in ["role-defaults", "empty-runtime", "archived"] {
        let row = crate::repo::session::get_row(&conn, id).unwrap().unwrap();
        assert_eq!(row.agent_runtime.as_deref(), Some("codex"));
        let def = row.launch_definition.unwrap();
        assert_eq!(def.command, "codex-wrapper");
        assert_eq!(def.args, ["--search", "--sandbox", "workspace-write"]);
        assert_eq!(def.model.as_deref(), Some("role-model"));
        assert_eq!(def.effort.as_deref(), Some("high"));
        assert_eq!(def.codex_speed, Some(CodexSpeed::Fast));
        assert_eq!(def.env.get("MARKER").map(String::as_str), Some("before"));
        assert_eq!(def.system_prompt.as_deref(), Some("ROLE_PERSONA"));
        assert_eq!(row.archived_at.is_some(), id == "archived");
    }
    let def = crate::repo::session::get_row(&conn, "overrides")
        .unwrap()
        .unwrap()
        .launch_definition
        .unwrap();
    assert_eq!(def.model.as_deref(), Some("session-model"));
    assert_eq!(def.effort.as_deref(), Some("xhigh"));
    assert_eq!(def.codex_speed, Some(CodexSpeed::Standard));
    let row = crate::repo::session::get_row(&conn, "runtime-override")
        .unwrap()
        .unwrap();
    assert_eq!(row.agent_runtime.as_deref(), Some("pi"));
    let def = row.launch_definition.unwrap();
    assert_eq!(def.command, "pi");
    assert_eq!(def.model, None);
    assert_eq!(def.effort, None);
    assert_eq!(def.codex_speed, None);
    assert_eq!(def.system_prompt.as_deref(), Some("ROLE_PERSONA"));
    for (id, command, model, effort) in [
        ("absolute", "codex", Some("model"), Some("max")),
        ("custom", "codex-custom", None, None),
        ("shell", shell_command, None, None),
    ] {
        let def = crate::repo::session::get_row(&conn, id)
            .unwrap()
            .unwrap()
            .launch_definition
            .unwrap();
        assert_eq!(def.command, command);
        assert_eq!(def.model.as_deref(), model);
        assert_eq!(def.effort.as_deref(), effort);
        assert_eq!(def.system_prompt, None);
        assert!(def.env.is_empty());
        if id == "shell" {
            if cfg!(unix) {
                assert_eq!(def.args, ["-l"]);
            } else {
                assert!(def.args.is_empty());
            }
        } else {
            let expected =
                crate::session::manager::runtime_direct_role("codex", Some(command), model, effort)
                    .unwrap();
            assert_eq!(def.args, expected.args);
        }
    }
    for id in ["unknown", "missing-runtime"] {
        assert!(crate::repo::session::get_row(&conn, id)
            .unwrap()
            .unwrap()
            .launch_definition
            .is_none());
    }
    let columns: Vec<String> = conn
        .prepare("PRAGMA table_info(sessions)")
        .unwrap()
        .query_map([], |row| row.get("name"))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    for column in [
        "runtime",
        "runtime_session",
        "runtime_socket",
        "runtime_window",
        "runtime_pane",
        "runtime_cursor",
        "agent_model",
        "agent_effort",
        "runtime_options_json",
    ] {
        assert!(
            !columns.iter().any(|name| name == column),
            "{column} remains"
        );
    }
    assert_eq!(
        conn.query_row(
            "SELECT unread_since FROM session_attention WHERE session_id = 'role-defaults'",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        1234
    );
    assert!(!conn
        .prepare("PRAGMA foreign_key_check")
        .unwrap()
        .query([])
        .unwrap()
        .next()
        .unwrap()
        .is_some());
}

#[test]
fn foreign_keys_off_migration_preserves_children_and_restores_enforcement() {
    let mut conn = Connection::open_in_memory().unwrap();
    super::init_connection(&mut conn).unwrap();
    run_migrations(&mut conn).unwrap();
    conn.execute_batch(
        "CREATE TABLE parent (id TEXT PRIMARY KEY);
         CREATE TABLE child (id TEXT PRIMARY KEY, parent_id TEXT REFERENCES parent(id) ON DELETE CASCADE);
         INSERT INTO parent VALUES ('p');
         INSERT INTO child VALUES ('c', 'p');",
    ).unwrap();
    super::migrations::apply_migration(
        &mut conn,
        100,
        "CREATE TABLE parent_new (id TEXT PRIMARY KEY);
         INSERT INTO parent_new SELECT * FROM parent;
         DROP TABLE parent;
         ALTER TABLE parent_new RENAME TO parent;",
        true,
    )
    .unwrap();
    let parent: String = conn
        .query_row("SELECT parent_id FROM child WHERE id = 'c'", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(parent, "p");
    for sql in ["DELETE FROM parent", "INVALID SQL"] {
        assert!(super::migrations::apply_migration(&mut conn, 101, sql, true).is_err());
        let enforced: bool = conn
            .pragma_query_value(None, "foreign_keys", |row| row.get(0))
            .unwrap();
        assert!(enforced);
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM parent", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            conn.query_row(
                "SELECT COUNT(*) FROM _migrations WHERE version = 101",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
    }
    assert!(conn
        .execute("INSERT INTO child VALUES ('bad', 'missing')", [])
        .is_err());
}

#[test]
fn migration_0028_preserves_every_row_column_and_mission_link() {
    fn snapshot(conn: &Connection) -> BTreeMap<String, Vec<Vec<rusqlite::types::Value>>> {
        [
            "crews",
            "roles",
            "slots",
            "missions",
            "sessions",
            "session_attention",
            "projects",
        ]
        .into_iter()
        .map(|table| {
            let mut stmt = conn
                .prepare(&format!("SELECT * FROM {table} ORDER BY 1"))
                .unwrap();
            let count = stmt.column_count();
            let rows = stmt
                .query_map([], |row| (0..count).map(|i| row.get(i)).collect())
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            (table.to_string(), rows)
        })
        .collect()
    }
    let mut conn = Connection::open_in_memory().unwrap();
    super::init_connection(&mut conn).unwrap();
    run_migrations_up_to(&mut conn, 27).unwrap();
    insert_crew(&conn, "c");
    insert_role(&conn, "r", "worker").unwrap();
    conn.execute_batch(
        "INSERT INTO projects VALUES ('p', 'Project', '/tmp/project', 3, '2026-10-15T00:00:00Z');
         INSERT INTO missions VALUES ('m', 'c', 'Mission', 'running', 'Goal', '/tmp/mission',
            '2026-10-15T00:00:00Z', '2026-10-15T01:00:00Z', '2026-10-15T02:00:00Z', '2026-10-15T03:00:00Z', 'p');
         INSERT INTO slots VALUES ('slot', 'c', 'r', 'worker', 4, 1, '2026-10-15T00:00:00Z',
            'codex', 'gpt-5.5', 'high', '{\"version\":1,\"speed\":\"fast\"}');
         INSERT INTO sessions VALUES ('s', 'm', 'r', 'slot', '/tmp/session', 'running', 123,
            '2026-10-15T00:00:00Z', '2026-10-15T01:00:00Z', 'agent-key', '2026-10-15T02:00:00Z',
            'Title', '2026-10-15T03:00:00Z', 'shell', 'sh', 'p', 100, 40, 1, 'Live title', '{\"version\":1}');
         INSERT INTO sessions (id, status) VALUES ('direct', 'stopped');
         INSERT INTO session_attention VALUES ('s', 123456789, '2026-10-15T01:00:00Z');
         INSERT INTO session_attention VALUES ('direct', NULL, NULL);",
    ).unwrap();
    let before = snapshot(&conn);
    run_migrations_up_to(&mut conn, 28).unwrap();
    assert_eq!(snapshot(&conn), before);
    assert_eq!(
        conn.query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap(),
        0
    );
    assert!(conn
        .pragma_query_value(None, "foreign_keys", |row| row.get::<_, bool>(0))
        .unwrap());
    for sql in [
        "DELETE FROM crews WHERE id = 'c'",
        "DELETE FROM roles WHERE id = 'r'",
        "DELETE FROM sessions WHERE id = 's'",
    ] {
        assert!(conn.execute(sql, []).is_err(), "{sql}");
    }
    conn.execute("INSERT INTO missions (id, title, status, started_at) VALUES ('empty', 'Empty', 'running', '2026-10-15T00:00:00Z')", []).unwrap();
}

#[test]
fn migration_0029_leaves_missions_unlinked_and_deleting_the_chat_clears_a_link() {
    fn link(conn: &Connection) -> (Option<String>, i64) {
        conn.query_row(
            "SELECT linked_session_id, report_to_chat FROM missions WHERE id = 'm'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
    }
    let mut conn = Connection::open_in_memory().unwrap();
    super::init_connection(&mut conn).unwrap();
    run_migrations_up_to(&mut conn, 28).unwrap();
    conn.execute_batch(
        "INSERT INTO missions (id, title, status, started_at) VALUES ('m', 'Mission', 'running', '2026-11-02T00:00:00Z');
         INSERT INTO sessions (id, status) VALUES ('chat', 'running');",
    )
    .unwrap();
    run_migrations(&mut conn).unwrap();
    assert_eq!(link(&conn), (None, 1));

    assert!(conn
        .execute(
            "UPDATE missions SET linked_session_id = 'missing' WHERE id = 'm'",
            []
        )
        .is_err());
    conn.execute(
        "UPDATE missions SET linked_session_id = 'chat' WHERE id = 'm'",
        [],
    )
    .unwrap();
    assert_eq!(link(&conn), (Some("chat".into()), 1));
    conn.execute("DELETE FROM sessions WHERE id = 'chat'", [])
        .unwrap();
    assert_eq!(link(&conn), (None, 1));
}

#[test]
fn migration_0030_adds_a_saved_files_root_that_goes_with_its_row() {
    let mut conn = Connection::open_in_memory().unwrap();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    run_migrations_up_to(&mut conn, 29).unwrap();
    conn.execute_batch(
        "INSERT INTO sessions (id, status, cwd) VALUES ('chat', 'stopped', '/work');
         INSERT INTO missions (id, title, status, started_at, cwd)
         VALUES ('mission', 'M', 'running', '2026-11-04T00:00:00Z', '/work');",
    )
    .unwrap();
    run_migrations_up_to(&mut conn, 30).unwrap();

    use crate::repo::{mission, session};
    assert_eq!(session::files_root(&conn, "chat").unwrap(), None);
    assert_eq!(mission::files_root(&conn, "mission").unwrap(), None);
    assert_eq!(
        session::get_row(&conn, "chat")
            .unwrap()
            .unwrap()
            .cwd
            .as_deref(),
        Some("/work")
    );

    assert_eq!(
        session::set_files_root(&conn, "chat", Some("/work/src")).unwrap(),
        1
    );
    assert_eq!(
        mission::set_files_root(&conn, "mission", Some("/elsewhere")).unwrap(),
        1
    );
    assert_eq!(
        session::files_root(&conn, "chat").unwrap().as_deref(),
        Some("/work/src")
    );
    assert_eq!(
        mission::files_root(&conn, "mission").unwrap().as_deref(),
        Some("/elsewhere")
    );
    assert_eq!(
        session::set_files_root(&conn, "absent", Some("/x")).unwrap(),
        0
    );
    assert_eq!(session::files_root(&conn, "absent").unwrap(), None);

    session::set_files_root(&conn, "chat", None).unwrap();
    assert_eq!(session::files_root(&conn, "chat").unwrap(), None);
    session::delete_many(&conn, &["chat".into()]).unwrap();
    assert_eq!(session::files_root(&conn, "chat").unwrap(), None);
}

#[test]
fn migration_0031_marks_existing_user_history_and_leaves_fresh_and_seed_only_unset() {
    // 1. Fresh DB at 30 -> 31 leaves onboarding unset.
    let mut fresh = Connection::open_in_memory().unwrap();
    run_migrations_up_to(&mut fresh, 30).unwrap();
    run_migrations_up_to(&mut fresh, 31).unwrap();
    assert_eq!(
        super::app_state::onboarding_completed_at_conn(&fresh).unwrap(),
        None
    );

    // 2. Seed-only DB at 30 -> 31 leaves onboarding unset.
    let mut seed_only = Connection::open_in_memory().unwrap();
    run_migrations_up_to(&mut seed_only, 30).unwrap();
    seed_only
        .execute(
            "INSERT INTO crews (id, name, created_at, updated_at) VALUES (?1, 'Pair coding crew', '2026-08-01T00:00:00Z', '2026-08-01T00:00:00Z')",
            params![SEED_CREW_ID],
        )
        .unwrap();
    seed_only
        .execute(
            "INSERT INTO roles (id, handle, display_name, runtime, command, created_at, updated_at)
             VALUES (?1, 'coder', 'Coder', 'codex', 'codex', '2026-08-01T00:00:00Z', '2026-08-01T00:00:00Z'),
                    (?2, 'reviewer', 'Reviewer', 'codex', 'codex', '2026-08-01T00:00:00Z', '2026-08-01T00:00:00Z')",
            params![SEED_CODER_ROLE_ID, SEED_REVIEWER_ROLE_ID],
        )
        .unwrap();
    run_migrations_up_to(&mut seed_only, 31).unwrap();
    assert_eq!(
        super::app_state::onboarding_completed_at_conn(&seed_only).unwrap(),
        None
    );

    // 3. Any session marks onboarding completed.
    let mut with_session = Connection::open_in_memory().unwrap();
    run_migrations_up_to(&mut with_session, 30).unwrap();
    with_session
        .execute(
            "INSERT INTO sessions (id, status) VALUES ('s1', 'stopped')",
            [],
        )
        .unwrap();
    run_migrations_up_to(&mut with_session, 31).unwrap();
    assert!(
        super::app_state::onboarding_completed_at_conn(&with_session)
            .unwrap()
            .is_some()
    );

    // 4. Any mission marks onboarding completed.
    let mut with_mission = Connection::open_in_memory().unwrap();
    run_migrations_up_to(&mut with_mission, 30).unwrap();
    with_mission
        .execute(
            "INSERT INTO missions (id, title, status, started_at) VALUES ('m1', 'M', 'running', '2026-11-02T00:00:00Z')",
            [],
        )
        .unwrap();
    run_migrations_up_to(&mut with_mission, 31).unwrap();
    assert!(
        super::app_state::onboarding_completed_at_conn(&with_mission)
            .unwrap()
            .is_some()
    );

    // 5. Any non-seed crew marks onboarding completed.
    let mut with_crew = Connection::open_in_memory().unwrap();
    run_migrations_up_to(&mut with_crew, 30).unwrap();
    insert_crew(&with_crew, "custom");
    run_migrations_up_to(&mut with_crew, 31).unwrap();
    assert!(super::app_state::onboarding_completed_at_conn(&with_crew)
        .unwrap()
        .is_some());

    // 6. Any non-seed role marks onboarding completed (even if seed crew exists).
    let mut with_role = Connection::open_in_memory().unwrap();
    run_migrations_up_to(&mut with_role, 30).unwrap();
    with_role
        .execute(
            "INSERT INTO crews (id, name, created_at, updated_at) VALUES (?1, 'Pair coding crew', '2026-08-01T00:00:00Z', '2026-08-01T00:00:00Z')",
            params![SEED_CREW_ID],
        )
        .unwrap();
    insert_role(&with_role, "custom-role", "helper").unwrap();
    run_migrations_up_to(&mut with_role, 31).unwrap();
    assert!(super::app_state::onboarding_completed_at_conn(&with_role)
        .unwrap()
        .is_some());
}

#[test]
fn migration_0032_makes_project_cwd_nullable_and_preserves_existing_rows_and_fks() {
    let mut conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    run_migrations_up_to(&mut conn, 31).unwrap();

    conn.execute(
        "INSERT INTO projects (id, name, cwd, position, created_at)
         VALUES ('p1', 'Runner', '/tmp/runner', 0, '2026-10-01T00:00:00Z'),
                ('p2', 'Docs', '/tmp/docs', 3, '2026-10-02T00:00:00Z')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO sessions (id, status, project_id) VALUES ('s1', 'stopped', 'p1')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO missions (id, title, status, started_at, project_id)
         VALUES ('m1', 'M', 'running', '2026-10-02T00:00:00Z', 'p2')",
        [],
    )
    .unwrap();

    run_migrations_up_to(&mut conn, 32).unwrap();

    assert!(conn
        .pragma_query_value(None, "foreign_keys", |row| row.get::<_, bool>(0))
        .unwrap());
    let fk_violations: i64 = conn
        .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(fk_violations, 0);

    let has_index: bool = conn
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM sqlite_master
                WHERE type = 'index' AND name = 'idx_projects_position' AND tbl_name = 'projects'
            )",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(has_index);

    let rows = crate::repo::project::list(&conn).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].id, "p1");
    assert_eq!(rows[0].name, "Runner");
    assert_eq!(rows[0].cwd.as_deref(), Some("/tmp/runner"));
    assert_eq!(rows[0].position, 0);
    assert_eq!(rows[1].id, "p2");
    assert_eq!(rows[1].cwd.as_deref(), Some("/tmp/docs"));
    assert_eq!(rows[1].position, 3);

    let unbound = crate::repo::project::create(&conn, "Research", None).unwrap();
    assert_eq!(unbound.cwd, None);
    assert_eq!(unbound.position, 4);
    let loaded = crate::repo::project::get(&conn, &unbound.id)
        .unwrap()
        .unwrap();
    assert_eq!(loaded.cwd, None);

    // Deleting a project still cascades SET NULL via existing FKs.
    conn.execute("DELETE FROM projects WHERE id = 'p1'", [])
        .unwrap();
    let session_project: Option<String> = conn
        .query_row(
            "SELECT project_id FROM sessions WHERE id = 's1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(session_project, None);
}
