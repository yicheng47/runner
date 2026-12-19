#[path = "../tests/common/daemon.rs"]
mod daemon_fixture;

use std::time::Instant;

use daemon_fixture::Daemon;
use runner_core::protocol::{Request, Response, Transport};
use serde_json::json;

const WORKLOAD: &str = "socket_requests";
const SAMPLES_PER_FIXTURE: usize = 100;

fn should_run_bench(name: &str) -> bool {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--list") {
        if args.iter().any(|arg| arg == "--bench") {
            println!("{name}: benchmark");
        }
        return false;
    }
    args.iter().any(|arg| arg == "--bench")
}

fn main() {
    if !should_run_bench(WORKLOAD) {
        return;
    }

    let mut daemon = Daemon::new();
    let socket = daemon.start();
    let home = daemon.launch.paths.home_dir.as_ref().unwrap();
    let inputs = json!({
        "home": home,
        "login_path": "",
        "system_path": "",
        "sidecar": daemon.launch.source,
        "local_bin": home.join("bin"),
        "system_bin": home.join("system-bin"),
        "system_bin_writable": false,
        "debug": true,
        "platform": if cfg!(windows) { "Windows" } else { "Unix" },
    });

    // Each tuple is (request_name, args, expected_error_reply).
    let fixtures = [
        (
            "agent_skill_install_root",
            json!({"root": home, "debug": false, "content": "missing"}),
            false,
        ),
        (
            "agent_skill_remove",
            json!({"home": home, "debug": false}),
            false,
        ),
        (
            "agent_skill_status_root",
            json!({"root": home, "debug": false, "expected": "missing"}),
            false,
        ),
        ("app_woke", json!({}), false),
        ("command_directory_writable", json!({"path": home}), false),
        (
            "command_install_default",
            json!({"inputs": inputs, "system": false}),
            false,
        ),
        (
            "command_status",
            json!({"inputs": inputs, "system": false}),
            false,
        ),
        ("crew_list_all", json!({}), false),
        ("file_link_environment", json!({}), false),
        ("mark_blurred", json!({"label": "missing"}), false),
        (
            "mark_direct_sessions_viewed",
            json!({"session_ids": []}),
            false,
        ),
        ("mark_focused", json!({"label": "missing"}), false),
        (
            "mcp_client_status",
            json!({"client": "ClaudeCode", "path": home, "binary": "missing"}),
            true,
        ),
        (
            "mcp_remove_runner_entry",
            json!({"client": "ClaudeCode", "path": home, "binary": "missing"}),
            true,
        ),
        (
            "mcp_validate_edit",
            json!({"client": "ClaudeCode", "name": "missing", "text": "{}", "also": []}),
            false,
        ),
        (
            "mission_grid_hint_set",
            json!({"cols": 80, "rows": 24}),
            false,
        ),
        ("mission_list_summary_impl", json!({"crew_id": null}), false),
        (
            "mission_rename_impl",
            json!({"id": "missing", "title": "missing"}),
            true,
        ),
        ("node_list", json!({}), false),
        (
            "node_mark_viewed",
            json!({"window_label": "missing", "id": "missing", "member_ids": [], "viewed_session_id": null}),
            false,
        ),
        (
            "node_mission_layout_set",
            json!({"node_id": "missing", "layout": "{}"}),
            true,
        ),
        (
            "node_move",
            json!({"id": "missing", "parent_id": null, "ordered_ids": []}),
            true,
        ),
        (
            "node_rename",
            json!({"id": "missing", "name": "missing"}),
            true,
        ),
        ("node_reorder_pinned", json!({"ordered_ids": []}), false),
        (
            "node_set_pinned",
            json!({"id": "missing", "pinned": false}),
            true,
        ),
        ("node_tab_delete", json!({"node_id": "missing"}), true),
        (
            "node_tab_upsert",
            json!({"input": {"id": "bench-tab", "parent_id": null, "name": "Bench", "layout": "{}"}}),
            true,
        ),
        (
            "project_create",
            json!({"name": "missing", "cwd": home}),
            false,
        ),
        ("project_delete", json!({"id": "missing"}), true),
        ("project_list", json!({}), false),
        (
            "project_rename",
            json!({"id": "missing", "name": "missing"}),
            true,
        ),
        (
            "report_subjects",
            json!({"label": "missing", "subjects": [], "viewed_session_id": null}),
            false,
        ),
        ("role_list", json!({}), false),
        ("runtime_catalog", json!({}), false),
        ("runtime_check_updates", json!({"force": false}), false),
        ("runtime_refresh_models", json!({"runtimes": []}), false),
        ("runtime_request_models", json!({"runtimes": []}), false),
        ("runtime_status_list", json!({}), false),
        ("session_close", json!({"session_id": "missing"}), true),
        ("session_details", json!({}), false),
        ("session_get", json!({"session_id": "missing"}), false),
        ("session_list_recent_direct", json!({}), false),
        (
            "session_rename",
            json!({"session_id": "missing", "title": null}),
            true,
        ),
        (
            "session_shell_has_foreground_process",
            json!({"session_id": "missing"}),
            true,
        ),
        (
            "session_start_direct_with_speed",
            json!({"role_id": "missing", "runtime": null, "model": null, "effort": null, "speed": null, "scope": "Root", "cwd": home, "cols": 80, "rows": 24}),
            true,
        ),
        (
            "session_start_runtime_with_speed",
            json!({"runtime": "invalid", "scope": "Root", "cwd": home, "cols": 80, "rows": 24, "model": null, "effort": null, "speed": null}),
            true,
        ),
        (
            "session_start_shell_in",
            json!({"scope": "Root", "cwd": home, "cols": 80, "rows": 24}),
            false,
        ),
        ("session_status_snapshot", json!({}), false),
        (
            "session_take_resume_on_launch",
            json!({"session_id": "missing"}),
            false,
        ),
        ("unregister", json!({"label": "missing"}), false),
        ("usage_refresh", json!({"reason": "Button"}), false),
        ("usage_set_enabled", json!({"runtimes": []}), false),
        ("window_register", json!({"label": "missing"}), false),
        (
            "window_set_mission",
            json!({"label": "missing", "id": "missing", "focused": false}),
            false,
        ),
    ];

    let fixture_count = fixtures.len();
    assert_eq!(fixture_count, 54, "expected 54 socket request fixtures");
    let mut total_errors = 0usize;
    let mut total_unexpected_errors = 0usize;
    let mut expected_error_fixtures = 0usize;

    for (name, args, expected_error) in fixtures {
        if expected_error {
            expected_error_fixtures += 1;
        }
        let mut samples = Vec::with_capacity(SAMPLES_PER_FIXTURE);
        let mut errors = 0usize;
        for _ in 0..SAMPLES_PER_FIXTURE {
            let request: Request = serde_json::from_value(json!({ name: args })).unwrap();
            let start = Instant::now();
            let response = socket.call(request).unwrap();
            samples.push(start.elapsed().as_secs_f64() * 1000.0);
            if let Response::session_start_shell_in(Ok(shell)) = &response {
                socket.client().session_close(&shell.id).unwrap();
            }
            let result = serde_json::to_value(response).unwrap();
            if result
                .get(name)
                .and_then(|result| result.get("Err"))
                .is_some()
            {
                errors += 1;
            }
        }
        samples.sort_by(f64::total_cmp);
        let unexpected_errors = if expected_error {
            SAMPLES_PER_FIXTURE.saturating_sub(errors)
        } else {
            errors
        };
        total_errors += errors;
        total_unexpected_errors += unexpected_errors;
        println!(
            "workload={WORKLOAD} name={name} platform={} arch={} samples={SAMPLES_PER_FIXTURE} errors={errors} expected_error={expected_error} unexpected_errors={unexpected_errors} unit=ms p50_ms={:.6} p99_ms={:.6}",
            std::env::consts::OS,
            std::env::consts::ARCH,
            samples[49],
            samples[98],
        );
    }

    println!(
        "workload={WORKLOAD}_summary platform={} arch={} fixtures={fixture_count} samples_per_fixture={SAMPLES_PER_FIXTURE} total_samples={} total_errors={total_errors} expected_error_fixtures={expected_error_fixtures} unexpected_errors={total_unexpected_errors} unit=ms",
        std::env::consts::OS,
        std::env::consts::ARCH,
        fixture_count * SAMPLES_PER_FIXTURE,
    );

    socket.shutdown(true).unwrap();
    daemon.stopped();

    assert_eq!(
        total_unexpected_errors, 0,
        "socket_requests encountered unexpected reply classifications"
    );
}
