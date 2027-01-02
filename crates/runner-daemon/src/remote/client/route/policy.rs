use super::*;

pub(in super::super) const UPLOAD_UNSUPPORTED_ERROR: &str =
    "Update Runner on the remote computer to paste images or files.";

pub(in super::super) fn delays_route_upgrade(message: &c::ClientMessage) -> bool {
    match message {
        c::ClientMessage::Answer(_)
        | c::ClientMessage::Post(_)
        | c::ClientMessage::UploadStart(_)
        | c::ClientMessage::UploadChunk(_)
        | c::ClientMessage::UploadCancel(_)
        | c::ClientMessage::TerminalPasteUploads(_)
        | c::ClientMessage::Unknown(_) => true,
        c::ClientMessage::Action(action) => !matches!(
            action.as_ref(),
            c::ActionRequest::Role { .. }
                | c::ActionRequest::Crew { .. }
                | c::ActionRequest::Catalog { .. }
                | c::ActionRequest::Folders { .. }
                | c::ActionRequest::Usage { .. }
                | c::ActionRequest::RuntimeTask { .. }
                | c::ActionRequest::WorktreeCheckout { .. }
                | c::ActionRequest::WorktreeList { .. }
                | c::ActionRequest::WorktreeBranches { .. }
                | c::ActionRequest::WorktreeCheck { .. }
                | c::ActionRequest::WorktreeArchivePreview { .. }
        ),
        c::ClientMessage::Hello(_)
        | c::ClientMessage::Overview(_)
        | c::ClientMessage::Feed(_)
        | c::ClientMessage::Follow(_)
        | c::ClientMessage::Unfollow(_)
        | c::ClientMessage::Attach(_)
        | c::ClientMessage::Input(_)
        | c::ClientMessage::TakeControl(_)
        | c::ClientMessage::Viewport(_)
        | c::ClientMessage::Detach(_)
        | c::ClientMessage::StreamPriority(_)
        | c::ClientMessage::AttachmentFetch(_)
        | c::ClientMessage::InstallationProof(_)
        | c::ClientMessage::Ping(_) => false,
    }
}

pub(super) fn delays_route_upgrade_for_claim(message: &c::ClientMessage) -> bool {
    matches!(message, c::ClientMessage::Viewport(_)) || delays_route_upgrade(message)
}

pub(super) fn should_defer_higher_switch(
    has_pending_attachments: bool,
    has_pending_attach: bool,
    has_pending_write: bool,
) -> bool {
    has_pending_attachments || has_pending_attach || has_pending_write
}

pub(super) fn required_worktree_features(message: &c::ClientMessage) -> &'static [&'static str] {
    let c::ClientMessage::Action(action) = message else {
        return &[];
    };
    match action.as_ref() {
        c::ActionRequest::WorktreeCheckout { .. } => &["worktreeCheckout"],
        c::ActionRequest::WorktreeList { .. } => &["worktreeList"],
        c::ActionRequest::WorktreeBranches { .. } => &["worktreeBranches"],
        c::ActionRequest::WorktreeCheck { .. } => &["worktreeCheck"],
        c::ActionRequest::WorktreeArchivePreview { .. } => &["worktreeArchivePreview"],
        c::ActionRequest::WorktreeRemove { .. } => &["worktreeArchivePreview", "worktreeRemove"],
        c::ActionRequest::StartChat {
            worktree: Some(_), ..
        } => &["startChat", "worktreeStart"],
        c::ActionRequest::StartShell {
            worktree: Some(_), ..
        } => &["startShell", "worktreeStart"],
        c::ActionRequest::StartMission {
            worktree: Some(_), ..
        } => &["startMission", "worktreeStart"],
        c::ActionRequest::Resume {
            restore_in_main: true,
            ..
        } => &["resume", "worktreeRestore"],
        c::ActionRequest::ResumeMission {
            restore_in_main: true,
            ..
        } => &["resumeMission", "worktreeRestore"],
        _ => &[],
    }
}

pub(super) fn supports_all_features(features: &HashSet<String>, required: &[&str]) -> bool {
    required.iter().all(|feature| features.contains(*feature))
}

pub(super) fn required_feature_error(
    message: &c::ClientMessage,
    features: &HashSet<String>,
) -> Option<&'static str> {
    let required_worktree = required_worktree_features(message);
    if !required_worktree.is_empty() && !supports_all_features(features, required_worktree) {
        return Some(WORKTREE_UNSUPPORTED_ERROR);
    }
    if let c::ClientMessage::Action(action) = message {
        match action.as_ref() {
            c::ActionRequest::StartMission { crew: None, .. } => {
                if !supports_all_features(
                    features,
                    &["startMission", c::CREWLESS_MISSION_START_FEATURE],
                ) {
                    return Some(CREWLESS_MISSION_UNSUPPORTED_ERROR);
                }
            }
            c::ActionRequest::StartChat {
                initial_prompt,
                create_tab,
                ..
            } => {
                if initial_prompt.is_some()
                    && !supports_all_features(
                        features,
                        &["startChat", c::START_CHAT_PROMPT_FEATURE],
                    )
                {
                    return Some(START_CHAT_PROMPT_UNSUPPORTED_ERROR);
                }
                if *create_tab
                    && !supports_all_features(features, &["startChat", c::CREATE_TAB_FEATURE])
                {
                    return Some(CREATE_TAB_UNSUPPORTED_ERROR);
                }
            }
            c::ActionRequest::StartShell {
                create_tab: true, ..
            } if !supports_all_features(features, &["startShell", c::CREATE_TAB_FEATURE]) => {
                return Some(CREATE_TAB_UNSUPPORTED_ERROR);
            }
            c::ActionRequest::Fork {
                create_tab: true, ..
            } if !supports_all_features(features, &["fork", c::CREATE_TAB_FEATURE]) => {
                return Some(CREATE_TAB_UNSUPPORTED_ERROR);
            }
            _ => {}
        }
    }
    match message {
        c::ClientMessage::Feed(feed)
            if feed.include_all
                && !supports_all_features(features, &["feed", c::FEED_INCLUDE_ALL_FEATURE]) =>
        {
            return Some(runner_core::remote::FEED_INCLUDE_ALL_UNSUPPORTED_ERROR);
        }
        c::ClientMessage::Answer(answer)
            if answer.note.is_some()
                && !supports_all_features(features, &["answer", c::ANSWER_NOTE_FEATURE]) =>
        {
            return Some(runner_core::remote::ANSWER_NOTE_UNSUPPORTED_ERROR);
        }
        c::ClientMessage::UploadStart(_)
        | c::ClientMessage::UploadChunk(_)
        | c::ClientMessage::UploadCancel(_)
            if !features.contains(c::UPLOAD_FEATURE) =>
        {
            return Some(UPLOAD_UNSUPPORTED_ERROR);
        }
        c::ClientMessage::TerminalPasteUploads(_)
            if !features.contains(c::UPLOAD_FEATURE)
                || !features.contains(c::TERMINAL_PASTE_UPLOADS_FEATURE) =>
        {
            return Some(UPLOAD_UNSUPPORTED_ERROR);
        }
        c::ClientMessage::Post(post)
            if !post.uploads.is_empty()
                && (!features.contains(c::UPLOAD_FEATURE)
                    || !features.contains(c::POST_ATTACHMENTS_FEATURE)) =>
        {
            return Some(runner_core::remote::POST_ATTACHMENTS_UNSUPPORTED_ERROR);
        }
        c::ClientMessage::AttachmentFetch(_) if !features.contains(c::POST_ATTACHMENTS_FEATURE) => {
            return Some(runner_core::remote::POST_ATTACHMENTS_UNSUPPORTED_ERROR);
        }
        c::ClientMessage::InstallationProof(_)
            if !features.contains(c::INSTALLATION_PROOF_FEATURE) =>
        {
            return Some("The remote computer does not support installation verification.");
        }
        _ => {}
    }
    None
}

pub(super) fn close_error(code: u16) -> RouteError {
    let reason = match code {
        4401 => "unauthenticated",
        4404 => "notFound",
        4409 => "offline",
        4426 => "channelsUnsupported",
        4429 => "tooManyChannels",
        _ => "routeClosed",
    };
    let message = format!("Remote route closed: {reason} ({code}).");
    if code == 1006 {
        RouteError::transport(message)
    } else {
        RouteError::protocol(message)
    }
}

pub(super) fn direct_route_closed(route: RouteKind) -> &'static str {
    match route {
        RouteKind::Tailscale => "Tailscale route closed.",
        _ => "Local network route closed.",
    }
}

pub(super) fn direct_pairing_failed(route: RouteKind) -> &'static str {
    match route {
        RouteKind::Tailscale => "Tailscale pairing failed.",
        _ => "Local network pairing failed.",
    }
}

pub(super) fn direct_pairing_timed_out(route: RouteKind) -> &'static str {
    match route {
        RouteKind::Tailscale => "Tailscale pairing timed out.",
        _ => "Local network pairing timed out.",
    }
}

pub(super) fn direct_timeout_for(target: &DialTarget) -> Option<Duration> {
    match target {
        DialTarget::Lan(_) => Some(DIRECT_LAN_TIMEOUT),
        DialTarget::Tailscale(_) => Some(DIRECT_TAILSCALE_TIMEOUT),
        DialTarget::Relay { .. } => None,
    }
}

pub(super) fn direct_route_unavailable(route: RouteKind) -> &'static str {
    match route {
        RouteKind::Tailscale => "Tailscale route unavailable.",
        _ => "Local network route unavailable.",
    }
}

pub(super) fn direct_route_timed_out(route: RouteKind) -> &'static str {
    match route {
        RouteKind::Tailscale => "Tailscale connection timed out.",
        _ => "Local network connection timed out.",
    }
}

pub(in super::super) fn classify_direct_open_failure(
    f: &transport::Failure,
) -> DirectProbeFailureKind {
    match f.code.as_str() {
        "timed_out" | "timeout" => DirectProbeFailureKind::TimedOut,
        "connection_refused" => DirectProbeFailureKind::ConnectionRefused,
        "host_mismatch" => DirectProbeFailureKind::HostMismatch,
        "unreachable" => DirectProbeFailureKind::Unreachable,
        _ if f.message.to_ascii_lowercase().contains("timed out") => {
            DirectProbeFailureKind::TimedOut
        }
        _ if f.message.to_ascii_lowercase().contains("refused") => {
            DirectProbeFailureKind::ConnectionRefused
        }
        _ => DirectProbeFailureKind::Unreachable,
    }
}

pub(super) fn is_fatal_connect_message(message: &str) -> bool {
    ["unknownDevice", "pinned", "badHandshake", "Pair with"]
        .iter()
        .any(|s| message.contains(s))
}

pub(super) fn sanitize_direct_lost_error(
    active_route: RouteKind,
    cancelled: bool,
    error: RouteError,
) -> RouteError {
    if active_route != RouteKind::Relay
        && !cancelled
        && [
            "unknownDevice",
            "pinLocked",
            "pinned",
            "badHandshake",
            "Pair with",
            "identity does not match",
        ]
        .iter()
        .any(|s| error.message.contains(s))
    {
        RouteError::transport(direct_route_unavailable(active_route))
    } else {
        error
    }
}

pub(super) fn merge_close_outcome(
    current: Option<liveness::CloseOutcome>,
    next: Option<liveness::CloseOutcome>,
) -> Option<liveness::CloseOutcome> {
    match (current, next) {
        (Some(liveness::CloseOutcome::TimedOut), _)
        | (_, Some(liveness::CloseOutcome::TimedOut)) => Some(liveness::CloseOutcome::TimedOut),
        (Some(liveness::CloseOutcome::Sent), _) | (_, Some(liveness::CloseOutcome::Sent)) => {
            Some(liveness::CloseOutcome::Sent)
        }
        (a, b) => a.or(b),
    }
}

pub(super) struct DialPlanPartition {
    pub(super) has_direct_in_plan: bool,
    pub(super) preferred_directs: Vec<DialTarget>,
    pub(super) relay: Option<DialTarget>,
    pub(super) trailing_directs: Vec<DialTarget>,
}

pub(super) enum DialPlanChoice {
    Empty(ConnectFailure),
    Ready(DialPlanPartition),
}

pub(super) fn select_dial_plan(
    mut plan: Vec<DialTarget>,
    skip_route: Option<RouteKind>,
    active_cooldown: Option<Duration>,
) -> DialPlanChoice {
    let has_direct_in_plan = plan
        .iter()
        .any(|target| !matches!(target, DialTarget::Relay { .. }));
    if let Some(skipped) = skip_route {
        if plan.iter().any(|target| target.kind() != skipped) {
            plan.retain(|target| target.kind() != skipped);
        }
    }
    if active_cooldown.is_some() {
        plan.retain(|target| !matches!(target, DialTarget::Relay { .. }));
    }
    if plan.is_empty() {
        if let Some(remaining) = active_cooldown {
            return DialPlanChoice::Empty(ConnectFailure {
                message: "Remote relay rate limited; waiting to retry.".into(),
                after: (!has_direct_in_plan).then_some(remaining),
                relay_after: None,
                fatal: false,
                stop_plan: false,
                has_direct: has_direct_in_plan,
                attempted_relay: None,
            });
        }
        return DialPlanChoice::Empty(ConnectFailure {
            message: "This computer is offline.".into(),
            after: None,
            relay_after: None,
            fatal: false,
            stop_plan: false,
            has_direct: false,
            attempted_relay: None,
        });
    }

    let relay_idx = plan
        .iter()
        .position(|target| matches!(target, DialTarget::Relay { .. }));
    let (preferred_directs, relay, trailing_directs) = match relay_idx {
        Some(idx) => {
            let mut trailing = plan.split_off(idx);
            let relay = Some(trailing.remove(0));
            (plan, relay, trailing)
        }
        None => (plan, None, Vec::new()),
    };
    DialPlanChoice::Ready(DialPlanPartition {
        has_direct_in_plan,
        preferred_directs,
        relay,
        trailing_directs,
    })
}

pub(super) fn should_start_relay_with_head_start(direct_count: usize, has_relay: bool) -> bool {
    direct_count > 0 && has_relay
}

pub(super) fn select_best_connected<T>(mut connected: Vec<(usize, T)>) -> Option<(usize, T)> {
    if connected.is_empty() {
        return None;
    }
    connected.sort_by_key(|(idx, _)| *idx);
    connected.into_iter().next()
}

pub(super) fn split_higher_tasks<V>(
    tasks: HashMap<usize, V>,
    winner_idx: usize,
) -> (HashMap<usize, V>, Vec<V>) {
    let mut higher = HashMap::new();
    let mut lower_or_equal = Vec::new();
    for (idx, value) in tasks {
        if idx < winner_idx {
            higher.insert(idx, value);
        } else {
            lower_or_equal.push(value);
        }
    }
    (higher, lower_or_equal)
}

pub(super) fn relay_failure_stops_race(stop_plan: bool, pending_directs: usize) -> bool {
    stop_plan && pending_directs == 0
}

pub(super) fn pick_race_failure(
    relay_failure: Option<ConnectFailure>,
    last_direct_failure: Option<ConnectFailure>,
) -> Option<ConnectFailure> {
    relay_failure.or(last_direct_failure)
}

pub(super) fn finalize_connect_failure(
    failure: Option<ConnectFailure>,
    has_direct_in_plan: bool,
    fresh_relay_after: Option<Duration>,
    attempted_relay: Option<Box<DialTarget>>,
) -> ConnectFailure {
    let mut failure = failure.unwrap_or_else(|| ConnectFailure {
        message: "This computer is offline.".into(),
        after: None,
        relay_after: None,
        fatal: false,
        stop_plan: false,
        has_direct: has_direct_in_plan,
        attempted_relay: None,
    });
    failure.relay_after = None;
    failure.has_direct = has_direct_in_plan;
    failure.attempted_relay = attempted_relay;
    if has_direct_in_plan {
        failure.after = None;
        if !failure.stop_plan {
            failure.fatal = false;
        }
    } else {
        failure.after = failure.after.or(fresh_relay_after);
    }
    failure
}

pub(in super::super) fn higher_route_targets_for_plan(
    plan: Vec<DialTarget>,
    active: &DialTarget,
) -> (bool, Vec<DialTarget>) {
    let active_allowed = plan.iter().any(|target| target.same_target(active));
    let higher = plan
        .into_iter()
        .take_while(|target| !target.same_target(active))
        .collect();
    (active_allowed, higher)
}

pub(super) fn targets_changed(next: &[DialTarget], current: &[DialTarget]) -> bool {
    next.len() != current.len()
        || next
            .iter()
            .zip(current.iter())
            .any(|(a, b)| !a.same_target(b))
}

pub(super) fn higher_probe_delay(
    higher_targets: &[DialTarget],
    backoff_idx: usize,
    relay_cooldown: impl FnOnce() -> Option<Duration>,
) -> (Duration, usize) {
    let idx = backoff_idx.min(HIGHER_ROUTE_PROBE_BACKOFF.len() - 1);
    let mut delay = HIGHER_ROUTE_PROBE_BACKOFF[idx];
    if !higher_targets.is_empty()
        && higher_targets
            .iter()
            .all(|target| matches!(target, DialTarget::Relay { .. }))
    {
        if let Some(remaining) = relay_cooldown() {
            delay = delay.max(remaining);
        }
    }
    let next_idx = (idx + 1).min(HIGHER_ROUTE_PROBE_BACKOFF.len() - 1);
    (delay, next_idx)
}

pub(super) enum HigherProbePlan {
    WaitCooldown(Duration),
    Probe {
        targets: Vec<DialTarget>,
        next_retry_s: u64,
    },
}

pub(super) fn select_higher_probe_plan(
    higher_targets: &[DialTarget],
    relay_cooldown: impl FnOnce() -> Option<Duration>,
    backoff_idx: usize,
) -> Option<HigherProbePlan> {
    if higher_targets.is_empty() {
        return None;
    }
    let relay_cd = if higher_targets
        .iter()
        .any(|target| matches!(target, DialTarget::Relay { .. }))
    {
        relay_cooldown()
    } else {
        None
    };
    let targets: Vec<DialTarget> = higher_targets
        .iter()
        .filter(|target| relay_cd.is_none() || !matches!(target, DialTarget::Relay { .. }))
        .cloned()
        .collect();
    if targets.is_empty() {
        relay_cd.map(HigherProbePlan::WaitCooldown)
    } else {
        let retry_idx = backoff_idx.min(HIGHER_ROUTE_PROBE_BACKOFF.len() - 1);
        Some(HigherProbePlan::Probe {
            targets,
            next_retry_s: HIGHER_ROUTE_PROBE_BACKOFF[retry_idx].as_secs(),
        })
    }
}

pub(super) fn should_accept_probed_route(
    changed_during_recheck: bool,
    current_higher: &[DialTarget],
    candidate: &DialTarget,
) -> bool {
    !changed_during_recheck
        && current_higher
            .iter()
            .any(|target| target.same_target(candidate))
}

pub(super) fn select_initial_refresh_relay_target(
    plan: Vec<DialTarget>,
    attempted_relay: Option<&DialTarget>,
    same_account: bool,
    relay_cooldown_active: bool,
) -> Option<DialTarget> {
    if !same_account || relay_cooldown_active {
        return None;
    }
    plan.into_iter()
        .find(|target| matches!(target, DialTarget::Relay { .. }))
        .filter(|target| attempted_relay.is_none_or(|prev| !prev.same_target(target)))
}

pub(super) fn reconnect_grace_exhausted(
    ever_connected: bool,
    offline: bool,
    directory_offline: bool,
    recovery_failures: u32,
    disconnected_elapsed: Option<Duration>,
    retry_after: Option<Duration>,
) -> bool {
    !ever_connected
        || offline
        || directory_offline
        || recovery_failures >= RECONNECT_GRACE_ATTEMPTS
        || disconnected_elapsed.is_some_and(|elapsed| {
            elapsed >= RECONNECT_GRACE_DURATION
                || retry_after
                    .is_some_and(|after| elapsed.saturating_add(after) >= RECONNECT_GRACE_DURATION)
        })
}

pub(super) fn respect_retry_after_on_backoff(
    retry_after: Option<Duration>,
    has_direct: bool,
) -> bool {
    retry_after.is_some() && !has_direct
}
