use std::collections::BTreeMap;
use std::io::{Read, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use runner_core::app_paths::IpcEndpoint;
use runner_core::protocol::socket::{ConnectError, SocketTransport};
use runner_core::protocol::wire::Hello;

const CREW: &str = "crew-fixture";
const MISSION: &str = "mission-fixture";
const SESSION: &str = "session-fixture";
const ARCHIVED: &str = "01K5ZCJNP00000000000000010";
const ARCHIVED_SESSION: &str = "01K5ZCJNP00000000000000011";
const EVENTS: [&str; 3] = [
    "01K5ZCJNP00000000000000001",
    "01K5ZCJNP00000000000000002",
    "01K5ZCJNP00000000000000003",
];
const STAMP: &str = "2026-09-18T10:20:30Z";
const HEADER: &str = "# Built runner CLI, isolated runnerd, fixed SQLite and event-log fixtures.\n# Each block records argv, exit status, stdout, then non-empty stderr after [stderr].\n# Only unfixed values are normalized: temporary paths (<ROOT>, <HOME>, <APP_DATA>,\n# <SIDECAR>, including platform-native and truncated paths), generated ULIDs (<ULID_n>),\n# generated RFC3339 times (<TIMESTAMP>), daemon PID (<PID>), build hash (<EXE_SHA256>) and crate version (<VERSION>).\n# Fixture IDs, timestamps, event offsets, whitespace and JSON ordering stay verbatim.\n# Start and resume use a missing executable or unusable cwd. No agents run.\n# Windows status has its own block because command installation is unsupported in debug.\n\n";

struct Fixture {
    _root: tempfile::TempDir,
    directory: PathBuf,
    home: PathBuf,
    data: PathBuf,
    cli: PathBuf,
    daemon: PathBuf,
    endpoint: IpcEndpoint,
    mcp: IpcEndpoint,
    log: PathBuf,
    child: Option<Child>,
}

impl Fixture {
    fn new() -> Self {
        let mut fixture = Self::for_help();
        fixture.cli = fixture
            .data
            .join("bin")
            .join(runner_core::cli_install::AGENT_DEST_BIN_NAME);
        let source = Path::new(env!("CARGO_BIN_EXE_runner-agent-cli"));
        for destination in [&fixture.cli, &fixture.daemon] {
            std::fs::hard_link(source, destination)
                .or_else(|_| std::fs::copy(source, destination).map(|_| ()))
                .unwrap();
        }
        #[cfg(windows)]
        for name in ["conpty.dll", "OpenConsole.exe"] {
            let companion = source.parent().unwrap().join(name);
            if companion.exists() {
                std::fs::copy(companion, fixture.data.join("bin").join(name)).unwrap();
            }
        }
        fixture.seed();
        fixture
    }

    fn for_help() -> Self {
        #[cfg(unix)]
        let root = tempfile::Builder::new()
            .prefix("821-")
            .tempdir_in("/tmp")
            .unwrap();
        #[cfg(windows)]
        let root = {
            // `render_project_list` truncates `cwd` at 48 chars, so `<ROOT>` and
            // `<ROOT>/not-a-directory` must stay short enough not to collide. Use
            // CI's short `RUNNER_TEMP` on `D:` when its canonical path is no
            // longer than `C:\Windows\Temp` (15 chars), keeping the original
            // `SystemRoot\Temp` fallback for ordinary local Windows runs.
            let base = std::env::var_os("RUNNER_TEMP")
                .map(PathBuf::from)
                .filter(|dir| {
                    dir.canonicalize()
                        .ok()
                        .and_then(|canon| {
                            canon
                                .to_str()
                                .map(|s| s.strip_prefix(r"\\?\").unwrap_or(s).chars().count())
                        })
                        .is_some_and(|len| len <= 15)
                })
                .unwrap_or_else(|| {
                    PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("Temp")
                });
            tempfile::Builder::new()
                .prefix("821-")
                .tempdir_in(base)
                .unwrap()
        };
        let directory = root.path().canonicalize().unwrap();
        let home = directory.join("home");
        #[cfg(target_os = "macos")]
        let data = home.join("Library/Application Support/com.wycstudios.runner-dev");
        #[cfg(all(unix, not(target_os = "macos")))]
        let data = home.join(".local/share/com.wycstudios.runner-dev");
        #[cfg(windows)]
        let data = home.join("AppData/Roaming/com.wycstudios.runner-dev");
        let bin = data.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let daemon = bin.join(runner_core::cli_install::DAEMON_DEST_BIN_NAME);
        let cli = PathBuf::from(env!("CARGO_BIN_EXE_runner-agent-cli"));
        #[cfg(unix)]
        let (endpoint, mcp) = (
            IpcEndpoint(data.join("runnerd.sock")),
            IpcEndpoint(data.join("mcp.sock")),
        );
        #[cfg(windows)]
        let (endpoint, mcp) = {
            let key = root.path().file_name().unwrap().to_string_lossy();
            (
                IpcEndpoint(format!(r"\\.\pipe\runnerd-golden-{key}").into()),
                IpcEndpoint(format!(r"\\.\pipe\runner-mcp-golden-{key}").into()),
            )
        };
        let log = data
            .join("crews")
            .join(CREW)
            .join("missions")
            .join(MISSION)
            .join("events.ndjson");
        Self {
            _root: root,
            directory,
            home,
            data,
            cli,
            daemon,
            endpoint,
            mcp,
            log,
            child: None,
        }
    }

    fn seed(&self) {
        std::fs::write(self.directory.as_path().join("not-a-directory"), b"fixture").unwrap();
        let pool = runner_daemon::db::open_fixture_pool(&self.data.join("runner.db")).unwrap();
        let conn = pool.get().unwrap();
        conn.execute_batch("DELETE FROM sessions; DELETE FROM missions; DELETE FROM slots; DELETE FROM crews; DELETE FROM roles; DELETE FROM nodes; DELETE FROM projects;").unwrap();
        conn.execute(
            "INSERT INTO projects (id,name,cwd,position,created_at) VALUES ('project-fixture','Runner',?1,0,?2)",
            [self.directory.as_path().to_str().unwrap(), STAMP],
        ).unwrap();
        for (id, handle, name) in [
            ("role-coder", "coder", "Coder"),
            ("role-reviewer", "reviewer", "Reviewer"),
            ("role-unused", "unused", "Unused"),
        ] {
            conn.execute(
                "INSERT INTO roles (id,handle,display_name,runtime,command,args_json,env_json,system_prompt,model,effort,runtime_options_json,created_at,updated_at) VALUES (?1,?2,?3,'codex','missing-fixture-agent','[]','{}','Fixture prompt','fixture-model','high','{\"codex\":{\"speed\":\"fast\"}}',?4,?4)",
                [id,handle,name,STAMP],
            ).unwrap();
        }
        conn.execute("INSERT INTO crews (id,name,system_prompt_addendum,created_at,updated_at) VALUES (?1,'Peer','Fixture crew conventions',?2,?2)", [CREW,STAMP]).unwrap();
        conn.execute(
            "INSERT INTO crews (id,name,created_at,updated_at) VALUES ('crew-empty','Empty',?1,?1)",
            [STAMP],
        )
        .unwrap();
        for (id, role, handle, position, lead) in [
            ("slot-coder", "role-coder", "coder", 0, 1),
            ("slot-reviewer", "role-reviewer", "reviewer", 1, 0),
        ] {
            conn.execute("INSERT INTO slots (id,crew_id,role_id,slot_handle,position,lead,added_at) VALUES (?1,?2,?3,?4,?5,?6,?7)", (id,CREW,role,handle,position,lead,STAMP)).unwrap();
        }
        conn.execute("INSERT INTO missions (id,crew_id,project_id,title,status,goal_override,cwd,started_at,stopped_at) VALUES (?1,?2,'project-fixture','Fixture mission','completed','Fixture goal',?3,?4,?4)", [MISSION,CREW,self.directory.as_path().to_str().unwrap(),STAMP]).unwrap();
        conn.execute("INSERT INTO missions (id,crew_id,title,status,cwd,started_at) VALUES ('mission-running',?1,'Active fixture','running',?2,?3)", [CREW,self.directory.as_path().to_str().unwrap(),STAMP]).unwrap();
        conn.execute("INSERT INTO missions (id,crew_id,title,status,started_at,stopped_at,archived_at) VALUES (?1,?2,'Archived mission','completed',?3,?3,?3)", [ARCHIVED,CREW,STAMP]).unwrap();
        conn.execute("INSERT INTO sessions (id,role_id,project_id,cwd,status,started_at,stopped_at,title,agent_runtime,agent_command) VALUES (?1,'role-coder','project-fixture',?2,'stopped',?3,?3,'Fixture chat','codex','missing-fixture-agent')", [SESSION,self.directory.join("not-a-directory").to_str().unwrap(),STAMP]).unwrap();
        conn.execute("INSERT INTO sessions (id,mission_id,role_id,slot_id,cwd,status,started_at,stopped_at,agent_runtime,agent_command) VALUES ('session-mission',?1,'role-coder','slot-coder',?2,'stopped',?3,?3,'codex','missing-fixture-agent')", [MISSION,self.directory.as_path().to_str().unwrap(),STAMP]).unwrap();
        let definition = runner_daemon::model::LaunchDefinition {
            claude_account: None,
            command: "missing-fixture-agent".into(),
            args: vec![],
            env: Default::default(),
            model: Some("fixture-model".into()),
            effort: Some("high".into()),
            codex_speed: Some(runner_daemon::model::CodexSpeed::Fast),
            system_prompt: Some("Fixture prompt".into()),
            prompt_delivery: runner_daemon::model::PromptDelivery::Legacy,
            native_member_instructions: None,
            execution_target: runner_core::wsl_paths::ExecutionTarget::Native,
        };
        for id in [SESSION, "session-mission"] {
            runner_daemon::repo::session::set_launch(&conn, id, "codex", &definition).unwrap();
        }
        conn.execute("INSERT INTO nodes (id,parent_id,position,type,ref_id,created_at) VALUES ('node-project',NULL,0,'project','project-fixture',?1)", [STAMP]).unwrap();
        conn.execute("INSERT INTO nodes (id,parent_id,position,type,ref_id,created_at) VALUES ('node-mission','node-project',0,'mission',?1,?2)", [MISSION,STAMP]).unwrap();
        conn.execute("INSERT INTO nodes (id,parent_id,position,type,ref_id,created_at) VALUES ('node-active',NULL,1,'mission','mission-running',?1)", [STAMP]).unwrap();
        conn.execute("INSERT INTO nodes (id,parent_id,position,type,name,layout,created_at) VALUES ('node-chat','node-project',1,'tab','Fixture chat',?1,?2)", [r#"{"preset":"single","slots":["session-fixture"],"sizes":{}}"#,STAMP]).unwrap();
        std::fs::create_dir_all(self.log.parent().unwrap()).unwrap();
        std::fs::write(
            self.log.parent().unwrap().join("roster.json"),
            r#"{"version":2,"crew_name":"Peer","crew_addendum":"Fixture crew conventions","slots":[{"id":"slot-coder","role_id":"role-coder","position":0,"handle":"coder","lead":true},{"id":"slot-reviewer","role_id":"role-reviewer","position":1,"handle":"reviewer","lead":false}]}"#,
        )
        .unwrap();
        let events = [
            serde_json::json!({"id":EVENTS[0],"ts":STAMP,"crew_id":CREW,"mission_id":MISSION,"kind":"message","from":"reviewer","to":"coder","payload":{"text":"Ready for review\nChecks passed"}}),
            serde_json::json!({"id":EVENTS[1],"ts":STAMP,"crew_id":CREW,"mission_id":MISSION,"kind":"signal","from":"coder","type":"ask","payload":{"prompt":"Ship?","choices":["yes","no"],"on_behalf_of":"coder"}}),
            serde_json::json!({"id":EVENTS[2],"ts":STAMP,"crew_id":CREW,"mission_id":MISSION,"kind":"signal","from":"coder","type":"session_status","payload":{"state":"idle","source":"fixture"}}),
        ];
        let bytes = events
            .iter()
            .map(|event| format!("{event}\n"))
            .collect::<String>();
        std::fs::write(&self.log, bytes).unwrap();
        let active = self
            .log
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("mission-running");
        std::fs::create_dir_all(&active).unwrap();
        let question = serde_json::json!({"id":EVENTS[1],"ts":STAMP,"crew_id":CREW,"mission_id":"mission-running","kind":"signal","from":"coder","type":"ask","payload":{"prompt":"Ship?","choices":["yes","no"],"on_behalf_of":"coder"}});
        std::fs::write(active.join("events.ndjson"), format!("{question}\n")).unwrap();
        std::fs::write(self.data.join("ui-settings.json"), r#"{"resumeOnLaunch":false,"disabledAgents":["codex","claude-code","antigravity","pi","copilot","trae"]}"#).unwrap();
        std::fs::write(
            self.directory.join("sample.role.toml"),
            concat!(
                "version = 1\n",
                "kind = \"role\"\n\n",
                "[role]\n",
                "handle = \"planner\"\n",
                "display_name = \"Planner\"\n",
                "runtime = \"codex\"\n",
                "model = \"gpt-5\"\n",
                "effort = \"high\"\n",
                "system_prompt = \"\"\"\nPlan carefully.\n\"\"\"\n",
            ),
        )
        .unwrap();
        std::fs::write(
            self.directory.join("sample.crew.toml"),
            concat!(
                "version = 1\n",
                "kind = \"crew\"\n\n",
                "[crew]\n",
                "name = \"Starter\"\n",
                "conventions = \"\"\"\nKeep changes small.\n\"\"\"\n\n",
                "[[roles]]\n",
                "handle = \"coder\"\n",
                "display_name = \"Coder\"\n",
                "runtime = \"codex\"\n",
                "system_prompt = \"\"\"\nWrite code.\n\"\"\"\n\n",
                "[[slots]]\n",
                "handle = \"coder\"\n",
                "role = \"coder\"\n",
            ),
        )
        .unwrap();
    }

    fn start(&mut self) {
        self.start_with_path(false);
    }

    fn start_with_path(&mut self, include_git: bool) {
        let stderr = std::fs::File::create(self.directory.as_path().join("daemon-stderr")).unwrap();
        let path_env = if include_git {
            let mut dirs = vec![self.data.join("bin")];
            if let Some(git) = std::env::var("PATH")
                .ok()
                .and_then(|p| runner_core::protocol::runtime_paths::find_executable("git", &p))
            {
                if let Some(parent) = git.parent() {
                    dirs.push(parent.to_path_buf());
                }
            }
            std::env::join_paths(dirs).unwrap()
        } else {
            self.data.join("bin").into_os_string()
        };
        let mut cmd = Command::new(&self.daemon);
        cmd.args(["--app-data-dir"])
            .arg(&self.data)
            .arg("--log-dir")
            .arg(self.directory.as_path().join("logs"))
            .arg("--home-dir")
            .arg(&self.home)
            .arg("--endpoint")
            .arg(&self.endpoint.0)
            .arg("--mcp-endpoint")
            .arg(&self.mcp.0)
            .arg("--isolated")
            .env("PATH", path_env)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(stderr);
        #[cfg(unix)]
        cmd.env("SHELL", "/bin/sh");
        self.child = Some(cmd.spawn().unwrap());
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match SocketTransport::connect(&self.endpoint, hello()) {
                Ok(_) => break,
                Err(ConnectError::NotRunning) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                Err(error) => panic!(
                    "golden daemon: {error}; {}",
                    std::fs::read_to_string(self.directory.as_path().join("daemon-stderr"))
                        .unwrap()
                ),
            }
        }
    }

    fn command(&self, inside: bool) -> Command {
        let mut cmd = Command::new(&self.cli);
        cmd.current_dir(self.directory.as_path())
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("APPDATA", self.home.join("AppData/Roaming"))
            .env("XDG_DATA_HOME", self.home.join(".local/share"))
            .env("PATH", self.data.join("bin"))
            .env("NO_COLOR", "1")
            .env("SSH_CONNECTION", "fixture: never autostart")
            .env("RUNNER_TEST_MCP_ENDPOINT", &self.mcp.0)
            .env("RUNNER_TEST_DAEMON_ENDPOINT", &self.endpoint.0)
            .stdin(Stdio::null());
        for name in [
            "RUNNER_CREW_ID",
            "RUNNER_MISSION_ID",
            "RUNNER_HANDLE",
            "RUNNER_EVENT_LOG",
            "RUNNER_SESSION_ID",
            "RUNNER_SESSION_CLI",
        ] {
            cmd.env_remove(name);
        }
        if inside {
            cmd.env("RUNNER_CREW_ID", CREW)
                .env("RUNNER_MISSION_ID", MISSION)
                .env("RUNNER_HANDLE", "coder")
                .env("RUNNER_EVENT_LOG", &self.log);
        }
        cmd
    }

    fn normalize(&self, text: &str) -> String {
        let mut text = text.to_owned();
        let paths = [
            (
                self.directory.join("not-a-directory"),
                "<ROOT>/not-a-directory".to_owned(),
            ),
            (
                self.home.join(".claude/skills").join("runner-dev"),
                "<HOME>/.claude/skills/runner-dev".to_owned(),
            ),
            (
                self.home.join(".agents/skills").join("runner-dev"),
                "<HOME>/.agents/skills/runner-dev".to_owned(),
            ),
            (
                self.home.join(".trae/skills").join("runner-dev"),
                "<HOME>/.trae/skills/runner-dev".to_owned(),
            ),
            (
                self.home
                    .join(".gemini/antigravity-cli/skills")
                    .join("runner-dev"),
                "<HOME>/.gemini/antigravity-cli/skills/runner-dev".to_owned(),
            ),
            (
                self.home.join(".claude/skills"),
                "<HOME>/.claude/skills".to_owned(),
            ),
            (
                self.home.join(".agents/skills"),
                "<HOME>/.agents/skills".to_owned(),
            ),
            (
                self.home.join(".trae/skills"),
                "<HOME>/.trae/skills".to_owned(),
            ),
            (
                self.home.join(".gemini/antigravity-cli/skills"),
                "<HOME>/.gemini/antigravity-cli/skills".to_owned(),
            ),
        ];
        for (path, name) in paths {
            text = replace_path(text, &path, &name);
        }
        let paths = [
            (&self.cli, "<SIDECAR>"),
            (&self.mcp.0, "<APP_DATA>/mcp.sock"),
            (&self.endpoint.0, "<APP_DATA>/runnerd.sock"),
            (&self.data, "<APP_DATA>"),
            (&self.home, "<HOME>"),
            (&self.directory.as_path().to_path_buf(), "<ROOT>"),
        ];
        for (path, name) in paths {
            text = replace_path(text, path, name);
        }
        let ulids = regex::Regex::new(r"\b[0-9A-HJKMNP-TV-Z]{26}\b").unwrap();
        let mut names = BTreeMap::new();
        text = ulids
            .replace_all(&text, |caps: &regex::Captures<'_>| {
                if EVENTS.contains(&&caps[0])
                    || caps[0] == *ARCHIVED
                    || caps[0] == *ARCHIVED_SESSION
                {
                    return caps[0].to_owned();
                }
                let next = names.len() + 1;
                names
                    .entry(caps[0].to_owned())
                    .or_insert_with(|| format!("<ULID_{next}>"))
                    .clone()
            })
            .into_owned();
        let times =
            regex::Regex::new(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|\+00:00)")
                .unwrap();
        text = times
            .replace_all(&text, |caps: &regex::Captures<'_>| {
                if caps[0] == *STAMP || caps[0] == *"2026-09-18T10:20:30+00:00" {
                    caps[0].to_owned()
                } else {
                    "<TIMESTAMP>".into()
                }
            })
            .into_owned();
        let pid = regex::Regex::new(r#"(?m)("pid":\s*|^pid\s+)\d+"#).unwrap();
        text = pid.replace_all(&text, "${1}<PID>").into_owned();
        let hash =
            regex::Regex::new(r#"(?m)("exe_sha256":\s*"|^exe_sha256\s+)[a-f0-9]{64}"#).unwrap();
        text = hash.replace_all(&text, "${1}<EXE_SHA256>").into_owned();
        let version = regex::Regex::new(&format!(
            r#"(?m)("cli_version":"|"app_version":"|^CLI VERSION\s+|^APP VERSION\s+){}"#,
            regex::escape(env!("CARGO_PKG_VERSION"))
        ))
        .unwrap();
        version.replace_all(&text, "${1}<VERSION>").into_owned()
    }
}

fn replace_path(mut text: String, path: &Path, name: &str) -> String {
    let raw = path.to_str().unwrap();
    for raw in [raw, raw.strip_prefix(r"\\?\").unwrap_or(raw)] {
        let escaped = serde_json::to_string(raw).unwrap();
        text = text
            .replace(&escaped[1..escaped.len() - 1], name)
            .replace(raw, name);
        for width in [48, 96] {
            if raw.chars().count() > width {
                let truncated = raw
                    .chars()
                    .take(width - 1)
                    .chain(std::iter::once('…'))
                    .collect::<String>();
                text = text.replace(&truncated, name);
            }
        }
    }
    text
}

fn hello() -> Hello {
    Hello {
        exe_sha256: String::new(),
        client: "golden".into(),
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if self.child.is_some() {
            if let Ok(client) = SocketTransport::connect(&self.endpoint, hello()) {
                let _ = client.shutdown(true);
                let _ =
                    runner_core::daemon_process::wait_unlocked(&self.data, Duration::from_secs(10));
            }
            if let Some(child) = self.child.as_mut() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

macro_rules! cli_cases {
    ($($name:ident => $args:expr_2021),+ $(,)?) => {
        fn cases() -> Vec<Vec<&'static str>> {
            vec![$($args),+]
        }

        mod built_cli_goldens {
            use super::*;

            $(#[test]
            fn $name() {
                check_cases(variants($args, false, true));
            })+
        }
    };
}

cli_cases! {
    status => vec!["status"],
    daemon_status => vec!["daemon", "status"],
    daemon_stop => vec!["daemon", "stop"],
    project_list => vec!["project", "list"],
    project_show => vec!["project", "show", "Runner"],
    project_create => vec!["project", "create", "New", "--path", "."],
    project_update => vec!["project", "update", "Runner", "--name", "Updated", "--clear-path"],
    project_rename => vec!["project", "rename", "Runner", "Renamed"],
    project_delete => vec!["project", "delete", "Runner", "--force"],
    worktree_create => vec!["worktree", "create", "feat/x"],
    worktree_list => vec!["worktree", "list"],
    worktree_remove => vec!["worktree", "remove", "feat/x"],
    role_list => vec!["role", "list"],
    role_show => vec!["role", "show", "coder"],
    role_create => vec!["role", "create", "new", "--runtime", "codex"],
    role_update => vec!["role", "update", "coder", "--model", "updated", "--speed", "standard"],
    role_delete => vec!["role", "delete", "unused"],
    role_export => vec!["role", "export", "coder"],
    role_import => vec!["role", "import", "sample.role.toml"],
    crew_list => vec!["crew", "list"],
    crew_show => vec!["crew", "show", "Peer"],
    crew_create => vec!["crew", "create", "New"],
    crew_update => vec!["crew", "update", "Peer", "--name", "Renamed"],
    crew_delete => vec!["crew", "delete", "Empty"],
    crew_add => vec!["crew", "add", "Peer", "unused", "--as", "impl"],
    crew_set => vec!["crew", "set", "Peer", "reviewer", "--effort", "medium"],
    crew_remove => vec!["crew", "remove", "Peer", "reviewer"],
    crew_lead => vec!["crew", "lead", "Peer", "reviewer"],
    crew_order => vec!["crew", "order", "Peer", "reviewer", "coder"],
    crew_export => vec!["crew", "export", "Peer"],
    crew_import => vec!["crew", "import", "sample.crew.toml"],
    mission_list => vec!["mission", "list", "--crew", "Peer"],
    mission_list_node_local => vec!["--node", "local", "mission", "list", "--crew", "Peer"],
    mission_show => vec!["mission", "show", MISSION],
    mission_start => vec!["mission", "start", "--crew", "Peer", "--title", "ship", "--goal", "ship", "--cwd", "not-a-directory"],
    mission_start_empty => vec!["mission", "start", "--title", "Empty mission"],
    mission_start_untitled => vec!["mission", "start", "--crew", "Peer", "--goal", "Shared goal"],
    mission_add_role => vec!["mission", "add-role", "mission-running", "reviewer", "--handle", "reviewer-2", "--task", "Review the change"],
    mission_remove_role => vec!["mission", "remove-role", "mission-running", "reviewer"],
    mission_add_role_stopped => vec!["mission", "add-role", MISSION, "reviewer"],
    mission_remove_role_lead => vec!["mission", "remove-role", "mission-running", "coder"],
    mission_add_role_as => vec!["mission", "add-role", "mission-running", "reviewer", "--as", "coder"],
    mission_remove_role_as => vec!["mission", "remove-role", "mission-running", "reviewer", "--as", "coder"],
    mission_stop => vec!["mission", "stop", MISSION],
    mission_resume => vec!["mission", "resume", MISSION],
    mission_archive => vec!["mission", "archive", MISSION],
    mission_unarchive => vec!["mission", "unarchive", ARCHIVED],
    mission_rename => vec!["mission", "rename", MISSION, "Renamed"],
    mission_pin => vec!["mission", "pin", MISSION],
    mission_unpin => vec!["mission", "unpin", MISSION],
    mission_unfile => vec!["mission", "move", MISSION, "--unfile"],
    mission_link => vec!["mission", "link", MISSION, "--chat", SESSION],
    mission_link_outside_a_chat => vec!["mission", "link", MISSION],
    mission_unlink => vec!["mission", "unlink", "mission-running"],
    mission_show_linked => vec!["mission", "show", "mission-running"],
    mission_list_linked_here => vec!["mission", "list", "--linked-here"],
    mission_feed => vec!["mission", "feed", MISSION, "--oldest-first"],
    mission_wait_ended => vec!["mission", "wait", MISSION],
    mission_wait_needs_you => vec!["mission", "wait", "mission-running"],
    mission_answer => vec!["mission", "answer", MISSION, EVENTS[1], "yes"],
    session_start => vec!["session", "start", "coder", "--cwd", "not-a-directory"],
    session_start_runtime => vec!["session", "start", "--runtime", "codex", "--cwd", "not-a-directory"],
    session_start_shell => vec!["session", "start", "--shell", "--cwd", "not-a-directory"],
    session_list => vec!["session", "list"],
    session_list_filtered => vec!["session", "list", "--project", "Runner"],
    session_list_archived => vec!["session", "list", "--archived"],
    session_capture => vec!["session", "capture", SESSION],
    session_send => vec!["session", "send", SESSION, "hello"],
    session_send_key => vec!["session", "send-key", SESSION, "Enter"],
    session_show => vec!["session", "show", SESSION],
    session_stop => vec!["session", "stop", SESSION],
    session_archive => vec!["session", "archive", SESSION],
    session_archive_with_missions => vec!["session", "archive", "--with-missions", SESSION],
    session_unarchive => vec!["session", "unarchive", ARCHIVED_SESSION],
    session_rename => vec!["session", "rename", SESSION, "Renamed chat"],
    session_pin => vec!["session", "pin", SESSION],
    session_unpin => vec!["session", "unpin", SESSION],
    session_fork => vec!["session", "fork", SESSION],
    session_resume => vec!["session", "resume", SESSION],
    session_restart => vec!["session", "restart", SESSION],
    msg_post => vec!["msg", "post", "Hello", "--mission", MISSION, "--to", "reviewer"],
    msg_read => vec!["msg", "read"],
    ask_person => vec!["ask", "Review?", "--mission", MISSION, "--as", "coder"],
    ask_human => vec![
        "ask",
        "--human",
        "Ship?",
        "--choices",
        "yes,no",
        "--mission",
        MISSION,
        "--as",
        "coder"
    ],
    call => vec!["call", "role_get", r#"{"id":"role-coder"}"#],
    msg_post_running => vec!["msg", "post", "Hello", "--mission", "mission-running"],
    ask_running => vec!["ask", "Review?", "--mission", "mission-running", "--as", "coder"],
    ask_human_running => vec![
        "ask",
        "--human",
        "Ship?",
        "--choices",
        "yes,no",
        "--mission",
        "mission-running",
        "--as",
        "coder"
    ],
    mission_dismiss_running => vec!["mission", "dismiss-question", "mission-running", EVENTS[1]],
    mission_reopen_pending => vec!["mission", "reopen-question", "mission-running", EVENTS[1]],
    withdraw_running => vec!["ask", "--mission", "mission-running", "--as", "coder", "--withdraw", EVENTS[1], "--reason", "Done"],
    replace_running => vec!["ask", "Which build?", "--mission", "mission-running", "--as", "coder", "--replaces", EVENTS[1], "--reason", "Revised"],
    mission_answer_running => vec!["mission", "answer", "mission-running", EVENTS[1], "yes"],
    mission_answer_running_note => vec![
        "mission",
        "answer",
        "mission-running",
        EVENTS[1],
        "yes",
        "--note",
        "Only on Friday"
    ],
    mission_answer_running_blank_note => vec![
        "mission",
        "answer",
        "mission-running",
        EVENTS[1],
        "yes",
        "--note",
        "  "
    ],
    project_missing => vec!["project", "show", "missing"],
    role_missing => vec!["role", "show", "missing"],
    crew_missing => vec!["crew", "show", "missing"],
    mission_missing => vec!["mission", "show", "missing"],
    session_missing => vec!["session", "show", "missing"],
    msg_unknown_sender => vec!["msg", "post", "Hello", "--mission", "mission-running", "--as", "ghost"],
    mission_feed_cursor => vec!["mission", "feed", MISSION, "--since", "0", "--limit", "1"],
    mission_feed_filters => vec!["mission", "feed", MISSION, "--types", "message", "--from", "reviewer"],
    mission_move => vec!["mission", "move", MISSION, "--project", "Runner"],
    role_duplicate => vec!["role", "create", "coder"],
    role_shell => vec!["role", "create", "new", "--runtime", "shell"],
    mission_move_invalid => vec!["mission", "move", MISSION],
}

fn quote(arg: &str) -> String {
    if arg
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "-_/.:".contains(c))
    {
        arg.into()
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}

fn record(result: &mut String, fixture: &Fixture, args: &[&str], inside: bool, running: bool) {
    let mut child = fixture
        .command(inside)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let out = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes).unwrap();
        bytes
    });
    let err = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stderr.read_to_end(&mut bytes).unwrap();
        bytes
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "CLI exceeded 10 seconds: {args:?}; stderr: {}",
                String::from_utf8_lossy(&err.join().unwrap())
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = std::process::Output {
        status: child.wait().unwrap(),
        stdout: out.join().unwrap(),
        stderr: err.join().unwrap(),
    };
    let context = if inside {
        "# context: inside mission\n"
    } else if !running {
        "# context: not running\n"
    } else {
        ""
    };
    result.push_str(&format!(
        "{context}$ runner {}\nexit {}\n",
        args.iter()
            .map(|arg| quote(arg))
            .collect::<Vec<_>>()
            .join(" "),
        output.status.code().expect("CLI exited by signal")
    ));
    result.push_str(&fixture.normalize(std::str::from_utf8(&output.stdout).unwrap()));
    if !output.stderr.is_empty() {
        result.push_str("[stderr]\n");
        result.push_str(&fixture.normalize(std::str::from_utf8(&output.stderr).unwrap()));
    }
    result.push('\n');
}

#[derive(Debug, PartialEq)]
struct Case {
    args: Vec<&'static str>,
    inside: bool,
    running: bool,
}

fn variants(args: Vec<&'static str>, inside: bool, running: bool) -> Vec<Case> {
    [false, true]
        .into_iter()
        .map(|json| {
            let mut args = args.clone();
            if json {
                args.push("--json");
            }
            Case {
                args,
                inside,
                running,
            }
        })
        .collect()
}

fn offline_variants(args: Vec<&'static str>, inside: bool, json: bool) -> Vec<Case> {
    if json {
        variants(args, inside, false)
    } else {
        vec![Case {
            args,
            inside,
            running: false,
        }]
    }
}

macro_rules! offline_goldens {
    ($cases:ident, $tests:ident, $inside:literal, $json:literal; $($name:ident => $args:expr_2021),+ $(,)?) => {
        fn $cases() -> Vec<Case> {
            vec![$($args),+].into_iter()
                .flat_map(|args| offline_variants(args, $inside, $json))
                .collect()
        }

        mod $tests {
            use super::*;

            $(#[test]
            fn $name() {
                check_cases(offline_variants($args, $inside, $json));
            })+
        }
    };
}

offline_goldens! {
    inside_cases, built_cli_goldens_inside_mission, true, true;
    mission_add_role => vec!["mission", "add-role", "mission-running", "reviewer"],
    mission_remove_role => vec!["mission", "remove-role", "mission-running", "reviewer"],
    mission_link => vec!["mission", "link", MISSION, "--chat", SESSION],
    session_start => vec!["session", "start", "coder"],
    msg_read => vec!["msg", "read"],
    msg_post => vec!["msg", "post", "Direct message", "--to", "reviewer"],
    ask => vec!["ask", "Review?"],
    ask_human => vec!["ask", "--human", "Ship?", "--choices", "yes,no"],
    node_remote_inside_mission => vec!["--node", "studio", "mission", "list"],
}

offline_goldens! {
    offline_cases, built_cli_goldens_not_running, false, false;
    status => vec!["status"],
    status_json => vec!["status", "--json"],
    role_list => vec!["role", "list"],
    role_list_json => vec!["role", "list", "--json"],
    daemon_status => vec!["daemon", "status"],
    daemon_stop => vec!["daemon", "stop"],
    unknown_command => vec!["unknown-command"],
    mission_list_linked_here => vec!["mission", "list", "--linked-here"],
    mission_link_outside_a_chat => vec!["mission", "link", "mission-fixture"],
    mission_wait_invalid_timeout => vec!["mission", "wait", "mission-fixture", "--timeout", "0s"],
    node_unsupported_role_list => vec!["--node", "studio", "role", "list"],
    node_unsupported_mission_wait => vec!["--node", "studio", "mission", "wait", "mission-fixture"],
    node_flag_on_node => vec!["--node", "studio", "node", "list"],
    node_blank => vec!["--node", " ", "mission", "list"],
}

offline_goldens! {
    help_cases, built_cli_goldens_help, false, false;
    help => vec!["help"],
    help_agents => vec!["help", "agents"],
    help_mission => vec!["help", "mission"],
    mission_add_role => vec!["mission", "add-role", "--help"],
    mission_remove_role => vec!["mission", "remove-role", "--help"],
    root => vec!["--help"],
    daemon => vec!["daemon", "--help"],
    remote => vec!["remote", "--help"],
    remote_computers => vec!["remote", "computers", "--help"],
    remote_pair => vec!["remote", "pair", "--help"],
    remote_forget => vec!["remote", "forget", "--help"],
    remote_overview => vec!["remote", "overview", "--help"],
    remote_status => vec!["remote", "status", "--help"],
    remote_pin => vec!["remote", "pin", "--help"],
    remote_login => vec!["remote", "login", "--help"],
    remote_logout => vec!["remote", "logout", "--help"],
    remote_devices => vec!["remote", "devices", "--help"],
    remote_revoke => vec!["remote", "revoke", "--help"],
    remote_tailscale => vec!["remote", "tailscale", "--help"],
    remote_reset_identity => vec!["remote", "reset-identity", "--help"],
    node => vec!["node", "--help"],
    node_list => vec!["node", "list", "--help"],
    node_show => vec!["node", "show", "--help"],
    project => vec!["project", "--help"],
    worktree => vec!["worktree", "--help"],
    role => vec!["role", "--help"],
    crew => vec!["crew", "--help"],
    mission => vec!["mission", "--help"],
    session => vec!["session", "--help"],
    msg => vec!["msg", "--help"],
    help_help => vec!["help", "--help"],
    status => vec!["status", "--help"],
    daemon_status => vec!["daemon", "status", "--help"],
    daemon_stop => vec!["daemon", "stop", "--help"],
    project_list => vec!["project", "list", "--help"],
    project_show => vec!["project", "show", "--help"],
    project_create => vec!["project", "create", "--help"],
    project_update => vec!["project", "update", "--help"],
    project_rename => vec!["project", "rename", "--help"],
    project_delete => vec!["project", "delete", "--help"],
    worktree_create => vec!["worktree", "create", "--help"],
    worktree_list => vec!["worktree", "list", "--help"],
    worktree_remove => vec!["worktree", "remove", "--help"],
    role_list => vec!["role", "list", "--help"],
    role_show => vec!["role", "show", "--help"],
    role_create => vec!["role", "create", "--help"],
    role_update => vec!["role", "update", "--help"],
    role_delete => vec!["role", "delete", "--help"],
    role_export => vec!["role", "export", "--help"],
    role_import => vec!["role", "import", "--help"],
    crew_list => vec!["crew", "list", "--help"],
    crew_show => vec!["crew", "show", "--help"],
    crew_create => vec!["crew", "create", "--help"],
    crew_update => vec!["crew", "update", "--help"],
    crew_delete => vec!["crew", "delete", "--help"],
    crew_add => vec!["crew", "add", "--help"],
    crew_set => vec!["crew", "set", "--help"],
    crew_remove => vec!["crew", "remove", "--help"],
    crew_lead => vec!["crew", "lead", "--help"],
    crew_order => vec!["crew", "order", "--help"],
    crew_export => vec!["crew", "export", "--help"],
    crew_import => vec!["crew", "import", "--help"],
    mission_list => vec!["mission", "list", "--help"],
    mission_show => vec!["mission", "show", "--help"],
    mission_start => vec!["mission", "start", "--help"],
    mission_stop => vec!["mission", "stop", "--help"],
    mission_resume => vec!["mission", "resume", "--help"],
    mission_archive => vec!["mission", "archive", "--help"],
    mission_unarchive => vec!["mission", "unarchive", "--help"],
    mission_rename => vec!["mission", "rename", "--help"],
    mission_pin => vec!["mission", "pin", "--help"],
    mission_unpin => vec!["mission", "unpin", "--help"],
    mission_move => vec!["mission", "move", "--help"],
    mission_link => vec!["mission", "link", "--help"],
    mission_unlink => vec!["mission", "unlink", "--help"],
    mission_feed => vec!["mission", "feed", "--help"],
    mission_wait => vec!["mission", "wait", "--help"],
    mission_dismiss => vec!["mission","dismiss-question","--help"],
    mission_reopen => vec!["mission","reopen-question","--help"],
    mission_answer => vec!["mission", "answer", "--help"],
    session_start => vec!["session", "start", "--help"],
    session_list => vec!["session", "list", "--help"],
    session_capture => vec!["session", "capture", "--help"],
    session_send => vec!["session", "send", "--help"],
    session_send_key => vec!["session", "send-key", "--help"],
    session_show => vec!["session", "show", "--help"],
    session_stop => vec!["session", "stop", "--help"],
    session_archive => vec!["session", "archive", "--help"],
    session_unarchive => vec!["session", "unarchive", "--help"],
    session_rename => vec!["session", "rename", "--help"],
    session_pin => vec!["session", "pin", "--help"],
    session_unpin => vec!["session", "unpin", "--help"],
    session_fork => vec!["session", "fork", "--help"],
    session_resume => vec!["session", "resume", "--help"],
    session_restart => vec!["session", "restart", "--help"],
    msg_post => vec!["msg", "post", "--help"],
    msg_read => vec!["msg", "read", "--help"],
    ask => vec!["ask", "--help"],
    call => vec!["call", "--help"],
}
fn golden_cases() -> Vec<Case> {
    cases()
        .into_iter()
        .flat_map(|args| variants(args, false, true))
        .chain(inside_cases())
        .chain(offline_cases())
        .chain(help_cases())
        .collect()
}

fn heading(case: &Case) -> String {
    let context = if case.inside {
        "# context: inside mission\n"
    } else if !case.running {
        "# context: not running\n"
    } else {
        ""
    };
    format!(
        "{context}$ runner {}",
        case.args
            .iter()
            .map(|arg| quote(arg))
            .collect::<Vec<_>>()
            .join(" ")
    )
}

fn blocks(text: &str) -> Vec<&str> {
    let mut starts = Vec::new();
    let mut offset = 0;
    let mut context = None;
    for line in text.split_inclusive('\n') {
        if line.starts_with("# context: ") {
            context = Some(offset);
        } else if line.starts_with("$ runner ") {
            starts.push(context.take().unwrap_or(offset));
        }
        offset += line.len();
    }
    starts.push(text.len());
    starts
        .windows(2)
        .map(|pair| &text[pair[0]..pair[1]])
        .collect()
}

fn assert_manifest(expected: &str, cases: &[Case]) {
    assert_eq!(expected, format!("{HEADER}{}", blocks(expected).concat()));
    assert_eq!(
        blocks(expected)
            .iter()
            .map(|block| block.split_once("\nexit ").unwrap().0)
            .collect::<Vec<_>>(),
        cases.iter().map(heading).collect::<Vec<_>>(),
        "golden cases are missing, extra, or reordered"
    );
}

fn render_case(case: &Case) -> String {
    let help = case.args.first() == Some(&"help") || case.args.last() == Some(&"--help");
    let mut fixture = if help {
        Fixture::for_help()
    } else {
        Fixture::new()
    };
    if !help && case.args.starts_with(&["mission", "remove-role"]) {
        let pool = runner_daemon::db::open_fixture_pool(&fixture.data.join("runner.db")).unwrap();
        let conn = pool.get().unwrap();
        conn.execute("INSERT INTO sessions (id,mission_id,role_id,slot_id,status,started_at) VALUES ('session-remove','mission-running','role-reviewer','slot-reviewer','stopped',?1)", [STAMP]).unwrap();
    }
    if !help
        && (case.args.starts_with(&["mission", "unlink"])
            || case
                .args
                .starts_with(&["mission", "show", "mission-running"])
            || case
                .args
                .starts_with(&["session", "archive", "--with-missions"]))
    {
        let pool = runner_daemon::db::open_fixture_pool(&fixture.data.join("runner.db")).unwrap();
        let conn = pool.get().unwrap();
        conn.execute("UPDATE missions SET linked_session_id = ?1, report_to_chat = 0 WHERE id = 'mission-running'", [SESSION]).unwrap();
    }
    if !help
        && (case.args.starts_with(&["session", "unarchive"])
            || case.args.starts_with(&["session", "list", "--archived"]))
    {
        let pool = runner_daemon::db::open_fixture_pool(&fixture.data.join("runner.db")).unwrap();
        let conn = pool.get().unwrap();
        conn.execute(
            "INSERT INTO sessions (id,role_id,project_id,cwd,status,started_at,stopped_at,archived_at,title,agent_runtime,agent_command) VALUES (?1,'role-coder','project-fixture',?2,'stopped',?3,?3,?3,'Archived chat','codex','missing-fixture-agent')",
            [
                ARCHIVED_SESSION,
                fixture.directory.as_path().to_str().unwrap(),
                STAMP,
            ],
        )
        .unwrap();
    }
    if case.running {
        fixture.start_with_path(!help && case.args.first().copied() == Some("worktree"));
    }
    let mut result = String::new();
    record(&mut result, &fixture, &case.args, case.inside, case.running);
    result
}

fn golden_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/goldens/cli.txt")
}

fn platform() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else {
        "unix"
    }
}

fn check_cases(selected: Vec<Case>) {
    // The manifest/update test is the only writer, including under nextest's separate processes.
    if std::env::var_os("UPDATE_RUNNER_GOLDENS").is_some() {
        return;
    }
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let expected = select_platform(&std::fs::read_to_string(golden_path()).unwrap(), platform());
    let all = golden_cases();
    assert_manifest(&expected, &all);
    let expected = blocks(&expected);
    for case in selected {
        let index = all.iter().position(|candidate| *candidate == case).unwrap();
        assert_eq!(render_case(&case), expected[index], "{}", heading(&case));
    }
}

fn visible_help_cases(fixture: &Fixture, args: Vec<String>) -> Vec<Vec<String>> {
    let output = fixture.command(false).args(&args).output().unwrap();
    assert!(output.status.success(), "help failed for {args:?}");
    let text = std::str::from_utf8(&output.stdout).unwrap();
    let command = regex::Regex::new(r"^  ([a-z][a-z0-9-]*)(?:\s|$)").unwrap();
    let mut cases = vec![args.clone()];
    for line in text
        .lines()
        .skip_while(|line| *line != "Commands:")
        .skip(1)
        .take_while(|line| line.is_empty() || line.starts_with(' '))
    {
        if let Some(captures) = command.captures(line) {
            let mut child = args[..args.len() - 1].to_vec();
            child.extend([captures[1].to_owned(), "--help".to_owned()]);
            cases.extend(visible_help_cases(fixture, child));
        }
    }
    cases
}

fn assert_help_coverage(visible: &[Vec<String>], cases: &[Case]) {
    for args in visible {
        assert!(
            cases.iter().any(|case| case.args == *args),
            "missing help golden: runner {}",
            args.join(" ")
        );
    }
}

#[test]
fn mission_answer_reads_its_note_from_stdin() {
    let mut fixture = Fixture::new();
    fixture.start();
    let ask = fixture
        .command(false)
        .args([
            "ask",
            "Proceed?",
            "--mission",
            "mission-running",
            "--as",
            "coder",
            "-q",
        ])
        .output()
        .unwrap();
    assert!(
        ask.status.success(),
        "{}",
        String::from_utf8_lossy(&ask.stderr)
    );
    let id = std::str::from_utf8(&ask.stdout).unwrap().trim();
    assert!(!id.is_empty());
    let mut child = fixture
        .command(false)
        .args([
            "mission",
            "answer",
            "mission-running",
            id,
            "yes",
            "--note-file",
            "-",
            "--json",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"Only on Friday\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let event: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(event["payload"]["note"], "Only on Friday");
    assert_eq!(event["type"], "respond");
    assert_eq!(event["payload"]["question_id"], id);
    let feed = fixture
        .command(false)
        .args(["mission", "feed", "mission-running"])
        .output()
        .unwrap();
    assert!(
        feed.status.success(),
        "{}",
        String::from_utf8_lossy(&feed.stderr)
    );
    let text = std::str::from_utf8(&feed.stdout).unwrap();
    assert_eq!(text.matches("Proceed?").count(), 1, "{text}");
    assert_eq!(text.matches("yes — Only on Friday").count(), 1, "{text}");
}

#[test]
fn help_goldens_cover_every_visible_command() {
    let fixture = Fixture::for_help();
    let visible = visible_help_cases(&fixture, vec!["--help".to_owned()]);
    assert!(visible.contains(&vec!["ask".to_owned(), "--help".to_owned()]));
    assert!(visible.contains(&vec![
        "mission".to_owned(),
        "start".to_owned(),
        "--help".to_owned()
    ]));
    assert_help_coverage(&visible, &help_cases());
}

#[test]
fn help_coverage_rejects_missing_commands() {
    for args in [vec!["ask", "--help"], vec!["mission", "start", "--help"]] {
        let visible = vec![args.iter().map(|arg| (*arg).to_owned()).collect()];
        let mut cases = help_cases();
        cases.retain(|case| case.args != args);
        assert!(std::panic::catch_unwind(|| assert_help_coverage(&visible, &cases)).is_err());
    }
}

#[test]
fn built_cli_goldens_manifest_and_update() {
    let cases = golden_cases();
    let golden = golden_path();
    if std::env::var_os("UPDATE_RUNNER_GOLDENS").is_some() {
        let mut result = format!("{HEADER}# platform {}\n", platform());
        for (index, case) in cases.iter().enumerate() {
            if index == 2 {
                result.push_str("# platform all\n");
            }
            result.push_str(&render_case(case));
        }
        let previous = std::fs::read_to_string(&golden).unwrap_or_default();
        let other = if cfg!(windows) { "unix" } else { "windows" };
        let marker = format!("# platform {other}\n");
        let other_section = previous
            .split_once(&marker)
            .map(|(_, rest)| rest.split("# platform ").next().unwrap())
            .unwrap_or("");
        let updated = result.replacen(
            "# platform all\n",
            &format!("{marker}{other_section}# platform all\n"),
            1,
        );
        std::fs::write(&golden, updated).unwrap();
    }
    let expected = std::fs::read_to_string(golden).unwrap();
    assert!(expected.starts_with(HEADER));
    assert_manifest(&select_platform(&expected, platform()), &cases);
}

#[test]
fn golden_manifest_rejects_missing_and_reordered_cases() {
    let cases = offline_cases();
    let blocks = cases
        .iter()
        .map(|case| format!("{}\nexit 0\n\n", heading(case)))
        .collect::<String>();
    let expected = format!("{HEADER}{blocks}");
    assert_manifest(&expected, &cases);
    assert!(std::panic::catch_unwind(|| assert_manifest(&expected, &cases[1..])).is_err());
    let mut reordered = cases;
    reordered.swap(0, 1);
    assert!(std::panic::catch_unwind(|| assert_manifest(&expected, &reordered)).is_err());
}

fn select_platform(text: &str, platform: &str) -> String {
    let mut include = true;
    let selected: String = text
        .split_inclusive('\n')
        .filter(|line| {
            if let Some(selected) = line.strip_prefix("# platform ") {
                include = selected.trim() == "all" || selected.trim() == platform;
                false
            } else {
                include
            }
        })
        .collect();
    // Linux has an actionable systemd remedy; the common command/output corpus stays shared.
    #[cfg(target_os = "linux")]
    let selected = selected.replace(
        "Runner is not running. Open Runner and retry.",
        runner_cli::client::NOT_RUNNING_MESSAGE,
    );
    selected
}

#[test]
fn normalization_preserves_fixed_offsets_and_non_build_hashes() {
    let fixture = Fixture::new();
    let hash = "a".repeat(64);
    let original =
        format!(r#"{{"pid":692,"next_offset":692,"exe_sha256":"{hash}","sha256":"{hash}"}}"#);
    assert_eq!(
        fixture.normalize(&original),
        format!(
            r#"{{"pid":<PID>,"next_offset":692,"exe_sha256":"<EXE_SHA256>","sha256":"{hash}"}}"#
        )
    );
    assert_eq!(
        fixture.normalize(&format!(
            "pid         692\nexe_sha256  {hash}\nnext_offset  692\n"
        )),
        "pid         <PID>\nexe_sha256  <EXE_SHA256>\nnext_offset  692\n"
    );
}

#[test]
fn remote_revoke_unknown_fingerprint_reports_refusal_and_exits_one() {
    let mut fixture = Fixture::new();
    fixture.start();
    for inside in [false, true] {
        let output = fixture
            .command(inside)
            .args(["remote", "revoke", "typo"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert_eq!(
            String::from_utf8(output.stderr).unwrap().trim(),
            "No paired device has fingerprint typo."
        );
    }
    assert!(!fixture.data.join("remote-trust.json").exists());
}

#[test]
fn built_follower_receives_appends_and_reports_disconnect_with_its_last_cursor() {
    use runner_core::event_log::EventLog;
    use runner_core::model::{EventDraft, SignalType};
    use std::io::BufRead;

    struct Follower(Child);
    impl Drop for Follower {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    for flag in ["--watch", "--follow"] {
        let mut fixture = Fixture::new();
        fixture.start();
        let mut follower = Follower(
            fixture
                .command(false)
                .args([
                    "mission",
                    "feed",
                    "mission-running",
                    flag,
                    "--json",
                    "--oldest-first",
                ])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let stdout = follower.0.stdout.take().unwrap();
        let (sender, lines) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            for line in std::io::BufReader::new(stdout).lines() {
                if sender.send(line).is_err() {
                    return;
                }
            }
        });
        let first: serde_json::Value = serde_json::from_str(
            &lines
                .recv_timeout(Duration::from_secs(10))
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(first["id"], EVENTS[1]);
        let mission_dir = fixture
            .data
            .join("crews")
            .join(CREW)
            .join("missions/mission-running");
        let log = EventLog::open(&mission_dir).unwrap();
        let appended = log
            .append(EventDraft::signal(
                Some(CREW),
                "mission-running",
                "human",
                SignalType::new("fixture_event"),
                serde_json::json!({"text": "pushed fixture message"}),
            ))
            .unwrap();
        let second: serde_json::Value =
            serde_json::from_str(&lines.recv_timeout(Duration::from_secs(5)).unwrap().unwrap())
                .unwrap();
        assert_eq!(second["id"], appended.id);
        assert_eq!(second["payload"]["text"], "pushed fixture message");
        let cursor = log
            .read_from_lossy(0)
            .unwrap()
            .0
            .iter()
            .find(|entry| entry.event.id == appended.id)
            .unwrap()
            .next_offset;
        assert_eq!(second["next_offset"], cursor);
        assert!(cursor > first["next_offset"].as_u64().unwrap());
        fixture.child.as_mut().unwrap().kill().unwrap();
        fixture.child.as_mut().unwrap().wait().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            if let Some(status) = follower.0.try_wait().unwrap() {
                break status;
            }
            assert!(
                Instant::now() < deadline,
                "{flag}: follower did not report daemon disconnect"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(status.code(), Some(3), "{flag}");
        let mut stderr = String::new();
        follower
            .0
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut stderr)
            .unwrap();
        assert!(
            stderr.contains("watch ended: Runner is not running"),
            "{flag}: {stderr}"
        );
        assert!(
            stderr.contains(&format!("--since {cursor} --oldest-first --watch --json")),
            "{flag}: {stderr}"
        );
        reader.join().unwrap();
        assert!(
            lines.try_iter().next().is_none(),
            "{flag}: duplicate event after the initial drain"
        );
    }
}

#[test]
fn built_mission_wait_isolates_concurrent_missions_and_handles_timeout_and_disconnect() {
    use runner_core::protocol::{wire, Request};
    use std::collections::{HashMap, HashSet};
    use std::sync::{mpsc, Arc, Mutex};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    struct ChildGuard(Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    async fn read_frame(
        reader: &mut (impl tokio::io::AsyncRead + Unpin),
    ) -> std::io::Result<wire::Frame> {
        let mut header = [0u8; 4];
        reader.read_exact(&mut header).await?;
        let len = u32::from_le_bytes(header) as usize;
        if !(1..=wire::MAX_FRAME).contains(&len) {
            return Err(wire::invalid("invalid frame length"));
        }
        let mut bytes = vec![0u8; len];
        reader.read_exact(&mut bytes).await?;
        Ok(wire::Frame {
            kind: bytes[0],
            payload: bytes[1..].to_vec(),
        })
    }

    async fn write_frame(
        writer: &mut (impl tokio::io::AsyncWrite + Unpin),
        frame: &wire::Frame,
    ) -> std::io::Result<()> {
        writer.write_all(&frame.encode()?).await?;
        writer.flush().await
    }

    #[cfg(unix)]
    async fn connect_upstream(endpoint: &IpcEndpoint) -> std::io::Result<tokio::net::UnixStream> {
        tokio::net::UnixStream::connect(&endpoint.0).await
    }

    #[cfg(windows)]
    async fn connect_upstream(
        endpoint: &IpcEndpoint,
    ) -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match tokio::net::windows::named_pipe::ClientOptions::new().open(&endpoint.0) {
                Ok(client) => return Ok(client),
                Err(error) if error.raw_os_error() == Some(231) && Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(error) => return Err(error),
            }
        }
    }

    struct WaitObserverProxy {
        #[cfg(windows)]
        endpoint: IpcEndpoint,
        status_replied: mpsc::Receiver<String>,
        stop: Option<tokio::sync::oneshot::Sender<()>>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl WaitObserverProxy {
        fn start(proxy_endpoint: IpcEndpoint, upstream: IpcEndpoint) -> Self {
            let (tx, rx) = mpsc::channel();
            let (ready_tx, ready_rx) = mpsc::channel();
            let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
            let bind_endpoint = proxy_endpoint.clone();
            let thread = std::thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                runtime.block_on(async move {
                    let mut listener = runner_daemon::ipc::IpcListener::bind(&bind_endpoint)
                        .expect("bind wait observer proxy");
                    ready_tx.send(()).unwrap();
                    let mut tasks = Vec::new();
                    loop {
                        let accepted = tokio::select! {
                            _ = &mut stop_rx => break,
                            accepted = listener.accept() => accepted,
                        };
                        let Ok(client_stream) = accepted else {
                            break;
                        };
                        let upstream = upstream.clone();
                        let tx = tx.clone();
                        tasks.push(tokio::spawn(async move {
                            let Ok(daemon_stream) = connect_upstream(&upstream).await else {
                                return;
                            };
                            let (mut client_read, mut client_write) = client_stream.into_split();
                            let (mut daemon_read, mut daemon_write) =
                                tokio::io::split(daemon_stream);
                            let pending = Arc::new(Mutex::new(HashMap::<u64, String>::new()));
                            let pending_req = pending.clone();
                            let client_to_daemon = async move {
                                while let Ok(frame) = read_frame(&mut client_read).await {
                                    if frame.kind == wire::REQUEST {
                                        if let Ok(call) = frame.decode::<wire::Call>() {
                                            if let Request::mission_status { id } = call.request {
                                                pending_req.lock().unwrap().insert(call.id, id);
                                            }
                                        }
                                    }
                                    if write_frame(&mut daemon_write, &frame).await.is_err() {
                                        break;
                                    }
                                }
                            };
                            let daemon_to_client = async move {
                                while let Ok(frame) = read_frame(&mut daemon_read).await {
                                    if write_frame(&mut client_write, &frame).await.is_err() {
                                        break;
                                    }
                                    if frame.kind == wire::RESPONSE {
                                        if let Ok(reply) = frame.decode::<wire::Reply>() {
                                            if let Some(mission_id) =
                                                pending.lock().unwrap().remove(&reply.id)
                                            {
                                                let _ = tx.send(mission_id);
                                            }
                                        }
                                    }
                                }
                            };
                            tokio::select! {
                                _ = client_to_daemon => {}
                                _ = daemon_to_client => {}
                            }
                        }));
                    }
                    for task in tasks {
                        task.abort();
                    }
                });
            });
            ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            Self {
                #[cfg(windows)]
                endpoint: proxy_endpoint,
                status_replied: rx,
                stop: Some(stop_tx),
                thread: Some(thread),
            }
        }
    }

    impl Drop for WaitObserverProxy {
        fn drop(&mut self) {
            if let Some(stop) = self.stop.take() {
                let _ = stop.send(());
            }
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn wait_exit(child: &mut Child, timeout: Duration, label: &str) -> std::process::ExitStatus {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline, "{label} did not exit in time");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn read_output(child: &mut Child) -> (String, String) {
        let mut stdout = String::new();
        let mut stderr = String::new();
        child
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut stdout)
            .unwrap();
        child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut stderr)
            .unwrap();
        (stdout, stderr)
    }

    let mut fixture = Fixture::new();

    // Invalid and overflowing timeouts fail with usage exit 2 BEFORE connecting
    // (must not exit 3 against an absent daemon).
    for invalid_timeout in ["0s", "18446744073709551615s"] {
        let invalid = fixture
            .command(false)
            .args([
                "mission",
                "wait",
                "mission-running",
                "--timeout",
                invalid_timeout,
            ])
            .output()
            .unwrap();
        assert_eq!(invalid.status.code(), Some(2), "{invalid_timeout}");
        assert!(invalid.stdout.is_empty(), "{invalid_timeout}");
        assert!(!invalid.stderr.is_empty(), "{invalid_timeout}");
    }

    fixture.start();

    // Missing syntactically valid full ULID exits 1; missing/invalid/ambiguous prefix exits 2.
    let missing_full = fixture
        .command(false)
        .args(["mission", "wait", "01K5ZCJNP00000000000000999"])
        .output()
        .unwrap();
    assert_eq!(
        missing_full.status.code(),
        Some(1),
        "stderr: {}",
        String::from_utf8_lossy(&missing_full.stderr)
    );
    assert!(missing_full.stdout.is_empty());

    for usage_target in ["missing", "mission-"] {
        let bad = fixture
            .command(false)
            .args(["mission", "wait", usage_target])
            .output()
            .unwrap();
        assert_eq!(
            bad.status.code(),
            Some(2),
            "{usage_target}: {}",
            String::from_utf8_lossy(&bad.stderr)
        );
        assert!(bad.stdout.is_empty());
    }

    #[cfg(unix)]
    let proxy_home = fixture.directory.join("p");
    #[cfg(target_os = "macos")]
    let proxy_data = proxy_home.join("Library/Application Support/com.wycstudios.runner-dev");
    #[cfg(all(unix, not(target_os = "macos")))]
    let proxy_data = proxy_home.join(".local/share/com.wycstudios.runner-dev");
    #[cfg(unix)]
    let proxy_endpoint = {
        std::fs::create_dir_all(&proxy_data).unwrap();
        IpcEndpoint(proxy_data.join("runnerd.sock"))
    };
    #[cfg(windows)]
    let proxy_endpoint = {
        let key = fixture._root.path().file_name().unwrap().to_string_lossy();
        IpcEndpoint(format!(r"\\.\pipe\runnerd-wait-proxy-{key}").into())
    };
    let proxy = WaitObserverProxy::start(proxy_endpoint, fixture.endpoint.clone());
    let proxy_command = || {
        let mut cmd = fixture.command(false);
        #[cfg(unix)]
        cmd.env("HOME", &proxy_home)
            .env("XDG_DATA_HOME", proxy_home.join(".local/share"));
        #[cfg(windows)]
        cmd.env("RUNNER_TEST_DAEMON_ENDPOINT", &proxy.endpoint.0);
        cmd
    };

    let start_empty = |title: &str| {
        let out = fixture
            .command(false)
            .args(["mission", "start", "--title", title, "-q"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "start {title}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };

    let mission_a = start_empty("Wait mission A");
    let mission_b = start_empty("Wait mission B");
    let mission_c = start_empty("Wait mission C");

    // Structured timeout output on a working mission exits 13 with a single JSON snapshot and empty stderr.
    let timed_out = fixture
        .command(false)
        .args([
            "mission",
            "wait",
            &mission_a,
            "--timeout",
            "150ms",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(
        timed_out.status.code(),
        Some(13),
        "stderr: {}",
        String::from_utf8_lossy(&timed_out.stderr)
    );
    assert!(
        timed_out.stderr.is_empty(),
        "stderr: {}",
        String::from_utf8_lossy(&timed_out.stderr)
    );
    let timed_out_stdout = String::from_utf8(timed_out.stdout).unwrap();
    assert_eq!(timed_out_stdout.lines().count(), 1, "{timed_out_stdout}");
    let timed_out_json: serde_json::Value = serde_json::from_str(&timed_out_stdout).unwrap();
    assert_eq!(timed_out_json["mission"]["id"], mission_a);
    assert_eq!(timed_out_json["phase"], "working");

    // Use a unique prefix for mission_a to prove prefix resolution end-to-end.
    let prefix_len = mission_a
        .char_indices()
        .find_map(|(i, _)| {
            let prefix = &mission_a[..=i];
            (!mission_b.starts_with(prefix) && !mission_c.starts_with(prefix)).then_some(i + 1)
        })
        .unwrap_or(mission_a.len());
    let prefix_a = &mission_a[..prefix_len.max(8).min(mission_a.len())];

    let mut wait_a = ChildGuard(
        proxy_command()
            .args(["mission", "wait", prefix_a, "--json"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut wait_b = ChildGuard(
        proxy_command()
            .args(["mission", "wait", &mission_b, "-q"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut wait_c = ChildGuard(
        proxy_command()
            .args(["mission", "wait", &mission_c, "--json"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );

    // Readiness barrier: wait until the proxy has delivered each waiter's initial mission_status reply.
    let mut ready = HashSet::new();
    while ready.len() < 3 {
        let mission_id = proxy
            .status_replied
            .recv_timeout(Duration::from_secs(10))
            .unwrap();
        if mission_id == mission_a || mission_id == mission_b || mission_id == mission_c {
            ready.insert(mission_id);
        }
    }
    assert!(wait_a.0.try_wait().unwrap().is_none());
    assert!(wait_b.0.try_wait().unwrap().is_none());
    assert!(wait_c.0.try_wait().unwrap().is_none());

    // Transition mission_a to Needs you via an in-mission ask event; wait_a must exit 10
    // while wait_b and wait_c stay blocked.
    let mission_a_dir = runner_core::event_log::mission_dir(&fixture.data, None, &mission_a);
    let log_a = runner_core::event_log::EventLog::open(&mission_a_dir).unwrap();
    log_a
        .append(runner_core::EventDraft::signal(
            None,
            &mission_a,
            "human",
            runner_core::SignalKind::RoleJoined,
            serde_json::json!({"handle":"coder"}),
        ))
        .unwrap();
    log_a
        .append(runner_core::model::EventDraft::signal(
            None,
            &mission_a,
            "coder",
            runner_core::SignalKind::Ask,
            serde_json::json!({"prompt": "Ship?", "choices": ["yes", "no"]}),
        ))
        .unwrap();

    let status_a = wait_exit(&mut wait_a.0, Duration::from_secs(5), "wait_a");
    let (stdout_a, stderr_a) = read_output(&mut wait_a.0);
    assert_eq!(status_a.code(), Some(10), "stderr: {stderr_a}");
    assert!(stderr_a.is_empty(), "unexpected stderr: {stderr_a}");
    assert_eq!(
        stdout_a.lines().count(),
        1,
        "expected single JSON line: {stdout_a}"
    );
    let json_a: serde_json::Value = serde_json::from_str(&stdout_a).unwrap();
    assert_eq!(json_a["mission"]["id"], mission_a);
    assert_eq!(json_a["phase"], "needs_you");
    assert_eq!(json_a["pending_ask_count"], 1);
    assert!(wait_b.0.try_wait().unwrap().is_none());
    assert!(wait_c.0.try_wait().unwrap().is_none());

    // Archive mission_b; wait_b must exit 12 with quiet mission ID output while wait_c stays blocked.
    let archive = fixture
        .command(false)
        .args(["mission", "archive", &mission_b])
        .output()
        .unwrap();
    assert!(
        archive.status.success(),
        "archive: {}",
        String::from_utf8_lossy(&archive.stderr)
    );
    let status_b = wait_exit(&mut wait_b.0, Duration::from_secs(5), "wait_b");
    let (stdout_b, stderr_b) = read_output(&mut wait_b.0);
    assert_eq!(status_b.code(), Some(12), "stderr: {stderr_b}");
    assert!(stderr_b.is_empty(), "unexpected stderr: {stderr_b}");
    assert_eq!(stdout_b.trim(), mission_b);

    // Waiting on an already-archived mission returns immediately with exit 12 and plain output.
    let immediate = fixture
        .command(false)
        .args(["mission", "wait", &mission_b])
        .output()
        .unwrap();
    assert_eq!(
        immediate.status.code(),
        Some(12),
        "stderr: {}",
        String::from_utf8_lossy(&immediate.stderr)
    );
    assert!(immediate.stderr.is_empty());
    let immediate_stdout = String::from_utf8(immediate.stdout).unwrap();
    assert!(immediate_stdout.contains(&mission_b), "{immediate_stdout}");
    assert!(immediate_stdout.contains("STATE"), "{immediate_stdout}");

    assert!(wait_c.0.try_wait().unwrap().is_none());

    // Kill runnerd mid-wait; wait_c (already subscribed via barrier) must exit 3 with empty stdout.
    fixture.child.as_mut().unwrap().kill().unwrap();
    fixture.child.as_mut().unwrap().wait().unwrap();
    let status_c = wait_exit(&mut wait_c.0, Duration::from_secs(5), "wait_c");
    let (stdout_c, stderr_c) = read_output(&mut wait_c.0);
    assert_eq!(status_c.code(), Some(3), "stderr: {stderr_c}");
    assert!(stdout_c.is_empty(), "unexpected stdout: {stdout_c}");
    assert!(stderr_c.contains("Runner is not running"), "{stderr_c}");
}

#[cfg(unix)]
#[test]
fn built_mission_wait_sigint_during_handshake_exits_130() {
    use std::os::unix::net::UnixListener;
    use std::sync::mpsc;

    struct ChildGuard(Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let fixture = Fixture::for_help();
    let listener = UnixListener::bind(&fixture.endpoint.0).unwrap();
    let (accepted_tx, accepted_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let server = std::thread::spawn(move || {
        let (_stream, _) = listener.accept().unwrap();
        let _ = accepted_tx.send(());
        let _ = release_rx.recv_timeout(Duration::from_secs(10));
    });

    let mut child = ChildGuard(
        fixture
            .command(false)
            .args(["mission", "wait", ARCHIVED])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );

    accepted_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("CLI did not connect to stalled handshake socket");
    let rc = unsafe { libc::kill(child.0.id() as libc::pid_t, libc::SIGINT) };
    assert_eq!(rc, 0, "failed to send SIGINT");

    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "mission wait did not exit on SIGINT"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    let _ = release_tx.send(());
    server.join().unwrap();

    let mut stdout = String::new();
    let mut stderr = String::new();
    child
        .0
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut stdout)
        .unwrap();
    child
        .0
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert_eq!(status.code(), Some(130), "stderr: {stderr}");
    assert!(stdout.is_empty(), "unexpected stdout: {stdout}");
    assert!(
        stderr.contains("runner mission wait: interrupted"),
        "{stderr}"
    );
}

#[test]
fn session_show_text_and_json_keep_launch_values_after_role_edit() {
    const MISSION_SESSION: &str = "01M4R000000000000000000000";
    let mut fixture = Fixture::new();
    {
        let pool = runner_daemon::db::open_fixture_pool(&fixture.data.join("runner.db")).unwrap();
        let conn = pool.get().unwrap();
        conn.execute("UPDATE roles SET runtime = 'pi', command = 'edited-command', model = 'edited-model', effort = 'max', runtime_options_json = NULL WHERE id = 'role-coder'", []).unwrap();
        conn.execute(
            "UPDATE sessions SET id = ?1 WHERE id = 'session-mission'",
            [MISSION_SESSION],
        )
        .unwrap();
        for id in [SESSION, MISSION_SESSION] {
            let mut definition = runner_daemon::repo::session::get_row(&conn, id)
                .unwrap()
                .unwrap()
                .launch_definition
                .unwrap();
            definition
                .env
                .insert("API_KEY".into(), "SECRET_878_SENTINEL".into());
            runner_daemon::repo::session::set_launch(&conn, id, "codex", &definition).unwrap();
        }
    }
    fixture.start();
    for id in [SESSION, MISSION_SESSION] {
        let text = fixture
            .command(false)
            .args(["session", "show", id])
            .output()
            .unwrap();
        assert!(
            text.status.success(),
            "{id}: {}",
            String::from_utf8_lossy(&text.stderr)
        );
        let text = String::from_utf8(text.stdout).unwrap();
        for expected in ["missing-fixture-agent", "fixture-model", "high", "fast"] {
            assert!(text.contains(expected), "{text}");
        }
        assert!(!text.contains("edited"));
        let output = fixture
            .command(false)
            .args(["session", "show", id, "--json"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{id}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(json["session_id"], id);
        assert_eq!(json["runtime"], "codex");
        assert_eq!(json["command"], "missing-fixture-agent");
        assert_eq!(json["model"], "fixture-model");
        assert_eq!(json["effort"], "high");
        assert_eq!(json["speed"], "fast");
        assert_eq!(json["lifecycle"], "stopped");
        assert_eq!(json["agent_status"]["lifecycle"], "stopped");
        assert_eq!(
            json["execution_target"],
            serde_json::json!({"type": "native"})
        );
        assert!(json.get("launch_definition").is_none());
        assert!(json.get("launch_definition_json").is_none());
        assert!(!String::from_utf8(output.stdout)
            .unwrap()
            .contains("SECRET_878_SENTINEL"));
    }
}

#[test]
fn session_archive_with_missions_succeeds_with_empty_list_when_no_unarchived_linked_missions_exist()
{
    let mut fixture = Fixture::new();
    {
        let pool = runner_daemon::db::open_fixture_pool(&fixture.data.join("runner.db")).unwrap();
        let conn = pool.get().unwrap();
        conn.execute(
            "UPDATE missions SET linked_session_id = ?1, archived_at = ?2 WHERE id = 'mission-running'",
            [SESSION, STAMP],
        )
        .unwrap();
    }
    fixture.start();
    let output = fixture
        .command(false)
        .args(["session", "archive", "--with-missions", SESSION, "--json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["session_id"], SESSION);
    assert_eq!(json["archived_mission_ids"], serde_json::json!([]));
}

#[test]
fn cross_mission_writes_are_refused_by_built_cli_with_title_and_offline_id_fallback() {
    use runner_core::event_log::EventLog;
    use runner_core::model::EventKind;

    let mut fixture = Fixture::new();
    let other_log = fixture
        .data
        .join("crews")
        .join(CREW)
        .join("missions/mission-running/events.ndjson");
    let before_other = std::fs::read_to_string(&other_log).unwrap();
    let before_own = std::fs::read_to_string(&fixture.log).unwrap();
    let own_event_log = EventLog::open(fixture.log.parent().unwrap()).unwrap();
    let other_event_log = EventLog::open(other_log.parent().unwrap()).unwrap();
    let before_own_count = own_event_log.read_from(0).unwrap().len();
    let before_other_count = other_event_log.read_from(0).unwrap().len();

    let cases: &[(&[&str], &str, &str)] = &[
        (
            &["msg", "post", "hello", "--mission", "mission-running"],
            "runner msg post",
            "posting to another mission isn't allowed",
        ),
        (
            &[
                "msg",
                "post",
                "hello",
                "--mission",
                "mission-running",
                "--as",
                "coder",
            ],
            "runner msg post",
            "posting to another mission isn't allowed",
        ),
        (
            &["ask", "Ship?", "--mission", "mission-running"],
            "runner ask",
            "asking in another mission isn't allowed",
        ),
        (
            &[
                "ask",
                "--human",
                "Ship?",
                "--choices",
                "yes,no",
                "--mission",
                "mission-running",
                "--as",
                "coder",
            ],
            "runner ask",
            "asking in another mission isn't allowed",
        ),
    ];

    // Daemon not running: remove SSH_CONNECTION so local autostart would run if the refusal path
    // fell through to SocketClient::connect, then verify exit 2, ID fallback, and no daemon start.
    for &(args, command, action) in cases {
        let output = fixture
            .command(true)
            .env_remove("SSH_CONNECTION")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "offline {args:?}");
        assert!(output.stdout.is_empty(), "offline {args:?}");
        assert_eq!(
            String::from_utf8(output.stderr).unwrap().trim(),
            format!("{command}: you're in mission {MISSION}; {action} — ask the person"),
            "offline {args:?}"
        );
    }
    assert_eq!(std::fs::read_to_string(&other_log).unwrap(), before_other);
    assert_eq!(std::fs::read_to_string(&fixture.log).unwrap(), before_own);
    assert!(
        matches!(
            SocketTransport::connect(&fixture.endpoint, hello()),
            Err(ConnectError::NotRunning)
        ),
        "refused cross-mission writes must not start the daemon"
    );
    #[cfg(unix)]
    assert!(
        !fixture.endpoint.0.exists(),
        "refused cross-mission writes must not create the daemon socket"
    );

    // Daemon running: resolves the caller's mission title, refuses with exit 2, and leaves other log untouched.
    fixture.start();
    for &(args, command, action) in cases {
        let output = fixture.command(true).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "online {args:?}");
        assert!(output.stdout.is_empty(), "online {args:?}");
        assert_eq!(
            String::from_utf8(output.stderr).unwrap().trim(),
            format!("{command}: you're in mission \"Fixture mission\"; {action} — ask the person"),
            "online {args:?}"
        );
    }
    assert_eq!(std::fs::read_to_string(&other_log).unwrap(), before_other);
    assert_eq!(std::fs::read_to_string(&fixture.log).unwrap(), before_own);

    // Own mission prefix still takes the local path; off-bus writes to mission-running still succeed.
    let own = fixture
        .command(true)
        .args(["msg", "post", "own-mission-ok", "--mission", "mission-f"])
        .output()
        .unwrap();
    assert!(
        own.status.success(),
        "own prefix failed: {}",
        String::from_utf8_lossy(&own.stderr)
    );
    let own_events = own_event_log.read_from(0).unwrap();
    assert_eq!(own_events.len(), before_own_count + 1);
    let own_appended = &own_events.last().unwrap().event;
    assert_eq!(own_appended.kind, EventKind::Message);
    assert_eq!(own_appended.from, "coder");
    assert_eq!(own_appended.payload["text"], "own-mission-ok");

    let off_bus = fixture
        .command(false)
        .args(["msg", "post", "from-person", "--mission", "mission-running"])
        .output()
        .unwrap();
    assert!(
        off_bus.status.success(),
        "off-bus post failed: {}",
        String::from_utf8_lossy(&off_bus.stderr)
    );
    let other_events = other_event_log.read_from(0).unwrap();
    assert_eq!(other_events.len(), before_other_count + 1);
    let other_appended = &other_events.last().unwrap().event;
    assert_eq!(other_appended.kind, EventKind::Message);
    assert_eq!(other_appended.from, "human");
    assert_eq!(other_appended.payload["text"], "from-person");
}

#[test]
fn mission_attachments_match_direct_and_daemon_posts() {
    use runner_core::attachments::{items, test_png};
    use runner_core::event_log::{mission_dir, EventLog};

    let mut fixture = Fixture::new();
    let mission = "mission-running";
    let root = mission_dir(&fixture.data, Some(CREW), mission);
    let log = EventLog::open(&root).unwrap();
    std::fs::copy(
        fixture.log.parent().unwrap().join("roster.json"),
        root.join("roster.json"),
    )
    .unwrap();
    let png = "测试 shot.png";
    let file = "window state.log";
    std::fs::write(fixture.directory.join(png), test_png()).unwrap();
    std::fs::write(fixture.directory.join(file), "first").unwrap();
    fixture.start();
    let mut payloads = Vec::new();
    for inside in [true, false] {
        let mut command = fixture.command(inside);
        if inside {
            command
                .env("RUNNER_MISSION_ID", mission)
                .env("RUNNER_EVENT_LOG", log.path());
        }
        command.args([
            "msg", "post", "--file", file, "--image", png, "--to", "reviewer", "--file", png,
        ]);
        if !inside {
            command.args(["--mission", mission, "--as", "coder"]);
        }
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let events = log.read_from(0).unwrap();
        let event = &events
            .iter()
            .rev()
            .find(|e| e.event.kind == runner_core::EventKind::Message)
            .unwrap()
            .event;
        assert_eq!(event.from, "coder");
        assert_eq!(event.recipients(), &["reviewer"]);
        assert_eq!(event.payload["text"], "");
        let entries: Vec<_> = items(&event.payload).collect();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].name(), file);
        assert_eq!(entries[1].name(), png);
        assert_eq!(entries[2].name(), png);
        let mut payload = event.payload.clone();
        for i in [1, 2] {
            let saved = entries[i].path(&root).unwrap();
            assert_eq!(std::fs::read(saved).unwrap(), test_png());
            payload["attachments"][i]["path"] = "snapshot".into();
        }
        payloads.push(payload);
    }
    assert_eq!(payloads[0], payloads[1]);
    std::fs::remove_file(fixture.directory.join(file)).unwrap();
    let output = fixture
        .command(true)
        .current_dir(&fixture.home)
        .env("RUNNER_MISSION_ID", mission)
        .env("RUNNER_HANDLE", "reviewer")
        .env("RUNNER_EVENT_LOG", log.path())
        .args(["msg", "read", "--from", "coder"])
        .output()
        .unwrap();
    let read = String::from_utf8(output.stdout).unwrap();
    assert!(read.contains("window state.log [missing]"), "{read}");
    assert!(read.contains(" (3×2)\n  id:"), "{read}");
    assert!(
        read.contains(root.join("attachments").to_str().unwrap()),
        "{read}"
    );
    let rejected = fixture
        .command(false)
        .args([
            "msg",
            "post",
            "--mission",
            mission,
            "--image",
            png,
            "--file",
            file,
            "invalid",
        ])
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    assert_eq!(
        log.read_from(0)
            .unwrap()
            .iter()
            .filter(|e| e.event.kind == runner_core::EventKind::Message)
            .count(),
        2
    );
}

#[test]
fn session_show_without_argument_uses_session_env_and_refuses_off_bus() {
    let mut fixture = Fixture::new();

    // Off-bus without RUNNER_SESSION_ID: exit 2 before contacting the daemon.
    let offline = fixture
        .command(false)
        .args(["session", "show"])
        .output()
        .unwrap();
    assert_eq!(offline.status.code(), Some(2));
    assert!(
        String::from_utf8(offline.stderr)
            .unwrap()
            .contains("session reference"),
        "expected usage error"
    );

    // Inside a session: resolves RUNNER_SESSION_ID and reports the live project.
    fixture.start();
    let human = fixture
        .command(false)
        .env("RUNNER_SESSION_ID", SESSION)
        .args(["session", "show"])
        .output()
        .unwrap();
    assert!(
        human.status.success(),
        "{}",
        String::from_utf8_lossy(&human.stderr)
    );
    let stdout = String::from_utf8(human.stdout).unwrap();
    assert!(
        stdout.lines().any(|line| line == "PROJECT  Runner"),
        "missing PROJECT line in:\n{stdout}"
    );

    // Implicit RUNNER_SESSION_ID must match strictly as an exact ID, never as a prefix.
    let prefix_env = fixture
        .command(false)
        .env("RUNNER_SESSION_ID", &SESSION[..8])
        .args(["session", "show"])
        .output()
        .unwrap();
    assert_eq!(prefix_env.status.code(), Some(2));

    let json_out = fixture
        .command(false)
        .env("RUNNER_SESSION_ID", SESSION)
        .args(["session", "show", "--json"])
        .output()
        .unwrap();
    assert!(
        json_out.status.success(),
        "{}",
        String::from_utf8_lossy(&json_out.stderr)
    );
    let parsed: serde_json::Value = serde_json::from_slice(&json_out.stdout).unwrap();
    assert_eq!(parsed["session_id"], SESSION);
    assert_eq!(parsed["project_id"], "project-fixture");
    assert_eq!(parsed["project_name"], "Runner");
}

#[cfg(unix)]
#[test]
fn built_cli_checked_write_lost_reply_and_refused_errors_keep_stdout_empty_and_exit_one() {
    use runner_core::protocol::{wire, Request, Response, SessionOpError, SessionTarget};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let fixture = Fixture::new();
    let listener = std::os::unix::net::UnixListener::bind(&fixture.endpoint.0).unwrap();
    let writes_seen = Arc::new(AtomicUsize::new(0));
    let server_writes = Arc::clone(&writes_seen);

    let server = std::thread::spawn(move || {
        // Serve 3 CLI invocations:
        // 0: session send --json -> drop reply after accepting write (unknown)
        // 1: session send-key --json -> return SessionOpError::Refused (refused)
        // 2: session send -q -> return SessionOpError::Refused (refused)
        for case in 0..3 {
            let (mut stream, _) = listener.accept().unwrap();
            let _hello: wire::Hello = wire::Frame::read(&mut stream).unwrap().decode().unwrap();
            wire::Frame::json(
                wire::WELCOME,
                &wire::Welcome {
                    exe_sha256: "test".into(),
                    pid: 1,
                    started_at: STAMP.into(),
                    app_clients: 0,
                },
            )
            .unwrap()
            .write(&mut stream)
            .unwrap();

            // 1. app_version
            let probe: wire::Call = wire::Frame::read(&mut stream).unwrap().decode().unwrap();
            assert!(matches!(probe.request, Request::app_version { .. }));
            wire::Frame::json(
                wire::RESPONSE,
                &wire::Reply {
                    id: probe.id,
                    response: Response::app_version(Ok("0.0.0-test".into())),
                },
            )
            .unwrap()
            .write(&mut stream)
            .unwrap();

            // 2. session_resolve_live
            let resolve: wire::Call = wire::Frame::read(&mut stream).unwrap().decode().unwrap();
            assert!(matches!(
                resolve.request,
                Request::session_resolve_live { .. }
            ));
            wire::Frame::json(
                wire::RESPONSE,
                &wire::Reply {
                    id: resolve.id,
                    response: Response::session_resolve_live(Ok(Ok(SessionTarget {
                        session_id: "01S_LIVE_00000000000000001".into(),
                        started_at: STAMP.parse().unwrap(),
                    }))),
                },
            )
            .unwrap()
            .write(&mut stream)
            .unwrap();

            // 3. session_send or session_send_key
            let write_call: wire::Call = wire::Frame::read(&mut stream).unwrap().decode().unwrap();
            if case == 0 {
                assert!(matches!(write_call.request, Request::session_send { .. }));
                server_writes.fetch_add(1, Ordering::AcqRel);
                // Simulate PTY accepting bytes, then socket dying before reply reaches client.
                drop(stream);
            } else if case == 1 {
                assert!(matches!(
                    write_call.request,
                    Request::session_send_key { .. }
                ));
                wire::Frame::json(
                    wire::RESPONSE,
                    &wire::Reply {
                        id: write_call.id,
                        response: Response::session_send_key(Ok(Err(SessionOpError::Refused(
                            "agent is working".into(),
                        )))),
                    },
                )
                .unwrap()
                .write(&mut stream)
                .unwrap();
            } else {
                assert!(matches!(write_call.request, Request::session_send { .. }));
                wire::Frame::json(
                    wire::RESPONSE,
                    &wire::Reply {
                        id: write_call.id,
                        response: Response::session_send(Ok(Err(SessionOpError::Refused(
                            "the agent has an unsent draft".into(),
                        )))),
                    },
                )
                .unwrap()
                .write(&mut stream)
                .unwrap();
            }
        }
    });

    // Case 0: lost reply after PTY write -> exit 1, empty stdout even with --json, `unknown  ` on stderr, no input echo.
    let secret = "SENSITIVE_INPUT_TEXT_NEVER_ECHO";
    let lost = fixture
        .command(false)
        .args(["session", "send", "01S_LIVE", secret, "--json"])
        .output()
        .unwrap();
    assert_eq!(lost.status.code(), Some(1));
    assert!(
        lost.stdout.is_empty(),
        "stdout must be empty on write error: {:?}",
        String::from_utf8_lossy(&lost.stdout)
    );
    let lost_err = String::from_utf8(lost.stderr).unwrap();
    assert!(
        lost_err.starts_with("unknown  "),
        "expected leading `unknown  ` on stderr, got: {lost_err:?}"
    );
    assert!(
        !lost_err.contains(secret),
        "stderr leaked input: {lost_err:?}"
    );

    // Case 1: refused send-key with --json -> exit 1, empty stdout, leading `refused  ` on stderr.
    let refused_json = fixture
        .command(false)
        .args(["session", "send-key", "01S_LIVE", "Enter", "--json"])
        .output()
        .unwrap();
    assert_eq!(refused_json.status.code(), Some(1));
    assert!(refused_json.stdout.is_empty());
    let refused_err = String::from_utf8(refused_json.stderr).unwrap();
    assert!(
        refused_err.starts_with("refused  "),
        "expected leading `refused  ` on stderr, got: {refused_err:?}"
    );

    // Case 2: refused send with -q -> exit 1, empty stdout, leading `refused  ` on stderr.
    let refused_quiet = fixture
        .command(false)
        .args(["session", "send", "01S_LIVE", "hi", "-q"])
        .output()
        .unwrap();
    assert_eq!(refused_quiet.status.code(), Some(1));
    assert!(refused_quiet.stdout.is_empty());
    let quiet_err = String::from_utf8(refused_quiet.stderr).unwrap();
    assert!(
        quiet_err.starts_with("refused  "),
        "expected leading `refused  ` on stderr, got: {quiet_err:?}"
    );

    server.join().unwrap();
    assert_eq!(
        writes_seen.load(Ordering::Acquire),
        1,
        "lost reply must never trigger a retry"
    );
}

#[test]
fn built_cli_checked_write_parse_errors_never_echo_input_and_keep_stdout_empty() {
    let fixture = Fixture::new();
    for (args, secret) in [
        (
            vec!["session", "send", "01S_LIVE", "--SECRET_FAKE_INPUT"],
            "SECRET_FAKE_INPUT",
        ),
        (
            vec!["session", "send", "01S_LIVE", "ok", "EXTRA_SECRET_POS"],
            "EXTRA_SECRET_POS",
        ),
        (
            vec![
                "session",
                "send-key",
                "01S_LIVE",
                "Enter",
                "EXTRA_KEY_SECRET",
            ],
            "EXTRA_KEY_SECRET",
        ),
        (
            vec!["session", "send-key", "01S_LIVE", "--SECRET_KEY_FLAG"],
            "SECRET_KEY_FLAG",
        ),
    ] {
        let out = fixture.command(false).args(&args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(out.stdout.is_empty(), "stdout must be empty for {args:?}");
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(
            !stderr.contains(secret),
            "stderr leaked {secret:?} for {args:?}: {stderr:?}"
        );
    }

    for args in [
        vec!["session", "send", "--help"],
        vec!["session", "send-key", "--help"],
    ] {
        let out = fixture.command(false).args(&args).output().unwrap();
        assert_eq!(out.status.code(), Some(0), "{args:?}");
        assert!(
            !out.stdout.is_empty(),
            "help expected on stdout for {args:?}"
        );
        assert!(out.stderr.is_empty(), "stderr must be empty for {args:?}");
    }
}

#[cfg(unix)]
#[test]
fn built_cli_checked_write_connect_probe_failure_prefixes_refused() {
    use runner_core::protocol::{wire, Request};

    let fixture = Fixture::new();
    let listener = std::os::unix::net::UnixListener::bind(&fixture.endpoint.0).unwrap();

    let server = std::thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let _hello: wire::Hello = wire::Frame::read(&mut stream).unwrap().decode().unwrap();
            wire::Frame::json(
                wire::WELCOME,
                &wire::Welcome {
                    exe_sha256: "test".into(),
                    pid: 1,
                    started_at: STAMP.into(),
                    app_clients: 0,
                },
            )
            .unwrap()
            .write(&mut stream)
            .unwrap();
            let probe: wire::Call = wire::Frame::read(&mut stream).unwrap().decode().unwrap();
            assert!(matches!(probe.request, Request::app_version { .. }));
            // Drop before replying to app_version probe -> ClientError::Protocol before dispatch.
            drop(stream);
        }
    });

    for (args, secret) in [
        (
            vec![
                "session",
                "send",
                "01S_LIVE",
                "CONNECT_SECRET_TEXT",
                "--json",
            ],
            "CONNECT_SECRET_TEXT",
        ),
        (
            vec!["session", "send-key", "01S_LIVE", "Enter", "--json"],
            "Enter",
        ),
    ] {
        let out = fixture.command(false).args(&args).output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(out.stdout.is_empty(), "stdout must be empty for {args:?}");
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(
            stderr.starts_with("refused  "),
            "expected leading `refused  ` on connect probe failure for {args:?}, got {stderr:?}"
        );
        if args[1] == "send" {
            assert!(!stderr.contains(secret), "stderr leaked secret: {stderr:?}");
        }
    }

    server.join().unwrap();
}

#[test]
fn node_list_alias_and_show_local_match_current_host_info() {
    let mut fixture = Fixture::new();
    fixture.start();
    let expected = runner_core::remote::HostInfo::current();

    let list_out = fixture
        .command(false)
        .args(["node", "list", "--json"])
        .output()
        .unwrap();
    assert!(
        list_out.status.success(),
        "{}",
        String::from_utf8_lossy(&list_out.stderr)
    );
    let nodes: serde_json::Value = serde_json::from_slice(&list_out.stdout).unwrap();
    let rows = nodes.as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["current"], true);
    assert_eq!(rows[0]["online"], true);
    assert_eq!(rows[0]["platform"], expected.platform);
    assert_eq!(rows[0]["arch"], expected.arch);
    assert_eq!(rows[0]["runner_version"], expected.runner_version);

    let alias_out = fixture.command(false).args(["nodes"]).output().unwrap();
    assert!(alias_out.status.success());
    let alias_text = String::from_utf8(alias_out.stdout).unwrap();
    assert!(alias_text.contains("(current)"), "{alias_text}");
    assert!(alias_text.contains("local"), "{alias_text}");

    let show_out = fixture
        .command(false)
        .args(["node", "show", "local", "--json"])
        .output()
        .unwrap();
    assert!(
        show_out.status.success(),
        "{}",
        String::from_utf8_lossy(&show_out.stderr)
    );
    let shown: serde_json::Value = serde_json::from_slice(&show_out.stdout).unwrap();
    assert_eq!(shown["node"]["current"], true);
    assert_eq!(shown["node"]["arch"], expected.arch);
    assert!(shown["projects"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["name"] == "Runner"));
    assert!(shown["crews"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["name"] == "Peer"));
    assert!(shown["roles"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["handle"] == "coder"));
}
