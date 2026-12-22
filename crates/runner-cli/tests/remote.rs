use std::process::{Command, Stdio};

#[test]
fn enrollment_refused_before_daemon_without_terminals_or_inside_agents() {
    for args in [
        vec!["login"],
        vec!["pin"],
        vec!["pair"],
        vec![
            "pair",
            "runner://pair?v=1&fp=300c9c9603b92a4b39ed&k=AAAAAAAAAAAAAAAAAAAAAA&r=2",
        ],
        vec!["reset-identity"],
    ] {
        for agent in [false, true] {
            let mut command = Command::new(env!("CARGO_BIN_EXE_runner-agent-cli"));
            command
                .arg("remote")
                .args(&args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .env_remove("RUNNER_HANDLE");
            if agent {
                command.env("RUNNER_HANDLE", "remote-guard-test");
            }
            let output = command.output().unwrap();
            assert_eq!(output.status.code(), Some(1));
            assert!(String::from_utf8(output.stderr)
                .unwrap()
                .contains("interactive terminal outside an agent session"));
        }
    }
}
#[test]
fn remote_has_clap_help_but_is_absent_from_the_agent_guide() {
    let binary = env!("CARGO_BIN_EXE_runner-agent-cli");
    let help = Command::new(binary)
        .args(["remote", "--help"])
        .output()
        .unwrap();
    assert!(help.status.success());
    assert!(String::from_utf8(help.stdout).unwrap().contains("login"));
    let usage = Command::new(binary).args(["help"]).output().unwrap();
    assert!(usage.status.success());
    assert!(String::from_utf8(usage.stdout)
        .unwrap()
        .contains("runner remote"));

    let guide = Command::new(binary)
        .args(["help", "agents"])
        .output()
        .unwrap();
    assert!(guide.status.success());
    assert!(!String::from_utf8(guide.stdout)
        .unwrap()
        .contains("runner remote"));
}

#[cfg(unix)]
#[test]
fn pair_and_reset_refuse_an_agent_even_with_a_terminal() {
    use std::os::fd::FromRawFd;
    for args in [
        vec!["pin"],
        vec!["pair"],
        vec![
            "pair",
            "runner://pair?v=1&fp=300c9c9603b92a4b39ed&k=AAAAAAAAAAAAAAAAAAAAAA&r=2",
        ],
        vec!["reset-identity"],
    ] {
        let (mut master, mut slave) = (-1, -1);
        assert_eq!(
            unsafe {
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            },
            0
        );
        let _master = unsafe { std::fs::File::from_raw_fd(master) };
        let slave = unsafe { std::fs::File::from_raw_fd(slave) };
        let output = Command::new(env!("CARGO_BIN_EXE_runner-agent-cli"))
            .arg("remote")
            .args(&args)
            .env("RUNNER_HANDLE", "remote-guard-test")
            .stdin(slave.try_clone().unwrap())
            .stdout(slave)
            .stderr(Stdio::piped())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(String::from_utf8(output.stderr)
            .unwrap()
            .contains("interactive terminal outside an agent session"));
    }
}
