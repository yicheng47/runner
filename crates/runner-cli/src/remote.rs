use clap::Subcommand;
use runner_cli::client::{ClientError, SocketClient};
use runner_core::{
    protocol::DaemonClient,
    remote::{
        Computer, LanListenerStatus, PairingLink, PairingWindowOpen, PairingWindowStatus, QrMatrix,
        RemoteLogout, RemoteState, RemoteStatus, RemoteTrust, RouteKind, Secret,
        TailscaleAdmissionState, TailscaleListenerStatus, TailscaleVerifiedOwnerInfo,
    },
};
use std::io::{BufRead, IsTerminal, Write};

#[derive(Subcommand)]
pub enum RemoteCommand {
    /// List paired and account computers, their pairing status, and routes.
    Computers,
    /// Open a 5-minute pairing window on this computer, or pair with a `runner://pair` link (interactive terminal required).
    Pair {
        /// Pairing link from another computer (`runner://pair?...`). Omit to open a pairing window on this computer.
        link: Option<String>,
    },
    /// Forget this computer's saved key for another computer.
    Forget { computer: String },
    /// Show another computer's projects, tabs, missions and sessions.
    Overview { computer: String },
    /// Connect this computer to your account (interactive terminal required).
    Login {
        #[arg(long)]
        server: Option<String>,
    },
    /// Disconnect this computer and delete its enrollment credential.
    Logout,
    /// Show remote access status, direct listeners (LAN and Tailscale), and route priority.
    Status,
    /// Set or change the 6-digit relay pairing PIN (interactive terminal required).
    Pin,
    /// List devices paired with this computer and their active route.
    Devices,
    /// Revoke a paired device by its fingerprint.
    Revoke { fingerprint: String },
    /// Configure Tailscale MagicDNS name pairing on this computer.
    #[command(group(
        clap::ArgGroup::new("tailscale_admission_mode")
            .required(true)
            .args(["allow_my_devices", "disallow_my_devices"])
    ))]
    Tailscale {
        /// Allow devices owned by your verified Tailscale account to pair by MagicDNS name without a link (interactive terminal required).
        #[arg(long, conflicts_with = "disallow_my_devices")]
        allow_my_devices: bool,
        /// Stop new and pending MagicDNS name pairings without disabling the Tailscale listener or revoking existing devices.
        #[arg(long, conflicts_with = "allow_my_devices")]
        disallow_my_devices: bool,
    },
    /// Disconnect, unpair every device and create a new identity (interactive terminal required).
    ResetIdentity,
}

impl std::fmt::Debug for RemoteCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Computers => f.write_str("Computers"),
            Self::Pair { link } => f
                .debug_struct("Pair")
                .field("link", &link.as_ref().map(|_| "[redacted]"))
                .finish(),
            Self::Forget { computer } => f
                .debug_struct("Forget")
                .field("computer", computer)
                .finish(),
            Self::Overview { computer } => f
                .debug_struct("Overview")
                .field("computer", computer)
                .finish(),
            Self::Login { server } => f.debug_struct("Login").field("server", server).finish(),
            Self::Logout => f.write_str("Logout"),
            Self::Status => f.write_str("Status"),
            Self::Pin => f.write_str("Pin"),
            Self::Devices => f.write_str("Devices"),
            Self::Revoke { fingerprint } => f
                .debug_struct("Revoke")
                .field("fingerprint", fingerprint)
                .finish(),
            Self::Tailscale {
                allow_my_devices,
                disallow_my_devices,
            } => f
                .debug_struct("Tailscale")
                .field("allow_my_devices", allow_my_devices)
                .field("disallow_my_devices", disallow_my_devices)
                .finish(),
            Self::ResetIdentity => f.write_str("ResetIdentity"),
        }
    }
}
fn interactive_command(command: &RemoteCommand) -> Option<&'static str> {
    match command {
        RemoteCommand::Login { .. } => Some("login"),
        RemoteCommand::Pin => Some("pin"),
        RemoteCommand::Pair { .. } => Some("pair"),
        RemoteCommand::Tailscale {
            allow_my_devices: true,
            ..
        } => Some("tailscale --allow-my-devices"),
        RemoteCommand::ResetIdentity => Some("reset-identity"),
        _ => None,
    }
}
pub fn login_allowed(stdin_tty: bool, stdout_tty: bool, agent: bool) -> bool {
    stdin_tty && stdout_tty && !agent
}
fn interactive_prompt_allowed(
    command: &RemoteCommand,
    json: bool,
    stdin_tty: bool,
    stdout_tty: bool,
    stderr_tty: bool,
    agent: bool,
) -> bool {
    match command {
        RemoteCommand::Tailscale {
            allow_my_devices: true,
            ..
        } if json => stdin_tty && stderr_tty && !agent,
        _ => login_allowed(stdin_tty, stdout_tty, agent),
    }
}
pub fn run(command: &RemoteCommand, json: bool) -> i32 {
    if interactive_command(command).is_some()
        && !interactive_prompt_allowed(
            command,
            json,
            std::io::stdin().is_terminal(),
            std::io::stdout().is_terminal(),
            std::io::stderr().is_terminal(),
            std::env::var_os("RUNNER_HANDLE").is_some(),
        )
    {
        eprintln!("`runner remote {}` needs you at an interactive terminal outside an agent session. Use Runner → Settings → Remote access, or run it in your own terminal.", interactive_command(command).unwrap_or_default());
        return 1;
    }
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(_) => {
            eprintln!("Could not start remote access client.");
            return 1;
        }
    };
    let result = rt.block_on(execute(command, json));
    rt.shutdown_background();
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("{e}");
            match e {
                ClientError::NotRunning => 3,
                ClientError::Blocked => 5,
                _ => 1,
            }
        }
    }
}
async fn typed<T: Send + 'static>(
    client: DaemonClient,
    f: impl FnOnce(DaemonClient) -> Result<T, runner_core::protocol::ClientError> + Send + 'static,
) -> Result<T, ClientError> {
    tokio::task::spawn_blocking(move || f(client))
        .await
        .map_err(|_| ClientError::Protocol("Remote request failed".into()))?
        .map_err(|e| ClientError::Refused(e.message))
}
async fn refresh_event(
    client: DaemonClient,
    event: runner_core::protocol::ClientEvent,
) -> Result<Option<RemoteStatus>, ClientError> {
    if event.name == "remote/status" {
        typed(client, |c| c.remote_status()).await.map(Some)
    } else {
        Ok(None)
    }
}
async fn execute(command: &RemoteCommand, json: bool) -> Result<i32, ClientError> {
    let connection = SocketClient::connect().await?;
    let client = connection.daemon();
    let events = connection.subscribe();
    execute_connected(command, json, client, events).await
}
async fn execute_connected(
    command: &RemoteCommand,
    json: bool,
    client: DaemonClient,
    mut events: Box<dyn runner_core::protocol::EventSubscription>,
) -> Result<i32, ClientError> {
    let mut status = typed(client.clone(), |c| c.remote_status()).await?;
    match command {
        RemoteCommand::Computers => {
            let computers = typed(client, |c| c.remote_computers()).await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string(&computers)
                        .map_err(|_| ClientError::Protocol("Could not encode computers".into()))?
                );
            } else {
                for computer in computers {
                    println!(
                        "{}  {}{}  {}  {}",
                        computer.id,
                        computer.name,
                        if computer.is_self {
                            " (this computer)"
                        } else {
                            ""
                        },
                        if computer.online { "online" } else { "offline" },
                        if computer.paired {
                            "paired"
                        } else {
                            "not paired"
                        }
                    );
                    if let Some(route) = format_computer_route(&computer) {
                        println!("  Route      {route}");
                    }
                    if !computer.online {
                        if let Some(at) = computer.last_seen_at {
                            println!("  Last seen  {at}");
                        }
                    }
                }
            }
            Ok(0)
        }
        RemoteCommand::Pair { link } => {
            let mut stdout = std::io::stdout().lock();
            run_pair(link.as_deref(), json, client, &mut stdout).await?;
            Ok(0)
        }
        RemoteCommand::Forget { computer } => {
            let computer = computer.clone();
            typed(client, move |c| c.remote_forget(computer)).await?;
            if json {
                println!("null");
            } else {
                println!("Computer forgotten.");
            }
            Ok(0)
        }
        RemoteCommand::Overview { computer } => {
            let computer = computer.clone();
            let overview = typed(client, move |c| c.remote_overview(computer)).await?;
            println!(
                "{}",
                if json {
                    serde_json::to_string(&overview)
                } else {
                    serde_json::to_string_pretty(&overview)
                }
                .map_err(|_| ClientError::Protocol("Could not encode remote overview".into()))?
            );
            Ok(0)
        }
        RemoteCommand::Status => {
            let trust = typed(client.clone(), |c| c.remote_trust()).await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string(&status_with_trust(&status, &trust)).map_err(|_| {
                        ClientError::Protocol("Could not encode remote status".into())
                    })?
                );
            } else {
                print_status(&status, &trust);
            }
            Ok(0)
        }
        RemoteCommand::Pin => {
            println!(
                "Runner’s service never sees this PIN, so it cannot pair a device on its own."
            );
            let pin = read_pin()?;
            typed(client, move |c| c.remote_set_pin(pin)).await?;
            println!("PIN saved. Devices already paired stay paired.");
            Ok(0)
        }
        RemoteCommand::ResetIdentity => {
            print!("Disconnect this computer, unpair every device and clear the PIN? [y/N] ");
            std::io::stdout()
                .flush()
                .map_err(|_| ClientError::Protocol("Could not display confirmation".into()))?;
            let mut line = String::new();
            std::io::stdin()
                .read_line(&mut line)
                .map_err(|_| ClientError::Protocol("Could not read confirmation".into()))?;
            if !matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
                println!("Identity reset cancelled.");
                return Ok(0);
            }
            let trust = typed(client.clone(), |c| c.remote_reset_identity()).await?;
            println!("Identity reset. Run `runner remote pair` or `runner remote pin` when you're ready to pair devices.");
            if let Some(fingerprint) = trust.fingerprint {
                println!("Fingerprint  {fingerprint}");
            }
            if let Some(error) = typed(client, |c| c.remote_status()).await?.last_error {
                println!("{error}");
            }
            Ok(0)
        }
        RemoteCommand::Devices => {
            let mut stdout = std::io::stdout().lock();
            run_devices(client, json, &mut stdout).await
        }
        RemoteCommand::Revoke { fingerprint } => {
            let fingerprint = fingerprint.clone();
            let result = match typed(client, move |c| {
                c.remote_revoke_device_with_coverage(fingerprint)
            })
            .await
            {
                Ok(result) => result,
                Err(err) if err.to_string().to_ascii_lowercase().contains("timed out") => {
                    return Err(ClientError::Protocol(format!(
                        "{err}. Revocation outcome is unknown; run `runner remote devices` to refresh trust before retrying."
                    )));
                }
                Err(err) => return Err(err),
            };
            println!(
                "{}",
                format_revoke_message(result.installation_blocked, result.tailscale_node_blocked)
            );
            Ok(0)
        }
        RemoteCommand::Tailscale {
            allow_my_devices,
            disallow_my_devices,
        } => {
            let mut stdout = std::io::stdout().lock();
            if *allow_my_devices && !*disallow_my_devices {
                let mut stdin = std::io::stdin().lock();
                if json {
                    let mut stderr = std::io::stderr().lock();
                    run_tailscale_allow(client, true, &mut stdin, &mut stderr, &mut stdout).await
                } else {
                    let mut prompt_buf = std::io::stdout().lock();
                    drop(stdout);
                    let mut result_buf = Vec::new();
                    let code = run_tailscale_allow(
                        client,
                        false,
                        &mut stdin,
                        &mut prompt_buf,
                        &mut result_buf,
                    )
                    .await?;
                    prompt_buf
                        .write_all(&result_buf)
                        .map_err(|_| ClientError::Protocol("Could not write output".into()))?;
                    Ok(code)
                }
            } else {
                run_tailscale_disallow(client, json, &mut stdout).await
            }
        }
        RemoteCommand::Logout => {
            if matches!(status.state, RemoteState::Off) {
                println!("This computer is not connected.");
                return Ok(0);
            }
            let result = typed(client, |c| c.remote_logout()).await?;
            match result {
                RemoteLogout::Removed => println!(
                    "Removed this computer from @{}'s account.",
                    status
                        .account
                        .as_ref()
                        .map(|a| a.username.as_str())
                        .unwrap_or("unknown")
                ),
                RemoteLogout::StillListed { error } => {
                    println!("Disconnected this computer. {error}")
                }
            }
            Ok(0)
        }
        RemoteCommand::Login { server } => {
            if let Some(server) = server {
                runner_core::remote::canonical_origin(server)
                    .map_err(|e| ClientError::Refused(e.into()))?;
            }
            let server = server.clone();
            status = tokio::select! {
                result = typed(client.clone(), move |c| c.remote_enroll_start(server, true)) => result?,
                _ = tokio::signal::ctrl_c() => { eprintln!("Enrollment cancelled."); return Ok(1); }
            };
            println!("Connect this computer to {}\nRemote access is a private beta, available only in mainland China for now.\nSigning in needs an account created from an invite code.\n", status.origin);
            if let RemoteState::Enrolling {
                verification_uri_complete,
                user_code,
                ..
            } = &status.state
            {
                println!("  Open         {verification_uri_complete}\n  Code         {user_code}\n  Fingerprint  {}\n\nCheck that the page shows the same fingerprint, then approve it there.", status.fingerprint.as_deref().unwrap_or("unknown"));
            }
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
            let mut last_error = None;
            loop {
                match &status.state {
                    RemoteState::Connected { .. } => {
                        println!(
                            "\nConnected as @{}. This computer is {:?} on your account.",
                            status
                                .account
                                .as_ref()
                                .map(|a| a.username.as_str())
                                .unwrap_or("unknown"),
                            status.host_name.as_deref().unwrap_or("unknown")
                        );
                        print_login_pin_hint(client.clone(), &mut std::io::stdout()).await;
                        return Ok(0);
                    }
                    RemoteState::Stopped { reason } => {
                        eprintln!("\nRemote access stopped: {reason:?}.");
                        return Ok(1);
                    }
                    RemoteState::Off => {
                        eprintln!(
                            "\n{}",
                            status
                                .last_error
                                .as_deref()
                                .unwrap_or("Enrollment cancelled or refused.")
                        );
                        return Ok(1);
                    }
                    RemoteState::Confirming {
                        account,
                        expires_at,
                    } => {
                        print!("\nApproved by @{} ({}).\nAllow remote access to this computer from @{} ({})? [y/N] ", account.username, account.display_name, account.username, account.display_name);
                        let _ = std::io::stdout().flush();
                        let line = tokio::task::spawn_blocking(|| {
                            let mut line = String::new();
                            std::io::stdin().read_line(&mut line).map(|_| line)
                        });
                        let timeout = expires_at
                            .signed_duration_since(chrono::Utc::now())
                            .to_std()
                            .unwrap_or_default();
                        let allow = tokio::select! {
                            line = line => line.ok().and_then(Result::ok).is_some_and(|s| matches!(s.trim().to_ascii_lowercase().as_str(), "y" | "yes")),
                            _ = tokio::signal::ctrl_c() => false,
                            _ = tokio::time::sleep(timeout) => { eprintln!("\nThe claim expired."); return Ok(1); }
                        };
                        status =
                            typed(client.clone(), move |c| c.remote_enroll_confirm(allow)).await?;
                        if !allow {
                            println!("Remote access refused.");
                            return Ok(1);
                        }
                        continue;
                    }
                    _ => {}
                }
                if status.last_error != last_error {
                    if let Some(e) = &status.last_error {
                        eprintln!("\n{e}");
                    }
                    last_error = status.last_error.clone();
                }
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {
                        if matches!(status.state, RemoteState::Enrolling { .. }) { let _ = typed(client.clone(), |c| c.remote_enroll_cancel()).await; }
                        else { let _ = typed(client.clone(), |c| c.remote_logout()).await; }
                        eprintln!("\nEnrollment cancelled."); return Ok(1);
                    }
                    _ = tick.tick() => {
                        if let RemoteState::Enrolling { expires_at, .. } = &status.state { let secs = expires_at.signed_duration_since(chrono::Utc::now()).num_seconds().max(0); print!("\rWaiting for approval… {}:{:02} left  ", secs / 60, secs % 60); let _ = std::io::stdout().flush(); }
                    }
                    event = events.recv() => {
                        match event {
                            Ok(event) => { if let Some(snapshot) = refresh_event(client.clone(), event).await? { status = snapshot; } },
                            Err(runner_core::protocol::EventError::Lagged(_)) => status = typed(client.clone(), |c| c.remote_status()).await?,
                            Err(_) => return Err(ClientError::NotRunning),
                        }
                    }
                }
            }
        }
    }
}
fn route_label(route: RouteKind) -> &'static str {
    match route {
        RouteKind::Lan => "Local network",
        RouteKind::Tailscale => "Tailscale",
        RouteKind::Relay => "Runner relay",
    }
}

fn format_routes(routes: &[RouteKind]) -> String {
    if routes.is_empty() {
        return "none".into();
    }
    routes
        .iter()
        .copied()
        .map(route_label)
        .collect::<Vec<_>>()
        .join(", ")
}

fn render_qr_half_block(matrix: &QrMatrix) -> String {
    const QUIET: usize = 2;
    let size = matrix.size + QUIET * 2;
    let light = |x: usize, y: usize| -> bool {
        if x < QUIET || y < QUIET {
            return true;
        }
        let mx = x - QUIET;
        let my = y - QUIET;
        if mx >= matrix.size || my >= matrix.size {
            return true;
        }
        !matrix.is_dark(mx, my)
    };
    let mut out = String::new();
    let mut y = 0;
    while y < size {
        for x in 0..size {
            let top = light(x, y);
            let bottom = if y + 1 < size { light(x, y + 1) } else { true };
            let ch = match (top, bottom) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            };
            out.push(ch);
        }
        out.push('\n');
        y += 2;
    }
    out
}

async fn run_pair(
    link: Option<&str>,
    json: bool,
    client: DaemonClient,
    output: &mut impl Write,
) -> Result<(), ClientError> {
    match link {
        None => {
            let opened = typed(client, |c| c.remote_pair_open()).await?;
            write_pair_open(&opened, json, output)
        }
        Some(raw) => {
            let trimmed = raw.trim();
            if let Err(error) = PairingLink::parse(trimmed) {
                if error == runner_core::remote::PairingUriError::InvalidFormat
                    && !trimmed.to_ascii_lowercase().starts_with("runner://pair")
                {
                    return Err(ClientError::Refused(
                        "Pairing now uses a one-time runner://pair link. Run `runner remote pair` on the host computer, then run `runner remote pair <link>` here."
                            .into(),
                    ));
                }
                return Err(ClientError::Refused(error.message().into()));
            }
            let owned = trimmed.to_owned();
            let computer = typed(client, move |c| c.remote_pair_link(Secret(owned))).await?;
            write_pair_result(&computer, json, output)
        }
    }
}

fn write_pair_open(
    opened: &PairingWindowOpen,
    json: bool,
    output: &mut impl Write,
) -> Result<(), ClientError> {
    if json {
        let encoded = serde_json::to_string(opened)
            .map_err(|_| ClientError::Protocol("Could not encode pairing window".into()))?;
        writeln!(output, "{encoded}")
            .map_err(|_| ClientError::Protocol("Could not write pairing window".into()))?;
        return Ok(());
    }
    let matrix = runner_core::remote::qr_matrix(&opened.link.0)
        .map_err(|error| ClientError::Protocol(error.message().into()))?;
    let qr = render_qr_half_block(&matrix);
    write!(
        output,
        "{qr}\nLink         {}\nFingerprint  {}\nRoutes       {}\nExpires      {}\n",
        opened.link.0,
        opened.fingerprint,
        format_routes(&opened.routes),
        opened.expires_at.to_rfc3339(),
    )
    .map_err(|_| ClientError::Protocol("Could not write pairing window".into()))
}

fn write_pair_result(
    computer: &Computer,
    json: bool,
    output: &mut impl Write,
) -> Result<(), ClientError> {
    if json {
        let encoded = serde_json::to_string(computer)
            .map_err(|_| ClientError::Protocol("Could not encode paired computer".into()))?;
        writeln!(output, "{encoded}")
            .map_err(|_| ClientError::Protocol("Could not write paired computer".into()))?;
        return Ok(());
    }
    writeln!(
        output,
        "Paired with {}.\n  Fingerprint  {}\n  Routes       {}",
        computer.name,
        computer.fingerprint,
        format_routes(&computer.available_routes),
    )
    .map_err(|_| ClientError::Protocol("Could not write pairing result".into()))
}

fn status_with_trust(status: &RemoteStatus, trust: &RemoteTrust) -> serde_json::Value {
    let mut value = serde_json::to_value(status).expect("RemoteStatus serializes to JSON");
    value["trust"] = serde_json::to_value(trust).expect("RemoteTrust serializes to JSON");
    value
}

async fn print_login_pin_hint(client: DaemonClient, output: &mut impl Write) {
    let Ok(trust) = typed(client, |c| c.remote_trust()).await else {
        return;
    };
    if !trust.pin_set {
        let _ = writeln!(
            output,
            "Set a PIN so your other computers can pair over Runner relay: runner remote pin"
        );
    }
}

fn read_pin() -> Result<Secret, ClientError> {
    let pin = rpassword::prompt_password("New PIN (6 digits): ")
        .map_err(|_| ClientError::Protocol("Could not read PIN".into()))?;
    let confirmation = rpassword::prompt_password("Repeat PIN: ")
        .map_err(|_| ClientError::Protocol("Could not read PIN confirmation".into()))?;
    let pin = confirmed_pin(pin, confirmation)?;
    confirm_weak_pin(
        pin,
        &mut std::io::stdin().lock(),
        &mut std::io::stderr().lock(),
    )
}

fn confirmed_pin(pin: String, confirmation: String) -> Result<Secret, ClientError> {
    if pin != confirmation {
        return Err(ClientError::Refused("The PINs do not match.".into()));
    }
    runner_core::remote::validate_pin_format(&pin)
        .map_err(|error| ClientError::Refused(error.message().into()))?;
    Ok(Secret(pin))
}

fn confirm_weak_pin(
    pin: Secret,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<Secret, ClientError> {
    if !runner_core::remote::is_weak_pin(&pin.0) {
        return Ok(pin);
    }
    writeln!(
        output,
        "Warning: this PIN could be guessed within five tries.\n警告：此 PIN 可能在五次尝试内被猜中。"
    )
    .and_then(|_| write!(output, "Use this PIN anyway? / 仍然使用？ [y/N]: "))
    .and_then(|_| output.flush())
    .map_err(|_| ClientError::Protocol("Could not display PIN warning".into()))?;
    let mut answer = String::new();
    input
        .read_line(&mut answer)
        .map_err(|_| ClientError::Protocol("Could not read PIN confirmation".into()))?;
    if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        return Err(ClientError::Refused("PIN was not changed.".into()));
    }
    Ok(pin)
}
fn short_route_label(route: RouteKind) -> &'static str {
    match route {
        RouteKind::Lan => "LAN",
        RouteKind::Tailscale => "Tailscale",
        RouteKind::Relay => "Relay",
    }
}

fn format_computer_route(computer: &Computer) -> Option<String> {
    if computer.is_self {
        return None;
    }
    if let Some(route) = computer.active_route {
        let mut parts = vec![short_route_label(route).to_owned()];
        if let Some(ms) = computer.active_rtt_ms {
            parts.push(format!("{ms} ms"));
        }
        if computer.route_pinned {
            parts.push("pinned".to_owned());
        }
        return Some(parts.join(" · "));
    }
    let labels: Vec<&str> = computer
        .available_routes
        .iter()
        .map(|route| short_route_label(*route))
        .collect();
    (!labels.is_empty()).then(|| labels.join(" / "))
}

fn format_status(s: &RemoteStatus, trust: &RemoteTrust) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let state = match &s.state {
        RemoteState::Off => "not connected".into(),
        RemoteState::Enrolling { expires_at, .. } => {
            format!("waiting for approval; expires {expires_at}")
        }
        RemoteState::Confirming { expires_at, .. } => {
            format!("waiting for account confirmation; expires {expires_at}")
        }
        RemoteState::Connecting { attempt } => format!("connecting (attempt {attempt})"),
        RemoteState::Connected { since } => format!(
            "connected since {} ({} min)",
            since.format("%H:%M"),
            chrono::Utc::now()
                .signed_duration_since(*since)
                .num_minutes()
        ),
        RemoteState::Reconnecting {
            attempt,
            next_retry_at,
        } => format!("reconnecting (attempt {attempt}); next try {next_retry_at}"),
        RemoteState::Paused => "paused".into(),
        RemoteState::Stopped { reason } => format!("stopped: {reason:?}"),
    };
    let _ = writeln!(out, "State        {state}");
    let lan = match &s.lan {
        LanListenerStatus::Off => "off".into(),
        LanListenerStatus::Listening {
            interface,
            ipv4,
            port,
        } => format!("listening on {ipv4}:{port} ({interface})"),
        LanListenerStatus::NoNetwork => "no network".into(),
        LanListenerStatus::PortConflict { port, error } => {
            format!("port {port} in use ({error})")
        }
        LanListenerStatus::Error { message } => format!("error: {message}"),
    };
    let _ = writeln!(out, "Local net    {lan}");
    let tailscale = match &s.tailscale {
        TailscaleListenerStatus::Off => "off".into(),
        TailscaleListenerStatus::Listening {
            interface,
            magic_dns,
            ipv4,
            port,
        } => {
            let host_port = if ipv4.contains(':') && !ipv4.starts_with('[') {
                format!("[{ipv4}]:{port}")
            } else {
                format!("{ipv4}:{port}")
            };
            match magic_dns {
                Some(dns) => format!("listening on {dns} ({host_port}, {interface})"),
                None => format!("listening on {host_port} ({interface})"),
            }
        }
        TailscaleListenerStatus::NotInstalled => "not installed".into(),
        TailscaleListenerStatus::Disconnected => "disconnected".into(),
        TailscaleListenerStatus::PortConflict { port, error } => {
            format!("port {port} in use ({error})")
        }
        TailscaleListenerStatus::Error { message } => format!("error: {message}"),
    };
    let _ = writeln!(out, "Tailscale    {tailscale}");
    let admission = format_tailscale_admission_state(&s.tailscale_admission);
    let _ = writeln!(out, "Name pairing {admission}");
    let _ = writeln!(out, "Direct port  {}", s.direct_port);
    let priority: Vec<&str> = s
        .route_priority
        .iter()
        .map(|route| match route {
            RouteKind::Lan => "Local network",
            RouteKind::Tailscale => "Tailscale",
            RouteKind::Relay => "Runner relay",
        })
        .collect();
    if !priority.is_empty() {
        let _ = writeln!(out, "Routes       {}", priority.join(" -> "));
    }
    if let Some(a) = &s.account {
        let _ = writeln!(out, "Account      @{} ({})", a.username, a.display_name);
    }
    if let Some(name) = &s.host_name {
        let _ = writeln!(
            out,
            "Computer     {name} (host {})",
            s.host_id.as_deref().unwrap_or("unknown")
        );
    }
    if runner_core::remote::shows_hosting_fingerprint(s, trust) {
        if let Some(fp) = trust.fingerprint.as_ref().or(s.fingerprint.as_ref()) {
            let _ = writeln!(out, "Fingerprint  {fp}");
        }
    }
    let _ = writeln!(out, "Service      {}", s.origin);
    let _ = writeln!(
        out,
        "PIN          {}",
        if trust.pin_locked {
            "locked — unlock in Settings"
        } else if trust.pin_set {
            "set"
        } else {
            "not set"
        }
    );
    let pairing = match &s.pairing_window {
        PairingWindowStatus::Closed => "closed".into(),
        PairingWindowStatus::Open { expires_at, routes } => {
            format!(
                "open until {} ({})",
                expires_at.to_rfc3339(),
                format_routes(routes)
            )
        }
    };
    let _ = writeln!(out, "Pairing      {pairing}");
    let _ = writeln!(out, "Devices      {}", trust.devices.len());
    if let Some(e) = &s.last_error {
        let _ = writeln!(out, "Last error   {e}");
    }
    out
}

fn print_status(s: &RemoteStatus, trust: &RemoteTrust) {
    print!("{}", format_status(s, trust));
}

fn format_tailscale_admission_state(
    admission: &runner_core::remote::TailscaleAdmissionStatus,
) -> String {
    match admission.state {
        TailscaleAdmissionState::Off => "off".into(),
        TailscaleAdmissionState::Active => "active (same Tailscale owner)".into(),
        TailscaleAdmissionState::Suspended => match admission.reason.as_deref() {
            Some(reason) if !reason.trim().is_empty() => format!("suspended — {reason}"),
            _ => "suspended".into(),
        },
        TailscaleAdmissionState::Unavailable => match admission.reason.as_deref() {
            Some(reason) if !reason.trim().is_empty() => format!("unavailable — {reason}"),
            _ => "unavailable".into(),
        },
    }
}

fn format_verified_owner_label(owner: &TailscaleVerifiedOwnerInfo) -> String {
    let display = owner.display_name.trim();
    let login = owner
        .login_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match (display.is_empty(), login) {
        (false, Some(login)) if login != display => format!("{display} ({login})"),
        (false, _) => display.to_owned(),
        (true, Some(login)) => login.to_owned(),
        (true, None) => "your verified Tailscale account".to_owned(),
    }
}

fn format_revoke_message(installation_blocked: bool, tailscale_node_blocked: bool) -> &'static str {
    match (installation_blocked, tailscale_node_blocked) {
        (true, true) => {
            "Device revoked. Future automatic pairing is blocked for this Runner installation and Tailscale device."
        }
        (true, false) => {
            "Device revoked. Future automatic pairing is blocked for this Runner installation, but no verified Tailscale device was recorded for this key. If this device resets Runner while staying on your Tailscale account, it could pair again by name when allowed."
        }
        (false, true) => {
            "Device revoked. Future automatic pairing is blocked for this Tailscale device, but no verified Runner installation was recorded for this key. Another Tailscale device with the same Runner installation could pair again by name when allowed."
        }
        (false, false) => {
            "Access revoked for this key. Runner couldn’t identify the installation or Tailscale device. If it still belongs to your account, it can pair again by name when allowed. Remove the device from Tailscale (https://tailscale.com/docs/features/access-control/device-management/how-to/remove) to prevent this."
        }
    }
}

fn format_tailscale_allow_unavailable(
    probe: &runner_core::remote::TailscaleAdmissionProbe,
) -> String {
    use runner_core::remote::TailscaleOwnerUnavailableReason as Reason;
    let recovery_hint = if probe.listener_enabled {
        "Check that Tailscale is listening via `runner remote status`, then run `runner remote pair` to create a fresh one-time pairing link or QR code."
    } else {
        "Enable the Tailscale listener (for example in Runner → Settings → Remote access), confirm it is listening via `runner remote status`, then run `runner remote pair` to create a fresh one-time pairing link or QR code."
    };
    let cause = match probe.unavailable_reason {
        Some(Reason::IpForwardingEnabled) => {
            "IP forwarding is enabled on this computer, so macOS cannot verify exclusive Tailscale tunnel binding (your Tailscale owner check did not fail).".into()
        }
        Some(Reason::TunnelVerificationUnavailable) => {
            "Runner could not verify exclusive Tailscale tunnel binding on this computer.".into()
        }
        Some(Reason::ProfileAccessDenied) => {
            "Tailscale denied access to the active profile for this user.".into()
        }
        Some(Reason::UnverifiedControlAuthority) => {
            "Runner could not verify the active Tailscale owner and control authority for this user.".into()
        }
        Some(Reason::TaggedDevice) => {
            "This Tailscale device is tagged and has no personal owner.".into()
        }
        Some(Reason::UserspaceNetworking) => {
            "Tailscale is running in userspace networking mode, so Runner cannot verify the tunnel.".into()
        }
        Some(Reason::MagicDnsDisabled) => {
            "MagicDNS is disabled for this tailnet.".into()
        }
        Some(Reason::NotInstalled) => {
            "Tailscale is not installed on this computer.".into()
        }
        Some(Reason::NotRunning) => {
            "Tailscale is not running or signed in on this computer.".into()
        }
        Some(Reason::NoPersonalOwner) => {
            "No personal Tailscale owner is available for this device.".into()
        }
        Some(Reason::TrustHistoryUnavailable) => {
            "Tailscale name-pairing history could not be verified.".into()
        }
        Some(Reason::ResetPending) => {
            "Remote access reset is still completing on this computer.".into()
        }
        Some(Reason::Unavailable) | None => probe
            .unavailable_message
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(runner_core::remote::redact)
            .unwrap_or_else(|| {
                "Runner could not verify a personal Tailscale owner on this computer.".into()
            }),
    };
    format!("{cause} Pairing by MagicDNS name is unavailable on this computer. {recovery_hint}")
}

async fn run_tailscale_allow(
    client: DaemonClient,
    json: bool,
    input: &mut impl BufRead,
    prompt_output: &mut impl Write,
    output: &mut impl Write,
) -> Result<i32, ClientError> {
    let probe = typed(client.clone(), |c| c.remote_tailscale_probe()).await?;
    let Some(owner) = probe.verified_owner else {
        return Err(ClientError::Refused(format_tailscale_allow_unavailable(
            &probe,
        )));
    };
    let owner_label = format_verified_owner_label(&owner);
    let listener_line = if probe.listener_enabled {
        format!(
            "Tailscale listener is already on (port {}).",
            probe.direct_port
        )
    } else {
        format!(
            "Tailscale listener will start on port {}.",
            probe.direct_port
        )
    };
    writeln!(
        prompt_output,
        "Verified Tailscale owner: {owner_label}\n{listener_line}\nCurrent and future devices owned by {owner_label} on Tailscale will be able to pair by MagicDNS name without a link or PIN and run commands on this computer. Access lasts until you revoke it in Runner, even if a device leaves Tailscale."
    )
    .and_then(|_| write!(prompt_output, "Allow your Tailscale devices to pair without a link? [y/N] "))
    .and_then(|_| prompt_output.flush())
    .map_err(|_| ClientError::Protocol("Could not display Tailscale confirmation".into()))?;
    let mut answer = String::new();
    input
        .read_line(&mut answer)
        .map_err(|_| ClientError::Protocol("Could not read confirmation".into()))?;
    if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        if json {
            writeln!(output, "null")
                .map_err(|_| ClientError::Protocol("Could not write output".into()))?;
        } else {
            writeln!(output, "No changes made.")
                .map_err(|_| ClientError::Protocol("Could not write output".into()))?;
        }
        return Ok(0);
    }
    let probe_ref = owner.probe_ref;
    let result = typed(client, move |c| {
        c.remote_set_tailscale_admission(true, true, None, Some(probe_ref))
    })
    .await?;
    if let Some(consent_error) = result.consent_error {
        return Err(ClientError::Refused(runner_core::remote::redact(
            &consent_error,
        )));
    }
    if json {
        let encoded = serde_json::to_string(&result.status)
            .map_err(|_| ClientError::Protocol("Could not encode remote status".into()))?;
        writeln!(output, "{encoded}")
            .map_err(|_| ClientError::Protocol("Could not write remote status".into()))?;
    } else {
        writeln!(
            output,
            "Tailscale name pairing: {}",
            format_tailscale_admission_state(&result.status.tailscale_admission)
        )
        .map_err(|_| ClientError::Protocol("Could not write output".into()))?;
        if let Some(name) = result.copyable_name {
            writeln!(output, "MagicDNS     {name}")
                .map_err(|_| ClientError::Protocol("Could not write output".into()))?;
        }
    }
    Ok(0)
}

async fn run_devices(
    client: DaemonClient,
    json: bool,
    output: &mut impl Write,
) -> Result<i32, ClientError> {
    let trust = typed(client, |c| c.remote_trust()).await?;
    if json {
        let encoded = serde_json::to_string(&trust.devices)
            .map_err(|_| ClientError::Protocol("Could not encode paired devices".into()))?;
        writeln!(output, "{encoded}")
            .map_err(|_| ClientError::Protocol("Could not write paired devices".into()))?;
    } else if trust.devices.is_empty() {
        writeln!(output, "No devices paired.")
            .map_err(|_| ClientError::Protocol("Could not write paired devices".into()))?;
    } else {
        for device in trust.devices {
            writeln!(
                output,
                "{}\n  Fingerprint  {}\n  Paired       {}\n  Last seen    {}\n  Connected    {}",
                device.name,
                device.fingerprint,
                device.paired_at,
                device.last_seen_at,
                device.connected
            )
            .map_err(|_| ClientError::Protocol("Could not write paired devices".into()))?;
            if let Some(route) = device.connected_route {
                writeln!(output, "  Route        {}", short_route_label(route))
                    .map_err(|_| ClientError::Protocol("Could not write paired devices".into()))?;
            }
        }
    }
    Ok(0)
}

async fn run_tailscale_disallow(
    client: DaemonClient,
    json: bool,
    output: &mut impl Write,
) -> Result<i32, ClientError> {
    let status = typed(client, |c| c.remote_disable_tailscale_admission()).await?;
    if json {
        let encoded = serde_json::to_string(&status)
            .map_err(|_| ClientError::Protocol("Could not encode remote status".into()))?;
        writeln!(output, "{encoded}")
            .map_err(|_| ClientError::Protocol("Could not write remote status".into()))?;
    } else {
        writeln!(
            output,
            "Tailscale name pairing disabled. New and pending pairings by name are stopped; the Tailscale listener and existing paired devices are unchanged."
        )
        .map_err(|_| ClientError::Protocol("Could not write output".into()))?;
    }
    Ok(0)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn connect_again_ignores_queued_off_and_older_enrollment_snapshots() {
        use runner_core::{
            protocol::{ClientEvent, EventSubscription, Request, Response, Transport},
            remote::{RemoteAccount, StopReason},
        };
        struct Source(std::sync::Mutex<RemoteStatus>);
        impl Transport for Source {
            fn call(
                &self,
                request: Request,
            ) -> Result<Response, runner_core::protocol::ClientError> {
                let mut status = self.0.lock().unwrap();
                match request {
                    Request::remote_enroll_start { .. } => {
                        status.state = RemoteState::Enrolling {
                            user_code: "BCDF-GHJK".into(),
                            verification_uri: "https://runner.example/hosts/add".into(),
                            verification_uri_complete:
                                "https://runner.example/hosts/add?code=BCDF-GHJK".into(),
                            expires_at: chrono::Utc::now() + chrono::Duration::minutes(10),
                        };
                        Ok(Response::remote_enroll_start(Ok(status.clone())))
                    }
                    Request::remote_status {} => Ok(Response::remote_status(Ok(status.clone()))),
                    Request::remote_enroll_confirm { allow: true } => {
                        status.state = RemoteState::Connected {
                            since: chrono::Utc::now(),
                        };
                        Ok(Response::remote_enroll_confirm(Ok(status.clone())))
                    }
                    _ => panic!("unexpected remote test request"),
                }
            }
            fn subscribe(&self) -> Box<dyn EventSubscription> {
                panic!("the test injects the queued event snapshots directly")
            }
        }
        for reason in [StopReason::Removed, StopReason::InUseElsewhere] {
            let source = std::sync::Arc::new(Source(std::sync::Mutex::new(RemoteStatus {
                state: RemoteState::Stopped { reason },
                host_id: Some("7383920468475904".into()),
                account: Some(RemoteAccount {
                    username: "jason".into(),
                    display_name: "Jason".into(),
                }),
                ..Default::default()
            })));
            let client = DaemonClient::new(source.clone());
            let enrolling = client.remote_enroll_start(None, true).unwrap();
            let old_off = ClientEvent {
                name: "remote/status".into(),
                payload: serde_json::to_value(RemoteStatus::default()).unwrap(),
            };
            let current = refresh_event(client.clone(), old_off.clone())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(current.state, enrolling.state);
            source.0.lock().unwrap().state = RemoteState::Confirming {
                account: RemoteAccount {
                    username: "jason".into(),
                    display_name: "Jason".into(),
                },
                expires_at: chrono::Utc::now() + chrono::Duration::minutes(5),
            };
            let current = refresh_event(
                client.clone(),
                ClientEvent {
                    name: "remote/status".into(),
                    payload: serde_json::to_value(enrolling).unwrap(),
                },
            )
            .await
            .unwrap()
            .unwrap();
            assert!(matches!(current.state, RemoteState::Confirming { .. }));
            client.remote_enroll_confirm(true).unwrap();
            let current = refresh_event(client, old_off).await.unwrap().unwrap();
            assert!(matches!(current.state, RemoteState::Connected { .. }));
        }
    }
    #[test]
    fn interactive_commands_and_status_snapshot_include_pin_and_pairing_window() {
        for command in [
            RemoteCommand::Login { server: None },
            RemoteCommand::Pin,
            RemoteCommand::Pair { link: None },
            RemoteCommand::Pair {
                link: Some(
                    "runner://pair?v=1&fp=300c9c9603b92a4b39ed&k=AAAAAAAAAAAAAAAAAAAAAA&r=2".into(),
                ),
            },
            RemoteCommand::ResetIdentity,
        ] {
            assert!(interactive_command(&command).is_some());
        }
        for command in [
            RemoteCommand::Computers,
            RemoteCommand::Status,
            RemoteCommand::Devices,
            RemoteCommand::Revoke {
                fingerprint: "device".into(),
            },
        ] {
            assert!(interactive_command(&command).is_none());
        }
        let value = status_with_trust(&RemoteStatus::default(), &RemoteTrust::default());
        assert_eq!(value["state"]["kind"], "off");
        assert_eq!(value["pairing_window"]["state"], "closed");
        assert_eq!(value["trust"]["pin_set"], false);
        assert_eq!(value["trust"]["pin_locked"], false);
    }

    #[test]
    fn only_person_at_two_terminals_can_login() {
        assert!(login_allowed(true, true, false));
        for input in [
            (false, true, false),
            (true, false, false),
            (true, true, true),
        ] {
            assert!(!login_allowed(input.0, input.1, input.2));
        }
    }
}

#[cfg(test)]
mod computer_tests {
    use super::*;
    use runner_core::protocol::{
        ClientError as ProtocolError, EventSubscription, Request, Response, Transport,
    };
    use std::sync::{Arc, Mutex};

    const SAMPLE_LINK: &str =
        "runner://pair?v=1&fp=300c9c9603b92a4b39ed&k=secret-canary-0123456789&n=Studio&r=42";
    const SAMPLE_FP: &str = "300c 9c96 03b9 2a4b 39ed";

    struct Source(Mutex<Vec<Request>>);
    impl Transport for Source {
        fn call(&self, request: Request) -> Result<Response, ProtocolError> {
            let response = match &request {
                Request::remote_status {} => Response::remote_status(Ok(RemoteStatus::default())),
                Request::remote_computers {} => Response::remote_computers(Ok(Vec::new())),
                Request::remote_forget { computer } => {
                    assert_eq!(computer, "42");
                    Response::remote_forget(Ok(()))
                }
                Request::remote_overview { computer } => {
                    assert_eq!(computer, "42");
                    Response::remote_overview(Ok(runner_core::remote::RemoteOverview(
                        runner_core::companion::Overview {
                            projects: vec![],
                            tabs: vec![],
                            missions: vec![],
                            sessions: Default::default(),
                            sidebar: None,
                            terminal_palette: None,
                        },
                    )))
                }
                Request::remote_pair_open {} => Response::remote_pair_open(Ok(PairingWindowOpen {
                    link: Secret(SAMPLE_LINK.into()),
                    fingerprint: SAMPLE_FP.into(),
                    expires_at: chrono::DateTime::parse_from_rfc3339("2026-12-12T12:05:00Z")
                        .unwrap()
                        .with_timezone(&chrono::Utc),
                    routes: vec![RouteKind::Relay],
                })),
                Request::remote_pair_link { link } => {
                    assert_eq!(link.0, SAMPLE_LINK);
                    Response::remote_pair_link(Ok(Computer {
                        id: SAMPLE_FP.into(),
                        fingerprint: SAMPLE_FP.into(),
                        relay_host_id: Some("42".into()),
                        name: "Studio".into(),
                        online: true,
                        paired: true,
                        available_routes: vec![RouteKind::Relay],
                        ..Default::default()
                    }))
                }
                _ => panic!("unexpected computer command"),
            };
            self.0.lock().unwrap().push(request);
            Ok(response)
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            Box::new(NoEvents)
        }
    }
    struct NoEvents;
    impl EventSubscription for NoEvents {
        fn recv(
            &mut self,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<
                            runner_core::protocol::ClientEvent,
                            runner_core::protocol::EventError,
                        >,
                    > + Send
                    + '_,
            >,
        > {
            Box::pin(std::future::pending())
        }
    }
    #[tokio::test]
    async fn computer_and_pair_commands_make_expected_calls_and_format_json_and_qr() {
        let source = Arc::new(Source(Mutex::new(Vec::new())));
        let client = DaemonClient::new(source.clone());
        for command in [
            RemoteCommand::Computers,
            RemoteCommand::Forget {
                computer: "42".into(),
            },
            RemoteCommand::Overview {
                computer: "42".into(),
            },
        ] {
            assert_eq!(
                execute_connected(&command, true, client.clone(), client.subscribe())
                    .await
                    .unwrap(),
                0
            );
        }

        // Open window with --json prints { link, fingerprint, expires_at, routes }.
        let mut json_out = Vec::new();
        run_pair(None, true, client.clone(), &mut json_out)
            .await
            .unwrap();
        let parsed: serde_json::Value = serde_json::from_slice(&json_out).unwrap();
        assert_eq!(parsed["link"], SAMPLE_LINK);
        assert_eq!(parsed["fingerprint"], SAMPLE_FP);
        assert_eq!(parsed["expires_at"], "2026-12-12T12:05:00Z");
        assert_eq!(parsed["routes"], serde_json::json!(["relay"]));

        // Open window in text mode prints half-block QR, link, fingerprint, routes, and expiry.
        let mut text_out = Vec::new();
        run_pair(None, false, client.clone(), &mut text_out)
            .await
            .unwrap();
        let text = String::from_utf8(text_out).unwrap();
        assert!(text.contains('█') && (text.contains('▀') || text.contains('▄')));
        assert!(text.contains(SAMPLE_LINK));
        assert!(text.contains(SAMPLE_FP));
        assert!(text.contains("Runner relay"));
        assert!(text.contains("2026-12-12T12:05:00+00:00"));

        // Pairing with a valid link prints computer name, fingerprint, and routes.
        let mut pair_out = Vec::new();
        run_pair(Some(SAMPLE_LINK), false, client.clone(), &mut pair_out)
            .await
            .unwrap();
        let pair_text = String::from_utf8(pair_out).unwrap();
        assert!(pair_text.contains("Studio"));
        assert!(pair_text.contains(SAMPLE_FP));
        assert!(pair_text.contains("Runner relay"));

        // Non-URI argument fails without calling the daemon and guides to `runner remote pair`.
        let mut err_out = Vec::new();
        let err = run_pair(Some("42"), false, client.clone(), &mut err_out)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("runner remote pair"));

        // Invalid runner://pair link fails without echoing the secret.
        let bad = "runner://pair?v=1&fp=bad&k=secret-must-not-echo-9999&r=42";
        let err = run_pair(Some(bad), false, client, &mut err_out)
            .await
            .unwrap_err();
        assert!(!err.to_string().contains("secret-must-not-echo-9999"));

        let calls = source.0.lock().unwrap();
        assert_eq!(calls.len(), 9);
        assert!(matches!(calls[1], Request::remote_computers {}));
        assert!(matches!(calls[3], Request::remote_forget { .. }));
        assert!(matches!(calls[5], Request::remote_overview { .. }));
        assert!(matches!(calls[6], Request::remote_pair_open {}));
        assert!(matches!(calls[7], Request::remote_pair_open {}));
        assert!(matches!(calls[8], Request::remote_pair_link { .. }));
        assert!(!format!("{:?}", calls[8]).contains("secret-canary-0123456789"));
    }

    #[test]
    fn parsed_cli_debug_redacts_pairing_link_secret() {
        use clap::Parser as _;
        let canary = "cli-debug-canary-secret-98765";
        let link = format!("runner://pair?v=1&fp=300c9c9603b92a4b39ed&k={canary}&r=42");
        let parsed = crate::command::Cli::try_parse_from(["runner", "remote", "pair", &link])
            .expect("parse remote pair link");
        let debug = format!("{parsed:?}");
        assert!(!debug.contains(canary), "{debug}");
        assert!(debug.contains("[redacted]"), "{debug}");
    }

    #[test]
    fn status_and_computer_formatting_show_lan_listener_and_routes() {
        let status = RemoteStatus {
            lan: LanListenerStatus::Listening {
                interface: "en0".into(),
                ipv4: "192.168.1.42".into(),
                port: 41921,
            },
            direct_port: 41921,
            route_priority: vec![RouteKind::Relay, RouteKind::Lan],
            ..Default::default()
        };
        let rendered = format_status(&status, &RemoteTrust::default());
        assert!(rendered.contains("Local net    listening on 192.168.1.42:41921 (en0)"));
        assert!(rendered.contains("Direct port  41921"));
        assert!(rendered.contains("Routes       Runner relay -> Local network"));

        let active = Computer {
            active_route: Some(RouteKind::Lan),
            active_rtt_ms: Some(2),
            route_pinned: true,
            ..Default::default()
        };
        assert_eq!(
            format_computer_route(&active).as_deref(),
            Some("LAN · 2 ms · pinned")
        );

        let idle = Computer {
            available_routes: vec![RouteKind::Lan, RouteKind::Relay],
            ..Default::default()
        };
        assert_eq!(format_computer_route(&idle).as_deref(), Some("LAN / Relay"));
    }

    #[tokio::test]
    async fn pair_link_uses_shared_parser_and_prints_computer_available_routes() {
        struct PairSource(Vec<RouteKind>);
        impl Transport for PairSource {
            fn call(&self, request: Request) -> runner_core::protocol::ClientResult<Response> {
                match request {
                    Request::remote_pair_link { .. } => {
                        Ok(Response::remote_pair_link(Ok(Computer {
                            id: SAMPLE_FP.into(),
                            fingerprint: SAMPLE_FP.into(),
                            name: "Studio".into(),
                            online: true,
                            paired: true,
                            available_routes: self.0.clone(),
                            ..Default::default()
                        })))
                    }
                    other => panic!("unexpected request: {other:?}"),
                }
            }
            fn subscribe(&self) -> Box<dyn EventSubscription> {
                Box::new(NoEvents)
            }
        }

        // Uppercase scheme parses via shared PairingLink::parse (no case-sensitive CLI prefix check);
        // signed-out LAN+relay link prints only the daemon's live available_routes ([Lan]), agreeing with JSON.
        let uppercase_lan_relay =
            "RUNNER://pair?v=1&fp=300c9c9603b92a4b39ed&k=secret-canary-0123456789&lan=192.168.1.42&r=42";
        let client = DaemonClient::new(Arc::new(PairSource(vec![RouteKind::Lan])));
        let mut out = Vec::new();
        run_pair(Some(uppercase_lan_relay), false, client, &mut out)
            .await
            .unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("Local network"), "{text}");
        assert!(
            !text.contains("Runner relay"),
            "signed-out text output must not advertise Relay from the URI: {text}"
        );

        // Relay-only URI that learned LAN from Welcome prints both routes from available_routes.
        let client =
            DaemonClient::new(Arc::new(PairSource(vec![RouteKind::Lan, RouteKind::Relay])));
        let mut out = Vec::new();
        run_pair(Some(SAMPLE_LINK), false, client, &mut out)
            .await
            .unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("Local network, Runner relay"), "{text}");
    }

    #[test]
    fn pin_confirmation_validates_without_echoing_the_input() {
        for pin in ["000000", "123456", "111111", "121212", "654321"] {
            assert!(confirmed_pin(pin.into(), pin.into()).unwrap().0 == pin);
        }
        assert_eq!(
            confirmed_pin("001234".into(), "001234".into()).unwrap().0,
            "001234"
        );
        for (pin, repeat) in [
            ("123456", "654321"),
            ("12345", "12345"),
            ("1234567", "1234567"),
            ("0123456789", "0123456789"),
            ("１２３４５６", "１２３４５６"),
            ("12345x", "12345x"),
        ] {
            let error = confirmed_pin(pin.into(), repeat.into()).unwrap_err();
            assert!(!error.to_string().contains(pin));
            if pin == repeat {
                assert_eq!(error.to_string(), "The PIN must be exactly six digits.");
            }
        }
        for command in [RemoteCommand::Pin, RemoteCommand::ResetIdentity] {
            assert!(interactive_command(&command).is_some());
        }
        for command in [
            RemoteCommand::Devices,
            RemoteCommand::Revoke {
                fingerprint: "device".into(),
            },
        ] {
            assert!(interactive_command(&command).is_none());
        }
        let value = status_with_trust(&RemoteStatus::default(), &RemoteTrust::default());
        assert_eq!(value["state"]["kind"], "off");
        assert_eq!(value["trust"]["pin_set"], false);
        assert_eq!(value["trust"]["pin_locked"], false);

        let rendered_not_set = format_status(&RemoteStatus::default(), &RemoteTrust::default());
        assert!(rendered_not_set.contains("PIN          not set"));
        let rendered_set = format_status(
            &RemoteStatus::default(),
            &RemoteTrust {
                pin_set: true,
                ..Default::default()
            },
        );
        assert!(rendered_set.contains("PIN          set"));
        let rendered_locked = format_status(
            &RemoteStatus::default(),
            &RemoteTrust {
                pin_set: true,
                pin_locked: true,
                ..Default::default()
            },
        );
        assert!(rendered_locked.contains("PIN          locked — unlock in Settings"));

        let ts_status = RemoteStatus {
            tailscale: TailscaleListenerStatus::Listening {
                interface: "utun4".into(),
                magic_dns: Some("mac-studio.tail1a2b.ts.net".into()),
                ipv4: "100.88.14.2".into(),
                port: 41920,
            },
            route_priority: RouteKind::default_priority(),
            ..Default::default()
        };
        let rendered_ts = format_status(&ts_status, &RemoteTrust::default());
        assert!(rendered_ts.contains(
            "Tailscale    listening on mac-studio.tail1a2b.ts.net (100.88.14.2:41920, utun4)"
        ));
        assert!(rendered_ts.contains("Routes       Local network -> Tailscale -> Runner relay"));

        let ts_ipv6_status = RemoteStatus {
            tailscale: TailscaleListenerStatus::Listening {
                interface: "utun4".into(),
                magic_dns: None,
                ipv4: "fd7a:115c:a1e0::1234".into(),
                port: 41920,
            },
            ..Default::default()
        };
        let rendered_ts_v6 = format_status(&ts_ipv6_status, &RemoteTrust::default());
        assert!(rendered_ts_v6
            .contains("Tailscale    listening on [fd7a:115c:a1e0::1234]:41920 (utun4)"));

        let ts_computer = Computer {
            id: "1111 2222 3333 4444 5555".into(),
            fingerprint: "1111 2222 3333 4444 5555".into(),
            name: "Mac Studio".into(),
            available_routes: vec![RouteKind::Lan, RouteKind::Tailscale, RouteKind::Relay],
            ..Default::default()
        };
        assert_eq!(
            format_computer_route(&ts_computer).as_deref(),
            Some("LAN / Tailscale / Relay")
        );
        let ts_active = Computer {
            active_route: Some(RouteKind::Tailscale),
            active_rtt_ms: Some(4),
            ..ts_computer
        };
        assert_eq!(
            format_computer_route(&ts_active).as_deref(),
            Some("Tailscale · 4 ms")
        );
    }

    #[test]
    fn weak_pin_cli_warning_requires_explicit_confirmation_without_echoing_the_pin() {
        for answer in ["", "\n", "n\n", "no\n", "yes\n", "Y\n"] {
            let mut output = Vec::new();
            let result = confirm_weak_pin(
                Secret("121212".into()),
                &mut std::io::Cursor::new(answer),
                &mut output,
            );
            let accepted = matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes");
            assert_eq!(result.is_ok(), accepted);
            let warning = String::from_utf8(output).unwrap();
            assert!(warning.contains("five tries") && warning.contains("五次尝试"));
            assert!(!warning.contains("121212"));
            match result {
                Ok(pin) => assert!(pin.0 == "121212"),
                Err(error) => assert!(!error.to_string().contains("121212")),
            }
        }
        let mut input = std::io::Cursor::new("n\n");
        let mut output = Vec::new();
        assert!(confirm_weak_pin(Secret("019438".into()), &mut input, &mut output).is_ok());
        assert!(output.is_empty());
        assert_eq!(input.position(), 0);
    }

    #[tokio::test]
    async fn login_completion_keeps_success_when_hint_is_unavailable() {
        use runner_core::protocol::{EventSubscription, Request, Response, Transport};
        struct Source(Option<bool>);
        impl Transport for Source {
            fn call(
                &self,
                request: Request,
            ) -> Result<Response, runner_core::protocol::ClientError> {
                let connected = RemoteStatus {
                    state: RemoteState::Connected {
                        since: chrono::Utc::now(),
                    },
                    ..Default::default()
                };
                Ok(match request {
                    Request::remote_status {} => Response::remote_status(Ok(connected)),
                    Request::remote_enroll_start { .. } => {
                        Response::remote_enroll_start(Ok(connected))
                    }
                    Request::remote_trust {} => Response::remote_trust(
                        self.0
                            .map(|pin_set| RemoteTrust {
                                pin_set,
                                ..Default::default()
                            })
                            .ok_or_else(|| {
                                runner_core::protocol::ClientError::msg("trust unavailable")
                            }),
                    ),
                    _ => panic!("unexpected login request"),
                })
            }
            fn subscribe(&self) -> Box<dyn EventSubscription> {
                Box::new(NoEvents)
            }
        }
        struct NoEvents;
        impl EventSubscription for NoEvents {
            fn recv(
                &mut self,
            ) -> std::pin::Pin<
                Box<
                    dyn std::future::Future<
                            Output = Result<
                                runner_core::protocol::ClientEvent,
                                runner_core::protocol::EventError,
                            >,
                        > + Send
                        + '_,
                >,
            > {
                Box::pin(async { Err(runner_core::protocol::EventError::Closed) })
            }
        }
        for (pin_set, expects_hint) in [(Some(false), true), (Some(true), false), (None, false)] {
            let client = DaemonClient::new(std::sync::Arc::new(Source(pin_set)));
            assert_eq!(
                execute_connected(
                    &RemoteCommand::Login { server: None },
                    false,
                    client.clone(),
                    Box::new(NoEvents),
                )
                .await
                .unwrap(),
                0
            );
            let mut out = Vec::new();
            print_login_pin_hint(client, &mut out).await;
            let text = String::from_utf8(out).unwrap();
            assert_eq!(text.contains("runner remote pin"), expects_hint);
        }
    }

    #[test]
    fn format_status_hides_hosting_fingerprint_for_client_only_profile_and_preserves_json() {
        let fp = "630d cd29 66c4 3366 9112".to_owned();
        let client_only_status = RemoteStatus {
            fingerprint: Some(fp.clone()),
            ..Default::default()
        };
        let client_only_trust = RemoteTrust {
            fingerprint: Some(fp.clone()),
            ..Default::default()
        };
        let text = format_status(&client_only_status, &client_only_trust);
        assert!(
            !text.contains("Fingerprint"),
            "client-only status must hide unused hosting fingerprint:\n{text}"
        );
        // Existing JSON fields stay intact.
        let json = status_with_trust(&client_only_status, &client_only_trust);
        assert_eq!(json["trust"]["fingerprint"], fp);
        assert_eq!(json["fingerprint"], fp);

        // Enabling a direct route, enrollment, pairing window, or incoming device shows Fingerprint.
        let mut lan_status = client_only_status.clone();
        lan_status.lan = LanListenerStatus::Listening {
            interface: "en0".into(),
            ipv4: "192.168.1.20".into(),
            port: 41920,
        };
        assert!(format_status(&lan_status, &client_only_trust).contains(&fp));

        let mut incoming_trust = client_only_trust.clone();
        incoming_trust
            .devices
            .push(runner_core::remote::PairedDevice {
                fingerprint: "1111 2222 3333 4444 5555".into(),
                name: "Laptop".into(),
                public_key: "pub".into(),
                paired_at: chrono::Utc::now(),
                last_seen_at: chrono::Utc::now(),
                connected: false,
                connected_route: None,
                kind: runner_core::remote::DeviceKind::Computer,
            });
        assert!(format_status(&client_only_status, &incoming_trust).contains(&fp));
    }

    #[tokio::test]
    async fn cli_revoke_uses_coverage_api_surfaces_errors_and_timeouts_and_keeps_list_json_shapes()
    {
        use runner_core::{
            protocol::{
                ClientError as ProtocolError, EventSubscription, Request, Response, Transport,
            },
            remote::{DeviceKind, PairedDevice, RemoteRevokeResult},
        };
        struct NoEvents;
        impl EventSubscription for NoEvents {
            fn recv(
                &mut self,
            ) -> std::pin::Pin<
                Box<
                    dyn std::future::Future<
                            Output = Result<
                                runner_core::protocol::ClientEvent,
                                runner_core::protocol::EventError,
                            >,
                        > + Send
                        + '_,
                >,
            > {
                Box::pin(async { Err(runner_core::protocol::EventError::Closed) })
            }
        }
        struct RevokeMock {
            response: std::sync::Mutex<Result<RemoteRevokeResult, ProtocolError>>,
            called_with_coverage: std::sync::atomic::AtomicBool,
            devices: Vec<PairedDevice>,
            computers: Vec<Computer>,
        }
        impl Transport for RevokeMock {
            fn call(&self, request: Request) -> Result<Response, ProtocolError> {
                Ok(match request {
                    Request::remote_status {} => {
                        Response::remote_status(Ok(RemoteStatus::default()))
                    }
                    Request::remote_trust {} => Response::remote_trust(Ok(RemoteTrust {
                        devices: self.devices.clone(),
                        ..Default::default()
                    })),
                    Request::remote_computers {} => {
                        Response::remote_computers(Ok(self.computers.clone()))
                    }
                    Request::remote_revoke_device_with_coverage { .. } => {
                        self.called_with_coverage
                            .store(true, std::sync::atomic::Ordering::SeqCst);
                        Response::remote_revoke_device_with_coverage(
                            self.response.lock().unwrap().clone(),
                        )
                    }
                    other => panic!("unexpected CLI request: {other:?}"),
                })
            }
            fn subscribe(&self) -> Box<dyn EventSubscription> {
                Box::new(NoEvents)
            }
        }

        let device = PairedDevice {
            fingerprint: "1111 2222 3333 4444 5555".into(),
            name: "MacBook Pro".into(),
            public_key: "pub-key".into(),
            paired_at: chrono::Utc::now(),
            last_seen_at: chrono::Utc::now(),
            connected: false,
            connected_route: None,
            kind: DeviceKind::Computer,
        };
        let computer = Computer {
            id: "aaaa bbbb cccc dddd eeee".into(),
            fingerprint: "aaaa bbbb cccc dddd eeee".into(),
            name: "Mac Studio".into(),
            paired: true,
            ..Default::default()
        };

        // 1. Both CLI list JSON shapes remain free of binding/match keys.
        let device_json = serde_json::to_value(std::slice::from_ref(&device)).unwrap();
        let dev_obj = device_json[0].as_object().unwrap();
        for forbidden in [
            "installation",
            "installation_public_key",
            "installation_bindings",
            "matched_computer_id",
            "device_matches",
        ] {
            assert!(
                !dev_obj.contains_key(forbidden),
                "unexpected key {forbidden}"
            );
        }
        let comp_json = serde_json::to_value(std::slice::from_ref(&computer)).unwrap();
        let comp_obj = comp_json[0].as_object().unwrap();
        for forbidden in [
            "installation",
            "installation_public_key",
            "installation_bindings",
            "matched_device_fingerprint",
            "device_matches",
        ] {
            assert!(
                !comp_obj.contains_key(forbidden),
                "unexpected key {forbidden}"
            );
        }

        // 2. Success with installation_blocked = true and false both call coverage RPC cleanly.
        for blocked in [true, false] {
            let mock = std::sync::Arc::new(RevokeMock {
                response: std::sync::Mutex::new(Ok(RemoteRevokeResult {
                    trust: RemoteTrust::default(),
                    installation_blocked: blocked,
                    tailscale_node_blocked: false,
                })),
                called_with_coverage: std::sync::atomic::AtomicBool::new(false),
                devices: vec![device.clone()],
                computers: vec![computer.clone()],
            });
            let code = execute_connected(
                &RemoteCommand::Revoke {
                    fingerprint: device.fingerprint.clone(),
                },
                false,
                DaemonClient::new(mock.clone()),
                Box::new(NoEvents),
            )
            .await
            .unwrap();
            assert_eq!(code, 0);
            assert!(mock
                .called_with_coverage
                .load(std::sync::atomic::Ordering::SeqCst));
        }

        // 3. Actionable daemon failure (restart warning + retry) surfaces verbatim.
        let restart_msg = "Could not save revocation (disk full). Access is restricted while Runner stays running, but a full daemon restart can lose this unsaved restriction. Retry revoking this device.";
        let err_mock = std::sync::Arc::new(RevokeMock {
            response: std::sync::Mutex::new(Err(ProtocolError::msg(restart_msg))),
            called_with_coverage: std::sync::atomic::AtomicBool::new(false),
            devices: vec![device.clone()],
            computers: vec![computer.clone()],
        });
        let err = execute_connected(
            &RemoteCommand::Revoke {
                fingerprint: device.fingerprint.clone(),
            },
            false,
            DaemonClient::new(err_mock),
            Box::new(NoEvents),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("full daemon restart"));
        assert!(err.to_string().contains("Retry revoking"));

        // 4. Timeout reports unknown outcome and tells user to refresh via `runner remote devices`.
        let timeout_mock = std::sync::Arc::new(RevokeMock {
            response: std::sync::Mutex::new(Err(ProtocolError::msg(
                "request remote_revoke_device_with_coverage timed out after 45000 ms",
            ))),
            called_with_coverage: std::sync::atomic::AtomicBool::new(false),
            devices: vec![device.clone()],
            computers: vec![computer],
        });
        let err = execute_connected(
            &RemoteCommand::Revoke {
                fingerprint: device.fingerprint,
            },
            false,
            DaemonClient::new(timeout_mock),
            Box::new(NoEvents),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("outcome is unknown"));
        assert!(err.to_string().contains("runner remote devices"));
    }

    #[tokio::test]
    async fn cli_tailscale_flags_prompts_non_tty_disable_revoke_matrix_and_status() {
        use clap::Parser;
        use runner_core::{
            protocol::{
                ClientError as ProtocolError, EventSubscription, Request, Response, Transport,
            },
            remote::{
                TailscaleAdmissionProbe, TailscaleAdmissionSetResult, TailscaleAdmissionStatus,
                TailscaleOwnerUnavailableReason,
            },
        };
        struct NoEvents;
        impl EventSubscription for NoEvents {
            fn recv(
                &mut self,
            ) -> std::pin::Pin<
                Box<
                    dyn std::future::Future<
                            Output = Result<
                                runner_core::protocol::ClientEvent,
                                runner_core::protocol::EventError,
                            >,
                        > + Send
                        + '_,
                >,
            > {
                Box::pin(async { Err(runner_core::protocol::EventError::Closed) })
            }
        }

        // 1. Clap requires exactly one of --allow-my-devices or --disallow-my-devices.
        #[derive(Parser)]
        struct TestCli {
            #[command(subcommand)]
            cmd: RemoteCommand,
        }
        assert!(TestCli::try_parse_from(["remote", "tailscale"]).is_err());
        assert!(TestCli::try_parse_from([
            "remote",
            "tailscale",
            "--allow-my-devices",
            "--disallow-my-devices",
        ])
        .is_err());
        let allow_cmd =
            TestCli::try_parse_from(["remote", "tailscale", "--allow-my-devices"]).unwrap();
        assert!(interactive_command(&allow_cmd.cmd).is_some());
        let disallow_cmd =
            TestCli::try_parse_from(["remote", "tailscale", "--disallow-my-devices"]).unwrap();
        assert!(interactive_command(&disallow_cmd.cmd).is_none());

        // 2. All 4 revoke coverage combinations produce distinct accurate messages.
        let both = format_revoke_message(true, true);
        let inst_only = format_revoke_message(true, false);
        let node_only = format_revoke_message(false, true);
        let neither = format_revoke_message(false, false);
        assert!(both.contains("Runner installation and Tailscale device"));
        assert!(inst_only.contains("no verified Tailscale device"));
        assert!(node_only.contains("no verified Runner installation"));
        assert!(neither.contains("couldn’t identify the installation or Tailscale device"));
        assert!(neither.contains(
            "https://tailscale.com/docs/features/access-control/device-management/how-to/remove"
        ));

        // 3. Status displays effective Name pairing state cleanly without private IDs.
        let active_status = RemoteStatus {
            tailscale_admission: TailscaleAdmissionStatus {
                saved_allowed: true,
                state: TailscaleAdmissionState::Active,
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(format_status(&active_status, &RemoteTrust::default())
            .contains("Name pairing active (same Tailscale owner)"));
        let suspended_status = RemoteStatus {
            tailscale_admission: TailscaleAdmissionStatus {
                saved_allowed: true,
                state: TailscaleAdmissionState::Suspended,
                reason: Some("Tailscale is disconnected".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(format_status(&suspended_status, &RemoteTrust::default())
            .contains("Name pairing suspended — Tailscale is disconnected"));

        // 4. Mock transport for --allow-my-devices (unavailable, declined, accepted, consent error)
        //    and --disallow-my-devices (no prompt, works when listener off).
        struct TailscaleMock {
            probe: std::sync::Mutex<TailscaleAdmissionProbe>,
            set_result: std::sync::Mutex<TailscaleAdmissionSetResult>,
            set_calls: std::sync::atomic::AtomicUsize,
            disable_calls: std::sync::atomic::AtomicUsize,
        }
        impl Transport for TailscaleMock {
            fn call(&self, request: Request) -> Result<Response, ProtocolError> {
                Ok(match request {
                    Request::remote_tailscale_probe {} => {
                        Response::remote_tailscale_probe(Ok(self.probe.lock().unwrap().clone()))
                    }
                    Request::remote_set_tailscale_admission {
                        enable_listener,
                        allow_my_devices,
                        probe_ref,
                        ..
                    } => {
                        assert!(enable_listener && allow_my_devices);
                        assert!(probe_ref.is_some());
                        self.set_calls
                            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        Response::remote_set_tailscale_admission(Ok(self
                            .set_result
                            .lock()
                            .unwrap()
                            .clone()))
                    }
                    Request::remote_disable_tailscale_admission {} => {
                        self.disable_calls
                            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        Response::remote_disable_tailscale_admission(Ok(RemoteStatus::default()))
                    }
                    other => panic!("unexpected tailscale CLI request: {other:?}"),
                })
            }
            fn subscribe(&self) -> Box<dyn EventSubscription> {
                Box::new(NoEvents)
            }
        }

        let unavailable_probe = TailscaleAdmissionProbe {
            listener_enabled: false,
            direct_port: 41920,
            first_use_suggestion: false,
            saved_allowed: false,
            effective: TailscaleAdmissionStatus::default(),
            verified_owner: None,
            unavailable_reason: Some(TailscaleOwnerUnavailableReason::ProfileAccessDenied),
            unavailable_message: Some(
                "Tailscale denied access to the active profile for this user.".into(),
            ),
        };
        let ok_result = TailscaleAdmissionSetResult {
            status: active_status.clone(),
            copyable_name: Some("studio.tail1a2b.ts.net:42920".into()),
            consent_error: None,
        };
        let mock = std::sync::Arc::new(TailscaleMock {
            probe: std::sync::Mutex::new(unavailable_probe),
            set_result: std::sync::Mutex::new(ok_result.clone()),
            set_calls: std::sync::atomic::AtomicUsize::new(0),
            disable_calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let client = DaemonClient::new(mock.clone());

        // Unavailable/denied profile refuses cleanly without asking for sudo and suggests `runner remote pair`.
        let mut prompt_out = Vec::new();
        let mut out = Vec::new();
        let err = run_tailscale_allow(
            client.clone(),
            false,
            &mut std::io::Cursor::new("y\n"),
            &mut prompt_out,
            &mut out,
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("runner remote pair"));
        assert!(!err.to_string().to_ascii_lowercase().contains("sudo"));
        assert_eq!(mock.set_calls.load(std::sync::atomic::Ordering::SeqCst), 0);

        // Verified owner: declining prompt leaves settings untouched.
        *mock.probe.lock().unwrap() = TailscaleAdmissionProbe {
            listener_enabled: false,
            direct_port: 42920,
            first_use_suggestion: false,
            saved_allowed: false,
            effective: TailscaleAdmissionStatus::default(),
            verified_owner: Some(TailscaleVerifiedOwnerInfo {
                display_name: "Alex".into(),
                login_name: Some("alex@example.com".into()),
                magic_dns_name: Some("studio.tail1a2b.ts.net".into()),
                probe_ref: Secret("probe-opaque-token".into()),
            }),
            unavailable_reason: None,
            unavailable_message: None,
        };
        for decline in ["", "\n", "n\n", "no\n"] {
            let mut prompt_out = Vec::new();
            let mut out = Vec::new();
            let code = run_tailscale_allow(
                client.clone(),
                false,
                &mut std::io::Cursor::new(decline),
                &mut prompt_out,
                &mut out,
            )
            .await
            .unwrap();
            assert_eq!(code, 0);
            let prompt_text = String::from_utf8(prompt_out).unwrap();
            assert!(prompt_text.contains("Alex (alex@example.com)"));
            assert!(prompt_text.contains("Current and future devices"));
            assert!(prompt_text.contains("port 42920"));
            assert!(prompt_text.contains("even if a device leaves Tailscale"));
            assert!(!prompt_text.contains("probe-opaque-token"));
            assert!(String::from_utf8(out).unwrap().contains("No changes made."));
        }
        assert_eq!(mock.set_calls.load(std::sync::atomic::Ordering::SeqCst), 0);

        // Verified owner: affirmative confirmation calls set_tailscale_admission and prints copyable custom-port name.
        let mut prompt_out = Vec::new();
        let mut out = Vec::new();
        let code = run_tailscale_allow(
            client.clone(),
            false,
            &mut std::io::Cursor::new("yes\n"),
            &mut prompt_out,
            &mut out,
        )
        .await
        .unwrap();
        assert_eq!(code, 0);
        assert_eq!(mock.set_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("Tailscale name pairing: active (same Tailscale owner)"));
        assert!(text.contains("MagicDNS     studio.tail1a2b.ts.net:42920"));

        // JSON mode writes prompt to prompt_output and keeps stdout pure valid JSON!
        let mut prompt_out = Vec::new();
        let mut out = Vec::new();
        let code = run_tailscale_allow(
            client.clone(),
            true,
            &mut std::io::Cursor::new("y\n"),
            &mut prompt_out,
            &mut out,
        )
        .await
        .unwrap();
        assert_eq!(code, 0);
        assert!(String::from_utf8(prompt_out)
            .unwrap()
            .contains("Verified Tailscale owner"));
        let parsed_json: serde_json::Value =
            serde_json::from_str(std::str::from_utf8(&out).unwrap()).unwrap();
        assert_eq!(parsed_json["tailscale_admission"]["state"], "active");

        // Partial setup failure (`consent_error: Some(...)`) reports error cleanly.
        mock.set_result.lock().unwrap().consent_error =
            Some("Could not save Tailscale pairing permission.".into());
        let mut prompt_out = Vec::new();
        let mut out = Vec::new();
        let err = run_tailscale_allow(
            client.clone(),
            false,
            &mut std::io::Cursor::new("y\n"),
            &mut prompt_out,
            &mut out,
        )
        .await
        .unwrap_err();
        assert!(err
            .to_string()
            .contains("Could not save Tailscale pairing permission"));

        // --disallow-my-devices works without prompt or TTY.
        let mut out = Vec::new();
        let code = run_tailscale_disallow(client, false, &mut out)
            .await
            .unwrap();
        assert_eq!(code, 0);
        assert_eq!(
            mock.disable_calls.load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        assert!(String::from_utf8(out)
            .unwrap()
            .contains("Tailscale name pairing disabled"));

        // 5. Agent/non-TTY refusal applies to `--allow-my-devices` (including checking stderr
        //    when `--json` writes the disclosure prompt to stderr) but NOT `--disallow-my-devices`.
        assert!(!login_allowed(false, true, false));
        assert!(!login_allowed(true, false, false));
        assert!(!login_allowed(true, true, true));
        assert!(login_allowed(true, true, false));
        assert!(!interactive_prompt_allowed(
            &allow_cmd.cmd,
            true,
            true,
            true,
            false,
            false
        ));
        assert!(interactive_prompt_allowed(
            &allow_cmd.cmd,
            true,
            true,
            false,
            true,
            false
        ));
        assert!(!interactive_prompt_allowed(
            &allow_cmd.cmd,
            true,
            true,
            true,
            true,
            true
        ));
        assert!(interactive_prompt_allowed(
            &allow_cmd.cmd,
            false,
            true,
            true,
            false,
            false
        ));
        assert!(interactive_command(&allow_cmd.cmd).is_some());
        assert!(interactive_command(&disallow_cmd.cmd).is_none());
    }

    #[tokio::test]
    async fn cli_interrupted_confirmation_recovery_by_exact_fingerprint_preserves_reverse_and_sibling(
    ) {
        use runner_core::{
            protocol::{
                ClientError as ProtocolError, EventSubscription, Request, Response, Transport,
            },
            remote::{DeviceKind, PairedDevice, RemoteRevokeResult},
        };
        struct NoEvents;
        impl EventSubscription for NoEvents {
            fn recv(
                &mut self,
            ) -> std::pin::Pin<
                Box<
                    dyn std::future::Future<
                            Output = Result<
                                runner_core::protocol::ClientEvent,
                                runner_core::protocol::EventError,
                            >,
                        > + Send
                        + '_,
                >,
            > {
                Box::pin(async { Err(runner_core::protocol::EventError::Closed) })
            }
        }
        struct RecoveryState {
            devices: Vec<PairedDevice>,
            computers: Vec<Computer>,
            fail_devices: bool,
            revoked_targets: Vec<String>,
        }
        struct RecoveryMock(std::sync::Mutex<RecoveryState>);
        impl Transport for RecoveryMock {
            fn call(&self, request: Request) -> Result<Response, ProtocolError> {
                let mut st = self.0.lock().unwrap();
                Ok(match request {
                    Request::remote_status {} => {
                        Response::remote_status(Ok(RemoteStatus::default()))
                    }
                    Request::remote_trust {} => {
                        if st.fail_devices {
                            Response::remote_trust(Err(ProtocolError::msg(
                                "daemon trust unavailable",
                            )))
                        } else {
                            Response::remote_trust(Ok(RemoteTrust {
                                devices: st.devices.clone(),
                                ..Default::default()
                            }))
                        }
                    }
                    Request::remote_computers {} => {
                        Response::remote_computers(Ok(st.computers.clone()))
                    }
                    Request::remote_revoke_device_with_coverage { fingerprint } => {
                        st.revoked_targets.push(fingerprint.clone());
                        let before = st.devices.len();
                        st.devices.retain(|d| d.fingerprint != fingerprint);
                        assert_eq!(
                            st.devices.len(),
                            before - 1,
                            "revoke must remove ONLY the exact incoming fingerprint"
                        );
                        Response::remote_revoke_device_with_coverage(Ok(RemoteRevokeResult {
                            trust: RemoteTrust {
                                devices: st.devices.clone(),
                                ..Default::default()
                            },
                            installation_blocked: true,
                            tailscale_node_blocked: true,
                        }))
                    }
                    other => panic!("unexpected recovery request: {other:?}"),
                })
            }
            fn subscribe(&self) -> Box<dyn EventSubscription> {
                Box::new(NoEvents)
            }
        }

        let sibling_fp = "1111 2222 3333 4444 5555";
        let attempted_fp = "9999 8888 7777 6666 5555";
        let reverse_computer_fp = "aaaa bbbb cccc dddd eeee";
        let now = chrono::Utc::now();
        let sibling_device = PairedDevice {
            fingerprint: sibling_fp.into(),
            name: "MacBook Pro".into(),
            public_key: "pub-sibling".into(),
            paired_at: now,
            last_seen_at: now,
            connected: true,
            connected_route: Some(RouteKind::Tailscale),
            kind: DeviceKind::Computer,
        };
        let attempted_device = PairedDevice {
            fingerprint: attempted_fp.into(),
            name: "MacBook Pro".into(),
            public_key: "pub-attempted".into(),
            paired_at: now,
            last_seen_at: now,
            connected: false,
            connected_route: None,
            kind: DeviceKind::Computer,
        };
        let reverse_computer = Computer {
            id: reverse_computer_fp.into(),
            fingerprint: reverse_computer_fp.into(),
            name: "MacBook Pro".into(),
            paired: true,
            online: true,
            ..Default::default()
        };

        // 1. Failed listing (`runner remote devices`) returns an error — caller CANNOT treat it
        //    as confirmed absence or recommend blind retry!
        let mock = std::sync::Arc::new(RecoveryMock(std::sync::Mutex::new(RecoveryState {
            devices: vec![sibling_device.clone(), attempted_device.clone()],
            computers: vec![reverse_computer.clone()],
            fail_devices: true,
            revoked_targets: Vec::new(),
        })));
        let mut failed_out = Vec::new();
        let list_err = run_devices(DaemonClient::new(mock.clone()), true, &mut failed_out)
            .await
            .unwrap_err();
        assert!(list_err.to_string().contains("daemon trust unavailable"));
        assert!(failed_out.is_empty());

        // 2. Confirmed absence via REAL CLI `runner remote devices` output (both text and JSON):
        //    only same-name sibling is listed, `attempted_fp` is confirmed absent, and the reverse
        //    computer fingerprint is excluded from incoming devices.
        {
            let mut st = mock.0.lock().unwrap();
            st.fail_devices = false;
            st.devices = vec![sibling_device.clone()];
        }
        let mut absent_json_buf = Vec::new();
        assert_eq!(
            run_devices(DaemonClient::new(mock.clone()), true, &mut absent_json_buf)
                .await
                .unwrap(),
            0
        );
        let absent_json_text = String::from_utf8(absent_json_buf).unwrap();
        let absent_rows: Vec<serde_json::Value> = serde_json::from_str(&absent_json_text).unwrap();
        assert_eq!(absent_rows.len(), 1);
        assert_eq!(absent_rows[0]["fingerprint"], sibling_fp);
        assert_eq!(absent_rows[0]["name"], "MacBook Pro");
        assert!(!absent_json_text.contains(attempted_fp));
        assert!(!absent_json_text.contains(reverse_computer_fp));

        let mut absent_text_buf = Vec::new();
        assert_eq!(
            run_devices(DaemonClient::new(mock.clone()), false, &mut absent_text_buf)
                .await
                .unwrap(),
            0
        );
        let absent_text = String::from_utf8(absent_text_buf).unwrap();
        assert!(absent_text.contains(sibling_fp));
        assert!(!absent_text.contains(attempted_fp));
        assert!(!absent_text.contains(reverse_computer_fp));

        // 3. Committed orphan present alongside same-name sibling AND reverse pairing:
        //    REAL CLI `runner remote devices` output exposes BOTH exact incoming fingerprints
        //    (excluding the reverse computer fingerprint), then targeted
        //    `runner remote revoke "<attempted_fp>"` removes ONLY `attempted_fp`, preserving both
        //    the same-name sibling AND the reverse computer pairing!
        mock.0.lock().unwrap().devices = vec![sibling_device.clone(), attempted_device];
        let mut present_text_buf = Vec::new();
        assert_eq!(
            run_devices(
                DaemonClient::new(mock.clone()),
                false,
                &mut present_text_buf
            )
            .await
            .unwrap(),
            0
        );
        let present_text = String::from_utf8(present_text_buf).unwrap();
        assert!(present_text.contains(sibling_fp));
        assert!(present_text.contains(attempted_fp));
        assert!(!present_text.contains(reverse_computer_fp));

        let code = execute_connected(
            &RemoteCommand::Revoke {
                fingerprint: attempted_fp.into(),
            },
            false,
            DaemonClient::new(mock.clone()),
            Box::new(NoEvents),
        )
        .await
        .unwrap();
        assert_eq!(code, 0);
        let mut post_revoke_json = Vec::new();
        assert_eq!(
            run_devices(DaemonClient::new(mock.clone()), true, &mut post_revoke_json)
                .await
                .unwrap(),
            0
        );
        let post_rows: Vec<serde_json::Value> =
            serde_json::from_str(std::str::from_utf8(&post_revoke_json).unwrap()).unwrap();
        assert_eq!(post_rows.len(), 1);
        assert_eq!(post_rows[0]["fingerprint"], sibling_fp);
        let st = mock.0.lock().unwrap();
        assert_eq!(st.revoked_targets, vec![attempted_fp.to_owned()]);
        assert_eq!(st.devices.len(), 1);
        assert_eq!(st.devices[0].fingerprint, sibling_fp);
        assert_eq!(st.computers.len(), 1);
        assert_eq!(st.computers[0].fingerprint, reverse_computer_fp);
    }

    #[tokio::test]
    async fn tailscale_cli_distinguishes_ip_forwarding_from_owner_failure_and_guides_explicit_link()
    {
        use runner_core::remote::{
            TailscaleAdmissionProbe, TailscaleAdmissionStatus, TailscaleOwnerUnavailableReason,
        };

        struct ForwardingMock(std::sync::Mutex<TailscaleAdmissionProbe>);
        impl Transport for ForwardingMock {
            fn call(&self, request: Request) -> Result<Response, ProtocolError> {
                match request {
                    Request::remote_tailscale_probe {} => {
                        Ok(Response::remote_tailscale_probe(Ok(self
                            .0
                            .lock()
                            .unwrap()
                            .clone())))
                    }
                    other => panic!("unexpected request when forwarding blocks pairing: {other:?}"),
                }
            }
            fn subscribe(&self) -> Box<dyn EventSubscription> {
                Box::new(NoEvents)
            }
        }

        // 1. Forwarding with listener OFF: distinguishes forwarding from owner verification failure,
        //    never suggests sudo or disabling forwarding, and tells user to enable the listener
        //    and run `runner remote pair`.
        let mock = std::sync::Arc::new(ForwardingMock(std::sync::Mutex::new(
            TailscaleAdmissionProbe {
                listener_enabled: false,
                direct_port: 41920,
                first_use_suggestion: false,
                saved_allowed: false,
                effective: TailscaleAdmissionStatus::default(),
                verified_owner: None,
                unavailable_reason: Some(TailscaleOwnerUnavailableReason::IpForwardingEnabled),
                unavailable_message: Some("IP forwarding is enabled on this computer.".into()),
            },
        )));
        let client = DaemonClient::new(mock.clone());
        let mut prompt = Vec::new();
        let mut out = Vec::new();
        let err_off = run_tailscale_allow(
            client.clone(),
            false,
            &mut std::io::Cursor::new("y\n"),
            &mut prompt,
            &mut out,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err_off.contains("IP forwarding"));
        assert!(err_off.contains("owner check did not fail"));
        assert!(err_off.contains("Enable the Tailscale listener"));
        assert!(err_off.contains("runner remote status"));
        assert!(err_off.contains("runner remote pair"));
        assert_eq!(err_off.matches("runner remote pair").count(), 1);
        assert!(!err_off.to_ascii_lowercase().contains("sudo"));
        assert!(!err_off.to_ascii_lowercase().contains("disable"));

        // 2. Forwarding with listener_enabled = true: must NOT falsely claim "already listening"
        //    (config can be enabled while disconnected/port-conflicted); guides checking status first.
        mock.0.lock().unwrap().listener_enabled = true;
        let err_on = run_tailscale_allow(
            client.clone(),
            false,
            &mut std::io::Cursor::new("y\n"),
            &mut prompt,
            &mut out,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err_on.contains("IP forwarding"));
        assert!(!err_on.to_ascii_lowercase().contains("already listening"));
        assert!(err_on.contains("runner remote status"));
        assert!(err_on.contains("runner remote pair"));
        assert_eq!(err_on.matches("runner remote pair").count(), 1);
        assert!(!err_on.to_ascii_lowercase().contains("disable"));

        // 2b. ProfileAccessDenied (with daemon message already mentioning runner remote pair)
        //     must NOT duplicate recovery text!
        {
            let mut probe = mock.0.lock().unwrap();
            probe.unavailable_reason = Some(TailscaleOwnerUnavailableReason::ProfileAccessDenied);
            probe.unavailable_message = Some(
                "Tailscale denied access to the active profile for this user, so pairing by name is unavailable. Use a pairing link (runner remote pair) instead."
                    .into(),
            );
        }
        let err_denied = run_tailscale_allow(
            client,
            false,
            &mut std::io::Cursor::new("y\n"),
            &mut prompt,
            &mut out,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err_denied.contains("denied access"));
        assert!(!err_denied.contains("IP forwarding"));
        assert_eq!(
            err_denied.matches("runner remote pair").count(),
            1,
            "CLI error must not duplicate recovery text: {err_denied}"
        );

        // 3. `runner remote status` (text & JSON) preserves the forwarding reason and typed enum.
        let fwd_status = RemoteStatus {
            tailscale_admission: TailscaleAdmissionStatus {
                saved_allowed: true,
                state: TailscaleAdmissionState::Unavailable,
                reason: Some(
                    "IP forwarding is enabled on this computer, so macOS cannot verify exclusive Tailscale tunnel binding."
                        .into(),
                ),
                unavailable_reason: Some(TailscaleOwnerUnavailableReason::IpForwardingEnabled),
                can_disable: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let text = format_status(&fwd_status, &RemoteTrust::default());
        assert!(text.contains("Name pairing unavailable — IP forwarding is enabled"));
        let json_val = status_with_trust(&fwd_status, &RemoteTrust::default());
        assert_eq!(
            json_val["tailscale_admission"]["unavailable_reason"],
            "ip_forwarding_enabled"
        );
    }
}
