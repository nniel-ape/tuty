//! Local session owner. The GUI is a disposable client.
mod automation;
mod workspace;
use anyhow::{Context, Result};
use automation::Automation;
use fs2::FileExt;
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    task::JoinSet,
};
use tuty_protocol::{
    CloseTarget, Create, ErrorCode, EventKind, EventTarget, Launch, LaunchInfo, Layout,
    LayoutAction, MAX_REQUEST_FRAME, MAX_RESPONSE_FRAME, Request, Response, SessionId, Size,
    Status, SurfaceId, VERSION,
};
use tuty_session::{CloseState, Session};
use uuid::Uuid;
use workspace::Store;

pub struct OpenWindow {
    pub session: Option<SessionId>,
    pub controlled: bool,
    pub reply: tokio::sync::oneshot::Sender<Result<(), (ErrorCode, String)>>,
}

struct Registry {
    sessions: HashMap<SessionId, Arc<Session>>,
    attachments: HashMap<SessionId, Uuid>,
    running: HashSet<SessionId>,
    automation: Automation,
    socket: PathBuf,
    session_executable: Option<PathBuf>,
    windows: Option<tokio::sync::mpsc::Sender<OpenWindow>>,
}
impl Registry {
    fn register(&mut self, session: Arc<Session>) {
        self.running.insert(session.id);
        self.automation.publish(
            session.target,
            EventKind::Started {
                pid: session.info().pid,
            },
        );
        self.sessions.insert(session.id, session);
    }

    fn observe_exits(&mut self) {
        self.running.retain(|id| {
            let session = &self.sessions[id];
            let status = session.status();
            if matches!(status, Status::Running) {
                true
            } else {
                self.automation.clear_activity(*id);
                self.automation
                    .publish(session.target, EventKind::Exited { status });
                false
            }
        });
    }

    fn project(&self, mut layout: Layout) -> Response {
        layout.activity_revision = self.automation.activity_revision;
        layout.activity.clone_from(&self.automation.activity);
        Response::Layout(layout)
    }
}
type Shared = Arc<Mutex<Registry>>;
#[derive(Clone)]
struct Workspaces {
    store: Arc<Mutex<Store>>,
    /// Keep a mutation in flight until it finishes even if its client task is canceled.
    mutation: Arc<tokio::sync::Mutex<()>>,
}
impl Workspaces {
    async fn save_directories(&self, registry: &Shared, refresh: bool) -> Result<()> {
        let store = self.store.clone();
        let registry = registry.clone();
        tokio::task::spawn_blocking(move || {
            let (sessions, pending): (Vec<_>, Vec<_>) = {
                let store = store.lock().unwrap_or_else(|e| e.into_inner());
                let registry = registry.lock().unwrap_or_else(|e| e.into_inner());
                let sessions = store
                    .model
                    .bound_sessions()
                    .filter_map(|(surface, id)| {
                        Some((surface, registry.sessions.get(&id)?.clone()))
                    })
                    .collect();
                let pending = store
                    .pending_close()
                    .iter()
                    .map(|&id| (id, registry.sessions.get(&id).cloned()))
                    .collect();
                (sessions, pending)
            };
            let completed: Vec<_> = pending
                .into_iter()
                .filter(|(_, session)| {
                    session
                        .as_ref()
                        .is_none_or(|session| session.discard().is_ok())
                })
                .map(|(id, _)| id)
                .collect();
            let directories: Vec<_> = sessions
                .iter()
                .filter_map(|(surface, session)| {
                    if refresh {
                        let _ = session.try_info();
                    }
                    session
                        .confirmed_directory()
                        .map(|directory| (*surface, session.id, directory))
                })
                .collect();
            let mut store = store.lock().unwrap_or_else(|e| e.into_inner());
            store.finish_close(&completed)?;
            let targets = store.checkpoint_directories(directories)?;
            if !targets.is_empty() {
                let revision = store.model.revision();
                let mut registry = registry.lock().unwrap_or_else(|e| e.into_inner());
                for target in targets {
                    registry
                        .automation
                        .publish(target, EventKind::Layout { revision });
                }
            }
            Ok(())
        })
        .await?
    }

    async fn checkpoint(self, registry: Shared, mut stop: tokio::sync::oneshot::Receiver<()>) {
        let mut ticks = tokio::time::interval(Duration::from_secs(1));
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = &mut stop => break,
                _ = ticks.tick() => {
                    if let Err(error) = self.save_directories(&registry, false).await {
                        eprintln!("save terminal directories: {error:#}");
                    }
                }
            }
        }
    }
}

/// Bound socket and lifetime lock. Bind before reporting readiness to callers.
pub struct Server {
    listener: UnixListener,
    path: PathBuf,
    runtime_lock: File,
    registry: Shared,
    workspaces: Workspaces,
    instance: Uuid,
}
impl Server {
    pub fn bind(path: &Path) -> Result<Self> {
        Self::bind_with_config(path, None)
    }

    /// The caller selects a trusted configuration independently from the socket.
    pub fn bind_with_config(path: &Path, config: Option<PathBuf>) -> Result<Self> {
        let directory = path.parent().context("socket has no parent directory")?;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)?;
        let meta = fs::symlink_metadata(directory)?;
        anyhow::ensure!(
            meta.is_dir()
                && !meta.file_type().is_symlink()
                && meta.uid() == nix::unistd::geteuid().as_raw()
                && meta.mode() & 0o077 == 0,
            "runtime directory must be owned by this user with mode 0700"
        );
        anyhow::ensure!(
            !matches!(
                path.file_name().and_then(|name| name.to_str()),
                Some("layout.json" | "server.lock")
            ),
            "socket filename is reserved"
        );
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(nix::libc::O_NOFOLLOW)
            .open(directory.join("server.lock"))?;
        lock.try_lock_exclusive()
            .context("another server owns the runtime directory")?;
        if let Ok(meta) = fs::symlink_metadata(path) {
            anyhow::ensure!(
                meta.file_type().is_socket() && meta.uid() == nix::unistd::geteuid().as_raw(),
                "refusing to remove a non-socket or foreign path"
            );
            fs::remove_file(path)?;
        }
        let sessions: HashMap<_, _> = Session::discover(path)?
            .into_iter()
            .map(|session| (session.id, Arc::new(session)))
            .collect();
        let running = sessions
            .iter()
            .filter(|(_, session)| matches!(session.status(), Status::Running))
            .map(|(&id, _)| id)
            .collect();
        let mut store = Store::open(directory.join("layout.json"))?;
        store.reconcile(|id| sessions.contains_key(&id))?;
        let completed: Vec<_> = store
            .pending_close()
            .iter()
            .copied()
            .filter(|id| {
                sessions
                    .get(id)
                    .is_none_or(|session| session.discard().is_ok())
            })
            .collect();
        store.finish_close(&completed)?;
        let workspaces = Workspaces {
            store: Arc::new(Mutex::new(store)),
            mutation: Arc::new(tokio::sync::Mutex::new(())),
        };
        let listener = UnixListener::bind(path).context("bind control socket")?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        Ok(Self {
            listener,
            path: path.into(),
            workspaces,
            runtime_lock: lock,
            registry: Arc::new(Mutex::new(Registry {
                sessions,
                attachments: HashMap::new(),
                running,
                automation: Automation::new(
                    config
                        .map(|path| std::env::current_dir().map(|directory| directory.join(path)))
                        .transpose()?,
                ),
                socket: std::env::current_dir()?.join(path),
                windows: None,
                session_executable: None,
            })),
            instance: Uuid::new_v4(),
        })
    }
    pub fn set_session_executable(&mut self, executable: PathBuf) {
        self.registry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .session_executable = Some(executable);
    }

    pub fn set_window_requests(&mut self, requests: tokio::sync::mpsc::Sender<OpenWindow>) {
        self.registry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .windows = Some(requests);
    }

    pub async fn run(self, shutdown: impl Future<Output = ()>) -> Result<()> {
        tokio::pin!(shutdown);
        let mut clients = JoinSet::new();
        let (stop_clients, _) = tokio::sync::watch::channel(false);
        let (stop_hooks, hooks) = automation::spawn_hooks(self.registry.clone());
        let (stop_checkpoint, checkpoint_signal) = tokio::sync::oneshot::channel();
        let checkpoint = tokio::spawn(
            self.workspaces
                .clone()
                .checkpoint(self.registry.clone(), checkpoint_signal),
        );
        let mut lifecycle = tokio::time::interval(Duration::from_millis(50));
        lifecycle.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut refresh = None;
        let result = loop {
            tokio::select! {
                _ = &mut shutdown => break Ok(()),
                _ = lifecycle.tick() => {
                    let registry = self.registry.clone();
                    if refresh.as_ref().is_none_or(tokio::task::JoinHandle::is_finished) {
                        refresh = Some(tokio::task::spawn_blocking(move || {
                            let sessions: Vec<_> = {
                                let registry = registry.lock().unwrap_or_else(|e| e.into_inner());
                                registry.running.iter().filter_map(|id| registry.sessions.get(id).cloned()).collect()
                            };
                            for session in sessions {
                                let _ = session.try_info();
                            }
                            registry.lock().unwrap_or_else(|e| e.into_inner()).observe_exits();
                        }));
                    }
                },
                Some(_) = clients.join_next(), if !clients.is_empty() => {},
                connection = self.listener.accept() => {
                    let socket = match connection {
                        Ok((socket, _)) => socket,
                        Err(error) => break Err(error.into()),
                    };
                    if clients.len() >= 64 {
                        continue;
                    }
                    let registry = self.registry.clone();
                    let workspaces = self.workspaces.clone();
                    let instance = self.instance;
                    let stopping = stop_clients.subscribe();
                    clients.spawn(async move {
                        let _ = connection_loop(socket, registry, workspaces, instance, stopping).await;
                    });
                }
            }
        };
        if let Some(refresh) = refresh {
            refresh.await?;
        }
        let _ = stop_hooks.send(());
        let _ = stop_clients.send(true);
        while clients.join_next().await.is_some() {}
        let _ = stop_checkpoint.send(());
        checkpoint.await?;
        let saved = self.workspaces.save_directories(&self.registry, true).await;
        hooks.await?;
        saved.context("save terminal directories at shutdown")?;
        result
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        // A concurrent fork can retain the open file description until exec.
        // Release ownership after unlinking our socket, even with such copies.
        let _ = FileExt::unlock(&self.runtime_lock);
    }
}
struct Connection {
    registry: Shared,
    workspaces: Workspaces,
    owner: Uuid,
    attached: Option<SessionId>,
    last_view: Option<(u64, usize)>,
}
enum LaunchRequest {
    Terminal(Launch),
    Restore(SurfaceId),
    EnsureTab(tuty_protocol::WorkspaceId),
    Auxiliary(tuty_protocol::AuxiliaryKey, Option<PathBuf>),
}

enum LayoutEdit {
    Apply(LayoutAction),
    Close {
        target: CloseTarget,
        confirmed: bool,
    },
}
enum EditResult {
    Done(Response),
    Recheck(CloseTarget),
}
impl Connection {
    fn session(&self, id: SessionId, attached: bool) -> Result<Arc<Session>, Failure> {
        let registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        let session = registry
            .sessions
            .get(&id)
            .cloned()
            .ok_or_else(|| failure(ErrorCode::UnknownSession, "unknown session"))?;
        if attached && self.attached != Some(id) {
            return Err(failure(
                ErrorCode::NotAttached,
                "attach before accessing the terminal",
            ));
        }
        Ok(session)
    }
    fn detach(&mut self) {
        if let Some(id) = self.attached.take() {
            let mut registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
            if registry.attachments.get(&id) == Some(&self.owner) {
                registry.attachments.remove(&id);
            }
        }
        self.last_view = None;
    }
    async fn change_layout(&self, mut edit: LayoutEdit) -> Result<Response, Failure> {
        // Losing focus can make an idle shell run a prompt helper. Recheck
        // briefly without holding any locks. Each pass validates the target.
        let deadline = std::time::Instant::now() + Duration::from_millis(320);
        loop {
            match self.try_edit(edit, deadline).await? {
                EditResult::Done(reply) => return Ok(reply),
                EditResult::Recheck(target) => {
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    edit = LayoutEdit::Close {
                        target,
                        confirmed: false,
                    };
                }
            }
        }
    }

    async fn try_edit(
        &self,
        edit: LayoutEdit,
        deadline: std::time::Instant,
    ) -> Result<EditResult, Failure> {
        let workspaces = self.workspaces.clone();
        let registry = self.registry.clone();
        let mutation = workspaces.mutation.clone().lock_owned().await;
        tokio::task::spawn_blocking(move || {
            let _mutation = mutation;
            let mut store = workspaces.store.lock().unwrap_or_else(|e| e.into_inner());
            let mut stop = Vec::new();
            let action = match edit {
                LayoutEdit::Apply(action) => {
                    store.model.check_detach(&action).map_err(invalid)?;
                    action
                }
                LayoutEdit::Close { target, confirmed } => {
                    // A second client may have moved the tab or replaced a shell
                    // while the first client was showing the confirmation.
                    let action = store.model.close_action(&target).map_err(invalid)?;
                    {
                        let registry = registry.lock().unwrap_or_else(|e| e.into_inner());
                        for id in target.bindings.iter().filter_map(|(_, id)| *id) {
                            let session = registry.sessions.get(&id).ok_or_else(|| {
                                failure(ErrorCode::UnknownSession, "unknown session")
                            })?;
                            stop.push(session.clone());
                        }
                    }
                    if !confirmed {
                        let mut busy = Vec::new();
                        let mut recheck = false;
                        for session in &stop {
                            match session.close_state() {
                                CloseState::Idle => continue,
                                CloseState::Recheck => recheck = true,
                                CloseState::Busy => {}
                            }
                            busy.push(session.id);
                        }
                        if recheck && std::time::Instant::now() < deadline {
                            return Ok(EditResult::Recheck(target));
                        }
                        if !busy.is_empty() {
                            return Ok(EditResult::Done(Response::ConfirmClose { target, busy }));
                        }
                    }
                    action
                }
            };
            let mut next = store.model.clone();
            let target = next.layout_target(&action);
            let changed = next.apply(action).map_err(invalid)?;
            if changed {
                next.queue_close(stop.iter().map(|session| session.id));
                store.commit(next).map_err(internal)?;
                // Never terminate a process before its exact binding was committed.
                let completed: Vec<_> = stop
                    .into_iter()
                    .filter(|session| session.discard().is_ok())
                    .map(|session| session.id)
                    .collect();
                store.finish_close(&completed).map_err(internal)?;
            }
            let mut registry = registry.lock().unwrap_or_else(|e| e.into_inner());
            if changed {
                registry.automation.publish(
                    target,
                    EventKind::Layout {
                        revision: store.model.revision(),
                    },
                );
            }
            Ok(EditResult::Done(
                registry.project(
                    store
                        .model
                        .projection(None)
                        .expect("unconditional projection"),
                ),
            ))
        })
        .await
        .map_err(internal)?
    }

    async fn launch(&self, request: LaunchRequest) -> Result<Response, Failure> {
        let workspaces = self.workspaces.clone();
        let registry = self.registry.clone();
        let mutation = workspaces.mutation.clone().lock_owned().await;
        tokio::task::spawn_blocking(move || {
            let _mutation = mutation;
            let mut store = workspaces.store.lock().unwrap_or_else(|e| e.into_inner());
            let mut next = store.model.clone();
            let request = match request {
                LaunchRequest::Auxiliary(key, cwd) => {
                    let directory = next.auxiliary_directory(key).map_err(invalid)?;
                    if let Some(surface) = next.auxiliary(key) {
                        LaunchRequest::Restore(surface)
                    } else {
                        LaunchRequest::Auxiliary(
                            key,
                            cwd.or_else(|| directory.map(Path::to_path_buf)),
                        )
                    }
                }
                request => request,
            };
            let (surface, cwd, program, args) = match request {
                LaunchRequest::Auxiliary(key, cwd) => {
                    let cwd = cwd
                        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
                        .context("missing auxiliary terminal directory")
                        .map_err(invalid)?;
                    if !cwd.is_absolute() || !cwd.is_dir() {
                        return Err(invalid("Expected an existing absolute terminal directory"));
                    }
                    let surface = next.add_auxiliary(key, cwd.clone()).map_err(invalid)?;
                    (surface, cwd, None, Vec::new())
                }
                LaunchRequest::EnsureTab(workspace) => {
                    let Some((surface, cwd)) = next.ensure_main_tab(workspace).map_err(invalid)?
                    else {
                        return Ok(Response::Unchanged);
                    };
                    (surface, cwd, None, Vec::new())
                }
                LaunchRequest::Terminal(launch) => {
                    let workspace = next.workspace(launch.workspace).map_err(invalid)?;
                    let cwd = if let Some(cwd) = &launch.cwd {
                        if !cwd.is_absolute() || !cwd.is_dir() {
                            return Err(invalid(
                                "Expected an existing absolute terminal directory",
                            ));
                        }
                        cwd.clone()
                    } else {
                        workspace.root.clone()
                    };
                    let surface = next.add(&launch, cwd.clone()).map_err(invalid)?;
                    (surface, cwd, launch.program, launch.args)
                }
                LaunchRequest::Restore(surface) => {
                    let (saved, existing) = next.restore(surface).map_err(invalid)?;
                    let existing = existing.and_then(|id| {
                        registry
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .sessions
                            .get(&id)
                            .cloned()
                    });
                    let mut cwd = saved.to_path_buf();
                    if let Some(session) = existing {
                        let mut info = session.info();
                        if let Some(directory) = session.confirmed_directory() {
                            cwd = directory;
                        }
                        if matches!(info.status, Status::Running) {
                            // Before the first successful Info, keep the same cwd
                            // already published in the restored workspace tree.
                            info.cwd = cwd;
                            return Ok(Response::Launched(LaunchInfo {
                                surface,
                                session: info,
                            }));
                        }
                    }
                    if !cwd.is_dir() {
                        let owner = next.owner(surface).map_err(internal)?;
                        let root = owner
                            .and_then(|id| next.workspace(id).ok())
                            .map(|workspace| workspace.root.clone())
                            .or_else(|| {
                                if owner.is_none() {
                                    std::env::var_os("HOME").map(PathBuf::from)
                                } else {
                                    None
                                }
                            })
                            .filter(|dir| dir.is_dir());
                        if let Some(root) = root {
                            cwd = root;
                        }
                    }
                    (surface, cwd, None, Vec::new())
                }
            };
            let create = Create {
                cwd,
                program,
                args,
                size: Size::default(),
            };
            validate_create(&create)?;
            let target = EventTarget {
                workspace: next.owner(surface).map_err(internal)?,
                surface: Some(surface),
                session: None,
            };
            let (socket, executable) = {
                let registry = registry.lock().unwrap_or_else(|e| e.into_inner());
                (registry.socket.clone(), registry.session_executable.clone())
            };
            let id = SessionId::new();
            let previous = store.model.clone();
            next.bind(surface, id, create.cwd.clone())
                .map_err(internal)?;
            store.commit(next).map_err(internal)?;
            let session = match Session::spawn(id, create, &socket, target, executable.as_deref()) {
                Ok(session) => Arc::new(session),
                Err(error) => {
                    let recovered = Session::discover(&socket)
                        .map_err(internal)?
                        .into_iter()
                        .find(|session| session.id == id);
                    if let Some(session) = recovered {
                        registry
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .sessions
                            .insert(id, Arc::new(session));
                    } else {
                        store.commit(previous).map_err(internal)?;
                    }
                    return Err(invalid(error));
                }
            };
            let info = session.info();
            let mut registry = registry.lock().unwrap_or_else(|e| e.into_inner());
            registry.automation.publish(
                session.target,
                EventKind::Layout {
                    revision: store.model.revision(),
                },
            );
            registry.register(session);
            Ok(Response::Launched(LaunchInfo {
                surface,
                session: info,
            }))
        })
        .await
        .map_err(internal)?
    }

    async fn dispatch(&mut self, request: Request) -> Response {
        let result: Result<Response, Failure> = async {
            Ok(match request {
                Request::Hello { .. } => {
                    return Err(failure(
                        ErrorCode::InvalidRequest,
                        "handshake already completed",
                    ));
                }
                Request::List => {
                    let mut items: Vec<_> = self
                        .registry
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .sessions
                        .values()
                        .map(|s| s.info())
                        .collect();
                    items.sort_by_key(|s| s.id);
                    Response::Sessions(items)
                }
                Request::Create(create) => {
                    validate_create(&create)?;
                    let (socket, executable) = {
                        let registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
                        (registry.socket.clone(), registry.session_executable.clone())
                    };
                    let session = tokio::task::spawn_blocking(move || {
                        Session::spawn(
                            SessionId::new(),
                            create,
                            &socket,
                            EventTarget::default(),
                            executable.as_deref(),
                        )
                    })
                    .await
                    .map_err(internal)?
                    .map_err(invalid)?;
                    let info = session.info();
                    self.registry
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .register(Arc::new(session));
                    Response::Created(info)
                }
                Request::Attach { id } => {
                    let session = self.session(id, false)?;
                    if self.attached != Some(id) {
                        let mut registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
                        if registry.attachments.contains_key(&id) {
                            return Err(failure(
                                ErrorCode::Busy,
                                "session already has a controlling window",
                            ));
                        }
                        if let Some(old) = self.attached.take() {
                            registry.attachments.remove(&old);
                        }
                        registry.attachments.insert(id, self.owner);
                        self.attached = Some(id);
                        self.last_view = None;
                        drop(registry);
                        let _ = session.set_view_palette(None);
                    }
                    Response::Ok
                }
                Request::Detach => {
                    self.detach();
                    Response::Ok
                }
                Request::Input { id, input } => {
                    self.session(id, true)?
                        .input(input)
                        .map_err(operation_error)?;
                    Response::Ok
                }
                Request::Resize { id, size } => {
                    self.session(id, true)?
                        .resize(size)
                        .map_err(operation_error)?;
                    self.last_view = None;
                    Response::Ok
                }
                Request::SetTerminalPalette { id, palette } => {
                    self.session(id, true)?
                        .set_view_palette(Some(palette))
                        .map_err(operation_error)?;
                    Response::Ok
                }
                Request::Screen {
                    id,
                    revision,
                    scroll_offset,
                } => {
                    let session = self.session(id, true)?;
                    let revision =
                        if self.last_view.map(|(_, offset)| offset) == Some(scroll_offset) {
                            revision
                        } else {
                            None
                        };
                    match session
                        .screen(revision, scroll_offset)
                        .map_err(operation_error)?
                    {
                        Some(screen) => {
                            self.last_view = Some((screen.revision, scroll_offset));
                            Response::Screen(screen)
                        }
                        None => Response::Unchanged,
                    }
                }
                Request::Preview { id, revision } => {
                    let session = self.session(id, false)?;
                    tokio::task::spawn_blocking(move || {
                        session.screen(revision, 0).map(|screen| {
                            screen.map_or(Response::Unchanged, |screen| {
                                Response::Preview(tuty_protocol::Preview::from_screen(screen))
                            })
                        })
                    })
                    .await
                    .map_err(internal)?
                    .map_err(operation_error)?
                }
                Request::Copy {
                    id,
                    revision,
                    scroll_offset,
                    start,
                    end,
                } => {
                    let session = self.session(id, true)?;
                    Response::Text(
                        session
                            .copy(revision, scroll_offset, start, end)
                            .map_err(operation_error)?,
                    )
                }
                Request::Tree {
                    revision,
                    activity_revision,
                } => {
                    let store = self.workspaces.store.clone();
                    let registry = self.registry.clone();
                    tokio::task::spawn_blocking(move || {
                        let store = store.lock().unwrap_or_else(|e| e.into_inner());
                        let registry = registry.lock().unwrap_or_else(|e| e.into_inner());
                        let match_activity = activity_revision.unwrap_or_default()
                            == registry.automation.activity_revision;
                        store
                            .model
                            .projection(if match_activity { revision } else { None })
                            .map_or(Response::Unchanged, |layout| registry.project(layout))
                    })
                    .await
                    .map_err(internal)?
                }
                Request::Layout(action) => self.change_layout(LayoutEdit::Apply(action)).await?,
                Request::CloseTerminals { target, confirmed } => {
                    self.change_layout(LayoutEdit::Close { target, confirmed })
                        .await?
                }
                Request::Launch(launch) => self.launch(LaunchRequest::Terminal(launch)).await?,
                Request::OpenAuxiliary { key, cwd } => {
                    self.launch(LaunchRequest::Auxiliary(key, cwd)).await?
                }
                Request::EnsureMainTab { workspace } => {
                    self.launch(LaunchRequest::EnsureTab(workspace)).await?
                }
                Request::Restore { surface } => {
                    self.launch(LaunchRequest::Restore(surface)).await?
                }
                Request::Commands { revision } => self
                    .registry
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .automation
                    .commands(revision)
                    .map_or(Response::Unchanged, Response::Commands),
                Request::RunCommand { workspace, id } => {
                    let launch = self
                        .registry
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .automation
                        .launch(workspace, &id)
                        .map_err(invalid)?;
                    self.launch(LaunchRequest::Terminal(launch)).await?
                }
                Request::ReloadConfig => {
                    let path = self
                        .registry
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .automation
                        .config_path
                        .clone()
                        .ok_or_else(|| {
                            failure(
                                ErrorCode::InvalidRequest,
                                "this server instance has no configured TUTY_CONFIG path",
                            )
                        })?;
                    let loaded = tokio::task::spawn_blocking(move || Automation::load(&path))
                        .await
                        .map_err(internal)?;
                    let mut registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
                    registry.automation.reload(loaded).map_err(invalid)?;
                    Response::Commands(
                        registry
                            .automation
                            .commands(None)
                            .expect("unconditional command list"),
                    )
                }
                Request::OpenWindow { session } => {
                    let (sender, controlled) = {
                        let registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
                        if session.is_some_and(|id| !registry.sessions.contains_key(&id)) {
                            return Err(failure(ErrorCode::UnknownSession, "unknown session"));
                        }
                        (
                            registry.windows.clone(),
                            session.is_some_and(|id| registry.attachments.contains_key(&id)),
                        )
                    };
                    let sender =
                        sender.ok_or_else(|| operation_error(ErrorCode::GuiUnavailable))?;
                    let (reply, result) = tokio::sync::oneshot::channel();
                    sender
                        .try_send(OpenWindow {
                            session,
                            controlled,
                            reply,
                        })
                        .map_err(|_| operation_error(ErrorCode::GuiUnavailable))?;
                    tokio::time::timeout(Duration::from_secs(3), result)
                        .await
                        .map_err(internal)?
                        .map_err(internal)??;
                    Response::Ok
                }
                Request::SessionText { id, scroll_offset } => Response::Text(
                    self.session(id, false)?
                        .text(scroll_offset)
                        .map_err(operation_error)?,
                ),
                Request::SessionInput { id, input } => {
                    if !matches!(
                        input,
                        tuty_protocol::Input::Text(_)
                            | tuty_protocol::Input::Paste(_)
                            | tuty_protocol::Input::Key(_)
                    ) {
                        return Err(failure(
                            ErrorCode::InvalidRequest,
                            "expected text, paste or key input",
                        ));
                    }
                    self.session(id, false)?
                        .input(input)
                        .map_err(operation_error)?;
                    Response::Ok
                }
                Request::Activity { id, update } => {
                    let session = self.session(id, false)?;
                    let mut registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
                    if !matches!(session.status(), Status::Running) {
                        return Err(operation_error(ErrorCode::Exited));
                    }
                    registry
                        .automation
                        .update(id, session.target, update)
                        .map_err(invalid)?;
                    Response::Ok
                }
                Request::Events { after } => {
                    let mut registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
                    registry.observe_exits();
                    Response::EventBatch(registry.automation.events(after))
                }
                Request::Terminate { id } => {
                    let session = self.session(id, false)?;
                    session.terminate().map_err(operation_error)?;
                    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
                    while session
                        .try_info()
                        .map_or(true, |info| matches!(info.status, Status::Running))
                    {
                        if tokio::time::Instant::now() >= deadline {
                            return Err(failure(ErrorCode::Internal, "termination timed out"));
                        }
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                    Response::Ok
                }
            })
        }
        .await;
        result.unwrap_or_else(|(code, message)| Response::error(code, message))
    }
}
impl Drop for Connection {
    fn drop(&mut self) {
        self.detach();
    }
}
type Failure = (ErrorCode, String);
fn failure(code: ErrorCode, message: impl Into<String>) -> Failure {
    (code, message.into())
}
fn operation_error(code: ErrorCode) -> Failure {
    failure(
        code,
        match code {
            ErrorCode::QueueFull => "input queue is full; input was not accepted",
            ErrorCode::Exited => "session has exited",
            ErrorCode::SessionUnavailable => {
                "terminal owner is unavailable; the session was not replaced"
            }
            _ => "invalid terminal operation",
        },
    )
}
fn validate_create(create: &Create) -> Result<(), Failure> {
    if create.args.len() > 4096
        || create
            .program
            .as_ref()
            .is_some_and(|program| program.is_empty())
        || !create.size.is_valid()
    {
        return Err(failure(
            ErrorCode::InvalidRequest,
            "invalid create arguments",
        ));
    }
    Ok(())
}
fn invalid(error: impl std::fmt::Display) -> Failure {
    failure(ErrorCode::InvalidRequest, error.to_string())
}
fn internal(error: impl std::fmt::Display) -> Failure {
    failure(ErrorCode::Internal, error.to_string())
}
async fn read_request(socket: &mut UnixStream) -> Result<Request> {
    let len = socket.read_u32().await? as usize;
    anyhow::ensure!(len > 0 && len <= MAX_REQUEST_FRAME, "invalid frame length");
    let mut bytes = vec![0; len];
    tokio::time::timeout(Duration::from_secs(5), socket.read_exact(&mut bytes)).await??;
    Ok(serde_json::from_slice(&bytes)?)
}
async fn respond(socket: &mut UnixStream, mut response: Response) -> Result<()> {
    let mut bytes = serde_json::to_vec(&response)?;
    if bytes.len() > MAX_RESPONSE_FRAME
        && let Response::Screen(screen) = &mut response
        && !screen.color_sources.is_empty()
    {
        screen.color_sources.clear();
        bytes = serde_json::to_vec(&response)?;
    }
    anyhow::ensure!(bytes.len() <= MAX_RESPONSE_FRAME, "response too large");
    tokio::time::timeout(Duration::from_secs(5), async {
        socket.write_u32(bytes.len() as u32).await?;
        socket.write_all(&bytes).await
    })
    .await??;
    Ok(())
}
async fn connection_loop(
    mut socket: UnixStream,
    registry: Shared,
    workspaces: Workspaces,
    instance: Uuid,
    mut stopping: tokio::sync::watch::Receiver<bool>,
) -> Result<()> {
    let hello = tokio::select! {
        _ = stopping.changed() => return Ok(()),
        hello = tokio::time::timeout(Duration::from_secs(5), read_request(&mut socket)) => hello??,
    };
    if !matches!(hello, Request::Hello { version: VERSION }) {
        respond(
            &mut socket,
            Response::error(
                ErrorCode::IncompatibleVersion,
                "incompatible protocol version",
            ),
        )
        .await?;
        return Ok(());
    }
    respond(
        &mut socket,
        Response::Hello {
            version: VERSION,
            server: instance,
        },
    )
    .await?;
    let mut connection = Connection {
        registry,
        workspaces,
        owner: Uuid::new_v4(),
        attached: None,
        last_view: None,
    };
    loop {
        let request = tokio::select! {
            biased;
            _ = stopping.changed() => return Ok(()),
            request = read_request(&mut socket) => request?,
        };
        let response = connection.dispatch(request).await;
        respond(&mut socket, response).await?;
    }
}

#[cfg(test)]
mod tests {
    use super::Server;
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    async fn restart_does_not_wait_for_inherited_lock_descriptors() {
        let runtime = tempfile::tempdir_in("/tmp").unwrap();
        std::fs::set_permissions(runtime.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let socket = runtime.path().join("control.sock");
        let first = Server::bind(&socket).unwrap();
        // Model another PTY process between fork and exec without relying on timing.
        let inherited = first.runtime_lock.try_clone().unwrap();
        assert!(Server::bind(&socket).is_err());
        first.run(async {}).await.unwrap();

        let second = Server::bind(&socket).unwrap();
        drop(inherited);
        assert!(Server::bind(&socket).is_err());
        second.run(async {}).await.unwrap();
    }
}
