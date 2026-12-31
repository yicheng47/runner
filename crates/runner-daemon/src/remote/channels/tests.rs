use super::super::trust::Trust;
use super::super::{
    machine::{Command, Effect, Input},
    store::{Identity, MemoryStore, SecretStore},
};
use super::*;
use channel::{BrowserConnect, BrowserPair};
use serde_json::Value;

struct Relay {
    routes: Option<Channels>,
    writes: Arc<TrustWrites>,
    pairing_window: PairingWindow,
    companion: Arc<std::sync::OnceLock<Arc<dyn crate::companion::core::Core>>>,
    linger: Arc<crate::companion::LingerStore>,
    machine: Machine,
    root: tempfile::TempDir,
    events: crate::events::EventChannel,
}
impl Relay {
    fn open_window(&self) -> String {
        self.pairing_window
            .open(chrono::Utc::now(), vec![remote::RouteKind::Relay])
            .secret
            .0
            .clone()
    }

    async fn command_persisted(
        &mut self,
        command: Command,
        store: Arc<dyn SecretStore>,
    ) -> Result<(), String> {
        let opening = matches!(&command, Command::OpenPairingWindow);
        let closing = matches!(
            &command,
            Command::ClosePairingWindow
                | Command::Pause(true)
                | Command::Logout
                | Command::ResetIdentity(_)
                | Command::Shutdown
        );
        let writes = self.writes.clone();
        let clock = Clock::default();
        let effects = super::super::apply_input(
            &mut self.machine,
            Input::Command(command),
            &clock,
            self.root.path(),
            &writes,
        )
        .await
        .map_err(|error| match error {
            super::super::ApplyError::Command(error) => error,
            super::super::ApplyError::Persistence(error) => error.into(),
        })?;
        if closing {
            self.pairing_window.close();
        } else if opening {
            self.open_window();
        }
        transition(
            &mut self.routes,
            &self.linger,
            &mut self.machine,
            &effects,
            None,
        );
        let tx = super::super::Snapshots {
            status: tokio::sync::watch::channel(self.machine.status.clone()).0,
            trust: tokio::sync::watch::channel(self.machine.trust()).0,
            match_revision: Arc::new(AtomicU64::new(0)),
        };
        let host_gate = super::super::HostSleepGate::new();
        let (_, mut power_rx) =
            tokio::sync::watch::channel(super::super::liveness::PowerSnapshot::awake());
        let (_, wake_released_rx) = tokio::sync::watch::channel(0u64);
        let hooks = super::super::TestHooks::default();
        super::super::perform(
            &mut self.machine,
            effects,
            &mut None,
            &super::super::transport::HttpClient::new(),
            &store,
            self.root.path(),
            &self.events,
            &tx,
            &clock,
            &writes,
            &host_gate,
            &mut power_rx,
            &wake_released_rx,
            0,
            None,
            &hooks,
        )
        .await
        .map_err(str::to_owned)?;
        Ok(())
    }

    async fn saved_pending_pair(&mut self, id: u32) -> Completion {
        let secret = self.open_window();
        let browser = self.pair_start(id, &secret).await;
        let response = self.frame(id).await;
        let (_, finish, _) = browser.finish(&response, "pending browser").unwrap();
        let instance = self.routes.as_ref().unwrap().entries[&id].instance;
        let (reply, _) = oneshot::channel();
        self.routes.as_mut().unwrap().handle(
            Event::Handshake {
                channel: id,
                instance,
                frame: finish,
                reply,
            },
            &mut self.machine,
            &self.pairing_window,
            self.root.path(),
            &Clock::default(),
            &self.events,
        );
        let completion = self.writes.next().await;
        assert!(completion.saved);
        completion
    }

    fn new() -> Self {
        Self::with_core(Arc::new(crate::companion::tests::Fake::default()))
    }
    fn with_core(core: Arc<dyn crate::companion::core::Core>) -> Self {
        let companion = Arc::new(std::sync::OnceLock::new());
        assert!(companion.set(core).is_ok());
        let identity = Identity::generate().unwrap();
        let mut machine = Machine::default();
        machine.set_identity(Some(identity));
        machine.status.state = remote::RemoteState::Connected {
            since: chrono::Utc::now(),
        };
        machine.status.host_id = Some("7383920468475904".into());
        machine.status.host_name = Some("test-host".into());
        machine.saved = Some(super::super::persistence::Saved {
            version: 1,
            origin: "https://relay.invalid".into(),
            host_id: "7383920468475904".into(),
            relay_url: "wss://relay.invalid/relay/host".into(),
            account: remote::RemoteAccount::default(),
            host_name: "test-host".into(),
            fingerprint: String::new(),
            activated: true,
            claim_expires_at: chrono::Utc::now(),
            paused: false,
            stopped: None,
        });
        machine.host = remote::HostInfo::normalized("test-host", "macos", "arm64", "test", "test");
        let writes = Arc::new(TrustWrites::default());
        let linger = crate::companion::LingerStore::new();
        Self {
            routes: Some(Channels::new(
                writes.clone(),
                companion.clone(),
                linger.clone(),
            )),
            writes,
            pairing_window: PairingWindow::new(),
            companion,
            linger,
            machine,
            root: tempfile::tempdir().unwrap(),
            events: crate::events::EventChannel::new(),
        }
    }
    fn open(&mut self, id: u32) {
        self.routes
            .as_mut()
            .unwrap()
            .open(id, &self.machine)
            .unwrap();
    }
    fn feed(&mut self, id: u32, bytes: &[u8]) {
        assert!(self.routes.as_mut().unwrap().feed(id, bytes));
    }
    async fn output(&mut self) -> Message {
        loop {
            let writes = self.writes.clone();
            let routes = self.routes.as_mut().unwrap();
            let out = tokio::select! {
                event = routes.next() => routes.handle(event, &mut self.machine, &self.pairing_window, self.root.path(), &Clock::default(), &self.events),
                completion = writes.next() => {
                    writes.complete(completion, Some(routes), &mut self.machine, &self.pairing_window, self.root.path(), &self.events);
                    None
                }
            };
            routes.sync(&mut self.machine);
            if let Some(out) = out {
                return out;
            }
        }
    }
    async fn frame(&mut self, id: u32) -> Vec<u8> {
        match self.output().await {
            Message::Binary(bytes) => {
                let (channel, frame) = channel::unwrap(&bytes).unwrap();
                assert_eq!(channel, id);
                frame.to_vec()
            }
            _ => panic!("expected binary frame"),
        }
    }
    async fn pair_start(&mut self, id: u32, secret: &str) -> BrowserPair {
        self.open(id);
        let (browser, pair) = BrowserPair::start_link(
            NoiseKeys {
                private: &[id as u8; 32],
                fixed_ephemeral: None,
            },
            secret,
            [id as u8; 16],
            [9; 32],
        )
        .unwrap();
        self.feed(id, &pair);
        browser
    }
    async fn pair_pin_start(&mut self, id: u32, pin: &str) -> BrowserPair {
        self.open(id);
        let (browser, pair) = BrowserPair::start(
            NoiseKeys {
                private: &[id as u8; 32],
                fixed_ephemeral: None,
            },
            pin,
            [id as u8; 16],
            [9; 32],
        )
        .unwrap();
        self.feed(id, &pair);
        browser
    }
    async fn pair_pin_finish(&mut self, id: u32, pin: &str) -> (Records, Vec<u8>) {
        let browser = self.pair_pin_start(id, pin).await;
        let reply = self.frame(id).await;
        let (transport, finish, host) = browser.finish(&reply, "test browser").unwrap();
        self.feed(id, &finish);
        (Records::new(transport), host)
    }
    async fn pair_finish(&mut self, id: u32, _ignored: &str) -> (Records, Vec<u8>) {
        let secret = self.open_window();
        self.pair_finish_with(id, &secret).await
    }
    async fn pair_finish_with(&mut self, id: u32, secret: &str) -> (Records, Vec<u8>) {
        let browser = self.pair_start(id, secret).await;
        let reply = self.frame(id).await;
        let (transport, finish, host) = browser.finish(&reply, "test browser").unwrap();
        self.feed(id, &finish);
        (Records::new(transport), host)
    }
    async fn hello(&mut self, id: u32, browser: &mut Records) -> Value {
        self.hello_as(id, browser, "test").await
    }
    async fn hello_as(&mut self, id: u32, browser: &mut Records, client: &str) -> Value {
        let hello =
            serde_json::json!({"type":"hello","versions":[1],"client":client,"build":"test"});
        browser.queue(serde_json::to_vec(&hello).unwrap()).unwrap();
        self.flush(id, browser);
        self.message(id, browser).await
    }
    async fn reconnect_as(&mut self, id: u32, host: &[u8], client: &str) {
        let (connecting, connect) = BrowserConnect::start(
            NoiseKeys {
                private: &[1; 32],
                fixed_ephemeral: None,
            },
            host,
        )
        .unwrap();
        self.open(id);
        self.feed(id, &connect);
        let accept = self.frame(id).await;
        let mut browser = Records::new(connecting.accept(&accept).unwrap());
        assert_eq!(
            self.hello_as(id, &mut browser, client).await["type"],
            "welcome"
        );
    }
    /// Waits for the background saves to finish, then reads the file once:
    /// polling it held it open, and Windows refuses to replace an open file.
    async fn saved_kind(&self, expected: remote::DeviceKind) {
        let idle = self.writes.slots.clone().acquire_many_owned(16);
        let _idle = tokio::time::timeout(Duration::from_secs(30), idle)
            .await
            .expect("a trust save never finished")
            .unwrap();
        assert_eq!(
            Trust::load(self.root.path()).unwrap().devices[0].kind,
            expected,
            "the saved trust did not record the kind"
        );
    }
    fn flush(&mut self, id: u32, browser: &mut Records) {
        while let Some(frame) = browser.next_frame().unwrap() {
            self.feed(id, &frame);
        }
    }
    async fn message(&mut self, id: u32, browser: &mut Records) -> Value {
        loop {
            let frame = self.frame(id).await;
            if let Some(bytes) = browser.receive(&frame).unwrap() {
                browser.handled();
                return serde_json::from_slice(&bytes).unwrap();
            }
        }
    }
    fn command(&mut self, command: Command) -> Vec<Message> {
        let opening = matches!(&command, Command::OpenPairingWindow);
        let closing = matches!(
            &command,
            Command::ClosePairingWindow
                | Command::Pause(true)
                | Command::Logout
                | Command::ResetIdentity(_)
                | Command::Shutdown
        );
        let revoke = if let Command::RevokeDevice(f) = &command {
            Some(f.clone())
        } else {
            None
        };
        let (effects, _) = self
            .machine
            .step(Input::Command(command), chrono::Utc::now(), &mut || 0)
            .unwrap();
        if closing {
            self.pairing_window.close();
        } else if opening {
            self.open_window();
        }
        transition(
            &mut self.routes,
            &self.linger,
            &mut self.machine,
            &effects,
            revoke.as_deref(),
        )
    }
}

#[tokio::test]
async fn invalidating_commands_remove_pending_trust_before_a_fresh_daemon_load() {
    for action in [
        "regenerate",
        "close",
        "pause",
        "logout",
        "reset",
        "disable_lan",
        "disable_tailscale",
        "disable_tailscale_with_unavailable_lan",
    ] {
        let mut relay = Relay::new();
        let store = Arc::new(MemoryStore::default());
        relay
            .machine
            .identity
            .as_ref()
            .unwrap()
            .save(store.as_ref())
            .unwrap();
        let (mut confirmed, _) = relay.pair_finish(1, "").await;
        relay.hello(1, &mut confirmed).await;
        let completion = relay.saved_pending_pair(2).await;
        let mut events_rx = relay.events.subscribe();
        if action == "disable_lan"
            || action == "disable_tailscale"
            || action == "disable_tailscale_with_unavailable_lan"
        {
            // Exercise the production `SetLan(false)` / `SetTailscale(false)` last-route shutdown helper directly
            // (including disabling Tailscale when LAN is toggled on in config but unavailable / NoNetwork).
            relay.machine.status.state = remote::RemoteState::Off;
            let mut prev_cfg = super::super::direct_config::DirectConfig::default();
            if action == "disable_lan" {
                prev_cfg.set_lan(true, None).unwrap();
                relay.machine.status.lan = remote::LanListenerStatus::Listening {
                    interface: "en0".into(),
                    ipv4: "192.168.1.42".into(),
                    port: 41920,
                };
            } else if action == "disable_tailscale" {
                prev_cfg.set_tailscale(true, None).unwrap();
                relay.machine.status.tailscale = remote::TailscaleListenerStatus::Listening {
                    interface: "utun4".into(),
                    magic_dns: Some("mac-studio.tail1a2b.ts.net".into()),
                    ipv4: "100.88.14.2".into(),
                    port: 41920,
                };
            } else {
                prev_cfg.set_lan(true, None).unwrap();
                prev_cfg.set_tailscale(true, None).unwrap();
                relay.machine.status.lan = remote::LanListenerStatus::NoNetwork;
                relay.machine.status.tailscale = remote::TailscaleListenerStatus::Listening {
                    interface: "utun4".into(),
                    magic_dns: Some("mac-studio.tail1a2b.ts.net".into()),
                    ipv4: "100.88.14.2".into(),
                    port: 41920,
                };
            }
            let mut next_cfg = prev_cfg.clone();
            if action == "disable_lan" {
                next_cfg.set_lan(false, None).unwrap();
            } else {
                next_cfg.set_tailscale(false, None).unwrap();
            }
            let writes = relay.writes.clone();
            let cancel = tokio_util::sync::CancellationToken::new();
            super::super::shutdown_direct_routes_for_config_change(
                &prev_cfg,
                &next_cfg,
                &mut relay.machine,
                &relay.pairing_window,
                &relay.linger,
                &mut relay.routes,
                relay.root.path(),
                &Clock::default(),
                &relay.events,
                &writes,
                &cancel,
            )
            .await
            .unwrap();
            assert!(
                relay.pairing_window.secret_if_open().is_none(),
                "disabling last active route ({action}) must close pairing window"
            );
            // Late completion arriving after LAN disable must not confirm the device or emit remote/paired.
            relay.writes.clone().complete_in_pools(
                completion,
                None,
                relay.routes.as_mut(),
                &mut relay.machine,
                &relay.pairing_window,
                relay.root.path(),
                &relay.events,
            );
            while let Ok(ev) = events_rx.try_recv() {
                assert_ne!(
                    ev.name, "remote/paired",
                    "late PairFinish completion after disabling last LAN route must not emit remote/paired"
                );
            }
            assert_eq!(relay.machine.trust.devices.len(), 1);
        } else {
            let command = match action {
                "regenerate" => Command::OpenPairingWindow,
                "close" => Command::ClosePairingWindow,
                "pause" => Command::Pause(true),
                "logout" => Command::Logout,
                _ => Command::ResetIdentity(Identity::generate().unwrap()),
            };
            relay
                .command_persisted(command, store.clone())
                .await
                .unwrap();
        }
        assert_fresh_load_refuses_pending_pair(&relay, store.as_ref(), action != "reset");
    }
}

fn assert_fresh_load_refuses_pending_pair(
    relay: &Relay,
    store: &dyn SecretStore,
    keeps_confirmed: bool,
) {
    let (mut machine, _) = Machine::restore(
        super::super::persistence::Saved::load(relay.root.path()).unwrap(),
        None,
        chrono::Utc::now(),
    );
    machine.identity = Identity::load(store).unwrap();
    machine.trust = Trust::load(relay.root.path()).unwrap();
    let writes = Arc::new(TrustWrites::default());
    let pairing_window = PairingWindow::new();
    let mut channels = Channels::new(
        writes.clone(),
        relay.companion.clone(),
        relay.linger.clone(),
    );
    let host = machine.identity.as_ref().unwrap().host_key().unwrap();
    for (device, allowed) in [(2, false), (1, keeps_confirmed)] {
        let id = u32::from(device) + 20;
        channels.open(id, &machine).unwrap();
        let (_, connect) = BrowserConnect::start(
            NoiseKeys {
                private: &[device; 32],
                fixed_ephemeral: None,
            },
            &host.public,
        )
        .unwrap();
        let result = authorize(
            channels.entries.get_mut(&id).unwrap(),
            &connect,
            &mut machine,
            &pairing_window,
            &Clock::default(),
            &mut None,
            &writes.unconfirmed.lock().unwrap(),
            &writes,
        );
        if allowed {
            assert!(matches!(result, Ok(AuthorizedStep::Open { .. })));
        } else {
            assert!(matches!(result, Err(Reject::UnknownDevice)));
        }
    }
    assert_eq!(machine.trust.devices.len(), usize::from(keeps_confirmed));
}

#[tokio::test]
async fn window_reopen_waits_for_pending_trust_removal_before_succeeding() {
    use std::future::Future;
    let mut relay = Relay::new();
    let store = Arc::new(MemoryStore::default());
    relay
        .machine
        .identity
        .as_ref()
        .unwrap()
        .save(store.as_ref())
        .unwrap();
    let (mut confirmed, _) = relay.pair_finish(1, "").await;
    relay.hello(1, &mut confirmed).await;
    let _completion = relay.saved_pending_pair(2).await;
    let writes = relay.writes.clone();
    let issued = writes.issued.load(Ordering::Relaxed);
    let mut command = Box::pin(relay.command_persisted(Command::OpenPairingWindow, store.clone()));
    {
        let _held = writes.saved.lock().unwrap();
        let waker = futures_util::task::noop_waker();
        let mut cx = std::task::Context::from_waker(&waker);
        assert!(command.as_mut().poll(&mut cx).is_pending());
        assert!(writes.issued.load(Ordering::Relaxed) > issued);
    }
    command.await.unwrap();
    assert_fresh_load_refuses_pending_pair(&relay, store.as_ref(), true);
}

#[tokio::test]
async fn failed_pending_trust_removal_does_not_report_window_reopen_success() {
    let mut relay = Relay::new();
    let store = Arc::new(MemoryStore::default());
    relay
        .machine
        .identity
        .as_ref()
        .unwrap()
        .save(store.as_ref())
        .unwrap();
    let (mut confirmed, _) = relay.pair_finish(1, "").await;
    relay.hello(1, &mut confirmed).await;
    let completion = relay.saved_pending_pair(2).await;
    let path = relay.root.path().join("remote-trust.json");
    let held = relay.root.path().join("held-trust.json");
    std::fs::rename(&path, &held).unwrap();
    std::fs::create_dir(&path).unwrap();
    let result = relay
        .command_persisted(Command::OpenPairingWindow, store.clone())
        .await;
    assert!(result.is_err());
    std::fs::remove_dir(&path).unwrap();
    std::fs::rename(&held, &path).unwrap();
    relay
        .command_persisted(Command::OpenPairingWindow, store.clone())
        .await
        .unwrap();
    assert_fresh_load_refuses_pending_pair(&relay, store.as_ref(), true);
    relay.writes.complete(
        completion,
        relay.routes.as_mut(),
        &mut relay.machine,
        &relay.pairing_window,
        relay.root.path(),
        &relay.events,
    );
    assert_fresh_load_refuses_pending_pair(&relay, store.as_ref(), true);
}

#[tokio::test]
async fn pending_pairing_cannot_finish_after_regenerate_close_pause_or_identity_reset() {
    for (action, expected) in [
        ("regenerate", Reject::WrongPin),
        ("close", Reject::NoPin),
        ("pause", Reject::NoPin),
        ("reset", Reject::NoPin),
    ] {
        let mut relay = Relay::new();
        let secret = relay.open_window();
        let browser = relay.pair_start(1, &secret).await;
        let response = relay.frame(1).await;
        let (_, finish, _) = browser.finish(&response, "pending browser").unwrap();
        let command = match action {
            "regenerate" => Command::OpenPairingWindow,
            "close" => Command::ClosePairingWindow,
            "pause" => Command::Pause(true),
            _ => Command::ResetIdentity(Identity::generate().unwrap()),
        };
        relay
            .machine
            .step(Input::Command(command), chrono::Utc::now(), &mut || 0)
            .unwrap();
        if action == "regenerate" {
            relay.open_window();
        } else {
            relay.pairing_window.close();
        }
        let entry = relay.routes.as_mut().unwrap().entries.get_mut(&1).unwrap();
        let mut paired = None;
        let result = authorize(
            entry,
            &finish,
            &mut relay.machine,
            &relay.pairing_window,
            &Clock::default(),
            &mut paired,
            &HashMap::new(),
            &relay.writes,
        );
        assert!(
            matches!(result, Err(reason) if reason == expected),
            "action {action}: expected {expected:?}, got {result:?}"
        );
        assert!(paired.is_none());
        assert!(relay.machine.trust.devices.is_empty());
        assert_eq!(relay.machine.trust.failed_pins, 0);
    }
}

#[tokio::test]
async fn pending_pairing_save_cannot_grant_access_after_regenerate_pause_or_identity_reset() {
    for action in ["regenerate", "pause", "reset", "restart"] {
        let mut relay = Relay::new();
        let mut events = relay.events.subscribe();
        let secret = relay.open_window();
        let browser = relay.pair_start(1, &secret).await;
        let response = relay.frame(1).await;
        let (_, finish, _) = browser.finish(&response, "pending browser").unwrap();
        let instance = relay.routes.as_ref().unwrap().entries[&1].instance;
        let (reply, decision) = oneshot::channel();
        relay.routes.as_mut().unwrap().handle(
            Event::Handshake {
                channel: 1,
                instance,
                frame: finish,
                reply,
            },
            &mut relay.machine,
            &relay.pairing_window,
            relay.root.path(),
            &Clock::default(),
            &relay.events,
        );
        let completion = relay.writes.next().await;
        let command = match action {
            "regenerate" | "restart" => Command::OpenPairingWindow,
            "pause" => Command::Pause(true),
            _ => Command::ResetIdentity(Identity::generate().unwrap()),
        };
        relay.command(command);
        if action == "restart" {
            relay.routes = None;
            let old = std::mem::take(&mut relay.machine);
            let (mut restored, _) = Machine::restore(old.saved, old.secrets, chrono::Utc::now());
            restored.identity = old.identity;
            restored.trust = old.trust;
            relay.machine = restored;
        }
        relay.writes.complete(
            completion,
            relay.routes.as_mut(),
            &mut relay.machine,
            &relay.pairing_window,
            relay.root.path(),
            &relay.events,
        );
        if action == "regenerate" {
            assert!(matches!(
                decision.await.unwrap(),
                Decision::Reject(Reject::BadHandshake)
            ));
        }
        assert!(relay.machine.trust.devices.is_empty());
        assert!(events.try_recv().is_err());
        relay
            .writes
            .save(relay.machine.trust.clone(), relay.root.path().into())
            .await
            .unwrap();
        assert!(Trust::load(relay.root.path()).unwrap().devices.is_empty());
    }
}

#[tokio::test]
async fn regenerate_preserves_authenticated_channels_and_invalidates_previous_secret() {
    let mut relay = Relay::new();
    let (mut first, _) = relay.pair_finish(1, "").await;
    assert_eq!(relay.hello(1, &mut first).await["type"], "welcome");
    let before = relay.machine.trust.devices.clone();
    let stale_secret = relay.open_window();
    assert!(relay.command(Command::OpenPairingWindow).is_empty());
    let fresh_secret = relay.pairing_window.secret_if_open().unwrap().0 .0.clone();
    assert_ne!(stale_secret, fresh_secret);
    assert!(relay.machine.trust.devices == before);
    assert!(relay.routes.as_ref().unwrap().entries[&1].ready);
    first
        .queue(br#"{"type":"overview","id":1}"#.to_vec())
        .unwrap();
    relay.flush(1, &mut first);
    assert_eq!(relay.message(1, &mut first).await["type"], "result");

    // A client using the stale secret fails with WrongPin.
    let stale_browser = relay.pair_start(2, &stale_secret).await;
    let reply = relay.frame(2).await;
    let (_, finish, _) = stale_browser.finish(&reply, "stale").unwrap();
    relay.feed(2, &finish);
    assert_eq!(relay.frame(2).await, Reject::WrongPin.frame());
    assert!(matches!(relay.output().await, Message::Text(_)));

    // The regenerated secret pairs cleanly and closes the single-use window.
    let (mut second, _) = relay.pair_finish_with(3, &fresh_secret).await;
    assert_eq!(relay.hello(3, &mut second).await["type"], "welcome");
    assert_eq!(relay.machine.trust.devices.len(), 2);
    assert!(relay.pairing_window.secret_if_open().is_none());
}

#[tokio::test]
async fn replayed_ik_without_authenticated_hello_keeps_presence_old_and_expires() {
    let mut relay = Relay::new();
    let (mut browser, host) = relay.pair_finish(1, "012345").await;
    relay.hello(1, &mut browser).await;
    relay.routes.as_mut().unwrap().closed(1);
    relay.routes.as_ref().unwrap().sync(&mut relay.machine);
    let before = chrono::Utc::now() - chrono::Duration::hours(1);
    relay.machine.trust.devices[0].last_seen_at = before;
    let (_, connect) = BrowserConnect::start(
        NoiseKeys {
            private: &[1; 32],
            fixed_ephemeral: None,
        },
        &host,
    )
    .unwrap();
    for id in [2, 3] {
        relay.open(id);
        relay.feed(id, &connect);
        relay.frame(id).await;
        assert!(!relay.machine.trust.devices[0].connected);
        assert_eq!(relay.machine.trust.devices[0].last_seen_at, before);
    }
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(31)).await;
    for _ in 0..2 {
        assert!(matches!(relay.output().await, Message::Text(_)));
    }
    assert!(relay.routes.as_ref().unwrap().entries.is_empty());
    assert_eq!(relay.machine.trust.devices[0].last_seen_at, before);
}

#[tokio::test]
async fn pairs_connects_welcomes_and_refuses_requests_over_the_relay() {
    let mut relay = Relay::new();
    let mut events = relay.events.subscribe();
    let (mut browser, host) = relay.pair_finish(1, "012345").await;
    let welcome = relay.hello(1, &mut browser).await;
    assert_eq!(welcome["type"], "welcome");
    assert_eq!(
        welcome["features"],
        serde_json::json!(crate::companion::FEATURES)
    );
    assert_eq!(relay.machine.trust.devices.len(), 1);
    assert!(relay.machine.trust.devices[0].connected);
    assert_eq!(events.try_recv().unwrap().name, "remote/paired");
    assert!(events.try_recv().is_err());
    assert!(!Trust::load(relay.root.path()).unwrap().devices[0].connected);
    browser
        .queue(br#"{"type":"overview","id":7}"#.to_vec())
        .unwrap();
    relay.flush(1, &mut browser);
    let error = relay.message(1, &mut browser).await;
    assert_eq!(error["type"], "result");
    assert_eq!(error["id"], 7);
    let (connecting, connect) = BrowserConnect::start(
        NoiseKeys {
            private: &[1; 32],
            fixed_ephemeral: None,
        },
        &host,
    )
    .unwrap();
    relay.open(2);
    relay.feed(2, &connect);
    let accept = relay.frame(2).await;
    let mut browser2 = Records::new(connecting.accept(&accept).unwrap());
    assert_eq!(relay.hello(2, &mut browser2).await["type"], "welcome");
    let fingerprint = relay.machine.trust.devices[0].fingerprint.clone();
    let closed = relay.command(Command::RevokeDevice(fingerprint));
    assert_eq!(closed.len(), 2);
    assert!(relay.routes.as_ref().unwrap().entries.is_empty());
    relay.open(3);
    relay.feed(3, &connect);
    assert_eq!(relay.frame(3).await, Reject::UnknownDevice.frame());
}

#[tokio::test]
async fn an_authenticated_hello_records_the_kind_its_client_names_and_saves_it() {
    use remote::DeviceKind::{Computer, Phone, Unknown};
    let mut relay = Relay::new();
    let (mut browser, host) = relay.pair_finish(1, "012345").await;
    relay.hello_as(1, &mut browser, "ios").await;
    assert_eq!(relay.machine.trust.devices[0].kind, Phone);
    relay.saved_kind(Phone).await;
    for (id, client, kind) in [
        (2, "runner", Computer),
        (3, "something-new", Unknown),
        (4, "ios", Phone),
    ] {
        relay.reconnect_as(id, &host, client).await;
        assert_eq!(relay.machine.trust.devices[0].kind, kind);
        relay.saved_kind(kind).await;
    }
}

#[tokio::test]
async fn an_ik_connect_without_a_hello_records_no_kind() {
    let mut relay = Relay::new();
    let (mut browser, host) = relay.pair_finish(1, "012345").await;
    relay.hello_as(1, &mut browser, "ios").await;
    relay.routes.as_mut().unwrap().closed(1);
    relay.machine.trust.devices[0].kind = remote::DeviceKind::Unknown;
    let (_, connect) = BrowserConnect::start(
        NoiseKeys {
            private: &[1; 32],
            fixed_ephemeral: None,
        },
        &host,
    )
    .unwrap();
    relay.open(2);
    relay.feed(2, &connect);
    relay.frame(2).await;
    assert_eq!(
        relay.machine.trust.devices[0].kind,
        remote::DeviceKind::Unknown
    );
}

#[tokio::test]
async fn parallel_confirmations_burn_window_at_five_without_sending_pin_locked_or_touching_trust() {
    let mut relay = Relay::new();
    let _secret = relay.open_window();
    let mut finishes = Vec::new();
    for id in 1..=6 {
        let browser = relay.pair_start(id, "wrong-secret-0000000000").await;
        let reply = relay.frame(id).await;
        let (_, finish, _) = browser.finish(&reply, "wrong").unwrap();
        finishes.push((id, finish));
    }
    for (id, finish) in finishes {
        relay.feed(id, &finish);
    }
    let mut wrong = 0;
    let mut no_pin = 0;
    let mut closed = 0;
    while wrong + no_pin < 6 || closed < 6 {
        match relay.output().await {
            Message::Binary(bytes) => {
                let (_, frame) = channel::unwrap(&bytes).unwrap();
                if frame == Reject::WrongPin.frame() {
                    wrong += 1;
                } else {
                    assert_eq!(frame, Reject::NoPin.frame());
                    no_pin += 1;
                }
            }
            Message::Text(_) => closed += 1,
            _ => panic!("unexpected relay output"),
        }
    }
    assert_eq!((wrong, no_pin), (5, 1));
    assert!(relay.pairing_window.secret_if_open().is_none());
    assert_eq!(relay.machine.trust.failed_pins, 0);
    assert!(!relay.machine.trust.pin_locked);

    // Opening a fresh window allows pairing again.
    let (mut browser, _) = relay.pair_finish(7, "").await;
    assert_eq!(relay.hello(7, &mut browser).await["type"], "welcome");
    assert_eq!(relay.machine.trust.devices.len(), 1);
}

#[tokio::test]
async fn pair_frame_outside_window_rejects_with_no_pin_before_cpace_while_ik_still_works() {
    let mut relay = Relay::new();
    // Pair one device first, which closes the single-use window.
    let (mut browser, host) = relay.pair_finish(1, "").await;
    assert_eq!(relay.hello(1, &mut browser).await["type"], "welcome");
    assert!(relay.pairing_window.secret_if_open().is_none());
    relay.routes.as_mut().unwrap().closed(1);

    // Even a truncated/malformed `pairLink` frame (0x08) gets `noPin` before CPace parses it.
    relay.open(2);
    relay.feed(2, &[8, 0, 0]);
    assert_eq!(relay.frame(2).await, Reject::NoPin.frame());
    assert!(matches!(relay.output().await, Message::Text(_)));

    // A full `pair` frame while closed also gets `noPin`.
    let _browser = relay.pair_start(3, "unused-secret-12345678").await;
    assert_eq!(relay.frame(3).await, Reject::NoPin.frame());
    assert!(matches!(relay.output().await, Message::Text(_)));

    // Existing paired device still connects over IK untouched.
    relay.reconnect_as(4, &host, "runner").await;
}

#[tokio::test(start_paused = true)]
async fn expired_window_rejects_pair_with_no_pin_while_ik_remains_unaffected() {
    let mut relay = Relay::new();
    let (mut browser, host) = relay.pair_finish(1, "").await;
    assert_eq!(relay.hello(1, &mut browser).await["type"], "welcome");
    relay.routes.as_mut().unwrap().closed(1);

    let secret = relay.open_window();
    tokio::time::advance(Duration::from_secs(300)).await;
    tokio::task::yield_now().await;

    let _browser = relay.pair_start(2, &secret).await;
    assert_eq!(relay.frame(2).await, Reject::NoPin.frame());
    assert!(matches!(relay.output().await, Message::Text(_)));
    relay.reconnect_as(3, &host, "runner").await;
}

#[tokio::test]
async fn reject_reasons_malformed_frames_and_tampering() {
    for reason in [Reject::NoPin, Reject::BadHandshake, Reject::WrongPin] {
        let mut relay = Relay::new();
        let secret = if reason == Reject::NoPin {
            "closed-window-secret-1234".to_owned()
        } else {
            relay.open_window()
        };
        let b = relay.pair_start(1, &secret).await;
        if reason == Reject::NoPin {
            assert_eq!(relay.frame(1).await, reason.frame());
            continue;
        }
        let reply = relay.frame(1).await;
        let (_, mut finish, _) = b.finish(&reply, "test").unwrap();
        if reason == Reject::BadHandshake {
            finish.truncate(60);
        } else {
            *finish.last_mut().unwrap() ^= 1;
        }
        relay.feed(1, &finish);
        assert_eq!(relay.frame(1).await, reason.frame());
        assert_eq!(relay.machine.trust.failed_pins, 0);
    }
    let mut relay = Relay::new();
    for id in 1..=16 {
        relay.open(id);
    }
    assert_eq!(
        relay.routes.as_mut().unwrap().open(17, &relay.machine),
        Err(Reject::Busy)
    );
    assert!(relay.routes.as_mut().unwrap().feed(999, &[6; 20]));
}

#[tokio::test(start_paused = true)]
async fn deadline_uses_a_fake_clock_and_channel_close_is_isolated() {
    let mut relay = Relay::new();
    relay.open(1);
    relay.open(2);
    tokio::time::advance(Duration::from_secs(30)).await;
    let mut count = 0;
    while !relay.routes.as_ref().unwrap().entries.is_empty() {
        match relay.output().await {
            Message::Binary(bytes) => {
                let (_, frame) = channel::unwrap(&bytes).unwrap();
                assert_eq!(frame, Reject::BadHandshake.frame());
                count += 1;
            }
            Message::Text(_) => {}
            _ => panic!("unexpected"),
        }
    }
    assert_eq!(count, 2);
    assert!(relay.machine.identity.is_some());
}

#[tokio::test]
async fn pause_disconnect_reset_and_route_loss_close_all_channels() {
    for command in [
        Command::Pause(true),
        Command::Logout,
        Command::ResetIdentity(Identity::generate().unwrap()),
    ] {
        let mut relay = Relay::new();
        let (mut b, _) = relay.pair_finish(1, "012345").await;
        relay.hello(1, &mut b).await;
        relay.command(command);
        assert!(relay.routes.is_none());
        assert!(relay.machine.trust.devices.iter().all(|d| !d.connected));
    }
    let mut relay = Relay::new();
    relay.open(1);
    relay.open(2);
    transition(
        &mut relay.routes,
        &relay.linger,
        &mut relay.machine,
        &[Effect::Close],
        None,
    );
    assert!(relay.routes.is_none());
}

fn raw_frame(transport: &mut Transport, record: &[u8]) -> Vec<u8> {
    let mut out = vec![0; record.len() + 16];
    transport.write_message(record, &mut out).unwrap();
    channel::frame(channel::Kind::Data, &out)
}

#[tokio::test]
async fn invalid_records_and_failed_persistence_end_only_their_channel() {
    let mut relay = Relay::new();
    let (mut browser, _) = relay.pair_finish(1, "012345").await;
    relay.hello(1, &mut browser).await;
    relay.feed(1, &[6; 20]);
    assert!(matches!(relay.output().await, Message::Text(_)));
    assert!(relay.machine.identity.is_some());
    assert_eq!(relay.machine.trust.failed_pins, 0);
    let (mut browser, _) = relay.pair_finish(2, "012345").await;
    assert_eq!(relay.hello(2, &mut browser).await["type"], "welcome");
    let mut relay = Relay::new();
    let mut events = relay.events.subscribe();
    std::fs::create_dir(relay.root.path().join("remote-trust.json")).unwrap();
    let secret = relay.open_window();
    let browser = relay.pair_start(1, &secret).await;
    let reply = relay.frame(1).await;
    let (_, finish, _) = browser.finish(&reply, "test").unwrap();
    relay.feed(1, &finish);
    assert_eq!(relay.frame(1).await, Reject::BadHandshake.frame());
    assert!(relay.machine.trust.devices.is_empty());
    assert!(!relay.machine.trust.pin_locked);
    assert_eq!(relay.machine.trust.failed_pins, 0);
    assert!(relay.machine.identity.is_some());
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn failed_pairing_persistence_survives_route_loss_and_blocks_provisional_ik() {
    let mut relay = Relay::new();
    let mut events = relay.events.subscribe();
    std::fs::create_dir(relay.root.path().join("remote-trust.json")).unwrap();
    let (_, host) = relay.pair_finish(1, "").await;
    let routes = relay.routes.as_mut().unwrap();
    let event = routes.next().await;
    assert!(matches!(event, Event::Handshake { .. }));
    routes.handle(
        event,
        &mut relay.machine,
        &relay.pairing_window,
        relay.root.path(),
        &Clock::default(),
        &relay.events,
    );
    transition(
        &mut relay.routes,
        &relay.linger,
        &mut relay.machine,
        &[Effect::Close],
        None,
    );
    assert!(relay.routes.is_none());
    let completion = relay.writes.next().await;
    assert!(!completion.saved);
    std::fs::remove_dir(relay.root.path().join("remote-trust.json")).unwrap();
    relay.routes = Some(Channels::new(
        relay.writes.clone(),
        relay.companion.clone(),
        relay.linger.clone(),
    ));
    relay.open(1);
    let (_, connect) = BrowserConnect::start(
        NoiseKeys {
            private: &[1; 32],
            fixed_ephemeral: None,
        },
        &host,
    )
    .unwrap();
    relay.feed(1, &connect);
    assert_eq!(relay.frame(1).await, Reject::UnknownDevice.frame());
    relay.writes.complete(
        completion,
        relay.routes.as_mut(),
        &mut relay.machine,
        &relay.pairing_window,
        relay.root.path(),
        &relay.events,
    );
    assert!(relay.machine.trust.devices.is_empty());
    assert!(!relay.routes.as_ref().unwrap().entries[&1].ready);
    assert!(events.try_recv().is_err());
    relay
        .writes
        .save(relay.machine.trust.clone(), relay.root.path().to_path_buf())
        .await
        .unwrap();
    assert!(Trust::load(relay.root.path()).unwrap().devices.is_empty());
}

#[tokio::test]
async fn saturated_trust_writer_rejects_pairing_without_a_success_event() {
    let mut relay = Relay::new();
    let mut events = relay.events.subscribe();
    let _occupied = relay
        .writes
        .slots
        .clone()
        .acquire_many_owned(16)
        .await
        .unwrap();
    relay.pair_finish(1, "").await;
    assert_eq!(relay.frame(1).await, Reject::BadHandshake.frame());
    assert!(relay.machine.trust.devices.is_empty());
    assert!(events.try_recv().is_err());
    relay
        .writes
        .save(relay.machine.trust.clone(), relay.root.path().to_path_buf())
        .await
        .unwrap();
    assert!(Trust::load(relay.root.path()).unwrap().devices.is_empty());
}

#[tokio::test]
async fn persisted_pairing_after_route_loss_cannot_open_a_reused_channel_number() {
    let mut relay = Relay::new();
    let mut events = relay.events.subscribe();
    relay.pair_finish(1, "").await;
    let routes = relay.routes.as_mut().unwrap();
    let event = routes.next().await;
    routes.handle(
        event,
        &mut relay.machine,
        &relay.pairing_window,
        relay.root.path(),
        &Clock::default(),
        &relay.events,
    );
    let completion = relay.writes.next().await;
    assert!(completion.saved);
    let old_instance = completion.instance;
    transition(
        &mut relay.routes,
        &relay.linger,
        &mut relay.machine,
        &[Effect::Close],
        None,
    );
    relay.routes = Some(Channels::new(
        relay.writes.clone(),
        relay.companion.clone(),
        relay.linger.clone(),
    ));
    relay.open(1);
    relay.writes.complete(
        completion,
        relay.routes.as_mut(),
        &mut relay.machine,
        &relay.pairing_window,
        relay.root.path(),
        &relay.events,
    );
    assert_eq!(events.try_recv().unwrap().name, "remote/paired");
    assert!(events.try_recv().is_err());
    let routes = relay.routes.as_mut().unwrap();
    assert!(!routes.entries[&1].ready);
    for event in [
        Event::Send {
            channel: 1,
            instance: old_instance,
            frame: vec![6; 20],
        },
        Event::Finished {
            channel: 1,
            instance: old_instance,
            reason: "closed",
        },
    ] {
        assert!(routes
            .handle(
                event,
                &mut relay.machine,
                &relay.pairing_window,
                relay.root.path(),
                &Clock::default(),
                &relay.events
            )
            .is_none());
    }
    assert!(routes.entries.contains_key(&1));
}

#[tokio::test]
async fn overlapping_pairings_of_one_device_preserve_the_successful_save_in_either_order() {
    for success_first in [false, true] {
        let mut relay = Relay::new();
        let mut events = relay.events.subscribe();
        std::fs::create_dir(relay.root.path().join("remote-trust.json")).unwrap();
        relay.pair_finish(1, "").await;
        let routes = relay.routes.as_mut().unwrap();
        let event = routes.next().await;
        routes.handle(
            event,
            &mut relay.machine,
            &relay.pairing_window,
            relay.root.path(),
            &Clock::default(),
            &relay.events,
        );
        let failed = relay.writes.next().await;
        assert!(!failed.saved);
        std::fs::remove_dir(relay.root.path().join("remote-trust.json")).unwrap();
        let second_secret = relay.open_window();
        relay.open(2);
        let (browser, pair) = BrowserPair::start_link(
            NoiseKeys {
                private: &[1; 32],
                fixed_ephemeral: None,
            },
            &second_secret,
            [2; 16],
            [9; 32],
        )
        .unwrap();
        relay.feed(2, &pair);
        let reply = relay.frame(2).await;
        let (_, finish, _) = browser.finish(&reply, "same browser").unwrap();
        relay.feed(2, &finish);
        let routes = relay.routes.as_mut().unwrap();
        let event = routes.next().await;
        routes.handle(
            event,
            &mut relay.machine,
            &relay.pairing_window,
            relay.root.path(),
            &Clock::default(),
            &relay.events,
        );
        let successful = relay.writes.next().await;
        assert!(successful.saved);
        let completions = if success_first {
            [successful, failed]
        } else {
            [failed, successful]
        };
        for completion in completions {
            relay.writes.complete(
                completion,
                relay.routes.as_mut(),
                &mut relay.machine,
                &relay.pairing_window,
                relay.root.path(),
                &relay.events,
            );
        }
        assert_eq!(relay.machine.trust.devices.len(), 1);
        assert!(relay.writes.unconfirmed.lock().unwrap().is_empty());
        assert_eq!(events.try_recv().unwrap().name, "remote/paired");
        assert!(events.try_recv().is_err());
        assert_eq!(Trust::load(relay.root.path()).unwrap().devices.len(), 1);
    }
}

#[tokio::test]
async fn companion_requires_hello_and_negotiates_its_version() {
    let mut relay = Relay::new();
    let (mut b, _) = relay.pair_finish(1, "012345").await;
    b.queue(br#"{"type":"overview","id":1}"#.to_vec()).unwrap();
    relay.flush(1, &mut b);
    assert!(matches!(relay.output().await, Message::Text(_)));
    let (mut b, _) = relay.pair_finish(2, "012345").await;
    b.queue(br#"{"type":"hello","versions":[2],"client":"test","build":"test"}"#.to_vec())
        .unwrap();
    relay.flush(2, &mut b);
    assert_eq!(relay.message(2, &mut b).await["code"], "unsupportedVersion");
    assert!(matches!(relay.output().await, Message::Text(_)));
}

#[tokio::test]
async fn queue_overflow_and_an_empty_frame_close_only_the_addressed_channel() {
    let mut relay = Relay::new();
    relay.open(1);
    relay.open(2);
    let frame = vec![0; channel::MAX_FRAME];
    let mut overflow = false;
    for _ in 0..17 {
        if !relay.routes.as_mut().unwrap().feed(1, &frame) {
            overflow = true;
            break;
        }
    }
    assert!(overflow);
    assert!(!relay.routes.as_ref().unwrap().entries.contains_key(&1));
    assert!(relay.routes.as_ref().unwrap().entries.contains_key(&2));
    relay.feed(2, b"");
    assert_eq!(relay.frame(2).await, Reject::BadHandshake.frame());
    assert_eq!(relay.machine.trust.failed_pins, 0);
}

#[tokio::test]
async fn a_trust_write_does_not_hold_up_an_open_channel() {
    let mut relay = Relay::new();
    let (mut first, _) = relay.pair_finish(1, "012345").await;
    relay.hello(1, &mut first).await;
    let writer = relay.routes.as_ref().unwrap().writes.clone();
    let (held, ready) = oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        let _guard = writer.saved.lock().unwrap();
        let _ = held.send(());
        let _ = wait.recv();
    });
    ready.await.unwrap();
    let (mut second, _) = relay.pair_finish(2, "012345").await;
    first
        .queue(br#"{"type":"overview","id":9}"#.to_vec())
        .unwrap();
    relay.flush(1, &mut first);
    assert_eq!(relay.message(1, &mut first).await["type"], "result");
    release.send(()).unwrap();
    thread.join().unwrap();
    assert_eq!(relay.hello(2, &mut second).await["type"], "welcome");
}

#[test]
fn a_delayed_trust_snapshot_cannot_restore_revoked_devices() {
    let root = tempfile::tempdir().unwrap();
    let writer = TrustWrites::default();
    let mut old = Trust::default();
    old.record_paired(&[1; 32], "test".into(), chrono::Utc::now())
        .unwrap();
    writer.persist(2, &Trust::default(), root.path()).unwrap();
    writer.persist(1, &old, root.path()).unwrap();
    assert!(Trust::load(root.path()).unwrap().devices.is_empty());
}

#[tokio::test]
async fn socket_loop_pairs_over_an_in_process_websocket_and_answers_heartbeats() {
    use super::super::{spawn_with_store, store::MemoryStore, transport};
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::{tungstenite::protocol::Role, WebSocketStream};
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(MemoryStore::default());
    let identity = Identity::generate().unwrap();
    let fp = remote::fingerprint(&identity.host_key().unwrap().public);
    identity.save(store.as_ref()).unwrap();
    store
        .put(
            "https://relay.invalid",
            &serde_json::to_vec(&super::super::store::Secrets {
                v: 2,
                key: None,
                credential: remote::Secret(format!("rhc_{}", "a".repeat(43))),
            })
            .unwrap(),
        )
        .unwrap();
    super::super::persistence::Saved {
        version: 1,
        origin: "https://relay.invalid".into(),
        host_id: "7383920468475904".into(),
        relay_url: "wss://relay.invalid/relay/host".into(),
        account: remote::RemoteAccount::default(),
        host_name: "test-host".into(),
        fingerprint: fp,
        activated: true,
        claim_expires_at: chrono::Utc::now(),
        paused: true,
        stopped: None,
    }
    .save(root.path())
    .unwrap();
    let handle = spawn_with_store(
        root.path().into(),
        store,
        crate::events::EventChannel::new(),
    );
    handle.set_companion_core(Arc::new(crate::companion::tests::Fake::default()));
    let (host_io, peer_io) = tokio::io::duplex(remote::MAX_RELAY_SIZE * 2);
    let mut peer = WebSocketStream::from_raw_socket(peer_io, Role::Server, None).await;
    let host = transport::socket(
        Box::new(host_io),
        &remote::HostInfo::normalized("test", "macos", "arm64", "test", "test"),
    )
    .await
    .unwrap();
    let hello = peer.next().await.unwrap().unwrap();
    let hello: Value = serde_json::from_str(hello.to_text().unwrap()).unwrap();
    assert_eq!(hello["features"], serde_json::json!(["channels"]));
    handle
        .request(Command::TestSocket(transport::TestSocket(Box::new(host))))
        .await
        .unwrap();
    let opened = handle.open_pairing_window().await.unwrap();
    let parsed_link = remote::PairingLink::parse(&opened.link.0).unwrap();
    peer.send(Message::Text(
        r#"{"type":"channelOpen","channel":17}"#.into(),
    ))
    .await
    .unwrap();
    let (browser, pair) = BrowserPair::start_link(
        NoiseKeys {
            private: &[1; 32],
            fixed_ephemeral: None,
        },
        &parsed_link.secret.0,
        [2; 16],
        [3; 32],
    )
    .unwrap();
    peer.send(Message::Binary(channel::wrap(17, &pair).into()))
        .await
        .unwrap();
    let Message::Binary(reply) = peer.next().await.unwrap().unwrap() else {
        panic!("expected pair reply")
    };
    let (id, reply) = channel::unwrap(&reply).unwrap();
    assert_eq!(id, 17);
    let (browser, finish, _) = browser.finish(reply, "in-process browser").unwrap();
    let mut browser = Records::new(browser);
    peer.send(Message::Binary(channel::wrap(17, &finish).into()))
        .await
        .unwrap();
    browser
        .queue(br#"{"type":"hello","versions":[1],"client":"test","build":"test"}"#.to_vec())
        .unwrap();
    while let Some(frame) = browser.next_frame().unwrap() {
        peer.send(Message::Binary(channel::wrap(17, &frame).into()))
            .await
            .unwrap();
    }
    loop {
        let Message::Binary(bytes) = peer.next().await.unwrap().unwrap() else {
            panic!("expected encrypted record")
        };
        let (id, frame) = channel::unwrap(&bytes).unwrap();
        assert_eq!(id, 17);
        if let Some(bytes) = browser.receive(frame).unwrap() {
            let welcome: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(welcome["type"], "welcome");
            assert_eq!(
                welcome["features"],
                serde_json::json!(crate::companion::FEATURES)
            );
            break;
        }
    }
    assert!(handle.trust().devices[0].connected);
    peer.send(Message::Ping(vec![1, 2, 3].into()))
        .await
        .unwrap();
    assert_eq!(
        peer.next().await.unwrap().unwrap(),
        Message::Pong(vec![1, 2, 3].into())
    );
    peer.send(Message::Binary(channel::wrap(999, &[6; 20]).into()))
        .await
        .unwrap();
    let fingerprint = handle.trust().devices[0].fingerprint.clone();
    handle.revoke_device(fingerprint).await.unwrap();
    let close = peer.next().await.unwrap().unwrap();
    assert_eq!(
        close.to_text().unwrap(),
        r#"{"type":"closeChannel","channel":17}"#
    );
    assert!(handle.trust().devices.is_empty());
    handle.shutdown().await;
}
async fn raw_record(relay: &mut Relay, id: u32, browser: &mut Transport) -> Vec<u8> {
    let frame = relay.frame(id).await;
    let mut out = vec![0; frame.len()];
    let n = browser.read_message(&frame[1..], &mut out).unwrap();
    out.truncate(n);
    out
}

#[tokio::test]
async fn a_browser_without_credit_does_not_block_other_channels() {
    let mut relay = Relay::new();
    let secret = relay.open_window();
    let browser = relay.pair_start(1, &secret).await;
    let reply = relay.frame(1).await;
    let (mut browser, finish, _) = browser.finish(&reply, "slow").unwrap();
    relay.feed(1, &finish);
    let hello = [
        &[1],
        br#"{"type":"hello","versions":[1],"client":"test","build":"test"}"#.as_slice(),
    ]
    .concat();
    relay.feed(1, &raw_frame(&mut browser, &hello));
    let mut spent = 0;
    let mut cost = 0;
    let mut paused = false;
    loop {
        let record = raw_record(&mut relay, 1, &mut browser).await;
        if record[0] == 1 {
            spent += record.len() - 1;
            cost += record.len() + 17 + 64;
            break;
        }
    }
    'flood: while spent < channel::INITIAL_CREDIT {
        relay.feed(
            1,
            &raw_frame(
                &mut browser,
                &[&[1], br#"{"type":"x","id":0}"#.as_slice()].concat(),
            ),
        );
        loop {
            let Ok(record) = tokio::time::timeout(
                Duration::from_secs(2),
                raw_record(&mut relay, 1, &mut browser),
            )
            .await
            else {
                paused = true;
                break 'flood;
            };
            if record[0] != 2 {
                spent += record.len() - 1;
                cost += record.len() + 17 + 64;
            }
            if record[0] == 1 || spent == channel::INITIAL_CREDIT {
                break;
            }
        }
    }
    assert!(paused || spent == channel::INITIAL_CREDIT);
    assert!(cost <= channel::MAX_IN_FLIGHT);
    let (mut second, _) = relay.pair_finish(2, "012345").await;
    assert_eq!(relay.hello(2, &mut second).await["type"], "welcome");
    // Keep a response pending even when credit ended exactly at a message boundary.
    relay.feed(
        1,
        &raw_frame(
            &mut browser,
            &[&[1], br#"{"type":"x","id":1}"#.as_slice()].concat(),
        ),
    );
    let mut credit = vec![2];
    credit.extend_from_slice(&(spent as u32).to_be_bytes());
    relay.feed(1, &raw_frame(&mut browser, &credit));
    let record = loop {
        let record = raw_record(&mut relay, 1, &mut browser).await;
        if record[0] != 2 {
            break record;
        }
    };
    assert_eq!(record[0], 1);
    assert!(record.len() > 1);
}

#[tokio::test]
async fn adapter_serves_overview_terminal_and_input_over_the_encrypted_channel() {
    let fake = Arc::new(crate::companion::tests::Fake::default());
    let mut relay = Relay::with_core(fake.clone());
    let (mut browser, _) = relay.pair_finish(1, "012345").await;
    let welcome = relay.hello(1, &mut browser).await;
    assert_eq!(
        welcome["features"],
        serde_json::json!(crate::companion::FEATURES)
    );
    browser
        .queue(br#"{"type":"overview","id":1}"#.to_vec())
        .unwrap();
    relay.flush(1, &mut browser);
    let overview = relay.message(1, &mut browser).await;
    let golden: Value = serde_json::from_slice(include_bytes!(
        "../../../../runner-core/src/companion/fixtures/result_overview.json"
    ))
    .unwrap();
    assert_eq!(overview["result"], golden["result"]);
    browser.queue(br#"{"type":"attach","id":2,"session":"terminal","cols":80,"rows":24,"control":"take","history":3}"#.to_vec()).unwrap();
    relay.flush(1, &mut browser);
    assert_eq!(
        relay.message(1, &mut browser).await,
        serde_json::json!({"type":"result","id":2,"result":null})
    );
    let snapshot = relay.message(1, &mut browser).await;
    assert_eq!(snapshot["type"], "snapshot");
    assert_eq!(snapshot["more"], false);
    assert_eq!(relay.message(1, &mut browser).await["type"], "resized");
    browser
        .queue(br#"{"type":"input","id":3,"session":"terminal","data":"aGVsbG8="}"#.to_vec())
        .unwrap();
    relay.flush(1, &mut browser);
    assert_eq!(relay.message(1, &mut browser).await["id"], 3);
    {
        let input = fake.input.lock().unwrap();
        assert_eq!(input[0].1, b"hello");
        assert!(
            matches!(&input[0].2, runner_core::protocol::terminal::InputEvent::Key { kind: runner_core::protocol::terminal::InputKind::Content { text } } if text == "hello")
        );
    }
    browser
        .queue(br#"{"type":"post","id":4,"mission":"ignored","to":[],"text":"ignored"}"#.to_vec())
        .unwrap();
    relay.flush(1, &mut browser);
    assert_eq!(
        relay.message(1, &mut browser).await["code"],
        "unknownRequest"
    );
    assert_eq!(*fake.history.lock().unwrap(), [3]);
    browser
        .queue(br#"{"type":"detach","id":5,"session":"terminal"}"#.to_vec())
        .unwrap();
    relay.flush(1, &mut browser);
    assert_eq!(relay.message(1, &mut browser).await["id"], 5);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pty_that_stops_reading_its_input_stalls_only_that_sessions_input_1377() {
    use crate::companion::core::DaemonCore;
    use crate::session::runtime::{
        OutputStream, RuntimeOutput, RuntimeResult, RuntimeSession, SessionRuntime, SessionStatus,
        SpawnSpec,
    };
    use std::sync::{Condvar, Mutex as StdMutex};

    /// Writes to `block_session` block until released, as when its agent stops reading its tty.
    #[derive(Default)]
    struct BlockingStdinRuntime {
        spawns: StdMutex<Vec<(String, Option<std::sync::mpsc::Sender<RuntimeOutput>>)>>,
        block_session: StdMutex<Option<String>>,
        written: StdMutex<Vec<(String, Vec<u8>)>>,
        entered_write: tokio::sync::Notify,
        release_write: (StdMutex<bool>, Condvar),
    }

    impl BlockingStdinRuntime {
        fn release(&self) {
            *self.release_write.0.lock().unwrap() = true;
            self.release_write.1.notify_all();
        }

        fn wrote(&self, session: &str, bytes: &[u8]) -> bool {
            self.written
                .lock()
                .unwrap()
                .iter()
                .any(|(id, written)| id == session && written == bytes)
        }
    }

    impl SessionRuntime for BlockingStdinRuntime {
        fn spawn(&self, spec: SpawnSpec) -> RuntimeResult<(RuntimeSession, OutputStream)> {
            let (tx, rx) = std::sync::mpsc::channel();
            let _ = tx.send(RuntimeOutput::Stream(b"\x1b[?2004h".to_vec()));
            let session = RuntimeSession {
                runtime: "fake".into(),
                session_id: spec.session_id.clone(),
            };
            self.spawns
                .lock()
                .unwrap()
                .push((spec.session_id, Some(tx)));
            Ok((session, OutputStream::new(rx, Default::default())))
        }

        fn stop(&self, session: &RuntimeSession) -> RuntimeResult<()> {
            for (id, tx) in self.spawns.lock().unwrap().iter_mut() {
                if id == &session.session_id {
                    tx.take();
                }
            }
            Ok(())
        }

        fn send_bytes(&self, session: &RuntimeSession, bytes: &[u8]) -> RuntimeResult<()> {
            let blocked = self
                .block_session
                .lock()
                .unwrap()
                .as_deref()
                .is_some_and(|blocked| blocked == session.session_id);
            if blocked {
                let mut released = self.release_write.0.lock().unwrap();
                if !*released {
                    self.entered_write.notify_waiters();
                }
                while !*released {
                    released = self.release_write.1.wait(released).unwrap();
                }
            }
            self.written
                .lock()
                .unwrap()
                .push((session.session_id.clone(), bytes.to_vec()));
            Ok(())
        }

        fn send_key(&self, _: &RuntimeSession, _: &str) -> RuntimeResult<()> {
            Ok(())
        }

        fn resize(&self, _: &RuntimeSession, _: u16, _: u16, _: u16, _: u16) -> RuntimeResult<()> {
            Ok(())
        }

        fn status(&self, _: &RuntimeSession) -> RuntimeResult<Option<SessionStatus>> {
            Ok(Some(SessionStatus {
                alive: false,
                exit_code: Some(0),
                ..Default::default()
            }))
        }
    }

    /// The next frame on `id`; channel 22 stays live and may push frames of its own meanwhile.
    async fn frame_on(relay: &mut Relay, id: u32) -> Vec<u8> {
        loop {
            if let Message::Binary(bytes) = relay.output().await {
                let (channel, frame) = channel::unwrap(&bytes).unwrap();
                if channel == id {
                    return frame.to_vec();
                }
            }
        }
    }

    async fn recv_until_id(
        relay: &mut Relay,
        channel_id: u32,
        browser: &mut Records,
        id: u64,
    ) -> Value {
        loop {
            let msg = relay.message(channel_id, browser).await;
            relay.flush(channel_id, browser);
            if msg["id"].as_u64() == Some(id) {
                return msg;
            }
        }
    }

    let temp = tempfile::tempdir().unwrap();
    let mut core = crate::test_support::test_core_in(temp.path().join("app-data"));
    core.db = Arc::new(crate::db::open_pool(&temp.path().join("runner.db")).unwrap());
    core.usage = Arc::new(crate::usage::UsageService::without_fetch());
    let runtime = Arc::new(BlockingStdinRuntime::default());
    struct ReleaseOnDrop(Arc<BlockingStdinRuntime>);
    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            self.0.release();
        }
    }
    let _release_guard = ReleaseOnDrop(runtime.clone());
    core.sessions = crate::session::SessionManager::new(
        core.runtime_shell_env.clone(),
        core.runtime_discovery.clone(),
        runtime.clone(),
    );
    let deadline = Duration::from_millis(300);
    core.sessions.set_input_deadline(deadline);
    core.sessions.set_runtime_events(core.events.clone());
    {
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(&conn, "role-codex", "coder", "codex", "codex");
    }
    let core = Arc::new(core);
    let mut events = core.events.subscribe();

    let cwd = Some(temp.path().to_string_lossy().into_owned());
    let start = || {
        crate::ops::session::session_start_direct(
            &core,
            crate::ops::session::DirectLaunch {
                role_id: Some("role-codex".into()),
                cwd: cwd.clone(),
                cols: Some(80),
                rows: Some(24),
                ..Default::default()
            },
        )
        .unwrap()
        .session
        .id
    };
    let wedged = start();
    let healthy = start();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !core.sessions.session_live(&wedged) || !core.sessions.session_live(&healthy) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("both sessions become live");

    let mut relay = Relay::with_core(Arc::new(DaemonCore::new(Arc::downgrade(&core))));
    let (mut ch22, host_public) = relay.pair_finish(22, "012345").await;
    assert_eq!(
        relay.hello_as(22, &mut ch22, "desktop").await["type"],
        "welcome"
    );
    let attach = serde_json::json!({
        "type": "attach",
        "id": 1,
        "session": wedged,
        "cols": 80,
        "rows": 24,
        "control": "take",
        "history": 3
    });
    ch22.queue(serde_json::to_vec(&attach).unwrap()).unwrap();
    relay.flush(22, &mut ch22);
    assert_eq!(
        recv_until_id(&mut relay, 22, &mut ch22, 1).await["type"],
        "result"
    );

    // Remote typing reaches the wedged session's PTY, which stops draining it.
    let ch22_instance = relay.routes.as_ref().unwrap().entries[&22].instance;
    let entered = runtime.entered_write.notified();
    *runtime.block_session.lock().unwrap() = Some(wedged.clone());
    core.sessions
        .browser_input(&wedged, ch22_instance, b"hello")
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), entered)
        .await
        .expect("the wedged session's write blocks in the PTY");

    // Channel 22 keeps serving: more input for the wedged session, then a Ping.
    let input = serde_json::json!({
        "type": "input",
        "id": 4,
        "session": wedged,
        "data": "eA=="
    });
    ch22.queue(serde_json::to_vec(&input).unwrap()).unwrap();
    relay.flush(22, &mut ch22);
    ch22.queue(br#"{"type":"ping","id":5}"#.to_vec()).unwrap();
    relay.flush(22, &mut ch22);
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut input_reply, mut pong) = (false, false);
        while !input_reply || !pong {
            let msg = relay.message(22, &mut ch22).await;
            relay.flush(22, &mut ch22);
            input_reply |= msg["id"].as_u64() == Some(4) && msg["type"] == "result";
            pong |= msg["id"].as_u64() == Some(5) && msg["type"] == "pong";
        }
    })
    .await
    .expect("channel 22 answers its Input and Ping while the write is blocked");

    // A reconnect gets its Welcome, whose initialization reads every session's status.
    let (connecting, connect) = BrowserConnect::start(
        NoiseKeys {
            private: &[22; 32],
            fixed_ephemeral: None,
        },
        &host_public,
    )
    .unwrap();
    relay.open(23);
    relay.feed(23, &connect);
    let accept = frame_on(&mut relay, 23).await;
    let mut ch23 = Records::new(connecting.accept(&accept).unwrap());
    let hello =
        serde_json::json!({"type":"hello","versions":[1],"client":"desktop","build":"test"});
    ch23.queue(serde_json::to_vec(&hello).unwrap()).unwrap();
    relay.flush(23, &mut ch23);
    let welcome = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let frame = frame_on(&mut relay, 23).await;
            if let Some(bytes) = ch23.receive(&frame).unwrap() {
                ch23.handled();
                return serde_json::from_slice::<Value>(&bytes).unwrap();
            }
        }
    })
    .await
    .expect("channel 23 gets its Welcome while the write is blocked");
    assert_eq!(welcome["type"], "welcome");

    // The app's status reads and focus marks complete.
    let mut calls = tokio::task::JoinSet::new();
    let status_core = core.clone();
    calls.spawn_blocking(move || {
        crate::ops::session::session_status_snapshot(&status_core).unwrap();
    });
    let counts_core = core.clone();
    calls.spawn_blocking(move || {
        crate::ops::session::live_session_counts(&counts_core).unwrap();
    });
    let viewed_core = core.clone();
    let viewed = wedged.clone();
    calls.spawn_blocking(move || {
        crate::ops::node::mark_direct_sessions_viewed(&viewed_core, &[viewed]).unwrap();
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(call) = calls.join_next().await {
            call.unwrap();
        }
    })
    .await
    .expect("status snapshot, live counts and viewed marks complete");

    // Closing a channel releases its terminal control, and other sessions keep taking input.
    relay.routes.as_mut().unwrap().closed(23);
    let healthy_core = core.clone();
    let healthy_id = healthy.clone();
    tokio::time::timeout(
        Duration::from_secs(5),
        tokio::task::spawn_blocking(move || {
            healthy_core.sessions.desktop_input(&healthy_id, b"ls\n")
        }),
    )
    .await
    .expect("desktop input to a healthy session is not held up")
    .unwrap()
    .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !runtime.wrote(&healthy, b"ls\n") {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the healthy session's input is written");

    // At the deadline the blocked typing reports, as a visible input error, that it is still
    // waiting, and further input to the wedged session is refused.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let event = events.recv().await.unwrap();
            if event.name == "session/input-error"
                && event.payload["session_id"] == wedged.as_str()
                && event.payload["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("arrives if the session reads again"))
            {
                return;
            }
        }
    })
    .await
    .expect("the wedged session's typing reports once its write is overdue");
    let refused = core.sessions.inject_stdin(&wedged, b"y").unwrap_err();
    assert!(refused.to_string().contains("was dropped"), "{refused}");

    // Once the agent reads again, the session takes input.
    runtime.release();
    let idle_core = core.clone();
    let idle_id = wedged.clone();
    tokio::task::spawn_blocking(move || idle_core.sessions.wait_for_idle_input(&idle_id))
        .await
        .unwrap();
    core.sessions.inject_stdin(&wedged, b"z").unwrap();
    assert!(runtime.wrote(&wedged, b"hello") && runtime.wrote(&wedged, b"z"));
    assert!(!runtime.wrote(&wedged, b"y"));

    relay.routes.as_mut().unwrap().closed(22);
    crate::ops::session::session_stop(&core, &wedged).unwrap();
    crate::ops::session::session_stop(&core, &healthy).unwrap();
}

struct Gate {
    entered: tokio::sync::Notify,
    state: std::sync::Mutex<bool>,
    cv: std::sync::Condvar,
}
impl Default for Gate {
    fn default() -> Self {
        Self {
            entered: tokio::sync::Notify::new(),
            state: std::sync::Mutex::new(true),
            cv: std::sync::Condvar::new(),
        }
    }
}
impl Gate {
    fn hold(&self) {
        *self.state.lock().unwrap() = false;
    }
    fn release(&self) {
        *self.state.lock().unwrap() = true;
        self.cv.notify_all();
    }
    fn enter(&self) {
        let mut open = self.state.lock().unwrap();
        if !*open {
            self.entered.notify_waiters();
        }
        while !*open {
            open = self.cv.wait(open).unwrap();
        }
    }
}

#[derive(Default)]
struct GatedCore {
    events: crate::events::EventChannel,
    statuses_gate: Gate,
    attach_gate: Gate,
    input_gate: Gate,
    resize_gate: Gate,
    post_gate: Gate,
    detach_gate: Gate,
    release_gate: Gate,
    detached_count: std::sync::atomic::AtomicUsize,
    released_channels: std::sync::Mutex<Vec<u64>>,
    calls: std::sync::Mutex<Vec<String>>,
}
impl GatedCore {
    fn release_all(&self) {
        self.statuses_gate.release();
        self.attach_gate.release();
        self.input_gate.release();
        self.resize_gate.release();
        self.post_gate.release();
        self.detach_gate.release();
        self.release_gate.release();
    }
}
impl crate::companion::core::Core for GatedCore {
    fn overview(&self) -> crate::companion::core::Result<companion::Overview> {
        Ok(companion::Overview {
            projects: vec![],
            tabs: vec![],
            missions: vec![],
            sessions: Default::default(),
            sidebar: None,
            terminal_palette: None,
        })
    }
    fn statuses(
        &self,
    ) -> crate::companion::core::Result<std::collections::BTreeMap<String, companion::SessionStatus>>
    {
        self.statuses_gate.enter();
        Ok(Default::default())
    }
    fn subscribe(
        &self,
    ) -> crate::companion::core::Result<tokio::sync::broadcast::Receiver<crate::events::AppEvent>>
    {
        Ok(self.events.subscribe())
    }
    fn attach(
        self: Arc<Self>,
        session: &str,
        _history: usize,
        channel: u64,
    ) -> crate::companion::core::Result<crate::companion::core::Attachment> {
        self.attach_gate.enter();
        self.calls
            .lock()
            .unwrap()
            .push(format!("attach:{session}:{channel}"));
        let make = move || {
            let snapshot = runner_core::protocol::terminal::TerminalSnapshot {
                graphics_owner: false,
                remote_graphics: false,
                seq: 1,
                format: Default::default(),
                unavailable: false,
                cols: 80,
                rows: 24,
                cell_width: 0,
                cell_height: 0,
                title_stack: Vec::new(),
                bytes: b"ready".to_vec(),
                stream: None,
                preceding_char: None,
                unfinished_len: 0,
                activity: None,
                controller: runner_core::protocol::terminal::TerminalController::Browser {
                    channel,
                    name: "test browser".into(),
                },
            };
            struct IdleFrames(
                Arc<std::sync::atomic::AtomicBool>,
                Arc<std::sync::Condvar>,
                Arc<std::sync::Mutex<()>>,
            );
            impl runner_core::protocol::terminal::TerminalSubscription for IdleFrames {
                fn recv(
                    &mut self,
                ) -> std::result::Result<
                    runner_core::protocol::terminal::TerminalFrame,
                    runner_core::protocol::ClientError,
                > {
                    let mut guard = self.2.lock().unwrap();
                    while !self.0.load(Ordering::Acquire) {
                        guard = self.1.wait(guard).unwrap();
                    }
                    Err(runner_core::protocol::ClientError::msg("closed"))
                }
                fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
                    let closed = self.0.clone();
                    let cv = self.1.clone();
                    let lock = self.2.clone();
                    Arc::new(move || {
                        let _guard = lock.lock().unwrap();
                        closed.store(true, Ordering::Release);
                        cv.notify_all();
                    })
                }
            }
            let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let cv = Arc::new(std::sync::Condvar::new());
            let lock = Arc::new(std::sync::Mutex::new(()));
            Ok(runner_core::protocol::terminal::TerminalAttachment {
                subscriber_id: 1,
                snapshot,
                frames: Box::new(IdleFrames(closed, cv, lock)),
            })
        };
        Ok(crate::companion::core::Attachment {
            terminal: make()?,
            resync: Arc::new(move |_| make()),
        })
    }
    fn resize(
        &self,
        session: &str,
        _channel: u64,
        _name: &str,
        size: (u16, u16),
        _cell_size: (u16, u16),
        control: crate::companion::core::Control,
    ) -> crate::companion::core::Result<()> {
        self.resize_gate.enter();
        let kind = match control {
            crate::companion::core::Control::Take => "take",
            crate::companion::core::Control::IfFree => "iffree",
            crate::companion::core::Control::Observe => "observe",
            crate::companion::core::Control::Viewport => "viewport",
        };
        self.calls
            .lock()
            .unwrap()
            .push(format!("resize:{session}:{kind}:{}x{}", size.0, size.1));
        Ok(())
    }
    fn input(
        &self,
        session: &str,
        _channel: u64,
        bytes: &[u8],
    ) -> crate::companion::core::Result<()> {
        self.input_gate.enter();
        self.calls.lock().unwrap().push(format!(
            "input:{session}:{}",
            String::from_utf8_lossy(bytes)
        ));
        Ok(())
    }
    fn answer(&self, request: companion::AnswerRequest) -> crate::companion::core::Result<()> {
        self.post_gate.enter();
        self.calls
            .lock()
            .unwrap()
            .push(format!("answer:{}", request.id));
        Ok(())
    }
    fn post(
        &self,
        _channel: u64,
        request: companion::PostRequest,
    ) -> crate::companion::core::Result<()> {
        self.post_gate.enter();
        self.calls
            .lock()
            .unwrap()
            .push(format!("post:{}", request.id));
        Ok(())
    }
    fn detach(&self, session: &str, _subscriber: u64, _channel: u64, _release: bool) {
        self.detach_gate.enter();
        self.calls.lock().unwrap().push(format!("detach:{session}"));
        self.detached_count.fetch_add(1, Ordering::AcqRel);
    }
    fn closed_reason(&self, _session: &str) -> companion::ClosedReason {
        companion::ClosedReason::Exited
    }
    fn release_channel(&self, channel: u64) {
        self.release_gate.enter();
        self.released_channels.lock().unwrap().push(channel);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stalled_initialize_hits_deadline_and_closes_channel_cleanly_1377() {
    let core = Arc::new(GatedCore::default());
    struct Guard(Arc<GatedCore>);
    impl Drop for Guard {
        fn drop(&mut self) {
            self.0.release_all();
        }
    }
    let _guard = Guard(core.clone());
    core.statuses_gate.hold();

    let mut relay = Relay::with_core(core.clone());
    relay
        .routes
        .as_mut()
        .unwrap()
        .set_initialize_timeout(Duration::from_millis(40));

    let mut entered = std::pin::pin!(core.statuses_gate.entered.notified());
    let mut saw_entered = false;
    let (mut ch1, host_public) = relay.pair_finish(1, "012345").await;
    let hello =
        serde_json::json!({"type":"hello","versions":[1],"client":"desktop","build":"test"});
    ch1.queue(serde_json::to_vec(&hello).unwrap()).unwrap();
    relay.flush(1, &mut ch1);

    let closed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            tokio::select! {
                _ = &mut entered, if !saw_entered => {
                    saw_entered = true;
                }
                out = relay.output() => {
                    if let Message::Text(text) = out {
                        return serde_json::from_str::<Value>(&text).unwrap();
                    }
                }
            }
        }
    })
    .await
    .expect("stalled initialize closes channel at deadline");
    assert!(saw_entered, "Adapter::initialize entered core.statuses");
    assert_eq!(
        closed,
        serde_json::json!({"type": "closeChannel", "channel": 1})
    );
    assert!(!relay.routes.as_ref().unwrap().entries.contains_key(&1));
    assert!(!relay.machine.trust.devices[0].connected);

    core.statuses_gate.release();
    relay
        .routes
        .as_mut()
        .unwrap()
        .set_initialize_timeout(Duration::from_secs(5));
    relay.reconnect_as(2, &host_public, "desktop").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn blocked_terminal_and_mission_requests_keep_ping_pong_live_and_preserve_session_order_1377()
{
    let core = Arc::new(GatedCore::default());
    struct Guard(Arc<GatedCore>);
    impl Drop for Guard {
        fn drop(&mut self) {
            self.0.release_all();
        }
    }
    let _guard = Guard(core.clone());

    let mut relay = Relay::with_core(core.clone());
    let (mut browser, _) = relay.pair_finish(1, "012345").await;
    assert_eq!(relay.hello(1, &mut browser).await["type"], "welcome");

    async fn send_msg(relay: &mut Relay, browser: &mut Records, msg: Value) {
        while browser.send_credit() == 0 {
            let frame = relay.frame(1).await;
            assert!(browser.receive(&frame).unwrap().is_none());
        }
        browser.queue(serde_json::to_vec(&msg).unwrap()).unwrap();
        relay.flush(1, browser);
    }

    // 1. Block Attach("s1") and pipeline Input + Viewport + TakeControl + Ping behind it.
    let mut attach_entered = std::pin::pin!(core.attach_gate.entered.notified());
    core.attach_gate.hold();
    for msg in [
        serde_json::json!({"type":"attach","id":1,"session":"s1","cols":80,"rows":24,"control":"take","history":2}),
        serde_json::json!({"type":"input","id":2,"session":"s1","data":"YQ=="}),
        serde_json::json!({"type":"viewport","id":3,"session":"s1","cols":100,"rows":30}),
        serde_json::json!({"type":"takeControl","id":4,"session":"s1","cols":110,"rows":35}),
        serde_json::json!({"type":"ping","id":90}),
    ] {
        send_msg(&mut relay, &mut browser, msg).await;
    }

    let mut saw_attach = false;
    let pong = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            tokio::select! {
                _ = &mut attach_entered, if !saw_attach => { saw_attach = true; }
                msg = relay.message(1, &mut browser) => {
                    relay.flush(1, &mut browser);
                    if msg["type"] == "pong" && msg["id"] == 90 {
                        return msg;
                    }
                }
            }
        }
    })
    .await
    .expect("Ping answers Pong while Attach is blocked");
    if !saw_attach {
        tokio::time::timeout(Duration::from_secs(5), attach_entered)
            .await
            .expect("Attach enters background worker");
    }
    assert_eq!(pong["id"], 90);

    core.attach_gate.release();
    let mut result_ids = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), async {
        while result_ids.len() < 4 {
            let msg = relay.message(1, &mut browser).await;
            relay.flush(1, &mut browser);
            if msg["type"] == "result" {
                result_ids.push(msg["id"].as_u64().unwrap());
            }
        }
    })
    .await
    .expect("pipelined Attach, Input, Viewport, and TakeControl finish");
    assert_eq!(result_ids, vec![1, 2, 3, 4]);
    assert_eq!(
        *core.calls.lock().unwrap(),
        vec![
            "resize:s1:take:80x24",
            "attach:s1:1",
            "input:s1:a",
            "resize:s1:viewport:100x30",
            "resize:s1:take:110x35",
        ]
    );

    // 2. Block Input("s1") and verify Ping -> Pong, plus bounded terminal request queue.
    let input_entered = core.input_gate.entered.notified();
    core.input_gate.hold();
    send_msg(
        &mut relay,
        &mut browser,
        serde_json::json!({"type":"input","id":100,"session":"s1","data":"Yg=="}),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(5), input_entered)
        .await
        .expect("Input enters background worker");

    let mut pending_msgs = VecDeque::new();
    for id in 101..=228u64 {
        while browser.send_credit() == 0 {
            let frame = relay.frame(1).await;
            if let Some(bytes) = browser.receive(&frame).unwrap() {
                browser.handled();
                relay.flush(1, &mut browser);
                pending_msgs.push_back(serde_json::from_slice::<Value>(&bytes).unwrap());
            }
        }
        browser
            .queue(
                serde_json::to_vec(
                    &serde_json::json!({"type":"input","id":id,"session":"s1","data":"Yw=="}),
                )
                .unwrap(),
            )
            .unwrap();
        relay.flush(1, &mut browser);
    }
    send_msg(
        &mut relay,
        &mut browser,
        serde_json::json!({"type":"ping","id":91}),
    )
    .await;

    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut got_pong, mut got_overflow) = (false, false);
        while !got_pong || !got_overflow {
            let msg = if let Some(msg) = pending_msgs.pop_front() {
                msg
            } else {
                let msg = relay.message(1, &mut browser).await;
                relay.flush(1, &mut browser);
                msg
            };
            if msg["type"] == "pong" && msg["id"] == 91 {
                got_pong = true;
            }
            if msg["type"] == "error" && msg["id"] == 228 {
                assert!(msg["message"]
                    .as_str()
                    .unwrap()
                    .contains("Too many terminal requests"));
                got_overflow = true;
            }
        }
    })
    .await
    .expect("Pong and queue-bound error arrive while Input is blocked");

    core.input_gate.release();
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut seen = 0usize;
        while seen < 128 {
            let msg = if let Some(msg) = pending_msgs.pop_front() {
                msg
            } else {
                let msg = relay.message(1, &mut browser).await;
                relay.flush(1, &mut browser);
                msg
            };
            if msg["type"] == "result" && (100..=227).contains(&msg["id"].as_u64().unwrap()) {
                seen += 1;
            }
        }
    })
    .await
    .expect("all admitted Input requests drain in order");

    // 3. Block Viewport and Post, verifying Ping -> Pong during each.
    let resize_entered = core.resize_gate.entered.notified();
    core.resize_gate.hold();
    send_msg(
        &mut relay,
        &mut browser,
        serde_json::json!({"type":"viewport","id":300,"session":"s1","cols":90,"rows":25}),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(5), resize_entered)
        .await
        .expect("Viewport enters background worker");
    send_msg(
        &mut relay,
        &mut browser,
        serde_json::json!({"type":"ping","id":92}),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let msg = relay.message(1, &mut browser).await;
            relay.flush(1, &mut browser);
            if msg["type"] == "pong" && msg["id"] == 92 {
                return;
            }
        }
    })
    .await
    .expect("Pong arrives while Viewport is blocked");
    core.resize_gate.release();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let msg = relay.message(1, &mut browser).await;
            relay.flush(1, &mut browser);
            if msg["type"] == "result" && msg["id"] == 300 {
                return;
            }
        }
    })
    .await
    .unwrap();

    let post_entered = core.post_gate.entered.notified();
    core.post_gate.hold();
    send_msg(
        &mut relay,
        &mut browser,
        serde_json::json!({"type":"post","id":301,"mission":"m1","to":[],"text":"hi"}),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(5), post_entered)
        .await
        .expect("Post enters background worker");
    send_msg(
        &mut relay,
        &mut browser,
        serde_json::json!({"type":"answer","id":302,"mission":"m1","question":"a1","text":"yes"}),
    )
    .await;
    send_msg(
        &mut relay,
        &mut browser,
        serde_json::json!({"type":"ping","id":93}),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let msg = relay.message(1, &mut browser).await;
            relay.flush(1, &mut browser);
            if msg["type"] == "pong" && msg["id"] == 93 {
                return;
            }
        }
    })
    .await
    .expect("Pong arrives while Post is blocked");
    core.post_gate.release();
    let mut mission_ids = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), async {
        while mission_ids.len() < 2 {
            let msg = relay.message(1, &mut browser).await;
            relay.flush(1, &mut browser);
            if msg["type"] == "result" {
                mission_ids.push(msg["id"].as_u64().unwrap());
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(mission_ids, vec![301, 302]);
}

#[test]
fn dropping_stream_and_lease_on_single_tokio_worker_does_not_block_worker_1377() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let core = Arc::new(GatedCore::default());
    struct Guard(Arc<GatedCore>);
    impl Drop for Guard {
        fn drop(&mut self) {
            self.0.release_all();
        }
    }
    let _guard = Guard(core.clone());

    rt.block_on(async {
        let mut relay = Relay::with_core(core.clone());
        let (mut browser, _) = relay.pair_finish(1, "012345").await;
        assert_eq!(relay.hello(1, &mut browser).await["type"], "welcome");
        browser
            .queue(
                serde_json::to_vec(&serde_json::json!({
                    "type":"attach","id":1,"session":"s1","cols":80,"rows":24,"control":"take","history":2
                }))
                .unwrap(),
            )
            .unwrap();
        relay.flush(1, &mut browser);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let msg = relay.message(1, &mut browser).await;
                relay.flush(1, &mut browser);
                if msg["type"] == "resized" {
                    return;
                }
            }
        })
        .await
        .unwrap();

        let detach_entered = core.detach_gate.entered.notified();
        let release_entered = core.release_gate.entered.notified();
        core.detach_gate.hold();
        core.release_gate.hold();

        // Aborting channel 1 parks the resumable stream in LingerStore and drops Lease immediately
        // on the lone Tokio worker, releasing channel control without blocking the worker.
        relay.routes.as_mut().unwrap().closed(1);
        tokio::time::timeout(Duration::from_secs(5), release_entered)
            .await
            .expect("Lease::drop offloads release_channel onto blocking pool at once");

        // The single Tokio worker must still schedule async tasks while release blocks.
        let heartbeat = tokio::time::timeout(
            Duration::from_secs(5),
            tokio::spawn(async { 42u32 }),
        )
        .await
        .expect("single Tokio worker stays responsive while Lease cleanup blocks")
        .unwrap();
        assert_eq!(heartbeat, 42);

        core.release_gate.release();
        tokio::time::timeout(Duration::from_secs(5), async {
            while core.released_channels.lock().unwrap().as_slice() != [1] {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();

        // Dropping lingering streams offloads Stream::drop detach onto the blocking pool too.
        relay.linger.drop_all();
        tokio::time::timeout(Duration::from_secs(5), detach_entered)
            .await
            .expect("Stream::drop offloads detach onto blocking pool");
        let heartbeat = tokio::time::timeout(
            Duration::from_secs(5),
            tokio::spawn(async { 43u32 }),
        )
        .await
        .expect("single Tokio worker stays responsive while Stream cleanup blocks")
        .unwrap();
        assert_eq!(heartbeat, 43);
        core.detach_gate.release();
    });
}

async fn connect_channel(relay: &mut Relay, id: u32, key: &[u8; 32], host: &[u8]) -> Records {
    let (connecting, connect) = BrowserConnect::start(
        NoiseKeys {
            private: key,
            fixed_ephemeral: None,
        },
        host,
    )
    .unwrap();
    relay.open(id);
    relay.feed(id, &connect);
    let accept = relay.frame(id).await;
    let mut browser = Records::new(connecting.accept(&accept).unwrap());
    let welcome = relay.hello(id, &mut browser).await;
    assert_eq!(welcome["type"], "welcome");
    assert!(welcome["features"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f == companion::TERMINAL_RESUME_FEATURE));
    browser
}

async fn attach_and_wait_resized(
    relay: &mut Relay,
    id: u32,
    browser: &mut Records,
    req_id: u64,
    session: &str,
) -> u64 {
    let attach = serde_json::json!({
        "type": "attach",
        "id": req_id,
        "session": session,
        "cols": 80,
        "rows": 24,
        "control": "take",
        "history": 2
    });
    browser.queue(serde_json::to_vec(&attach).unwrap()).unwrap();
    relay.flush(id, browser);
    loop {
        let msg = relay.message(id, browser).await;
        relay.flush(id, browser);
        if msg["type"] == "resized" {
            return msg["seq"].as_u64().unwrap();
        }
    }
}

#[tokio::test(start_paused = true)]
async fn revoke_reset_identity_and_remote_access_off_drop_lingering_streams_at_once() {
    // 1. Revoke clears every parked lingering stream across devices while leaving unrelated live
    //    channels usable and blocking late parking by the revoked device.
    let mut relay = Relay::new();
    let (mut dev_a, host) = relay.pair_finish(1, "012345").await;
    assert_eq!(relay.hello(1, &mut dev_a).await["type"], "welcome");
    let seq_a = attach_and_wait_resized(&mut relay, 1, &mut dev_a, 10, "s1").await;

    let (mut dev_b, _) = relay.pair_finish(2, "012345").await;
    assert_eq!(relay.hello(2, &mut dev_b).await["type"], "welcome");
    let seq_b = attach_and_wait_resized(&mut relay, 2, &mut dev_b, 11, "s1").await;

    let (mut dev_c, _) = relay.pair_finish(3, "012345").await;
    assert_eq!(relay.hello(3, &mut dev_c).await["type"], "welcome");
    let seq_c = attach_and_wait_resized(&mut relay, 3, &mut dev_c, 12, "s1").await;

    let fp_a = relay.machine.trust.devices[0].fingerprint.clone();
    let fp_b = relay.machine.trust.devices[1].fingerprint.clone();
    let fp_c = relay.machine.trust.devices[2].fingerprint.clone();

    relay.routes.as_mut().unwrap().closed(1);
    relay.routes.as_mut().unwrap().closed(2);
    while relay.linger.len() < 2 {
        tokio::task::yield_now().await;
    }
    assert!(relay.linger.contains(&fp_a, "s1"));
    assert!(relay.linger.contains(&fp_b, "s1"));

    // Revoking Device A drops EVERY parked lingering stream (both A and B) immediately.
    relay.command(Command::RevokeDevice(fp_a.clone()));
    assert_eq!(relay.linger.len(), 0);
    assert!(!relay.linger.contains(&fp_a, "s1"));
    assert!(!relay.linger.contains(&fp_b, "s1"));

    // Unrelated live Device C remains connected and usable.
    dev_c
        .queue(serde_json::to_vec(&serde_json::json!({"type":"ping","id":99})).unwrap())
        .unwrap();
    relay.flush(3, &mut dev_c);
    assert_eq!(
        relay.message(3, &mut dev_c).await,
        serde_json::json!({"type":"pong","id":99})
    );

    // Device B falls back to a snapshot since its parked stream was cleared by Revoke.
    let mut dev_b_again = connect_channel(&mut relay, 4, &[2; 32], &host).await;
    dev_b_again
        .queue(
            serde_json::to_vec(&serde_json::json!({
                "type": "attach", "id": 13, "session": "s1", "cols": 80, "rows": 24,
                "control": "ifFree", "history": null, "resume": seq_b
            }))
            .unwrap(),
        )
        .unwrap();
    relay.flush(4, &mut dev_b_again);
    assert_eq!(
        relay.message(4, &mut dev_b_again).await,
        serde_json::json!({"type":"result","id":13,"result":null})
    );
    assert_eq!(relay.message(4, &mut dev_b_again).await["type"], "snapshot");
    assert_eq!(relay.message(4, &mut dev_b_again).await["type"], "resized");

    // Re-pairing the exact revoked static key &[1; 32] must be rejected; a fresh key &[5; 32]
    // pairs cleanly and has no pre-revoke lingering stream.
    let re_pair_secret = relay.open_window();
    relay.open(5);
    let (revoked_pair, revoked_msg) = BrowserPair::start_link(
        NoiseKeys {
            private: &[1; 32],
            fixed_ephemeral: None,
        },
        &re_pair_secret,
        [5; 16],
        [9; 32],
    )
    .unwrap();
    relay.feed(5, &revoked_msg);
    let revoked_reply = relay.frame(5).await;
    let (_, revoked_finish, _) = revoked_pair.finish(&revoked_reply, "test browser").unwrap();
    relay.feed(5, &revoked_finish);
    assert_eq!(relay.frame(5).await, Reject::BadHandshake.frame());
    let _ = relay.output().await; // CloseChannel for rejected channel 5

    let fresh_secret = relay.open_window();
    relay.open(7);
    let (browser_pair, pair_msg) = BrowserPair::start_link(
        NoiseKeys {
            private: &[5; 32],
            fixed_ephemeral: None,
        },
        &fresh_secret,
        [7; 16],
        [9; 32],
    )
    .unwrap();
    relay.feed(7, &pair_msg);
    let pair_reply = relay.frame(7).await;
    let (transport, finish, _) = browser_pair.finish(&pair_reply, "test browser").unwrap();
    relay.feed(7, &finish);
    let mut dev_a_again = Records::new(transport);
    assert_eq!(relay.hello(7, &mut dev_a_again).await["type"], "welcome");
    let fp_a_new = relay
        .routes
        .as_ref()
        .unwrap()
        .entries
        .get(&7)
        .and_then(|e| e.fingerprint.clone())
        .unwrap();
    assert_ne!(fp_a_new, fp_a);
    let resume_req = serde_json::json!({
        "type": "attach", "id": 14, "session": "s1", "cols": 80, "rows": 24,
        "control": "ifFree", "history": null, "resume": seq_a
    });
    dev_a_again
        .queue(serde_json::to_vec(&resume_req).unwrap())
        .unwrap();
    relay.flush(7, &mut dev_a_again);
    assert_eq!(
        relay.message(7, &mut dev_a_again).await,
        serde_json::json!({"type":"result","id":14,"result":null})
    );
    assert_eq!(relay.message(7, &mut dev_a_again).await["type"], "snapshot");
    assert_eq!(relay.message(7, &mut dev_a_again).await["type"], "resized");

    // 2. Revoking an OPEN channel must not let its unwinding Adapter::drop park into LingerStore,
    //    while unrelated live Device C still stays usable and resumable on a later drop.
    relay.command(Command::RevokeDevice(fp_a_new.clone()));
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert_eq!(relay.linger.len(), 0);
    assert!(!relay.linger.contains(&fp_a_new, "s1"));

    relay.routes.as_mut().unwrap().closed(3);
    while !relay.linger.contains(&fp_c, "s1") {
        tokio::task::yield_now().await;
    }
    let mut dev_c_again = connect_channel(&mut relay, 6, &[3; 32], &host).await;
    dev_c_again
        .queue(
            serde_json::to_vec(&serde_json::json!({
                "type": "attach", "id": 15, "session": "s1", "cols": 80, "rows": 24,
                "control": "ifFree", "history": null, "resume": seq_c
            }))
            .unwrap(),
        )
        .unwrap();
    relay.flush(6, &mut dev_c_again);
    assert_eq!(
        relay.message(6, &mut dev_c_again).await,
        serde_json::json!({"type":"result","id":15,"result":{"resumed":true}})
    );

    // 3. Turning remote access off (Pause(true)) drops all lingering streams immediately.
    relay.routes.as_mut().unwrap().closed(6);
    while !relay.linger.contains(&fp_c, "s1") {
        tokio::task::yield_now().await;
    }
    relay.command(Command::Pause(true));
    assert_eq!(relay.linger.len(), 0);

    // 4. Logout drops all lingering streams immediately.
    let mut relay = Relay::new();
    let (mut dev, _) = relay.pair_finish(1, "012345").await;
    assert_eq!(relay.hello(1, &mut dev).await["type"], "welcome");
    attach_and_wait_resized(&mut relay, 1, &mut dev, 1, "s1").await;
    relay.routes.as_mut().unwrap().closed(1);
    while relay.linger.len() == 0 {
        tokio::task::yield_now().await;
    }
    relay.command(Command::Logout);
    assert_eq!(relay.linger.len(), 0);

    // 5. Reset identity drops all lingering streams immediately.
    let mut relay = Relay::new();
    let (mut dev, _) = relay.pair_finish(1, "012345").await;
    assert_eq!(relay.hello(1, &mut dev).await["type"], "welcome");
    attach_and_wait_resized(&mut relay, 1, &mut dev, 1, "s1").await;
    relay.routes.as_mut().unwrap().closed(1);
    while relay.linger.len() == 0 {
        tokio::task::yield_now().await;
    }
    relay.command(Command::ResetIdentity(Identity::generate().unwrap()));
    assert_eq!(relay.linger.len(), 0);

    // 6. Relay restart (Effect::Close while Reconnecting) preserves lingering streams across Channels rebuild.
    let mut relay = Relay::new();
    let (mut dev, host) = relay.pair_finish(1, "012345").await;
    assert_eq!(relay.hello(1, &mut dev).await["type"], "welcome");
    let seq = attach_and_wait_resized(&mut relay, 1, &mut dev, 1, "s1").await;
    let fp = relay.machine.trust.devices[0].fingerprint.clone();
    relay.machine.status.state = remote::RemoteState::Reconnecting {
        attempt: 1,
        next_retry_at: chrono::Utc::now(),
    };
    transition(
        &mut relay.routes,
        &relay.linger,
        &mut relay.machine,
        &[Effect::Close],
        None,
    );
    assert!(relay.routes.is_none());
    while !relay.linger.contains(&fp, "s1") {
        tokio::task::yield_now().await;
    }
    relay.machine.status.state = remote::RemoteState::Connected {
        since: chrono::Utc::now(),
    };
    relay.routes = Some(Channels::new(
        relay.writes.clone(),
        relay.companion.clone(),
        relay.linger.clone(),
    ));
    let mut dev2 = connect_channel(&mut relay, 2, &[1; 32], &host).await;
    let resume_req = serde_json::json!({
        "type": "attach", "id": 2, "session": "s1", "cols": 80, "rows": 24,
        "control": "ifFree", "history": null, "resume": seq
    });
    dev2.queue(serde_json::to_vec(&resume_req).unwrap())
        .unwrap();
    relay.flush(2, &mut dev2);
    assert_eq!(
        relay.message(2, &mut dev2).await,
        serde_json::json!({"type":"result","id":2,"result":{"resumed":true}})
    );
}

#[tokio::test(start_paused = true)]
async fn older_client_without_resume_gets_snapshot_and_clears_lingering_stream() {
    let mut relay = Relay::new();
    let (mut dev1, host) = relay.pair_finish(1, "012345").await;
    assert_eq!(relay.hello(1, &mut dev1).await["type"], "welcome");
    attach_and_wait_resized(&mut relay, 1, &mut dev1, 1, "s1").await;
    relay.routes.as_mut().unwrap().closed(1);
    while relay.linger.len() == 0 {
        tokio::task::yield_now().await;
    }

    let mut dev2 = connect_channel(&mut relay, 2, &[1; 32], &host).await;
    let attach = serde_json::json!({
        "type": "attach", "id": 2, "session": "s1", "cols": 80, "rows": 24,
        "control": "ifFree", "history": null
    });
    dev2.queue(serde_json::to_vec(&attach).unwrap()).unwrap();
    relay.flush(2, &mut dev2);
    assert_eq!(
        relay.message(2, &mut dev2).await,
        serde_json::json!({"type":"result","id":2,"result":null})
    );
    assert_eq!(relay.message(2, &mut dev2).await["type"], "snapshot");
    assert_eq!(relay.message(2, &mut dev2).await["type"], "resized");
    assert_eq!(relay.linger.len(), 0);
}

#[test]
fn channel_sink_relay_framing_matches_channel_wrap_and_direct_is_raw_binary() {
    for channel_id in [0u32, 1, 7, 42, u32::MAX] {
        for payload in [b"".as_slice(), b"\x01", b"hello-encrypted-frame"] {
            assert_eq!(
                ChannelSink::encode_relay(channel_id, payload),
                tokio_tungstenite::tungstenite::Message::Binary(
                    channel::wrap(channel_id, payload).into()
                ),
                "relay framing mismatch for channel={channel_id}"
            );
            assert_eq!(
                ChannelSink::encode_direct(payload.to_vec()),
                tokio_tungstenite::tungstenite::Message::Binary(payload.to_vec().into()),
                "direct framing must send raw binary bytes without 4-byte prefix"
            );
        }
    }
}

#[tokio::test]
async fn direct_channel_rejects_closed_window_before_cpace_pairs_and_sends_welcome_lan_and_route_disabled(
) {
    use futures_util::{SinkExt, StreamExt};
    use runner_core::remote::{DirectEndpoint, RouteKind};
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::Message;

    let dir = tempfile::tempdir().unwrap();
    let mut machine = Machine::default();
    let identity = Identity::generate().unwrap();
    let host_key = identity.host_key().unwrap();
    let host_public = host_key.public.clone();
    machine.set_identity(Some(identity));
    machine.status.state = remote::RemoteState::Off;
    let pairing_window = PairingWindow::new();
    let events = crate::events::EventChannel::new();
    let writes = Arc::new(TrustWrites::default());
    let linger = crate::companion::LingerStore::new();
    let companion: Arc<std::sync::OnceLock<Arc<dyn crate::companion::core::Core>>> =
        Arc::new(std::sync::OnceLock::new());
    let fake_core = Arc::new(crate::companion::tests::Fake::default());
    assert!(companion
        .set(fake_core as Arc<dyn crate::companion::core::Core>)
        .is_ok());

    let mut direct_channels = Channels::new(writes.clone(), companion, linger.clone());
    direct_channels.set_endpoint_provider(Arc::new(|| {
        (
            Some(DirectEndpoint {
                address: "192.168.1.42".into(),
                port: 41920,
            }),
            None,
        )
    }));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let limiter = Arc::new(super::super::direct_listener::IpLimiter::default());
    let peer_ip: std::net::IpAddr = "127.0.0.1".parse().unwrap();

    // Helper to pump direct_channels + TrustWrites while awaiting a client-side future.
    let open_ws = || async {
        let (server_res, client_res) = tokio::join!(
            async {
                let (tcp, _) = listener.accept().await.unwrap();
                super::super::direct_listener::accept_direct_websocket(
                    tcp,
                    tokio::time::Instant::now() + Duration::from_secs(5),
                )
                .await
                .expect("direct websocket accept")
            },
            super::super::transport::connect_direct(
                "127.0.0.1",
                addr.port(),
                Duration::from_secs(5)
            ),
        );
        (server_res, client_res.expect("client direct connect"))
    };

    // 1. Closed pairing window rejects `pairLink` (0x08) with `noPin` BEFORE CPace runs (even on truncated payload).
    let (server_ws, mut client_ws) = open_ws().await;
    let (open_guard, handshake_guard) = limiter.try_acquire(peer_ip).unwrap();
    direct_channels.open_direct(
        super::super::direct_listener::AcceptedDirect {
            stream: server_ws,
            route: RouteKind::Lan,
            socket_meta: super::super::direct_listener::DirectSocketMeta::unverified_for_test(
                "127.0.0.1:41920".parse().unwrap(),
                "127.0.0.1:50000".parse().unwrap(),
            ),
            deadline: tokio::time::Instant::now() + Duration::from_secs(5),
            binding_cancel: tokio_util::sync::CancellationToken::new(),
            open_guard,
            handshake_guard,
        },
        &machine,
    );
    client_ws
        .send(Message::Binary(vec![8u8, 0, 0].into()))
        .await
        .unwrap();
    let reply = loop {
        tokio::select! {
            ev = direct_channels.next() => {
                let _ = direct_channels.handle(ev, &mut machine, &pairing_window, dir.path(), &Clock::default(), &events);
            }
            msg = client_ws.next() => {
                if let Some(Ok(Message::Binary(bytes))) = msg {
                    break bytes;
                }
            }
        }
    };
    assert_eq!(reply.as_ref(), Reject::NoPin.frame().as_slice());

    // 2. Open pairing window: pair succeeds, Welcome advertises `lan`, PairedDevice records `connected_route = Lan`.
    let opened = pairing_window.open(chrono::Utc::now(), vec![RouteKind::Lan]);
    let (server_ws, mut client_ws) = open_ws().await;
    let (open_guard, handshake_guard) = limiter.try_acquire(peer_ip).unwrap();
    direct_channels.open_direct(
        super::super::direct_listener::AcceptedDirect {
            stream: server_ws,
            route: RouteKind::Lan,
            socket_meta: super::super::direct_listener::DirectSocketMeta::unverified_for_test(
                "127.0.0.1:41920".parse().unwrap(),
                "127.0.0.1:50000".parse().unwrap(),
            ),
            deadline: tokio::time::Instant::now() + Duration::from_secs(5),
            binding_cancel: tokio_util::sync::CancellationToken::new(),
            open_guard,
            handshake_guard,
        },
        &machine,
    );

    let (browser, cpace_req) = BrowserPair::start_link(
        NoiseKeys {
            private: &[21u8; 32],
            fixed_ephemeral: None,
        },
        &opened.secret.0,
        [21u8; 16],
        [9u8; 32],
    )
    .unwrap();
    client_ws
        .send(Message::Binary(cpace_req.into()))
        .await
        .unwrap();

    let server_msg1 = loop {
        tokio::select! {
            ev = direct_channels.next() => {
                let _ = direct_channels.handle(ev, &mut machine, &pairing_window, dir.path(), &Clock::default(), &events);
            }
            msg = client_ws.next() => {
                if let Some(Ok(Message::Binary(bytes))) = msg {
                    break bytes;
                }
            }
        }
    };
    let (transport, finish, seen_host) = browser.finish(&server_msg1, "Direct Laptop").unwrap();
    assert_eq!(seen_host, host_public);
    client_ws
        .send(Message::Binary(finish.into()))
        .await
        .unwrap();

    // Pump direct_channels + TrustWrites until device is persisted and accepted.
    let mut records = Records::new(transport);
    let hello = serde_json::json!({
        "type": "hello",
        "versions": [1],
        "client": "desktop",
        "build": "test"
    });
    records.queue(serde_json::to_vec(&hello).unwrap()).unwrap();
    while let Some(frame) = records.next_frame().unwrap() {
        client_ws.send(Message::Binary(frame.into())).await.unwrap();
    }

    let welcome: Value = loop {
        tokio::select! {
            ev = direct_channels.next() => {
                let _ = direct_channels.handle(ev, &mut machine, &pairing_window, dir.path(), &Clock::default(), &events);
                sync_devices(&mut machine, None, Some(&direct_channels));
            }
            c = writes.next() => {
                writes.complete_in_pools(c, None, Some(&mut direct_channels), &mut machine, &pairing_window, dir.path(), &events);
                sync_devices(&mut machine, None, Some(&direct_channels));
            }
            msg = client_ws.next() => {
                if let Some(Ok(Message::Binary(bytes))) = msg {
                    if let Some(plain) = records.receive(&bytes).unwrap() {
                        records.handled();
                        break serde_json::from_slice(&plain).unwrap();
                    }
                }
            }
        }
    };
    assert_eq!(welcome["type"], "welcome");
    assert_eq!(welcome["version"], 1);
    assert_eq!(welcome["lan"]["address"], "192.168.1.42");
    assert_eq!(welcome["lan"]["port"], 41920);
    // Drain Authenticated event so sync_devices updates connected_route.
    let _ = tokio::time::timeout(Duration::from_millis(200), async {
        while machine
            .trust
            .devices
            .first()
            .and_then(|d| d.connected_route)
            != Some(RouteKind::Lan)
        {
            let ev = direct_channels.next().await;
            let _ = direct_channels.handle(
                ev,
                &mut machine,
                &pairing_window,
                dir.path(),
                &Clock::default(),
                &events,
            );
            sync_devices(&mut machine, None, Some(&direct_channels));
        }
    })
    .await;
    assert_eq!(machine.trust.devices.len(), 1);
    assert!(machine.trust.devices[0].connected);
    assert_eq!(
        machine.trust.devices[0].connected_route,
        Some(RouteKind::Lan)
    );

    // 3. Closing with RouteDisabled delivers Closing { reason: "routeDisabled" }.
    let mut closing =
        direct_channels.begin_closing(runner_core::companion::ClosingReason::RouteDisabled);
    assert_eq!(closing.len(), 1);
    let closing_msg: Value = loop {
        tokio::select! {
            ev = direct_channels.next() => {
                if let Event::Finished { channel, .. } = &ev {
                    closing.remove(channel);
                }
                let _ = direct_channels.handle(ev, &mut machine, &pairing_window, dir.path(), &Clock::default(), &events);
            }
            msg = client_ws.next() => {
                if let Some(Ok(Message::Binary(bytes))) = msg {
                    if let Some(plain) = records.receive(&bytes).unwrap() {
                        records.handled();
                        break serde_json::from_slice(&plain).unwrap();
                    }
                }
            }
        }
    };
    assert_eq!(closing_msg["type"], "closing");
    assert_eq!(closing_msg["reason"], "routeDisabled");
}

#[tokio::test]
async fn direct_peer_close_ends_idle_serve_and_releases_open_permit() {
    use futures_util::{SinkExt, StreamExt};
    use std::net::{IpAddr, Ipv4Addr};
    use tokio_tungstenite::tungstenite::protocol::Role;

    let dir = tempfile::tempdir().unwrap();
    let events = crate::events::EventChannel::new();
    let pairing_window = PairingWindow::new();
    let mut machine = Machine::default();
    let identity = super::super::store::Identity::generate().unwrap();
    let host_public = identity.host_key().unwrap().public.clone();
    machine.set_identity(Some(identity));
    let opened = pairing_window.open(chrono::Utc::now(), vec![RouteKind::Lan]);

    let writes = Arc::new(TrustWrites::default());
    let companion = Arc::new(std::sync::OnceLock::new());
    let _ = companion
        .set(Arc::new(crate::companion::tests::Fake::default())
            as Arc<dyn crate::companion::core::Core>);
    let linger = crate::companion::LingerStore::new();
    let mut direct_channels = Channels::new(writes.clone(), companion, linger);

    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let mut client_ws =
        tokio_tungstenite::WebSocketStream::from_raw_socket(client_io, Role::Client, None).await;
    let server_ws = tokio_tungstenite::WebSocketStream::from_raw_socket(
        Box::new(server_io) as _,
        Role::Server,
        None,
    )
    .await;

    let limiter = Arc::new(super::super::direct_listener::IpLimiter::default());
    let peer_ip = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 88));
    // Fill 7 of 8 open permits so the direct connection takes the 8th and last slot.
    let mut held_open = Vec::new();
    for _ in 0..7 {
        let (open_g, handshake_g) = limiter.try_acquire(peer_ip).unwrap();
        drop(handshake_g);
        held_open.push(open_g);
    }
    let (open_guard, handshake_guard) = limiter.try_acquire(peer_ip).unwrap();
    assert!(
        limiter.try_acquire(peer_ip).is_none(),
        "all 8 per-IP open permits must be occupied"
    );

    direct_channels.open_direct(
        super::super::direct_listener::AcceptedDirect {
            stream: server_ws,
            route: RouteKind::Lan,
            socket_meta: super::super::direct_listener::DirectSocketMeta::unverified_for_test(
                "127.0.0.1:41920".parse().unwrap(),
                "127.0.0.1:50000".parse().unwrap(),
            ),
            deadline: tokio::time::Instant::now() + Duration::from_secs(5),
            binding_cancel: tokio_util::sync::CancellationToken::new(),
            open_guard,
            handshake_guard,
        },
        &machine,
    );

    let (browser, cpace_req) = BrowserPair::start_link(
        NoiseKeys {
            private: &[23u8; 32],
            fixed_ephemeral: None,
        },
        &opened.secret.0,
        [23u8; 16],
        [7u8; 32],
    )
    .unwrap();
    client_ws
        .send(Message::Binary(cpace_req.into()))
        .await
        .unwrap();
    let server_msg1 = loop {
        tokio::select! {
            ev = direct_channels.next() => {
                let _ = direct_channels.handle(ev, &mut machine, &pairing_window, dir.path(), &Clock::default(), &events);
            }
            msg = client_ws.next() => {
                if let Some(Ok(Message::Binary(bytes))) = msg {
                    break bytes;
                }
            }
        }
    };
    let (transport, finish, seen_host) = browser.finish(&server_msg1, "Idle Peer").unwrap();
    assert_eq!(seen_host, host_public);
    client_ws
        .send(Message::Binary(finish.into()))
        .await
        .unwrap();

    let mut records = Records::new(transport);
    records
        .queue(
            serde_json::to_vec(&serde_json::json!({
                "type": "hello",
                "versions": [1],
                "client": "desktop",
                "build": "test"
            }))
            .unwrap(),
        )
        .unwrap();
    while let Some(frame) = records.next_frame().unwrap() {
        client_ws.send(Message::Binary(frame.into())).await.unwrap();
    }

    // Complete Hello/Welcome so serve is now idle.
    let mut got_welcome = false;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !got_welcome
            || machine
                .trust
                .devices
                .first()
                .and_then(|d| d.connected_route)
                != Some(RouteKind::Lan)
        {
            tokio::select! {
                ev = direct_channels.next() => {
                    let _ = direct_channels.handle(ev, &mut machine, &pairing_window, dir.path(), &Clock::default(), &events);
                    sync_devices(&mut machine, None, Some(&direct_channels));
                }
                c = writes.next() => {
                    writes.complete_in_pools(c, None, Some(&mut direct_channels), &mut machine, &pairing_window, dir.path(), &events);
                    sync_devices(&mut machine, None, Some(&direct_channels));
                }
                msg = client_ws.next(), if !got_welcome => {
                    if let Some(Ok(Message::Binary(bytes))) = msg {
                        if let Some(plain) = records.receive(&bytes).unwrap() {
                            records.handled();
                            let v: Value = serde_json::from_slice(&plain).unwrap();
                            assert_eq!(v["type"], "welcome");
                            got_welcome = true;
                        }
                    }
                }
            }
        }
    })
    .await
    .expect("idle peer must complete Hello/Welcome");
    assert!(machine.trust.devices[0].connected);

    // Peer closes cleanly while idle: serve must terminate, echo Close, disconnect device, and free permit.
    client_ws.send(Message::Close(None)).await.unwrap();
    let mut peer_saw_close = false;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !direct_channels.entries.is_empty() || !peer_saw_close {
            tokio::select! {
                ev = direct_channels.next(), if !direct_channels.entries.is_empty() => {
                    let _ = direct_channels.handle(ev, &mut machine, &pairing_window, dir.path(), &Clock::default(), &events);
                    sync_devices(&mut machine, None, Some(&direct_channels));
                }
                msg = client_ws.next(), if !peer_saw_close => {
                    if matches!(msg, Some(Ok(Message::Close(_))) | None) {
                        peer_saw_close = true;
                    }
                }
            }
        }
    })
    .await
    .expect("peer close on idle direct channel must finish serve promptly");

    assert!(!machine.trust.devices[0].connected);
    assert_eq!(machine.trust.devices[0].connected_route, None);
    // Open permit must be released once serve + task exit.
    let reacquired = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(guards) = limiter.try_acquire(peer_ip) {
                break guards;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("per-IP open permit must be released after direct peer close");
    drop(reacquired);
    drop(held_open);
}

#[tokio::test(start_paused = true)]
async fn direct_half_open_peer_expires_on_heartbeat_and_releases_permit_status_and_terminal() {
    use futures_util::{SinkExt, StreamExt};
    use std::net::{IpAddr, Ipv4Addr};
    use tokio_tungstenite::tungstenite::protocol::Role;

    let dir = tempfile::tempdir().unwrap();
    let events = crate::events::EventChannel::new();
    let pairing_window = PairingWindow::new();
    let mut machine = Machine::default();
    let identity = super::super::store::Identity::generate().unwrap();
    let host_public = identity.host_key().unwrap().public.clone();
    machine.set_identity(Some(identity));
    let opened = pairing_window.open(chrono::Utc::now(), vec![RouteKind::Lan]);

    let writes = Arc::new(TrustWrites::default());
    let fake = Arc::new(crate::companion::tests::Fake::default());
    let companion = Arc::new(std::sync::OnceLock::new());
    let _ = companion.set(fake.clone() as Arc<dyn crate::companion::core::Core>);
    let linger = crate::companion::LingerStore::new();
    let mut direct_channels = Channels::new(writes.clone(), companion.clone(), linger.clone());
    let mut relay_channels = Channels::new(writes.clone(), companion, linger);

    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let mut client_ws =
        tokio_tungstenite::WebSocketStream::from_raw_socket(client_io, Role::Client, None).await;
    let server_ws = tokio_tungstenite::WebSocketStream::from_raw_socket(
        Box::new(server_io) as _,
        Role::Server,
        None,
    )
    .await;

    let limiter = Arc::new(super::super::direct_listener::IpLimiter::default());
    let peer_ip = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 89));
    let mut held_open = Vec::new();
    for _ in 0..7 {
        let (open_g, handshake_g) = limiter.try_acquire(peer_ip).unwrap();
        drop(handshake_g);
        held_open.push(open_g);
    }
    let (open_guard, handshake_guard) = limiter.try_acquire(peer_ip).unwrap();
    assert!(limiter.try_acquire(peer_ip).is_none());

    direct_channels.open_direct(
        super::super::direct_listener::AcceptedDirect {
            stream: server_ws,
            route: RouteKind::Lan,
            socket_meta: super::super::direct_listener::DirectSocketMeta::unverified_for_test(
                "127.0.0.1:41920".parse().unwrap(),
                "127.0.0.1:50000".parse().unwrap(),
            ),
            deadline: tokio::time::Instant::now() + Duration::from_secs(5),
            binding_cancel: tokio_util::sync::CancellationToken::new(),
            open_guard,
            handshake_guard,
        },
        &machine,
    );
    let direct_instance = direct_channels.entries.values().next().unwrap().instance;

    let device_priv = [24u8; 32];
    let (browser, cpace_req) = BrowserPair::start_link(
        NoiseKeys {
            private: &device_priv,
            fixed_ephemeral: None,
        },
        &opened.secret.0,
        [24u8; 16],
        [7u8; 32],
    )
    .unwrap();
    client_ws
        .send(Message::Binary(cpace_req.into()))
        .await
        .unwrap();
    let server_msg1 = loop {
        tokio::select! {
            ev = direct_channels.next() => {
                let _ = direct_channels.handle(ev, &mut machine, &pairing_window, dir.path(), &Clock::default(), &events);
            }
            msg = client_ws.next() => {
                if let Some(Ok(Message::Binary(bytes))) = msg {
                    break bytes;
                }
            }
        }
    };
    let (transport, finish, seen_host) = browser.finish(&server_msg1, "Half-Open Peer").unwrap();
    assert_eq!(seen_host, host_public);
    client_ws
        .send(Message::Binary(finish.into()))
        .await
        .unwrap();

    let mut records = Records::new(transport);
    records
        .queue(
            serde_json::to_vec(&serde_json::json!({
                "type": "hello",
                "versions": [1],
                "client": "desktop",
                "build": "test"
            }))
            .unwrap(),
        )
        .unwrap();
    while let Some(frame) = records.next_frame().unwrap() {
        client_ws.send(Message::Binary(frame.into())).await.unwrap();
    }

    let mut got_welcome = false;
    while !got_welcome
        || machine
            .trust
            .devices
            .first()
            .and_then(|d| d.connected_route)
            != Some(RouteKind::Lan)
    {
        tokio::select! {
            ev = direct_channels.next() => {
                let _ = direct_channels.handle(ev, &mut machine, &pairing_window, dir.path(), &Clock::default(), &events);
                sync_devices(&mut machine, Some(&relay_channels), Some(&direct_channels));
            }
            c = writes.next() => {
                writes.complete_in_pools(c, Some(&mut relay_channels), Some(&mut direct_channels), &mut machine, &pairing_window, dir.path(), &events);
                sync_devices(&mut machine, Some(&relay_channels), Some(&direct_channels));
            }
            msg = client_ws.next(), if !got_welcome => {
                if let Some(Ok(Message::Binary(bytes))) = msg {
                    if let Some(plain) = records.receive(&bytes).unwrap() {
                        records.handled();
                        let v: Value = serde_json::from_slice(&plain).unwrap();
                        assert_eq!(v["type"], "welcome");
                        got_welcome = true;
                    }
                }
            }
        }
    }

    // Attach terminal "s" taking control over LAN and record last seq for later resume.
    records
        .queue(
            serde_json::to_vec(&serde_json::json!({
                "type": "attach",
                "id": 1,
                "session": "s",
                "cols": 80,
                "rows": 24,
                "control": "take"
            }))
            .unwrap(),
        )
        .unwrap();
    while let Some(frame) = records.next_frame().unwrap() {
        client_ws.send(Message::Binary(frame.into())).await.unwrap();
    }
    let last_seq = loop {
        tokio::select! {
            ev = direct_channels.next() => {
                let _ = direct_channels.handle(ev, &mut machine, &pairing_window, dir.path(), &Clock::default(), &events);
            }
            msg = client_ws.next() => {
                if let Some(Ok(Message::Binary(bytes))) = msg {
                    if let Some(plain) = records.receive(&bytes).unwrap() {
                        records.handled();
                        let v: Value = serde_json::from_slice(&plain).unwrap();
                        if v["type"] == "resized" {
                            break v["seq"].as_u64().unwrap();
                        }
                    }
                }
            }
        }
    };

    // 1. Healthy idle peer answering the 10s Ping with Pong stays connected past 15s.
    tokio::time::advance(super::super::direct_listener::DIRECT_IDLE_PING).await;
    let ping = tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            match client_ws.next().await {
                Some(Ok(Message::Ping(payload))) => break payload,
                Some(Ok(_)) => continue,
                other => panic!("expected Ping frame, got {other:?}"),
            }
        }
    })
    .await
    .expect("host must send Ping after idle interval");
    client_ws.send(Message::Pong(ping)).await.unwrap();
    tokio::task::yield_now().await;
    tokio::time::advance(
        super::super::direct_listener::DIRECT_PONG_TIMEOUT + Duration::from_secs(1),
    )
    .await;
    tokio::task::yield_now().await;
    assert!(
        direct_channels.rx.try_recv().is_err(),
        "peer that replies to heartbeat Ping must not emit channel finish"
    );
    assert!(
        machine.trust.devices[0].connected,
        "peer that replies to heartbeat Ping must stay connected"
    );

    // 2. Half-open peer: keep `client_ws` open (withholding EOF) and stop reading/replying.
    // Advance in two steps (with a yield in between) so the idle Ping fires first and arms
    // the Pong deadline, then the unanswered Pong deadline expires.
    tokio::time::advance(super::super::direct_listener::DIRECT_IDLE_PING).await;
    tokio::task::yield_now().await;
    tokio::time::advance(
        super::super::direct_listener::DIRECT_PONG_TIMEOUT + Duration::from_millis(50),
    )
    .await;
    while !direct_channels.entries.is_empty() {
        let ev = tokio::time::timeout(Duration::from_secs(1), direct_channels.next())
            .await
            .expect("half-open direct channel must finish after heartbeat timeout");
        let _ = direct_channels.handle(
            ev,
            &mut machine,
            &pairing_window,
            dir.path(),
            &Clock::default(),
            &events,
        );
        sync_devices(&mut machine, Some(&relay_channels), Some(&direct_channels));
    }
    // `client_ws` is still alive and unclosed, proving timeout closed the stale channel without EOF.
    let _keep_half_open = client_ws;
    assert!(!machine.trust.devices[0].connected);
    assert_eq!(machine.trust.devices[0].connected_route, None);

    // Terminal control must already be released by the heartbeat timeout BEFORE any relay
    // reconnect/resume happens (not merely released by `companion::resume`).
    {
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let (timeout_tx, mut timeout_rx) = tokio::sync::oneshot::channel::<()>();
        std::thread::spawn(move || {
            if done_rx.recv_timeout(Duration::from_secs(5)).is_err() {
                let _ = timeout_tx.send(());
            }
        });
        loop {
            let wait = fake.released_notify.notified();
            if fake.released.lock().unwrap().contains(&direct_instance) {
                break;
            }
            tokio::select! {
                biased;
                _ = wait => {}
                _ = &mut timeout_rx => {
                    panic!(
                        "stale direct adapter must release terminal control before reconnect; released={:?}",
                        *fake.released.lock().unwrap()
                    );
                }
            }
        }
        let _ = done_tx.send(());
    }

    // Per-IP open permit must be freed once the stale channel tears down (event-driven wait).
    let reacquired = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let wait = limiter.released.notified();
            if let Some(guards) = limiter.try_acquire(peer_ip) {
                break guards;
            }
            wait.await;
        }
    })
    .await
    .expect("per-IP open permit must be freed after half-open timeout");
    drop(reacquired);
    drop(held_open);

    // 3. Relay reconnect with `resume` and `ifFree` now sees the parked stream and takes control cleanly.
    let (connecting, connect) = BrowserConnect::start(
        NoiseKeys {
            private: &device_priv,
            fixed_ephemeral: None,
        },
        &host_public,
    )
    .unwrap();
    relay_channels.open(7, &machine).unwrap();
    assert!(relay_channels.feed(7, &connect));
    let accept = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let ev = relay_channels.next().await;
            if let Some(Message::Binary(bytes)) = relay_channels.handle(
                ev,
                &mut machine,
                &pairing_window,
                dir.path(),
                &Clock::default(),
                &events,
            ) {
                let (ch, frame) = channel::unwrap(&bytes).unwrap();
                assert_eq!(ch, 7);
                break frame.to_vec();
            }
        }
    })
    .await
    .expect("relay connect accept");
    let mut relay_records = Records::new(connecting.accept(&accept).unwrap());
    relay_records
        .queue(
            serde_json::to_vec(&serde_json::json!({
                "type": "hello",
                "versions": [1],
                "client": "desktop",
                "build": "test"
            }))
            .unwrap(),
        )
        .unwrap();
    while let Some(frame) = relay_records.next_frame().unwrap() {
        assert!(relay_channels.feed(7, &frame));
    }
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let ev = relay_channels.next().await;
            if let Some(Message::Binary(bytes)) = relay_channels.handle(
                ev,
                &mut machine,
                &pairing_window,
                dir.path(),
                &Clock::default(),
                &events,
            ) {
                let (_, frame) = channel::unwrap(&bytes).unwrap();
                if let Some(plain) = relay_records.receive(frame).unwrap() {
                    relay_records.handled();
                    let v: Value = serde_json::from_slice(&plain).unwrap();
                    if v["type"] == "welcome" {
                        break;
                    }
                }
            }
        }
    })
    .await
    .expect("relay welcome");
    relay_records
        .queue(
            serde_json::to_vec(&serde_json::json!({
                "type": "attach",
                "id": 2,
                "session": "s",
                "cols": 80,
                "rows": 24,
                "control": "ifFree",
                "resume": last_seq
            }))
            .unwrap(),
        )
        .unwrap();
    while let Some(frame) = relay_records.next_frame().unwrap() {
        assert!(relay_channels.feed(7, &frame));
    }
    let attach_reply = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let ev = relay_channels.next().await;
            if let Some(Message::Binary(bytes)) = relay_channels.handle(
                ev,
                &mut machine,
                &pairing_window,
                dir.path(),
                &Clock::default(),
                &events,
            ) {
                let (_, frame) = channel::unwrap(&bytes).unwrap();
                if let Some(plain) = relay_records.receive(frame).unwrap() {
                    relay_records.handled();
                    let v: Value = serde_json::from_slice(&plain).unwrap();
                    if v["id"] == 2 {
                        break v;
                    }
                }
            }
        }
    })
    .await
    .expect("relay attach reply");
    assert_eq!(
        attach_reply["result"]["resumed"], true,
        "relay resume after half-open direct expiry must claim the parked stream: {attach_reply}"
    );
    assert!(
        fake.released.lock().unwrap().contains(&direct_instance),
        "stale direct adapter must release terminal control on heartbeat timeout: released={:?}",
        *fake.released.lock().unwrap()
    );
}

#[tokio::test]
async fn relay_pin_and_link_pairings_have_independent_openers_secrets_and_counters() {
    let mut relay = Relay::new();
    let mut paired_events = relay.events.subscribe();
    relay.command(Command::SetPin(remote::Secret("482913".into())));
    assert!(relay.machine.trust().pin_set);
    assert!(!relay.machine.trust().pin_locked);

    // 1. Closed pairing window does not block 0x03 relay PIN, while 0x08 link gets NoPin.
    let _link_closed = relay.pair_start(1, "unused-secret-12345678").await;
    assert_eq!(relay.frame(1).await, Reject::NoPin.frame());
    assert!(matches!(relay.output().await, Message::Text(_)));
    assert_eq!(relay.machine.trust.failed_pins, 0);

    let (mut pin_client, _) = relay.pair_pin_finish(2, "482913").await;
    assert_eq!(relay.hello(2, &mut pin_client).await["type"], "welcome");
    assert_eq!(relay.machine.trust.devices.len(), 1);
    assert_eq!(relay.machine.trust.failed_pins, 0);
    let pin_event = paired_events.try_recv().unwrap();
    assert_eq!(pin_event.name, "remote/paired");
    assert_eq!(pin_event.payload["consumed_window"], false);

    // 2. Host never tries both secrets: 0x03 with the open window secret fails with WrongPin
    //    and leaves the pairing window open; 0x08 with the PIN burns only the window and leaves
    //    failed_pins untouched.
    let window_secret = relay.open_window();
    let _wrong_pin_using_window = relay.pair_pin_finish(3, &window_secret).await;
    assert_eq!(relay.frame(3).await, Reject::WrongPin.frame());
    assert!(matches!(relay.output().await, Message::Text(_)));
    assert_eq!(relay.machine.trust.failed_pins, 1);
    assert!(
        relay.pairing_window.secret_if_open().is_some(),
        "wrong PIN must never burn the open pairing window"
    );

    // Five wrong 0x08 link attempts (even using the host's valid PIN!) burn only the pairing
    // window at 5 failures and never increment failed_pins.
    for id in 4u32..=8 {
        let _wrong_link_using_pin = relay.pair_finish_with(id, "482913").await;
        assert_eq!(relay.frame(id).await, Reject::WrongPin.frame());
        assert!(matches!(relay.output().await, Message::Text(_)));
        assert_eq!(
            relay.machine.trust.failed_pins, 1,
            "wrong link secret must never increment failed_pins"
        );
    }
    assert!(
        relay.pairing_window.secret_if_open().is_none(),
        "five wrong link secrets must burn the pairing window"
    );

    // 3. Four more wrong PINs (5 total) lock PIN entry while leaving a new open pairing window usable.
    let window_secret = relay.open_window();
    for id in 9u32..=12 {
        let _wrong = relay.pair_pin_finish(id, "000000").await;
        let expected = if id == 12 {
            Reject::PinLocked.frame()
        } else {
            Reject::WrongPin.frame()
        };
        assert_eq!(relay.frame(id).await, expected);
        assert!(matches!(relay.output().await, Message::Text(_)));
    }
    assert_eq!(relay.machine.trust.failed_pins, 5);
    assert!(relay.machine.trust.pin_locked);

    // Locked PIN refuses 0x03 immediately before CPace.
    relay.open(13);
    relay.feed(13, &[3, 0, 0]);
    assert_eq!(relay.frame(13).await, Reject::PinLocked.frame());
    assert!(matches!(relay.output().await, Message::Text(_)));

    // 4. Open link window still pairs while PIN is locked, and does NOT unlock PIN entry.
    let (mut link_client, _) = relay.pair_finish_with(14, &window_secret).await;
    assert_eq!(relay.hello(14, &mut link_client).await["type"], "welcome");
    assert_eq!(relay.machine.trust.devices.len(), 2);
    assert!(relay.machine.trust.pin_locked);
    assert_eq!(relay.machine.trust.failed_pins, 5);
    let link_event = paired_events.try_recv().unwrap();
    assert_eq!(link_event.name, "remote/paired");
    assert_eq!(link_event.payload["consumed_window"], true);

    // 5. Changing PIN while locked stays locked and keeps existing paired channels connected.
    let out = relay.command(Command::SetPin(remote::Secret("918273".into())));
    assert!(
        out.is_empty(),
        "changing PIN must not disconnect paired channels"
    );
    assert!(relay.machine.trust.pin_locked);
    assert_eq!(relay.machine.trust.failed_pins, 5);
    relay.open(15);
    relay.feed(15, &[3, 0, 0]);
    assert_eq!(relay.frame(15).await, Reject::PinLocked.frame());
    assert!(matches!(relay.output().await, Message::Text(_)));

    // 6. Unlocking clears lock and allows 0x03 pairing with the new PIN.
    relay.command(Command::UnlockPin);
    assert!(!relay.machine.trust.pin_locked);
    assert_eq!(relay.machine.trust.failed_pins, 0);
    let (mut pin_client_2, _) = relay.pair_pin_finish(16, "918273").await;
    assert_eq!(relay.hello(16, &mut pin_client_2).await["type"], "welcome");
    assert_eq!(relay.machine.trust.devices.len(), 3);
}

#[tokio::test]
async fn direct_lan_refuses_pin_opener_before_cpace_without_touching_counters() {
    use futures_util::{SinkExt, StreamExt};
    use std::net::{IpAddr, Ipv4Addr};
    use tokio_tungstenite::tungstenite::protocol::Role;

    let dir = tempfile::tempdir().unwrap();
    let events = crate::events::EventChannel::new();
    let pairing_window = PairingWindow::new();
    let mut machine = Machine::default();
    let mut identity = super::super::store::Identity::generate().unwrap();
    identity.pin = Some(remote::Secret("482913".into()));
    let host_public = identity.host_key().unwrap().public.clone();
    machine.set_identity(Some(identity));
    let opened = pairing_window.open(chrono::Utc::now(), vec![RouteKind::Lan]);

    let writes = Arc::new(TrustWrites::default());
    let companion = Arc::new(std::sync::OnceLock::new());
    let _ = companion
        .set(Arc::new(crate::companion::tests::Fake::default())
            as Arc<dyn crate::companion::core::Core>);
    let linger = crate::companion::LingerStore::new();
    let mut direct_channels = Channels::new(writes.clone(), companion, linger);
    let limiter = Arc::new(super::super::direct_listener::IpLimiter::default());
    let peer_ip = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 77));

    // Both a valid 0x03 CPace PIN opener and a truncated 0x03 frame are rejected pre-CPace.
    let (_browser, valid_pin_open) = BrowserPair::start(
        NoiseKeys {
            private: &[31u8; 32],
            fixed_ephemeral: None,
        },
        "482913",
        [31u8; 16],
        [9u8; 32],
    )
    .unwrap();
    for frame in [vec![3u8, 0, 0], valid_pin_open] {
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let mut client_ws =
            tokio_tungstenite::WebSocketStream::from_raw_socket(client_io, Role::Client, None)
                .await;
        let server_ws = tokio_tungstenite::WebSocketStream::from_raw_socket(
            Box::new(server_io) as _,
            Role::Server,
            None,
        )
        .await;
        let (open_guard, handshake_guard) = limiter.try_acquire(peer_ip).unwrap();
        direct_channels.open_direct(
            super::super::direct_listener::AcceptedDirect {
                stream: server_ws,
                route: RouteKind::Lan,
                socket_meta: super::super::direct_listener::DirectSocketMeta::unverified_for_test(
                    "127.0.0.1:41920".parse().unwrap(),
                    "127.0.0.1:50000".parse().unwrap(),
                ),
                deadline: tokio::time::Instant::now() + Duration::from_secs(5),
                binding_cancel: tokio_util::sync::CancellationToken::new(),
                open_guard,
                handshake_guard,
            },
            &machine,
        );
        client_ws.send(Message::Binary(frame.into())).await.unwrap();
        let reply = loop {
            tokio::select! {
                ev = direct_channels.next() => {
                    let _ = direct_channels.handle(ev, &mut machine, &pairing_window, dir.path(), &Clock::default(), &events);
                }
                msg = client_ws.next() => {
                    if let Some(Ok(Message::Binary(bytes))) = msg {
                        break bytes;
                    }
                }
            }
        };
        assert_eq!(reply.as_ref(), Reject::BadHandshake.frame().as_slice());
    }

    assert_eq!(machine.trust.failed_pins, 0);
    assert!(!machine.trust.pin_locked);
    assert!(
        pairing_window.secret_if_open().is_some(),
        "direct PIN refusal must not consume the open pairing window"
    );

    // 0x08 link pairing over the same direct LAN route still works cleanly.
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let mut client_ws =
        tokio_tungstenite::WebSocketStream::from_raw_socket(client_io, Role::Client, None).await;
    let server_ws = tokio_tungstenite::WebSocketStream::from_raw_socket(
        Box::new(server_io) as _,
        Role::Server,
        None,
    )
    .await;
    let (open_guard, handshake_guard) = limiter.try_acquire(peer_ip).unwrap();
    direct_channels.open_direct(
        super::super::direct_listener::AcceptedDirect {
            stream: server_ws,
            route: RouteKind::Lan,
            socket_meta: super::super::direct_listener::DirectSocketMeta::unverified_for_test(
                "127.0.0.1:41920".parse().unwrap(),
                "127.0.0.1:50000".parse().unwrap(),
            ),
            deadline: tokio::time::Instant::now() + Duration::from_secs(5),
            binding_cancel: tokio_util::sync::CancellationToken::new(),
            open_guard,
            handshake_guard,
        },
        &machine,
    );
    let (browser, link_open) = BrowserPair::start_link(
        NoiseKeys {
            private: &[32u8; 32],
            fixed_ephemeral: None,
        },
        &opened.secret.0,
        [32u8; 16],
        [9u8; 32],
    )
    .unwrap();
    client_ws
        .send(Message::Binary(link_open.into()))
        .await
        .unwrap();
    let reply = loop {
        tokio::select! {
            ev = direct_channels.next() => {
                let _ = direct_channels.handle(ev, &mut machine, &pairing_window, dir.path(), &Clock::default(), &events);
            }
            msg = client_ws.next() => {
                if let Some(Ok(Message::Binary(bytes))) = msg {
                    break bytes;
                }
            }
        }
    };
    let (_transport, _finish, seen_host) = browser.finish(&reply, "Direct Peer").unwrap();
    assert_eq!(seen_host, host_public);
}

#[tokio::test]
async fn set_pin_and_window_commands_do_not_cancel_each_others_in_flight_pairings() {
    let mut relay = Relay::new();
    relay.command(Command::SetPin(remote::Secret("482913".into())));

    // Start an in-flight PIN pairing, then open and close the link window: PIN finishes cleanly.
    let pin_browser = relay.pair_pin_start(1, "482913").await;
    let pin_reply = relay.frame(1).await;
    let (pin_transport, pin_finish, _) = pin_browser.finish(&pin_reply, "PIN laptop").unwrap();
    relay.command(Command::OpenPairingWindow);
    relay.command(Command::ClosePairingWindow);
    relay.feed(1, &pin_finish);
    let mut pin_records = Records::new(pin_transport);
    assert_eq!(relay.hello(1, &mut pin_records).await["type"], "welcome");

    // Start an in-flight link pairing, then change the PIN: link finishes cleanly.
    let secret = relay.open_window();
    let link_browser = relay.pair_start(2, &secret).await;
    let link_reply = relay.frame(2).await;
    let (link_transport, link_finish, _) = link_browser.finish(&link_reply, "Link phone").unwrap();
    relay.command(Command::SetPin(remote::Secret("654321".into())));
    relay.feed(2, &link_finish);
    let mut link_records = Records::new(link_transport);
    assert_eq!(relay.hello(2, &mut link_records).await["type"], "welcome");

    // Start an in-flight PIN pairing, then change the PIN: stale PIN finish is rejected.
    let stale_pin = relay.pair_pin_start(3, "654321").await;
    let stale_reply = relay.frame(3).await;
    let (_, stale_finish, _) = stale_pin.finish(&stale_reply, "Stale PIN").unwrap();
    relay.command(Command::SetPin(remote::Secret("777888".into())));
    relay.feed(3, &stale_finish);
    assert_eq!(relay.frame(3).await, Reject::BadHandshake.frame());
    assert!(matches!(relay.output().await, Message::Text(_)));
    assert_eq!(relay.machine.trust.devices.len(), 2);
}

#[tokio::test]
async fn tailscale_direct_refuses_pin_advertises_welcome_tailscale_and_closes_independently_of_lan()
{
    use futures_util::{SinkExt, StreamExt};
    use runner_core::companion::channel::{BrowserConnect, BrowserPair, NoiseKeys, Reject};
    use runner_core::companion::{ClosingReason, HostMessage};
    use runner_core::remote::{DirectEndpoint, RouteKind};
    use std::net::{IpAddr, Ipv4Addr};
    use tokio_tungstenite::tungstenite::protocol::Role;

    fn encode_record(records: &mut Records, value: serde_json::Value) -> Vec<u8> {
        records.queue(value.to_string().into_bytes()).unwrap();
        records.next_frame().unwrap().unwrap()
    }

    let dir = tempfile::tempdir().unwrap();
    let events = crate::events::EventChannel::new();
    let pairing_window = PairingWindow::new();
    let mut machine = Machine::default();
    let mut identity = super::super::store::Identity::generate().unwrap();
    identity.pin = Some(remote::Secret("482913".into()));
    let host_public = identity.host_key().unwrap().public.clone();
    machine.set_identity(Some(identity));
    let opened = pairing_window.open(
        chrono::Utc::now(),
        vec![RouteKind::Lan, RouteKind::Tailscale],
    );

    let writes = Arc::new(TrustWrites::default());
    let companion = Arc::new(std::sync::OnceLock::new());
    let _ = companion
        .set(Arc::new(crate::companion::tests::Fake::default())
            as Arc<dyn crate::companion::core::Core>);
    let linger = crate::companion::LingerStore::new();
    let mut direct_channels = Channels::new(writes.clone(), companion, linger.clone());
    direct_channels.set_endpoint_provider(Arc::new(|| {
        (
            Some(DirectEndpoint {
                address: "192.168.1.42".into(),
                port: 41920,
            }),
            Some(DirectEndpoint {
                address: "mac-studio.tail1a2b.ts.net".into(),
                port: 41920,
            }),
        )
    }));
    let limiter = Arc::new(super::super::direct_listener::IpLimiter::default());
    let ts_peer = IpAddr::V4(Ipv4Addr::new(100, 88, 14, 9));
    let lan_peer = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 88));

    // 1. Direct Tailscale refuses 0x03 relay PIN opener pre-CPace without touching failed_pins or window.
    let (_browser, pin_open) = BrowserPair::start(
        NoiseKeys {
            private: &[41u8; 32],
            fixed_ephemeral: None,
        },
        "482913",
        [41u8; 16],
        [9u8; 32],
    )
    .unwrap();
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let mut client_ws =
        tokio_tungstenite::WebSocketStream::from_raw_socket(client_io, Role::Client, None).await;
    let server_ws = tokio_tungstenite::WebSocketStream::from_raw_socket(
        Box::new(server_io) as _,
        Role::Server,
        None,
    )
    .await;
    let (open_guard, handshake_guard) = limiter.try_acquire(ts_peer).unwrap();
    direct_channels.open_direct(
        super::super::direct_listener::AcceptedDirect {
            stream: server_ws,
            route: RouteKind::Tailscale,
            socket_meta: super::super::direct_listener::DirectSocketMeta::unverified_for_test(
                "100.64.0.1:41920".parse().unwrap(),
                "100.64.0.2:50000".parse().unwrap(),
            ),
            deadline: tokio::time::Instant::now() + Duration::from_secs(5),
            binding_cancel: tokio_util::sync::CancellationToken::new(),
            open_guard,
            handshake_guard,
        },
        &machine,
    );
    client_ws
        .send(Message::Binary(pin_open.into()))
        .await
        .unwrap();
    let reply = loop {
        tokio::select! {
            ev = direct_channels.next() => {
                let _ = direct_channels.handle(ev, &mut machine, &pairing_window, dir.path(), &Clock::default(), &events);
            }
            msg = client_ws.next() => {
                if let Some(Ok(Message::Binary(bytes))) = msg {
                    break bytes;
                }
            }
        }
    };
    assert_eq!(reply.as_ref(), Reject::BadHandshake.frame().as_slice());
    assert_eq!(machine.trust.failed_pins, 0);
    assert!(pairing_window.secret_if_open().is_some());

    // 2. Pair via 0x08 link over Tailscale, complete Hello, and confirm Welcome.tailscale (MagicDNS).
    let (ts_client_io, ts_server_io) = tokio::io::duplex(64 * 1024);
    let mut ts_ws =
        tokio_tungstenite::WebSocketStream::from_raw_socket(ts_client_io, Role::Client, None).await;
    let ts_server_ws = tokio_tungstenite::WebSocketStream::from_raw_socket(
        Box::new(ts_server_io) as _,
        Role::Server,
        None,
    )
    .await;
    let (open_guard, handshake_guard) = limiter.try_acquire(ts_peer).unwrap();
    direct_channels.open_direct(
        super::super::direct_listener::AcceptedDirect {
            stream: ts_server_ws,
            route: RouteKind::Tailscale,
            socket_meta: super::super::direct_listener::DirectSocketMeta::unverified_for_test(
                "100.64.0.1:41920".parse().unwrap(),
                "100.64.0.2:50000".parse().unwrap(),
            ),
            deadline: tokio::time::Instant::now() + Duration::from_secs(5),
            binding_cancel: tokio_util::sync::CancellationToken::new(),
            open_guard,
            handshake_guard,
        },
        &machine,
    );
    let ts_private = [42u8; 32];
    let (browser, link_open) = BrowserPair::start_link(
        NoiseKeys {
            private: &ts_private,
            fixed_ephemeral: None,
        },
        &opened.secret.0,
        [42u8; 16],
        [9u8; 32],
    )
    .unwrap();
    ts_ws.send(Message::Binary(link_open.into())).await.unwrap();
    let reply = loop {
        tokio::select! {
            ev = direct_channels.next() => {
                let _ = direct_channels.handle(ev, &mut machine, &pairing_window, dir.path(), &Clock::default(), &events);
            }
            msg = ts_ws.next() => {
                if let Some(Ok(Message::Binary(bytes))) = msg {
                    break bytes;
                }
            }
        }
    };
    let (ts_transport, finish, seen_host) = browser.finish(&reply, "Tailscale Mac").unwrap();
    assert_eq!(seen_host, host_public);
    ts_ws.send(Message::Binary(finish.into())).await.unwrap();
    let mut ts_records = Records::new(ts_transport);
    let hello = encode_record(
        &mut ts_records,
        serde_json::json!({"type":"hello","versions":[1],"client":"desktop","build":"test"}),
    );
    ts_ws.send(Message::Binary(hello.into())).await.unwrap();
    let welcome_msg: HostMessage = loop {
        tokio::select! {
            ev = direct_channels.next() => {
                let _ = direct_channels.handle(ev, &mut machine, &pairing_window, dir.path(), &Clock::default(), &events);
            }
            completion = writes.next() => {
                writes.clone().complete_in_pools(
                    completion,
                    None,
                    Some(&mut direct_channels),
                    &mut machine,
                    &pairing_window,
                    dir.path(),
                    &events,
                );
            }
            msg = ts_ws.next() => {
                match msg {
                    Some(Ok(Message::Binary(bytes))) => {
                        if let Ok(Some(payload)) = ts_records.receive(&bytes) {
                            ts_records.handled();
                            break serde_json::from_slice(&payload).unwrap();
                        }
                    }
                    other => panic!("unexpected Tailscale ws event while awaiting Welcome: {other:?}"),
                }
            }
        }
    };
    match welcome_msg {
        HostMessage::Welcome(welcome) => {
            assert_eq!(
                welcome.tailscale,
                Some(DirectEndpoint {
                    address: "mac-studio.tail1a2b.ts.net".into(),
                    port: 41920,
                })
            );
            assert_eq!(
                welcome.lan,
                Some(DirectEndpoint {
                    address: "192.168.1.42".into(),
                    port: 41920,
                })
            );
        }
        other => panic!("expected Welcome, got {other:?}"),
    }

    // 3. Open a concurrent LAN IK channel with the same paired key.
    let (lan_client_io, lan_server_io) = tokio::io::duplex(64 * 1024);
    let mut lan_ws =
        tokio_tungstenite::WebSocketStream::from_raw_socket(lan_client_io, Role::Client, None)
            .await;
    let lan_server_ws = tokio_tungstenite::WebSocketStream::from_raw_socket(
        Box::new(lan_server_io) as _,
        Role::Server,
        None,
    )
    .await;
    let (open_guard, handshake_guard) = limiter.try_acquire(lan_peer).unwrap();
    direct_channels.open_direct(
        super::super::direct_listener::AcceptedDirect {
            stream: lan_server_ws,
            route: RouteKind::Lan,
            socket_meta: super::super::direct_listener::DirectSocketMeta::unverified_for_test(
                "127.0.0.1:41920".parse().unwrap(),
                "127.0.0.1:50000".parse().unwrap(),
            ),
            deadline: tokio::time::Instant::now() + Duration::from_secs(5),
            binding_cancel: tokio_util::sync::CancellationToken::new(),
            open_guard,
            handshake_guard,
        },
        &machine,
    );
    let (lan_client, lan_open) = BrowserConnect::start(
        NoiseKeys {
            private: &ts_private,
            fixed_ephemeral: None,
        },
        &host_public,
    )
    .unwrap();
    lan_ws.send(Message::Binary(lan_open.into())).await.unwrap();
    let lan_reply = loop {
        tokio::select! {
            ev = direct_channels.next() => {
                let _ = direct_channels.handle(ev, &mut machine, &pairing_window, dir.path(), &Clock::default(), &events);
            }
            msg = lan_ws.next() => {
                if let Some(Ok(Message::Binary(bytes))) = msg {
                    break bytes;
                }
            }
        }
    };
    let mut lan_records = Records::new(lan_client.accept(&lan_reply).unwrap());
    let lan_hello = encode_record(
        &mut lan_records,
        serde_json::json!({"type":"hello","versions":[1],"client":"desktop","build":"test"}),
    );
    lan_ws
        .send(Message::Binary(lan_hello.into()))
        .await
        .unwrap();
    loop {
        tokio::select! {
            ev = direct_channels.next() => {
                let _ = direct_channels.handle(ev, &mut machine, &pairing_window, dir.path(), &Clock::default(), &events);
            }
            msg = lan_ws.next() => {
                match msg {
                    Some(Ok(Message::Binary(bytes))) => {
                        if let Ok(Some(payload)) = lan_records.receive(&bytes) {
                            lan_records.handled();
                            let msg: HostMessage = serde_json::from_slice(&payload).unwrap();
                            assert!(matches!(msg, HostMessage::Welcome(_)));
                            break;
                        }
                    }
                    other => panic!("unexpected LAN ws event while awaiting Welcome: {other:?}"),
                }
            }
        }
    }

    // 4. Disable Tailscale while LAN stays actively Listening -> Tailscale receives Closing { routeDisabled }
    //    and closes, while the LAN channel remains alive!
    machine.status.lan = remote::LanListenerStatus::Listening {
        interface: "en0".into(),
        ipv4: "192.168.1.42".into(),
        port: 41920,
    };
    machine.status.tailscale = remote::TailscaleListenerStatus::Listening {
        interface: "utun4".into(),
        magic_dns: Some("mac-studio.tail1a2b.ts.net".into()),
        ipv4: "100.88.14.2".into(),
        port: 41920,
    };
    let mut prev_cfg = super::super::direct_config::DirectConfig::default();
    prev_cfg.set_lan(true, Some(41920)).unwrap();
    prev_cfg.set_tailscale(true, Some(41920)).unwrap();
    let mut next_cfg = prev_cfg.clone();
    next_cfg.set_tailscale(false, None).unwrap();
    let writes_cell = writes.clone();
    let cancel = tokio_util::sync::CancellationToken::new();
    let mut direct_opt = Some(direct_channels);
    super::super::shutdown_direct_routes_for_config_change(
        &prev_cfg,
        &next_cfg,
        &mut machine,
        &pairing_window,
        &linger,
        &mut direct_opt,
        dir.path(),
        &Clock::default(),
        &events,
        &writes_cell,
        &cancel,
    )
    .await
    .unwrap();
    let mut direct_channels = direct_opt.unwrap();
    assert!(!direct_channels.has_any_route(&[RouteKind::Tailscale]));
    assert!(
        direct_channels.has_any_route(&[RouteKind::Lan]),
        "disabling Tailscale must never drop active LAN channels"
    );

    let ts_closing = loop {
        match ts_ws.next().await {
            Some(Ok(Message::Binary(bytes))) => {
                if let Ok(Some(payload)) = ts_records.receive(&bytes) {
                    ts_records.handled();
                    let msg: HostMessage = serde_json::from_slice(&payload).unwrap();
                    break msg;
                }
            }
            other => panic!("expected Closing notice on Tailscale channel, got {other:?}"),
        }
    };
    assert!(matches!(
        ts_closing,
        HostMessage::Closing(c) if c.reason == ClosingReason::RouteDisabled
    ));

    // Verify LAN channel still serves requests cleanly.
    let overview_req = encode_record(
        &mut lan_records,
        serde_json::json!({"type":"overview","id":1}),
    );
    lan_ws
        .send(Message::Binary(overview_req.into()))
        .await
        .unwrap();
    loop {
        tokio::select! {
            ev = direct_channels.next() => {
                let _ = direct_channels.handle(ev, &mut machine, &pairing_window, dir.path(), &Clock::default(), &events);
            }
            msg = lan_ws.next() => {
                match msg {
                    Some(Ok(Message::Binary(bytes))) => {
                        if let Ok(Some(payload)) = lan_records.receive(&bytes) {
                            lan_records.handled();
                            let msg: HostMessage = serde_json::from_slice(&payload).unwrap();
                            assert!(matches!(msg, HostMessage::Result(_)));
                            break;
                        }
                    }
                    other => panic!("unexpected LAN ws event while awaiting overview result: {other:?}"),
                }
            }
        }
    }

    // 5. Now disable LAN (the last remaining active route) -> LAN receives Closing { paused }
    //    and pairing window closes.
    machine.status.tailscale = remote::TailscaleListenerStatus::Off;
    let mut last_off = next_cfg.clone();
    last_off.set_lan(false, None).unwrap();
    let mut direct_opt = Some(direct_channels);
    super::super::shutdown_direct_routes_for_config_change(
        &next_cfg,
        &last_off,
        &mut machine,
        &pairing_window,
        &linger,
        &mut direct_opt,
        dir.path(),
        &Clock::default(),
        &events,
        &writes_cell,
        &cancel,
    )
    .await
    .unwrap();
    assert!(pairing_window.secret_if_open().is_none());
    let lan_closing = loop {
        match lan_ws.next().await {
            Some(Ok(Message::Binary(bytes))) => {
                if let Ok(Some(payload)) = lan_records.receive(&bytes) {
                    let msg: HostMessage = serde_json::from_slice(&payload).unwrap();
                    break msg;
                }
            }
            other => panic!("expected Paused closing notice on last route, got {other:?}"),
        }
    };
    assert!(matches!(
        lan_closing,
        HostMessage::Closing(c) if c.reason == ClosingReason::Paused
    ));
}

#[tokio::test]
async fn disabling_tailscale_with_enabled_but_unavailable_lan_sends_paused_and_closes_window() {
    use futures_util::{SinkExt, StreamExt};
    use runner_core::companion::channel::{BrowserPair, NoiseKeys};
    use runner_core::companion::{ClosingReason, HostMessage};
    use runner_core::remote::RouteKind;
    use std::net::{IpAddr, Ipv4Addr};
    use tokio_tungstenite::tungstenite::protocol::Role;

    fn encode_record(records: &mut Records, value: serde_json::Value) -> Vec<u8> {
        records.queue(value.to_string().into_bytes()).unwrap();
        records.next_frame().unwrap().unwrap()
    }

    let dir = tempfile::tempdir().unwrap();
    let events = crate::events::EventChannel::new();
    let pairing_window = PairingWindow::new();
    let mut machine = Machine::default();
    let identity = super::super::store::Identity::generate().unwrap();
    machine.set_identity(Some(identity));
    machine.status.state = remote::RemoteState::Off;
    machine.status.lan = remote::LanListenerStatus::NoNetwork;
    machine.status.tailscale = remote::TailscaleListenerStatus::Listening {
        interface: "utun4".into(),
        magic_dns: Some("mac-studio.tail1a2b.ts.net".into()),
        ipv4: "100.88.14.2".into(),
        port: 41920,
    };
    let opened = pairing_window.open(chrono::Utc::now(), vec![RouteKind::Tailscale]);
    let writes = Arc::new(TrustWrites::default());
    let companion = Arc::new(std::sync::OnceLock::new());
    let _ = companion
        .set(Arc::new(crate::companion::tests::Fake::default())
            as Arc<dyn crate::companion::core::Core>);
    let linger = crate::companion::LingerStore::new();
    let mut direct_channels = Channels::new(writes.clone(), companion, linger.clone());
    let limiter = Arc::new(super::super::direct_listener::IpLimiter::default());
    let ts_peer = IpAddr::V4(Ipv4Addr::new(100, 88, 14, 9));

    let (ts_client_io, ts_server_io) = tokio::io::duplex(64 * 1024);
    let mut ts_ws =
        tokio_tungstenite::WebSocketStream::from_raw_socket(ts_client_io, Role::Client, None).await;
    let ts_server_ws = tokio_tungstenite::WebSocketStream::from_raw_socket(
        Box::new(ts_server_io) as _,
        Role::Server,
        None,
    )
    .await;
    let (open_guard, handshake_guard) = limiter.try_acquire(ts_peer).unwrap();
    direct_channels.open_direct(
        super::super::direct_listener::AcceptedDirect {
            stream: ts_server_ws,
            route: RouteKind::Tailscale,
            socket_meta: super::super::direct_listener::DirectSocketMeta::unverified_for_test(
                "100.64.0.1:41920".parse().unwrap(),
                "100.64.0.2:50000".parse().unwrap(),
            ),
            deadline: tokio::time::Instant::now() + Duration::from_secs(5),
            binding_cancel: tokio_util::sync::CancellationToken::new(),
            open_guard,
            handshake_guard,
        },
        &machine,
    );
    let ts_private = [51u8; 32];
    let (browser, link_open) = BrowserPair::start_link(
        NoiseKeys {
            private: &ts_private,
            fixed_ephemeral: None,
        },
        &opened.secret.0,
        [51u8; 16],
        [9u8; 32],
    )
    .unwrap();
    ts_ws.send(Message::Binary(link_open.into())).await.unwrap();
    let reply = loop {
        tokio::select! {
            ev = direct_channels.next() => {
                let _ = direct_channels.handle(ev, &mut machine, &pairing_window, dir.path(), &Clock::default(), &events);
            }
            msg = ts_ws.next() => {
                if let Some(Ok(Message::Binary(bytes))) = msg {
                    break bytes;
                }
            }
        }
    };
    let (ts_transport, finish, _) = browser.finish(&reply, "Tailscale Mac").unwrap();
    ts_ws.send(Message::Binary(finish.into())).await.unwrap();
    let mut ts_records = Records::new(ts_transport);
    let hello = encode_record(
        &mut ts_records,
        serde_json::json!({"type":"hello","versions":[1],"client":"desktop","build":"test"}),
    );
    ts_ws.send(Message::Binary(hello.into())).await.unwrap();
    loop {
        tokio::select! {
            ev = direct_channels.next() => {
                let _ = direct_channels.handle(ev, &mut machine, &pairing_window, dir.path(), &Clock::default(), &events);
            }
            completion = writes.next() => {
                writes.clone().complete_in_pools(
                    completion,
                    None,
                    Some(&mut direct_channels),
                    &mut machine,
                    &pairing_window,
                    dir.path(),
                    &events,
                );
            }
            msg = ts_ws.next() => {
                if let Some(Ok(Message::Binary(bytes))) = msg {
                    if let Ok(Some(payload)) = ts_records.receive(&bytes) {
                        ts_records.handled();
                        let msg: HostMessage = serde_json::from_slice(&payload).unwrap();
                        assert!(matches!(msg, HostMessage::Welcome(_)));
                        break;
                    }
                }
            }
        }
    }

    // Reopen window and disable Tailscale while LAN is toggled on in config but NoNetwork.
    let _reopened = pairing_window.open(chrono::Utc::now(), vec![RouteKind::Tailscale]);
    let link_gen_before = machine.link_generation;
    let mut prev_cfg = super::super::direct_config::DirectConfig::default();
    prev_cfg.set_lan(true, Some(41920)).unwrap();
    prev_cfg.set_tailscale(true, Some(41920)).unwrap();
    let mut next_cfg = prev_cfg.clone();
    next_cfg.set_tailscale(false, None).unwrap();
    let writes_cell = writes.clone();
    let cancel = tokio_util::sync::CancellationToken::new();
    let mut direct_opt = Some(direct_channels);
    super::super::shutdown_direct_routes_for_config_change(
        &prev_cfg,
        &next_cfg,
        &mut machine,
        &pairing_window,
        &linger,
        &mut direct_opt,
        dir.path(),
        &Clock::default(),
        &events,
        &writes_cell,
        &cancel,
    )
    .await
    .unwrap();
    assert!(
        pairing_window.secret_if_open().is_none(),
        "losing the last ready route must close the pairing window even when LAN toggle is on but NoNetwork"
    );
    assert_ne!(
        machine.link_generation, link_gen_before,
        "losing the last ready route must bump link_generation to invalidate pending link trust"
    );
    let ts_closing = loop {
        match ts_ws.next().await {
            Some(Ok(Message::Binary(bytes))) => {
                if let Ok(Some(payload)) = ts_records.receive(&bytes) {
                    let msg: HostMessage = serde_json::from_slice(&payload).unwrap();
                    break msg;
                }
            }
            other => panic!("expected Paused closing notice, got {other:?}"),
        }
    };
    assert!(
        matches!(
            ts_closing,
            HostMessage::Closing(ref c) if c.reason == ClosingReason::Paused
        ),
        "disabling Tailscale with LAN NoNetwork and Relay Off must send Closing(Paused), got {ts_closing:?}"
    );
}

#[tokio::test]
async fn installation_proof_feature_is_advertised_and_boundaries_reject_raw_requests() {
    assert!(
        crate::companion::FEATURES.contains(&companion::INSTALLATION_PROOF_FEATURE),
        "installationProofV1 must be advertised once channel proof handling is wired"
    );

    // Companion Adapter must reject ClientMessage::InstallationProof directly with UnknownRequest.
    let host_key = remote::HostKey::from_private(&remote::encode_key(&[2; 32])).unwrap();
    let pairing_key = remote::HostKey::from_private(&remote::encode_key(&[1; 32])).unwrap();
    let install_key = remote::HostKey::from_private(&remote::encode_key(&[8; 32])).unwrap();
    let (b, conn) = BrowserConnect::start(
        NoiseKeys {
            private: &pairing_key.private,
            fixed_ephemeral: Some(&[3; 32]),
        },
        &host_key.public,
    )
    .unwrap();
    let (_, accept, _, ctx) = channel::connect_with_context(
        NoiseKeys {
            private: &host_key.private,
            fixed_ephemeral: Some(&[4; 32]),
        },
        &conn,
        |_| true,
    )
    .unwrap();
    let _ = b.accept_with_context(&accept).unwrap();
    let (_, proof) = channel::InstallationProofInitiator::start(
        NoiseKeys {
            private: &install_key.private,
            fixed_ephemeral: Some(&[9; 32]),
        },
        &ctx,
    )
    .unwrap();
    let req = companion::ClientMessage::InstallationProof(companion::InstallationProofRequest {
        id: 404,
        proof: companion::ProofBytes(proof),
    });

    let core: Arc<dyn crate::companion::core::Core> =
        Arc::new(crate::companion::tests::Fake::default());
    let mut adapter = crate::companion::Adapter::new(core, 1, "test".into()).unwrap();
    adapter.initialize().await.unwrap();
    adapter.request(req.clone()).await.unwrap();
    let reply_bytes = adapter
        .next_paced(true, false, 0)
        .await
        .unwrap()
        .expect("adapter must emit UnknownRequest error for raw InstallationProof");
    let reply: companion::HostMessage = serde_json::from_slice(&reply_bytes).unwrap();
    match reply {
        companion::HostMessage::Error(err) => {
            assert_eq!(err.id, Some(404));
            assert_eq!(err.code, companion::ErrorCode::UnknownRequest);
        }
        other => panic!("expected UnknownRequest error, got {other:?}"),
    }

    // Local Client::request must refuse raw InstallationProof before any dispatch.
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(MemoryStore::default());
    let events = crate::events::EventChannel::new();
    let (_, status_rx) = tokio::sync::watch::channel(remote::RemoteStatus::default());
    let (_, power_rx) = tokio::sync::watch::channel(super::super::liveness::PowerSnapshot::awake());
    let (_, wake_released_rx) = tokio::sync::watch::channel(0u64);
    let client = super::super::client::Client::new(
        dir.path().to_path_buf(),
        store,
        status_rx,
        events,
        tokio_util::sync::CancellationToken::new(),
        super::super::transport::HttpClient::new(),
        power_rx,
        wake_released_rx,
        Clock::default(),
    );
    let err = client
        .request("any-computer".into(), req)
        .await
        .expect_err("Client::request must reject raw InstallationProof");
    assert_eq!(
        err.remote_dispatch.as_deref(),
        Some(&runner_core::protocol::RemoteDispatch::Unsent)
    );
}

#[tokio::test]
async fn magicdns_confirm_verifier_and_host_admission_boundary() {
    let host_key = remote::HostKey::from_private(&remote::encode_key(&[2; 32])).unwrap();
    let other_host_key = remote::HostKey::from_private(&remote::encode_key(&[13; 32])).unwrap();
    let pairing_key = remote::HostKey::from_private(&remote::encode_key(&[1; 32])).unwrap();
    let install_key = remote::HostKey::from_private(&remote::encode_key(&[8; 32])).unwrap();
    let host_pub = remote::encode_key(&host_key.public);
    let install_pub = remote::encode_key(&install_key.public);
    let existing_pairing_pub = remote::encode_key(&pairing_key.public);

    let ctx = channel::HandshakeContext {
        operation: channel::HandshakeOperation::MagicDnsConfirm,
        host_public_key: host_key.public.clone().try_into().unwrap(),
        client_pairing_public_key: pairing_key.public.clone().try_into().unwrap(),
        handshake_hash: [0x5a; 32],
    };

    // Valid MagicDNS proof verifies cleanly via the shared verifier.
    let (init, proof) = channel::InstallationProofInitiator::start(
        NoiseKeys {
            private: &install_key.private,
            fixed_ephemeral: Some(&[9; 32]),
        },
        &ctx,
    )
    .unwrap();
    let verified = channel::verify_installation_proof(
        NoiseKeys {
            private: &host_key.private,
            fixed_ephemeral: Some(&[10; 32]),
        },
        &ctx,
        &proof,
    )
    .unwrap();
    assert_eq!(
        remote::encode_key(verified.installation_public_key()),
        install_pub
    );
    init.finish(verified.reply()).unwrap();

    // Wrong host key fails before admission check.
    assert_eq!(
        channel::verify_installation_proof(
            NoiseKeys {
                private: &other_host_key.private,
                fixed_ephemeral: None,
            },
            &ctx,
            &proof,
        )
        .unwrap_err(),
        channel::ProofError::HostKeyMismatch
    );

    // 1. Clean state -> Allowed, and checking admission alone grants nothing in Trust.
    let writes = Arc::new(TrustWrites::default());
    writes.set_host_identity(1, &host_pub);
    let trust = Trust::default();
    assert_eq!(
        writes.check_installation_admission(&host_pub, &install_pub, &trust),
        InstallationAdmissionCheck::Allowed
    );
    assert!(
        trust.devices.is_empty(),
        "a clear installation check alone must never grant trust"
    );

    // 2. Pending in-memory revoke of an installation blocks admission immediately.
    let mut trust_with_pending = Trust::default();
    trust_with_pending
        .record_paired_for_host(
            Some(&host_pub),
            &pairing_key.public,
            "MacBook".into(),
            chrono::Utc::now(),
        )
        .unwrap();
    writes
        .record_in_memory_binding(&host_pub, &existing_pairing_pub, &install_pub)
        .unwrap();
    writes.register_pending_revoke(
        1,
        host_pub.clone(),
        existing_pairing_pub.clone(),
        remote::fingerprint(&pairing_key.public),
        Some(install_pub.clone()),
    );
    assert_eq!(
        writes.check_installation_admission(&host_pub, &install_pub, &trust_with_pending),
        InstallationAdmissionCheck::Blocked
    );

    // 3. Durable block in revocations blocks admission on a fresh TrustWrites (after restart).
    let fresh_writes = Arc::new(TrustWrites::default());
    fresh_writes.set_host_identity(1, &host_pub);
    let mut durable_blocked = trust_with_pending.clone();
    durable_blocked
        .learn_installation_binding(&host_pub, &existing_pairing_pub, &install_pub)
        .unwrap();
    let _ = durable_blocked
        .apply_revoke_key(&host_pub, &existing_pairing_pub, None)
        .unwrap();
    assert_eq!(
        fresh_writes.check_installation_admission(&host_pub, &install_pub, &durable_blocked),
        InstallationAdmissionCheck::Blocked
    );

    // 4. Unreadable bindings or unreadable revocations return distinct Unavailable.
    let bad_bindings = Trust {
        installation_bindings: Some(serde_json::json!({"version": 99})),
        ..Trust::default()
    };
    assert_eq!(
        fresh_writes.check_installation_admission(&host_pub, &install_pub, &bad_bindings),
        InstallationAdmissionCheck::Unavailable
    );

    let bad_revocations = Trust {
        revocations: Some(serde_json::json!({"version": 99})),
        ..Trust::default()
    };
    assert_eq!(
        fresh_writes.check_installation_admission(&host_pub, &install_pub, &bad_revocations),
        InstallationAdmissionCheck::Unavailable
    );
}

#[tokio::test]
async fn direct_channel_binding_cancel_aborts_in_flight_admission() {
    let mut relay = Relay::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let client_task = tokio::spawn(async move {
        let req = tokio_tungstenite::tungstenite::http::Request::builder()
            .uri(format!("ws://{addr}/runner/v1/channel"))
            .header("Host", addr.to_string())
            .header("Connection", "Upgrade")
            .header("Upgrade", "websocket")
            .header("Sec-WebSocket-Version", "13")
            .header(
                "Sec-WebSocket-Key",
                tokio_tungstenite::tungstenite::handshake::client::generate_key(),
            )
            .body(())
            .unwrap();
        let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
        tokio_tungstenite::client_async(req, tcp).await.unwrap().0
    });
    let (tcp, peer_addr) = listener.accept().await.unwrap();
    let local_addr = tcp.local_addr().unwrap();
    let boxed_tcp: Box<dyn super::super::transport::Connection> = Box::new(tcp);
    let server_ws = tokio_tungstenite::accept_async(boxed_tcp).await.unwrap();
    let _client_ws = client_task.await.unwrap();

    let limiter = Arc::new(super::super::direct_listener::IpLimiter::default());
    let (open_guard, handshake_guard) = limiter.try_acquire(peer_addr.ip()).unwrap();
    let binding_cancel = tokio_util::sync::CancellationToken::new();
    let accepted = super::super::direct_listener::AcceptedDirect {
        stream: server_ws,
        route: remote::RouteKind::Tailscale,
        socket_meta: super::super::direct_listener::DirectSocketMeta {
            local_addr,
            peer_addr,
            tunnel_interface: Some("utun4".into()),
            tunnel_if_index: Some(4),
            tunnel_verified: true,
            binding_generation: 7,
        },
        deadline: tokio::time::Instant::now() + Duration::from_secs(10),
        binding_cancel: binding_cancel.clone(),
        open_guard,
        handshake_guard,
    };

    relay
        .routes
        .as_mut()
        .unwrap()
        .open_direct(accepted, &relay.machine);
    assert_eq!(relay.routes.as_ref().unwrap().entries.len(), 1);

    // Retire the listener binding before the handshake finishes: serve must abort admission.
    binding_cancel.cancel();
    let event = tokio::time::timeout(
        Duration::from_secs(2),
        relay.routes.as_mut().unwrap().next(),
    )
    .await
    .expect("cancelling binding_cancel must abort in-flight direct admission");
    match event {
        Event::Finished { reason, .. } => assert_eq!(reason, "listener binding retired"),
        _ => panic!("expected Event::Finished(listener binding retired)"),
    }
}

#[tokio::test]
async fn failed_revoke_stays_restricted_across_invalidation_metadata_and_restart() {
    let mut relay = Relay::new();
    let store = Arc::new(MemoryStore::default());
    relay.machine.identity.as_mut().unwrap().pin = Some(remote::Secret("012345".into()));
    let host_id = relay.machine.identity.clone().unwrap();
    host_id.save(store.as_ref()).unwrap();
    let host_key = host_id.host_key().unwrap();
    let host_pub = remote::encode_key(&host_key.public);

    let dev_a = remote::HostKey::generate().unwrap();
    let dev_b = remote::HostKey::generate().unwrap();
    let key_a = remote::encode_key(&dev_a.public);
    let fp_a = remote::fingerprint(&dev_a.public);
    let key_b = remote::encode_key(&dev_b.public);
    let fp_b = remote::fingerprint(&dev_b.public);

    relay
        .machine
        .trust
        .record_paired_for_host(
            Some(&host_pub),
            &dev_a.public,
            "Dev A".into(),
            chrono::Utc::now(),
        )
        .unwrap();
    relay
        .machine
        .trust
        .record_paired_for_host(
            Some(&host_pub),
            &dev_b.public,
            "Dev B".into(),
            chrono::Utc::now(),
        )
        .unwrap();
    relay.machine.trust.save(relay.root.path()).unwrap();
    relay.writes.reconcile_on_startup(
        relay.machine.identity_generation,
        &host_pub,
        &mut relay.machine.trust,
    );

    // 1. Seed a pending unconfirmed pair BEFORE failing revoke of dev_a so ClosePairingWindow's
    //    invalidate_pending is the VERY FIRST write that commits dev_a's pending revoke to disk.
    let _pending_completion = relay.saved_pending_pair(10).await;
    relay.writes.register_pending_revoke(
        relay.machine.identity_generation,
        host_pub.clone(),
        key_a.clone(),
        fp_a.clone(),
        None,
    );
    relay.writes.set_fail_next_save(true);
    assert!(relay
        .writes
        .commit_pending_revoke(
            relay.machine.identity_generation,
            host_pub.clone(),
            key_a.clone(),
            relay.machine.trust.clone(),
            relay.root.path().to_path_buf(),
        )
        .await
        .is_err());

    // 2. Restore writes and trigger ClosePairingWindow invalidation -> commits pending revoke
    //    and reconciles the invalidation receipt immediately into machine.trust.
    relay
        .command_persisted(Command::ClosePairingWindow, store.clone())
        .await
        .unwrap();

    // Receipt MUST have reconciled into machine.trust (dev_a removed, revocations updated) AND
    // dev_a must be rejected by actual Noise IK authorization.
    assert!(
        !relay
            .machine
            .trust
            .devices
            .iter()
            .any(|d| d.public_key == key_a),
        "invalidation receipt must remove revoked dev_a from machine.trust"
    );
    assert!(relay.writes.is_key_restricted(&host_pub, &key_a));

    let (_, connect_a) = BrowserConnect::start(
        NoiseKeys {
            private: &dev_a.private,
            fixed_ephemeral: None,
        },
        &host_key.public,
    )
    .unwrap();
    let entry_id = 50;
    relay
        .routes
        .as_mut()
        .unwrap()
        .open(entry_id, &relay.machine)
        .unwrap();
    let auth_a = authorize(
        relay
            .routes
            .as_mut()
            .unwrap()
            .entries
            .get_mut(&entry_id)
            .unwrap(),
        &connect_a,
        &mut relay.machine,
        &relay.pairing_window,
        &Clock::default(),
        &mut None,
        &HashMap::new(),
        &relay.writes,
    );
    assert_eq!(auth_a.unwrap_err(), Reject::UnknownDevice);

    // 3. Subsequent metadata save for dev_b must NEVER resurrect dev_a on disk.
    let stale_with_a = {
        let mut t = relay.machine.trust.clone();
        t.devices.push(remote::PairedDevice {
            name: "Stale Dev A".into(),
            fingerprint: fp_a.clone(),
            public_key: key_a.clone(),
            paired_at: chrono::Utc::now(),
            last_seen_at: chrono::Utc::now(),
            kind: remote::DeviceKind::Unknown,
            connected: false,
            connected_route: None,
        });
        t
    };
    let meta_receipt = relay
        .writes
        .save_for_machine(
            &relay.machine,
            stale_with_a,
            relay.root.path().to_path_buf(),
        )
        .await
        .unwrap();
    assert!(meta_receipt.wrote_disk);
    let after_meta = Trust::load(relay.root.path()).unwrap();
    assert!(!after_meta.devices.iter().any(|d| d.public_key == key_a));
    assert!(after_meta.is_key_revoked(&host_pub, &key_a));
    assert!(after_meta.devices.iter().any(|d| d.public_key == key_b));

    // 4. Async save path: fail revoke of dev_b, then run a background metadata save WITHOUT
    //    manually reconciling receipt first -> dev_b STILL rejected in authorize before receipt
    //    delivery, and Wake::TrustReceipt delivers the receipt cleanly via unbounded channel.
    relay.writes.register_pending_revoke(
        relay.machine.identity_generation,
        host_pub.clone(),
        key_b.clone(),
        fp_b,
        None,
    );
    relay.writes.set_fail_next_save(true);
    assert!(relay
        .writes
        .commit_pending_revoke(
            relay.machine.identity_generation,
            host_pub.clone(),
            key_b.clone(),
            relay.machine.trust.clone(),
            relay.root.path().to_path_buf(),
        )
        .await
        .is_err());
    // Unrelated save commits dev_b's pending revoke before actor reconciles.
    let bg_receipt = relay
        .writes
        .save_for_machine(
            &relay.machine,
            relay.machine.trust.clone(),
            relay.root.path().to_path_buf(),
        )
        .await
        .unwrap();
    assert!(bg_receipt.durable_revoked_keys.contains(&key_b));
    // Even BEFORE reconciling bg_receipt into machine.trust, authorize MUST still reject dev_b!
    let (_, connect_b) = BrowserConnect::start(
        NoiseKeys {
            private: &dev_b.private,
            fixed_ephemeral: None,
        },
        &host_key.public,
    )
    .unwrap();
    relay
        .routes
        .as_mut()
        .unwrap()
        .open(51, &relay.machine)
        .unwrap();
    let auth_b = authorize(
        relay.routes.as_mut().unwrap().entries.get_mut(&51).unwrap(),
        &connect_b,
        &mut relay.machine,
        &relay.pairing_window,
        &Clock::default(),
        &mut None,
        &HashMap::new(),
        &relay.writes,
    );
    assert_eq!(auth_b.unwrap_err(), Reject::UnknownDevice);

    // Reconcile queued receipt and verify fresh load after restart rejects both dev_a and dev_b.
    relay
        .writes
        .reconcile_receipt(&bg_receipt, &mut relay.machine);
    assert!(!relay
        .machine
        .trust
        .devices
        .iter()
        .any(|d| d.public_key == key_b));
    let restarted = Trust::load(relay.root.path()).unwrap();
    assert!(restarted.is_key_revoked(&host_pub, &key_a));
    assert!(restarted.is_key_revoked(&host_pub, &key_b));
    assert!(restarted.devices.is_empty());
}

#[tokio::test]
async fn reversed_save_receipts_and_concurrent_binding_or_metadata_saves_preserve_history() {
    let mut relay = Relay::new();
    let host_key = relay.machine.identity.as_ref().unwrap().host_key().unwrap();
    let host_pub = remote::encode_key(&host_key.public);

    let dev_a = remote::HostKey::generate().unwrap();
    let dev_b = remote::HostKey::generate().unwrap();
    let inst_1 = remote::HostKey::generate().unwrap();
    let inst_2 = remote::HostKey::generate().unwrap();
    let key_a = remote::encode_key(&dev_a.public);
    let key_b = remote::encode_key(&dev_b.public);
    let inst_1_pub = remote::encode_key(&inst_1.public);
    let inst_2_pub = remote::encode_key(&inst_2.public);

    relay
        .machine
        .trust
        .record_paired_for_host(
            Some(&host_pub),
            &dev_a.public,
            "Dev A".into(),
            chrono::Utc::now(),
        )
        .unwrap();
    relay
        .machine
        .trust
        .record_paired_for_host(
            Some(&host_pub),
            &dev_b.public,
            "Dev B".into(),
            chrono::Utc::now(),
        )
        .unwrap();
    relay.machine.trust.save(relay.root.path()).unwrap();
    relay.writes.reconcile_on_startup(
        relay.machine.identity_generation,
        &host_pub,
        &mut relay.machine.trust,
    );

    // Part A: Two binding saves + one metadata save ALL starting from the exact same initial
    // snapshot must merge under the save lock without losing either binding.
    let base_snapshot = relay.machine.trust.clone();
    let (res1, res2, res_meta) = tokio::join!(
        relay.writes.learn_installation_binding(
            relay.machine.identity_generation,
            host_pub.clone(),
            key_a.clone(),
            inst_1_pub.clone(),
            base_snapshot.clone(),
            relay.root.path().to_path_buf(),
        ),
        relay.writes.learn_installation_binding(
            relay.machine.identity_generation,
            host_pub.clone(),
            key_b.clone(),
            inst_2_pub.clone(),
            base_snapshot.clone(),
            relay.root.path().to_path_buf(),
        ),
        relay.writes.save_for_machine(
            &relay.machine,
            base_snapshot.clone(),
            relay.root.path().to_path_buf(),
        ),
    );
    let (out1, rec1) = res1.unwrap();
    let (out2, rec2) = res2.unwrap();
    let rec_meta = res_meta.unwrap();
    assert_eq!(out1, LearnOutcome::Inserted);
    assert_eq!(out2, LearnOutcome::Inserted);
    assert!(rec1.is_some() && rec2.is_some());

    // Verify BOTH bindings survived on disk after all three concurrent saves (and restart).
    let restarted = Trust::load(relay.root.path()).unwrap();
    assert_eq!(
        restarted.binding_for_key(&host_pub, &key_a),
        super::super::trust::InstallationBindingLookup::Known(inst_1_pub.clone())
    );
    assert_eq!(
        restarted.binding_for_key(&host_pub, &key_b),
        super::super::trust::InstallationBindingLookup::Known(inst_2_pub.clone())
    );

    // Part B: Deterministic out-of-order receipt delivery: learn a third binding WITHOUT
    // reconciling its receipt yet, then run a later metadata save carrying the merged binding
    // and reconcile THAT newer metadata receipt first -> MUST report `private_match_changed == true`
    // so the actor emits `remote/device_matches_changed` even when the binding's own receipt
    // arrives later!
    let dev_c = remote::HostKey::generate().unwrap();
    let inst_3 = remote::HostKey::generate().unwrap();
    let key_c = remote::encode_key(&dev_c.public);
    let inst_3_pub = remote::encode_key(&inst_3.public);
    relay
        .machine
        .trust
        .record_paired_for_host(
            Some(&host_pub),
            &dev_c.public,
            "Dev C".into(),
            chrono::Utc::now(),
        )
        .unwrap();
    let pair_c_receipt = relay
        .writes
        .save_for_machine(
            &relay.machine,
            relay.machine.trust.clone(),
            relay.root.path().to_path_buf(),
        )
        .await
        .unwrap();
    relay
        .writes
        .reconcile_receipt(&pair_c_receipt, &mut relay.machine);
    let (out3, rec3) = relay
        .writes
        .learn_installation_binding(
            relay.machine.identity_generation,
            host_pub.clone(),
            key_c.clone(),
            inst_3_pub.clone(),
            relay.machine.trust.clone(),
            relay.root.path().to_path_buf(),
        )
        .await
        .unwrap();
    assert_eq!(out3, LearnOutcome::Inserted);
    let bind_c_receipt = rec3.unwrap();
    let later_meta_receipt = relay
        .writes
        .save_for_machine(
            &relay.machine,
            relay.machine.trust.clone(),
            relay.root.path().to_path_buf(),
        )
        .await
        .unwrap();
    assert!(later_meta_receipt.revision > bind_c_receipt.revision);
    let meta_outcome = relay
        .writes
        .reconcile_receipt(&later_meta_receipt, &mut relay.machine);
    assert!(
        meta_outcome.private_match_changed,
        "newer metadata receipt adopting an earlier unreconciled binding must report private_match_changed"
    );
    let delayed_bind_outcome = relay
        .writes
        .reconcile_receipt(&bind_c_receipt, &mut relay.machine);
    assert!(
        !delayed_bind_outcome.changed,
        "older binding receipt arriving after newer metadata receipt must not revert state"
    );
    assert!(
        delayed_bind_outcome.private_match_changed,
        "older binding receipt with a durable private edit must still request a match refresh even after a newer metadata receipt adopted it silently"
    );
    assert_eq!(
        relay.machine.trust_reconciled_revision,
        later_meta_receipt.revision
    );
    assert_eq!(
        relay.machine.trust.binding_for_key(&host_pub, &key_c),
        super::super::trust::InstallationBindingLookup::Known(inst_3_pub)
    );

    // Part C: Reversed receipt delivery (newer revoke reconciled BEFORE older save receipt)
    // must NOT overwrite newer revocations or bindings in machine.trust.
    let older_receipt = rec1.unwrap();
    relay
        .writes
        .reconcile_receipt(&rec_meta, &mut relay.machine);
    relay.writes.register_pending_revoke(
        relay.machine.identity_generation,
        host_pub.clone(),
        key_a.clone(),
        remote::fingerprint(&dev_a.public),
        Some(inst_1_pub.clone()),
    );
    let (revoke_receipt, coverage) = relay
        .writes
        .commit_pending_revoke(
            relay.machine.identity_generation,
            host_pub.clone(),
            key_a.clone(),
            relay.machine.trust.clone(),
            relay.root.path().to_path_buf(),
        )
        .await
        .unwrap();
    assert!(coverage.installation_blocked);
    relay
        .writes
        .reconcile_receipt(&revoke_receipt, &mut relay.machine);
    assert!(relay.machine.trust.is_key_revoked(&host_pub, &key_a));
    assert!(revoke_receipt.revision > older_receipt.revision);

    // Deliver older receipt AFTER revoke_receipt was reconciled (including via complete_in_pools):
    assert!(
        !relay
            .writes
            .reconcile_receipt(&older_receipt, &mut relay.machine)
            .changed
    );
    assert!(
        relay.machine.trust.is_key_revoked(&host_pub, &key_a),
        "stale older receipt must never overwrite newer revocations"
    );
    assert_eq!(
        relay.machine.trust.binding_for_key(&host_pub, &key_b),
        super::super::trust::InstallationBindingLookup::Known(inst_2_pub)
    );
    let (tx, _rx) = oneshot::channel();
    relay.writes.complete_in_pools(
        Completion {
            channel: 99,
            instance: 99,
            reply: tx,
            result: Err(Reject::BadHandshake),
            saved: true,
            receipt: Some(older_receipt),
            paired: None,
            host_generation: relay.machine.identity_generation,
            pairing_generation: None,
            pin_generation: None,
            link_generation: None,
            window_generation: None,
            _permit: None,
        },
        relay.routes.as_mut(),
        None,
        &mut relay.machine,
        &relay.pairing_window,
        relay.root.path(),
        &relay.events,
    );
    assert!(
        relay.machine.trust.is_key_revoked(&host_pub, &key_a),
        "late Completion with stale receipt must never overwrite newer revocations"
    );
}

#[tokio::test]
async fn recovered_bindings_restore_admission_block_and_writer_debug_is_redacted() {
    let root = tempfile::tempdir().unwrap();
    let host = remote::HostKey::generate().unwrap();
    let pairing = remote::HostKey::generate().unwrap();
    let inst = remote::HostKey::generate().unwrap();
    let host_pub = remote::encode_key(&host.public);
    let pairing_pub = remote::encode_key(&pairing.public);
    let inst_pub = remote::encode_key(&inst.public);
    let pairing_fp = remote::fingerprint(&pairing.public);

    // 1. Revoke while installation_bindings is unreadable -> only revoked_keys is saved.
    let mut trust = Trust::default();
    trust
        .record_paired_for_host(
            Some(&host_pub),
            &pairing.public,
            "Laptop".into(),
            chrono::Utc::now(),
        )
        .unwrap();
    trust.installation_bindings = Some(serde_json::json!({"version": 99}));
    let mutation = trust
        .apply_revoke_key(&host_pub, &pairing_pub, None)
        .unwrap();
    assert!(!mutation.installation_blocked);
    trust.save(root.path()).unwrap();

    // 2. Repair installation_bindings on disk to map the already-revoked pairing key -> inst.
    let mut repaired = Trust::load(root.path()).unwrap();
    let mut map = BTreeMap::new();
    map.insert(pairing_pub.clone(), inst_pub.clone());
    repaired.installation_bindings = Some(
        serde_json::to_value(super::super::trust::InstallationBindingsRecord {
            version: 1,
            host_public_key: host_pub.clone(),
            bindings: map,
        })
        .unwrap(),
    );
    repaired.save(root.path()).unwrap();

    // 3. Fresh TrustWrites after restart must report Blocked (NOT Allowed) and never publish
    //    the revoked key in durable_bindings_for_host.
    let fresh_writes = Arc::new(TrustWrites::default());
    let mut loaded = Trust::load(root.path()).unwrap();
    fresh_writes.reconcile_on_startup(1, &host_pub, &mut loaded);
    assert_eq!(
        fresh_writes.check_installation_admission(&host_pub, &inst_pub, &loaded),
        InstallationAdmissionCheck::Blocked
    );
    assert!(fresh_writes.durable_bindings_for_host(&host_pub).is_empty());

    // 4. PendingRevoke and SaveReceipt Debug redacts private keys and raw private JSON.
    let pending = PendingRevoke {
        host_public_key: host_pub.clone(),
        pairing_public_key: pairing_pub.clone(),
        fingerprint: pairing_fp,
        installation_public_key: Some(inst_pub.clone()),
        tailscale_nodes: Vec::new(),
        restrictive_revision: 7,
    };
    let mut revoked_set = BTreeSet::new();
    revoked_set.insert(pairing_pub.clone());
    let receipt = SaveReceipt {
        host_generation: 1,
        revision: 7,
        wrote_disk: true,
        private_match_changed: false,
        tailscale_admission_changed: false,
        committed_device: None,
        durable_revoked_keys: revoked_set,
        updated_revocations: Some(loaded.revocations.clone()),
        updated_bindings: Some(loaded.installation_bindings.clone()),
        updated_extra: Some(BTreeMap::new()),
    };
    for dbg in [format!("{pending:?}"), format!("{receipt:?}")] {
        assert!(!dbg.contains(&host_pub), "leaked host_pub in {dbg}");
        assert!(!dbg.contains(&pairing_pub), "leaked pairing_pub in {dbg}");
        assert!(!dbg.contains(&inst_pub), "leaked inst_pub in {dbg}");
    }
}

#[tokio::test]
async fn actor_restart_reconciles_intervening_durable_revoke_and_pre_reset_generation_bump_merges_history(
) {
    let mut relay = Relay::new();
    let host_key = relay.machine.identity.as_ref().unwrap().host_key().unwrap();
    let host_pub = remote::encode_key(&host_key.public);

    let dev_a = remote::HostKey::generate().unwrap();
    let dev_b = remote::HostKey::generate().unwrap();
    let dev_u = remote::HostKey::generate().unwrap();
    let inst_b = remote::HostKey::generate().unwrap();
    let key_a = remote::encode_key(&dev_a.public);
    let fp_a = remote::fingerprint(&dev_a.public);
    let key_b = remote::encode_key(&dev_b.public);
    let key_u = remote::encode_key(&dev_u.public);
    let inst_b_pub = remote::encode_key(&inst_b.public);

    relay
        .machine
        .trust
        .record_paired_for_host(
            Some(&host_pub),
            &dev_a.public,
            "Dev A".into(),
            chrono::Utc::now(),
        )
        .unwrap();
    relay
        .machine
        .trust
        .record_paired_for_host(
            Some(&host_pub),
            &dev_b.public,
            "Dev B".into(),
            chrono::Utc::now(),
        )
        .unwrap();
    relay.machine.trust.save(relay.root.path()).unwrap();
    let gen1 = relay.machine.identity_generation;
    relay.writes.reconcile_on_startup_from_disk(
        gen1,
        &host_pub,
        relay.root.path(),
        &mut relay.machine.trust,
    );

    // Part A: Actor prepares an older trust snapshot BEFORE a surviving gen1 metadata save
    // commits dev_a's pending revoke and clears `pending_revokes`.
    let mut stale_prepared = Trust::load(relay.root.path()).unwrap();
    assert!(stale_prepared.devices.iter().any(|d| d.public_key == key_a));
    assert!(stale_prepared.revocations.is_none());

    relay
        .writes
        .register_pending_revoke(gen1, host_pub.clone(), key_a.clone(), fp_a, None);
    relay.writes.set_fail_next_save(true);
    assert!(relay
        .writes
        .commit_pending_revoke(
            gen1,
            host_pub.clone(),
            key_a.clone(),
            relay.machine.trust.clone(),
            relay.root.path().to_path_buf(),
        )
        .await
        .is_err());

    // Surviving gen1 save commits the pending revoke to disk and clears pending_revokes.
    let intervening = relay
        .writes
        .save_for_machine(
            &relay.machine,
            relay.machine.trust.clone(),
            relay.root.path().to_path_buf(),
        )
        .await
        .unwrap();
    assert!(intervening.durable_revoked_keys.contains(&key_a));

    // Restarted actor (gen2) reconciles using the stale pre-commit snapshot: must fence older
    // jobs, reload current trust under writer serialization, and keep dev_a revoked.
    let gen2 = relay.machine.advance_identity_generation();
    relay.writes.reconcile_on_startup_from_disk(
        gen2,
        &host_pub,
        relay.root.path(),
        &mut stale_prepared,
    );
    relay.machine.trust = stale_prepared;
    assert!(
        !relay
            .machine
            .trust
            .devices
            .iter()
            .any(|d| d.public_key == key_a),
        "startup reconciliation under writer lock must drop intervening revoked device"
    );
    assert!(relay.machine.trust.is_key_revoked(&host_pub, &key_a));
    assert!(relay.writes.is_key_restricted(&host_pub, &key_a));

    // Actual authorization rejects dev_a, and a subsequent gen2 save + reload preserves revocation.
    let (_, connect_a) = BrowserConnect::start(
        NoiseKeys {
            private: &dev_a.private,
            fixed_ephemeral: None,
        },
        &host_key.public,
    )
    .unwrap();
    relay
        .routes
        .as_mut()
        .unwrap()
        .open(61, &relay.machine)
        .unwrap();
    assert_eq!(
        authorize(
            relay.routes.as_mut().unwrap().entries.get_mut(&61).unwrap(),
            &connect_a,
            &mut relay.machine,
            &relay.pairing_window,
            &Clock::default(),
            &mut None,
            &HashMap::new(),
            &relay.writes,
        )
        .unwrap_err(),
        Reject::UnknownDevice
    );
    let _ = relay
        .writes
        .save_for_machine(
            &relay.machine,
            relay.machine.trust.clone(),
            relay.root.path().to_path_buf(),
        )
        .await
        .unwrap();
    let after_gen2_save = Trust::load(relay.root.path()).unwrap();
    assert!(after_gen2_save.is_key_revoked(&host_pub, &key_a));
    assert!(!after_gen2_save
        .devices
        .iter()
        .any(|d| d.public_key == key_a));

    // Part B: Learn a sibling binding for dev_b at gen2 WITHOUT reconciling its receipt into
    // machine.trust, add an unconfirmed row, advance_identity_generation() as ResetIdentity Step 1
    // does, and run invalidate_pending. Must merge durable private state for the same actual host!
    let (outcome, _) = relay
        .writes
        .learn_installation_binding(
            gen2,
            host_pub.clone(),
            key_b.clone(),
            inst_b_pub.clone(),
            relay.machine.trust.clone(),
            relay.root.path().to_path_buf(),
        )
        .await
        .unwrap();
    assert_eq!(outcome, LearnOutcome::Inserted);
    // Simulate actor not having received the binding receipt yet (stale machine.trust).
    assert!(relay.machine.trust.installation_bindings.is_none());
    relay
        .machine
        .trust
        .record_paired_for_host(
            Some(&host_pub),
            &dev_u.public,
            "Unconfirmed".into(),
            chrono::Utc::now(),
        )
        .unwrap();
    relay.writes.seed_unconfirmed(key_u.clone(), false);

    let _gen3 = relay.machine.advance_identity_generation();
    let (removed, receipt) = relay
        .writes
        .invalidate_pending(
            &relay.machine,
            relay.machine.trust.clone(),
            relay.root.path().to_path_buf(),
            PendingScope::All,
        )
        .await
        .unwrap();
    assert_eq!(removed, vec![key_u.clone()]);
    relay.writes.reconcile_receipt(&receipt, &mut relay.machine);

    let on_disk = Trust::load(relay.root.path()).unwrap();
    assert!(!on_disk.devices.iter().any(|d| d.public_key == key_u));
    assert!(
        on_disk.is_key_revoked(&host_pub, &key_a),
        "pre-reset generation bump must preserve durable revocation history on disk"
    );
    assert_eq!(
        on_disk.binding_for_key(&host_pub, &key_b),
        super::super::trust::InstallationBindingLookup::Known(inst_b_pub),
        "pre-reset generation bump must preserve durable sibling binding on disk"
    );
}

#[tokio::test]
async fn empty_invalidation_preserves_gated_fifth_pin_lock_and_queued_rollback() {
    // Part A: Hold the 5th failed PIN save at test_save_gate, with another trusted device already
    // on disk. Commit that device's installation binding WHILE the PIN save is gated, then run
    // ClosePairingWindow invalidation with NO unconfirmed rows -> binding must NOT supersede the
    // queued 5th PIN save, empty invalidation must wait for it, and reload sees BOTH failed_pins=5,
    // pin_locked=true AND the committed binding.
    let mut relay = Relay::new();
    let store = Arc::new(MemoryStore::default());
    relay.machine.identity.as_mut().unwrap().pin = Some(remote::Secret("012345".into()));
    let host_id = relay.machine.identity.clone().unwrap();
    host_id.save(store.as_ref()).unwrap();
    let host_pub = relay.machine.host_public_key().unwrap();
    let existing_dev = remote::HostKey::generate().unwrap();
    let existing_key = remote::encode_key(&existing_dev.public);
    let existing_inst = remote::HostKey::generate().unwrap();
    let existing_inst_pub = remote::encode_key(&existing_inst.public);
    relay
        .machine
        .trust
        .record_paired_for_host(
            Some(&host_pub),
            &existing_dev.public,
            "Existing Trusted".into(),
            chrono::Utc::now(),
        )
        .unwrap();
    for _ in 0..4 {
        relay.machine.trust.record_failed_pin();
    }
    relay.machine.trust.save(relay.root.path()).unwrap();
    relay.writes.reconcile_on_startup_from_disk(
        relay.machine.identity_generation,
        &host_pub,
        relay.root.path(),
        &mut relay.machine.trust,
    );

    let browser = relay.pair_pin_start(1, "999999").await;
    let pair_reply = relay.frame(1).await;
    let pin_gate = super::super::TestGate::new();
    relay.writes.set_test_save_gate(Some(pin_gate.clone()));
    let (_, finish, _) = browser.finish(&pair_reply, "Wrong PIN Peer").unwrap();
    let (tx, rx) = oneshot::channel();
    let instance = relay.routes.as_ref().unwrap().entries[&1].instance;
    relay.routes.as_mut().unwrap().handle(
        Event::Handshake {
            channel: 1,
            instance,
            frame: finish,
            reply: tx,
        },
        &mut relay.machine,
        &relay.pairing_window,
        relay.root.path(),
        &Clock::default(),
        &relay.events,
    );
    tokio::time::timeout(Duration::from_secs(5), pin_gate.entered())
        .await
        .expect("fifth failed PIN save must pause at test_save_gate");

    // While the 5th failed PIN write is gated, commit the existing trusted device's binding
    // (writing the 4-failure durable snapshot + binding with a higher issue revision).
    let (binding_outcome, binding_receipt) = relay
        .writes
        .learn_installation_binding(
            relay.machine.identity_generation,
            host_pub.clone(),
            existing_key.clone(),
            existing_inst_pub.clone(),
            relay.machine.trust.clone(),
            relay.root.path().to_path_buf(),
        )
        .await
        .unwrap();
    assert_eq!(binding_outcome, LearnOutcome::Inserted);
    let binding_receipt = binding_receipt.expect("binding write must emit receipt");

    // Start ClosePairingWindow invalidation (removed.is_empty()) while 5th failed PIN is gated.
    let writes_inv = relay.writes.clone();
    let machine_trust = relay.machine.trust.clone();
    let inv_root = relay.root.path().to_path_buf();
    let inv_gen = relay.machine.identity_generation;
    let mut inv_machine = Machine::default();
    inv_machine.identity_generation = inv_gen;
    inv_machine.set_identity(relay.machine.identity.clone());
    let inv_task = tokio::spawn(async move {
        writes_inv
            .invalidate_pending(&inv_machine, machine_trust, inv_root, PendingScope::Link)
            .await
    });
    tokio::task::yield_now().await;
    assert!(
        !inv_task.is_finished(),
        "empty invalidation must wait for in-flight dirty 5th PIN save"
    );

    pin_gate.release();
    let (removed, _) = inv_task.await.unwrap().unwrap();
    assert!(removed.is_empty());
    let completion = relay.writes.next().await;
    let pin_receipt_rev = completion.receipt.as_ref().unwrap().revision;
    assert!(
        pin_receipt_rev > binding_receipt.revision,
        "surviving public PIN lock commit must receive a later commit revision than the earlier binding commit"
    );
    relay.writes.complete(
        completion,
        relay.routes.as_mut(),
        &mut relay.machine,
        &relay.pairing_window,
        relay.root.path(),
        &relay.events,
    );
    assert!(matches!(
        rx.await.unwrap(),
        Decision::Reject(Reject::PinLocked)
    ));

    let reloaded = Trust::load(relay.root.path()).unwrap();
    assert_eq!(reloaded.failed_pins, 5);
    assert!(reloaded.pin_locked);
    assert_eq!(
        reloaded.binding_for_key(&host_pub, &existing_key),
        super::super::trust::InstallationBindingLookup::Known(existing_inst_pub),
        "5th failed PIN commit must merge and preserve the earlier binding commit on disk"
    );

    // Part B: Hold a queued rollback save (whose unconfirmed entry was just removed in
    // complete_in_pools) at test_save_gate, commit a sibling device's binding while rollback is
    // gated, then run Shutdown's empty invalidation -> BOTH rollback removal AND sibling binding
    // must survive on reload.
    let mut relay_b = Relay::new();
    let store_b = Arc::new(MemoryStore::default());
    relay_b
        .machine
        .identity
        .as_ref()
        .unwrap()
        .save(store_b.as_ref())
        .unwrap();
    let host_b_pub = relay_b.machine.host_public_key().unwrap();
    let sibling_dev = remote::HostKey::generate().unwrap();
    let sibling_key = remote::encode_key(&sibling_dev.public);
    let sibling_inst = remote::HostKey::generate().unwrap();
    let sibling_inst_pub = remote::encode_key(&sibling_inst.public);
    relay_b
        .machine
        .trust
        .record_paired_for_host(
            Some(&host_b_pub),
            &sibling_dev.public,
            "Sibling Trusted".into(),
            chrono::Utc::now(),
        )
        .unwrap();
    relay_b.machine.trust.save(relay_b.root.path()).unwrap();
    relay_b.writes.reconcile_on_startup_from_disk(
        relay_b.machine.identity_generation,
        &host_b_pub,
        relay_b.root.path(),
        &mut relay_b.machine.trust,
    );
    let completion_b = relay_b.saved_pending_pair(2).await;
    // Bump pairing_generation without removing unconfirmed so complete_in_pools triggers rollback.
    relay_b.machine.pairing_generation += 1;
    let rollback_gate = super::super::TestGate::new();
    relay_b
        .writes
        .set_test_save_gate(Some(rollback_gate.clone()));
    relay_b.writes.complete(
        completion_b,
        relay_b.routes.as_mut(),
        &mut relay_b.machine,
        &relay_b.pairing_window,
        relay_b.root.path(),
        &relay_b.events,
    );
    tokio::time::timeout(Duration::from_secs(5), rollback_gate.entered())
        .await
        .expect("queued rollback save must pause at test_save_gate");

    // Commit sibling binding while rollback is gated.
    let (sib_outcome, _) = relay_b
        .writes
        .learn_installation_binding(
            relay_b.machine.identity_generation,
            host_b_pub.clone(),
            sibling_key.clone(),
            sibling_inst_pub.clone(),
            relay_b.machine.trust.clone(),
            relay_b.root.path().to_path_buf(),
        )
        .await
        .unwrap();
    assert_eq!(sib_outcome, LearnOutcome::Inserted);

    let writes_b = relay_b.writes.clone();
    let trust_b = relay_b.machine.trust.clone();
    let root_b = relay_b.root.path().to_path_buf();
    let mut shutdown_machine = Machine::default();
    shutdown_machine.identity_generation = relay_b.machine.identity_generation;
    shutdown_machine.set_identity(relay_b.machine.identity.clone());
    let shutdown_inv = tokio::spawn(async move {
        writes_b
            .invalidate_pending(&shutdown_machine, trust_b, root_b, PendingScope::All)
            .await
    });
    tokio::task::yield_now().await;
    assert!(
        !shutdown_inv.is_finished(),
        "empty invalidation must wait for queued rollback save"
    );
    rollback_gate.release();
    shutdown_inv.await.unwrap().unwrap();
    let after_rollback = Trust::load(relay_b.root.path()).unwrap();
    assert_eq!(
        after_rollback.devices.len(),
        1,
        "queued rollback must remove the rolled-back pairing even after an intervening binding save"
    );
    assert_eq!(after_rollback.devices[0].public_key, sibling_key);
    assert_eq!(
        after_rollback.binding_for_key(&host_b_pub, &sibling_key),
        super::super::trust::InstallationBindingLookup::Known(sibling_inst_pub),
        "queued rollback commit must merge and preserve the sibling binding commit on disk"
    );
}

#[tokio::test]
async fn installation_proof_host_protocol_cap_invalid_proof_non_advertised_and_drains() {
    // Helper to send one companion JSON message and read the next companion host message.
    async fn send_msg(
        relay: &mut Relay,
        ch: u32,
        browser: &mut Records,
        msg: &companion::ClientMessage,
    ) {
        let bytes = serde_json::to_vec(msg).unwrap();
        browser.queue(bytes).unwrap();
        while let Some(frame) = browser.next_frame().unwrap() {
            relay.feed(ch, &frame);
        }
    }
    async fn recv_msg(relay: &mut Relay, ch: u32, browser: &mut Records) -> companion::HostMessage {
        loop {
            let frame = relay.frame(ch).await;
            if let Some(bytes) = browser.receive(&frame).unwrap() {
                let msg: companion::HostMessage = serde_json::from_slice(&bytes).unwrap();
                browser.handled();
                return msg;
            }
        }
    }

    // 1. Non-advertised host rejects InstallationProof with UnknownRequest without closing channel.
    let mut legacy_relay = Relay::new();
    legacy_relay.routes.as_mut().unwrap().features = crate::companion::FEATURES
        .iter()
        .copied()
        .filter(|f| *f != companion::INSTALLATION_PROOF_FEATURE)
        .collect();
    let host_key = legacy_relay
        .machine
        .identity
        .as_ref()
        .unwrap()
        .host_key()
        .unwrap();
    let client_pair = remote::HostKey::generate().unwrap();
    let client_inst = remote::HostKey::generate().unwrap();
    legacy_relay
        .machine
        .trust
        .record_paired(
            &client_pair.public,
            "Legacy Client".into(),
            chrono::Utc::now(),
        )
        .unwrap();
    legacy_relay.open(1);
    let (bc, first) = BrowserConnect::start(
        NoiseKeys {
            private: &client_pair.private,
            fixed_ephemeral: None,
        },
        &host_key.public,
    )
    .unwrap();
    legacy_relay.feed(1, &first);
    let accept = legacy_relay.frame(1).await;
    let (transport, ctx) = bc.accept_with_context(&accept).unwrap();
    let mut browser = Records::new(transport);
    let welcome = legacy_relay.hello(1, &mut browser).await;
    assert!(
        !welcome["features"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == companion::INSTALLATION_PROOF_FEATURE),
        "legacy host Welcome must not advertise installationProofV1"
    );
    let (_, proof_bytes) = channel::InstallationProofInitiator::start(
        NoiseKeys {
            private: &client_inst.private,
            fixed_ephemeral: None,
        },
        &ctx,
    )
    .unwrap();
    send_msg(
        &mut legacy_relay,
        1,
        &mut browser,
        &companion::ClientMessage::InstallationProof(companion::InstallationProofRequest {
            id: 10,
            proof: companion::ProofBytes(proof_bytes),
        }),
    )
    .await;
    match recv_msg(&mut legacy_relay, 1, &mut browser).await {
        companion::HostMessage::Error(err) => {
            assert_eq!(err.id, Some(10));
            assert_eq!(err.code, companion::ErrorCode::UnknownRequest);
        }
        other => panic!("expected UnknownRequest error, got {other:?}"),
    }
    // Channel stays open: Ping still works.
    send_msg(
        &mut legacy_relay,
        1,
        &mut browser,
        &companion::ClientMessage::Ping(companion::PingRequest { id: 11 }),
    )
    .await;
    assert!(matches!(
        recv_msg(&mut legacy_relay, 1, &mut browser).await,
        companion::HostMessage::Pong(p) if p.id == 11
    ));

    // 2. Capable host: invalid proof returns correlated BadRequest without closing channel or
    //    incrementing failed_pins; older phone peer works with no proof; valid proof waits on
    //    durable save while ordinary Ping proceeds concurrently; second proof returns Failed!
    let mut relay = Relay::new();
    let host_key = relay.machine.identity.as_ref().unwrap().host_key().unwrap();
    let host_pub = remote::encode_key(&host_key.public);
    let pair_a = remote::HostKey::generate().unwrap();
    let pair_a_pub = remote::encode_key(&pair_a.public);
    let inst_a = remote::HostKey::generate().unwrap();
    let inst_a_pub = remote::encode_key(&inst_a.public);
    let phone_pair = remote::HostKey::generate().unwrap();
    relay
        .machine
        .trust
        .record_paired_for_host(
            Some(&host_pub),
            &pair_a.public,
            "Desktop A".into(),
            chrono::Utc::now(),
        )
        .unwrap();
    relay
        .machine
        .trust
        .record_paired_for_host(
            Some(&host_pub),
            &phone_pair.public,
            "Old iPhone".into(),
            chrono::Utc::now(),
        )
        .unwrap();
    relay.machine.trust.save(relay.root.path()).unwrap();
    relay.writes.reconcile_on_startup_from_disk(
        relay.machine.identity_generation,
        &host_pub,
        relay.root.path(),
        &mut relay.machine.trust,
    );

    // 2a. Older phone peer connects and never sends proof -> works cleanly.
    relay.open(2);
    let (bc_phone, first_phone) = BrowserConnect::start(
        NoiseKeys {
            private: &phone_pair.private,
            fixed_ephemeral: None,
        },
        &host_key.public,
    )
    .unwrap();
    relay.feed(2, &first_phone);
    let accept_phone = relay.frame(2).await;
    let mut phone_browser = Records::new(bc_phone.accept(&accept_phone).unwrap());
    let _ = relay.hello_as(2, &mut phone_browser, "ios").await;
    send_msg(
        &mut relay,
        2,
        &mut phone_browser,
        &companion::ClientMessage::Ping(companion::PingRequest { id: 20 }),
    )
    .await;
    assert!(matches!(
        recv_msg(&mut relay, 2, &mut phone_browser).await,
        companion::HostMessage::Pong(p) if p.id == 20
    ));
    assert_eq!(
        relay
            .machine
            .trust
            .devices
            .iter()
            .find(|d| d.name == "Old iPhone")
            .unwrap()
            .kind,
        remote::DeviceKind::Phone
    );
    assert_eq!(
        Trust::load(relay.root.path())
            .unwrap()
            .binding_for_key(&host_pub, &remote::encode_key(&phone_pair.public)),
        super::super::trust::InstallationBindingLookup::Unknown
    );

    // 2b. Invalid proof on channel 3 -> BadRequest, channel stays open, failed_pins stays 0.
    relay.open(3);
    let (bc3, first3) = BrowserConnect::start(
        NoiseKeys {
            private: &pair_a.private,
            fixed_ephemeral: None,
        },
        &host_key.public,
    )
    .unwrap();
    relay.feed(3, &first3);
    let accept3 = relay.frame(3).await;
    let (t3, mut wrong_ctx) = bc3.accept_with_context(&accept3).unwrap();
    let mut b3 = Records::new(t3);
    let _ = relay.hello(3, &mut b3).await;
    wrong_ctx.handshake_hash[0] ^= 0xff;
    let (_, bad_proof) = channel::InstallationProofInitiator::start(
        NoiseKeys {
            private: &inst_a.private,
            fixed_ephemeral: None,
        },
        &wrong_ctx,
    )
    .unwrap();
    send_msg(
        &mut relay,
        3,
        &mut b3,
        &companion::ClientMessage::InstallationProof(companion::InstallationProofRequest {
            id: 30,
            proof: companion::ProofBytes(bad_proof),
        }),
    )
    .await;
    match recv_msg(&mut relay, 3, &mut b3).await {
        companion::HostMessage::Error(err) => {
            assert_eq!(err.id, Some(30));
            assert_eq!(err.code, companion::ErrorCode::BadRequest);
        }
        other => panic!("expected correlated BadRequest error, got {other:?}"),
    }
    assert_eq!(relay.machine.trust.failed_pins, 0);
    // Channel stays open after invalid proof: Ping succeeds!
    send_msg(
        &mut relay,
        3,
        &mut b3,
        &companion::ClientMessage::Ping(companion::PingRequest { id: 31 }),
    )
    .await;
    assert!(matches!(
        recv_msg(&mut relay, 3, &mut b3).await,
        companion::HostMessage::Pong(p) if p.id == 31
    ));

    // 2c. Valid proof on channel 4: gate disk write to prove ordinary traffic proceeds while
    //     proof persistence is in flight AND reply arrives ONLY AFTER durable write; then a
    //     second InstallationProof on the same channel returns correlated Failed!
    relay.open(4);
    let (bc4, first4) = BrowserConnect::start(
        NoiseKeys {
            private: &pair_a.private,
            fixed_ephemeral: None,
        },
        &host_key.public,
    )
    .unwrap();
    relay.feed(4, &first4);
    let accept4 = relay.frame(4).await;
    let (t4, ctx4) = bc4.accept_with_context(&accept4).unwrap();
    let mut b4 = Records::new(t4);
    let _ = relay.hello(4, &mut b4).await;
    // Drain ALL prior Event::Authenticated metadata saves before arming the save gate for proof
    // so an earlier metadata write cannot steal the shared gate.
    tokio::time::timeout(Duration::from_secs(5), relay.writes.wait_idle())
        .await
        .expect("all prior authenticated last_seen saves must settle before arming proof gate");

    struct ReleaseGateOnDrop(Arc<super::super::TestGate>);
    impl Drop for ReleaseGateOnDrop {
        fn drop(&mut self) {
            self.0.release();
        }
    }
    let save_gate = super::super::TestGate::new();
    let _gate_guard = ReleaseGateOnDrop(save_gate.clone());
    relay.writes.set_test_save_gate(Some(save_gate.clone()));
    let (initiator4, proof4) = channel::InstallationProofInitiator::start(
        NoiseKeys {
            private: &inst_a.private,
            fixed_ephemeral: None,
        },
        &ctx4,
    )
    .unwrap();
    send_msg(
        &mut relay,
        4,
        &mut b4,
        &companion::ClientMessage::InstallationProof(companion::InstallationProofRequest {
            id: 40,
            proof: companion::ProofBytes(proof4),
        }),
    )
    .await;
    // Send Ping while proof save is gated; drive relay until save_gate is entered AND Pong returns!
    send_msg(
        &mut relay,
        4,
        &mut b4,
        &companion::ClientMessage::Ping(companion::PingRequest { id: 41 }),
    )
    .await;
    let mut got_pong = false;
    let mut gate_entered = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !(got_pong && gate_entered) {
        let writes = relay.writes.clone();
        let routes = relay.routes.as_mut().unwrap();
        let gate_fut = async {
            if !gate_entered {
                save_gate.entered().await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => {
                panic!(
                    "timed out waiting for Pong ({got_pong}) and save_gate ({gate_entered})"
                );
            }
            _ = gate_fut => {
                gate_entered = true;
            }
            event = routes.next() => {
                if let Some(Message::Binary(bytes)) = routes.handle(
                    event,
                    &mut relay.machine,
                    &relay.pairing_window,
                    relay.root.path(),
                    &Clock::default(),
                    &relay.events,
                ) {
                    let (ch, frame) = channel::unwrap(&bytes).unwrap();
                    assert_eq!(ch, 4);
                    if let Some(plain) = b4.receive(frame).unwrap() {
                        let msg: companion::HostMessage = serde_json::from_slice(&plain).unwrap();
                        b4.handled();
                        match msg {
                            companion::HostMessage::Pong(p) if p.id == 41 => got_pong = true,
                            companion::HostMessage::Result(r) if r.id == 40 => {
                                panic!("proof Result must NEVER arrive before durable disk save!")
                            }
                            other => panic!("unexpected message while proof save gated: {other:?}"),
                        }
                    }
                }
            }
            completion = writes.next() => {
                writes.complete(
                    completion,
                    Some(routes),
                    &mut relay.machine,
                    &relay.pairing_window,
                    relay.root.path(),
                    &relay.events,
                );
            }
        }
    }
    // Still NOT on disk while gated.
    assert_eq!(
        Trust::load(relay.root.path())
            .unwrap()
            .binding_for_key(&host_pub, &pair_a_pub),
        super::super::trust::InstallationBindingLookup::Unknown
    );
    save_gate.release();
    match recv_msg(&mut relay, 4, &mut b4).await {
        companion::HostMessage::Result(res) => {
            assert_eq!(res.id, 40);
            let parsed = companion::InstallationProofResult::decode_value(&res.result).unwrap();
            initiator4.finish(&parsed.reply.0).unwrap();
        }
        other => panic!("expected proof Result after durable save, got {other:?}"),
    }
    assert_eq!(
        Trust::load(relay.root.path())
            .unwrap()
            .binding_for_key(&host_pub, &pair_a_pub),
        super::super::trust::InstallationBindingLookup::Known(inst_a_pub.clone())
    );

    // Duplicate InstallationProof on the SAME channel must be rejected with Failed without closing.
    let (_, proof4_dup) = channel::InstallationProofInitiator::start(
        NoiseKeys {
            private: &inst_a.private,
            fixed_ephemeral: None,
        },
        &ctx4,
    )
    .unwrap();
    send_msg(
        &mut relay,
        4,
        &mut b4,
        &companion::ClientMessage::InstallationProof(companion::InstallationProofRequest {
            id: 42,
            proof: companion::ProofBytes(proof4_dup),
        }),
    )
    .await;
    match recv_msg(&mut relay, 4, &mut b4).await {
        companion::HostMessage::Error(err) => {
            assert_eq!(err.id, Some(42));
            assert_eq!(err.code, companion::ErrorCode::Failed);
        }
        other => panic!("expected Failed on duplicate proof, got {other:?}"),
    }
    // Channel still open after duplicate proof rejection.
    send_msg(
        &mut relay,
        4,
        &mut b4,
        &companion::ClientMessage::Ping(companion::PingRequest { id: 43 }),
    )
    .await;
    assert!(matches!(
        recv_msg(&mut relay, 4, &mut b4).await,
        companion::HostMessage::Pong(p) if p.id == 43
    ));
}

#[tokio::test]
async fn installation_proof_sync_evidence_on_immediate_revoke_saturated_slots_sibling_coverage_and_cancel_gate(
) {
    struct ReleaseGateOnDrop(Arc<super::super::TestGate>);
    impl Drop for ReleaseGateOnDrop {
        fn drop(&mut self) {
            self.0.release();
        }
    }

    async fn send_msg(
        relay: &mut Relay,
        ch: u32,
        browser: &mut Records,
        msg: &companion::ClientMessage,
    ) {
        browser.queue(serde_json::to_vec(msg).unwrap()).unwrap();
        while let Some(frame) = browser.next_frame().unwrap() {
            relay.feed(ch, &frame);
        }
    }

    async fn recv_msg(relay: &mut Relay, ch: u32, browser: &mut Records) -> companion::HostMessage {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let frame = tokio::time::timeout_at(deadline, relay.frame(ch))
                .await
                .expect("timed out waiting for host companion message");
            if let Some(plain) = browser.receive(&frame).unwrap() {
                browser.handled();
                return serde_json::from_slice(&plain).unwrap();
            }
        }
    }

    let mut relay = Relay::new();
    let host_key = relay.machine.identity.as_ref().unwrap().host_key().unwrap();
    let host_pub = remote::encode_key(&host_key.public);

    let pair_sat = remote::HostKey::generate().unwrap();
    let inst_sat = remote::HostKey::generate().unwrap();
    let pair_sat_pub = remote::encode_key(&pair_sat.public);
    let inst_sat_pub = remote::encode_key(&inst_sat.public);

    let pair_imm = remote::HostKey::generate().unwrap();
    let inst_imm = remote::HostKey::generate().unwrap();
    let pair_imm_pub = remote::encode_key(&pair_imm.public);
    let inst_imm_pub = remote::encode_key(&inst_imm.public);

    let pair_sib_rev = remote::HostKey::generate().unwrap();
    let inst_sib_rev = remote::HostKey::generate().unwrap();
    let pair_sib_rev_pub = remote::encode_key(&pair_sib_rev.public);
    let inst_sib_rev_pub = remote::encode_key(&inst_sib_rev.public);

    let pair_sib_learn = remote::HostKey::generate().unwrap();
    let inst_sib_learn = remote::HostKey::generate().unwrap();
    let pair_sib_learn_pub = remote::encode_key(&pair_sib_learn.public);
    let inst_sib_learn_pub = remote::encode_key(&inst_sib_learn.public);

    let pair_cancel = remote::HostKey::generate().unwrap();
    let inst_cancel = remote::HostKey::generate().unwrap();
    let pair_cancel_pub = remote::encode_key(&pair_cancel.public);
    let inst_cancel_pub = remote::encode_key(&inst_cancel.public);

    for (key, name) in [
        (&pair_sat, "Saturated Peer"),
        (&pair_imm, "Immediate Revoke Peer"),
        (&pair_sib_rev, "Sibling Revoke Peer"),
        (&pair_sib_learn, "Sibling Learn Peer"),
        (&pair_cancel, "Cancelled Proof Peer"),
    ] {
        relay
            .machine
            .trust
            .record_paired_for_host(
                Some(&host_pub),
                &key.public,
                name.into(),
                chrono::Utc::now(),
            )
            .unwrap();
    }
    relay.machine.trust.save(relay.root.path()).unwrap();
    relay.writes.reconcile_on_startup_from_disk(
        relay.machine.identity_generation,
        &host_pub,
        relay.root.path(),
        &mut relay.machine.trust,
    );

    // 1A-i. Saturated writer slots: proof fails with "busy", yet verified evidence was recorded
    //       synchronously so an immediate Revoke still blocks the installation durably across restart!
    relay.open(1);
    let (bc1, first1) = BrowserConnect::start(
        NoiseKeys {
            private: &pair_sat.private,
            fixed_ephemeral: None,
        },
        &host_key.public,
    )
    .unwrap();
    relay.feed(1, &first1);
    let accept1 = relay.frame(1).await;
    let (t1, ctx1) = bc1.accept_with_context(&accept1).unwrap();
    let mut b1 = Records::new(t1);
    let _ = relay.hello(1, &mut b1).await;
    relay.writes.wait_idle().await;

    let held_permits = tokio::time::timeout(
        Duration::from_secs(5),
        relay.writes.slots.clone().acquire_many_owned(16),
    )
    .await
    .expect("timed out acquiring all 16 trust writer slots")
    .expect("trust writer semaphore must remain open");
    let (_, proof_sat) = channel::InstallationProofInitiator::start(
        NoiseKeys {
            private: &inst_sat.private,
            fixed_ephemeral: None,
        },
        &ctx1,
    )
    .unwrap();
    send_msg(
        &mut relay,
        1,
        &mut b1,
        &companion::ClientMessage::InstallationProof(companion::InstallationProofRequest {
            id: 101,
            proof: companion::ProofBytes(proof_sat),
        }),
    )
    .await;
    match recv_msg(&mut relay, 1, &mut b1).await {
        companion::HostMessage::Error(err) => {
            assert_eq!(err.id, Some(101));
            assert_eq!(err.code, companion::ErrorCode::Failed);
        }
        other => panic!("expected busy error when writer slots saturated, got {other:?}"),
    }
    drop(held_permits);
    // Evidence was captured synchronously before slot check -> Revoke blocks inst_sat durably!
    assert_eq!(
        relay.writes.known_binding(&host_pub, &pair_sat_pub),
        Some(inst_sat_pub.clone())
    );
    relay.writes.register_pending_revoke(
        relay.machine.identity_generation,
        host_pub.clone(),
        pair_sat_pub.clone(),
        remote::fingerprint(&pair_sat.public),
        None,
    );
    let (rev_rec_sat, cov_sat) = relay
        .writes
        .commit_pending_revoke(
            relay.machine.identity_generation,
            host_pub.clone(),
            pair_sat_pub.clone(),
            relay.machine.trust.clone(),
            relay.root.path().to_path_buf(),
        )
        .await
        .unwrap();
    assert!(
        cov_sat.installation_blocked,
        "Revoke after saturated proof must block the verified installation"
    );
    relay
        .writes
        .reconcile_receipt(&rev_rec_sat, &mut relay.machine);

    // 1A-ii. Immediate same-turn Revoke right after Channels::handle verifies Event::InstallationProof,
    //        BEFORE the spawned task ever gets a chance to poll!
    relay.open(2);
    let (bc2, first2) = BrowserConnect::start(
        NoiseKeys {
            private: &pair_imm.private,
            fixed_ephemeral: None,
        },
        &host_key.public,
    )
    .unwrap();
    relay.feed(2, &first2);
    let accept2 = relay.frame(2).await;
    let (t2, ctx2) = bc2.accept_with_context(&accept2).unwrap();
    let mut b2 = Records::new(t2);
    let _ = relay.hello(2, &mut b2).await;
    relay.writes.wait_idle().await;

    let (_, proof_imm) = channel::InstallationProofInitiator::start(
        NoiseKeys {
            private: &inst_imm.private,
            fixed_ephemeral: None,
        },
        &ctx2,
    )
    .unwrap();
    let (imm_reply_tx, imm_reply_rx) = oneshot::channel();
    let imm_cancel = CancellationToken::new();
    let routes = relay.routes.as_mut().unwrap();
    let ch2_instance = routes.entries.get(&2).unwrap().instance;
    routes.handle(
        Event::InstallationProof {
            channel: 2,
            instance: ch2_instance,
            context: ctx2,
            proof: proof_imm,
            cancel: imm_cancel,
            deadline: std::time::Instant::now() + HOST_INSTALLATION_PROOF_DEADLINE,
            reply: imm_reply_tx,
        },
        &mut relay.machine,
        &relay.pairing_window,
        relay.root.path(),
        &Clock::default(),
        &relay.events,
    );
    // SAME TURN (no `.await` yield before register_pending_revoke!):
    relay.writes.register_pending_revoke(
        relay.machine.identity_generation,
        host_pub.clone(),
        pair_imm_pub.clone(),
        remote::fingerprint(&pair_imm.public),
        None,
    );
    // Spawned proof task must now fail with KeyRevoked, while commit_pending_revoke blocks inst_imm!
    assert!(imm_reply_rx.await.unwrap().is_err());
    let (rev_rec_imm, cov_imm) = relay
        .writes
        .commit_pending_revoke(
            relay.machine.identity_generation,
            host_pub.clone(),
            pair_imm_pub.clone(),
            relay.machine.trust.clone(),
            relay.root.path().to_path_buf(),
        )
        .await
        .unwrap();
    assert!(
        cov_imm.installation_blocked,
        "immediate same-turn Revoke must block the synchronously recorded verified installation"
    );
    relay
        .writes
        .reconcile_receipt(&rev_rec_imm, &mut relay.machine);

    // Verify both installation blocks survive a full TrustWrites restart from disk.
    let mut restarted_trust = Trust::load(relay.root.path()).unwrap();
    let restarted_writes = Arc::new(TrustWrites::default());
    restarted_writes.reconcile_on_startup_from_disk(
        relay.machine.identity_generation,
        &host_pub,
        relay.root.path(),
        &mut restarted_trust,
    );
    assert_eq!(
        restarted_writes.check_installation_admission(&host_pub, &inst_sat_pub, &restarted_trust),
        InstallationAdmissionCheck::Blocked
    );
    assert_eq!(
        restarted_writes.check_installation_admission(&host_pub, &inst_imm_pub, &restarted_trust),
        InstallationAdmissionCheck::Blocked
    );

    // 1B. Concurrent sibling binding save commits and pops pending revoke first -> target
    //     commit_pending_revoke still resolves exact durable `installation_blocked == true`!
    relay
        .writes
        .record_in_memory_binding(&host_pub, &pair_sib_rev_pub, &inst_sib_rev_pub)
        .unwrap();
    relay.writes.register_pending_revoke(
        relay.machine.identity_generation,
        host_pub.clone(),
        pair_sib_rev_pub.clone(),
        remote::fingerprint(&pair_sib_rev.public),
        Some(inst_sib_rev_pub.clone()),
    );
    let (sib_outcome, sib_receipt) = relay
        .writes
        .learn_installation_binding(
            relay.machine.identity_generation,
            host_pub.clone(),
            pair_sib_learn_pub.clone(),
            inst_sib_learn_pub.clone(),
            relay.machine.trust.clone(),
            relay.root.path().to_path_buf(),
        )
        .await
        .unwrap();
    assert_eq!(sib_outcome, LearnOutcome::Inserted);
    let sib_receipt = sib_receipt.expect("sibling binding write must commit to disk");
    // Pending revoke for pair_sib_rev was ALREADY committed & popped by the sibling binding save!
    // Arming a save failure proves commit_pending_revoke returns the exact durable receipt and
    // coverage without attempting a redundant disk replacement.
    relay.writes.set_fail_next_save(true);
    let (sib_rev_receipt, sib_cov) = relay
        .writes
        .commit_pending_revoke(
            relay.machine.identity_generation,
            host_pub.clone(),
            pair_sib_rev_pub.clone(),
            relay.machine.trust.clone(),
            relay.root.path().to_path_buf(),
        )
        .await
        .unwrap();
    assert!(
        relay.writes.fail_next_save.load(Ordering::Acquire),
        "already-durable revoke must not attempt a second disk save"
    );
    relay.writes.set_fail_next_save(false);
    assert_eq!(sib_rev_receipt.revision, sib_receipt.revision);
    assert!(
        sib_cov.installation_blocked,
        "commit_pending_revoke must resolve exact durable coverage even when a sibling save committed it first"
    );
    relay
        .writes
        .reconcile_receipt(&sib_rev_receipt, &mut relay.machine);

    // 2A. Host proof cancellation: gate proof before `saved` lock, close channel before releasing
    //     gate -> must NOT write or publish durable binding, while keeping evidence for Revoke
    //     and allowing clean retry on a new channel!
    relay.open(5);
    let (bc5, first5) = BrowserConnect::start(
        NoiseKeys {
            private: &pair_cancel.private,
            fixed_ephemeral: None,
        },
        &host_key.public,
    )
    .unwrap();
    relay.feed(5, &first5);
    let accept5 = relay.frame(5).await;
    let (t5, ctx5) = bc5.accept_with_context(&accept5).unwrap();
    let mut b5 = Records::new(t5);
    let _ = relay.hello(5, &mut b5).await;
    relay.writes.wait_idle().await;

    let cancel_gate = super::super::TestGate::new();
    let _cancel_gate_guard = ReleaseGateOnDrop(cancel_gate.clone());
    relay.writes.set_test_save_gate(Some(cancel_gate.clone()));
    let (_, proof_cancel) = channel::InstallationProofInitiator::start(
        NoiseKeys {
            private: &inst_cancel.private,
            fixed_ephemeral: None,
        },
        &ctx5,
    )
    .unwrap();
    send_msg(
        &mut relay,
        5,
        &mut b5,
        &companion::ClientMessage::InstallationProof(companion::InstallationProofRequest {
            id: 501,
            proof: companion::ProofBytes(proof_cancel),
        }),
    )
    .await;
    // Drive relay until the proof save hits cancel_gate.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let routes = relay.routes.as_mut().unwrap();
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => {
                panic!("timed out waiting for cancelled proof to enter save gate");
            }
            _ = cancel_gate.entered() => break,
            event = routes.next() => {
                let _ = routes.handle(
                    event,
                    &mut relay.machine,
                    &relay.pairing_window,
                    relay.root.path(),
                    &Clock::default(),
                    &relay.events,
                );
            }
        }
    }
    // Close channel 5 BEFORE releasing cancel_gate!
    relay.routes.as_mut().unwrap().closed(5);
    cancel_gate.release();
    relay.writes.wait_idle().await;

    assert_eq!(
        Trust::load(relay.root.path())
            .unwrap()
            .binding_for_key(&host_pub, &pair_cancel_pub),
        super::super::trust::InstallationBindingLookup::Unknown,
        "proof cancelled by channel close must NOT persist binding to disk"
    );
    assert!(
        !relay
            .writes
            .durable_bindings_for_host(&host_pub)
            .contains_key(&pair_cancel_pub),
        "proof cancelled by channel close must NOT publish durable binding"
    );
    assert_eq!(
        relay.writes.known_binding(&host_pub, &pair_cancel_pub),
        Some(inst_cancel_pub.clone()),
        "verified evidence must remain available in memory for concurrent Revoke"
    );

    // Clean retry on a fresh channel 6 succeeds and persists durably!
    relay.open(6);
    let (bc6, first6) = BrowserConnect::start(
        NoiseKeys {
            private: &pair_cancel.private,
            fixed_ephemeral: None,
        },
        &host_key.public,
    )
    .unwrap();
    relay.feed(6, &first6);
    let accept6 = relay.frame(6).await;
    let (t6, ctx6) = bc6.accept_with_context(&accept6).unwrap();
    let mut b6 = Records::new(t6);
    let _ = relay.hello(6, &mut b6).await;
    relay.writes.wait_idle().await;
    let (init6, proof6) = channel::InstallationProofInitiator::start(
        NoiseKeys {
            private: &inst_cancel.private,
            fixed_ephemeral: None,
        },
        &ctx6,
    )
    .unwrap();
    send_msg(
        &mut relay,
        6,
        &mut b6,
        &companion::ClientMessage::InstallationProof(companion::InstallationProofRequest {
            id: 601,
            proof: companion::ProofBytes(proof6),
        }),
    )
    .await;
    match recv_msg(&mut relay, 6, &mut b6).await {
        companion::HostMessage::Result(res) => {
            assert_eq!(res.id, 601);
            let parsed = companion::InstallationProofResult::decode_value(&res.result).unwrap();
            init6.finish(&parsed.reply.0).unwrap();
        }
        other => panic!("expected clean retry proof Result on channel 6, got {other:?}"),
    }
    assert_eq!(
        Trust::load(relay.root.path())
            .unwrap()
            .binding_for_key(&host_pub, &pair_cancel_pub),
        super::super::trust::InstallationBindingLookup::Known(inst_cancel_pub)
    );
}

struct MockSocketTailscaleProvider {
    local: std::sync::Mutex<
        Result<
            super::super::tailscale::VerifiedLocalTailscale,
            super::super::tailscale::TailscaleIdentityUnavailable,
        >,
    >,
    peer: std::sync::Mutex<
        Result<
            super::super::tailscale::VerifiedPeerNode,
            super::super::tailscale::PeerVerificationError,
        >,
    >,
    tunnel_errors_by_ip:
        std::sync::Mutex<HashMap<std::net::IpAddr, super::super::tailscale::TunnelProofError>>,
    tunnel_if_index_by_ip: std::sync::Mutex<HashMap<std::net::IpAddr, u32>>,
    verify_tunnel_calls: std::sync::Mutex<Vec<std::net::IpAddr>>,
}

impl MockSocketTailscaleProvider {
    fn same_owner(host_node_id: &str, client_node_id: &str) -> Self {
        Self {
            local: std::sync::Mutex::new(Ok(super::super::tailscale::VerifiedLocalTailscale {
                scope: super::super::tailscale::TailscaleOwnerScope {
                    profile_id: "prof-host".into(),
                    control_authority: super::super::tailscale::DEFAULT_CONTROL_AUTHORITY.into(),
                    tailnet_stable_id: "T-socket-1".into(),
                    owner_user_id: 42,
                    self_node_id: host_node_id.into(),
                },
                owner_login: "owner@example.com".into(),
                owner_display_name: "Owner".into(),
                magic_dns_name: "host.tail1a2b.ts.net".into(),
                magic_dns_suffix: "tail1a2b.ts.net".into(),
                tailscale_ips: vec!["100.64.0.10".parse().unwrap()],
                tailscale_version: "1.106.4".into(),
                profile_source: super::super::tailscale::ProfileVerificationSource::CurrentProfile,
            })),
            peer: std::sync::Mutex::new(Ok(super::super::tailscale::VerifiedPeerNode {
                stable_node_id: client_node_id.into(),
                owner_user_id: 42,
                canonical_dns_name: "client.tail1a2b.ts.net".into(),
                node_ips: vec!["100.64.0.20".parse().unwrap()],
            })),
            tunnel_errors_by_ip: std::sync::Mutex::new(HashMap::new()),
            tunnel_if_index_by_ip: std::sync::Mutex::new(HashMap::new()),
            verify_tunnel_calls: std::sync::Mutex::new(Vec::new()),
        }
    }
}

impl super::super::tailscale::TailscaleProvider for MockSocketTailscaleProvider {
    fn probe_local_identity<'a>(
        &'a self,
        cancel: &'a tokio_util::sync::CancellationToken,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<
            super::super::tailscale::VerifiedLocalTailscale,
            super::super::tailscale::TailscaleIdentityUnavailable,
        >,
    > {
        let res = self.local.lock().unwrap().clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(
                    super::super::tailscale::TailscaleIdentityUnavailable::VerificationUnavailable,
                );
            }
            res
        })
    }

    fn verify_peer_endpoint<'a>(
        &'a self,
        _local: &'a super::super::tailscale::VerifiedLocalTailscale,
        _local_addr: std::net::SocketAddr,
        _peer_addr: std::net::SocketAddr,
        cancel: &'a tokio_util::sync::CancellationToken,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<
            super::super::tailscale::VerifiedPeerNode,
            super::super::tailscale::PeerVerificationError,
        >,
    > {
        let res = self.peer.lock().unwrap().clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(super::super::tailscale::PeerVerificationError::Unavailable);
            }
            res
        })
    }

    fn verify_peer_ip<'a>(
        &'a self,
        _local: &'a super::super::tailscale::VerifiedLocalTailscale,
        _peer_ip: std::net::IpAddr,
        cancel: &'a tokio_util::sync::CancellationToken,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<
            super::super::tailscale::VerifiedPeerNode,
            super::super::tailscale::PeerVerificationError,
        >,
    > {
        let res = self.peer.lock().unwrap().clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(super::super::tailscale::PeerVerificationError::Unavailable);
            }
            res
        })
    }

    fn lookup_dns_absolute<'a>(
        &'a self,
        _fqdn: &'a str,
        _port: u16,
        _cancel: &'a tokio_util::sync::CancellationToken,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<Vec<std::net::IpAddr>, super::super::tailscale::ResolveError>,
    > {
        Box::pin(async { Ok(vec!["100.64.0.20".parse().unwrap()]) })
    }

    fn verify_tunnel_for_ip(
        &self,
        local_ip: std::net::IpAddr,
    ) -> Result<super::super::tailscale::TunnelBinding, super::super::tailscale::TunnelProofError>
    {
        self.verify_tunnel_calls.lock().unwrap().push(local_ip);
        if let Some(err) = self.tunnel_errors_by_ip.lock().unwrap().get(&local_ip) {
            return Err(*err);
        }
        let if_index = self
            .tunnel_if_index_by_ip
            .lock()
            .unwrap()
            .get(&local_ip)
            .copied()
            .unwrap_or(4);
        Ok(super::super::tailscale::TunnelBinding {
            interface: "utun4".into(),
            if_index,
            local_ip,
        })
    }
}

async fn make_loopback_direct_pair(
    route: remote::RouteKind,
    tunnel_verified: bool,
    binding_generation: u64,
) -> (
    super::super::direct_listener::AcceptedDirect,
    tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    tokio_util::sync::CancellationToken,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let client_task = tokio::spawn(async move {
        let req = tokio_tungstenite::tungstenite::http::Request::builder()
            .uri(format!("ws://{addr}/runner/v1/channel"))
            .header("Host", addr.to_string())
            .header("Connection", "Upgrade")
            .header("Upgrade", "websocket")
            .header("Sec-WebSocket-Version", "13")
            .header(
                "Sec-WebSocket-Key",
                tokio_tungstenite::tungstenite::handshake::client::generate_key(),
            )
            .body(())
            .unwrap();
        let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
        tokio_tungstenite::client_async(req, tcp).await.unwrap().0
    });
    let (tcp, peer_addr) = listener.accept().await.unwrap();
    let local_addr = tcp.local_addr().unwrap();
    let boxed: Box<dyn super::super::transport::Connection> = Box::new(tcp);
    let server_ws = tokio_tungstenite::accept_async(boxed).await.unwrap();
    let client_ws = client_task.await.unwrap();

    let limiter = Arc::new(super::super::direct_listener::IpLimiter::default());
    let (open_guard, handshake_guard) = limiter.try_acquire(peer_addr.ip()).unwrap();
    let binding_cancel = tokio_util::sync::CancellationToken::new();
    let accepted = super::super::direct_listener::AcceptedDirect {
        stream: server_ws,
        route,
        socket_meta: super::super::direct_listener::DirectSocketMeta {
            local_addr: std::net::SocketAddr::new(
                if route == remote::RouteKind::Tailscale {
                    "100.64.0.10".parse().unwrap()
                } else {
                    local_addr.ip()
                },
                local_addr.port(),
            ),
            peer_addr: std::net::SocketAddr::new(
                if route == remote::RouteKind::Tailscale {
                    "100.64.0.20".parse().unwrap()
                } else {
                    peer_addr.ip()
                },
                peer_addr.port(),
            ),
            tunnel_interface: (route == remote::RouteKind::Tailscale).then(|| "utun4".into()),
            tunnel_if_index: (route == remote::RouteKind::Tailscale && tunnel_verified)
                .then_some(4),
            tunnel_verified,
            binding_generation,
        },
        deadline: tokio::time::Instant::now() + Duration::from_secs(10),
        binding_cancel: binding_cancel.clone(),
        open_guard,
        handshake_guard,
    };
    (accepted, client_ws, binding_cancel)
}

async fn pump_relay_until<F, T>(relay: &mut Relay, client_fut: F) -> T
where
    F: std::future::Future<Output = T>,
{
    tokio::pin!(client_fut);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let writes = relay.writes.clone();
        let routes = relay.routes.as_mut().unwrap();
        tokio::select! {
            biased;
            res = &mut client_fut => return res,
            event = routes.next() => {
                let _ = routes.handle(
                    event,
                    &mut relay.machine,
                    &relay.pairing_window,
                    relay.root.path(),
                    &Clock::default(),
                    &relay.events,
                );
                routes.sync(&mut relay.machine);
            }
            completion = writes.next() => {
                writes.complete(
                    completion,
                    Some(routes),
                    &mut relay.machine,
                    &relay.pairing_window,
                    relay.root.path(),
                    &relay.events,
                );
                routes.sync(&mut relay.machine);
            }
            _ = tokio::time::sleep_until(deadline) => {
                panic!("timed out pumping relay while awaiting socket operation");
            }
        }
    }
}

async fn ws_send_bin(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    bytes: Vec<u8>,
) {
    use futures_util::SinkExt;
    ws.send(tokio_tungstenite::tungstenite::Message::Binary(
        bytes.into(),
    ))
    .await
    .unwrap();
}

async fn ws_recv_bin(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
) -> Option<Vec<u8>> {
    use futures_util::StreamExt;
    loop {
        match ws.next().await? {
            Ok(tokio_tungstenite::tungstenite::Message::Binary(b)) => return Some(b.to_vec()),
            Ok(tokio_tungstenite::tungstenite::Message::Ping(_))
            | Ok(tokio_tungstenite::tungstenite::Message::Pong(_)) => continue,
            _ => return None,
        }
    }
}

#[tokio::test]
async fn magicdns_socket_protocol_isolation_preview_confirm_proof_and_denials() {
    let mut relay = Relay::new();
    let provider = Arc::new(MockSocketTailscaleProvider::same_owner("nHost01", "nCli01"));
    let ts_gen = Arc::new(AtomicU64::new(1));
    relay
        .writes
        .set_tailscale_binding_generation(ts_gen.clone());
    relay
        .writes
        .set_tailscale_listeners_verified(Arc::new(std::sync::atomic::AtomicBool::new(true)));
    relay
        .routes
        .as_mut()
        .unwrap()
        .set_tailscale_provider(provider.clone());

    let host_key = relay.machine.identity.as_ref().unwrap().host_key().unwrap();
    let host_pub = remote::encode_key(&host_key.public);
    let scope = provider
        .local
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .scope
        .clone();
    relay
        .writes
        .set_host_identity(relay.machine.identity_generation, &host_pub);
    let policy_gen = relay.machine.advance_tailscale_policy_generation();
    relay.writes.sync_tailscale_policy_generation(policy_gen);

    let preview_prologue = |client_node: &str| channel::TailscalePairPrologue {
        operation: channel::TailscalePairOp::Preview,
        tailnet_stable_id: "T-socket-1".into(),
        host_node_id: "nHost01".into(),
        client_node_id: client_node.into(),
        owner_user_id: 42,
    };
    let confirm_prologue = |client_node: &str| channel::TailscalePairPrologue {
        operation: channel::TailscalePairOp::Confirm,
        tailnet_stable_id: "T-socket-1".into(),
        host_node_id: "nHost01".into(),
        client_node_id: client_node.into(),
        owner_user_id: 42,
    };

    // 1. Wrong listener (LAN) and unverified Tailscale listener both return generic BadHandshake.
    for (route, verified) in [
        (remote::RouteKind::Lan, false),
        (remote::RouteKind::Tailscale, false),
    ] {
        let (accepted, mut ws, _bc) = make_loopback_direct_pair(route, verified, 1).await;
        relay
            .routes
            .as_mut()
            .unwrap()
            .open_direct(accepted, &relay.machine);
        let (_, msg1) =
            channel::TailscalePreviewClient::start(None, &preview_prologue("nCli01")).unwrap();
        let reply = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg1).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        assert_eq!(reply, Reject::BadHandshake.frame());
        assert!(relay.machine.trust.devices.is_empty());
    }

    // 2. Unverified peer (DifferentOwner) returns generic BadHandshake even with grant off.
    *provider.peer.lock().unwrap() =
        Err(super::super::tailscale::PeerVerificationError::DifferentOwner);
    {
        let (accepted, mut ws, _bc) =
            make_loopback_direct_pair(remote::RouteKind::Tailscale, true, 1).await;
        relay
            .routes
            .as_mut()
            .unwrap()
            .open_direct(accepted, &relay.machine);
        let (_, msg1) =
            channel::TailscalePreviewClient::start(None, &preview_prologue("nCli01")).unwrap();
        let reply = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg1).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        assert_eq!(reply, Reject::BadHandshake.frame());
    }

    // Restore valid same-owner peer.
    *provider.peer.lock().unwrap() = Ok(super::super::tailscale::VerifiedPeerNode {
        stable_node_id: "nCli01".into(),
        owner_user_id: 42,
        canonical_dns_name: "client.tail1a2b.ts.net".into(),
        node_ips: vec!["100.64.0.20".parse().unwrap()],
    });

    // 3. Verified same-owner preview with grant OFF returns typed Disabled and writes nothing.
    {
        let (accepted, mut ws, _bc) =
            make_loopback_direct_pair(remote::RouteKind::Tailscale, true, 1).await;
        relay
            .routes
            .as_mut()
            .unwrap()
            .open_direct(accepted, &relay.machine);
        let (_, msg1) =
            channel::TailscalePreviewClient::start(None, &preview_prologue("nCli01")).unwrap();
        let reply = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg1).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        assert_eq!(
            channel::TailscaleRejectReason::parse_frame(&reply),
            Some(channel::TailscaleRejectReason::Disabled)
        );
        assert!(!relay.root.path().join("remote-trust.json").exists());
    }

    // Enable owner grant durably.
    let grant = super::super::trust::TailscaleOwnerGrant::from_scope(&scope, chrono::Utc::now());
    let receipt = relay
        .writes
        .set_tailscale_owner_grant(
            relay.machine.identity_generation,
            host_pub.clone(),
            Some(grant),
            policy_gen,
            relay.machine.trust.clone(),
            relay.root.path().to_path_buf(),
        )
        .await
        .unwrap();
    relay.writes.reconcile_receipt(&receipt, &mut relay.machine);

    // Open an ordinary PairingWindow simultaneously to prove MagicDNS does not touch or consume it.
    let link_secret = relay.open_window();
    assert!(matches!(
        relay.pairing_window.status(),
        remote::PairingWindowStatus::Open { .. }
    ));

    // 4. Verified preview succeeds, returns policy_revision, adds zero devices, keeps window open.
    let preview_res = {
        let (accepted, mut ws, _bc) =
            make_loopback_direct_pair(remote::RouteKind::Tailscale, true, 1).await;
        relay
            .routes
            .as_mut()
            .unwrap()
            .open_direct(accepted, &relay.machine);
        let (preview_client, msg1) =
            channel::TailscalePreviewClient::start(None, &preview_prologue("nCli01")).unwrap();
        let reply = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg1).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        preview_client.finish(&reply).unwrap()
    };
    assert_eq!(
        preview_res.host_public_key.as_slice(),
        host_key.public.as_slice()
    );
    assert!(relay.machine.trust.devices.is_empty());
    assert!(matches!(
        relay.pairing_window.status(),
        remote::PairingWindowStatus::Open { .. }
    ));

    // 5. Confirm with stale policy_revision returns typed PolicyChanged.
    {
        let stale_rev = channel::TailscalePolicyRevision {
            boot_epoch: preview_res.payload.policy_revision.boot_epoch.clone(),
            generation: preview_res.payload.policy_revision.generation + 99,
        };
        let ck = remote::HostKey::generate().unwrap();
        let (_, msg1) = channel::TailscaleConfirmClient::start(
            NoiseKeys {
                private: &ck.private,
                fixed_ephemeral: None,
            },
            &confirm_prologue("nCli01"),
            preview_res.host_public_key,
            stale_rev,
        )
        .unwrap();
        let (accepted, mut ws, _bc) =
            make_loopback_direct_pair(remote::RouteKind::Tailscale, true, 1).await;
        relay
            .routes
            .as_mut()
            .unwrap()
            .open_direct(accepted, &relay.machine);
        let reply = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg1).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        assert_eq!(
            channel::TailscaleRejectReason::parse_frame(&reply),
            Some(channel::TailscaleRejectReason::PolicyChanged)
        );
    }

    // 6. Confirm disconnect AFTER message 3 (before proof) commits NOTHING!
    {
        let ck = remote::HostKey::generate().unwrap();
        let (confirm_client, msg1) = channel::TailscaleConfirmClient::start(
            NoiseKeys {
                private: &ck.private,
                fixed_ephemeral: None,
            },
            &confirm_prologue("nCli01"),
            preview_res.host_public_key,
            preview_res.payload.policy_revision.clone(),
        )
        .unwrap();
        let (accepted, mut ws, _bc) =
            make_loopback_direct_pair(remote::RouteKind::Tailscale, true, 1).await;
        relay
            .routes
            .as_mut()
            .unwrap()
            .open_direct(accepted, &relay.machine);
        let msg2 = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg1).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        let (_t, msg3, _hname, _ctx) = confirm_client.finish(&msg2, "MacBook").unwrap();
        pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg3).await;
            drop(ws);
        })
        .await;
        relay.writes.wait_idle().await;
        assert!(
            relay.machine.trust.devices.is_empty(),
            "disconnect after msg3 before proof must not pair"
        );
        assert!(Trust::load(relay.root.path()).unwrap().devices.is_empty());
    }

    // 7. Premature `Hello` instead of pre-Hello proof receives encrypted BadHandshake and commits NOTHING!
    {
        let ck = remote::HostKey::generate().unwrap();
        let (confirm_client, msg1) = channel::TailscaleConfirmClient::start(
            NoiseKeys {
                private: &ck.private,
                fixed_ephemeral: None,
            },
            &confirm_prologue("nCli01"),
            preview_res.host_public_key,
            preview_res.payload.policy_revision.clone(),
        )
        .unwrap();
        let (accepted, mut ws, _bc) =
            make_loopback_direct_pair(remote::RouteKind::Tailscale, true, 1).await;
        relay
            .routes
            .as_mut()
            .unwrap()
            .open_direct(accepted, &relay.machine);
        let msg2 = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg1).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        let (transport, msg3, _hname, _ctx) = confirm_client.finish(&msg2, "MacBook").unwrap();
        let mut recs = Records::new(transport);
        recs.queue(
            serde_json::to_vec(&companion::ClientMessage::Hello(companion::Hello {
                versions: vec![1],
                client: "runner".into(),
                build: "0.23.1".into(),
            }))
            .unwrap(),
        )
        .unwrap();
        let hello_frame = recs.next_frame().unwrap().unwrap();
        let enc_reject = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg3).await;
            ws_send_bin(&mut ws, hello_frame).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        let plain = recs.receive(&enc_reject).unwrap().unwrap();
        assert_eq!(
            channel::decode_pre_hello_reject(&plain),
            Some(channel::TailscaleRejectReason::BadHandshake)
        );
        assert!(relay.machine.trust.devices.is_empty());
    }

    // 8. Full Confirm + pre-Hello proof commits device + installation + node atomically, sends
    //    encrypted proof reply, and continues directly into Hello/Welcome on the SAME Records!
    let client_pair_key = remote::HostKey::generate().unwrap();
    let client_pair_pub = remote::encode_key(&client_pair_key.public);
    let client_inst_key = remote::HostKey::generate().unwrap();
    let client_inst_pub = remote::encode_key(&client_inst_key.public);
    {
        let (confirm_client, msg1) = channel::TailscaleConfirmClient::start(
            NoiseKeys {
                private: &client_pair_key.private,
                fixed_ephemeral: None,
            },
            &confirm_prologue("nCli01"),
            preview_res.host_public_key,
            preview_res.payload.policy_revision.clone(),
        )
        .unwrap();
        let (accepted, mut ws, _bc) =
            make_loopback_direct_pair(remote::RouteKind::Tailscale, true, 1).await;
        relay
            .routes
            .as_mut()
            .unwrap()
            .open_direct(accepted, &relay.machine);
        let msg2 = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg1).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        let (transport, msg3, _hname, ctx) = confirm_client.finish(&msg2, "MacBook").unwrap();
        let (proof_init, proof_bytes) = channel::InstallationProofInitiator::start(
            NoiseKeys {
                private: &client_inst_key.private,
                fixed_ephemeral: None,
            },
            &ctx,
        )
        .unwrap();
        let mut recs = Records::new(transport);
        recs.queue(channel::encode_pre_hello_proof_request(&proof_bytes).to_vec())
            .unwrap();
        let proof_frame = recs.next_frame().unwrap().unwrap();
        let enc_reply = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg3).await;
            ws_send_bin(&mut ws, proof_frame).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        let plain = recs.receive(&enc_reply).unwrap().unwrap();
        let reply_bytes = channel::decode_pre_hello_proof_reply(&plain).unwrap();
        proof_init.finish(reply_bytes).unwrap();
        recs.handled();

        // Continue directly to Hello/Welcome on the SAME Records transport (continuous nonces)!
        recs.queue(
            serde_json::to_vec(&companion::ClientMessage::Hello(companion::Hello {
                versions: vec![1],
                client: "runner".into(),
                build: "0.23.1".into(),
            }))
            .unwrap(),
        )
        .unwrap();
        let hello_frame = recs.next_frame().unwrap().unwrap();
        let enc_welcome = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, hello_frame).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        let welcome_plain = recs.receive(&enc_welcome).unwrap().unwrap();
        let welcome_msg: companion::HostMessage = serde_json::from_slice(&welcome_plain).unwrap();
        assert!(matches!(welcome_msg, companion::HostMessage::Welcome(_)));
    }

    // Verify durable atomic write + intact simultaneous PairingWindow!
    let disk = Trust::load(relay.root.path()).unwrap();
    assert_eq!(disk.devices.len(), 1);
    assert_eq!(disk.devices[0].public_key, client_pair_pub);
    assert_eq!(
        disk.binding_for_key(&host_pub, &client_pair_pub),
        super::super::trust::InstallationBindingLookup::Known(client_inst_pub.clone())
    );
    let node_cli1 = super::super::trust::TailscaleNodeId {
        control_authority: super::super::tailscale::DEFAULT_CONTROL_AUTHORITY.into(),
        tailnet_stable_id: "T-socket-1".into(),
        node_id: "nCli01".into(),
    };
    assert_eq!(
        disk.tailscale_nodes_for_key(&host_pub, &client_pair_pub),
        super::super::trust::FieldState::Valid(vec![node_cli1.clone()])
    );
    assert!(
        matches!(
            relay.pairing_window.status(),
            remote::PairingWindowStatus::Open { .. }
        ),
        "MagicDNS confirm must not consume an open explicit PairingWindow"
    );

    // 9. Revoke the paired key: blocks BOTH installation AND Tailscale node!
    let revoke_fp = remote::fingerprint(&client_pair_key.public);
    relay.writes.register_pending_revoke_with_nodes(
        relay.machine.identity_generation,
        host_pub.clone(),
        client_pair_pub.clone(),
        revoke_fp,
        Some(client_inst_pub.clone()),
        std::slice::from_ref(&node_cli1),
    );
    let (rev_receipt, cov) = relay
        .writes
        .commit_pending_revoke(
            relay.machine.identity_generation,
            host_pub.clone(),
            client_pair_pub.clone(),
            relay.machine.trust.clone(),
            relay.root.path().to_path_buf(),
        )
        .await
        .unwrap();
    relay
        .writes
        .reconcile_receipt(&rev_receipt, &mut relay.machine);
    assert!(cov.installation_blocked && cov.tailscale_node_blocked);

    // 9a. Denial path 1 (blocked node with fresh installation key) -> typed Revoked on preview!
    {
        let (accepted, mut ws, _bc) =
            make_loopback_direct_pair(remote::RouteKind::Tailscale, true, 1).await;
        relay
            .routes
            .as_mut()
            .unwrap()
            .open_direct(accepted, &relay.machine);
        let (_, msg1) =
            channel::TailscalePreviewClient::start(None, &preview_prologue("nCli01")).unwrap();
        let reply = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg1).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        assert_eq!(
            channel::TailscaleRejectReason::parse_frame(&reply),
            Some(channel::TailscaleRejectReason::Revoked)
        );
    }

    // 9b. Denial path 2 (new Tailscale node nCli02, SAME revoked installation key) -> preview
    //     passes, confirm reaches pre-Hello proof, and host sends ENCRYPTED Revoked!
    *provider.peer.lock().unwrap() = Ok(super::super::tailscale::VerifiedPeerNode {
        stable_node_id: "nCli02".into(),
        owner_user_id: 42,
        canonical_dns_name: "client2.tail1a2b.ts.net".into(),
        node_ips: vec!["100.64.0.25".parse().unwrap()],
    });
    {
        let fresh_pair_key = remote::HostKey::generate().unwrap();
        let (confirm_client, msg1) = channel::TailscaleConfirmClient::start(
            NoiseKeys {
                private: &fresh_pair_key.private,
                fixed_ephemeral: None,
            },
            &confirm_prologue("nCli02"),
            preview_res.host_public_key,
            preview_res.payload.policy_revision.clone(),
        )
        .unwrap();
        let (accepted, mut ws, _bc) =
            make_loopback_direct_pair(remote::RouteKind::Tailscale, true, 1).await;
        relay
            .routes
            .as_mut()
            .unwrap()
            .open_direct(accepted, &relay.machine);
        let msg2 = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg1).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        let (transport, msg3, _hname, ctx) = confirm_client.finish(&msg2, "MacBook").unwrap();
        let (_proof_init, proof_bytes) = channel::InstallationProofInitiator::start(
            NoiseKeys {
                private: &client_inst_key.private,
                fixed_ephemeral: None,
            },
            &ctx,
        )
        .unwrap();
        let mut recs = Records::new(transport);
        recs.queue(channel::encode_pre_hello_proof_request(&proof_bytes).to_vec())
            .unwrap();
        let proof_frame = recs.next_frame().unwrap().unwrap();
        let enc_reject = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg3).await;
            ws_send_bin(&mut ws, proof_frame).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        let plain = recs.receive(&enc_reject).unwrap().unwrap();
        assert_eq!(
            channel::decode_pre_hello_reject(&plain),
            Some(channel::TailscaleRejectReason::Revoked)
        );
        assert!(relay.machine.trust.devices.is_empty());
    }

    // 10. Explicit PairLink recovery with fresh key STILL works using the open PairingWindow
    //     while retaining both automatic installation + node blocks!
    let (mut b, _host) = relay.pair_finish_with(99, &link_secret).await;
    assert_eq!(relay.hello(99, &mut b).await["type"], "welcome");
    relay.writes.wait_idle().await;
    let recovered_disk = Trust::load(relay.root.path()).unwrap();
    assert_eq!(recovered_disk.devices.len(), 1);
    assert_eq!(
        recovered_disk.check_installation_admission(&host_pub, &client_inst_pub),
        InstallationAdmissionCheck::Blocked
    );
    assert_eq!(
        recovered_disk.check_tailscale_node_admission(&host_pub, &node_cli1),
        InstallationAdmissionCheck::Blocked
    );
}

#[tokio::test]
async fn magicdns_pre_commit_races_binding_retire_policy_change_revoke_and_expiry() {
    let mut relay = Relay::new();
    let provider = Arc::new(MockSocketTailscaleProvider::same_owner("nHost01", "nCli01"));
    let ts_gen = Arc::new(AtomicU64::new(1));
    relay
        .writes
        .set_tailscale_binding_generation(ts_gen.clone());
    relay
        .writes
        .set_tailscale_listeners_verified(Arc::new(std::sync::atomic::AtomicBool::new(true)));
    relay
        .routes
        .as_mut()
        .unwrap()
        .set_tailscale_provider(provider.clone());

    let host_key = relay.machine.identity.as_ref().unwrap().host_key().unwrap();
    let host_pub = remote::encode_key(&host_key.public);
    let scope = provider
        .local
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .scope
        .clone();
    relay
        .writes
        .set_host_identity(relay.machine.identity_generation, &host_pub);
    let mut policy_gen = relay.machine.advance_tailscale_policy_generation();
    relay.writes.sync_tailscale_policy_generation(policy_gen);

    let grant = super::super::trust::TailscaleOwnerGrant::from_scope(&scope, chrono::Utc::now());
    let receipt = relay
        .writes
        .set_tailscale_owner_grant(
            relay.machine.identity_generation,
            host_pub.clone(),
            Some(grant.clone()),
            policy_gen,
            relay.machine.trust.clone(),
            relay.root.path().to_path_buf(),
        )
        .await
        .unwrap();
    relay.writes.reconcile_receipt(&receipt, &mut relay.machine);

    let host_pub_arr: [u8; 32] = host_key.public.clone().try_into().unwrap();
    let confirm_prologue = channel::TailscalePairPrologue {
        operation: channel::TailscalePairOp::Confirm,
        tailnet_stable_id: "T-socket-1".into(),
        host_node_id: "nHost01".into(),
        client_node_id: "nCli01".into(),
        owner_user_id: 42,
    };

    // Race 1: Listener binding retires (ts_gen bumps) WHILE TrustWrites commit is queued on save_gate!
    {
        let current_rev = relay.writes.tailscale_policy_revision();
        let ck = remote::HostKey::generate().unwrap();
        let inst = remote::HostKey::generate().unwrap();
        let (confirm_client, msg1) = channel::TailscaleConfirmClient::start(
            NoiseKeys {
                private: &ck.private,
                fixed_ephemeral: None,
            },
            &confirm_prologue,
            host_pub_arr,
            current_rev,
        )
        .unwrap();
        let (accepted, mut ws, _bc) =
            make_loopback_direct_pair(remote::RouteKind::Tailscale, true, 1).await;
        relay
            .routes
            .as_mut()
            .unwrap()
            .open_direct(accepted, &relay.machine);
        let msg2 = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg1).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        let (transport, msg3, _hname, ctx) = confirm_client.finish(&msg2, "RaceMac").unwrap();
        let (_proof_init, proof_bytes) = channel::InstallationProofInitiator::start(
            NoiseKeys {
                private: &inst.private,
                fixed_ephemeral: None,
            },
            &ctx,
        )
        .unwrap();
        let mut recs = Records::new(transport);
        recs.queue(channel::encode_pre_hello_proof_request(&proof_bytes).to_vec())
            .unwrap();
        let proof_frame = recs.next_frame().unwrap().unwrap();

        let save_gate = super::super::TestGate::new();
        relay.writes.set_test_save_gate(Some(save_gate.clone()));
        let gate_entered = save_gate.clone();
        pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg3).await;
            ws_send_bin(&mut ws, proof_frame).await;
            gate_entered.entered().await;
        })
        .await;

        // Retire binding generation BEFORE releasing the queued commit write!
        ts_gen.store(2, Ordering::Release);
        save_gate.release();

        let enc_reject = pump_relay_until(&mut relay, ws_recv_bin(&mut ws))
            .await
            .unwrap();
        let plain = recs.receive(&enc_reject).unwrap().unwrap();
        assert_eq!(
            channel::decode_pre_hello_reject(&plain),
            Some(channel::TailscaleRejectReason::PolicyChanged)
        );
        relay.writes.wait_idle().await;
        assert!(Trust::load(relay.root.path()).unwrap().devices.is_empty());
    }

    // Race 2: Local freshness loss (`Self.Online = false` / `Disconnected`) between msg 3 and
    // pre-Hello refresh -> encrypted PolicyChanged, zero trust writes, grant NOT wiped.
    {
        let current_rev = relay.writes.tailscale_policy_revision();
        let ck = remote::HostKey::generate().unwrap();
        let inst = remote::HostKey::generate().unwrap();
        let (confirm_client, msg1) = channel::TailscaleConfirmClient::start(
            NoiseKeys {
                private: &ck.private,
                fixed_ephemeral: None,
            },
            &confirm_prologue,
            host_pub_arr,
            current_rev,
        )
        .unwrap();
        let (accepted, mut ws, _bc) =
            make_loopback_direct_pair(remote::RouteKind::Tailscale, true, 2).await;
        relay
            .routes
            .as_mut()
            .unwrap()
            .open_direct(accepted, &relay.machine);
        let msg2 = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg1).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        let (transport, msg3, _hname, ctx) = confirm_client.finish(&msg2, "RaceMac").unwrap();
        let (_proof_init, proof_bytes) = channel::InstallationProofInitiator::start(
            NoiseKeys {
                private: &inst.private,
                fixed_ephemeral: None,
            },
            &ctx,
        )
        .unwrap();
        let mut recs = Records::new(transport);
        recs.queue(channel::encode_pre_hello_proof_request(&proof_bytes).to_vec())
            .unwrap();
        let proof_frame = recs.next_frame().unwrap().unwrap();

        // Simulate peer expiry (`WhoIs Node.Expired=true`) right before pre-Hello refresh!
        *provider.peer.lock().unwrap() =
            Err(super::super::tailscale::PeerVerificationError::Expired);
        let enc_reject = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg3).await;
            ws_send_bin(&mut ws, proof_frame).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        let plain = recs.receive(&enc_reject).unwrap().unwrap();
        assert_eq!(
            channel::decode_pre_hello_reject(&plain),
            Some(channel::TailscaleRejectReason::PolicyChanged)
        );
        assert!(relay.writes.tailscale_grant().is_some());
        assert!(Trust::load(relay.root.path()).unwrap().devices.is_empty());
    }

    // Restore valid peer, then test Race 3: grant disabled while commit is queued on save_gate!
    *provider.peer.lock().unwrap() = Ok(super::super::tailscale::VerifiedPeerNode {
        stable_node_id: "nCli01".into(),
        owner_user_id: 42,
        canonical_dns_name: "client.tail1a2b.ts.net".into(),
        node_ips: vec!["100.64.0.20".parse().unwrap()],
    });
    {
        let current_rev = relay.writes.tailscale_policy_revision();
        let ck = remote::HostKey::generate().unwrap();
        let inst = remote::HostKey::generate().unwrap();
        let (confirm_client, msg1) = channel::TailscaleConfirmClient::start(
            NoiseKeys {
                private: &ck.private,
                fixed_ephemeral: None,
            },
            &confirm_prologue,
            host_pub_arr,
            current_rev,
        )
        .unwrap();
        let (accepted, mut ws, _bc) =
            make_loopback_direct_pair(remote::RouteKind::Tailscale, true, 2).await;
        relay
            .routes
            .as_mut()
            .unwrap()
            .open_direct(accepted, &relay.machine);
        let msg2 = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg1).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        let (transport, msg3, _hname, ctx) = confirm_client.finish(&msg2, "RaceMac").unwrap();
        let (_proof_init, proof_bytes) = channel::InstallationProofInitiator::start(
            NoiseKeys {
                private: &inst.private,
                fixed_ephemeral: None,
            },
            &ctx,
        )
        .unwrap();
        let mut recs = Records::new(transport);
        recs.queue(channel::encode_pre_hello_proof_request(&proof_bytes).to_vec())
            .unwrap();
        let proof_frame = recs.next_frame().unwrap().unwrap();

        let save_gate = super::super::TestGate::new();
        relay.writes.set_test_save_gate(Some(save_gate.clone()));
        let gate_entered = save_gate.clone();
        pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg3).await;
            ws_send_bin(&mut ws, proof_frame).await;
            gate_entered.entered().await;
        })
        .await;

        // Disable grant concurrently while commit is paused on save_gate!
        policy_gen = relay.machine.advance_tailscale_policy_generation();
        relay.writes.sync_tailscale_policy_generation(policy_gen);
        let disable_writes = relay.writes.clone();
        let disable_host = host_pub.clone();
        let disable_trust = relay.machine.trust.clone();
        let disable_root = relay.root.path().to_path_buf();
        let disable_gen = relay.machine.identity_generation;
        let disable_task = tokio::spawn(async move {
            disable_writes
                .set_tailscale_owner_grant(
                    disable_gen,
                    disable_host,
                    None,
                    policy_gen,
                    disable_trust,
                    disable_root,
                )
                .await
        });
        // Give the disable call time to set `pending_grant_clear` in memory before releasing gate.
        tokio::task::yield_now().await;
        while relay.writes.tailscale_grant().is_some() {
            tokio::task::yield_now().await;
        }
        save_gate.release();

        let enc_reject = pump_relay_until(&mut relay, ws_recv_bin(&mut ws))
            .await
            .unwrap();
        let plain = recs.receive(&enc_reject).unwrap().unwrap();
        assert_eq!(
            channel::decode_pre_hello_reject(&plain),
            Some(channel::TailscaleRejectReason::Disabled)
        );
        let _ = disable_task.await.unwrap().unwrap();
        relay.writes.wait_idle().await;
        assert!(Trust::load(relay.root.path()).unwrap().devices.is_empty());
    }
}
#[tokio::test]
async fn magicdns_uncertain_post_save_completion_closes_without_precommit_reject_and_msg3_encrypted_denial(
) {
    let mut relay = Relay::new();
    let provider = Arc::new(MockSocketTailscaleProvider::same_owner("nHost01", "nCli01"));
    let ts_gen = Arc::new(AtomicU64::new(1));
    relay
        .writes
        .set_tailscale_binding_generation(ts_gen.clone());
    relay
        .writes
        .set_tailscale_listeners_verified(Arc::new(std::sync::atomic::AtomicBool::new(true)));
    relay
        .routes
        .as_mut()
        .unwrap()
        .set_tailscale_provider(provider.clone());

    let host_key = relay.machine.identity.as_ref().unwrap().host_key().unwrap();
    let host_pub = remote::encode_key(&host_key.public);
    let scope = provider
        .local
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .scope
        .clone();
    relay
        .writes
        .set_host_identity(relay.machine.identity_generation, &host_pub);
    let policy_gen = relay.machine.advance_tailscale_policy_generation();
    relay.writes.sync_tailscale_policy_generation(policy_gen);
    let grant = super::super::trust::TailscaleOwnerGrant::from_scope(&scope, chrono::Utc::now());
    let receipt = relay
        .writes
        .set_tailscale_owner_grant(
            relay.machine.identity_generation,
            host_pub.clone(),
            Some(grant.clone()),
            policy_gen,
            relay.machine.trust.clone(),
            relay.root.path().to_path_buf(),
        )
        .await
        .unwrap();
    relay.writes.reconcile_receipt(&receipt, &mut relay.machine);

    let host_pub_arr: [u8; 32] = host_key.public.clone().try_into().unwrap();
    let confirm_prologue = channel::TailscalePairPrologue {
        operation: channel::TailscalePairOp::Confirm,
        tailnet_stable_id: "T-socket-1".into(),
        host_node_id: "nHost01".into(),
        client_node_id: "nCli01".into(),
        owner_user_id: 42,
    };

    // 1. Post-save uncertain outcome: withhold `TailscalePreHelloProofDone` AFTER the actual
    //    disk save finishes, then retire the binding so `serve` wakes up with an uncertain outcome.
    //    Host MUST close without sending any encrypted pre-commit reject so the client surfaces
    //    `Interrupted` (never `safe_to_retry = true`), while the device IS durable on disk.
    {
        let current_rev = relay.writes.tailscale_policy_revision();
        let ck = remote::HostKey::generate().unwrap();
        let expected_fp = remote::fingerprint(&ck.public);
        let inst = remote::HostKey::generate().unwrap();
        let (confirm_client, msg1) = channel::TailscaleConfirmClient::start(
            NoiseKeys {
                private: &ck.private,
                fixed_ephemeral: None,
            },
            &confirm_prologue,
            host_pub_arr,
            current_rev,
        )
        .unwrap();
        let (accepted, mut ws, binding_cancel) =
            make_loopback_direct_pair(remote::RouteKind::Tailscale, true, 1).await;
        relay
            .routes
            .as_mut()
            .unwrap()
            .open_direct(accepted, &relay.machine);
        let msg2 = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg1).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        let (transport, msg3, _hname, ctx) = confirm_client.finish(&msg2, "UncertainMac").unwrap();
        let (_proof_init, proof_bytes) = channel::InstallationProofInitiator::start(
            NoiseKeys {
                private: &inst.private,
                fixed_ephemeral: None,
            },
            &ctx,
        )
        .unwrap();
        let mut recs = Records::new(transport);
        recs.queue(channel::encode_pre_hello_proof_request(&proof_bytes).to_vec())
            .unwrap();
        let proof_frame = recs.next_frame().unwrap().unwrap();

        let commit_gate = super::super::TestGate::new();
        relay
            .writes
            .set_after_magicdns_commit_gate(Some(commit_gate.clone()));
        let entered = commit_gate.clone();
        pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg3).await;
            ws_send_bin(&mut ws, proof_frame).await;
            entered.entered().await;
        })
        .await;

        // Device is ALREADY durable on disk while `TailscalePreHelloProofDone` is withheld!
        let on_disk = Trust::load(relay.root.path()).unwrap();
        assert!(
            on_disk.devices.iter().any(|d| d.fingerprint == expected_fp),
            "device must already be durable on disk before actor completion arrives"
        );

        // Retire binding while completion is withheld -> host MUST close WITHOUT sending a
        // pre-commit reject frame!
        binding_cancel.cancel();
        let next_frame = pump_relay_until(&mut relay, ws_recv_bin(&mut ws)).await;
        assert!(
            next_frame.is_none(),
            "uncertain post-save outcome must close without sending a pre-commit reject frame, got {next_frame:?}"
        );
        commit_gate.release();
        relay.writes.wait_idle().await;
    }

    // 2. Policy / disable change between msg 2 and msg 3: host MUST finish the valid Noise XX
    //    msg 3 and send an ENCRYPTED pre-Hello reject inside `Records`, NEVER a plaintext typed
    //    denial frame!
    {
        let current_rev = relay.writes.tailscale_policy_revision();
        let ck = remote::HostKey::generate().unwrap();
        let (confirm_client, msg1) = channel::TailscaleConfirmClient::start(
            NoiseKeys {
                private: &ck.private,
                fixed_ephemeral: None,
            },
            &confirm_prologue,
            host_pub_arr,
            current_rev,
        )
        .unwrap();
        let (accepted, mut ws, _bc) =
            make_loopback_direct_pair(remote::RouteKind::Tailscale, true, 1).await;
        relay
            .routes
            .as_mut()
            .unwrap()
            .open_direct(accepted, &relay.machine);
        let msg2 = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg1).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        let (transport, msg3, _hname, _ctx) = confirm_client.finish(&msg2, "Msg3Mac").unwrap();
        let mut recs = Records::new(transport);

        // Disable grant BEFORE msg 3 arrives (without changing policy_gen so Disabled triggers).
        let disable_gen = relay.machine.advance_tailscale_policy_generation();
        relay.writes.begin_tailscale_grant_clear(disable_gen);

        let reply_frame = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg3).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        // Must NOT be a plaintext typed TailscaleRejectReason frame!
        assert!(
            channel::TailscaleRejectReason::parse_frame(&reply_frame).is_none(),
            "post-msg-3 denial must be encrypted inside Records, not plaintext"
        );
        let plain = recs
            .receive(&reply_frame)
            .expect("client Records must decrypt post-msg-3 denial")
            .expect("single encrypted pre-Hello reject record");
        assert!(
            matches!(
                channel::decode_pre_hello_reject(&plain),
                Some(
                    channel::TailscaleRejectReason::Disabled
                        | channel::TailscaleRejectReason::PolicyChanged
                )
            ),
            "expected encrypted pre-Hello reject after msg 3, got {:?}",
            channel::decode_pre_hello_reject(&plain)
        );
    }
}

#[tokio::test]
async fn magicdns_confirm_admission_survives_delayed_metadata_concurrent_pin_link_disable_and_restart(
) {
    let mut relay = Relay::new();
    let host_key = relay.machine.identity.as_ref().unwrap().host_key().unwrap();
    let host_pub = remote::encode_key(&host_key.public);
    relay
        .writes
        .set_host_identity(relay.machine.identity_generation, &host_pub);
    let policy_gen = relay.machine.advance_tailscale_policy_generation();
    relay.writes.sync_tailscale_policy_generation(policy_gen);
    let ts_gen = Arc::new(AtomicU64::new(1));
    relay
        .writes
        .set_tailscale_binding_generation(ts_gen.clone());
    relay
        .writes
        .set_tailscale_listeners_verified(Arc::new(std::sync::atomic::AtomicBool::new(true)));

    let scope = super::super::tailscale::TailscaleOwnerScope {
        profile_id: "prof-meta".into(),
        control_authority: super::super::tailscale::DEFAULT_CONTROL_AUTHORITY.into(),
        tailnet_stable_id: "T-meta-1".into(),
        owner_user_id: 42,
        self_node_id: "nHostMeta".into(),
    };
    let device_a = remote::HostKey::generate().unwrap();
    let device_a_pub = remote::encode_key(&device_a.public);
    let t0 = chrono::Utc::now() - chrono::Duration::minutes(10);
    let t1 = chrono::Utc::now();
    relay
        .machine
        .trust
        .record_paired(&device_a.public, "Device A".into(), t0)
        .unwrap();
    let init_receipt = relay
        .writes
        .save_for_machine(
            &relay.machine,
            relay.machine.trust.clone(),
            relay.root.path().to_path_buf(),
        )
        .await
        .unwrap();
    relay
        .writes
        .reconcile_receipt(&init_receipt, &mut relay.machine);

    let grant = super::super::trust::TailscaleOwnerGrant::from_scope(&scope, t0);
    let grant_receipt = relay
        .writes
        .set_tailscale_owner_grant(
            relay.machine.identity_generation,
            host_pub.clone(),
            Some(grant),
            policy_gen,
            relay.machine.trust.clone(),
            relay.root.path().to_path_buf(),
        )
        .await
        .unwrap();
    relay
        .writes
        .reconcile_receipt(&grant_receipt, &mut relay.machine);

    // 1. Capture a delayed `last_seen` public snapshot of Device A (WITHOUT Device M) and hold
    //    it on `test_save_gate` while `ConfirmAdmission` commits Device M!
    let mut delayed_meta_trust = relay.machine.trust.clone();
    delayed_meta_trust.devices[0].last_seen_at = t1;
    let meta_gate = super::super::TestGate::new();
    relay.writes.set_test_save_gate(Some(meta_gate.clone()));
    let meta_writes = relay.writes.clone();
    let meta_root = relay.root.path().to_path_buf();
    let meta_job =
        meta_writes.job_for_machine(&relay.machine, delayed_meta_trust, meta_root, false);
    meta_gate.entered().await;

    let device_m = remote::HostKey::generate().unwrap();
    let device_m_pub = remote::encode_key(&device_m.public);
    let inst_m = remote::encode_key(&remote::HostKey::generate().unwrap().public);
    let node_m = TailscaleNodeId {
        control_authority: super::super::tailscale::DEFAULT_CONTROL_AUTHORITY.into(),
        tailnet_stable_id: "T-meta-1".into(),
        node_id: "nMetaM".into(),
    };
    let live = ProofLiveness {
        channel: CancellationToken::new(),
        request: CancellationToken::new(),
        deadline: std::time::Instant::now() + Duration::from_secs(10),
    };
    let (confirm_receipt, committed_m) = relay
        .writes
        .commit_magicdns_admission(
            relay.machine.identity_generation,
            host_pub.clone(),
            device_m.public.clone(),
            "MagicDNS M".into(),
            t1,
            inst_m.clone(),
            node_m.clone(),
            scope.clone(),
            policy_gen,
            1,
            live,
            relay.machine.trust.clone(),
            relay.root.path().to_path_buf(),
        )
        .await
        .unwrap();
    assert_eq!(committed_m.public_key, device_m_pub);

    // Release delayed `last_seen` snapshot AFTER ConfirmAdmission has committed!
    meta_gate.release();
    let (meta_receipt, _) = meta_job.await.unwrap().unwrap();
    assert!(meta_receipt.wrote_disk);
    relay
        .writes
        .reconcile_receipt(&confirm_receipt, &mut relay.machine);
    relay
        .writes
        .reconcile_receipt(&meta_receipt, &mut relay.machine);

    // Simulate restart by loading directly from disk: BOTH Device A's updated `last_seen_at`
    // AND MagicDNS Device M (plus its installation + node bindings) MUST survive!
    let disk_after_meta = Trust::load(relay.root.path()).unwrap();
    assert!(
        disk_after_meta
            .devices
            .iter()
            .any(|d| d.public_key == device_a_pub && d.last_seen_at == t1),
        "delayed last_seen update for Device A must persist"
    );
    assert!(
        disk_after_meta
            .devices
            .iter()
            .any(|d| d.public_key == device_m_pub),
        "MagicDNS Device M must NOT be erased by a delayed last_seen public snapshot"
    );
    assert_eq!(
        disk_after_meta.parse_installation_bindings(&host_pub),
        FieldState::Valid(super::super::trust::InstallationBindingsRecord {
            version: 1,
            host_public_key: host_pub.clone(),
            bindings: [(device_m_pub.clone(), inst_m.clone())]
                .into_iter()
                .collect(),
        })
    );

    // 2. Concurrent PIN/link public save paused on writer gate while a private Tailscale grant
    //    clear (`set_tailscale_owner_grant(None)`) commits -> the private clear MUST NOT advance
    //    the shared restrictive revision or skip the queued PIN/link save!
    let device_b = remote::HostKey::generate().unwrap();
    let device_b_pub = remote::encode_key(&device_b.public);
    let mut pin_link_trust = relay.machine.trust.clone();
    // Intentionally snapshot WITHOUT Device M as well to prove public rebase preserves M too!
    pin_link_trust
        .devices
        .retain(|d| d.public_key != device_m_pub);
    pin_link_trust
        .record_paired(&device_b.public, "Link Device B".into(), t1)
        .unwrap();
    pin_link_trust.failed_pins = 5;
    pin_link_trust.pin_locked = true;

    let pin_gate = super::super::TestGate::new();
    relay.writes.set_test_save_gate(Some(pin_gate.clone()));
    let pin_writes = relay.writes.clone();
    let pin_root = relay.root.path().to_path_buf();
    let pin_job = pin_writes.job_for_machine(&relay.machine, pin_link_trust, pin_root, false);
    pin_gate.entered().await;

    let disable_gen = relay.machine.advance_tailscale_policy_generation();
    relay.writes.sync_tailscale_policy_generation(disable_gen);
    let disable_receipt = relay
        .writes
        .set_tailscale_owner_grant(
            relay.machine.identity_generation,
            host_pub.clone(),
            None,
            disable_gen,
            relay.machine.trust.clone(),
            relay.root.path().to_path_buf(),
        )
        .await
        .unwrap();
    assert!(disable_receipt.wrote_disk);

    pin_gate.release();
    let (pin_receipt, _) = pin_job.await.unwrap().unwrap();
    assert!(
        pin_receipt.wrote_disk,
        "queued unrelated PIN/link public save must NOT be skipped by a private Tailscale grant clear"
    );

    // Reload from disk (restart): Device A, Device M, Device B, failed_pins/pin_locked, AND
    // cleared Tailscale owner grant MUST ALL be intact!
    let disk_after_restart = Trust::load(relay.root.path()).unwrap();
    assert!(disk_after_restart
        .devices
        .iter()
        .any(|d| d.public_key == device_a_pub));
    assert!(disk_after_restart
        .devices
        .iter()
        .any(|d| d.public_key == device_m_pub));
    assert!(disk_after_restart
        .devices
        .iter()
        .any(|d| d.public_key == device_b_pub));
    assert_eq!(disk_after_restart.failed_pins, 5);
    assert!(disk_after_restart.pin_locked);
    assert!(
        matches!(
            disk_after_restart.parse_tailscale_admission(&host_pub),
            FieldState::Absent
                | FieldState::Valid(super::super::trust::TailscaleAdmissionRecord {
                    owner_grant: None,
                    ..
                })
        ),
        "cleared Tailscale grant must stay cleared across concurrent PIN/link save and restart"
    );
}

#[tokio::test]
async fn magicdns_before_persist_fence_blocks_racing_revoke_disable_and_binding_retire() {
    let mut relay = Relay::new();
    let provider = Arc::new(MockSocketTailscaleProvider::same_owner("nHost01", "nCli01"));
    let ts_gen = Arc::new(AtomicU64::new(1));
    relay
        .writes
        .set_tailscale_binding_generation(ts_gen.clone());
    relay
        .writes
        .set_tailscale_listeners_verified(Arc::new(std::sync::atomic::AtomicBool::new(true)));
    relay
        .routes
        .as_mut()
        .unwrap()
        .set_tailscale_provider(provider.clone());

    let host_key = relay.machine.identity.as_ref().unwrap().host_key().unwrap();
    let host_pub = remote::encode_key(&host_key.public);
    let scope = provider
        .local
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .scope
        .clone();
    relay
        .writes
        .set_host_identity(relay.machine.identity_generation, &host_pub);
    let mut policy_gen = relay.machine.advance_tailscale_policy_generation();
    relay.writes.sync_tailscale_policy_generation(policy_gen);

    // Seed an existing paired key `old_key` bound to `shared_inst` and `nCli01` so we can race
    // a REAL pending revoke of `old_key` right before `ConfirmAdmission` replaces `remote-trust.json`.
    let old_key = remote::HostKey::generate().unwrap();
    let old_pub = remote::encode_key(&old_key.public);
    let old_fp = remote::fingerprint(&old_key.public);
    let shared_inst = remote::HostKey::generate().unwrap();
    let shared_inst_pub = remote::encode_key(&shared_inst.public);
    let peer_node = TailscaleNodeId {
        control_authority: super::super::tailscale::DEFAULT_CONTROL_AUTHORITY.into(),
        tailnet_stable_id: "T-socket-1".into(),
        node_id: "nCli01".into(),
    };
    relay
        .machine
        .trust
        .record_paired(&old_key.public, "Old Key".into(), chrono::Utc::now())
        .unwrap();
    relay
        .machine
        .trust
        .learn_installation_binding(&host_pub, &old_pub, &shared_inst_pub)
        .unwrap();
    relay
        .machine
        .trust
        .learn_tailscale_node_binding(&host_pub, &old_pub, peer_node.clone())
        .unwrap();
    let grant = super::super::trust::TailscaleOwnerGrant::from_scope(&scope, chrono::Utc::now());
    relay
        .machine
        .trust
        .set_tailscale_owner_grant(&host_pub, Some(grant.clone()))
        .unwrap();
    relay.machine.trust.save(relay.root.path()).unwrap();
    relay.writes.reconcile_on_startup_from_disk(
        relay.machine.identity_generation,
        &host_pub,
        relay.root.path(),
        &mut relay.machine.trust,
    );

    let host_pub_arr: [u8; 32] = host_key.public.clone().try_into().unwrap();
    let confirm_prologue = channel::TailscalePairPrologue {
        operation: channel::TailscalePairOp::Confirm,
        tailnet_stable_id: "T-socket-1".into(),
        host_node_id: "nHost01".into(),
        client_node_id: "nCli01".into(),
        owner_user_id: 42,
    };

    // Race A: Real pending revoke targeting `old_key` (same installation + Tailscale node) fires
    //         AFTER serialization & sync_all and JUST BEFORE `file.persist` replacement!
    {
        let current_rev = relay.writes.tailscale_policy_revision();
        let new_key = remote::HostKey::generate().unwrap();
        let (confirm_client, msg1) = channel::TailscaleConfirmClient::start(
            NoiseKeys {
                private: &new_key.private,
                fixed_ephemeral: None,
            },
            &confirm_prologue,
            host_pub_arr,
            current_rev,
        )
        .unwrap();
        let (accepted, mut ws, _bc) =
            make_loopback_direct_pair(remote::RouteKind::Tailscale, true, 1).await;
        relay
            .routes
            .as_mut()
            .unwrap()
            .open_direct(accepted, &relay.machine);
        let msg2 = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg1).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        let (transport, msg3, _hname, ctx) = confirm_client.finish(&msg2, "RaceRevokeMac").unwrap();
        let (_proof_init, proof_bytes) = channel::InstallationProofInitiator::start(
            NoiseKeys {
                private: &shared_inst.private,
                fixed_ephemeral: None,
            },
            &ctx,
        )
        .unwrap();
        let mut recs = Records::new(transport);
        recs.queue(channel::encode_pre_hello_proof_request(&proof_bytes).to_vec())
            .unwrap();
        let proof_frame = recs.next_frame().unwrap().unwrap();

        let persist_gate = super::super::TestGate::new();
        relay
            .writes
            .set_test_before_persist_gate(Some(persist_gate.clone()));
        let entered = persist_gate.clone();
        pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg3).await;
            ws_send_bin(&mut ws, proof_frame).await;
            entered.entered().await;
        })
        .await;

        // Register a REAL pending revoke targeting `old_key` and enqueue its commit while
        // `ConfirmAdmission` is paused right before `file.persist`!
        relay.writes.register_pending_revoke_with_nodes(
            relay.machine.identity_generation,
            host_pub.clone(),
            old_pub.clone(),
            old_fp.clone(),
            Some(shared_inst_pub.clone()),
            std::slice::from_ref(&peer_node),
        );
        let mut revoke_trust = relay.machine.trust.clone();
        revoke_trust.devices.retain(|d| d.public_key != old_pub);
        let rev_writes = relay.writes.clone();
        let rev_host = host_pub.clone();
        let rev_old = old_pub.clone();
        let rev_root = relay.root.path().to_path_buf();
        let rev_gen = relay.machine.identity_generation;
        let rev_task = tokio::spawn(async move {
            rev_writes
                .commit_pending_revoke(rev_gen, rev_host, rev_old, revoke_trust, rev_root)
                .await
        });

        persist_gate.release();

        let enc_reject = pump_relay_until(&mut relay, ws_recv_bin(&mut ws))
            .await
            .unwrap();
        let plain = recs.receive(&enc_reject).unwrap().unwrap();
        assert_eq!(
            channel::decode_pre_hello_reject(&plain),
            Some(channel::TailscaleRejectReason::Revoked),
            "before-persist fence must abort ConfirmAdmission on racing revoke"
        );
        let (rev_receipt, cov) = rev_task.await.unwrap().unwrap();
        assert!(cov.installation_blocked && cov.tailscale_node_blocked);
        relay
            .writes
            .reconcile_receipt(&rev_receipt, &mut relay.machine);
        relay.writes.wait_idle().await;
        let disk = Trust::load(relay.root.path()).unwrap();
        assert!(
            disk.devices.is_empty(),
            "neither old_key nor racing new_key may remain on disk after fenced revoke"
        );
    }

    // Switch peer to a non-revoked node `nCli02` and fresh installation key for Races B & C.
    *provider.peer.lock().unwrap() = Ok(super::super::tailscale::VerifiedPeerNode {
        stable_node_id: "nCli02".into(),
        owner_user_id: 42,
        canonical_dns_name: "client2.tail1a2b.ts.net".into(),
        node_ips: vec!["100.64.0.20".parse().unwrap()],
    });
    let confirm_prologue_2 = channel::TailscalePairPrologue {
        operation: channel::TailscalePairOp::Confirm,
        tailnet_stable_id: "T-socket-1".into(),
        host_node_id: "nHost01".into(),
        client_node_id: "nCli02".into(),
        owner_user_id: 42,
    };

    // Race B: Binding retirement right before `file.persist`!
    {
        let current_rev = relay.writes.tailscale_policy_revision();
        let new_key = remote::HostKey::generate().unwrap();
        let fresh_inst = remote::HostKey::generate().unwrap();
        let (confirm_client, msg1) = channel::TailscaleConfirmClient::start(
            NoiseKeys {
                private: &new_key.private,
                fixed_ephemeral: None,
            },
            &confirm_prologue_2,
            host_pub_arr,
            current_rev,
        )
        .unwrap();
        let (accepted, mut ws, _bc) =
            make_loopback_direct_pair(remote::RouteKind::Tailscale, true, 1).await;
        relay
            .routes
            .as_mut()
            .unwrap()
            .open_direct(accepted, &relay.machine);
        let msg2 = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg1).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        let (transport, msg3, _hname, ctx) = confirm_client.finish(&msg2, "RaceBindMac").unwrap();
        let (_proof_init, proof_bytes) = channel::InstallationProofInitiator::start(
            NoiseKeys {
                private: &fresh_inst.private,
                fixed_ephemeral: None,
            },
            &ctx,
        )
        .unwrap();
        let mut recs = Records::new(transport);
        recs.queue(channel::encode_pre_hello_proof_request(&proof_bytes).to_vec())
            .unwrap();
        let proof_frame = recs.next_frame().unwrap().unwrap();

        let persist_gate = super::super::TestGate::new();
        relay
            .writes
            .set_test_before_persist_gate(Some(persist_gate.clone()));
        let entered = persist_gate.clone();
        pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg3).await;
            ws_send_bin(&mut ws, proof_frame).await;
            entered.entered().await;
        })
        .await;

        ts_gen.store(2, Ordering::Release);
        persist_gate.release();

        let enc_reject = pump_relay_until(&mut relay, ws_recv_bin(&mut ws))
            .await
            .unwrap();
        let plain = recs.receive(&enc_reject).unwrap().unwrap();
        assert_eq!(
            channel::decode_pre_hello_reject(&plain),
            Some(channel::TailscaleRejectReason::PolicyChanged)
        );
        relay.writes.wait_idle().await;
        assert!(Trust::load(relay.root.path()).unwrap().devices.is_empty());
    }

    // Race C: Disable right before `file.persist`!
    {
        let current_rev = relay.writes.tailscale_policy_revision();
        let new_key = remote::HostKey::generate().unwrap();
        let fresh_inst = remote::HostKey::generate().unwrap();
        let (confirm_client, msg1) = channel::TailscaleConfirmClient::start(
            NoiseKeys {
                private: &new_key.private,
                fixed_ephemeral: None,
            },
            &confirm_prologue_2,
            host_pub_arr,
            current_rev,
        )
        .unwrap();
        let (accepted, mut ws, _bc) =
            make_loopback_direct_pair(remote::RouteKind::Tailscale, true, 2).await;
        relay
            .routes
            .as_mut()
            .unwrap()
            .open_direct(accepted, &relay.machine);
        let msg2 = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg1).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        let (transport, msg3, _hname, ctx) =
            confirm_client.finish(&msg2, "RaceDisableMac").unwrap();
        let (_proof_init, proof_bytes) = channel::InstallationProofInitiator::start(
            NoiseKeys {
                private: &fresh_inst.private,
                fixed_ephemeral: None,
            },
            &ctx,
        )
        .unwrap();
        let mut recs = Records::new(transport);
        recs.queue(channel::encode_pre_hello_proof_request(&proof_bytes).to_vec())
            .unwrap();
        let proof_frame = recs.next_frame().unwrap().unwrap();

        let persist_gate = super::super::TestGate::new();
        relay
            .writes
            .set_test_before_persist_gate(Some(persist_gate.clone()));
        let entered = persist_gate.clone();
        pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg3).await;
            ws_send_bin(&mut ws, proof_frame).await;
            entered.entered().await;
        })
        .await;

        policy_gen = relay.machine.advance_tailscale_policy_generation();
        relay.writes.begin_tailscale_grant_clear(policy_gen);
        persist_gate.release();

        let enc_reject = pump_relay_until(&mut relay, ws_recv_bin(&mut ws))
            .await
            .unwrap();
        let plain = recs.receive(&enc_reject).unwrap().unwrap();
        assert_eq!(
            channel::decode_pre_hello_reject(&plain),
            Some(channel::TailscaleRejectReason::Disabled)
        );
        relay.writes.wait_idle().await;
        assert!(Trust::load(relay.root.path()).unwrap().devices.is_empty());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn magicdns_saved_grant_blocked_second_ip_loss_before_proof_and_verified_node_learning() {
    let mut relay = Relay::new();
    let provider = Arc::new(MockSocketTailscaleProvider::same_owner("nHost1", "nCli1"));
    let host_v4: std::net::IpAddr = "100.64.0.10".parse().unwrap();
    let host_v6: std::net::IpAddr = "fd7a:115c:a1e0::10".parse().unwrap();
    provider
        .local
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .tailscale_ips = vec![host_v4, host_v6];

    let ts_gen = Arc::new(AtomicU64::new(1));
    let listeners_verified = Arc::new(std::sync::atomic::AtomicBool::new(true));
    relay
        .writes
        .set_tailscale_binding_generation(ts_gen.clone());
    relay
        .writes
        .set_tailscale_listeners_verified(listeners_verified.clone());
    relay
        .routes
        .as_mut()
        .unwrap()
        .set_tailscale_provider(provider.clone());

    let host_key = relay.machine.identity.as_ref().unwrap().host_key().unwrap();
    let host_pub = remote::encode_key(&host_key.public);
    let scope = provider
        .local
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .scope
        .clone();
    relay
        .writes
        .set_host_identity(relay.machine.identity_generation, &host_pub);
    let policy_gen = relay.machine.advance_tailscale_policy_generation();
    relay.writes.sync_tailscale_policy_generation(policy_gen);
    let grant = TailscaleOwnerGrant::from_scope(&scope, chrono::Utc::now());
    let receipt = relay
        .writes
        .set_tailscale_owner_grant(
            relay.machine.identity_generation,
            host_pub.clone(),
            Some(grant.clone()),
            policy_gen,
            relay.machine.trust.clone(),
            relay.root.path().to_path_buf(),
        )
        .await
        .unwrap();
    relay.writes.reconcile_receipt(&receipt, &mut relay.machine);

    let make_prologue = |op: channel::TailscalePairOp| channel::TailscalePairPrologue {
        operation: op,
        tailnet_stable_id: "T-socket-1".into(),
        host_node_id: "nHost1".into(),
        client_node_id: "nCli1".into(),
        owner_user_id: 42,
    };

    async fn pump_relay_until_cond(relay: &mut Relay, mut pred: impl FnMut(&mut Relay) -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while !pred(relay) {
            let writes = relay.writes.clone();
            let routes = relay.routes.as_mut().unwrap();
            tokio::select! {
                event = routes.next() => {
                    let _ = routes.handle(
                        event,
                        &mut relay.machine,
                        &relay.pairing_window,
                        relay.root.path(),
                        &Clock::default(),
                        &relay.events,
                    );
                    routes.sync(&mut relay.machine);
                }
                completion = writes.next() => {
                    writes.complete(
                        completion,
                        Some(routes),
                        &mut relay.machine,
                        &relay.pairing_window,
                        relay.root.path(),
                        &relay.events,
                    );
                    routes.sync(&mut relay.machine);
                }
                _ = tokio::time::sleep_until(deadline) => {
                    panic!("timed out waiting for relay condition");
                }
            }
        }
    }

    // 1. Saved grant with verified IPv4 listener (`listeners_verified = true`, `meta.tunnel_verified = true`)
    //    AND OS-present forwarding-blocked IPv6 (simulating IPv6 port unable to bind so only IPv4 bound):
    //    open MUST fail closed via fresh provider check of all OS-present self IPs, write zero trust,
    //    preserve the saved grant, and report `IpForwardingEnabled` feedback.
    {
        provider.tunnel_errors_by_ip.lock().unwrap().insert(
            host_v6,
            super::super::tailscale::TunnelProofError::IpForwardingEnabled,
        );
        let (_, msg1) = channel::TailscalePreviewClient::start(
            None,
            &make_prologue(channel::TailscalePairOp::Preview),
        )
        .unwrap();
        let (accepted, mut ws, _bc) =
            make_loopback_direct_pair(remote::RouteKind::Tailscale, true, 1).await;
        relay
            .routes
            .as_mut()
            .unwrap()
            .open_direct(accepted, &relay.machine);
        let reply = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg1).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        assert_eq!(reply, Reject::BadHandshake.frame());
        let mut saw_forwarding_feedback = false;
        pump_relay_until_cond(&mut relay, |relay| {
            let feedback = relay.routes.as_mut().unwrap().take_tailscale_feedback();
            if feedback.iter().any(|fb| {
                !fb.confirmed_owner_change
                    && fb.probe_failed
                        == Some(
                            super::super::tailscale::TailscaleIdentityUnavailable::IpForwardingEnabled,
                        )
            }) {
                saw_forwarding_feedback = true;
            }
            saw_forwarding_feedback
        })
        .await;
        assert!(
            relay.writes.tailscale_grant().is_some(),
            "forwarding on second IP must not erase a saved grant"
        );
        assert!(Trust::load(relay.root.path()).unwrap().devices.is_empty());

        // 1(b). Missing verified `tunnel_if_index` on accepted socket fails closed on open.
        provider.tunnel_errors_by_ip.lock().unwrap().clear();
        let (_, msg1) = channel::TailscalePreviewClient::start(
            None,
            &make_prologue(channel::TailscalePairOp::Preview),
        )
        .unwrap();
        let (mut accepted, mut ws, _bc) =
            make_loopback_direct_pair(remote::RouteKind::Tailscale, true, 1).await;
        accepted.socket_meta.tunnel_if_index = None;
        relay
            .routes
            .as_mut()
            .unwrap()
            .open_direct(accepted, &relay.machine);
        let reply = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg1).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        assert_eq!(reply, Reject::BadHandshake.frame());
        let mut saw_missing_idx_feedback = false;
        pump_relay_until_cond(&mut relay, |relay| {
            let feedback = relay.routes.as_mut().unwrap().take_tailscale_feedback();
            if feedback.iter().any(|fb| {
                !fb.confirmed_owner_change
                    && fb.probe_failed
                        == Some(
                            super::super::tailscale::TailscaleIdentityUnavailable::TunnelProofUnavailable,
                        )
            }) {
                saw_missing_idx_feedback = true;
            }
            saw_missing_idx_feedback
        })
        .await;
        assert!(relay.writes.tailscale_grant().is_some());

        // 1(c). `NoMatchingInterface` on the actual accepted socket (`host_v4`) alongside healthy
        //       `Ok` on `host_v6` MUST fail closed (never ignored alongside another family) and
        //       MUST query each IP strictly ONCE!
        provider.verify_tunnel_calls.lock().unwrap().clear();
        provider.tunnel_errors_by_ip.lock().unwrap().insert(
            host_v4,
            super::super::tailscale::TunnelProofError::NoMatchingInterface,
        );
        let (_, msg1) = channel::TailscalePreviewClient::start(
            None,
            &make_prologue(channel::TailscalePairOp::Preview),
        )
        .unwrap();
        let (accepted, mut ws, _bc) =
            make_loopback_direct_pair(remote::RouteKind::Tailscale, true, 1).await;
        relay
            .routes
            .as_mut()
            .unwrap()
            .open_direct(accepted, &relay.machine);
        let reply = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg1).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        assert_eq!(reply, Reject::BadHandshake.frame());
        let mut saw_missing_iface_feedback = false;
        pump_relay_until_cond(&mut relay, |relay| {
            let feedback = relay.routes.as_mut().unwrap().take_tailscale_feedback();
            if feedback.iter().any(|fb| {
                !fb.confirmed_owner_change
                    && fb.probe_failed
                        == Some(
                            super::super::tailscale::TailscaleIdentityUnavailable::TunnelProofUnavailable,
                        )
            }) {
                saw_missing_iface_feedback = true;
            }
            saw_missing_iface_feedback
        })
        .await;
        let calls = provider.verify_tunnel_calls.lock().unwrap().clone();
        assert_eq!(
            calls.iter().filter(|&&ip| ip == host_v4).count(),
            1,
            "verify_tailscale_connection must query actual local IP strictly once"
        );
        assert_eq!(calls.iter().filter(|&&ip| ip == host_v6).count(), 1);
    }

    // 2. Forwarding loss AFTER accept/open and BEFORE final proof (with NO refresh or generation bump!)
    //    alongside a second pending MagicDNS confirm on a multithreaded runtime:
    //    the failing confirm MUST deliver encrypted `Unavailable` (never aborted into EOF/Interrupted)
    //    while the other pending confirm IS cancelled, writing zero new trust and preserving the grant!
    {
        provider.tunnel_errors_by_ip.lock().unwrap().clear();
        let rev = relay.writes.tailscale_policy_revision();
        let pair_key = remote::HostKey::generate().unwrap();
        let inst_key = remote::HostKey::generate().unwrap();
        let host_pub_bytes: [u8; 32] = host_key.public.clone().try_into().unwrap();
        let (confirm_client, msg1) = channel::TailscaleConfirmClient::start(
            NoiseKeys {
                private: &pair_key.private,
                fixed_ephemeral: None,
            },
            &make_prologue(channel::TailscalePairOp::Confirm),
            host_pub_bytes,
            rev.clone(),
        )
        .unwrap();
        let (accepted, mut ws, _bc) =
            make_loopback_direct_pair(remote::RouteKind::Tailscale, true, 1).await;
        relay
            .routes
            .as_mut()
            .unwrap()
            .open_direct(accepted, &relay.machine);
        let msg2 = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg1).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;

        // Open a second concurrent pending MagicDNS confirm to verify sibling cancellation.
        let other_key = remote::HostKey::generate().unwrap();
        let (_other_client, other_msg1) = channel::TailscaleConfirmClient::start(
            NoiseKeys {
                private: &other_key.private,
                fixed_ephemeral: None,
            },
            &make_prologue(channel::TailscalePairOp::Confirm),
            host_pub_bytes,
            rev,
        )
        .unwrap();
        let (accepted_other, mut ws_other, _bc_other) =
            make_loopback_direct_pair(remote::RouteKind::Tailscale, true, 1).await;
        relay
            .routes
            .as_mut()
            .unwrap()
            .open_direct(accepted_other, &relay.machine);
        let _other_msg2 = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws_other, other_msg1).await;
            ws_recv_bin(&mut ws_other).await.unwrap()
        })
        .await;

        let (transport, msg3, _hname, ctx) =
            confirm_client.finish(&msg2, "ForwardingMidFlight").unwrap();
        let (_proof_init, proof_bytes) = channel::InstallationProofInitiator::start(
            NoiseKeys {
                private: &inst_key.private,
                fixed_ephemeral: None,
            },
            &ctx,
        )
        .unwrap();
        let mut recs = Records::new(transport);
        recs.queue(channel::encode_pre_hello_proof_request(&proof_bytes).to_vec())
            .unwrap();
        let proof_frame = recs.next_frame().unwrap().unwrap();

        // Flip forwarding ON for IPv6 AFTER accept/open, BEFORE final proof (same ts_gen = 1)!
        provider.tunnel_errors_by_ip.lock().unwrap().insert(
            host_v6,
            super::super::tailscale::TunnelProofError::IpForwardingEnabled,
        );

        let enc_reject = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg3).await;
            ws_send_bin(&mut ws, proof_frame).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        let plain = recs.receive(&enc_reject).unwrap().unwrap();
        assert_eq!(
            channel::decode_pre_hello_reject(&plain),
            Some(channel::TailscaleRejectReason::Unavailable)
        );
        let mut saw_midflight_feedback = false;
        pump_relay_until_cond(&mut relay, |relay| {
            let feedback = relay.routes.as_mut().unwrap().take_tailscale_feedback();
            if feedback.iter().any(|fb| {
                !fb.confirmed_owner_change
                    && fb.probe_failed
                        == Some(
                            super::super::tailscale::TailscaleIdentityUnavailable::IpForwardingEnabled,
                        )
            }) {
                saw_midflight_feedback = true;
            }
            saw_midflight_feedback
        })
        .await;
        // The sibling pending confirm must have been cancelled/closed.
        let other_closed = pump_relay_until(&mut relay, ws_recv_bin(&mut ws_other)).await;
        assert!(other_closed.is_none());
        relay.writes.wait_idle().await;
        assert!(Trust::load(relay.root.path()).unwrap().devices.is_empty());
        assert!(relay.writes.tailscale_grant().is_some());
    }

    // 2(b). Same-name / new-`if_index` interface recreation (`utun4` index 4 -> 5) on the actual
    //       accepted IP AFTER open and BEFORE final proof with NO listener refresh or generation
    //       bump MUST reject with encrypted `Unavailable`, report `TunnelProofUnavailable` (not
    //       forwarding), query `host_v4` strictly once, and write zero trust.
    {
        provider.tunnel_errors_by_ip.lock().unwrap().clear();
        provider.tunnel_if_index_by_ip.lock().unwrap().clear();
        let rev = relay.writes.tailscale_policy_revision();
        let pair_key = remote::HostKey::generate().unwrap();
        let inst_key = remote::HostKey::generate().unwrap();
        let host_pub_bytes: [u8; 32] = host_key.public.clone().try_into().unwrap();
        let (confirm_client, msg1) = channel::TailscaleConfirmClient::start(
            NoiseKeys {
                private: &pair_key.private,
                fixed_ephemeral: None,
            },
            &make_prologue(channel::TailscalePairOp::Confirm),
            host_pub_bytes,
            rev,
        )
        .unwrap();
        let (accepted, mut ws, _bc) =
            make_loopback_direct_pair(remote::RouteKind::Tailscale, true, 1).await;
        relay
            .routes
            .as_mut()
            .unwrap()
            .open_direct(accepted, &relay.machine);
        let msg2 = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg1).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        let (transport, msg3, _hname, ctx) =
            confirm_client.finish(&msg2, "RecreatedIfIndex").unwrap();
        let (_proof_init, proof_bytes) = channel::InstallationProofInitiator::start(
            NoiseKeys {
                private: &inst_key.private,
                fixed_ephemeral: None,
            },
            &ctx,
        )
        .unwrap();
        let mut recs = Records::new(transport);
        recs.queue(channel::encode_pre_hello_proof_request(&proof_bytes).to_vec())
            .unwrap();
        let proof_frame = recs.next_frame().unwrap().unwrap();

        // Recreate `"utun4"` at new `if_index = 5` (same IP & name, NO generation bump!).
        provider.verify_tunnel_calls.lock().unwrap().clear();
        provider
            .tunnel_if_index_by_ip
            .lock()
            .unwrap()
            .insert(host_v4, 5);

        let enc_reject = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg3).await;
            ws_send_bin(&mut ws, proof_frame).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        let plain = recs.receive(&enc_reject).unwrap().unwrap();
        assert_eq!(
            channel::decode_pre_hello_reject(&plain),
            Some(channel::TailscaleRejectReason::Unavailable)
        );
        let mut saw_index_change_feedback = false;
        pump_relay_until_cond(&mut relay, |relay| {
            let feedback = relay.routes.as_mut().unwrap().take_tailscale_feedback();
            if feedback.iter().any(|fb| {
                !fb.confirmed_owner_change
                    && fb.probe_failed
                        == Some(
                            super::super::tailscale::TailscaleIdentityUnavailable::TunnelProofUnavailable,
                        )
            }) {
                saw_index_change_feedback = true;
            }
            saw_index_change_feedback
        })
        .await;
        let calls = provider.verify_tunnel_calls.lock().unwrap().clone();
        assert_eq!(
            calls.iter().filter(|&&ip| ip == host_v4).count(),
            1,
            "final-proof verification must query actual local IP strictly once"
        );
        assert_eq!(calls.iter().filter(|&&ip| ip == host_v6).count(), 1);
        provider.tunnel_if_index_by_ip.lock().unwrap().clear();
        relay.writes.wait_idle().await;
        assert!(Trust::load(relay.root.path()).unwrap().devices.is_empty());
        assert!(relay.writes.tailscale_grant().is_some());
    }

    // 2(c). Deterministic actor-first schedule: invoking `Event::TailscaleLocalTunnelUnavailable`
    //       directly while TWO confirm entries are pending must cancel ONLY the sibling entry and
    //       keep the exact matching entry alive (writer un-aborted, `is_magicdns_pending = false`)
    //       so its encrypted pre-commit denial always flushes before close!
    {
        provider.tunnel_errors_by_ip.lock().unwrap().clear();
        let rev = relay.writes.tailscale_policy_revision();
        let host_pub_bytes: [u8; 32] = host_key.public.clone().try_into().unwrap();
        let open_pending = |key: &remote::HostKey| {
            channel::TailscaleConfirmClient::start(
                NoiseKeys {
                    private: &key.private,
                    fixed_ephemeral: None,
                },
                &make_prologue(channel::TailscalePairOp::Confirm),
                host_pub_bytes,
                rev.clone(),
            )
            .unwrap()
        };
        let k1 = remote::HostKey::generate().unwrap();
        let k2 = remote::HostKey::generate().unwrap();
        let (_c1, m1) = open_pending(&k1);
        let (_c2, m2) = open_pending(&k2);
        let (acc1, mut ws1, _bc1) =
            make_loopback_direct_pair(remote::RouteKind::Tailscale, true, 1).await;
        relay
            .routes
            .as_mut()
            .unwrap()
            .open_direct(acc1, &relay.machine);
        let _r1 = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws1, m1).await;
            ws_recv_bin(&mut ws1).await.unwrap()
        })
        .await;
        let (acc2, mut ws2, _bc2) =
            make_loopback_direct_pair(remote::RouteKind::Tailscale, true, 1).await;
        relay
            .routes
            .as_mut()
            .unwrap()
            .open_direct(acc2, &relay.machine);
        let _r2 = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws2, m2).await;
            ws_recv_bin(&mut ws2).await.unwrap()
        })
        .await;

        let pending: Vec<(u32, u64)> = relay
            .routes
            .as_ref()
            .unwrap()
            .entries
            .iter()
            .filter(|(_, e)| e.is_magicdns_pending)
            .map(|(&id, e)| (id, e.instance))
            .collect();
        assert_eq!(pending.len(), 2);
        let (target_id, target_inst) = pending[0];
        let (other_id, _) = pending[1];
        let same_owner_local = provider.local.lock().unwrap().as_ref().unwrap().clone();
        relay.routes.as_mut().unwrap().handle(
            Event::TailscaleLocalTunnelUnavailable {
                channel: target_id,
                instance: target_inst,
                local: Box::new(same_owner_local),
                err: super::super::tailscale::TailscaleIdentityUnavailable::IpForwardingEnabled,
            },
            &mut relay.machine,
            &relay.pairing_window,
            relay.root.path(),
            &Clock::default(),
            &relay.events,
        );
        let entries = &relay.routes.as_ref().unwrap().entries;
        assert!(
            !entries.contains_key(&other_id),
            "other pending MagicDNS entry must be cancelled"
        );
        let target_entry = entries
            .get(&target_id)
            .expect("exact matching entry must remain alive so its writer can flush refusal");
        assert!(!target_entry.is_magicdns_pending);
        assert!(target_entry.pair.is_none());
        let _ = relay.routes.as_mut().unwrap().take_tailscale_feedback();
        relay.routes.as_mut().unwrap().closed(target_id);
        drop((ws1, ws2));
    }

    // 3. Mixed-family host where IPv6 conventional bind succeeds (`listeners_verified = false`)
    //    while IPv4 accepted socket keeps per-connection proof (`meta.tunnel_verified = true`):
    //    (a) MagicDNS name pairing on verified IPv4 is rejected (`Unavailable`);
    //    (b) an already-paired explicit device reconnecting on verified IPv4 STILL learns its
    //        verified Tailscale node in the background, and revoking that key blocks that node!
    {
        provider.tunnel_errors_by_ip.lock().unwrap().clear();
        listeners_verified.store(false, Ordering::Release);

        // (a) Name pairing rejected even when provider IPs verify, because listener flag is false.
        let (_, msg1) = channel::TailscalePreviewClient::start(
            None,
            &make_prologue(channel::TailscalePairOp::Preview),
        )
        .unwrap();
        let (accepted, mut ws, _bc) =
            make_loopback_direct_pair(remote::RouteKind::Tailscale, true, 1).await;
        relay
            .routes
            .as_mut()
            .unwrap()
            .open_direct(accepted, &relay.machine);
        let reply = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws, msg1).await;
            ws_recv_bin(&mut ws).await.unwrap()
        })
        .await;
        assert_eq!(reply, channel::TailscaleRejectReason::Unavailable.frame());

        // (b) Explicitly paired device reconnecting over verified IPv4 (`meta.tunnel_verified = true`)
        //     learns its verified Tailscale node even while `listeners_verified == false`!
        let explicit_key = remote::HostKey::generate().unwrap();
        let explicit_pub = remote::encode_key(&explicit_key.public);
        let explicit_fp = remote::fingerprint(&explicit_key.public);
        relay
            .machine
            .trust
            .record_paired_for_host(
                Some(&host_pub),
                &explicit_key.public,
                "ExplicitMac".into(),
                chrono::Utc::now(),
            )
            .unwrap();
        relay.machine.trust.save(relay.root.path()).unwrap();
        let (client_conn, connect_msg) = BrowserConnect::start(
            NoiseKeys {
                private: &explicit_key.private,
                fixed_ephemeral: None,
            },
            &host_key.public,
        )
        .unwrap();
        let (accepted_exp, mut ws_exp, _bc_exp) =
            make_loopback_direct_pair(remote::RouteKind::Tailscale, true, 1).await;
        relay
            .routes
            .as_mut()
            .unwrap()
            .open_direct(accepted_exp, &relay.machine);
        let msg2 = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws_exp, connect_msg).await;
            ws_recv_bin(&mut ws_exp).await.unwrap()
        })
        .await;
        let (transport, _context) = client_conn.accept_with_context(&msg2).unwrap();
        let mut exp_recs = Records::new(transport);
        exp_recs
            .queue(
                serde_json::to_vec(&companion::ClientMessage::Hello(companion::Hello {
                    client: "runner".into(),
                    versions: vec![1],
                    build: "test".into(),
                }))
                .unwrap(),
            )
            .unwrap();
        let hello_frame = exp_recs.next_frame().unwrap().unwrap();
        let welcome_frame = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws_exp, hello_frame).await;
            ws_recv_bin(&mut ws_exp).await.unwrap()
        })
        .await;
        let _ = exp_recs.receive(&welcome_frame).unwrap().unwrap();
        // Wait for `Event::Authenticated` to process and spawn background node learning on the
        // verified IPv4 socket, then wait for the background writer task to persist the binding.
        pump_relay_until_cond(&mut relay, |relay| {
            relay
                .machine
                .trust
                .devices
                .iter()
                .any(|d| d.public_key == explicit_pub && d.kind == remote::DeviceKind::Computer)
        })
        .await;
        let learn_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            let next_trust = Trust::load(relay.root.path()).unwrap();
            if matches!(
                next_trust.parse_tailscale_admission(&host_pub),
                super::super::trust::FieldState::Valid(ts)
                    if ts.node_bindings.contains_key(&explicit_pub)
            ) {
                break;
            }
            assert!(
                tokio::time::Instant::now() < learn_deadline,
                "verified IPv4 explicit reconnect must still learn Tailscale node when IPv6 is conventional"
            );
            tokio::task::yield_now().await;
            relay.writes.wait_idle().await;
        }

        // Revoking that key (passing NO external node list) must pick up the learned node and
        // report `tailscale_node_blocked == true`!
        relay.writes.register_pending_revoke_with_nodes(
            relay.machine.identity_generation,
            host_pub.clone(),
            explicit_pub.clone(),
            explicit_fp,
            None,
            &[],
        );
        let (rev_receipt, cov) = relay
            .writes
            .commit_pending_revoke(
                relay.machine.identity_generation,
                host_pub.clone(),
                explicit_pub,
                relay.machine.trust.clone(),
                relay.root.path().to_path_buf(),
            )
            .await
            .unwrap();
        relay
            .writes
            .reconcile_receipt(&rev_receipt, &mut relay.machine);
        assert!(
            cov.tailscale_node_blocked,
            "revoke after verified-IPv4 explicit reconnect must block the learned Tailscale node"
        );
    }

    // 4. Confirmed owner change MUST still clear the saved grant even when the second IP has
    //    forwarding enabled, AND on an actor-first schedule before flush BOTH
    //    `TailscaleLocalTunnelUnavailable` and `TailscaleConfirmedOwnerChange` must keep the
    //    exact matching entry alive (writer un-aborted) while cancelling sibling pending entries!
    for use_direct_owner_change_event in [false, true] {
        provider.tunnel_errors_by_ip.lock().unwrap().clear();
        provider
            .local
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .scope
            .owner_user_id = 42;
        // Step 3 revoked `nCli1`; use a fresh unrevoked client node `nCli2` for Step 4.
        provider
            .peer
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .stable_node_id = "nCli2".into();
        listeners_verified.store(true, Ordering::Release);
        if relay.writes.tailscale_grant().is_none() {
            let policy_gen = relay.machine.advance_tailscale_policy_generation();
            relay.writes.sync_tailscale_policy_generation(policy_gen);
            let receipt = relay
                .writes
                .set_tailscale_owner_grant(
                    relay.machine.identity_generation,
                    host_pub.clone(),
                    Some(grant.clone()),
                    policy_gen,
                    relay.machine.trust.clone(),
                    relay.root.path().to_path_buf(),
                )
                .await
                .unwrap();
            relay.writes.reconcile_receipt(&receipt, &mut relay.machine);
        }
        let rev = relay.writes.tailscale_policy_revision();
        let host_pub_bytes: [u8; 32] = host_key.public.clone().try_into().unwrap();
        let mut step4_prologue = make_prologue(channel::TailscalePairOp::Confirm);
        step4_prologue.client_node_id = "nCli2".into();
        let k1 = remote::HostKey::generate().unwrap();
        let k2 = remote::HostKey::generate().unwrap();
        let (_c1, m1) = channel::TailscaleConfirmClient::start(
            NoiseKeys {
                private: &k1.private,
                fixed_ephemeral: None,
            },
            &step4_prologue,
            host_pub_bytes,
            rev.clone(),
        )
        .unwrap();
        let (_c2, m2) = channel::TailscaleConfirmClient::start(
            NoiseKeys {
                private: &k2.private,
                fixed_ephemeral: None,
            },
            &step4_prologue,
            host_pub_bytes,
            rev,
        )
        .unwrap();
        let (acc1, mut ws1, _bc1) =
            make_loopback_direct_pair(remote::RouteKind::Tailscale, true, 1).await;
        relay
            .routes
            .as_mut()
            .unwrap()
            .open_direct(acc1, &relay.machine);
        let _r1 = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws1, m1).await;
            ws_recv_bin(&mut ws1).await.unwrap()
        })
        .await;
        let (acc2, mut ws2, _bc2) =
            make_loopback_direct_pair(remote::RouteKind::Tailscale, true, 1).await;
        relay
            .routes
            .as_mut()
            .unwrap()
            .open_direct(acc2, &relay.machine);
        let _r2 = pump_relay_until(&mut relay, async {
            ws_send_bin(&mut ws2, m2).await;
            ws_recv_bin(&mut ws2).await.unwrap()
        })
        .await;

        let pending: Vec<(u32, u64)> = relay
            .routes
            .as_ref()
            .unwrap()
            .entries
            .iter()
            .filter(|(_, e)| e.is_magicdns_pending)
            .map(|(&id, e)| (id, e.instance))
            .collect();
        assert_eq!(pending.len(), 2);
        let (target_id, target_inst) = pending[0];
        let (other_id, _) = pending[1];

        let event = if use_direct_owner_change_event {
            Event::TailscaleConfirmedOwnerChange {
                channel: target_id,
                instance: target_inst,
            }
        } else {
            provider.tunnel_errors_by_ip.lock().unwrap().insert(
                host_v6,
                super::super::tailscale::TunnelProofError::IpForwardingEnabled,
            );
            provider
                .local
                .lock()
                .unwrap()
                .as_mut()
                .unwrap()
                .scope
                .owner_user_id = 999;
            let changed_owner_local = provider.local.lock().unwrap().as_ref().unwrap().clone();
            Event::TailscaleLocalTunnelUnavailable {
                channel: target_id,
                instance: target_inst,
                local: Box::new(changed_owner_local),
                err: super::super::tailscale::TailscaleIdentityUnavailable::IpForwardingEnabled,
            }
        };
        relay.routes.as_mut().unwrap().handle(
            event,
            &mut relay.machine,
            &relay.pairing_window,
            relay.root.path(),
            &Clock::default(),
            &relay.events,
        );
        let entries = &relay.routes.as_ref().unwrap().entries;
        assert!(!entries.contains_key(&other_id));
        let target_entry = entries
            .get(&target_id)
            .expect("owner-change terminal event must keep matching entry alive for refusal flush");
        assert!(!target_entry.is_magicdns_pending);
        assert!(target_entry.pair.is_none());
        let feedback = relay.routes.as_mut().unwrap().take_tailscale_feedback();
        assert!(feedback.iter().any(|fb| fb.confirmed_owner_change));
        assert!(
            relay.writes.tailscale_grant().is_none(),
            "confirmed owner change must clear saved grant"
        );
        let clear_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            let persisted = Trust::load(relay.root.path()).unwrap();
            if matches!(
                persisted.parse_tailscale_admission(&host_pub),
                super::super::trust::FieldState::Absent
                    | super::super::trust::FieldState::Valid(
                        super::super::trust::TailscaleAdmissionRecord {
                            owner_grant: None,
                            ..
                        }
                    )
            ) {
                break;
            }
            assert!(
                tokio::time::Instant::now() < clear_deadline,
                "confirmed owner change must persist cleared grant on disk"
            );
            tokio::task::yield_now().await;
            relay.writes.wait_idle().await;
        }
        relay.routes.as_mut().unwrap().closed(target_id);
        drop((ws1, ws2));
    }
}
