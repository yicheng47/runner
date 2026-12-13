use chrono::{DateTime, Utc};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{watch, Notify};

pub(super) const DEBOUNCE: Duration = Duration::from_millis(300);
pub(super) const MAX_DEBOUNCE: Duration = Duration::from_millis(1500);
pub(super) const CLOCK_CHECK_INTERVAL: Duration = Duration::from_secs(2);
#[cfg(any(target_os = "macos", test))]
pub(super) const SLEEP_CLOSE_BUDGET: Duration = Duration::from_millis(1200);
#[cfg(target_os = "macos")]
pub(super) const SLEEP_ACK_TIMEOUT: Duration = Duration::from_secs(2);
#[cfg(target_os = "macos")]
const STARTUP_DARK_WAKE_RECHECK_DELAY: Duration = Duration::from_millis(500);
const SUSPEND_GAP: Duration = Duration::from_secs(3);

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SleepOrigin {
    WillSleep,
    StartupDarkWake,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PowerSnapshot {
    pub sleeping: bool,
    pub generation: u64,
    pub last_sleep_gen: u64,
    #[cfg(any(target_os = "macos", test))]
    pub origin: Option<SleepOrigin>,
    pub last_sleep_deadline: Option<tokio::time::Instant>,
}

impl PowerSnapshot {
    pub(super) fn awake() -> Self {
        Self {
            sleeping: false,
            generation: 0,
            last_sleep_gen: 0,
            #[cfg(any(target_os = "macos", test))]
            origin: None,
            last_sleep_deadline: None,
        }
    }

    pub(super) fn close_deadline(&self) -> tokio::time::Instant {
        self.last_sleep_deadline
            .unwrap_or_else(tokio::time::Instant::now)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CloseOutcome {
    Sent,
    TimedOut,
    AlreadyClosed,
}

#[cfg(any(target_os = "macos", test))]
pub(super) trait AckSink: Send + Sync {
    fn allow_power_change(&self, port: u32, notification_id: isize);
    fn close_service(&self, port: u32);
}

#[cfg(any(target_os = "macos", test))]
struct PowerPortState {
    root_port: Option<u32>,
    next_sleep_seq: u64,
    pending_sleep: Option<(u64, isize)>,
}

#[cfg(any(target_os = "macos", test))]
pub(super) struct PowerPort {
    state: Mutex<PowerPortState>,
    sink: Arc<dyn AckSink>,
}

#[cfg(any(target_os = "macos", test))]
impl PowerPort {
    pub(super) fn new(sink: Arc<dyn AckSink>) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(PowerPortState {
                root_port: None,
                next_sleep_seq: 0,
                pending_sleep: None,
            }),
            sink,
        })
    }

    pub(super) fn set_root_port(&self, port: u32) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.root_port = Some(port);
    }

    pub(super) fn allow_immediate(&self, notification_id: isize) {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(port) = state.root_port {
            self.sink.allow_power_change(port, notification_id);
        }
    }

    pub(super) fn begin_sleep(self: &Arc<Self>, notification_id: isize) -> Option<(SleepAck, u64)> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let port = state.root_port?;
        if let Some((_, previous_id)) = state.pending_sleep.take() {
            self.sink.allow_power_change(port, previous_id);
        }
        state.next_sleep_seq += 1;
        let sleep_seq = state.next_sleep_seq;
        state.pending_sleep = Some((sleep_seq, notification_id));
        Some((
            SleepAck {
                port: Some(self.clone()),
                sleep_seq,
            },
            sleep_seq,
        ))
    }

    pub(super) fn ack(&self, sleep_seq: u64) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(port) = state.root_port else {
            return false;
        };
        if matches!(state.pending_sleep, Some((seq, _)) if seq == sleep_seq) {
            let (_, notification_id) = state.pending_sleep.take().unwrap();
            self.sink.allow_power_change(port, notification_id);
            true
        } else {
            false
        }
    }

    pub(super) fn close(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let port = state.root_port.take();
        let pending = state.pending_sleep.take();
        if let Some(port) = port {
            if let Some((_, notification_id)) = pending {
                self.sink.allow_power_change(port, notification_id);
            }
            self.sink.close_service(port);
        }
    }
}

pub(super) struct SleepAck {
    #[cfg(any(target_os = "macos", test))]
    port: Option<Arc<PowerPort>>,
    #[cfg(any(target_os = "macos", test))]
    sleep_seq: u64,
}

impl SleepAck {
    pub(super) fn complete(mut self) {
        self.finish();
    }

    fn finish(&mut self) {
        #[cfg(any(target_os = "macos", test))]
        if let Some(port) = self.port.take() {
            port.ack(self.sleep_seq);
        }
    }
}

impl Drop for SleepAck {
    fn drop(&mut self) {
        self.finish();
    }
}

#[cfg(any(target_os = "macos", test))]
type FullWakeProbe = Arc<dyn Fn() -> Option<bool> + Send + Sync>;

struct SignalState {
    probe_seq: u64,
    cleared_at_seq: u64,
    snapshot: PowerSnapshot,
    pending_ack: Option<(u64, SleepAck)>,
}

pub(super) struct Signal {
    state: Mutex<SignalState>,
    probe_notify: Notify,
    network_tx: watch::Sender<u64>,
    power_tx: watch::Sender<PowerSnapshot>,
    #[cfg(any(target_os = "macos", test))]
    full_wake_probe: FullWakeProbe,
}

impl Default for Signal {
    fn default() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::with_full_wake_probe(Arc::new(platform::macos_system_is_full_wake))
        }
        #[cfg(all(not(target_os = "macos"), test))]
        {
            Self::with_full_wake_probe(Arc::new(|| None))
        }
        #[cfg(not(any(target_os = "macos", test)))]
        {
            let snapshot = PowerSnapshot::awake();
            let (power_tx, _) = watch::channel(snapshot);
            let (network_tx, _) = watch::channel(0u64);
            Self {
                state: Mutex::new(SignalState {
                    probe_seq: 0,
                    cleared_at_seq: 0,
                    snapshot,
                    pending_ack: None,
                }),
                probe_notify: Notify::new(),
                network_tx,
                power_tx,
            }
        }
    }
}

impl Signal {
    #[cfg(any(target_os = "macos", test))]
    pub(super) fn with_full_wake_probe(full_wake_probe: FullWakeProbe) -> Self {
        let snapshot = PowerSnapshot::awake();
        let (power_tx, _) = watch::channel(snapshot);
        let (network_tx, _) = watch::channel(0u64);
        Self {
            state: Mutex::new(SignalState {
                probe_seq: 0,
                cleared_at_seq: 0,
                snapshot,
                pending_ack: None,
            }),
            probe_notify: Notify::new(),
            network_tx,
            power_tx,
            full_wake_probe,
        }
    }

    pub(super) fn subscribe_power(&self) -> watch::Receiver<PowerSnapshot> {
        self.power_tx.subscribe()
    }

    pub(super) fn subscribe_network(&self) -> watch::Receiver<u64> {
        self.network_tx.subscribe()
    }

    pub(super) fn is_sleeping(&self) -> bool {
        self.power_tx.borrow().sleeping
    }

    fn probe_state(&self) -> (u64, u64) {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        (state.probe_seq, state.cleared_at_seq)
    }

    pub(super) fn fire(&self) {
        let notify = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.snapshot.sleeping {
                false
            } else {
                state.probe_seq += 1;
                let seq = state.probe_seq;
                self.network_tx.send_replace(seq);
                true
            }
        };
        if notify {
            self.probe_notify.notify_one();
        }
    }

    #[cfg(any(target_os = "macos", test))]
    pub(super) fn enter_sleep(
        &self,
        origin: SleepOrigin,
        ack: Option<SleepAck>,
        deadline: Option<tokio::time::Instant>,
    ) -> PowerSnapshot {
        let (snapshot, superseded) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let next_gen = state.snapshot.generation + 1;
            let snapshot = PowerSnapshot {
                sleeping: true,
                generation: next_gen,
                last_sleep_gen: next_gen,
                origin: Some(origin),
                last_sleep_deadline: deadline,
            };
            state.snapshot = snapshot;
            state.cleared_at_seq = state.probe_seq;
            let superseded = state.pending_ack.take();
            if let Some(ack) = ack {
                state.pending_ack = Some((next_gen, ack));
            }
            self.power_tx.send_replace(snapshot);
            (snapshot, superseded)
        };
        drop(superseded);
        self.probe_notify.notify_one();
        snapshot
    }

    #[cfg(any(target_os = "macos", test))]
    pub(super) fn enter_wake(&self) -> PowerSnapshot {
        let (snapshot, superseded) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let next_gen = state.snapshot.generation + 1;
            let snapshot = PowerSnapshot {
                sleeping: false,
                generation: next_gen,
                last_sleep_gen: state.snapshot.last_sleep_gen,
                origin: None,
                last_sleep_deadline: state.snapshot.last_sleep_deadline,
            };
            state.snapshot = snapshot;
            let superseded = state.pending_ack.take();
            self.power_tx.send_replace(snapshot);
            (snapshot, superseded)
        };
        drop(superseded);
        self.probe_notify.notify_one();
        snapshot
    }

    pub(super) fn take_sleep_ack(&self, generation: u64) -> Option<SleepAck> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(state.pending_ack, Some((g, _)) if g == generation) {
            state.pending_ack.take().map(|(_, ack)| ack)
        } else {
            None
        }
    }

    pub(super) fn drop_ack_before(&self, generation: u64) {
        let superseded = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state
                .pending_ack
                .as_ref()
                .is_some_and(|(g, _)| *g < generation)
            {
                state.pending_ack.take()
            } else {
                None
            }
        };
        drop(superseded);
    }

    #[cfg(any(target_os = "macos", test))]
    pub(super) fn apply_startup_dark_wake(&self, is_full_wake: Option<bool>) -> bool {
        let applied = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.snapshot.generation == 0 && is_full_wake == Some(false) {
                let snapshot = PowerSnapshot {
                    sleeping: true,
                    generation: 1,
                    last_sleep_gen: 1,
                    origin: Some(SleepOrigin::StartupDarkWake),
                    last_sleep_deadline: None,
                };
                state.snapshot = snapshot;
                state.cleared_at_seq = state.probe_seq;
                self.power_tx.send_replace(snapshot);
                true
            } else {
                false
            }
        };
        if applied {
            self.probe_notify.notify_one();
        }
        applied
    }

    #[cfg(any(target_os = "macos", test))]
    pub(super) fn recheck_startup_dark_wake_if_gen(
        &self,
        expected_gen: u64,
        is_full_wake: Option<bool>,
    ) -> bool {
        if is_full_wake != Some(true) {
            return false;
        }
        let woke = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.snapshot.generation == expected_gen
                && state.snapshot.sleeping
                && state.snapshot.origin == Some(SleepOrigin::StartupDarkWake)
            {
                let next_gen = state.snapshot.generation + 1;
                let snapshot = PowerSnapshot {
                    sleeping: false,
                    generation: next_gen,
                    last_sleep_gen: state.snapshot.last_sleep_gen,
                    origin: None,
                    last_sleep_deadline: state.snapshot.last_sleep_deadline,
                };
                state.snapshot = snapshot;
                self.power_tx.send_replace(snapshot);
                true
            } else {
                false
            }
        };
        if woke {
            self.probe_notify.notify_one();
        }
        woke
    }

    #[cfg(any(target_os = "macos", test))]
    pub(super) fn recheck_startup_dark_wake(&self) -> bool {
        {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !state.snapshot.sleeping
                || state.snapshot.origin != Some(SleepOrigin::StartupDarkWake)
            {
                return false;
            }
        }
        if (self.full_wake_probe)() != Some(true) {
            return false;
        }
        let woke = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.snapshot.sleeping
                && state.snapshot.origin == Some(SleepOrigin::StartupDarkWake)
            {
                let next_gen = state.snapshot.generation + 1;
                let snapshot = PowerSnapshot {
                    sleeping: false,
                    generation: next_gen,
                    last_sleep_gen: state.snapshot.last_sleep_gen,
                    origin: None,
                    last_sleep_deadline: state.snapshot.last_sleep_deadline,
                };
                state.snapshot = snapshot;
                self.power_tx.send_replace(snapshot);
                true
            } else {
                false
            }
        };
        if woke {
            self.probe_notify.notify_one();
        }
        woke
    }

    #[cfg(not(any(target_os = "macos", test)))]
    pub(super) fn recheck_startup_dark_wake(&self) -> bool {
        false
    }
}

pub(super) fn wall_gap_jumped(
    wall_before: DateTime<Utc>,
    wall_after: DateTime<Utc>,
    mono_before: tokio::time::Instant,
    mono_after: tokio::time::Instant,
    watch_clock: bool,
) -> bool {
    if !watch_clock {
        return false;
    }
    let mono_elapsed = mono_after.saturating_duration_since(mono_before);
    let wall_elapsed = wall_after.signed_duration_since(wall_before);
    let gap = chrono::Duration::from_std(SUSPEND_GAP).expect("valid constant duration");
    let mono_wall = chrono::Duration::from_std(mono_elapsed).unwrap_or(chrono::Duration::MAX);
    mono_wall
        .checked_add(&gap)
        .is_none_or(|limit| wall_elapsed > limit)
        || wall_elapsed < -gap
}

pub(super) fn clock_jumped(
    wall_before: DateTime<Utc>,
    wall_after: DateTime<Utc>,
    mono_before: tokio::time::Instant,
    mono_after: tokio::time::Instant,
    watch_clock: bool,
) -> bool {
    wall_gap_jumped(
        wall_before,
        wall_after,
        mono_before,
        mono_after,
        watch_clock,
    ) || (watch_clock
        && mono_after.saturating_duration_since(mono_before) >= CLOCK_CHECK_INTERVAL + SUSPEND_GAP)
}

pub(super) struct Watcher {
    signal: Arc<Signal>,
    power_rx: watch::Receiver<PowerSnapshot>,
    seen: u64,
    seen_sleep_gen: u64,
    burst_start: Option<tokio::time::Instant>,
    settle_at: Option<tokio::time::Instant>,
    _platform: Option<platform::PlatformWatcher>,
}

const _: fn() = || {
    fn assert_send<T: Send>() {}
    assert_send::<Watcher>();
};

impl Watcher {
    pub(super) fn new_with_signal(signal: Arc<Signal>, native: bool) -> Self {
        let platform = native.then(|| platform::PlatformWatcher::new(signal.clone()));
        let mut power_rx = signal.subscribe_power();
        let snap = *power_rx.borrow_and_update();
        let (seen, _) = signal.probe_state();
        Self {
            signal,
            power_rx,
            seen,
            seen_sleep_gen: snap.last_sleep_gen,
            burst_start: None,
            settle_at: None,
            _platform: platform,
        }
    }

    pub(super) fn fire(&self) {
        self.signal.fire();
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(super) fn has_macos_store(&self) -> bool {
        self._platform
            .as_ref()
            .is_some_and(platform::PlatformWatcher::has_store)
    }

    pub(super) async fn next(&mut self) {
        loop {
            let snap = *self.power_rx.borrow_and_update();
            if snap.sleeping {
                self.burst_start = None;
                self.settle_at = None;
                self.seen_sleep_gen = snap.last_sleep_gen;
                self.seen = self.signal.probe_state().0;
                if self.power_rx.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
                continue;
            }
            if snap.last_sleep_gen > self.seen_sleep_gen {
                self.burst_start = None;
                self.settle_at = None;
                self.seen_sleep_gen = snap.last_sleep_gen;
            }
            let notified = self.signal.probe_notify.notified();
            let (current, cleared) = self.signal.probe_state();
            if self.seen < cleared {
                self.seen = cleared;
                self.burst_start = None;
                self.settle_at = None;
            }
            if current != self.seen {
                self.seen = current;
                let now = tokio::time::Instant::now();
                let start = *self.burst_start.get_or_insert(now);
                let cap = start + MAX_DEBOUNCE;
                self.settle_at = Some((now + DEBOUNCE).min(cap));
            }
            if let Some(settle) = self.settle_at {
                if tokio::time::Instant::now() >= settle {
                    let latest = *self.power_rx.borrow();
                    if latest.sleeping || latest.last_sleep_gen > self.seen_sleep_gen {
                        continue;
                    }
                    self.burst_start = None;
                    self.settle_at = None;
                    return;
                }
                tokio::select! {
                    biased;
                    changed = self.power_rx.changed() => {
                        if changed.is_err() {
                            std::future::pending::<()>().await;
                        }
                        continue;
                    }
                    _ = tokio::time::sleep_until(settle) => {
                        let latest = *self.power_rx.borrow();
                        if latest.sleeping || latest.last_sleep_gen > self.seen_sleep_gen {
                            continue;
                        }
                        let (current, cleared) = self.signal.probe_state();
                        if self.seen < cleared {
                            self.seen = cleared;
                            self.burst_start = None;
                            self.settle_at = None;
                            continue;
                        }
                        let now = tokio::time::Instant::now();
                        let cap = self.burst_start.unwrap_or(now) + MAX_DEBOUNCE;
                        if current != self.seen && now < cap {
                            self.seen = current;
                            self.settle_at = Some((now + DEBOUNCE).min(cap));
                            continue;
                        }
                        self.seen = current;
                        self.burst_start = None;
                        self.settle_at = None;
                        return;
                    }
                    _ = notified => continue,
                }
            } else {
                tokio::select! {
                    biased;
                    changed = self.power_rx.changed() => {
                        if changed.is_err() {
                            std::future::pending::<()>().await;
                        }
                    }
                    _ = notified => {}
                }
            }
        }
    }
}

#[cfg(any(target_os = "macos", test))]
pub(super) const K_IO_MESSAGE_CAN_SYSTEM_SLEEP: u32 = 0xe000_0270;
#[cfg(any(target_os = "macos", test))]
pub(super) const K_IO_MESSAGE_SYSTEM_WILL_SLEEP: u32 = 0xe000_0280;
#[cfg(any(target_os = "macos", test))]
pub(super) const K_IO_MESSAGE_SYSTEM_WILL_NOT_SLEEP: u32 = 0xe000_0290;
#[cfg(any(target_os = "macos", test))]
pub(super) const K_IO_MESSAGE_SYSTEM_HAS_POWERED_ON: u32 = 0xe000_0300;

#[cfg(any(target_os = "macos", test))]
pub(super) fn handle_power_message(
    signal: &Signal,
    port: &Arc<PowerPort>,
    active: bool,
    message_type: u32,
    message_argument: isize,
    schedule_fallback: impl FnOnce(Arc<PowerPort>, u64),
) {
    match message_type {
        K_IO_MESSAGE_CAN_SYSTEM_SLEEP => {
            port.allow_immediate(message_argument);
        }
        K_IO_MESSAGE_SYSTEM_WILL_NOT_SLEEP => {}
        K_IO_MESSAGE_SYSTEM_WILL_SLEEP => {
            if !active {
                port.allow_immediate(message_argument);
                return;
            }
            let Some((ack, sleep_seq)) = port.begin_sleep(message_argument) else {
                return;
            };
            schedule_fallback(port.clone(), sleep_seq);
            let deadline = tokio::time::Instant::now() + SLEEP_CLOSE_BUDGET;
            signal.enter_sleep(SleepOrigin::WillSleep, Some(ack), Some(deadline));
        }
        K_IO_MESSAGE_SYSTEM_HAS_POWERED_ON => {
            if !active {
                return;
            }
            signal.enter_wake();
        }
        _ => {}
    }
}

#[cfg(any(target_os = "macos", test))]
const MACOS_GLOBAL_STORE_KEYS: &[&str] = &[
    "State:/Network/Global/IPv4",
    "State:/Network/Global/IPv6",
    "State:/Network/Global/Proxies",
];

#[cfg(any(target_os = "macos", test))]
const IGNORED_MACOS_INTERFACE_PREFIXES: &[&str] = &[
    "awdl", "llw", "ap", "anpi", "lo", "bridge", "gif", "stf", "xhc", "pktap", "feth", "vmenet",
];

#[cfg(any(target_os = "macos", test))]
fn starts_with_ascii_case(value: &str, prefix: &str) -> bool {
    value
        .as_bytes()
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
}

#[cfg(any(target_os = "macos", test))]
fn macos_store_key_relevant(key: &str) -> bool {
    if MACOS_GLOBAL_STORE_KEYS.contains(&key) {
        return true;
    }
    let Some(rest) = key.strip_prefix("State:/Network/Interface/") else {
        return false;
    };
    let Some((iface, kind)) = rest.split_once('/') else {
        return false;
    };
    if iface.is_empty() || !matches!(kind, "Link" | "IPv4" | "IPv6") {
        return false;
    }
    if starts_with_ascii_case(iface, "utun") {
        return kind == "IPv4";
    }
    !IGNORED_MACOS_INTERFACE_PREFIXES
        .iter()
        .any(|prefix| starts_with_ascii_case(iface, prefix))
}

#[cfg(any(target_os = "macos", test))]
fn macos_store_keys_relevant<I, S>(keys: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    keys.into_iter()
        .any(|key| macos_store_key_relevant(key.as_ref()))
}

#[cfg(target_os = "macos")]
mod platform {
    use super::{
        handle_power_message, AckSink, PowerPort, Signal, SLEEP_ACK_TIMEOUT,
        STARTUP_DARK_WAKE_RECHECK_DELAY,
    };
    use std::{
        ffi::c_void,
        ptr::{null, null_mut},
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc, Weak,
        },
    };

    pub(super) const STORE_KEYS: &[&str] = super::MACOS_GLOBAL_STORE_KEYS;

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const MAX_STORE_KEY_BYTES: usize = 4096;
    const K_CF_NUMBER_SINT64_TYPE: isize = 4;
    const K_IOPM_SYSTEM_CAPABILITY_GRAPHICS: i64 = 0x02;
    const QOS_CLASS_UTILITY: isize = 0x11;
    const DISPATCH_TIME_NOW: u64 = 0;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CFRange {
        location: isize,
        length: isize,
    }

    #[repr(C)]
    struct CFArrayCallBacks([usize; 5]);

    #[repr(C)]
    struct SCDynamicStoreContext {
        version: isize,
        info: *mut c_void,
        retain: Option<unsafe extern "C" fn(*const c_void) -> *const c_void>,
        release: Option<unsafe extern "C" fn(*const c_void)>,
        copy_description: Option<unsafe extern "C" fn(*const c_void) -> *const c_void>,
    }

    type StoreCallback = Option<
        unsafe extern "C" fn(store: *mut c_void, changed_keys: *const c_void, info: *mut c_void),
    >;
    type PowerCallback = unsafe extern "C" fn(
        refcon: *mut c_void,
        service: u32,
        message_type: u32,
        message_argument: *mut c_void,
    );

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFTypeArrayCallBacks: CFArrayCallBacks;
        fn CFGetTypeID(cf: *const c_void) -> usize;
        fn CFArrayGetTypeID() -> usize;
        fn CFStringGetTypeID() -> usize;
        fn CFStringCreateWithBytes(
            alloc: *const c_void,
            bytes: *const u8,
            num_bytes: isize,
            encoding: u32,
            is_external_representation: u8,
        ) -> *const c_void;
        fn CFStringGetLength(the_string: *const c_void) -> isize;
        fn CFStringGetBytes(
            the_string: *const c_void,
            range: CFRange,
            encoding: u32,
            loss_byte: u8,
            is_external_representation: u8,
            buffer: *mut u8,
            max_buf_len: isize,
            used_buf_len: *mut isize,
        ) -> isize;
        fn CFArrayCreate(
            allocator: *const c_void,
            values: *const *const c_void,
            num_values: isize,
            callbacks: *const CFArrayCallBacks,
        ) -> *const c_void;
        fn CFArrayGetCount(the_array: *const c_void) -> isize;
        fn CFArrayGetValueAtIndex(the_array: *const c_void, idx: isize) -> *const c_void;
        fn CFNumberGetTypeID() -> usize;
        fn CFNumberGetValue(number: *const c_void, the_type: isize, value_ptr: *mut c_void) -> u8;
        fn CFRelease(cf: *const c_void);
    }

    #[link(name = "SystemConfiguration", kind = "framework")]
    unsafe extern "C" {
        fn SCDynamicStoreCreate(
            allocator: *const c_void,
            name: *const c_void,
            callout: StoreCallback,
            context: *mut SCDynamicStoreContext,
        ) -> *mut c_void;
        fn SCDynamicStoreSetNotificationKeys(
            store: *mut c_void,
            keys: *const c_void,
            patterns: *const c_void,
        ) -> u8;
        fn SCDynamicStoreSetDispatchQueue(store: *mut c_void, queue: *mut c_void) -> u8;
    }

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IORegisterForSystemPower(
            refcon: *mut c_void,
            the_port_ref: *mut *mut c_void,
            callback: PowerCallback,
            notifier: *mut u32,
        ) -> u32;
        fn IONotificationPortSetDispatchQueue(notify: *mut c_void, queue: *mut c_void);
        fn IONotificationPortDestroy(notify: *mut c_void);
        fn IODeregisterForSystemPower(notifier: *mut u32) -> i32;
        fn IOAllowPowerChange(kernel_port: u32, notification_id: isize) -> i32;
        fn IOServiceClose(connect: u32) -> i32;
        fn IOServiceMatching(name: *const i8) -> *mut c_void;
        fn IOServiceGetMatchingService(main_port: u32, matching: *mut c_void) -> u32;
        fn IORegistryEntryCreateCFProperty(
            entry: u32,
            key: *const c_void,
            allocator: *const c_void,
            options: u32,
        ) -> *const c_void;
        fn IOObjectRelease(object: u32) -> i32;
    }

    unsafe extern "C" {
        fn dispatch_queue_create(label: *const i8, attr: *const c_void) -> *mut c_void;
        fn dispatch_get_global_queue(identifier: isize, flags: usize) -> *mut c_void;
        fn dispatch_time(when: u64, delta: i64) -> u64;
        fn dispatch_after_f(
            when: u64,
            queue: *mut c_void,
            context: *mut c_void,
            work: unsafe extern "C" fn(*mut c_void),
        );
        fn dispatch_sync_f(
            queue: *mut c_void,
            context: *mut c_void,
            work: unsafe extern "C" fn(*mut c_void),
        );
        fn dispatch_release(object: *mut c_void);
    }

    struct MacAckSink;

    impl AckSink for MacAckSink {
        fn allow_power_change(&self, port: u32, notification_id: isize) {
            unsafe {
                let _ = IOAllowPowerChange(port, notification_id);
            }
        }

        fn close_service(&self, port: u32) {
            unsafe {
                let _ = IOServiceClose(port);
            }
        }
    }

    struct IoObject(u32);

    impl Drop for IoObject {
        fn drop(&mut self) {
            if self.0 != 0 {
                unsafe {
                    let _ = IOObjectRelease(self.0);
                }
            }
        }
    }

    pub(super) fn macos_system_is_full_wake() -> Option<bool> {
        let matching = unsafe { IOServiceMatching(c"IOPMrootDomain".as_ptr()) };
        if matching.is_null() {
            return None;
        }
        // IOServiceGetMatchingService consumes one reference to `matching`.
        let service = IoObject(unsafe { IOServiceGetMatchingService(0, matching) });
        if service.0 == 0 {
            return None;
        }
        let key = cf_string("System Capabilities")?;
        let prop = unsafe { IORegistryEntryCreateCFProperty(service.0, key.0, null(), 0) };
        if prop.is_null() {
            return None;
        }
        let prop = CfRef(prop);
        if unsafe { CFGetTypeID(prop.0) != CFNumberGetTypeID() } {
            return None;
        }
        let mut caps: i64 = 0;
        let ok = unsafe {
            CFNumberGetValue(prop.0, K_CF_NUMBER_SINT64_TYPE, (&raw mut caps).cast()) != 0
        };
        ok.then_some((caps & K_IOPM_SYSTEM_CAPABILITY_GRAPHICS) != 0)
    }

    struct CallbackContext {
        signal: Arc<Signal>,
        port: Arc<PowerPort>,
        active: AtomicBool,
    }

    struct PowerWatch {
        notify_port: usize,
        notifier: u32,
        refcon: usize,
    }

    pub(super) struct PlatformWatcher {
        ctx: Arc<CallbackContext>,
        queue: usize,
        store: usize,
        power: Option<PowerWatch>,
    }

    impl PlatformWatcher {
        pub(super) fn new(signal: Arc<Signal>) -> Self {
            let ctx = Arc::new(CallbackContext {
                signal,
                port: PowerPort::new(Arc::new(MacAckSink)),
                active: AtomicBool::new(true),
            });
            let queue = unsafe {
                dispatch_queue_create(c"com.wycstudios.runner.remote-watch".as_ptr(), null())
            };
            if queue.is_null() {
                log::warn!("remote: macOS dispatch queue unavailable; using timer liveness");
                return Self {
                    ctx,
                    queue: 0,
                    store: 0,
                    power: None,
                };
            }

            let power = register_power(&ctx, queue);
            if ctx
                .signal
                .apply_startup_dark_wake(macos_system_is_full_wake())
            {
                schedule_startup_dark_wake_recheck(&ctx);
            }
            let store = register_store(&ctx, queue);

            Self {
                ctx,
                queue: queue as usize,
                store: store as usize,
                power,
            }
        }

        #[cfg(test)]
        pub(super) fn has_store(&self) -> bool {
            self.store != 0
        }
    }

    impl Drop for PlatformWatcher {
        fn drop(&mut self) {
            self.ctx.active.store(false, Ordering::Release);
            let store = self.store as *mut c_void;
            if !store.is_null() {
                unsafe {
                    let _ = SCDynamicStoreSetDispatchQueue(store, null_mut());
                }
            }
            let power = self.power.take();
            if let Some((notify_port, mut notifier)) =
                power.as_ref().map(|p| (p.notify_port, p.notifier))
            {
                unsafe {
                    if notifier != 0 {
                        let _ = IODeregisterForSystemPower(&mut notifier);
                    }
                    if notify_port != 0 {
                        IONotificationPortDestroy(notify_port as *mut c_void);
                    }
                }
            }
            let queue = self.queue as *mut c_void;
            if !queue.is_null() {
                unsafe {
                    dispatch_sync_f(queue, null_mut(), noop_dispatch);
                }
            }
            // Acknowledge any pending sleep notification strictly before closing the IOKit root port.
            self.ctx.port.close();
            if let Some(power) = power {
                unsafe {
                    drop(Arc::from_raw(power.refcon as *const CallbackContext));
                }
            }
            if !store.is_null() {
                unsafe {
                    CFRelease(store);
                }
            }
            if !queue.is_null() {
                unsafe {
                    dispatch_release(queue);
                }
            }
        }
    }

    struct CfRef(*const c_void);
    impl Drop for CfRef {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0) };
            }
        }
    }

    fn cf_string(s: &str) -> Option<CfRef> {
        let ptr = unsafe {
            CFStringCreateWithBytes(
                null(),
                s.as_ptr(),
                s.len() as isize,
                K_CF_STRING_ENCODING_UTF8,
                0,
            )
        };
        (!ptr.is_null()).then_some(CfRef(ptr))
    }

    fn cf_array(strings: &[&str]) -> Option<CfRef> {
        let mut items = Vec::with_capacity(strings.len());
        for s in strings {
            items.push(cf_string(s)?);
        }
        let raw: Vec<*const c_void> = items.iter().map(|r| r.0).collect();
        let arr = unsafe {
            CFArrayCreate(
                null(),
                raw.as_ptr(),
                raw.len() as isize,
                &raw const kCFTypeArrayCallBacks,
            )
        };
        (!arr.is_null()).then_some(CfRef(arr))
    }

    fn register_store(ctx: &Arc<CallbackContext>, queue: *mut c_void) -> *mut c_void {
        let Some(name) = cf_string("com.wycstudios.runner.remote") else {
            log::warn!("remote: SCDynamicStore name allocation failed; using timer liveness");
            return null_mut();
        };
        let Some(keys) = cf_array(STORE_KEYS) else {
            log::warn!("remote: SCDynamicStore key allocation failed; using timer liveness");
            return null_mut();
        };
        let Some(patterns) = cf_array(&[
            "State:/Network/Interface/[^/]+/Link",
            "State:/Network/Interface/[^/]+/IPv4",
            "State:/Network/Interface/[^/]+/IPv6",
        ]) else {
            log::warn!("remote: SCDynamicStore pattern allocation failed; using timer liveness");
            return null_mut();
        };
        let mut store_ctx = SCDynamicStoreContext {
            version: 0,
            info: Arc::as_ptr(ctx).cast_mut().cast(),
            retain: Some(retain_context),
            release: Some(release_context),
            copy_description: None,
        };
        let store =
            unsafe { SCDynamicStoreCreate(null(), name.0, Some(on_store_change), &mut store_ctx) };
        if store.is_null() {
            log::warn!("remote: SCDynamicStoreCreate unavailable; using timer liveness");
            return null_mut();
        }
        let configured =
            unsafe { SCDynamicStoreSetNotificationKeys(store, keys.0, patterns.0) != 0 };
        let scheduled = configured && unsafe { SCDynamicStoreSetDispatchQueue(store, queue) != 0 };
        if !scheduled {
            log::warn!("remote: SCDynamicStore notification setup failed; using timer liveness");
            unsafe { CFRelease(store) };
            return null_mut();
        }
        store
    }

    fn register_power(ctx: &Arc<CallbackContext>, queue: *mut c_void) -> Option<PowerWatch> {
        let refcon = Arc::into_raw(ctx.clone()) as *mut c_void;
        let mut notify_port: *mut c_void = null_mut();
        let mut notifier: u32 = 0;
        let root_port = unsafe {
            IORegisterForSystemPower(refcon, &mut notify_port, on_power_change, &mut notifier)
        };
        if root_port == 0 || notify_port.is_null() {
            log::warn!("remote: IORegisterForSystemPower unavailable; using timer liveness");
            unsafe {
                if notifier != 0 {
                    let _ = IODeregisterForSystemPower(&mut notifier);
                }
                if root_port != 0 {
                    let _ = IOServiceClose(root_port);
                }
                if !notify_port.is_null() {
                    IONotificationPortDestroy(notify_port);
                }
                drop(Arc::from_raw(refcon.cast::<CallbackContext>()));
            }
            return None;
        }
        ctx.port.set_root_port(root_port);
        unsafe {
            IONotificationPortSetDispatchQueue(notify_port, queue);
        }
        Some(PowerWatch {
            notify_port: notify_port as usize,
            notifier,
            refcon: refcon as usize,
        })
    }

    struct FallbackToken {
        port: Arc<PowerPort>,
        sleep_seq: u64,
    }

    fn schedule_sleep_ack_fallback(port: Arc<PowerPort>, sleep_seq: u64) {
        let queue = unsafe { dispatch_get_global_queue(QOS_CLASS_UTILITY, 0) };
        if queue.is_null() {
            return;
        }
        let when = unsafe { dispatch_time(DISPATCH_TIME_NOW, SLEEP_ACK_TIMEOUT.as_nanos() as i64) };
        let context = Box::into_raw(Box::new(FallbackToken { port, sleep_seq })).cast();
        unsafe {
            dispatch_after_f(when, queue, context, on_sleep_ack_fallback);
        }
    }

    unsafe extern "C" fn on_sleep_ack_fallback(context: *mut c_void) {
        if context.is_null() {
            return;
        }
        let token = unsafe { Box::from_raw(context.cast::<FallbackToken>()) };
        token.port.ack(token.sleep_seq);
    }

    fn schedule_startup_dark_wake_recheck(ctx: &Arc<CallbackContext>) {
        let queue = unsafe { dispatch_get_global_queue(QOS_CLASS_UTILITY, 0) };
        if queue.is_null() {
            return;
        }
        let when = unsafe {
            dispatch_time(
                DISPATCH_TIME_NOW,
                STARTUP_DARK_WAKE_RECHECK_DELAY.as_nanos() as i64,
            )
        };
        let context = Box::into_raw(Box::new(Arc::downgrade(ctx))).cast();
        unsafe {
            dispatch_after_f(when, queue, context, on_startup_dark_wake_recheck);
        }
    }

    unsafe extern "C" fn on_startup_dark_wake_recheck(context: *mut c_void) {
        if context.is_null() {
            return;
        }
        let weak = unsafe { Box::from_raw(context.cast::<Weak<CallbackContext>>()) };
        let Some(ctx) = weak.upgrade() else {
            return;
        };
        if !ctx.active.load(Ordering::Acquire) {
            return;
        }
        ctx.signal
            .recheck_startup_dark_wake_if_gen(1, macos_system_is_full_wake());
    }

    unsafe extern "C" fn retain_context(info: *const c_void) -> *const c_void {
        if !info.is_null() {
            unsafe { Arc::increment_strong_count(info.cast::<CallbackContext>()) };
        }
        info
    }

    unsafe extern "C" fn release_context(info: *const c_void) {
        if !info.is_null() {
            unsafe { Arc::decrement_strong_count(info.cast::<CallbackContext>()) };
        }
    }

    unsafe fn cf_string_to_rust(cf_str: *const c_void) -> Option<String> {
        if cf_str.is_null() || unsafe { CFGetTypeID(cf_str) != CFStringGetTypeID() } {
            return None;
        }
        let len = unsafe { CFStringGetLength(cf_str) };
        if len < 0 {
            return None;
        }
        if len == 0 {
            return Some(String::new());
        }
        let range = CFRange {
            location: 0,
            length: len,
        };
        let mut used_len: isize = 0;
        let converted = unsafe {
            CFStringGetBytes(
                cf_str,
                range,
                K_CF_STRING_ENCODING_UTF8,
                0,
                0,
                null_mut(),
                0,
                &mut used_len,
            )
        };
        if converted != len || used_len < 0 {
            return None;
        }
        let byte_len = usize::try_from(used_len).ok()?;
        if byte_len == 0 {
            return Some(String::new());
        }
        if byte_len > MAX_STORE_KEY_BYTES {
            return None;
        }
        let mut buf = vec![0u8; byte_len];
        let mut written: isize = 0;
        let converted = unsafe {
            CFStringGetBytes(
                cf_str,
                range,
                K_CF_STRING_ENCODING_UTF8,
                0,
                0,
                buf.as_mut_ptr(),
                used_len,
                &mut written,
            )
        };
        if converted != len || written < 0 {
            return None;
        }
        let written = usize::try_from(written).ok()?;
        if written > buf.len() {
            return None;
        }
        buf.truncate(written);
        String::from_utf8(buf).ok()
    }

    unsafe fn changed_keys_should_fire(changed_keys: *const c_void) -> bool {
        if changed_keys.is_null() || unsafe { CFGetTypeID(changed_keys) != CFArrayGetTypeID() } {
            return false;
        }
        let count = unsafe { CFArrayGetCount(changed_keys) };
        if count <= 0 {
            return false;
        }
        let string_type = unsafe { CFStringGetTypeID() };
        super::macos_store_keys_relevant((0..count).filter_map(|idx| {
            let value = unsafe { CFArrayGetValueAtIndex(changed_keys, idx) };
            if value.is_null() || unsafe { CFGetTypeID(value) != string_type } {
                return None;
            }
            unsafe { cf_string_to_rust(value) }
        }))
    }

    unsafe extern "C" fn on_store_change(
        _store: *mut c_void,
        changed_keys: *const c_void,
        info: *mut c_void,
    ) {
        if info.is_null() {
            return;
        }
        let ctx = unsafe { &*info.cast::<CallbackContext>() };
        if ctx.active.load(Ordering::Acquire)
            && !ctx.signal.is_sleeping()
            && unsafe { changed_keys_should_fire(changed_keys) }
        {
            ctx.signal.fire();
        }
    }

    unsafe extern "C" fn on_power_change(
        refcon: *mut c_void,
        _service: u32,
        message_type: u32,
        message_argument: *mut c_void,
    ) {
        if refcon.is_null() {
            return;
        }
        let ctx = unsafe { &*refcon.cast::<CallbackContext>() };
        handle_power_message(
            &ctx.signal,
            &ctx.port,
            ctx.active.load(Ordering::Acquire),
            message_type,
            message_argument as isize,
            schedule_sleep_ack_fallback,
        );
    }

    unsafe extern "C" fn noop_dispatch(_: *mut c_void) {}

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn cf_string_and_changed_keys_helpers_filter_safely_with_nulls_and_non_strings() {
            assert_eq!(unsafe { cf_string_to_rust(null()) }, None);

            let empty = cf_string("").unwrap();
            assert_eq!(unsafe { cf_string_to_rust(empty.0) }, Some(String::new()));

            let unicode = cf_string("State:/Network/Interface/en0/测试").unwrap();
            assert_eq!(
                unsafe { cf_string_to_rust(unicode.0) },
                Some("State:/Network/Interface/en0/测试".to_owned())
            );

            let empty_array = cf_array(&[]).unwrap();
            assert_eq!(unsafe { cf_string_to_rust(empty_array.0) }, None);

            assert!(!unsafe { changed_keys_should_fire(null()) });
            assert!(!unsafe { changed_keys_should_fire(unicode.0) });
            assert!(!unsafe { changed_keys_should_fire(empty_array.0) });

            let ignored = cf_array(&[
                "State:/Network/Interface/awdl0/Link",
                "State:/Network/Interface/llw0/IPv6",
                "State:/Network/Interface/utun3/IPv6",
                "State:/Network/Interface/XHC20/Link",
            ])
            .unwrap();
            assert!(!unsafe { changed_keys_should_fire(ignored.0) });

            let mixed_global = cf_array(&[
                "State:/Network/Interface/awdl0/Link",
                "State:/Network/Global/Proxies",
            ])
            .unwrap();
            assert!(unsafe { changed_keys_should_fire(mixed_global.0) });

            let mixed_iface = cf_array(&[
                "State:/Network/Interface/llw0/IPv6",
                "State:/Network/Interface/en0/IPv4",
            ])
            .unwrap();
            assert!(unsafe { changed_keys_should_fire(mixed_iface.0) });

            let mixed_vpn = cf_array(&[
                "State:/Network/Interface/utun0/IPv6",
                "State:/Network/Interface/utun4/IPv4",
            ])
            .unwrap();
            assert!(unsafe { changed_keys_should_fire(mixed_vpn.0) });

            // Raw CFArray without CFType callbacks can hold NULL and mixed CFType items.
            let nested = cf_array(&["State:/Network/Global/IPv4"]).unwrap();
            let raw_only_bad = [null(), nested.0];
            let bad_array = CfRef(unsafe {
                CFArrayCreate(
                    null(),
                    raw_only_bad.as_ptr(),
                    raw_only_bad.len() as isize,
                    null(),
                )
            });
            assert!(!bad_array.0.is_null());
            assert!(!unsafe { changed_keys_should_fire(bad_array.0) });

            let cellular = cf_string("State:/Network/Interface/pdp_ip0/IPv4").unwrap();
            let raw_mixed_bad = [null(), nested.0, cellular.0];
            let mixed_bad_array = CfRef(unsafe {
                CFArrayCreate(
                    null(),
                    raw_mixed_bad.as_ptr(),
                    raw_mixed_bad.len() as isize,
                    null(),
                )
            });
            assert!(!mixed_bad_array.0.is_null());
            assert!(unsafe { changed_keys_should_fire(mixed_bad_array.0) });

            let signal = Arc::new(Signal::default());
            let ctx = CallbackContext {
                signal: signal.clone(),
                port: PowerPort::new(Arc::new(MacAckSink)),
                active: AtomicBool::new(true),
            };
            let info = (&raw const ctx).cast_mut().cast::<c_void>();

            unsafe {
                on_store_change(null_mut(), mixed_global.0, null_mut());
                assert_eq!(signal.probe_state().0, 0);

                on_store_change(null_mut(), ignored.0, info);
                assert_eq!(signal.probe_state().0, 0);

                on_store_change(null_mut(), mixed_global.0, info);
                assert_eq!(signal.probe_state().0, 1);

                // WillSleep suppresses even relevant SCDynamicStore keys until full wake.
                signal.enter_sleep(super::super::SleepOrigin::WillSleep, None, None);
                on_store_change(null_mut(), mixed_global.0, info);
                on_store_change(null_mut(), mixed_iface.0, info);
                assert_eq!(signal.probe_state().0, 1);

                // After wake, ignored keys stay filtered while relevant keys fire again.
                signal.enter_wake();
                on_store_change(null_mut(), ignored.0, info);
                assert_eq!(signal.probe_state().0, 1);
                on_store_change(null_mut(), mixed_iface.0, info);
                assert_eq!(signal.probe_state().0, 2);

                ctx.active.store(false, Ordering::Release);
                on_store_change(null_mut(), mixed_global.0, info);
                assert_eq!(signal.probe_state().0, 2);
            }

            // StartupDarkWake also suppresses relevant SCDynamicStore keys until full wake recheck clears it.
            let dark_wake = Arc::new(Signal::with_full_wake_probe(Arc::new(|| Some(false))));
            assert!(dark_wake.apply_startup_dark_wake(Some(false)));
            let dark_ctx = CallbackContext {
                signal: dark_wake.clone(),
                port: PowerPort::new(Arc::new(MacAckSink)),
                active: AtomicBool::new(true),
            };
            let dark_info = (&raw const dark_ctx).cast_mut().cast::<c_void>();
            unsafe {
                on_store_change(null_mut(), mixed_global.0, dark_info);
                on_store_change(null_mut(), mixed_vpn.0, dark_info);
                assert_eq!(dark_wake.probe_state().0, 0);

                assert!(dark_wake.recheck_startup_dark_wake_if_gen(1, Some(true)));
                on_store_change(null_mut(), ignored.0, dark_info);
                assert_eq!(dark_wake.probe_state().0, 0);
                on_store_change(null_mut(), mixed_vpn.0, dark_info);
                assert_eq!(dark_wake.probe_state().0, 1);
            }
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::Signal;
    use std::{
        ffi::c_void,
        ptr::{null, null_mut},
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        },
    };
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, NO_ERROR, WAIT_OBJECT_0},
        NetworkManagement::IpHelper::{
            CancelMibChangeNotify2, MibInitialNotification, NotifyIpInterfaceChange,
            NotifyRouteChange2, NotifyUnicastIpAddressChange, MIB_IPFORWARD_ROW2,
            MIB_IPINTERFACE_ROW, MIB_NOTIFICATION_TYPE, MIB_UNICASTIPADDRESS_ROW,
        },
        Networking::WinSock::AF_UNSPEC,
        System::{
            Power::{
                PowerRegisterSuspendResumeNotification, PowerUnregisterSuspendResumeNotification,
                DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, HPOWERNOTIFY,
            },
            Registry::{
                RegCloseKey, RegNotifyChangeKeyValue, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER,
                KEY_NOTIFY, REG_NOTIFY_CHANGE_LAST_SET,
            },
            Threading::{CreateEventW, SetEvent, WaitForMultipleObjects, INFINITE},
        },
        UI::WindowsAndMessaging::{
            DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND,
        },
    };

    struct CallbackContext {
        signal: Arc<Signal>,
        active: AtomicBool,
    }

    struct ProxyWatch {
        stop_event: usize,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl ProxyWatch {
        fn new(ctx: Arc<CallbackContext>) -> Option<Self> {
            let subkey: Vec<u16> =
                "Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings\0"
                    .encode_utf16()
                    .collect();
            let mut key: HKEY = null_mut();
            let err = unsafe {
                RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_NOTIFY, &mut key)
            };
            if err != ERROR_SUCCESS || key.is_null() {
                log::warn!(
                    "remote: Internet Settings registry watch unavailable ({err}); relying on transport refresh"
                );
                return None;
            }
            let stop_event = unsafe { CreateEventW(null(), 1, 0, null()) };
            if stop_event.is_null() {
                unsafe {
                    let _ = RegCloseKey(key);
                }
                return None;
            }
            let change_event = unsafe { CreateEventW(null(), 0, 0, null()) };
            if change_event.is_null() {
                unsafe {
                    let _ = CloseHandle(stop_event);
                    let _ = RegCloseKey(key);
                }
                return None;
            }
            let key_raw = key as usize;
            let stop_raw = stop_event as usize;
            let change_raw = change_event as usize;
            let spawned = std::thread::Builder::new()
                .name("remote-proxy-watch".into())
                .spawn(move || {
                    let key = key_raw as HKEY;
                    let stop_event = stop_raw as HANDLE;
                    let change_event = change_raw as HANDLE;
                    loop {
                        if !ctx.active.load(Ordering::Acquire) {
                            break;
                        }
                        let err = unsafe {
                            RegNotifyChangeKeyValue(
                                key,
                                0,
                                REG_NOTIFY_CHANGE_LAST_SET,
                                change_event,
                                1,
                            )
                        };
                        if err != ERROR_SUCCESS {
                            log::warn!(
                                "remote: Internet Settings registry notify failed ({err}); stopping proxy watch"
                            );
                            break;
                        }
                        let handles = [stop_event, change_event];
                        let wait =
                            unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
                        if wait == WAIT_OBJECT_0 {
                            break;
                        }
                        if wait == WAIT_OBJECT_0 + 1 {
                            if ctx.active.load(Ordering::Acquire) {
                                ctx.signal.fire();
                            }
                            continue;
                        }
                        break;
                    }
                    unsafe {
                        let _ = RegCloseKey(key);
                        let _ = CloseHandle(change_event);
                    }
                });
            match spawned {
                Ok(thread) => Some(Self {
                    stop_event: stop_raw,
                    thread: Some(thread),
                }),
                Err(err) => {
                    log::warn!(
                        "remote: proxy watch thread spawn failed ({err}); relying on transport refresh"
                    );
                    unsafe {
                        let _ = RegCloseKey(key);
                        let _ = CloseHandle(change_event);
                        let _ = CloseHandle(stop_event);
                    }
                    None
                }
            }
        }
    }

    impl Drop for ProxyWatch {
        fn drop(&mut self) {
            let stop = self.stop_event as HANDLE;
            if !stop.is_null() {
                unsafe {
                    let _ = SetEvent(stop);
                }
            }
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
            if !stop.is_null() {
                unsafe {
                    let _ = CloseHandle(stop);
                }
            }
        }
    }

    pub(super) struct PlatformWatcher {
        ctx: usize,
        iface_handle: usize,
        addr_handle: usize,
        route_handle: usize,
        power_handle: usize,
        power_params: usize,
        proxy_watch: Option<ProxyWatch>,
    }

    impl PlatformWatcher {
        pub(super) fn new(signal: Arc<Signal>) -> Self {
            let shared_ctx = Arc::new(CallbackContext {
                signal,
                active: AtomicBool::new(true),
            });
            let proxy_watch = ProxyWatch::new(shared_ctx.clone());
            let ctx = Arc::into_raw(shared_ctx);
            let caller_ctx = ctx.cast::<c_void>();

            let mut iface_handle: HANDLE = null_mut();
            let err = unsafe {
                NotifyIpInterfaceChange(
                    AF_UNSPEC,
                    Some(on_interface_change),
                    caller_ctx,
                    false,
                    &mut iface_handle,
                )
            };
            if err != NO_ERROR {
                log::warn!(
                    "remote: NotifyIpInterfaceChange unavailable ({err}); using timer liveness"
                );
                iface_handle = null_mut();
            }

            let mut addr_handle: HANDLE = null_mut();
            let err = unsafe {
                NotifyUnicastIpAddressChange(
                    AF_UNSPEC,
                    Some(on_address_change),
                    caller_ctx,
                    false,
                    &mut addr_handle,
                )
            };
            if err != NO_ERROR {
                log::warn!(
                    "remote: NotifyUnicastIpAddressChange unavailable ({err}); using timer liveness"
                );
                addr_handle = null_mut();
            }

            let mut route_handle: HANDLE = null_mut();
            let err = unsafe {
                NotifyRouteChange2(
                    AF_UNSPEC,
                    Some(on_route_change),
                    caller_ctx,
                    false,
                    &mut route_handle,
                )
            };
            if err != NO_ERROR {
                log::warn!("remote: NotifyRouteChange2 unavailable ({err}); using timer liveness");
                route_handle = null_mut();
            }

            let power_params = Box::into_raw(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
                Callback: Some(on_power_event),
                Context: caller_ctx.cast_mut(),
            }));
            let mut power_handle: *mut c_void = null_mut();
            let err = unsafe {
                PowerRegisterSuspendResumeNotification(
                    DEVICE_NOTIFY_CALLBACK,
                    power_params.cast::<c_void>(),
                    &mut power_handle,
                )
            };
            let kept_params = if err == ERROR_SUCCESS && !power_handle.is_null() {
                power_params as usize
            } else {
                log::warn!(
                    "remote: PowerRegisterSuspendResumeNotification unavailable ({err}); using timer liveness"
                );
                unsafe {
                    drop(Box::from_raw(power_params));
                }
                power_handle = null_mut();
                0
            };

            Self {
                ctx: ctx as usize,
                iface_handle: iface_handle as usize,
                addr_handle: addr_handle as usize,
                route_handle: route_handle as usize,
                power_handle: power_handle as usize,
                power_params: kept_params,
                proxy_watch,
            }
        }
    }

    impl Drop for PlatformWatcher {
        fn drop(&mut self) {
            let ctx_ptr = self.ctx as *const CallbackContext;
            if !ctx_ptr.is_null() {
                unsafe { (*ctx_ptr).active.store(false, Ordering::Release) };
            }
            drop(self.proxy_watch.take());
            for handle in [self.iface_handle, self.addr_handle, self.route_handle] {
                if handle != 0 {
                    unsafe {
                        let _ = CancelMibChangeNotify2(handle as HANDLE);
                    }
                }
            }
            if self.power_handle != 0 {
                unsafe {
                    let _ =
                        PowerUnregisterSuspendResumeNotification(self.power_handle as HPOWERNOTIFY);
                }
            }
            if self.power_params != 0 {
                unsafe {
                    drop(Box::from_raw(
                        self.power_params as *mut DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS,
                    ));
                }
            }
            if !ctx_ptr.is_null() {
                unsafe {
                    drop(Arc::from_raw(ctx_ptr));
                }
            }
        }
    }

    fn notify_network(caller_context: *const c_void, notification_type: MIB_NOTIFICATION_TYPE) {
        if caller_context.is_null() || notification_type == MibInitialNotification {
            return;
        }
        let ctx = unsafe { &*caller_context.cast::<CallbackContext>() };
        if ctx.active.load(Ordering::Acquire) {
            ctx.signal.fire();
        }
    }

    unsafe extern "system" fn on_interface_change(
        caller_context: *const c_void,
        _row: *const MIB_IPINTERFACE_ROW,
        notification_type: MIB_NOTIFICATION_TYPE,
    ) {
        notify_network(caller_context, notification_type);
    }

    unsafe extern "system" fn on_address_change(
        caller_context: *const c_void,
        _row: *const MIB_UNICASTIPADDRESS_ROW,
        notification_type: MIB_NOTIFICATION_TYPE,
    ) {
        notify_network(caller_context, notification_type);
    }

    unsafe extern "system" fn on_route_change(
        caller_context: *const c_void,
        _row: *const MIB_IPFORWARD_ROW2,
        notification_type: MIB_NOTIFICATION_TYPE,
    ) {
        notify_network(caller_context, notification_type);
    }

    unsafe extern "system" fn on_power_event(
        context: *const c_void,
        kind: u32,
        _setting: *const c_void,
    ) -> u32 {
        if !context.is_null() && matches!(kind, PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND) {
            let ctx = unsafe { &*context.cast::<CallbackContext>() };
            if ctx.active.load(Ordering::Acquire) {
                ctx.signal.fire();
            }
        }
        ERROR_SUCCESS
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::Signal;
    use std::{
        os::fd::{AsRawFd, FromRawFd, OwnedFd},
        sync::Arc,
    };

    pub(super) struct PlatformWatcher {
        task: Option<tokio::task::JoinHandle<()>>,
    }

    impl PlatformWatcher {
        pub(super) fn new(signal: Arc<Signal>) -> Self {
            let Ok(runtime) = tokio::runtime::Handle::try_current() else {
                return Self { task: None };
            };
            let raw = unsafe {
                libc::socket(
                    libc::AF_NETLINK,
                    libc::SOCK_RAW | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
                    libc::NETLINK_ROUTE,
                )
            };
            if raw < 0 {
                log::warn!(
                    "remote: netlink socket unavailable ({}); using timer liveness",
                    std::io::Error::last_os_error()
                );
                return Self { task: None };
            }
            let fd = unsafe { OwnedFd::from_raw_fd(raw) };
            let mut addr: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
            addr.nl_family = libc::AF_NETLINK as libc::sa_family_t;
            addr.nl_groups = (libc::RTMGRP_LINK
                | libc::RTMGRP_IPV4_IFADDR
                | libc::RTMGRP_IPV6_IFADDR
                | libc::RTMGRP_IPV4_ROUTE
                | libc::RTMGRP_IPV6_ROUTE) as u32;
            let bound = unsafe {
                libc::bind(
                    fd.as_raw_fd(),
                    (&raw const addr).cast::<libc::sockaddr>(),
                    std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
                )
            };
            if bound < 0 {
                log::warn!(
                    "remote: netlink bind unavailable ({}); using timer liveness",
                    std::io::Error::last_os_error()
                );
                return Self { task: None };
            }
            // SAFETY: `fd` is a valid, non-blocking `OwnedFd` whose ownership
            // moves into `AsyncFd` and stays open until `AsyncFd` drops.
            let async_fd = match unsafe { tokio::io::unix::AsyncFd::register(fd) } {
                Ok(async_fd) => async_fd,
                Err(err) => {
                    log::warn!(
                        "remote: netlink AsyncFd registration failed ({err}); using timer liveness"
                    );
                    return Self { task: None };
                }
            };
            let task = runtime.spawn(async move {
                let mut buf = [0u8; 4096];
                loop {
                    let Ok(mut guard) = async_fd.readable().await else {
                        break;
                    };
                    let mut changed = false;
                    loop {
                        let n = unsafe {
                            libc::recv(
                                guard.get_inner().as_raw_fd(),
                                buf.as_mut_ptr().cast(),
                                buf.len(),
                                libc::MSG_DONTWAIT,
                            )
                        };
                        if n > 0 {
                            changed = true;
                        } else if n == 0 {
                            return;
                        } else {
                            let err = std::io::Error::last_os_error();
                            if err.kind() == std::io::ErrorKind::Interrupted {
                                continue;
                            }
                            if err.raw_os_error() == Some(libc::ENOBUFS) {
                                changed = true;
                                continue;
                            }
                            if err.kind() == std::io::ErrorKind::WouldBlock {
                                guard.clear_ready();
                                break;
                            }
                            return;
                        }
                    }
                    if changed {
                        signal.fire();
                    }
                }
            });
            Self { task: Some(task) }
        }
    }

    impl Drop for PlatformWatcher {
        fn drop(&mut self) {
            if let Some(task) = self.task.take() {
                task.abort();
            }
        }
    }
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
mod platform {
    use super::Signal;
    use std::sync::Arc;

    pub(super) struct PlatformWatcher;

    impl PlatformWatcher {
        pub(super) fn new(_: Arc<Signal>) -> Self {
            Self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_jump_detects_suspend_gaps_backwards_steps_and_overshoot() {
        let wall = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap();
        rt.block_on(async {
            let mono = tokio::time::Instant::now();
            assert!(!clock_jumped(
                wall,
                wall + chrono::Duration::seconds(2),
                mono,
                mono + Duration::from_secs(2),
                true,
            ));
            assert!(!clock_jumped(
                wall,
                wall + chrono::Duration::seconds(60),
                mono,
                mono + Duration::from_secs(2),
                false,
            ));
            assert!(clock_jumped(
                wall,
                wall + chrono::Duration::seconds(6),
                mono,
                mono + Duration::from_secs(2),
                true,
            ));
            assert!(clock_jumped(
                wall,
                wall - chrono::Duration::seconds(4),
                mono,
                mono + Duration::from_secs(1),
                true,
            ));
            assert!(clock_jumped(
                wall,
                wall + chrono::Duration::seconds(6),
                mono,
                mono + Duration::from_secs(6),
                true,
            ));
        });
    }

    #[tokio::test(start_paused = true)]
    async fn debouncer_coalesces_rapid_burst_survives_cancellation_and_caps_wait() {
        let trigger = Arc::new(Signal::default());
        let mut watcher = Watcher::new_with_signal(trigger.clone(), false);

        trigger.fire();
        tokio::select! {
            _ = watcher.next() => panic!("must wait for debounce window"),
            _ = tokio::time::sleep(Duration::from_millis(100)) => {}
        }
        trigger.fire();
        tokio::select! {
            _ = watcher.next() => panic!("cancelled select must preserve debounce and slide window"),
            _ = tokio::time::sleep(Duration::from_millis(250)) => {}
        }
        tokio::time::timeout(Duration::from_millis(60), watcher.next())
            .await
            .expect("coalesced burst must fire once settle window completes");
        tokio::select! {
            _ = watcher.next() => panic!("coalesced burst must not fire a second time"),
            _ = tokio::time::sleep(Duration::from_secs(1)) => {}
        }

        let started = tokio::time::Instant::now();
        let noisy = trigger.clone();
        let spam = tokio::spawn(async move {
            for _ in 0..10 {
                noisy.fire();
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        });
        watcher.next().await;
        assert_eq!(tokio::time::Instant::now() - started, MAX_DEBOUNCE);
        spam.abort();
    }

    #[tokio::test]
    async fn platform_watcher_creates_and_drops_cleanly_repeatedly() {
        for _ in 0..32 {
            let trigger = Arc::new(Signal::default());
            let watcher = Watcher::new_with_signal(trigger, true);
            drop(watcher);
        }
    }

    #[test]
    fn macos_store_key_filter_matrix() {
        for key in [
            "State:/Network/Global/IPv4",
            "State:/Network/Global/IPv6",
            "State:/Network/Global/Proxies",
            "State:/Network/Interface/en0/Link",
            "State:/Network/Interface/en0/IPv4",
            "State:/Network/Interface/en1/IPv6",
            "State:/Network/Interface/en19/IPv4",
            "State:/Network/Interface/pdp_ip0/Link",
            "State:/Network/Interface/pdp_ip0/IPv4",
            "State:/Network/Interface/pdp_ip0/IPv6",
            "State:/Network/Interface/utun0/IPv4",
            "State:/Network/Interface/utun4/IPv4",
            "State:/Network/Interface/ipsec0/IPv4",
            "State:/Network/Interface/ppp0/IPv4",
        ] {
            assert!(
                macos_store_key_relevant(key),
                "expected macOS store key to trigger probe: {key}"
            );
        }

        for iface in [
            "awdl0",
            "llw0",
            "ap1",
            "anpi0",
            "anpi5",
            "lo0",
            "bridge0",
            "bridge100",
            "gif0",
            "stf0",
            "XHC20",
            "xhc0",
            "pktap0",
            "feth0",
            "vmenet0",
        ] {
            for kind in ["Link", "IPv4", "IPv6"] {
                let key = format!("State:/Network/Interface/{iface}/{kind}");
                assert!(
                    !macos_store_key_relevant(&key),
                    "expected ephemeral/background macOS interface key to be ignored: {key}"
                );
            }
        }

        for key in [
            "State:/Network/Interface/utun0/IPv6",
            "State:/Network/Interface/utun7/IPv6",
            "State:/Network/Interface/utun0/Link",
            "State:/Network/Global/DNS",
            "State:/Network/Interface",
            "State:/Network/Interface/en0",
            "State:/Network/Interface//IPv4",
            "State:/Network/Interface/en0/LinkQuality",
            "State:/Network/Interface/en0/AirPort",
            "State:/Network/Interface/en0/IPv4/extra",
            "State:/Network/mDNSResponder/DebugState",
            "",
        ] {
            assert!(
                !macos_store_key_relevant(key),
                "expected non-routable or unrelated macOS store key to be ignored: {key}"
            );
        }

        assert!(!macos_store_keys_relevant(std::iter::empty::<&str>()));
        assert!(!macos_store_keys_relevant([
            "State:/Network/Interface/awdl0/Link",
            "State:/Network/Interface/llw0/IPv6",
            "State:/Network/Interface/utun2/IPv6",
        ]));
        assert!(macos_store_keys_relevant([
            "State:/Network/Interface/awdl0/Link",
            "State:/Network/Global/Proxies",
        ]));
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_dynamic_store_watches_global_proxies_and_drops_cleanly() {
        assert!(platform::STORE_KEYS.contains(&"State:/Network/Global/IPv4"));
        assert!(platform::STORE_KEYS.contains(&"State:/Network/Global/IPv6"));
        assert!(platform::STORE_KEYS.contains(&"State:/Network/Global/Proxies"));
        assert_eq!(
            platform::macos_system_is_full_wake(),
            Some(true),
            "IOPMrootDomain System Capabilities graphics bit must report awake runner as FullWake"
        );
        for _ in 0..16 {
            let trigger = Arc::new(Signal::default());
            let watcher = Watcher::new_with_signal(trigger, true);
            assert!(
                watcher.has_macos_store(),
                "macOS SCDynamicStore registration with State:/Network/Global/Proxies must succeed"
            );
            drop(watcher);
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum AckEvent {
        Allow(u32, isize),
        Close(u32),
    }

    #[derive(Default)]
    struct RecordingSink {
        events: Mutex<Vec<AckEvent>>,
    }

    impl RecordingSink {
        fn events(&self) -> Vec<AckEvent> {
            self.events.lock().unwrap().clone()
        }
    }

    impl AckSink for RecordingSink {
        fn allow_power_change(&self, port: u32, notification_id: isize) {
            self.events
                .lock()
                .unwrap()
                .push(AckEvent::Allow(port, notification_id));
        }

        fn close_service(&self, port: u32) {
            self.events.lock().unwrap().push(AckEvent::Close(port));
        }
    }

    #[test]
    fn power_port_single_ack_across_complete_drop_fallback_supersession_and_close() {
        let sink = Arc::new(RecordingSink::default());
        let port = PowerPort::new(sink.clone());
        port.set_root_port(42);
        let signal = Arc::new(Signal::default());

        // 1. Complete vs late fallback timer -> exactly one ack.
        let mut fallback = None;
        handle_power_message(
            &signal,
            &port,
            true,
            K_IO_MESSAGE_SYSTEM_WILL_SLEEP,
            101,
            |p, seq| fallback = Some((p, seq)),
        );
        let snap = *signal.subscribe_power().borrow();
        assert!(snap.sleeping);
        assert_eq!(snap.origin, Some(SleepOrigin::WillSleep));
        signal.take_sleep_ack(snap.generation).unwrap().complete();
        let (fb_port, fb_seq) = fallback.take().unwrap();
        assert!(!fb_port.ack(fb_seq));
        assert_eq!(sink.events(), vec![AckEvent::Allow(42, 101)]);

        // 2. Fallback wins before SleepAck::drop -> still exactly one ack.
        handle_power_message(
            &signal,
            &port,
            true,
            K_IO_MESSAGE_SYSTEM_WILL_SLEEP,
            102,
            |p, seq| fallback = Some((p, seq)),
        );
        let snap2 = *signal.subscribe_power().borrow();
        let ack2 = signal.take_sleep_ack(snap2.generation).unwrap();
        let (fb_port, fb_seq) = fallback.take().unwrap();
        assert!(fb_port.ack(fb_seq));
        drop(ack2);
        assert_eq!(
            sink.events(),
            vec![AckEvent::Allow(42, 101), AckEvent::Allow(42, 102)]
        );

        // 3. Superseding Wake drops pending ack immediately -> exactly one ack.
        handle_power_message(
            &signal,
            &port,
            true,
            K_IO_MESSAGE_SYSTEM_WILL_SLEEP,
            103,
            |p, seq| fallback = Some((p, seq)),
        );
        handle_power_message(
            &signal,
            &port,
            true,
            K_IO_MESSAGE_SYSTEM_HAS_POWERED_ON,
            0,
            |_, _| unreachable!(),
        );
        let (fb_port, fb_seq) = fallback.take().unwrap();
        assert!(!fb_port.ack(fb_seq));
        assert_eq!(
            sink.events(),
            vec![
                AckEvent::Allow(42, 101),
                AckEvent::Allow(42, 102),
                AckEvent::Allow(42, 103),
            ]
        );

        // 4. Superseding WillSleep acknowledges previous pending sleep before storing the new one.
        handle_power_message(
            &signal,
            &port,
            true,
            K_IO_MESSAGE_SYSTEM_WILL_SLEEP,
            104,
            |_, _| {},
        );
        handle_power_message(
            &signal,
            &port,
            true,
            K_IO_MESSAGE_SYSTEM_WILL_SLEEP,
            105,
            |p, seq| fallback = Some((p, seq)),
        );
        // 5. PlatformWatcher::drop (`port.close()`) acks pending sleep strictly before IOServiceClose,
        // and any later fallback or ack drop is a no-op.
        let snap5 = *signal.subscribe_power().borrow();
        let ack5 = signal.take_sleep_ack(snap5.generation).unwrap();
        port.close();
        let (fb_port, fb_seq) = fallback.take().unwrap();
        assert!(!fb_port.ack(fb_seq));
        ack5.complete();
        assert_eq!(
            sink.events(),
            vec![
                AckEvent::Allow(42, 101),
                AckEvent::Allow(42, 102),
                AckEvent::Allow(42, 103),
                AckEvent::Allow(42, 104),
                AckEvent::Allow(42, 105),
                AckEvent::Close(42),
            ]
        );
    }

    #[test]
    fn can_system_sleep_and_will_not_sleep_leave_power_snapshot_untouched() {
        let sink = Arc::new(RecordingSink::default());
        let port = PowerPort::new(sink.clone());
        port.set_root_port(7);
        let signal = Arc::new(Signal::default());

        handle_power_message(
            &signal,
            &port,
            true,
            K_IO_MESSAGE_CAN_SYSTEM_SLEEP,
            55,
            |_, _| panic!("CanSystemSleep must not schedule sleep fallback"),
        );
        handle_power_message(
            &signal,
            &port,
            true,
            K_IO_MESSAGE_SYSTEM_WILL_NOT_SLEEP,
            55,
            |_, _| panic!("WillNotSleep must not schedule sleep fallback"),
        );
        let snap = *signal.subscribe_power().borrow();
        assert_eq!(snap, PowerSnapshot::awake());
        assert_eq!(sink.events(), vec![AckEvent::Allow(7, 55)]);

        // Inactive WillSleep acks immediately without changing PowerSnapshot.
        handle_power_message(
            &signal,
            &port,
            false,
            K_IO_MESSAGE_SYSTEM_WILL_SLEEP,
            56,
            |_, _| panic!("inactive WillSleep must not schedule sleep fallback"),
        );
        assert_eq!(*signal.subscribe_power().borrow(), PowerSnapshot::awake());
        assert_eq!(
            sink.events(),
            vec![AckEvent::Allow(7, 55), AckEvent::Allow(7, 56)]
        );
    }

    #[test]
    fn startup_dark_wake_and_recheck_guard_generation_origin_and_unreadable_reads() {
        let probe_value = Arc::new(Mutex::new(None::<bool>));
        let probe_reader = probe_value.clone();
        let signal = Arc::new(Signal::with_full_wake_probe(Arc::new(move || {
            *probe_reader.lock().unwrap()
        })));

        // Unreadable sample fails open.
        assert!(!signal.apply_startup_dark_wake(None));
        assert_eq!(*signal.subscribe_power().borrow(), PowerSnapshot::awake());

        // DarkWake sample at generation 0 sets StartupDarkWake with no deadline.
        assert!(signal.apply_startup_dark_wake(Some(false)));
        let snap = *signal.subscribe_power().borrow();
        assert!(snap.sleeping);
        assert_eq!(snap.generation, 1);
        assert_eq!(snap.last_sleep_gen, 1);
        assert_eq!(snap.origin, Some(SleepOrigin::StartupDarkWake));
        assert_eq!(snap.last_sleep_deadline, None);

        // Unreadable probe or DarkWake probe does not clear StartupDarkWake.
        assert!(!signal.recheck_startup_dark_wake());
        assert!(signal.is_sleeping());
        *probe_value.lock().unwrap() = Some(false);
        assert!(!signal.recheck_startup_dark_wake());
        assert!(signal.is_sleeping());

        // Generation-checked 500ms re-read recovers when generation matches and sample is Some(true).
        assert!(!signal.recheck_startup_dark_wake_if_gen(99, Some(true)));
        assert!(signal.recheck_startup_dark_wake_if_gen(1, Some(true)));
        let woke = *signal.subscribe_power().borrow();
        assert!(!woke.sleeping);
        assert_eq!(woke.generation, 2);
        assert_eq!(woke.origin, None);

        // Startup DarkWake sample never overwrites a newer generation (> 0).
        assert!(!signal.apply_startup_dark_wake(Some(false)));
        assert!(!signal.is_sleeping());

        // Explicit manual recheck never clears SleepOrigin::WillSleep, even when probe is Some(true).
        *probe_value.lock().unwrap() = Some(true);
        signal.enter_sleep(SleepOrigin::WillSleep, None, None);
        assert!(signal.is_sleeping());
        assert!(!signal.recheck_startup_dark_wake());
        assert!(signal.is_sleeping());

        // Fresh signal in StartupDarkWake recovers on manual recheck when probe returns Some(true).
        let manual = Arc::new(Signal::with_full_wake_probe(Arc::new(|| Some(true))));
        assert!(manual.apply_startup_dark_wake(Some(false)));
        assert!(manual.recheck_startup_dark_wake());
        assert!(!manual.is_sleeping());
    }

    #[tokio::test(start_paused = true)]
    async fn sleep_clears_pending_probe_burst_and_suppresses_probes_until_wake() {
        let signal = Arc::new(Signal::default());
        let mut watcher = Watcher::new_with_signal(signal.clone(), false);

        // Start a debounce burst, then enter Sleep before it settles.
        signal.fire();
        tokio::select! {
            _ = watcher.next() => panic!("must wait for debounce window"),
            _ = tokio::time::sleep(Duration::from_millis(100)) => {}
        }
        signal.enter_sleep(
            SleepOrigin::WillSleep,
            None,
            Some(tokio::time::Instant::now() + SLEEP_CLOSE_BUDGET),
        );
        // Probes fired during sleep are suppressed; old pre-sleep burst must not fire either.
        signal.fire();
        tokio::select! {
            _ = watcher.next() => panic!("sleep must clear pre-sleep burst and suppress probes"),
            _ = tokio::time::sleep(Duration::from_secs(5)) => {}
        }

        // Wake alone must not resurrect the cleared pre-sleep burst.
        signal.enter_wake();
        tokio::select! {
            _ = watcher.next() => panic!("pre-sleep burst must remain cleared after wake"),
            _ = tokio::time::sleep(Duration::from_secs(1)) => {}
        }

        // Coalesced Sleep -> Wake after an unconsumed pre-sleep fire() must also clear it.
        signal.fire();
        signal.enter_sleep(SleepOrigin::WillSleep, None, None);
        signal.enter_wake();
        tokio::select! {
            _ = watcher.next() => panic!("coalesced Sleep->Wake must clear pre-sleep probe"),
            _ = tokio::time::sleep(Duration::from_secs(1)) => {}
        }

        // A fresh post-wake probe debounces and fires normally.
        signal.fire();
        tokio::time::timeout(Duration::from_millis(350), watcher.next())
            .await
            .expect("fresh post-wake probe must fire after debounce");
    }
}
