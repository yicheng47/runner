use super::{
    persistence::Saved,
    store::{Identity, Secrets},
    transport::Failure,
};
use chrono::{DateTime, Duration, Utc};
use runner_core::remote::{self, *};
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) const IDLE_PING_SECS: i64 = 10;
pub(super) const PONG_TIMEOUT_SECS: i64 = 5;
pub(super) const PROBE_TIMEOUT_SECS: i64 = 3;

// Trust-save completions outlive the remote task, so its generation cannot restart at zero.
static PAIRING_GENERATION: AtomicU64 = AtomicU64::new(1);
static IDENTITY_GENERATION: AtomicU64 = AtomicU64::new(1);

fn next_pairing_generation() -> u64 {
    PAIRING_GENERATION.fetch_add(1, Ordering::Relaxed)
}

pub(super) fn next_identity_generation() -> u64 {
    IDENTITY_GENERATION.fetch_add(1, Ordering::Relaxed)
}

#[derive(Debug)]
pub enum Command {
    #[cfg(test)]
    TestSocket(super::transport::TestSocket),
    #[cfg(test)]
    TestDeadline,
    #[cfg(test)]
    TestClaimDeadline,
    #[cfg(test)]
    TestTextAtClaimDeadline(String),
    Start {
        origin: Option<String>,
        confirm_account: bool,
        owner: Option<u64>,
    },
    Confirm(bool),
    Cancel,
    Pause(bool),
    SetLan {
        enabled: bool,
        port: Option<u16>,
    },
    SetTailscale {
        enabled: bool,
        port: Option<u16>,
    },
    TailscaleProbe,
    SetTailscaleAdmission {
        enable_listener: bool,
        allow_my_devices: bool,
        port: Option<u16>,
        probe_ref: Option<Secret>,
    },
    DisableTailscaleAdmission,
    SetRoutePriority(Vec<RouteKind>),
    Retry,
    Logout,
    ResetIdentity(Identity),
    SetPin(Secret),
    UnlockPin,
    OpenPairingWindow,
    ClosePairingWindow,
    RevokeDevice(String),
    RecordPaired {
        public_key: Vec<u8>,
        name: String,
    },
    OwnerGone(u64),
    Shutdown,
}
#[derive(Debug)]
pub enum Input {
    Command(Command),
    Started(Result<StartResponse, Failure>),
    Polled(Result<PollResponse, Failure>),
    Failure(Failure),
    Welcome {
        host_id: String,
        name: String,
        account: Account,
    },
    Text(String),
    Frame,
    Probe,
    Deadline,
    Sleep,
    Wake,
}
#[derive(Debug)]
pub enum Effect {
    Log(String),
    Start(StartRequest),
    Poll(PollRequest),
    Connect,
    Ping,
    Close,
    Store,
    Save,
    SaveIdentity,
    SaveTrust,
    Delete(String),
    SignOut {
        origin: String,
        credential: Secret,
        name: String,
        account: String,
    },
}
struct Enrollment {
    key: HostKey,
    device: Secret,
    confirm: bool,
    owner: Option<u64>,
    interval: i64,
    recovery_end: DateTime<Utc>,
    start_deadline: DateTime<Utc>,
}
#[derive(Default)]
pub struct Machine {
    pub host: HostInfo,
    pub identity: Option<Identity>,
    pub trust: super::trust::Trust,
    fingerprint: std::sync::OnceLock<Option<String>>,
    pub(super) identity_generation: u64,
    pub(super) pairing_generation: u64,
    pub(super) pin_generation: u64,
    pub(super) link_generation: u64,
    pub(super) tailscale_policy_generation: u64,
    pub(super) trust_reconciled_revision: u64,
    pub(super) in_recovery: bool,
    pub status: RemoteStatus,
    pub saved: Option<Saved>,
    pub secrets: Option<Secrets>,
    enrollment: Option<Enrollment>,
    pub deadline: Option<DateTime<Utc>>,
    attempt: u32,
    welcome_at: Option<DateTime<Utc>>,
    last_frame: Option<DateTime<Utc>>,
    awaiting_pong: bool,
    poll_attempt: u32,
    pub shutting_down: bool,
    pub sleeping: bool,
    resume_on_wake: bool,
    retry_after_until: Option<DateTime<Utc>>,
}
impl Machine {
    #[cfg(test)]
    pub(super) fn mark_connected_for_test(&mut self, now: DateTime<Utc>) {
        self.status.state = RemoteState::Connected { since: now };
        self.welcome_at = Some(now);
        self.last_frame = Some(now);
        self.awaiting_pong = false;
        self.deadline = Some(now + Duration::seconds(IDLE_PING_SECS));
    }

    pub fn set_identity(&mut self, identity: Option<Identity>) {
        self.identity = identity;
        self.fingerprint.take();
    }

    pub fn host_public_key(&self) -> Option<String> {
        self.identity
            .as_ref()
            .and_then(|identity| identity.host_key().ok())
            .map(|key| encode_key(&key.public))
    }

    pub fn advance_identity_generation(&mut self) -> u64 {
        self.identity_generation = next_identity_generation();
        self.pairing_generation = next_pairing_generation();
        self.pin_generation = next_pairing_generation();
        self.link_generation = next_pairing_generation();
        self.tailscale_policy_generation = next_pairing_generation();
        self.trust_reconciled_revision = 0;
        self.identity_generation
    }

    pub(super) fn advance_tailscale_policy_generation(&mut self) -> u64 {
        self.tailscale_policy_generation = next_pairing_generation();
        self.tailscale_policy_generation
    }

    pub fn has_pending_enrollment(&self) -> bool {
        self.enrollment.is_some() || self.deadline.is_some()
    }

    pub fn clear_for_reset(&mut self) {
        self.off();
        self.in_recovery = false;
        self.trust = super::trust::Trust::default();
        self.status.state = RemoteState::Off;
        self.status.account = None;
        self.status.host_id = None;
        self.status.fingerprint = None;
        self.status.tailscale_admission = TailscaleAdmissionStatus::default();
        self.tailscale_policy_generation = next_pairing_generation();
    }

    pub fn trust(&self) -> RemoteTrust {
        RemoteTrust {
            fingerprint: self
                .fingerprint
                .get_or_init(|| {
                    self.identity
                        .as_ref()
                        .and_then(|i| i.host_key().ok())
                        .map(|k| fingerprint(&k.public))
                })
                .clone(),
            pin_set: self.identity.as_ref().is_some_and(|i| i.pin.is_some()),
            pin_locked: self.trust.pin_locked,
            devices: self.trust.devices.clone(),
        }
    }

    pub fn wake_for_manual_command(&mut self) {
        self.sleeping = false;
        self.resume_on_wake = false;
    }
    pub fn poll_deadline(&self) -> Option<DateTime<Utc>> {
        self.enrollment.as_ref().map(|e| e.recovery_end)
    }

    pub fn can_retry(&self) -> bool {
        matches!(
            self.status.state,
            RemoteState::Reconnecting { .. }
                | RemoteState::Stopped {
                    reason: StopReason::Removed | StopReason::InUseElsewhere
                }
        ) && self.secrets.is_some()
    }

    #[cfg(test)]
    pub fn restore(
        saved: Option<Saved>,
        secrets: Option<Secrets>,
        now: DateTime<Utc>,
    ) -> (Self, Vec<Effect>) {
        Self::restore_with_sleep(saved, secrets, now, false)
    }

    pub fn restore_recovery(
        saved: Option<Saved>,
        secrets: Option<Secrets>,
        error: String,
        sleeping: bool,
    ) -> Self {
        let mut m = Self {
            saved,
            secrets,
            identity_generation: next_identity_generation(),
            pairing_generation: next_pairing_generation(),
            pin_generation: next_pairing_generation(),
            link_generation: next_pairing_generation(),
            tailscale_policy_generation: next_pairing_generation(),
            trust_reconciled_revision: 0,
            in_recovery: true,
            sleeping,
            ..Self::default()
        };
        if let Some(s) = &m.saved {
            m.status.origin = s.origin.clone();
            m.status.account = Some(s.account.clone());
            m.status.host_name = Some(s.host_name.clone());
            m.status.fingerprint = Some(s.fingerprint.clone());
            if s.activated && s.stopped.is_none() && m.secrets.is_some() {
                m.status.host_id = Some(s.host_id.clone());
            }
        }
        m.status.state = RemoteState::Off;
        m.status.last_error = Some(error);
        m
    }

    pub fn restore_with_sleep(
        saved: Option<Saved>,
        secrets: Option<Secrets>,
        now: DateTime<Utc>,
        sleeping: bool,
    ) -> (Self, Vec<Effect>) {
        let mut m = Self {
            saved,
            secrets,
            identity_generation: next_identity_generation(),
            pairing_generation: next_pairing_generation(),
            pin_generation: next_pairing_generation(),
            link_generation: next_pairing_generation(),
            tailscale_policy_generation: next_pairing_generation(),
            sleeping,
            ..Self::default()
        };
        let mut effects = Vec::new();
        if let Some(s) = &m.saved {
            m.status.origin = s.origin.clone();
            m.status.account = Some(s.account.clone());
            m.status.host_id = Some(s.host_id.clone());
            m.status.host_name = Some(s.host_name.clone());
            m.status.fingerprint = Some(s.fingerprint.clone());
            if m.secrets.is_none() {
                m.saved = None;
                m.status.host_id = None;
                m.status.state = RemoteState::Stopped {
                    reason: StopReason::Removed,
                };
                effects.push(Effect::Delete(m.status.origin.clone()));
            } else if !s.activated && now >= s.claim_expires_at {
                m.expire(&mut effects);
            } else if let Some(reason) = s.stopped {
                m.status.state = RemoteState::Stopped { reason };
                m.deadline = (!s.activated).then_some(s.claim_expires_at);
            } else if s.paused {
                m.status.state = RemoteState::Paused;
                m.deadline = (!s.activated).then_some(s.claim_expires_at);
            } else {
                m.connect(now, &mut effects);
            }
        }
        (m, effects)
    }
    pub(super) fn invalidate_link_pairing(&mut self) {
        self.link_generation = next_pairing_generation();
    }

    pub fn step(
        &mut self,
        input: Input,
        now: DateTime<Utc>,
        rng: &mut impl FnMut() -> u64,
    ) -> Result<(Vec<Effect>, Option<DateTime<Utc>>), String> {
        let mut effects = Vec::new();
        let mut input = input;
        match &input {
            Input::Sleep => self.sleeping = true,
            Input::Wake => self.sleeping = false,
            _ => {}
        }
        let failure = match &mut input {
            Input::Started(Err(f)) | Input::Polled(Err(f)) | Input::Failure(f) => Some(f),
            _ => None,
        };
        if let Some(failure) = failure {
            failure.message = remote::redact(&failure.message);
            if let Some(e) = &self.enrollment {
                if !e.device.0.is_empty() {
                    failure.message = failure.message.replace(&e.device.0, "[redacted]");
                }
            }
            effects.push(Effect::Log(format!("remote: {}", failure.message)));
        }
        if matches!(input, Input::Started(_) | Input::Deadline | Input::Probe)
            && self.start_deadline().is_some_and(|at| now >= at)
        {
            self.timeout_start();
            return Ok((effects, self.deadline));
        }
        if !self.in_recovery
            && self
                .saved
                .as_ref()
                .is_some_and(|s| !s.activated && now >= s.claim_expires_at)
            && !matches!(
                input,
                Input::Command(
                    Command::Logout
                        | Command::ResetIdentity(_)
                        | Command::SetPin(_)
                        | Command::UnlockPin
                        | Command::ClosePairingWindow
                        | Command::RevokeDevice(_)
                        | Command::RecordPaired { .. }
                        | Command::Shutdown
                )
            )
        {
            self.expire(&mut effects);
            return Ok((effects, self.deadline));
        }
        match input {
            Input::Command(command) => match command {
                #[cfg(test)]
                Command::TestSocket(_) => {
                    return Err("Test socket belongs to the socket loop".into())
                }
                #[cfg(test)]
                Command::TestDeadline => return self.step(Input::Deadline, now, rng),
                #[cfg(test)]
                Command::TestClaimDeadline => {
                    return self.step(
                        Input::Deadline,
                        self.saved
                            .as_ref()
                            .map(|s| s.claim_expires_at)
                            .unwrap_or(now),
                        rng,
                    )
                }
                #[cfg(test)]
                Command::TestTextAtClaimDeadline(text) => {
                    return self.step(
                        Input::Text(text),
                        self.saved
                            .as_ref()
                            .map(|s| s.claim_expires_at)
                            .unwrap_or(now),
                        rng,
                    )
                }
                Command::Start {
                    origin,
                    confirm_account,
                    owner,
                } => {
                    if self.sleeping {
                        return Err(super::SLEEPING_ERROR.into());
                    }
                    if !matches!(
                        self.status.state,
                        RemoteState::Off
                            | RemoteState::Stopped { .. }
                            | RemoteState::Enrolling { .. }
                    ) {
                        return Err(
                            "This computer is already connected. Run `runner remote logout` first."
                                .into(),
                        );
                    }
                    let key = self
                        .identity
                        .as_ref()
                        .ok_or("Host identity is unavailable")?
                        .host_key()?;
                    let origin = canonical_origin(origin.as_deref().unwrap_or(&self.status.origin))
                        .map_err(str::to_owned)?;
                    if self.secrets.is_some() {
                        self.logout(&mut effects);
                    }
                    let lan = self.status.lan.clone();
                    let tailscale = self.status.tailscale.clone();
                    let tailscale_admission = self.status.tailscale_admission.clone();
                    let direct_port = self.status.direct_port;
                    let route_priority = self.status.route_priority.clone();
                    let pairing_window = self.status.pairing_window.clone();
                    self.status = RemoteStatus {
                        origin,
                        fingerprint: Some(fingerprint(&key.public)),
                        lan,
                        tailscale,
                        tailscale_admission,
                        direct_port,
                        route_priority,
                        pairing_window,
                        ..RemoteStatus::default()
                    };
                    effects.push(Effect::Start(StartRequest {
                        host: self.host.clone(),
                        host_key: encode_key(&key.public),
                    }));
                    self.enrollment = Some(Enrollment {
                        key,
                        device: Secret::default(),
                        confirm: confirm_account,
                        owner,
                        interval: 5,
                        recovery_end: now,
                        start_deadline: now + Duration::seconds(30),
                    });
                    self.deadline = None;
                    self.poll_attempt = 0;
                }
                Command::Confirm(allow) => {
                    if !matches!(self.status.state, RemoteState::Confirming { .. }) {
                        return Err("No account is waiting for confirmation.".into());
                    }
                    if allow {
                        self.enrollment = None;
                        effects.push(Effect::Store);
                        self.connect(now, &mut effects);
                    } else {
                        self.logout(&mut effects);
                    }
                }
                Command::Cancel => {
                    if !matches!(self.status.state, RemoteState::Enrolling { .. }) {
                        return Err("No enrollment is waiting for approval.".into());
                    }
                    self.off();
                }
                Command::OwnerGone(owner) => {
                    if self
                        .enrollment
                        .as_ref()
                        .is_some_and(|e| e.confirm && e.owner == Some(owner))
                    {
                        if self.secrets.is_some() {
                            self.logout(&mut effects);
                        } else {
                            self.off();
                        }
                    }
                }
                Command::Pause(paused) => {
                    let s = self
                        .saved
                        .as_mut()
                        .ok_or("This computer is not connected.")?;
                    if matches!(
                        self.status.state,
                        RemoteState::Confirming { .. } | RemoteState::Stopped { .. }
                    ) {
                        return Err("Remote access cannot be paused in this state.".into());
                    }
                    s.paused = paused;
                    effects.push(Effect::Save);
                    if paused {
                        self.pairing_generation = next_pairing_generation();
                        self.resume_on_wake = false;
                        self.status.state = RemoteState::Paused;
                        self.awaiting_pong = false;
                        self.deadline = (!s.activated).then_some(s.claim_expires_at);
                        effects.push(Effect::Close);
                    } else {
                        self.connect(now, &mut effects);
                    }
                }
                Command::Retry => {
                    if self.sleeping {
                        return Err(super::SLEEPING_ERROR.into());
                    }
                    if !matches!(
                        self.status.state,
                        RemoteState::Reconnecting { .. }
                            | RemoteState::Stopped {
                                reason: StopReason::Removed | StopReason::InUseElsewhere
                            }
                    ) || self.secrets.is_none()
                    {
                        return Err("Remote access cannot be retried in this state.".into());
                    }
                    self.retry_after_until = None;
                    if let Some(s) = &mut self.saved {
                        s.stopped = None;
                        effects.push(Effect::Save);
                    }
                    self.connect(now, &mut effects);
                }
                Command::Logout => {
                    self.logout(&mut effects);
                }
                Command::ResetIdentity(identity) => {
                    self.logout(&mut effects);
                    self.advance_identity_generation();
                    let next_fingerprint = identity.host_key().ok().map(|k| fingerprint(&k.public));
                    self.set_identity(Some(identity));
                    if !matches!(self.status.lan, LanListenerStatus::Off)
                        || !matches!(self.status.tailscale, TailscaleListenerStatus::Off)
                    {
                        self.status.fingerprint = next_fingerprint;
                    }
                    self.trust = super::trust::Trust::default();
                    effects.extend([Effect::SaveIdentity, Effect::SaveTrust]);
                }
                Command::SetPin(pin) => {
                    super::trust::validate_pin(&pin.0)?;
                    self.identity
                        .as_mut()
                        .ok_or("Host identity is unavailable")?
                        .pin = Some(pin);
                    self.pin_generation = next_pairing_generation();
                    effects.push(Effect::SaveIdentity);
                }
                Command::UnlockPin => {
                    self.trust.unlock();
                    effects.push(Effect::SaveTrust);
                }
                Command::SetLan { .. }
                | Command::SetTailscale { .. }
                | Command::TailscaleProbe
                | Command::SetTailscaleAdmission { .. }
                | Command::DisableTailscaleAdmission
                | Command::SetRoutePriority(_) => {}
                Command::OpenPairingWindow => {
                    if self.sleeping {
                        return Err(super::SLEEPING_ERROR.into());
                    }
                    let lan_ready =
                        matches!(self.status.lan, remote::LanListenerStatus::Listening { .. });
                    let tailscale_ready = matches!(
                        self.status.tailscale,
                        remote::TailscaleListenerStatus::Listening { .. }
                    );
                    let relay_ready = matches!(
                        self.status.state,
                        RemoteState::Connected { .. }
                            | RemoteState::Connecting { .. }
                            | RemoteState::Reconnecting { .. }
                    ) && self.status.host_id.is_some();
                    if !lan_ready && !tailscale_ready && !relay_ready {
                        match self.status.state {
                            RemoteState::Paused => {
                                return Err(
                                    "Turn on a remote route before pairing a device.".into()
                                );
                            }
                            RemoteState::Connected { .. }
                            | RemoteState::Connecting { .. }
                            | RemoteState::Reconnecting { .. } => {
                                return Err("This computer is not connected.".into());
                            }
                            _ => {
                                return Err(
                                    "Turn on Local network, Tailscale, or Runner relay before pairing a device."
                                        .into(),
                                );
                            }
                        }
                    }
                    self.identity
                        .as_ref()
                        .ok_or("Host identity is unavailable")?
                        .host_key()?;
                    self.link_generation = next_pairing_generation();
                }
                Command::ClosePairingWindow => {
                    self.invalidate_link_pairing();
                }
                Command::RevokeDevice(fingerprint) => {
                    let pairing_key = self.trust.resolve_unique_device_key(&fingerprint)?;
                    if let Some(host_pub) = self.host_public_key() {
                        self.trust
                            .apply_revoke_key(&host_pub, &pairing_key, None)
                            .map_err(str::to_owned)?;
                    } else if !self.trust.revoke(&fingerprint) {
                        return Err(format!("No paired device has fingerprint {fingerprint}."));
                    }
                    effects.push(Effect::SaveTrust);
                }
                Command::RecordPaired { public_key, name } => {
                    let host_pub = self.host_public_key();
                    self.trust.record_paired_for_host(
                        host_pub.as_deref(),
                        &public_key,
                        name,
                        now,
                    )?;
                    effects.push(Effect::SaveTrust);
                }
                Command::Shutdown => {
                    self.pairing_generation = next_pairing_generation();
                    effects.push(Effect::Close);
                    self.shutting_down = true;
                    self.resume_on_wake = false;
                    self.deadline = None;
                }
            },
            Input::Started(result) => match result {
                Ok(response) => {
                    if !same_origin(&self.status.origin, &response.verification_uri)
                        || !same_origin(&self.status.origin, &response.verification_uri_complete)
                        || response.device_code.0.is_empty()
                        || response.user_code.is_empty()
                        || response.expires_in <= 0
                        || response.interval <= 0
                    {
                        self.stop(StopReason::UpdateRequired, &mut effects);
                    } else if let Some(e) = &mut self.enrollment {
                        let expires_at = now + Duration::seconds(response.expires_in.into());
                        e.device = response.device_code;
                        e.interval = response.interval.into();
                        e.recovery_end = expires_at + Duration::minutes(5);
                        self.status.state = RemoteState::Enrolling {
                            user_code: response.user_code,
                            verification_uri: response.verification_uri,
                            verification_uri_complete: response.verification_uri_complete,
                            expires_at,
                        };
                        self.deadline = Some(if self.sleeping {
                            e.recovery_end
                        } else {
                            now + Duration::seconds(e.interval)
                        });
                    }
                }
                Err(f) => {
                    if f.code == "resource_exhausted" {
                        self.off();
                        self.status.last_error =
                            Some("Too many attempts. Try again in a minute.".into());
                    } else if f.code == "invalid_argument" {
                        self.stop(StopReason::UpdateRequired, &mut effects);
                    } else {
                        self.status.last_error = Some(f.message);
                        if self.sleeping {
                            self.deadline = self.start_deadline();
                        } else {
                            self.deadline = self.start_deadline().map(|at| {
                                (now + Duration::milliseconds(backoff(self.poll_attempt, rng())))
                                    .min(at)
                            });
                            self.poll_attempt = self.poll_attempt.saturating_add(1);
                        }
                    }
                }
            },
            Input::Polled(result) => match result {
                Ok(response) => match response.state {
                    EnrollmentState::Pending | EnrollmentState::Unspecified => {
                        self.poll_later(now, 0)
                    }
                    EnrollmentState::Denied => self.stop(StopReason::Denied, &mut effects),
                    EnrollmentState::Expired => self.stop(StopReason::Expired, &mut effects),
                    EnrollmentState::Approved => {
                        let claim = response
                            .claim_expires_at
                            .as_deref()
                            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                            .map(|d| d.with_timezone(&Utc));
                        if !valid_credential(&response.credential.0)
                            || !valid_relay_url(&self.status.origin, &response.relay_url)
                            || response.host_id.is_empty()
                            || response.account.is_none()
                            || claim.is_none()
                        {
                            self.stop(StopReason::UpdateRequired, &mut effects);
                        } else if let (Some(e), Some(account), Some(claim)) =
                            (self.enrollment.as_ref(), response.account, claim)
                        {
                            self.secrets = Some(Secrets {
                                v: 2,
                                key: None,
                                credential: response.credential,
                            });
                            let account: RemoteAccount = account.into();
                            self.saved = Some(Saved {
                                version: 1,
                                origin: self.status.origin.clone(),
                                host_id: response.host_id.clone(),
                                relay_url: response.relay_url,
                                account: account.clone(),
                                host_name: String::new(),
                                fingerprint: self.status.fingerprint.clone().unwrap_or_default(),
                                activated: false,
                                claim_expires_at: claim,
                                paused: false,
                                stopped: None,
                            });
                            self.status.account = Some(account.clone());
                            self.status.host_id = Some(response.host_id);
                            if claim <= now {
                                self.expire(&mut effects);
                            } else if e.confirm {
                                self.status.state = RemoteState::Confirming {
                                    account,
                                    expires_at: claim,
                                };
                                self.deadline = Some(claim);
                            } else {
                                self.enrollment = None;
                                effects.push(Effect::Store);
                                self.connect(now, &mut effects);
                            }
                        }
                    }
                },
                Err(f) => {
                    if f.code == "invalid_argument" {
                        self.status.last_error = Some(f.message);
                        self.stop(StopReason::UpdateRequired, &mut effects);
                    } else {
                        if f.code == "resource_exhausted" {
                            if let Some(e) = &mut self.enrollment {
                                e.interval += 5;
                            }
                        }
                        self.status.last_error = Some(f.message);
                        if f.code == "resource_exhausted" {
                            self.poll_later(now, 0);
                        } else {
                            self.poll_later(now, backoff(self.poll_attempt, rng()));
                            self.poll_attempt = self.poll_attempt.saturating_add(1);
                        }
                    }
                }
            },
            Input::Failure(f) => {
                self.status.last_error = Some(f.message);
                if matches!(f.retry, Retry::Stop(StopReason::Removed))
                    && self.saved.as_ref().is_some_and(|s| !s.activated)
                {
                    self.expire(&mut effects);
                } else if let Retry::Stop(reason) = f.retry {
                    self.stop(reason, &mut effects);
                } else {
                    effects.push(Effect::Close);
                    let retry_after_at = if let Retry::After(s) = f.retry {
                        let delay = (s.min(i64::MAX as u64 / 1000) * 1000) as i64;
                        let at = now
                            .checked_add_signed(Duration::milliseconds(delay))
                            .unwrap_or(DateTime::<Utc>::MAX_UTC);
                        self.retry_after_until = Some(at);
                        Some((delay, at))
                    } else {
                        if self.retry_after_until.is_some_and(|until| now >= until) {
                            self.retry_after_until = None;
                        }
                        None
                    };
                    if self.sleeping {
                        if self.secrets.is_some()
                            && self
                                .saved
                                .as_ref()
                                .is_some_and(|s| !s.paused && s.stopped.is_none())
                        {
                            self.resume_on_wake = true;
                        }
                        self.attempt = 0;
                        self.welcome_at = None;
                        self.last_frame = None;
                        self.awaiting_pong = false;
                        self.status.state = RemoteState::Reconnecting {
                            attempt: 0,
                            next_retry_at: now,
                        };
                        self.deadline = None;
                        self.bound_claim_deadline();
                    } else {
                        if self.welcome_at.is_some_and(|at| {
                            now.signed_duration_since(at) >= Duration::seconds(60)
                        }) {
                            self.attempt = 0;
                        }
                        let (delay, at) = if let Some((delay, at)) = retry_after_at {
                            (delay, at)
                        } else {
                            let delay = match f.retry {
                                Retry::Restart => 1000 + (rng() % 9001) as i64,
                                _ => backoff(self.attempt, rng()),
                            };
                            if f.retry == Retry::Backoff {
                                self.attempt = self.attempt.saturating_add(1);
                            }
                            let at = now
                                .checked_add_signed(Duration::milliseconds(delay))
                                .unwrap_or(DateTime::<Utc>::MAX_UTC);
                            (delay, at)
                        };
                        effects.push(Effect::Log(format!(
                            "remote: retry in {delay} ms, attempt {}",
                            self.attempt
                        )));
                        self.status.state = RemoteState::Reconnecting {
                            attempt: self.attempt,
                            next_retry_at: at,
                        };
                        self.deadline = Some(at);
                        self.welcome_at = None;
                        self.last_frame = None;
                        self.awaiting_pong = false;
                        self.bound_claim_deadline();
                    }
                }
            }
            Input::Welcome {
                host_id,
                name,
                account,
            } => {
                if self.saved.as_ref().is_none_or(|s| s.host_id != host_id) {
                    return self.step(Input::Failure(Failure::protocol()), now, rng);
                }
                if let Some(s) = &mut self.saved {
                    s.host_name = remote::redact(&name);
                    s.account = account.into();
                    s.activated = true;
                    self.status.host_name = Some(s.host_name.clone());
                    self.status.account = Some(s.account.clone());
                }
                self.retry_after_until = None;
                self.status.state = RemoteState::Connected { since: now };
                self.status.last_error = None;
                self.welcome_at = Some(now);
                self.last_frame = Some(now);
                self.awaiting_pong = false;
                self.deadline = Some(now + Duration::seconds(IDLE_PING_SECS));
                effects.push(Effect::Save);
            }
            Input::Text(text) => {
                if text.len() > MAX_CONTROL_SIZE {
                    return self.step(Input::Failure(Failure::protocol()), now, rng);
                }
                let input = match serde_json::from_str::<Control>(&text) {
                    Ok(Control::Welcome {
                        host_id,
                        name,
                        account,
                    }) => Input::Welcome {
                        host_id,
                        name,
                        account,
                    },
                    Ok(_) => Input::Frame,
                    Err(_) => Input::Failure(Failure::protocol()),
                };
                return self.step(input, now, rng);
            }
            Input::Frame => {
                self.last_frame = Some(now);
                if matches!(self.status.state, RemoteState::Connected { .. }) {
                    self.awaiting_pong = false;
                    self.deadline = Some(now + Duration::seconds(IDLE_PING_SECS));
                }
            }
            Input::Probe => {
                if !self.sleeping {
                    match self.status.state {
                        RemoteState::Connected { .. } => {
                            if self.awaiting_pong && self.deadline.is_some_and(|at| now >= at) {
                                return self.step(Input::Failure(Failure::network()), now, rng);
                            }
                            let probe_at = now + Duration::seconds(PROBE_TIMEOUT_SECS);
                            self.deadline = Some(
                                self.deadline
                                    .filter(|_| self.awaiting_pong)
                                    .map_or(probe_at, |at| at.min(probe_at)),
                            );
                            self.awaiting_pong = true;
                            effects.push(Effect::Ping);
                        }
                        RemoteState::Reconnecting { .. } => {
                            if self.retry_after_until.is_some_and(|until| now < until) {
                                // Respect an unexpired server Retry-After cooldown across probes.
                            } else {
                                self.retry_after_until = None;
                                self.attempt = 0;
                                self.connect(now, &mut effects);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Input::Deadline => match self.status.state {
                RemoteState::Enrolling { .. } => {
                    if self
                        .enrollment
                        .as_ref()
                        .is_some_and(|e| now >= e.recovery_end)
                    {
                        self.stop(StopReason::Expired, &mut effects);
                    } else if !self.sleeping {
                        if let Some(e) = &self.enrollment {
                            effects.push(Effect::Poll(PollRequest {
                                device_code: e.device.clone(),
                            }));
                            self.deadline = None;
                        }
                    }
                }
                RemoteState::Confirming { .. } => self.expire(&mut effects),
                RemoteState::Reconnecting { .. } => {
                    if !self.sleeping {
                        if let Some(until) = self.retry_after_until.filter(|until| now < *until) {
                            self.deadline = Some(until);
                            self.bound_claim_deadline();
                        } else {
                            self.retry_after_until = None;
                            self.connect(now, &mut effects);
                        }
                    }
                }
                RemoteState::Connecting { .. } => {
                    if !self.sleeping {
                        return self.step(Input::Failure(Failure::network()), now, rng);
                    }
                }
                RemoteState::Connected { .. } => {
                    if !self.sleeping {
                        if self.awaiting_pong {
                            return self.step(Input::Failure(Failure::network()), now, rng);
                        }
                        self.awaiting_pong = true;
                        self.deadline = Some(now + Duration::seconds(PONG_TIMEOUT_SECS));
                        effects.push(Effect::Ping);
                    }
                }
                _ => {
                    if !self.sleeping {
                        if let Some(e) = &self.enrollment {
                            if e.device.0.is_empty() {
                                effects.push(Effect::Start(StartRequest {
                                    host: self.host.clone(),
                                    host_key: encode_key(&e.key.public),
                                }));
                                self.deadline = None;
                            }
                        }
                    }
                }
            },
            Input::Sleep => {
                self.sleeping = true;
                self.tailscale_policy_generation = next_pairing_generation();
                match self.status.state {
                    RemoteState::Connected { .. }
                    | RemoteState::Connecting { .. }
                    | RemoteState::Reconnecting { .. } => {
                        effects.push(Effect::Close);
                        self.resume_on_wake = true;
                        self.attempt = 0;
                        self.awaiting_pong = false;
                        self.welcome_at = None;
                        self.last_frame = None;
                        self.status.state = RemoteState::Reconnecting {
                            attempt: 0,
                            next_retry_at: now,
                        };
                        self.deadline = None;
                        self.bound_claim_deadline();
                    }
                    RemoteState::Enrolling { .. } => {
                        self.resume_on_wake = false;
                        self.deadline = self.enrollment.as_ref().map(|e| e.recovery_end);
                    }
                    RemoteState::Off if self.start_deadline().is_some() => {
                        self.resume_on_wake = false;
                        self.deadline = self.start_deadline();
                    }
                    RemoteState::Confirming { .. } => {
                        self.resume_on_wake = false;
                    }
                    RemoteState::Paused | RemoteState::Stopped { .. } | RemoteState::Off => {
                        self.resume_on_wake = false;
                    }
                }
            }
            Input::Wake => {
                self.sleeping = false;
                if std::mem::take(&mut self.resume_on_wake)
                    && self.secrets.is_some()
                    && self
                        .saved
                        .as_ref()
                        .is_some_and(|s| !s.paused && s.stopped.is_none())
                {
                    if let Some(until) = self.retry_after_until.filter(|until| now < *until) {
                        self.status.state = RemoteState::Reconnecting {
                            attempt: 0,
                            next_retry_at: until,
                        };
                        self.deadline = Some(until);
                        self.bound_claim_deadline();
                    } else {
                        self.retry_after_until = None;
                        self.attempt = 0;
                        self.connect(now, &mut effects);
                    }
                } else if matches!(self.status.state, RemoteState::Enrolling { .. }) {
                    if self
                        .enrollment
                        .as_ref()
                        .is_some_and(|e| now >= e.recovery_end)
                    {
                        self.stop(StopReason::Expired, &mut effects);
                    } else if let Some(e) = &self.enrollment {
                        effects.push(Effect::Poll(PollRequest {
                            device_code: e.device.clone(),
                        }));
                        self.deadline = None;
                    }
                } else if matches!(self.status.state, RemoteState::Off)
                    && self.start_deadline().is_some()
                {
                    if self.start_deadline().is_some_and(|at| now >= at) {
                        self.timeout_start();
                    } else if let Some(e) = &self.enrollment {
                        effects.push(Effect::Start(StartRequest {
                            host: self.host.clone(),
                            host_key: encode_key(&e.key.public),
                        }));
                        self.deadline = None;
                    }
                }
            }
        }
        Ok((effects, self.deadline))
    }
    fn timeout_start(&mut self) {
        let host = reqwest::Url::parse(&self.status.origin)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned))
            .unwrap_or_else(|| self.status.origin.clone());
        self.off();
        self.status.last_error = Some(format!("Couldn't reach {}.", remote::redact(&host)));
    }
    pub fn start_deadline(&self) -> Option<DateTime<Utc>> {
        self.enrollment
            .as_ref()
            .filter(|e| e.device.0.is_empty())
            .map(|e| e.start_deadline)
    }
    fn poll_later(&mut self, now: DateTime<Utc>, extra: i64) {
        if let Some(e) = &self.enrollment {
            self.deadline = Some(if self.sleeping {
                e.recovery_end
            } else {
                (now + Duration::seconds(e.interval) + Duration::milliseconds(extra))
                    .min(e.recovery_end)
            });
        }
    }
    pub fn connect(&mut self, now: DateTime<Utc>, effects: &mut Vec<Effect>) {
        if self.sleeping {
            self.resume_on_wake = true;
            self.attempt = 0;
            self.awaiting_pong = false;
            self.welcome_at = None;
            self.last_frame = None;
            self.status.state = RemoteState::Reconnecting {
                attempt: 0,
                next_retry_at: now,
            };
            self.deadline = None;
            self.bound_claim_deadline();
            return;
        }
        self.status.state = RemoteState::Connecting {
            attempt: self.attempt,
        };
        self.awaiting_pong = false;
        self.deadline = Some(now + Duration::seconds(10));
        self.bound_claim_deadline();
        effects.push(Effect::Connect);
    }
    fn bound_claim_deadline(&mut self) {
        if let Some(s) = &self.saved {
            if !s.activated {
                self.deadline = Some(
                    self.deadline
                        .map_or(s.claim_expires_at, |d| d.min(s.claim_expires_at)),
                );
            }
        }
    }
    fn stop(&mut self, reason: StopReason, effects: &mut Vec<Effect>) {
        self.pairing_generation = next_pairing_generation();
        self.status.state = RemoteState::Stopped { reason };
        self.deadline = None;
        self.awaiting_pong = false;
        self.enrollment = None;
        self.resume_on_wake = false;
        self.retry_after_until = None;
        effects.push(Effect::Close);
        if let Some(s) = &mut self.saved {
            s.stopped = Some(reason);
            effects.push(Effect::Save);
        }
        self.bound_claim_deadline();
    }
    fn expire(&mut self, effects: &mut Vec<Effect>) {
        effects.extend([Effect::Close, Effect::Delete(self.status.origin.clone())]);
        self.saved = None;
        self.secrets = None;
        self.stop(StopReason::Expired, effects);
    }
    fn off(&mut self) {
        let origin = self.status.origin.clone();
        let lan = self.status.lan.clone();
        let tailscale = self.status.tailscale.clone();
        let tailscale_admission = self.status.tailscale_admission.clone();
        let direct_port = self.status.direct_port;
        let route_priority = self.status.route_priority.clone();
        let keep_fingerprint = !matches!(lan, LanListenerStatus::Off)
            || !matches!(tailscale, TailscaleListenerStatus::Off);
        let fingerprint = keep_fingerprint
            .then(|| {
                self.identity
                    .as_ref()
                    .and_then(|id| id.host_key().ok())
                    .map(|k| fingerprint(&k.public))
                    .or_else(|| self.status.fingerprint.clone())
            })
            .flatten();
        self.status = RemoteStatus {
            origin,
            fingerprint,
            lan,
            tailscale,
            tailscale_admission,
            direct_port,
            route_priority,
            ..RemoteStatus::default()
        };
        self.enrollment = None;
        self.saved = None;
        self.secrets = None;
        self.deadline = None;
        self.attempt = 0;
        self.poll_attempt = 0;
        self.welcome_at = None;
        self.last_frame = None;
        self.awaiting_pong = false;
        self.resume_on_wake = false;
        self.retry_after_until = None;
    }
    fn logout(&mut self, effects: &mut Vec<Effect>) {
        self.pairing_generation = next_pairing_generation();
        effects.push(Effect::Close);
        let skipped_error = if let Some(s) = &self.secrets {
            effects.push(Effect::Delete(self.status.origin.clone()));
            let name = self
                .status
                .host_name
                .clone()
                .unwrap_or_else(|| "This computer".into());
            let account = self
                .status
                .account
                .as_ref()
                .map(|a| a.username.clone())
                .unwrap_or_default();
            if self.sleeping {
                Some(format!(
                    "Couldn't reach the service, so \"{name}\" is still listed on @{account}'s account. Remove it in the web panel."
                ))
            } else {
                effects.push(Effect::SignOut {
                    origin: self.status.origin.clone(),
                    credential: s.credential.clone(),
                    name,
                    account,
                });
                None
            }
        } else if let Some(saved) = &self.saved {
            effects.push(Effect::Delete(saved.origin.clone()));
            None
        } else {
            None
        };
        self.off();
        if let Some(error) = skipped_error {
            self.status.last_error = Some(error);
        }
    }
}
pub fn backoff(attempt: u32, random: u64) -> i64 {
    (random % ((1000u64 << attempt.min(6)).min(60_000) + 1)) as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    pub(super) fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000, 0).unwrap()
    }
    pub(super) fn command(m: &mut Machine, command: Command, at: DateTime<Utc>) -> Vec<Effect> {
        if matches!(command, Command::Start { .. }) && m.identity.is_none() {
            m.set_identity(Some(Identity::generate().unwrap()));
        }
        m.step(Input::Command(command), at, &mut || 9000).unwrap().0
    }
    pub(super) fn begin(confirm: bool) -> Machine {
        let mut m = Machine::default();
        command(
            &mut m,
            Command::Start {
                origin: Some("https://runner.example".into()),
                confirm_account: confirm,
                owner: Some(0),
            },
            now(),
        );
        let response = serde_json::from_str(include_str!(
            "../../../runner-core/src/remote/fixtures/start_response.json"
        ))
        .unwrap();
        m.step(Input::Started(Ok(response)), now(), &mut || 0)
            .unwrap();
        m
    }
    pub(super) fn approve(m: &mut Machine) -> Vec<Effect> {
        let mut response: PollResponse = serde_json::from_str(include_str!(
            "../../../runner-core/src/remote/fixtures/poll_approved.json"
        ))
        .unwrap();
        response.claim_expires_at = Some((now() + Duration::minutes(12)).to_rfc3339());
        m.step(Input::Polled(Ok(response)), now(), &mut || 0)
            .unwrap()
            .0
    }
    fn welcome(m: &mut Machine, at: DateTime<Utc>) {
        m.step(
            Input::Welcome {
                host_id: "7383920468475904".into(),
                name: "Mac Studio".into(),
                account: Account {
                    username: "jason".into(),
                    display_name: "Jason".into(),
                },
            },
            at,
            &mut || 0,
        )
        .unwrap();
    }
    #[test]
    fn starting_stops_after_thirty_seconds_and_a_new_attempt_gets_a_fresh_budget() {
        for confirm_account in [false, true] {
            let mut m = Machine::default();
            command(
                &mut m,
                Command::Start {
                    origin: Some("https://runner.example".into()),
                    confirm_account,
                    owner: Some(0),
                },
                now(),
            );
            let end = now() + Duration::seconds(30);
            assert_eq!(m.start_deadline(), Some(end));
            m.step(Input::Started(Err(Failure::network())), now(), &mut || 500)
                .unwrap();
            let retry_at = m.deadline.unwrap();
            assert_eq!(retry_at, now() + Duration::milliseconds(500));
            assert!(matches!(
                m.step(Input::Deadline, retry_at, &mut || 0)
                    .unwrap()
                    .0
                    .as_slice(),
                [Effect::Start(_)]
            ));
            m.step(
                Input::Started(Err(Failure::network())),
                end - Duration::milliseconds(100),
                &mut || 500,
            )
            .unwrap();
            assert_eq!(m.deadline, Some(end));
            let (effects, deadline) = m.step(Input::Deadline, end, &mut || 0).unwrap();
            assert!(effects.is_empty());
            assert_eq!(deadline, None);
            assert!(matches!(m.status.state, RemoteState::Off));
            assert_eq!(
                m.status.last_error.as_deref(),
                Some("Couldn't reach runner.example.")
            );
            assert!(m.status.fingerprint.is_none());
            assert!(m.enrollment.is_none());
            let next = end + Duration::seconds(1);
            command(
                &mut m,
                Command::Start {
                    origin: None,
                    confirm_account,
                    owner: Some(0),
                },
                next,
            );
            assert_eq!(m.start_deadline(), Some(next + Duration::seconds(30)));
            assert!(m.status.last_error.is_none());
            let response = serde_json::from_str(include_str!(
                "../../../runner-core/src/remote/fixtures/start_response.json"
            ))
            .unwrap();
            m.step(Input::Started(Ok(response)), next, &mut || 0)
                .unwrap();
            assert!(matches!(m.status.state, RemoteState::Enrolling { .. }));
            assert_eq!(m.start_deadline(), None);
        }
    }
    #[test]
    fn app_cli_confirmation_refusal_cancel_and_single_enrollment() {
        let mut app = begin(false);
        assert!(matches!(app.status.state, RemoteState::Enrolling { .. }));
        assert!(matches!(approve(&mut app)[0], Effect::Store));
        assert!(matches!(app.status.state, RemoteState::Connecting { .. }));
        assert!(app
            .step(
                Input::Command(Command::Start {
                    origin: None,
                    confirm_account: false,
                    owner: Some(0)
                }),
                now(),
                &mut || 0
            )
            .is_err());
        welcome(&mut app, now());
        assert!(matches!(app.status.state, RemoteState::Connected { .. }));
        let mut cli = begin(true);
        approve(&mut cli);
        assert!(matches!(cli.status.state, RemoteState::Confirming { .. }));
        let effects = command(&mut cli, Command::Confirm(false), now());
        assert!(matches!(
            effects.as_slice(),
            [Effect::Close, Effect::Delete(_), Effect::SignOut { .. }]
        ));
        assert!(matches!(cli.status.state, RemoteState::Off));
        assert!(cli.secrets.is_none());
        let mut cli = begin(true);
        approve(&mut cli);
        command(&mut cli, Command::OwnerGone(0), now());
        assert!(matches!(cli.status.state, RemoteState::Off));
        let mut cli = begin(true);
        approve(&mut cli);
        command(&mut cli, Command::Confirm(true), now());
        assert!(matches!(cli.status.state, RemoteState::Connecting { .. }));
        let mut m = begin(false);
        command(&mut m, Command::Cancel, now());
        assert!(matches!(m.status.state, RemoteState::Off));
    }
    #[test]
    fn backoff_bounds_reset_and_restart_do_not_grow() {
        for (i, cap) in [1000, 2000, 4000, 8000, 16000, 32000, 60000, 60000]
            .into_iter()
            .enumerate()
        {
            assert_eq!(backoff(i as u32, cap), cap as i64);
            assert_eq!(backoff(i as u32, 0), 0);
        }
        let mut m = begin(false);
        approve(&mut m);
        m.attempt = 5;
        welcome(&mut m, now());
        m.step(
            Input::Failure(Failure::network()),
            now() + Duration::seconds(59),
            &mut || 1234,
        )
        .unwrap();
        assert_eq!(m.attempt, 6);
        welcome(&mut m, now());
        m.step(
            Input::Failure(Failure::network()),
            now() + Duration::seconds(60),
            &mut || 1000,
        )
        .unwrap();
        assert_eq!(m.attempt, 1);
        let attempt = m.attempt;
        for random in [0, 9000] {
            let f = Failure {
                retry: Retry::Restart,
                ..Failure::network()
            };
            m.step(Input::Failure(f), now(), &mut || random).unwrap();
            assert_eq!(m.attempt, attempt);
            assert_eq!(
                m.deadline,
                Some(now() + Duration::milliseconds(1000 + random as i64))
            );
        }
    }
    #[test]
    fn heartbeat_welcome_timeout_pause_restore_and_revocation() {
        let mut m = begin(false);
        approve(&mut m);
        assert_eq!(m.deadline, Some(now() + Duration::seconds(10)));
        welcome(&mut m, now());
        assert_eq!(m.deadline, Some(now() + Duration::seconds(IDLE_PING_SECS)));
        let (effects, _) = m
            .step(Input::Frame, now() + Duration::seconds(6), &mut || 0)
            .unwrap();
        assert!(effects.is_empty());
        assert_eq!(
            m.deadline,
            Some(now() + Duration::seconds(6 + IDLE_PING_SECS))
        );
        let (effects, _) = m
            .step(
                Input::Deadline,
                now() + Duration::seconds(6 + IDLE_PING_SECS),
                &mut || 0,
            )
            .unwrap();
        assert!(matches!(effects.as_slice(), [Effect::Ping]));
        assert!(matches!(m.status.state, RemoteState::Connected { .. }));
        assert_eq!(
            m.deadline,
            Some(now() + Duration::seconds(6 + IDLE_PING_SECS + PONG_TIMEOUT_SECS))
        );
        m.step(
            Input::Deadline,
            now() + Duration::seconds(6 + IDLE_PING_SECS + PONG_TIMEOUT_SECS),
            &mut || 0,
        )
        .unwrap();
        assert!(matches!(m.status.state, RemoteState::Reconnecting { .. }));
        let key = m.identity.as_ref().unwrap().key.0.clone();
        command(&mut m, Command::Pause(true), now());
        assert!(matches!(m.status.state, RemoteState::Paused));
        command(&mut m, Command::Pause(false), now());
        assert_eq!(m.identity.as_ref().unwrap().key.0, key);
        for code in [4001, 4003] {
            m.step(
                Input::Failure(Failure {
                    retry: close_action(code),
                    ..Failure::network()
                }),
                now(),
                &mut || 0,
            )
            .unwrap();
            assert!(m.secrets.is_some());
            assert!(matches!(m.status.state, RemoteState::Stopped { .. }));
            command(&mut m, Command::Retry, now());
            assert!(matches!(m.status.state, RemoteState::Connecting { .. }));
        }
        let (restored, effects) = Machine::restore(m.saved.clone(), m.secrets.clone(), now());
        assert!(matches!(
            restored.status.state,
            RemoteState::Connecting { .. }
        ));
        assert!(matches!(effects[0], Effect::Connect));
        let (restored, effects) = Machine::restore(m.saved.clone(), None, now());
        assert!(matches!(
            restored.status.state,
            RemoteState::Stopped {
                reason: StopReason::Removed
            }
        ));
        assert!(matches!(effects[0], Effect::Delete(_)));
        let effects = command(&mut m, Command::Logout, now());
        assert!(matches!(
            effects.as_slice(),
            [Effect::Close, Effect::Delete(_), Effect::SignOut { .. }]
        ));
        let old = key;
        command(
            &mut m,
            Command::Start {
                origin: None,
                confirm_account: false,
                owner: Some(0),
            },
            now(),
        );
        assert_eq!(encode_key(&m.enrollment.as_ref().unwrap().key.private), old);
    }
    #[test]
    fn reenrollment_keeps_host_key_after_logout_and_removal_and_reset_replaces_it() {
        for removed in [false, true] {
            let mut m = begin(false);
            let old_key = m.identity.as_ref().unwrap().host_key().unwrap().public;
            approve(&mut m);
            welcome(&mut m, now());
            if removed {
                m.step(
                    Input::Failure(Failure {
                        retry: Retry::Stop(StopReason::Removed),
                        ..Failure::network()
                    }),
                    now(),
                    &mut || 0,
                )
                .unwrap();
            } else {
                command(&mut m, Command::Logout, now());
            }
            let effects = command(
                &mut m,
                Command::Start {
                    origin: None,
                    confirm_account: false,
                    owner: None,
                },
                now(),
            );
            let request = effects
                .iter()
                .find_map(|e| {
                    if let Effect::Start(r) = e {
                        Some(r)
                    } else {
                        None
                    }
                })
                .unwrap();
            assert_eq!(request.host_key, encode_key(&old_key));
            approve(&mut m);
            let effects = command(
                &mut m,
                Command::ResetIdentity(Identity::generate().unwrap()),
                now(),
            );
            assert!(matches!(
                effects.as_slice(),
                [
                    Effect::Close,
                    Effect::Delete(_),
                    Effect::SignOut { .. },
                    Effect::SaveIdentity,
                    Effect::SaveTrust
                ]
            ));
            assert!(matches!(m.status.state, RemoteState::Off));
            assert_ne!(
                m.identity.as_ref().unwrap().host_key().unwrap().public,
                old_key
            );
        }
    }
    #[test]
    fn claim_deadlines_poll_slowdown_and_recovery() {
        let mut m = begin(true);
        assert_eq!(m.deadline, Some(now() + Duration::seconds(5)));
        m.step(
            Input::Polled(Err(Failure {
                code: "resource_exhausted".into(),
                ..Failure::network()
            })),
            now(),
            &mut || 0,
        )
        .unwrap();
        assert_eq!(m.deadline, Some(now() + Duration::seconds(10)));
        m.step(
            Input::Polled(Err(Failure::network())),
            now() + Duration::seconds(600),
            &mut || 0,
        )
        .unwrap();
        assert!(m.deadline.unwrap() > now() + Duration::seconds(600));
        m.step(Input::Deadline, now() + Duration::seconds(900), &mut || 0)
            .unwrap();
        assert!(matches!(
            m.status.state,
            RemoteState::Stopped {
                reason: StopReason::Expired
            }
        ));
        let mut m = begin(true);
        approve(&mut m);
        let at = m.deadline.unwrap();
        m.step(Input::Deadline, at, &mut || 0).unwrap();
        assert!(m.secrets.is_none());
        assert!(matches!(
            m.status.state,
            RemoteState::Stopped {
                reason: StopReason::Expired
            }
        ));
        let mut m = begin(false);
        approve(&mut m);
        m.step(
            Input::Failure(Failure {
                retry: upgrade_action(401, None),
                ..Failure::network()
            }),
            now(),
            &mut || 0,
        )
        .unwrap();
        assert!(m.secrets.is_none());
        assert!(matches!(
            m.status.state,
            RemoteState::Stopped {
                reason: StopReason::Expired
            }
        ));
    }
    #[test]
    fn all_close_and_upgrade_refusals() {
        for code in [1000, 1008, 1011, 4444, 1006] {
            assert_eq!(close_action(code), Retry::Backoff);
        }
        assert_eq!(close_action(1012), Retry::Restart);
        assert_eq!(close_action(4001), Retry::Stop(StopReason::InUseElsewhere));
        assert_eq!(close_action(4003), Retry::Stop(StopReason::Removed));
        for status in [400, 403] {
            assert_eq!(
                upgrade_action(status, None),
                Retry::Stop(StopReason::UpdateRequired)
            );
        }
        assert_eq!(upgrade_action(401, None), Retry::Stop(StopReason::Removed));
        assert_eq!(upgrade_action(429, None), Retry::After(60));
        assert_eq!(upgrade_action(429, Some(42)), Retry::After(42));
        for status in [500, 503, 502] {
            assert_eq!(upgrade_action(status, None), Retry::Backoff);
        }
        for state in [EnrollmentState::Denied, EnrollmentState::Expired] {
            let mut m = begin(false);
            m.step(
                Input::Polled(Ok(PollResponse {
                    state,
                    ..Default::default()
                })),
                now(),
                &mut || 0,
            )
            .unwrap();
            assert!(matches!(m.status.state, RemoteState::Stopped { .. }));
        }
    }
}

#[cfg(test)]
mod review_tests {
    use super::*;
    #[test]
    fn provisional_stop_and_restore_keep_the_claim_deadline() {
        let mut m = super::tests::begin(false);
        super::tests::approve(&mut m);
        let expires = m.saved.as_ref().unwrap().claim_expires_at;
        m.step(
            Input::Failure(Failure {
                retry: Retry::Stop(StopReason::InUseElsewhere),
                ..Failure::network()
            }),
            super::tests::now(),
            &mut || 0,
        )
        .unwrap();
        assert_eq!(m.deadline, Some(expires));
        let (mut restored, _) =
            Machine::restore(m.saved.clone(), m.secrets.clone(), super::tests::now());
        assert_eq!(restored.deadline, Some(expires));
        let (expired, effects) = Machine::restore(m.saved.clone(), m.secrets.clone(), expires);
        assert!(matches!(
            expired.status.state,
            RemoteState::Stopped {
                reason: StopReason::Expired
            }
        ));
        assert!(effects.iter().any(|e| matches!(e, Effect::Delete(_))));
        for machine in [&mut m, &mut restored] {
            let (effects, deadline) = machine.step(Input::Deadline, expires, &mut || 0).unwrap();
            assert!(matches!(
                machine.status.state,
                RemoteState::Stopped {
                    reason: StopReason::Expired
                }
            ));
            assert!(machine.secrets.is_none());
            assert!(machine.saved.is_none());
            assert_eq!(deadline, None);
            assert!(effects.iter().any(|e| matches!(e, Effect::Delete(_))));
            assert!(!effects.iter().any(|e| matches!(e, Effect::SignOut { .. })));
        }
    }
    #[test]
    fn provisional_pause_and_restored_pause_keep_the_claim_deadline() {
        let mut m = super::tests::begin(false);
        super::tests::approve(&mut m);
        let expires = m.saved.as_ref().unwrap().claim_expires_at;
        super::tests::command(&mut m, Command::Pause(true), super::tests::now());
        assert_eq!(m.deadline, Some(expires));
        let (mut restored, _) =
            Machine::restore(m.saved.clone(), m.secrets.clone(), super::tests::now());
        assert!(matches!(restored.status.state, RemoteState::Paused));
        assert_eq!(restored.deadline, Some(expires));
        for machine in [&mut m, &mut restored] {
            let (effects, deadline) = machine.step(Input::Deadline, expires, &mut || 0).unwrap();
            assert!(matches!(
                machine.status.state,
                RemoteState::Stopped {
                    reason: StopReason::Expired
                }
            ));
            assert!(machine.secrets.is_none());
            assert!(machine.saved.is_none());
            assert_eq!(deadline, None);
            assert!(effects.iter().any(|e| matches!(e, Effect::Delete(_))));
            assert!(!effects.iter().any(|e| matches!(e, Effect::SignOut { .. })));
        }
    }

    #[test]
    fn idle_ping_pong_refresh_wake_probe_and_reconnecting_wakeup() {
        let t0 = super::tests::now();
        let mut m = super::tests::begin(false);
        assert!(m.step(Input::Probe, t0, &mut || 0).unwrap().0.is_empty());
        super::tests::approve(&mut m);
        m.step(
            Input::Welcome {
                host_id: "7383920468475904".into(),
                name: "Mac Studio".into(),
                account: Account {
                    username: "jason".into(),
                    display_name: "Jason".into(),
                },
            },
            t0,
            &mut || 0,
        )
        .unwrap();

        for secs in [4, 8, 15, 22] {
            let (effects, deadline) = m
                .step(Input::Frame, t0 + Duration::seconds(secs), &mut || 0)
                .unwrap();
            assert!(effects.is_empty());
            assert_eq!(
                deadline,
                Some(t0 + Duration::seconds(secs + IDLE_PING_SECS))
            );
        }

        let idle_at = t0 + Duration::seconds(22 + IDLE_PING_SECS);
        let (effects, deadline) = m.step(Input::Deadline, idle_at, &mut || 0).unwrap();
        assert!(matches!(effects.as_slice(), [Effect::Ping]));
        assert_eq!(
            deadline,
            Some(idle_at + Duration::seconds(PONG_TIMEOUT_SECS))
        );

        let pong_at = idle_at + Duration::seconds(2);
        let (effects, deadline) = m.step(Input::Frame, pong_at, &mut || 0).unwrap();
        assert!(effects.is_empty());
        assert!(matches!(m.status.state, RemoteState::Connected { .. }));
        assert_eq!(deadline, Some(pong_at + Duration::seconds(IDLE_PING_SECS)));

        let probe_at = pong_at + Duration::seconds(1);
        let (effects, deadline) = m.step(Input::Probe, probe_at, &mut || 0).unwrap();
        assert!(matches!(effects.as_slice(), [Effect::Ping]));
        assert_eq!(
            deadline,
            Some(probe_at + Duration::seconds(PROBE_TIMEOUT_SECS))
        );

        let reply_at = probe_at + Duration::seconds(1);
        let (effects, deadline) = m
            .step(
                Input::Text(r#"{"type":"channelClosed","channel":9}"#.into()),
                reply_at,
                &mut || 0,
            )
            .unwrap();
        assert!(effects.is_empty());
        assert_eq!(deadline, Some(reply_at + Duration::seconds(IDLE_PING_SECS)));

        let next_probe = reply_at + Duration::seconds(2);
        let (effects, deadline) = m.step(Input::Probe, next_probe, &mut || 0).unwrap();
        assert!(matches!(effects.as_slice(), [Effect::Ping]));
        let fail_at = deadline.unwrap();
        let (effects, _) = m.step(Input::Deadline, fail_at, &mut || 50_000).unwrap();
        assert!(effects.iter().any(|e| matches!(e, Effect::Close)));
        assert!(matches!(m.status.state, RemoteState::Reconnecting { .. }));

        m.attempt = 5;
        m.deadline = Some(fail_at + Duration::seconds(45));
        let wake_at = fail_at + Duration::seconds(3);
        let (effects, deadline) = m.step(Input::Probe, wake_at, &mut || 0).unwrap();
        assert!(matches!(effects.as_slice(), [Effect::Connect]));
        assert!(matches!(
            m.status.state,
            RemoteState::Connecting { attempt: 0 }
        ));
        assert_eq!(deadline, Some(wake_at + Duration::seconds(10)));

        super::tests::command(&mut m, Command::Pause(true), wake_at);
        assert!(m
            .step(Input::Probe, wake_at, &mut || 0)
            .unwrap()
            .0
            .is_empty());
        assert!(matches!(m.status.state, RemoteState::Paused));
    }

    #[test]
    fn sleep_gates_connect_preserves_confirming_claim_deadline_and_respects_retry_after() {
        let t0 = super::tests::now();

        // 1. Expiring Confirming keeps its claim_expires_at deadline across sleep and expires cleanly.
        let mut confirming = super::tests::begin(true);
        super::tests::approve(&mut confirming);
        let claim = confirming.deadline.unwrap();
        assert!(matches!(
            confirming.status.state,
            RemoteState::Confirming { .. }
        ));
        let (effects, deadline) = confirming.step(Input::Sleep, t0, &mut || 0).unwrap();
        assert!(effects.is_empty());
        assert!(matches!(
            confirming.status.state,
            RemoteState::Confirming { .. }
        ));
        assert_eq!(deadline, Some(claim));
        let (effects, deadline) = confirming.step(Input::Deadline, claim, &mut || 0).unwrap();
        assert!(matches!(
            confirming.status.state,
            RemoteState::Stopped {
                reason: StopReason::Expired
            }
        ));
        assert!(effects.iter().any(|e| matches!(e, Effect::Delete(_))));
        assert_eq!(deadline, None);

        // 2. Confirm(true) while sleeping persists Store, parks without Connect, preserves claim
        // deadline, and connects on Wake.
        let mut confirming2 = super::tests::begin(true);
        super::tests::approve(&mut confirming2);
        let claim2 = confirming2.deadline.unwrap();
        confirming2.step(Input::Sleep, t0, &mut || 0).unwrap();
        let effects = super::tests::command(&mut confirming2, Command::Confirm(true), t0);
        assert!(effects.iter().any(|e| matches!(e, Effect::Store)));
        assert!(!effects.iter().any(|e| matches!(e, Effect::Connect)));
        assert!(matches!(
            confirming2.status.state,
            RemoteState::Reconnecting { attempt: 0, .. }
        ));
        assert_eq!(confirming2.deadline, Some(claim2));
        let (effects, _) = confirming2
            .step(Input::Wake, t0 + Duration::seconds(5), &mut || 0)
            .unwrap();
        assert!(matches!(effects.as_slice(), [Effect::Connect]));
        assert!(matches!(
            confirming2.status.state,
            RemoteState::Connecting { attempt: 0 }
        ));

        // 3. Pre-sleep Retry::After is preserved across Sleep -> Wake and NOT bypassed by Probe.
        let mut m = super::tests::begin(false);
        super::tests::approve(&mut m);
        m.step(
            Input::Welcome {
                host_id: "7383920468475904".into(),
                name: "Mac Studio".into(),
                account: Account {
                    username: "jason".into(),
                    display_name: "Jason".into(),
                },
            },
            t0,
            &mut || 0,
        )
        .unwrap();
        let until = t0 + Duration::seconds(60);
        m.step(
            Input::Failure(Failure {
                retry: Retry::After(60),
                ..Failure::network()
            }),
            t0,
            &mut || 0,
        )
        .unwrap();
        assert_eq!(m.deadline, Some(until));
        // Awake Probe before `until` must NOT bypass Retry::After.
        let (effects, _) = m
            .step(Input::Probe, t0 + Duration::seconds(10), &mut || 0)
            .unwrap();
        assert!(effects.is_empty());
        assert!(matches!(m.status.state, RemoteState::Reconnecting { .. }));
        // Sleep -> Wake while Retry::After is still unexpired preserves `until` and guards Probe.
        let (effects, deadline) = m
            .step(Input::Sleep, t0 + Duration::seconds(15), &mut || 0)
            .unwrap();
        assert!(matches!(effects.as_slice(), [Effect::Close]));
        assert_eq!(deadline, None);
        let (effects, deadline) = m
            .step(Input::Wake, t0 + Duration::seconds(30), &mut || 0)
            .unwrap();
        assert!(effects.is_empty());
        assert_eq!(deadline, Some(until));
        assert!(matches!(
            m.status.state,
            RemoteState::Reconnecting {
                attempt: 0,
                next_retry_at
            } if next_retry_at == until
        ));
        let (effects, _) = m
            .step(Input::Probe, t0 + Duration::seconds(40), &mut || 0)
            .unwrap();
        assert!(effects.is_empty());
        // Once `until` elapses, Deadline or Probe connects immediately.
        let (effects, _) = m.step(Input::Deadline, until, &mut || 0).unwrap();
        assert!(matches!(effects.as_slice(), [Effect::Connect]));

        // 4. Retry::After failure arriving while already sleeping is also recorded for Wake.
        m.step(Input::Sleep, until, &mut || 0).unwrap();
        let late_until = until + Duration::seconds(45);
        let (effects, deadline) = m
            .step(
                Input::Failure(Failure {
                    retry: Retry::After(45),
                    ..Failure::network()
                }),
                until,
                &mut || 0,
            )
            .unwrap();
        assert!(effects.iter().any(|e| matches!(e, Effect::Close)));
        assert_eq!(deadline, None);
        let (effects, deadline) = m
            .step(Input::Wake, until + Duration::seconds(10), &mut || 0)
            .unwrap();
        assert!(effects.is_empty());
        assert_eq!(deadline, Some(late_until));
        // Explicit manual Retry while awake clears Retry::After immediately.
        let effects = super::tests::command(&mut m, Command::Retry, until + Duration::seconds(11));
        assert!(effects.iter().any(|e| matches!(e, Effect::Connect)));
    }

    #[test]
    fn sleep_state_table_covers_restore_commands_enrollment_revocation_logout_reset_and_shutdown() {
        let t0 = super::tests::now();

        // Approved Poll while sleeping -> Store + park (no Connect), Wake connects.
        let mut enrolling = super::tests::begin(false);
        let recovery_end = enrolling.enrollment.as_ref().unwrap().recovery_end;
        let (effects, deadline) = enrolling.step(Input::Sleep, t0, &mut || 0).unwrap();
        assert!(effects.is_empty());
        assert_eq!(deadline, Some(recovery_end));
        // Deadline before recovery_end while sleeping does not poll.
        assert!(enrolling
            .step(Input::Deadline, t0 + Duration::seconds(30), &mut || 0)
            .unwrap()
            .0
            .is_empty());
        let effects = super::tests::approve(&mut enrolling);
        assert!(effects.iter().any(|e| matches!(e, Effect::Store)));
        assert!(!effects.iter().any(|e| matches!(e, Effect::Connect)));
        assert!(matches!(
            enrolling.status.state,
            RemoteState::Reconnecting { attempt: 0, .. }
        ));

        // Provisional restore_with_sleep(..., true) keeps claim_expires_at and parks without Connect.
        let claim = enrolling.saved.as_ref().unwrap().claim_expires_at;
        let (mut restored, effects) = Machine::restore_with_sleep(
            enrolling.saved.clone(),
            enrolling.secrets.clone(),
            t0,
            true,
        );
        assert!(effects.is_empty());
        assert!(matches!(
            restored.status.state,
            RemoteState::Reconnecting { attempt: 0, .. }
        ));
        assert_eq!(restored.deadline, Some(claim));
        // Start and Retry rejected with SLEEPING_ERROR while sleeping.
        assert_eq!(
            restored
                .step(Input::Command(Command::Retry), t0, &mut || 0)
                .unwrap_err(),
            super::super::SLEEPING_ERROR
        );
        assert_eq!(
            restored
                .step(
                    Input::Command(Command::Start {
                        origin: None,
                        confirm_account: false,
                        owner: None,
                    }),
                    t0,
                    &mut || 0
                )
                .unwrap_err(),
            super::super::SLEEPING_ERROR
        );
        // Pause(true) while sleeping clears resume_on_wake; Wake stays Paused with zero Save/Connect.
        let effects = super::tests::command(&mut restored, Command::Pause(true), t0);
        assert!(effects.iter().any(|e| matches!(e, Effect::Save)));
        assert!(matches!(restored.status.state, RemoteState::Paused));
        let (effects, _) = restored.step(Input::Wake, t0, &mut || 0).unwrap();
        assert!(effects.is_empty());
        assert!(matches!(restored.status.state, RemoteState::Paused));
        // Paused across Sleep -> Wake emits zero effects (zero Saved writes).
        assert!(restored
            .step(Input::Sleep, t0, &mut || 0)
            .unwrap()
            .0
            .is_empty());
        assert!(restored
            .step(Input::Wake, t0, &mut || 0)
            .unwrap()
            .0
            .is_empty());
        // Pause(false) while sleeping saves and parks with resume_on_wake = true, no Connect until Wake.
        restored.step(Input::Sleep, t0, &mut || 0).unwrap();
        let effects = super::tests::command(&mut restored, Command::Pause(false), t0);
        assert!(effects.iter().any(|e| matches!(e, Effect::Save)));
        assert!(!effects.iter().any(|e| matches!(e, Effect::Connect)));
        let (effects, _) = restored.step(Input::Wake, t0, &mut || 0).unwrap();
        assert!(matches!(effects.as_slice(), [Effect::Connect]));

        // Fatal StopReason while sleeping applies immediately and Wake never revives.
        restored.step(Input::Sleep, t0, &mut || 0).unwrap();
        if let Some(s) = &mut restored.saved {
            s.activated = true;
        }
        restored
            .step(
                Input::Failure(Failure {
                    retry: Retry::Stop(StopReason::Removed),
                    ..Failure::network()
                }),
                t0,
                &mut || 0,
            )
            .unwrap();
        assert!(matches!(
            restored.status.state,
            RemoteState::Stopped {
                reason: StopReason::Removed
            }
        ));
        assert!(restored
            .step(Input::Wake, t0, &mut || 0)
            .unwrap()
            .0
            .is_empty());
        assert!(matches!(
            restored.status.state,
            RemoteState::Stopped {
                reason: StopReason::Removed
            }
        ));

        // Cancel and OwnerGone work normally while sleeping.
        let mut cancelable = super::tests::begin(true);
        cancelable.step(Input::Sleep, t0, &mut || 0).unwrap();
        super::tests::command(&mut cancelable, Command::Cancel, t0);
        assert!(matches!(cancelable.status.state, RemoteState::Off));
        assert!(cancelable
            .step(Input::Wake, t0, &mut || 0)
            .unwrap()
            .0
            .is_empty());

        let mut owned = super::tests::begin(true);
        owned.step(Input::Sleep, t0, &mut || 0).unwrap();
        super::tests::command(&mut owned, Command::OwnerGone(0), t0);
        assert!(matches!(owned.status.state, RemoteState::Off));

        // Logout while sleeping skips Effect::SignOut, deletes locally, and records still-listed error.
        let mut logout_m = super::tests::begin(false);
        super::tests::approve(&mut logout_m);
        logout_m.step(Input::Sleep, t0, &mut || 0).unwrap();
        let effects = super::tests::command(&mut logout_m, Command::Logout, t0);
        assert!(matches!(
            effects.as_slice(),
            [Effect::Close, Effect::Delete(_)]
        ));
        assert!(logout_m
            .status
            .last_error
            .as_deref()
            .is_some_and(|e| e.contains("still listed")));
        assert!(logout_m.secrets.is_none());
        assert!(logout_m
            .step(Input::Wake, t0, &mut || 0)
            .unwrap()
            .0
            .is_empty());

        // ResetIdentity while sleeping skips SignOut, replaces identity, clears trust, and saves both.
        let mut reset_m = super::tests::begin(false);
        super::tests::approve(&mut reset_m);
        reset_m.step(Input::Sleep, t0, &mut || 0).unwrap();
        let effects = super::tests::command(
            &mut reset_m,
            Command::ResetIdentity(Identity::generate().unwrap()),
            t0,
        );
        assert!(matches!(
            effects.as_slice(),
            [
                Effect::Close,
                Effect::Delete(_),
                Effect::SaveIdentity,
                Effect::SaveTrust
            ]
        ));
        assert!(reset_m
            .status
            .last_error
            .as_deref()
            .is_some_and(|e| e.contains("still listed")));

        // Shutdown while parked preserves saved, secrets, identity, and trust untouched.
        let mut shut_m = super::tests::begin(false);
        super::tests::approve(&mut shut_m);
        shut_m.step(Input::Sleep, t0, &mut || 0).unwrap();
        let effects = super::tests::command(&mut shut_m, Command::Shutdown, t0);
        assert!(matches!(effects.as_slice(), [Effect::Close]));
        assert!(shut_m.shutting_down);
        assert!(shut_m.saved.is_some());
        assert!(shut_m.secrets.is_some());
        assert!(shut_m.identity.is_some());
        assert_eq!(shut_m.deadline, None);
    }

    #[test]
    fn lan_state_persists_across_start_cancel_and_reset_identity_refreshes_fingerprint() {
        let mut m = Machine::default();
        let old_id = Identity::generate().unwrap();
        let old_fp = fingerprint(&old_id.host_key().unwrap().public);
        m.set_identity(Some(old_id));
        let listening = LanListenerStatus::Listening {
            interface: "en0".into(),
            ipv4: "192.168.1.42".into(),
            port: 41921,
        };
        let custom_order = vec![RouteKind::Relay, RouteKind::Lan, RouteKind::Tailscale];
        m.status.lan = listening.clone();
        m.status.direct_port = 41921;
        m.status.route_priority = custom_order.clone();
        m.status.fingerprint = Some(old_fp.clone());

        // Start enrollment while signed out with LAN active: direct state must survive.
        let t0 = super::tests::now();
        let _ = super::tests::command(
            &mut m,
            Command::Start {
                origin: Some("https://runner.example".into()),
                confirm_account: false,
                owner: Some(1),
            },
            t0,
        );
        assert_eq!(m.status.lan, listening);
        assert_eq!(m.status.direct_port, 41921);
        assert_eq!(m.status.route_priority, custom_order);
        assert_eq!(m.status.fingerprint.as_deref(), Some(old_fp.as_str()));

        // Enter Enrolling and then cancel: direct state and fingerprint must stay intact.
        let response = serde_json::from_str(include_str!(
            "../../../runner-core/src/remote/fixtures/start_response.json"
        ))
        .unwrap();
        m.step(Input::Started(Ok(response)), t0, &mut || 0).unwrap();
        assert_eq!(m.status.lan, listening);
        let _ = super::tests::command(&mut m, Command::Cancel, t0);
        assert_eq!(m.status.lan, listening);
        assert_eq!(m.status.direct_port, 41921);
        assert_eq!(m.status.route_priority, custom_order);
        assert_eq!(m.status.fingerprint.as_deref(), Some(old_fp.as_str()));

        // ResetIdentity while LAN is on: status.fingerprint must refresh to the new identity.
        let new_id = Identity::generate().unwrap();
        let new_fp = fingerprint(&new_id.host_key().unwrap().public);
        assert_ne!(new_fp, old_fp);
        let _ = super::tests::command(&mut m, Command::ResetIdentity(new_id), t0);
        assert_eq!(m.status.lan, listening);
        assert_eq!(m.status.direct_port, 41921);
        assert_eq!(m.status.route_priority, custom_order);
        assert_eq!(m.status.fingerprint.as_deref(), Some(new_fp.as_str()));

        // ResetIdentity while LAN is off: fingerprint clears to None.
        m.status.lan = LanListenerStatus::Off;
        let third_id = Identity::generate().unwrap();
        let _ = super::tests::command(&mut m, Command::ResetIdentity(third_id), t0);
        assert_eq!(m.status.fingerprint, None);
    }
}
