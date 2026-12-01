mod route;
mod terminal;

use super::{
    persistence::Saved,
    store::{ClientKey, ClientKeys, SecretStore, Secrets},
    transport,
};
use futures_util::future::BoxFuture;
use runner_core::{
    companion as c,
    protocol::terminal::TerminalAttachment,
    remote::{self, Computer, RemoteState, RemoteStatus, RemoteTerminal, Secret},
};
use std::{collections::HashMap, path::PathBuf, sync::Arc};
use tokio::{
    sync::{mpsc, oneshot, watch, Mutex},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

type Result<T> = std::result::Result<T, String>;

#[derive(Clone)]
struct Context {
    origin: String,
    host_id: String,
    name: String,
    credential: Secret,
}
trait Service: Send + Sync {
    fn list<'a>(&'a self, context: &'a Context) -> BoxFuture<'a, Result<Vec<Computer>>>;
    fn open<'a>(
        &'a self,
        context: &'a Context,
        computer: &'a str,
    ) -> BoxFuture<'a, std::result::Result<(transport::Socket, Option<u64>), transport::Failure>>;
}
struct HttpService(transport::HttpClient);
impl Service for HttpService {
    fn list<'a>(&'a self, context: &'a Context) -> BoxFuture<'a, Result<Vec<Computer>>> {
        Box::pin(async move {
            let response: remote::Computers = transport::rpc_service(
                &self.0,
                &context.origin,
                "HostClientService",
                "ListAccountHosts",
                Some(&context.credential),
                &remote::Empty {},
            )
            .await
            .map_err(|f| format!("Could not list computers: {}.", f.code))?;
            Ok(response.hosts)
        })
    }
    fn open<'a>(
        &'a self,
        context: &'a Context,
        computer: &'a str,
    ) -> BoxFuture<'a, std::result::Result<(transport::Socket, Option<u64>), transport::Failure>>
    {
        Box::pin(async move {
            let (socket, generation) =
                transport::connect_client(&self.0, &context.origin, computer, &context.credential)
                    .await?;
            Ok((socket, Some(generation)))
        })
    }
}
struct Directory {
    origin: String,
    host: String,
    http_generation: u64,
    expires: Instant,
    computers: Result<Vec<Computer>>,
}
#[derive(Default)]
struct Cached {
    identity: (String, Option<String>, bool),
    context: Option<Context>,
    keys: Option<ClientKeys>,
}
impl Cached {
    fn synchronize(&mut self, status: &RemoteStatus) -> bool {
        let identity = (
            status.origin.clone(),
            status.host_id.clone(),
            signed_in(status),
        );
        if self.identity == identity {
            return false;
        }
        *self = Self {
            identity,
            ..Default::default()
        };
        true
    }
}
struct Inner {
    root: PathBuf,
    store: Arc<dyn SecretStore>,
    writes: Arc<std::sync::Mutex<()>>,
    status: watch::Receiver<RemoteStatus>,
    http: transport::HttpClient,
    service: tokio::sync::OnceCell<Arc<dyn Service>>,
    directory: Mutex<Option<Directory>>,
    cached: Mutex<Cached>,
    routes: Mutex<HashMap<String, route::Handle>>,
    pairing: Mutex<()>,
    events: crate::events::EventChannel,
    cancel: CancellationToken,
}
#[derive(Clone)]
pub(super) struct Client(Arc<Inner>);
impl Client {
    pub fn new(
        root: PathBuf,
        store: Arc<dyn SecretStore>,
        status: watch::Receiver<RemoteStatus>,
        events: crate::events::EventChannel,
        cancel: CancellationToken,
        http: transport::HttpClient,
    ) -> Self {
        let client = Self(Arc::new(Inner {
            root,
            store,
            status,
            http,
            events,
            cancel,
            writes: Default::default(),
            service: Default::default(),
            directory: Mutex::new(None),
            cached: Default::default(),
            routes: Mutex::new(HashMap::new()),
            pairing: Mutex::new(()),
        }));
        let weak = Arc::downgrade(&client.0);
        let mut status = client.0.status.clone();
        let cancel = client.0.cancel.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    changed = status.changed() => if changed.is_err() { break; },
                }
                let Some(inner) = weak.upgrade() else {
                    break;
                };
                let current = status.borrow_and_update().clone();
                let changed = inner.cached.lock().await.synchronize(&current);
                if changed {
                    for (_, route) in inner.routes.lock().await.drain() {
                        route.cancel.cancel();
                    }
                    *inner.directory.lock().await = None;
                }
            }
        });
        client
    }
    async fn cached(&self) -> tokio::sync::MutexGuard<'_, Cached> {
        let mut cached = self.0.cached.lock().await;
        let current = self.0.status.borrow().clone();
        if cached.synchronize(&current) {
            for (_, route) in self.0.routes.lock().await.drain() {
                route.cancel.cancel();
            }
        }
        cached
    }
    async fn service(&self) -> Result<Arc<dyn Service>> {
        self.0
            .service
            .get_or_try_init(|| async {
                Ok::<Arc<dyn Service>, String>(Arc::new(HttpService(self.0.http.clone())))
            })
            .await
            .cloned()
    }
    async fn context(&self) -> Result<Context> {
        let status = self.0.status.borrow().clone();
        if !signed_in(&status) {
            return Err("Sign in to your account first.".into());
        }
        let mut cached = self.cached().await;
        if let Some(context) = &cached.context {
            return Ok(context.clone());
        }
        let root = self.0.root.clone();
        let store = self.0.store.clone();
        let context = tokio::task::spawn_blocking(move || {
            let saved = Saved::load(&root)?
                .filter(|s| s.activated && s.stopped.is_none())
                .ok_or("This computer's enrollment is not activated.")?;
            let bytes = store
                .get(&saved.origin)?
                .ok_or("This computer has no enrollment credential.")?;
            let secrets: Secrets =
                serde_json::from_slice(&bytes).map_err(|_| "Invalid enrollment credential")?;
            Ok::<_, &'static str>(Context {
                origin: saved.origin,
                host_id: saved.host_id,
                name: saved.host_name,
                credential: secrets.credential,
            })
        })
        .await
        .map_err(|_| "Remote credential worker failed")??;
        let status = self.0.status.borrow().clone();
        if !signed_in(&status)
            || context.origin != status.origin
            || Some(&context.host_id) != status.host_id.as_ref()
        {
            return Err("The signed-in computer changed; try again.".into());
        }
        cached.context = Some(context.clone());
        Ok(context)
    }
    async fn keys(&self) -> Result<ClientKeys> {
        let mut cached = self.cached().await;
        if let Some(keys) = &cached.keys {
            return Ok(keys.clone());
        }
        let store = self.0.store.clone();
        let writes = self.0.writes.clone();
        let keys = tokio::task::spawn_blocking(move || {
            let _guard = writes.lock().map_err(|_| "Client keys lock failed")?;
            ClientKeys::load(store.as_ref())
        })
        .await
        .map_err(|_| "Client keys worker failed")?
        .map_err(String::from)?;
        cached.keys = Some(keys.clone());
        Ok(keys)
    }
    async fn update_key(&self, fingerprint: String, key: Option<ClientKey>) -> Result<()> {
        let mut cached = self.cached().await;
        let store = self.0.store.clone();
        let writes = self.0.writes.clone();
        let keys = tokio::task::spawn_blocking(move || {
            let _guard = writes.lock().map_err(|_| "Client keys lock failed")?;
            let mut keys = ClientKeys::load(store.as_ref())?;
            if let Some(key) = key {
                keys.0.insert(fingerprint, key);
            } else {
                keys.0.remove(&fingerprint);
            }
            keys.save(store.as_ref())?;
            Ok::<_, &'static str>(keys)
        })
        .await
        .map_err(|_| "Client keys worker failed")?
        .map_err(String::from)?;
        cached.keys = Some(keys);
        Ok(())
    }
    #[cfg(test)]
    pub(super) async fn clear_directory(&self) {
        *self.0.directory.lock().await = None;
    }

    pub async fn computers(&self) -> Result<Vec<Computer>> {
        let context = self.context().await?;
        let mut cache = self.0.directory.lock().await;
        let generation = self.0.http.generation();
        let cached = cache.as_ref().filter(|entry| {
            entry.origin == context.origin
                && entry.host == context.host_id
                && entry.expires > Instant::now()
                && (entry.computers.is_ok()
                    || is_rate_limited(&entry.computers)
                    || entry.http_generation == generation)
        });
        let mut computers = match cached {
            Some(entry) => entry.computers.clone()?,
            None => {
                let computers = self.service().await?.list(&context).await;
                let after_generation = self.0.http.generation();
                let rate_limited = is_rate_limited(&computers);
                let delay = if rate_limited { 60 } else { 5 };
                if computers.is_ok() || rate_limited || after_generation == generation {
                    *cache = Some(Directory {
                        origin: context.origin.clone(),
                        host: context.host_id.clone(),
                        http_generation: after_generation,
                        expires: Instant::now() + Duration::from_secs(delay),
                        computers: computers.clone(),
                    });
                } else {
                    *cache = None;
                }
                computers?
            }
        };
        let keys = self.keys().await?;
        for computer in &mut computers {
            computer.paired = keys.0.contains_key(&computer.fingerprint);
        }
        Ok(computers)
    }
    async fn computer(&self, id: &str) -> Result<Computer> {
        self.computers()
            .await?
            .into_iter()
            .find(|c| c.id == id && !c.is_self)
            .ok_or_else(|| "No other computer has that id on this account.".into())
    }
    pub async fn forget(&self, id: String) -> Result<()> {
        let _pairing = self.0.pairing.lock().await;
        drop(self.cached().await);
        let fingerprint = self
            .0
            .routes
            .lock()
            .await
            .values()
            .find(|route| route.computer == id && !route.cancel.is_cancelled())
            .map(|route| route.fingerprint.clone());
        let fingerprint = match fingerprint {
            Some(fingerprint) => fingerprint,
            None => self.computer(&id).await?.fingerprint,
        };
        if let Some(route) = self.0.routes.lock().await.remove(&fingerprint) {
            route.cancel.cancel();
        }
        self.update_key(fingerprint, None).await
    }
    pub async fn reset(&self) -> Result<()> {
        let _pairing = self.0.pairing.lock().await;
        for (_, route) in self.0.routes.lock().await.drain() {
            route.cancel.cancel();
        }
        let mut cached = self.cached().await;
        let store = self.0.store.clone();
        let writes = self.0.writes.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = writes.lock().map_err(|_| "Client keys lock failed")?;
            ClientKeys::reset(store.as_ref())
        })
        .await
        .map_err(|_| "Client keys worker failed")?
        .map_err(String::from)?;
        cached.keys = Some(ClientKeys::default());
        Ok(())
    }
    pub async fn pair(&self, id: String, pin: Secret) -> Result<()> {
        remote::validate_pin_format(&pin.0).map_err(|error| error.message())?;
        let computer = self.computer(&id).await?;
        let _pairing = self.0.pairing.lock().await;
        if self.keys().await?.0.contains_key(&computer.fingerprint) {
            return Err("This computer is already paired; Forget it before pairing again.".into());
        }
        if let Some(route) = self.0.routes.lock().await.get(&computer.fingerprint) {
            if !route.cancel.is_cancelled() {
                return Err("A channel to this computer is already open.".into());
            }
        }
        let context = self.context().await?;
        let key = remote::HostKey::generate().map_err(|_| "Could not generate a client key")?;
        let (socket, http_generation) = self
            .service()
            .await?
            .open(&context, &id)
            .await
            .map_err(|f| f.message)?;
        let (socket, records, public, welcome) =
            match route::pair(socket, &key, &pin, pairing_label(&context.name)).await {
                Ok(paired) => paired,
                Err(error) => {
                    if error.transport {
                        if let Some(generation) = http_generation {
                            self.0.http.invalidate_generation(generation);
                        }
                    }
                    return Err(error.message);
                }
            };
        if remote::fingerprint(&public) != computer.fingerprint {
            return Err("The computer's identity does not match the account listing.".into());
        }
        self.update_key(
            computer.fingerprint.clone(),
            Some(ClientKey {
                private: Secret(remote::encode_key(&key.private)),
                public,
                name: computer.name.clone(),
                paired_at: chrono::Utc::now(),
            }),
        )
        .await?;
        let handle = route::spawn(
            self.clone(),
            computer,
            context,
            Some((socket, records, welcome, http_generation)),
        );
        self.0
            .routes
            .lock()
            .await
            .insert(handle.fingerprint.clone(), handle);
        Ok(())
    }
    async fn route(&self, id: &str) -> Result<route::Handle> {
        drop(self.cached().await);
        if signed_in(&self.0.status.borrow()) {
            if let Some(route) = self
                .0
                .routes
                .lock()
                .await
                .values()
                .find(|r| r.computer == id && !r.cancel.is_cancelled())
            {
                return Ok(route.clone());
            }
        }
        let computer = self.computer(id).await?;
        let context = self.context().await?;
        let mut routes = self.0.routes.lock().await;
        if let Some(route) = routes
            .get(&computer.fingerprint)
            .filter(|r| !r.cancel.is_cancelled() && r.computer == computer.id)
        {
            return Ok(route.clone());
        }
        if let Some(old) = routes.remove(&computer.fingerprint) {
            old.cancel.cancel();
        }
        if !computer.paired {
            return Err("Pair with this computer first.".into());
        }
        let route = route::spawn(self.clone(), computer, context, None);
        routes.insert(route.fingerprint.clone(), route.clone());
        Ok(route)
    }
    pub async fn request(
        &self,
        computer: String,
        mut request: c::ClientMessage,
    ) -> runner_core::protocol::ClientResult<remote::RemoteResult> {
        if matches!(
            request,
            c::ClientMessage::Hello(_)
                | c::ClientMessage::Attach(_)
                | c::ClientMessage::Input(_)
                | c::ClientMessage::TakeControl(_)
                | c::ClientMessage::Viewport(_)
                | c::ClientMessage::Detach(_)
                | c::ClientMessage::Ping(_)
        ) {
            return Err("Use the terminal client path for terminal requests; the channel manages its handshake.".into());
        }
        let route = self.route(&computer).await?;
        let result = route
            .request(move |id| {
                request.set_id(id);
                request
            })
            .await?;
        let features = route.features.lock().unwrap().clone();
        Ok(remote::RemoteResult { result, features })
    }
    pub async fn overview(&self, id: String) -> Result<c::Overview> {
        let route = self.route(&id).await?;
        let value = route
            .request(|id| c::ClientMessage::Overview(c::OverviewRequest { id }))
            .await
            .map_err(|error| error.message)?;
        serde_json::from_value(value).map_err(|_| "Invalid remote overview".into())
    }
    pub async fn follow(&self, id: String, owner: u64, follow: bool) -> Result<()> {
        let route = if follow {
            self.route(&id).await?
        } else {
            let routes = self.0.routes.lock().await;
            let Some(route) = routes
                .values()
                .find(|r| r.computer == id && !r.cancel.is_cancelled())
                .cloned()
            else {
                return Ok(());
            };
            route
        };
        route.send(route::Command::Follow(owner, follow)).await
    }
    pub async fn owner_gone(&self, owner: u64) {
        let routes: Vec<_> = self.0.routes.lock().await.values().cloned().collect();
        for route in routes {
            let _ = route.send(route::Command::Follow(owner, false)).await;
        }
    }
    pub async fn attach(&self, terminal: RemoteTerminal) -> Result<TerminalAttachment> {
        let route = self.route(&terminal.computer).await?;
        let target = terminal.session.clone();
        let (reply, receive) = oneshot::channel();
        route.send(route::Command::Attach(terminal, reply)).await?;
        let result = match tokio::time::timeout(Duration::from_secs(35), receive).await {
            Ok(reply) => reply.map_err(|_| route.failure())?,
            Err(_) => Err("Remote terminal attach timed out".into()),
        };
        if result.is_err() {
            tokio::spawn(async move {
                let _ = route.send(route::Command::Detach(target, 0)).await;
            });
        }
        result
    }
    pub async fn input(&self, computer: String, session: String, bytes: Vec<u8>) -> Result<()> {
        // Input uses an existing ready route only. Opening or reconnecting must never queue keystrokes.
        let routes = self.0.routes.lock().await;
        let route = routes
            .values()
            .find(|r| r.computer == computer)
            .ok_or("Remote computer is disconnected; input was discarded.")?
            .clone();
        let generation = route.generation();
        if !route.ready.load(std::sync::atomic::Ordering::Acquire) {
            return Err("Remote computer is reconnecting; input was discarded.".into());
        }
        drop(routes);
        route.input(generation, session, bytes).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn queue_viewport(
        &self,
        computer: String,
        target: String,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
    ) -> Result<()> {
        let routes = self.0.routes.lock().await;
        let route = routes
            .values()
            .find(|r| r.computer == computer && r.ready.load(std::sync::atomic::Ordering::Acquire))
            .ok_or("Remote computer is reconnecting; viewport was discarded.")?;
        route.viewport(target, cols, rows, cell_width, cell_height);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn viewport(
        &self,
        computer: String,
        session: String,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
        take: bool,
    ) -> Result<()> {
        let route = self.route(&computer).await?;
        let (cell_width, cell_height) = wire_cell_size(cell_width, cell_height);
        route
            .request(move |id| {
                let viewport = c::ViewportRequest {
                    id,
                    session,
                    cols,
                    rows,
                    cell_width,
                    cell_height,
                };
                if take {
                    c::ClientMessage::TakeControl(viewport)
                } else {
                    c::ClientMessage::Viewport(viewport)
                }
            })
            .await
            .map(|_| ())
            .map_err(|error| error.message)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn claim_control(
        &self,
        computer: String,
        session: String,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
    ) -> Result<()> {
        let route = self.route(&computer).await?;
        let (reply, receive) = oneshot::channel();
        let timeout = Duration::from_secs(30);
        route
            .send(route::Command::Claim {
                session,
                cols,
                rows,
                cell_width,
                cell_height,
                reply,
            })
            .await?;
        tokio::time::timeout(timeout + Duration::from_secs(5), receive)
            .await
            .map_err(|_| "Remote request timed out")?
            .map_err(|_| route.failure())?
            .map(|_| ())
            .map_err(|error| error.message)
    }
}
fn is_rate_limited(result: &Result<Vec<Computer>>) -> bool {
    result
        .as_ref()
        .is_err_and(|error| error.contains("resource_exhausted"))
}
pub(super) fn wire_cell_size(width: u16, height: u16) -> (Option<u16>, Option<u16>) {
    runner_core::protocol::terminal::normalize_cell_size(width, height)
        .map_or((None, None), |(w, h)| (Some(w), Some(h)))
}
fn pairing_label(name: &str) -> &str {
    let mut end = name.len().min(64);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    &name[..end]
}
fn signed_in(status: &RemoteStatus) -> bool {
    matches!(
        status.state,
        RemoteState::Connected { .. }
            | RemoteState::Connecting { .. }
            | RemoteState::Reconnecting { .. }
            | RemoteState::Paused
    )
}

#[cfg(test)]
mod tests;
