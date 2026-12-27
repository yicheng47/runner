use std::path::Path;
use std::process::Command;

const TEST: &str = "daemon_cleanup_preserves_recording_without_mission_context";
const CHILD: &str = "DAEMON_CLEAN_ENV_TEST";
const RECORDING: &str = "RUNNER_RECORD_INPUT_FIXTURE";
const DEV_DATA_DIR: &str = runner_core::app_paths::DEV_DATA_DIR_ENV;

// No libtest worker: environment mutation must run on the only thread in this process.
fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--ignored") {
        return;
    }
    if let Some(filter) = args.first().filter(|arg| !arg.starts_with('-')) {
        if !TEST.contains(filter.as_str()) {
            return;
        }
    }
    if args.iter().any(|arg| arg == "--list") {
        println!("{TEST}: test");
        return;
    }
    let data = Path::new("test-data");
    let path = std::env::join_paths([data.join("bin"), data.join("missions/slot"), "kept".into()])
        .unwrap();
    if let Some(dev_var_name) = std::env::var_os(CHILD) {
        let dev_var_name = dev_var_name.to_str().unwrap();
        // This executable has no test harness and has not started any threads.
        unsafe { runner_core::daemon_process::clean_environment(data) };
        assert!(std::env::var_os("RUNNER_MISSION_ID").is_none());
        assert_eq!(std::env::var_os(RECORDING).unwrap(), "fixture-prefix");
        assert_eq!(std::env::var_os("RUNNER_TELEMETRY").unwrap(), "0");
        assert_eq!(std::env::var_os("DO_NOT_TRACK").unwrap(), "1");
        #[cfg(all(windows, debug_assertions))]
        assert_eq!(
            std::env::var_os(dev_var_name).unwrap(),
            r"C:\Temp\runner-dev-env-test"
        );
        #[cfg(not(all(windows, debug_assertions)))]
        assert!(
            std::env::var_os(dev_var_name).is_none(),
            "expected {dev_var_name} to be removed"
        );
        assert_eq!(
            std::env::var_os("PATH").unwrap(),
            std::env::join_paths([Path::new("kept")]).unwrap()
        );
        return;
    }
    #[cfg(windows)]
    let dev_keys = [DEV_DATA_DIR, "Runner_Dev_Data_Dir", "runner_dev_data_dir"];
    #[cfg(not(windows))]
    let dev_keys = [DEV_DATA_DIR];
    for key in dev_keys {
        let output = Command::new(std::env::current_exe().unwrap())
            .env_remove(DEV_DATA_DIR)
            .env(CHILD, key)
            .env(RECORDING, "fixture-prefix")
            .env("RUNNER_TELEMETRY", "0")
            .env("DO_NOT_TRACK", "1")
            .env("RUNNER_MISSION_ID", "parent-mission")
            .env(key, r"C:\Temp\runner-dev-env-test")
            .env("PATH", &path)
            .output()
            .unwrap();
        assert!(output.status.success(), "key={key}: {output:?}");
    }
}
