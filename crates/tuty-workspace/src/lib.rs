//! Local session owner. The GUI is a disposable client.
mod automation;
mod terminal_lifecycle;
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
use terminal_lifecycle::Lifecycle;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    task::JoinSet,
};
use tuty_protocol::{
    CloseTarget, Create, ErrorCode, EventKind, EventTarget, Launch, LaunchInfo, Layout,
    LayoutAction, MAX_REQUEST_FRAME, MAX_RESPONSE_FRAME, NewTab, NewTabPlacement, Placement,
    Request, Response, SessionId, Size, Status, SurfaceId, VERSION,
};
use tuty_protocol::{
    Message, MessageDelivery, MessageId, MessageTarget, SidebarReveal, SplitAxis, SplitMode, TabId,
    UndoId,
};
use tuty_session::{CloseState, Session};
use uuid::Uuid;
use workspace::{Model, SplitChange, Store};

pub struct OpenWindow {
    pub session: Option<SessionId>,
    pub controlled: bool,
    pub reply: tokio::sync::oneshot::Sender<Result<(), (ErrorCode, String)>>,
}

struct Registry {
    sessions: HashMap<SessionId, Arc<Session>>,
    attachments: HashMap<SessionId, Uuid>,
    lifecycle: Lifecycle,
    changes: tokio::sync::watch::Sender<()>,
    automation: Automation,
    sidebar_reveal: Option<SidebarReveal>,
    mailboxes: automation::mailbox::Mailboxes,
    mailbox_readers: HashMap<SessionId, Uuid>,
    socket: PathBuf,
    session_executable: Option<PathBuf>,
    windows: Option<tokio::sync::mpsc::Sender<OpenWindow>>,
}
impl Registry {
    fn current_session(
        &self,
        model: &Model,
        thread: Option<Uuid>,
        session: Option<SessionId>,
    ) -> Result<Response, Failure> {
        let id = match (thread, session) {
            (Some(thread), None) => {
                let mut matches = self.automation.bindings.iter().filter(|(id, b)| {
                    b.thread == thread && self.lifecycle.is_running(id) && b.live()
                });
                let Some((&id, _)) = matches.next() else {
                    return Err(invalid(
                        "Codex session identification is not available yet. Try again after the conversation has been saved.",
                    ));
                };
                if matches.next().is_some() {
                    return Err(invalid(
                        "This Codex conversation is open in multiple terminals. Specify a session ID explicitly.",
                    ));
                }
                id
            }
            (None, Some(id)) => id,
            _ => return Err(invalid("specify one session or conversation")),
        };
        self.live_session(id).map_err(operation_error)?;

        let surface_id = self.sessions[&id]
            .target
            .surface
            .filter(|s| model.has_binding(*s, id));
        let location = surface_id.and_then(|s| model.locate(s).ok());
        Ok(Response::CurrentSession {
            session_id: id,
            workspace_id: surface_id.and_then(|s| model.owner(s).ok().flatten()),
            surface_id,
            tab_id: location.and_then(|(_, tab)| tab),
        })
    }

    fn live_session(&self, id: SessionId) -> Result<(), ErrorCode> {
        let session = self.sessions.get(&id).ok_or(ErrorCode::UnknownSession)?;
        let info = session.info();
        match info.status {
            Status::Running if info.pid == 0 => Err(ErrorCode::SessionUnavailable),
            Status::Running => Ok(()),
            Status::Exited { .. } => Err(ErrorCode::Exited),
            Status::Failed { .. } => Err(ErrorCode::SessionUnavailable),
        }
    }

    fn send_message(
        &mut self,
        layout: &Layout,
        from: Option<SessionId>,
        target: MessageTarget,
        body: String,
    ) -> Result<MessageDelivery, Failure> {
        if let Some(from) = from {
            self.live_session(from).map_err(message_error)?;
        }
        let targets = match target {
            MessageTarget::Sessions { ids } => ids,
            MessageTarget::All => self
                .lifecycle
                .running_sessions()
                .filter(|id| Some(*id) != from && self.live_session(*id).is_ok())
                .collect(),
            MessageTarget::Workspace { id } => {
                let workspace = layout
                    .tree
                    .workspace(id)
                    .ok_or_else(|| invalid("unknown workspace"))?;
                workspace
                    .surfaces()
                    .chain(
                        layout
                            .tree
                            .auxiliary_terminals
                            .iter()
                            .filter(|terminal| terminal.key.workspace() == Some(id))
                            .map(|terminal| terminal.surface),
                    )
                    .filter_map(|surface| layout.surface(surface)?.session)
                    .filter(|session| Some(*session) != from && self.live_session(*session).is_ok())
                    .collect()
            }
            MessageTarget::Peer => {
                let from = from.ok_or_else(|| invalid("peer targeting requires a sender"))?;
                let peer = layout
                    .tree
                    .workspaces
                    .iter()
                    .flat_map(|workspace| workspace.tabs())
                    .filter_map(|tab| {
                        let left = layout.surface(tab.left)?.session?;
                        let right = layout.surface(tab.right?)?.session?;
                        if from == left {
                            Some(right)
                        } else if from == right {
                            Some(left)
                        } else {
                            None
                        }
                    })
                    .next()
                    .ok_or_else(|| invalid("sender has no terminal peer in its split"))?;
                vec![peer]
            }
        };
        let id = MessageId::new();
        let mut delivery = MessageDelivery {
            id,
            queued: Vec::new(),
            rejected: Vec::new(),
        };
        let mut seen = HashSet::new();
        for to in targets.into_iter().filter(|to| seen.insert(*to)) {
            let accepted = self.live_session(to).and_then(|()| {
                self.mailboxes.enqueue(Message {
                    id,
                    from,
                    to,
                    body: body.clone(),
                })
            });
            match accepted {
                Ok(()) => {
                    let surface = layout
                        .surfaces
                        .iter()
                        .find(|surface| surface.session == Some(to))
                        .map(|surface| surface.id);
                    let workspace = surface.and_then(|surface| {
                        layout
                            .tree
                            .workspaces
                            .iter()
                            .find(|workspace| workspace.surfaces().any(|id| id == surface))
                            .map(|workspace| workspace.id)
                            .or_else(|| {
                                layout
                                    .tree
                                    .auxiliary_terminals
                                    .iter()
                                    .find(|terminal| terminal.surface == surface)?
                                    .key
                                    .workspace()
                            })
                    });
                    self.automation.publish(
                        EventTarget {
                            session: Some(to),
                            workspace,
                            surface,
                        },
                        EventKind::Message { id, from },
                    );
                    delivery.queued.push(to);
                }
                Err(error) => delivery.rejected.push((to, error)),
            }
        }
        if !delivery.queued.is_empty() {
            self.automation.activity_revision += 1;
        }
        Ok(delivery)
    }

    fn publish_selection(
        &mut self,
        previous: (Option<TabId>, EventTarget),
        current: (Option<TabId>, EventTarget),
    ) {
        let (old_tab, old_target) = previous;
        let (tab, target) = current;
        if old_tab != tab || old_target.workspace != target.workspace {
            self.automation
                .publish(target, EventKind::SessionSelected { tab });
        } else if tab.is_some() && old_target.surface != target.surface {
            self.automation
                .publish(target, EventKind::PaneFocused { tab });
        }
    }

    fn project(&self, mut layout: Layout) -> Response {
        layout.activity_revision = self.automation.activity_revision;
        layout.activity.clone_from(&self.automation.activity);
        layout.sidebar_reveal = self.sidebar_reveal;
        for surface in &mut layout.surfaces {
            surface.pending_messages = surface.session.and_then(|id| self.mailboxes.pending(id));
        }
        Response::Layout(layout)
    }
}
fn event_target(layout: &Model, session: &Session) -> EventTarget {
    session
        .target
        .surface
        .and_then(|surface| layout.session_target(surface, session.id))
        .or_else(|| layout.detached_target(session.id))
        .unwrap_or(session.target)
}

type Shared = Arc<Mutex<Registry>>;

/// A successful, explicit navigation request for the workspace window.
/// The selected target may already have been active in the project tree.
#[derive(Clone, Copy)]
pub struct ProjectNavigation {
    /// Capture before waiting for a mutation or a helper. The window can
    /// supersede this request while the service is still completing it.
    pub requested_at: std::time::Instant,
    pub revision: u64,
    pub target: EventTarget,
}

// A child can call back over IPC before its helper answers the first info request.
// Closing the per-ID channel releases every waiter after publication or rollback.
struct PendingLaunch<'a> {
    registry: &'a Shared,
    id: SessionId,
}

impl<'a> PendingLaunch<'a> {
    fn new(registry: &'a Shared, id: SessionId) -> Self {
        registry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .lifecycle
            .begin_launch(id);
        Self { registry, id }
    }

    fn spawn(
        &self,
        create: Create,
        target: EventTarget,
        login_shell: bool,
    ) -> Result<(Arc<Session>, Option<Failure>), Failure> {
        let (socket, executable) = {
            let registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
            (registry.socket.clone(), registry.session_executable.clone())
        };
        match Session::spawn(
            self.id,
            create,
            &socket,
            target,
            executable.as_deref(),
            login_shell,
        ) {
            Ok(session) => Ok((Arc::new(session), None)),
            Err(error) => match Session::recover_launch(&socket, self.id) {
                Ok(Some(session)) => Ok((Arc::new(session), Some(invalid(error)))),
                Ok(None) => Err(invalid(error)),
                Err(recovery) => Err(internal(format!(
                    "{error}. Cannot recover launch: {recovery}"
                ))),
            },
        }
    }
}

impl Drop for PendingLaunch<'_> {
    fn drop(&mut self) {
        self.registry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .lifecycle
            .finish_launch(self.id);
    }
}

fn pending_sessions(
    store: &Store,
    sessions: &HashMap<SessionId, Arc<Session>>,
) -> Vec<Arc<Session>> {
    store
        .pending_close()
        .iter()
        .filter_map(|id| sessions.get(id).cloned())
        .collect()
}

// Publish the entire committed batch before any owner RPC. A slow or broken
// owner must not let a later helper start its command after the close reply.
fn request_discards(sessions: &[Arc<Session>]) -> Result<()> {
    let mut result = Ok(());
    for session in sessions {
        if let Err(error) = session.request_discard() {
            result = Err(error.context(format!(
                "close committed but could not mark session {} for discard",
                session.id
            )));
        }
    }
    result
}

fn retry_discards(sessions: &[Arc<Session>]) -> Vec<SessionId> {
    if let Err(error) = request_discards(sessions) {
        eprintln!("{error:#}");
    }
    finish_discards(sessions)
}

fn finish_discards(sessions: &[Arc<Session>]) -> Vec<SessionId> {
    sessions
        .iter()
        .filter(|session| session.discard() == Ok(true))
        .map(|session| session.id)
        .collect()
}

#[derive(Clone)]
struct Workspaces {
    navigation: tokio::sync::watch::Sender<Option<ProjectNavigation>>,
    store: Arc<Mutex<Store>>,
    /// Keep a mutation in flight until it finishes even if its client task is canceled.
    mutation: Arc<tokio::sync::Mutex<()>>,
    close_requested: Arc<tokio::sync::Notify>,
}
impl Workspaces {
    fn notify_navigation(&self, model: &Model, requested_at: std::time::Instant) {
        self.navigation.send_replace(Some(ProjectNavigation {
            requested_at,
            revision: model.revision(),
            target: model.selection().1,
        }));
    }
    async fn save_directories(&self, registry: &Shared, refresh: bool) -> Result<()> {
        let store = self.store.clone();
        let mutation = self.mutation.clone();
        let registry = registry.clone();
        tokio::task::spawn_blocking(move || {
            let (sessions, pending): (Vec<_>, Vec<_>) = {
                let _guard = mutation.blocking_lock();
                let mut store = store.lock().unwrap_or_else(|e| e.into_inner());
                store.expire_undoable_closes()?;
                let registry = registry.lock().unwrap_or_else(|e| e.into_inner());
                let sessions = store
                    .model
                    .bound_sessions()
                    .filter_map(|(surface, id)| {
                        Some((surface, registry.sessions.get(&id)?.clone()))
                    })
                    .collect();
                let pending = pending_sessions(&store, &registry.sessions);
                (sessions, pending)
            };
            let completed = retry_discards(&pending);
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
            let _guard = mutation.blocking_lock();
            let mut store = store.lock().unwrap_or_else(|e| e.into_inner());
            store.finish_close(&completed)?;
            let exited_detached: Vec<_> = {
                let registry = registry.lock().unwrap_or_else(|e| e.into_inner());
                store
                    .model
                    .detached_sessions()
                    .filter(|id| !registry.lifecycle.is_running(id))
                    .collect()
            };
            let targets = store.checkpoint_directories(directories, &exited_detached)?;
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
                _ = ticks.tick() => {}
                _ = self.close_requested.notified() => {}
            }
            if let Err(error) = self.save_directories(&registry, false).await {
                eprintln!("save terminal directories: {error:#}");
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
/// Local GUI access shares the public control socket's exclusive attachment registry.
#[derive(Clone)]
pub struct Terminals(Shared);
pub struct Attachment {
    registry: Shared,
    owner: Uuid,
    pub session: Arc<Session>,
}
impl Drop for Attachment {
    fn drop(&mut self) {
        let mut registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        if registry.attachments.get(&self.session.id) == Some(&self.owner) {
            registry.attachments.remove(&self.session.id);
        }
    }
}
impl Terminals {
    /// Search a live session on a background worker without acquiring a display lease.
    pub fn find(
        &self,
        id: SessionId,
        query: tuty_session::Find,
    ) -> Result<tuty_session::Matches, ErrorCode> {
        let session = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .sessions
            .get(&id)
            .cloned()
            .ok_or(ErrorCode::UnknownSession)?;
        session.find(query)
    }
    pub fn attach(&self, id: SessionId) -> Result<Attachment> {
        let mut registry = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let session = registry
            .sessions
            .get(&id)
            .cloned()
            .context("unknown session")?;
        anyhow::ensure!(
            !registry.attachments.contains_key(&id),
            "session already has a controlling window"
        );
        let owner = Uuid::new_v4();
        registry.attachments.insert(id, owner);
        Ok(Attachment {
            session,
            registry: self.0.clone(),
            owner,
        })
    }
    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<()> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .changes
            .subscribe()
    }
    pub fn titles(&self) -> HashMap<SessionId, String> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .sessions
            .iter()
            .map(|(id, s)| (*id, s.info().title))
            .collect()
    }
}
impl Server {
    /// Follow explicit navigation without treating automatic focus recovery
    /// after a close, move or session replacement as a navigation request.
    pub fn project_navigation(&self) -> tokio::sync::watch::Receiver<Option<ProjectNavigation>> {
        self.workspaces.navigation.subscribe()
    }

    pub fn terminals(&self) -> Terminals {
        Terminals(self.registry.clone())
    }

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
                Some("layout.json" | "server.lock" | "command-history.json")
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
        let mut store = Store::open(directory.join("layout.json"))?;
        store.expire_undoable_closes()?;
        let bound: Vec<_> = store.model.bound_sessions().map(|(_, id)| id).collect();
        let sessions: HashMap<_, _> =
            Session::discover(path, &store.protected_close_sessions(), &bound)?
                .into_iter()
                .map(|session| (session.id, Arc::new(session)))
                .collect();
        let lifecycle = Lifecycle::from_discovered(&sessions);
        store.reconcile(|id| sessions.contains_key(&id))?;
        let pending = pending_sessions(&store, &sessions);
        let completed = retry_discards(&pending);
        store.finish_close(&completed)?;
        let workspaces = Workspaces {
            navigation: tokio::sync::watch::channel(None).0,
            store: Arc::new(Mutex::new(store)),
            mutation: Arc::new(tokio::sync::Mutex::new(())),
            close_requested: Arc::new(tokio::sync::Notify::new()),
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
                lifecycle,
                changes: tokio::sync::watch::channel(()).0,
                mailboxes: Default::default(),
                mailbox_readers: HashMap::new(),
                sidebar_reveal: None,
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
        let lifecycle_refresh = self
            .registry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .lifecycle
            .refresh_signal();
        lifecycle_refresh.notify_one();
        let mut refresh = JoinSet::new();
        let result = loop {
            tokio::select! {
                _ = &mut shutdown => break Ok(()),
                Some(done) = refresh.join_next(), if !refresh.is_empty() => done?,
                _ = lifecycle_refresh.notified(), if refresh.is_empty() => {
                    let registry = self.registry.clone();
                    let store = self.workspaces.store.clone();
                    refresh.spawn_blocking(move || terminal_lifecycle::refresh(&registry, &store));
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
        while let Some(done) = refresh.join_next().await {
            done?;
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
    mailbox: Option<SessionId>,
    last_view: Option<(u64, usize)>,
}
enum LaunchRequest {
    Terminal(Launch),
    Peer {
        session: SessionId,
        cwd: PathBuf,
        program: String,
        args: Vec<String>,
    },
    Tab(NewTab),
    Duplicate(Option<SessionId>),
    Restore(SurfaceId),
    EnsureTab(tuty_protocol::WorkspaceId),
    NewTerminalTab(tuty_protocol::WorkspaceId),
    Auxiliary(tuty_protocol::AuxiliaryKey, Option<PathBuf>),
    Split {
        session: Option<SessionId>,
        mode: SplitMode,
        axis: Option<SplitAxis>,
    },
}

enum LayoutEdit {
    Apply(LayoutAction),
    Close { scope: CloseScope, confirmed: bool },
}
enum CloseScope {
    Workspace(tuty_protocol::WorkspaceClose),
    Selected(Vec<CloseTarget>),
    Single {
        target: CloseTarget,
        split_only: bool,
        defer_tab: bool,
    },
    Tabs {
        targets: Vec<CloseTarget>,
        undoable: bool,
    },
}
enum ReopenTarget {
    Undo(UndoId),
    Recent(Option<String>),
}
enum EditResult {
    Done(Response),
    Recheck(CloseScope),
    TabsClosed {
        tabs: Vec<TabId>,
        sessions: Vec<Arc<Session>>,
    },
}
async fn helper_call<T: Send + 'static>(
    call: impl FnOnce() -> Result<T, ErrorCode> + Send + 'static,
) -> Result<T, Failure> {
    tokio::task::spawn_blocking(call)
        .await
        .map_err(internal)?
        .map_err(operation_error)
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
                EditResult::TabsClosed { tabs, sessions } => {
                    self.workspaces.close_requested.notify_one();
                    return tokio::task::spawn_blocking(move || {
                        wait_for_closed_tabs(tabs, sessions)
                    })
                    .await
                    .map_err(internal);
                }
                EditResult::Recheck(scope) => {
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    edit = LayoutEdit::Close {
                        scope,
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
        let requested_at = std::time::Instant::now();
        let workspaces = self.workspaces.clone();
        let registry = self.registry.clone();
        let mutation = workspaces.mutation.clone().lock_owned().await;
        tokio::task::spawn_blocking(move || {
            let _mutation = mutation;
            let mut store = workspaces.store.lock().unwrap_or_else(|e| e.into_inner());
            let mut stop = Vec::new();
            let checked_close = matches!(edit, LayoutEdit::Close { .. });
            let navigation = matches!(
                edit,
                LayoutEdit::Apply(
                    LayoutAction::ActivateWorkspace { .. }
                        | LayoutAction::ActivateTab { .. }
                        | LayoutAction::NavigateWorkspaces { .. }
                        | LayoutAction::NavigateTabs { .. }
                        | LayoutAction::Focus { .. }
                        | LayoutAction::OpenExtension { .. }
                        | LayoutAction::CreateWorkspace { .. }
                        | LayoutAction::EnsureWorkspace { .. }
                        | LayoutAction::ControlTab {
                            operation: tuty_protocol::TabControl::Select
                                | tuty_protocol::TabControl::Focus { .. },
                            ..
                        }
                )
            );
            let (actions, closed_tabs, undoable) = match edit {
                LayoutEdit::Apply(action) => {
                    store.model.check_detach(&action).map_err(invalid)?;
                    (vec![action], None, false)
                }
                LayoutEdit::Close { scope, confirmed } => {
                    if let CloseScope::Single {
                        target,
                        split_only: true,
                        ..
                    } = &scope
                    {
                        store.model.check_split_close(target).map_err(invalid)?;
                    }
                    let targets = match &scope {
                        CloseScope::Single { target, .. } => std::slice::from_ref(target),
                        CloseScope::Selected(targets) => {
                            let mut seen = HashSet::new();
                            for target in targets {
                                if target.pane.is_some()
                                    || !target.tab.is_some_and(|tab| seen.insert(tab))
                                    || store
                                        .model
                                        .workspace(target.workspace)
                                        .map_err(invalid)?
                                        .collapsed
                                        == Some(true)
                                {
                                    return Err(invalid("expected distinct visible tabs"));
                                }
                            }
                            targets.as_slice()
                        }
                        CloseScope::Tabs { targets, .. } => targets.as_slice(),
                        CloseScope::Workspace(target) => {
                            store.model.check_workspace_close(target).map_err(invalid)?;
                            target.targets.as_slice()
                        }
                    };
                    // A second client may have moved the tab or replaced a shell
                    // while the first client was showing the confirmation.
                    let mut actions = targets
                        .iter()
                        .map(|target| {
                            let action = store.model.close_action(target)?;
                            if matches!(scope, CloseScope::Tabs { .. }) {
                                store.model.check_detach(&action)?;
                            }
                            Ok(action)
                        })
                        .collect::<Result<Vec<_>>>()
                        .map_err(invalid)?;
                    {
                        let registry = registry.lock().unwrap_or_else(|e| e.into_inner());
                        for id in targets
                            .iter()
                            .flat_map(|target| target.bindings.iter().filter_map(|(_, id)| *id))
                        {
                            let session = registry.sessions.get(&id).ok_or_else(|| {
                                failure(ErrorCode::UnknownSession, "unknown session")
                            })?;
                            stop.push(session.clone());
                        }
                    }
                    if !confirmed {
                        // The mutation guard keeps the validated bindings stable.
                        drop(store);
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
                            return Ok(EditResult::Recheck(scope));
                        }
                        if !busy.is_empty() {
                            return match scope {
                                CloseScope::Single { target, .. } => {
                                    Ok(EditResult::Done(Response::ConfirmClose { target, busy }))
                                }
                                CloseScope::Workspace(target) => {
                                    Ok(EditResult::Done(Response::ConfirmWorkspaceClose {
                                        target,
                                        busy,
                                    }))
                                }
                                CloseScope::Selected(targets) => {
                                    Ok(EditResult::Done(Response::ConfirmSelectedTabs {
                                        targets,
                                        busy,
                                    }))
                                }
                                CloseScope::Tabs { .. } => Err(failure(
                                    ErrorCode::Busy,
                                    "a tab has a busy terminal; use --force to stop its job",
                                )),
                            };
                        }
                        store = workspaces.store.lock().unwrap_or_else(|e| e.into_inner());
                    }
                    let (tabs, undoable) = match scope {
                        CloseScope::Single {
                            defer_tab, target, ..
                        } => (
                            None,
                            defer_tab
                                && target.pane.is_none()
                                && target.bindings.iter().all(|(_, session)| session.is_some()),
                        ),
                        CloseScope::Workspace(target) => {
                            actions.push(LayoutAction::CloseWorkspace {
                                workspace: target.workspace,
                            });
                            (None, false)
                        }
                        CloseScope::Selected(targets) => (
                            None,
                            targets
                                .iter()
                                .all(|target| target.bindings.iter().all(|(_, id)| id.is_some())),
                        ),
                        CloseScope::Tabs { targets, undoable } => (
                            Some(
                                targets
                                    .into_iter()
                                    .filter_map(|target| target.tab)
                                    .collect(),
                            ),
                            undoable,
                        ),
                    };
                    (actions, tabs, undoable)
                }
            };
            let mut next = store.model.clone();
            let previous_selection = next.selection();
            let undo_id = next
                .record_closes(&actions, checked_close, undoable)
                .map_err(invalid)?;
            let mut changed = Vec::new();
            let mut reveal = None;
            for action in actions {
                if matches!(
                    action,
                    LayoutAction::SetSidebarCollapsed { collapsed: true }
                ) {
                    reveal = previous_selection.1.workspace;
                }
                let target = next.layout_target(&action);
                if next.apply(action).map_err(invalid)? {
                    changed.push(target);
                }
            }
            let mut discard_result = Ok(());
            if !changed.is_empty() {
                if undo_id.is_none() {
                    next.queue_close(stop.iter().map(|session| session.id));
                }
                next.remember_detached_targets(&store.model);
                store.commit(next).map_err(internal)?;
                if undo_id.is_none() {
                    discard_result = request_discards(&stop);
                }
                if closed_tabs.is_none() && undo_id.is_none() && !stop.is_empty() {
                    drop(store);
                    let completed = finish_discards(&stop);
                    store = workspaces.store.lock().unwrap_or_else(|e| e.into_inner());
                    store.finish_close(&completed).map_err(internal)?;
                    if completed.len() < stop.len() {
                        workspaces.close_requested.notify_one();
                    }
                }
            }
            let mut registry = registry.lock().unwrap_or_else(|e| e.into_inner());
            if navigation {
                workspaces.notify_navigation(&store.model, requested_at);
            }
            if let Some(workspace) = reveal {
                registry.automation.activity_revision += 1;
                registry.sidebar_reveal = Some(SidebarReveal {
                    workspace,
                    sequence: registry.automation.activity_revision,
                });
            }
            for target in changed {
                registry.automation.publish(
                    target,
                    EventKind::Layout {
                        revision: store.model.revision(),
                    },
                );
            }
            registry.publish_selection(previous_selection, store.model.selection());
            // Report the committed edit even if a marker write needs a retry.
            if let Err(error) = discard_result {
                workspaces.close_requested.notify_one();
                return Err(internal(error));
            }
            if let Some(tabs) = closed_tabs {
                if let Some(id) = undo_id {
                    return Ok(EditResult::Done(Response::DeferredClose {
                        id,
                        tabs,
                        sessions: stop.iter().map(|session| session.id).collect(),
                    }));
                }
                return Ok(EditResult::TabsClosed {
                    tabs,
                    sessions: stop,
                });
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

    async fn reopen(&self, reopen: ReopenTarget) -> Result<Response, Failure> {
        let workspaces = self.workspaces.clone();
        let registry = self.registry.clone();
        let mutation = workspaces.mutation.clone().lock_owned().await;
        let (initial, recent) = tokio::task::spawn_blocking(move || {
            let _mutation = mutation;
            let mut store = workspaces.store.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(reopen, ReopenTarget::Recent(_)) {
                store.expire_undoable_closes().map_err(internal)?;
                let pending = {
                    let registry = registry.lock().unwrap_or_else(|e| e.into_inner());
                    pending_sessions(&store, &registry.sessions)
                };
                if let Err(error) = request_discards(&pending) {
                    eprintln!("{error:#}");
                    workspaces.close_requested.notify_one();
                }
            }
            let mut next = store.model.clone();
            let previous = next.selection();
            let can_restore = |id| {
                let session = registry
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .sessions
                    .get(&id)
                    .cloned();
                session.is_some_and(|session| session.can_restore_surface())
            };
            let (targets, recent) = match reopen {
                ReopenTarget::Undo(id) => {
                    (next.undo_close(id, can_restore).map_err(invalid)?, None)
                }
                ReopenTarget::Recent(target) => {
                    let reopened = next
                        .open_recent(target.as_deref(), can_restore)
                        .map_err(invalid)?;
                    (reopened.targets, Some((reopened.item, reopened.shells)))
                }
            };
            store.commit(next).map_err(internal)?;
            let mut registry = registry.lock().unwrap_or_else(|e| e.into_inner());
            for target in targets {
                registry.automation.publish(
                    target,
                    EventKind::Layout {
                        revision: store.model.revision(),
                    },
                );
            }
            registry.publish_selection(previous, store.model.selection());
            let layout = store
                .model
                .projection(None)
                .expect("unconditional projection");
            Ok::<_, Failure>((registry.project(layout), recent))
        })
        .await
        .map_err(internal)??;
        let Some((item, shells)) = recent else {
            return Ok(initial);
        };
        let mut failures = Vec::new();
        let response = if shells.is_empty() {
            initial
        } else {
            for surface in shells {
                if let Err((_, message)) = self.launch(LaunchRequest::Restore(surface)).await {
                    failures.push((surface, message));
                }
            }
            let store = self
                .workspaces
                .store
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
            registry.project(
                store
                    .model
                    .projection(None)
                    .expect("unconditional projection"),
            )
        };
        let Response::Layout(layout) = response else {
            unreachable!("workspace projection")
        };
        Ok(Response::RecentOpened {
            item,
            layout: Box::new(layout),
            failures,
        })
    }

    async fn launch(&self, request: LaunchRequest) -> Result<Response, Failure> {
        let requested_at = std::time::Instant::now();
        let login_shell = matches!(request, LaunchRequest::Duplicate(_));
        let workspaces = self.workspaces.clone();
        let registry = self.registry.clone();
        let mutation = workspaces.mutation.clone().lock_owned().await;
        tokio::task::spawn_blocking(move || {
            let _mutation = mutation;
            let request = match request {
                LaunchRequest::Duplicate(session) => {
                    let (directory, focused) = {
                        let store = workspaces.store.lock().unwrap_or_else(|e| e.into_inner());
                        let (directory, focused) =
                            store.model.duplicate_source(session).map_err(invalid)?;
                        (directory.to_path_buf(), focused)
                    };
                    let cwd = match focused {
                        Some(id) => {
                            let session = registry
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .sessions
                                .get(&id)
                                .cloned()
                                .ok_or_else(|| operation_error(ErrorCode::SessionUnavailable))?;
                            session.directory().map_err(operation_error)?
                        }
                        None => directory,
                    };
                    LaunchRequest::Tab(NewTab {
                        placement: NewTabPlacement::After { session },
                        cwd: Some(cwd),
                        name: None,
                        program: None,
                        args: Vec::new(),
                        background: false,
                    })
                }
                request => request,
            };
            let mut store = workspaces.store.lock().unwrap_or_else(|e| e.into_inner());
            let mut next = store.model.clone();
            let previous_selection = next.selection();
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
            let navigation = matches!(
                request,
                LaunchRequest::NewTerminalTab(_)
                    | LaunchRequest::Terminal(_)
                    | LaunchRequest::Tab(NewTab {
                        background: false,
                        ..
                    })
            );
            let mut expand = None;
            let (surface, cwd, program, args) = match request {
                LaunchRequest::NewTerminalTab(workspace) => {
                    let (surface, cwd) = next.new_terminal_tab(workspace).map_err(invalid)?;
                    expand = Some(workspace);
                    (surface, cwd, None, Vec::new())
                }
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
                    let (surface, _) = next.add(&launch, cwd.clone(), false).map_err(invalid)?;
                    (surface, cwd, launch.program, launch.args)
                }
                LaunchRequest::Peer {
                    session,
                    cwd,
                    program,
                    args,
                } => {
                    let surface = next.add_peer(session, &cwd).map_err(invalid)?;
                    (surface, cwd, Some(program), args)
                }
                LaunchRequest::Tab(tab) => {
                    let (workspace, anchor, after) =
                        next.new_tab_location(tab.placement).map_err(invalid)?;
                    let root = &next.workspace(workspace).map_err(invalid)?.root;
                    let cwd = tab.cwd.unwrap_or_else(|| root.clone());
                    if !cwd.is_absolute() || !cwd.is_dir() {
                        return Err(invalid("Expected an existing absolute terminal directory"));
                    }
                    let launch = Launch {
                        cwd: None,
                        workspace,
                        placement: Placement::Tab,
                        name: tab.name,
                        program: tab.program,
                        args: tab.args,
                    };
                    let (surface, tab_id) = next
                        .add(&launch, cwd.clone(), tab.background)
                        .map_err(invalid)?;
                    if anchor.is_some() {
                        next.apply(LayoutAction::MoveTab {
                            workspace,
                            tab: tab_id,
                            anchor,
                            after,
                        })
                        .map_err(invalid)?;
                    }
                    (surface, cwd, launch.program, launch.args)
                }
                LaunchRequest::Duplicate(_) => {
                    unreachable!("duplicate source resolved before launching")
                }
                LaunchRequest::Split {
                    session,
                    mode,
                    axis,
                } => match next.configure_split(session, mode, axis).map_err(invalid)? {
                    SplitChange::Launch { surface, cwd } => (surface, cwd, None, Vec::new()),
                    change => {
                        if let SplitChange::Updated(target) = change {
                            store.commit(next).map_err(internal)?;
                            registry
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .automation
                                .publish(
                                    target,
                                    EventKind::Layout {
                                        revision: store.model.revision(),
                                    },
                                );
                        }
                        let registry = registry.lock().unwrap_or_else(|e| e.into_inner());
                        return Ok(registry.project(
                            store
                                .model
                                .projection(None)
                                .expect("unconditional projection"),
                        ));
                    }
                },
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
                        if session.needs_exit_tracking() {
                            next.queue_close([session.id]);
                        }
                        if let Some(directory) = session.confirmed_directory() {
                            cwd = directory;
                        }
                        if matches!(info.status, Status::Running) {
                            if info.pid == 0 {
                                return Err(invalid(
                                    "terminal session startup could not be confirmed",
                                ));
                            }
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
            let id = SessionId::new();
            let previous = store.model.clone();
            next.bind(surface, id, create.cwd.clone())
                .map_err(internal)?;
            next.remember_detached_targets(&previous);
            // Keep the previous tree visible until the owner can be registered.
            let next = store.persist(next).map_err(internal)?;
            drop(store);
            let pending = PendingLaunch::new(&registry, id);
            let result = pending.spawn(create, target, login_shell);
            let mut store = workspaces.store.lock().unwrap_or_else(|e| e.into_inner());
            // Rollback must advance past the revision already on disk.
            store.model = next;
            let (session, launch_error) = match result {
                Ok(owner) => owner,
                Err(error) => {
                    store.commit(previous).map_err(internal)?;
                    return Err(error);
                }
            };
            let disclosure = expand
                .filter(|_| launch_error.is_none())
                .map(|workspace| store.expand_workspace(workspace))
                .transpose();
            let info = session.info();
            let mut registry = registry.lock().unwrap_or_else(|e| e.into_inner());
            registry.automation.publish(
                session.target,
                EventKind::Layout {
                    revision: store.model.revision(),
                },
            );
            registry.register(session);
            registry.publish_selection(previous_selection, store.model.selection());
            if let Some(error) = launch_error {
                return Err(error);
            }
            disclosure.map_err(internal)?;
            if navigation {
                workspaces.notify_navigation(&store.model, requested_at);
            }
            Ok(Response::Launched(LaunchInfo {
                surface,
                session: info,
            }))
        })
        .await
        .map_err(internal)?
    }

    async fn wait_for_launch(&self, id: SessionId) -> Result<(), Failure> {
        // Leave time for the response within the client's five-second read deadline.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
        loop {
            let mut pending = {
                let registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
                let Some(waiter) = registry.launch_waiter(id) else {
                    return Ok(());
                };
                waiter
            };
            // Closing the launch channel and a metadata update both require a recheck.
            if tokio::time::timeout_at(deadline, pending.changed())
                .await
                .is_err()
            {
                return Err(operation_error(ErrorCode::SessionUnavailable));
            }
        }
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
                    let registry = self.registry.clone();
                    tokio::task::spawn_blocking(move || {
                        let pending = PendingLaunch::new(&registry, SessionId::new());
                        let (session, launch_error) = pending.spawn(create, EventTarget::default(), false)?;
                        let info = session.info();
                        registry.lock().unwrap_or_else(|e| e.into_inner()).register(session);
                        if let Some(error) = launch_error {
                            return Err(error);
                        }
                        Ok(Response::Created(info))
                    }).await.map_err(internal)??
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
                    let session = self.session(id, true)?;
                    helper_call(move || session.input(input)).await?;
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
                    match helper_call(move || session.screen(revision, scroll_offset)).await? {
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
                        session.preview(revision).map(|screen| {
                            screen.map_or(Response::Unchanged, |screen| {
                                Response::Preview(screen)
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
                Request::CloseWorkspace { target, confirmed } => {
                    self.change_layout(LayoutEdit::Close {
                        scope: CloseScope::Workspace(target), confirmed,
                    }).await?
                }
                Request::CloseRestorableTab { target, confirmed } => {
                    self.change_layout(LayoutEdit::Close {
                        scope: CloseScope::Single { target, split_only: false, defer_tab: true }, confirmed,
                    }).await?
                }
                Request::CloseTerminals { target, confirmed } => {
                    self.change_layout(LayoutEdit::Close {
                        scope: CloseScope::Single { target, split_only: false, defer_tab: false }, confirmed,
                    }).await?
                }
                Request::CloseSplit { target, confirmed } => {
                    self.change_layout(LayoutEdit::Close {
                        scope: CloseScope::Single { target, split_only: true, defer_tab: false }, confirmed,
                    }).await?
                }
                Request::CloseSelectedTabs { targets, confirmed } => {
                    if !(2..=512).contains(&targets.len()) {
                        return Err(invalid("select between 2 and 512 tabs"));
                    }
                    self.change_layout(LayoutEdit::Close {
                        scope: CloseScope::Selected(targets), confirmed,
                    }).await?
                }
                Request::CloseTabs { sessions, confirmed, undoable } => {
                    if sessions.len() > 512 {
                        return Err(invalid("provide at most 512 session IDs"));
                    }
                    let targets = self.workspaces.store.lock().unwrap_or_else(|e| e.into_inner())
                        .model.close_tabs(&sessions).map_err(invalid)?;
                    self.change_layout(LayoutEdit::Close {
                        scope: CloseScope::Tabs { targets, undoable }, confirmed,
                    }).await?
                }
                Request::UndoClose { id } => self.reopen(ReopenTarget::Undo(id)).await?,
                Request::OpenRecent { target } => self.reopen(ReopenTarget::Recent(target)).await?,
                Request::ListRecent => Response::Recent(
                    self.workspaces.store.lock().unwrap_or_else(|e| e.into_inner()).model.recent()
                ),
                Request::ClearRecent => self.change_layout(LayoutEdit::Apply(LayoutAction::ClearRecent)).await?,
                Request::SetSplit { session, mode, axis } => {
                    self.launch(LaunchRequest::Split { session, mode, axis }).await?
                }
                Request::Launch(launch) => self.launch(LaunchRequest::Terminal(launch)).await?,
                Request::LaunchPeer { session, cwd, program, args } => {
                    self.launch(LaunchRequest::Peer { session, cwd, program, args }).await?
                }
                Request::LaunchTab(tab) => self.launch(LaunchRequest::Tab(tab)).await?,
                Request::NewTerminalTab { workspace } => self.launch(LaunchRequest::NewTerminalTab(workspace)).await?,
                Request::DuplicateTab { session } => self.launch(LaunchRequest::Duplicate(session)).await?,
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
                Request::ListHooks => {
                    let registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
                    Response::Hooks(registry.automation.hooks())
                }
                Request::ReloadConfig | Request::ReloadHooks => {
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
                    if matches!(request, Request::ReloadHooks) {
                        Response::Hooks(registry.automation.hooks())
                    } else {
                        Response::Commands(
                            registry.automation.commands(None).expect("unconditional command list"),
                        )
                    }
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
                Request::SessionDirectory { id } => {
                    let session = self.session(id, false)?;
                    Response::Directory(tokio::task::spawn_blocking(move || session.directory())
                        .await.map_err(internal)?.map_err(operation_error)?)
                }
                Request::PasteText { id, text } => {
                    let text = automation::paste_text(text)?;
                    let session = self.session(id, false)?;
                    helper_call(move || session.input(tuty_protocol::Input::Paste(text))).await?;
                    Response::Ok
                }
                Request::SessionText { id, scroll_offset } => {
                    let session = self.session(id, false)?;
                    Response::Text(helper_call(move || session.text(scroll_offset)).await?)
                }
                Request::SessionBuffer { id, lines } => {
                    let session = self.session(id, false)?;
                    Response::Text(tokio::task::spawn_blocking(move || session.buffer_text(lines))
                        .await.map_err(internal)?.map_err(operation_error)?)
                }
                Request::SurfaceCursor { target } => {
                    let (id, session) = self.workspaces.store.lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .model.terminal_surface(target).map_err(invalid)?;
                    let session = self.session(session, false)?;
                    let column = tokio::task::spawn_blocking(move || session.cursor_column())
                        .await.map_err(internal)?.map_err(operation_error)?;
                    Response::SurfaceCursor { id, column }
                }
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
                    let session = self.session(id, false)?;
                    helper_call(move || session.input(input)).await?;
                    Response::Ok
                }
                Request::Activity { id, update: tuty_protocol::ActivityUpdate::Progress { progress, .. } } => {
                    let session = self.session(id, false)?;
                    let store = self.workspaces.store.clone();
                    let registry = self.registry.clone();
                    tokio::task::spawn_blocking(move || {
                        let (snapshot, changed) = session.set_progress(progress).map_err(operation_error)?;
                        let store = store.lock().unwrap_or_else(|e| e.into_inner());
                        let mut registry = registry.lock().unwrap_or_else(|e| e.into_inner());
                        if registry.lifecycle.is_running(&id) {
                            registry.automation.progress(id, event_target(&store.model, &session), snapshot, changed);
                            if changed { registry.changes.send_replace(()); }
                        }
                        Ok(Response::Ok)
                    }).await.map_err(internal)??
                }
                Request::CurrentSession { thread, session } => {
                    if let Some(id) = session {
                        self.wait_for_launch(id).await?;
                    }
                    let store = self.workspaces.store.lock().unwrap_or_else(|e| e.into_inner());
                    let registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
                    registry.current_session(&store.model, thread, session)?
                }
                Request::Activity { id, update: tuty_protocol::ActivityUpdate::AgentStatus { agent, expected: Some(expected) } }
                    if expected.source == Some(tuty_protocol::AgentSource::Osc) => {
                    if agent.state != tuty_protocol::AgentState::Idle || expected.state != tuty_protocol::AgentState::Completed {
                        return Err(invalid("expected a completion acknowledgement"));
                    }
                    let session = self.session(id, false)?;
                    let store = self.workspaces.store.clone();
                    let registry = self.registry.clone();
                    tokio::task::spawn_blocking(move || {
                        let status = session.acknowledge(expected).map_err(operation_error)?;
                        let store = store.lock().unwrap_or_else(|e| e.into_inner());
                        let mut registry = registry.lock().unwrap_or_else(|e| e.into_inner());
                        if registry.lifecycle.is_running(&id) {
                            registry.automation.terminal_agent(id, event_target(&store.model, &session), status);
                            registry.changes.send_replace(());
                        }
                        Ok(Response::Ok)
                    }).await.map_err(internal)??
                }
                Request::Activity { id, update } => {
                    let session = self.session(id, false)?;
                    let store = self.workspaces.store.clone();
                    let registry = self.registry.clone();
                    tokio::task::spawn_blocking(move || {
                        let store = store.lock().unwrap_or_else(|e| e.into_inner());
                        let mut registry = registry.lock().unwrap_or_else(|e| e.into_inner());
                        if !matches!(session.status(), Status::Running) {
                            return Err(operation_error(ErrorCode::Exited));
                        }
                        let target = event_target(&store.model, &session);
                        registry.automation.update(id, target, update).map_err(invalid)?;
                        Ok(Response::Ok)
                    }).await.map_err(internal)??
                }
                Request::SendMessage { from, target, body } => {
                    if body.is_empty() || body.len() > automation::mailbox::MAX_MESSAGE_BYTES {
                        return Err(invalid("message must contain 1 to 65536 UTF-8 bytes"));
                    }
                    if matches!(&target, MessageTarget::Sessions { ids } if ids.is_empty() || ids.len() > 256) {
                        return Err(invalid("provide 1 to 256 recipient IDs"));
                    }
                    if let Some(id) = from {
                        self.wait_for_launch(id).await?;
                    }
                    let store = self.workspaces.store.lock().unwrap_or_else(|e| e.into_inner());
                    let layout = store.model.projection(None).expect("unconditional projection");
                    let mut registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
                    Response::MessageDelivery(registry.send_message(&layout, from, target, body)?)
                }
                Request::ReadMessages { id, acknowledge, all } => {
                    if acknowledge && all {
                        return Err(invalid("a full mailbox peek cannot acknowledge messages"));
                    }
                    let mut registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
                    registry.live_session(id).map_err(message_error)?;
                    let batch = if acknowledge {
                        registry.mailboxes.take(id)
                    } else if all {
                        registry.mailboxes.read_all(id)
                    } else {
                        registry.mailboxes.read(id)
                    };
                    if acknowledge && !batch.messages.is_empty() {
                        registry.automation.activity_revision += 1;
                    }
                    Response::Messages(batch)
                }
                Request::MailboxStatus { id } => {
                    let registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
                    registry.live_session(id).map_err(message_error)?;
                    Response::MailboxStatus(tuty_protocol::MailboxStatus {
                        claimed: registry.mailbox_readers.contains_key(&id),
                        pending: registry.mailboxes.pending(id).unwrap_or_default(),
                    })
                }
                Request::ClaimMailbox { id } => {
                    if self.mailbox.is_some_and(|mailbox| mailbox != id) {
                        return Err(invalid("connection already claims another mailbox"));
                    }
                    let mut registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
                    registry.live_session(id).map_err(message_error)?;
                    if registry.mailbox_readers.get(&id).is_some_and(|owner| *owner != self.owner) {
                        return Err(failure(ErrorCode::Busy, "session already has a mailbox listener"));
                    }
                    registry.mailbox_readers.insert(id, self.owner);
                    self.mailbox = Some(id);
                    Response::Ok
                }
                Request::AcknowledgeMessages { id, messages } => {
                    if messages.len() > 256 {
                        return Err(invalid("at most 256 IDs may be acknowledged at once"));
                    }
                    let mut registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
                    registry.live_session(id).map_err(message_error)?;
                    let removed = registry.mailboxes.acknowledge(id, &messages);
                    if !removed.is_empty() {
                        registry.automation.activity_revision += 1;
                    }
                    Response::AcknowledgedMessages(removed)
                }
                Request::ObserveSession { id } => {
                    let registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
                    let session = registry.sessions.get(&id)
                        .ok_or_else(|| message_error(ErrorCode::UnknownSession))?;
                    Response::SessionObservation {
                        cursor: registry.automation.events(None).cursor,
                        process: session.status(),
                        activity: registry.automation.activity.get(&id)
                            .and_then(|activity| activity.status.clone()),
                    }
                }
                Request::Events { after } => {
                    let registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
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
        if let Some(id) = self.mailbox {
            let mut registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
            if registry.mailbox_readers.get(&id) == Some(&self.owner) {
                registry.mailbox_readers.remove(&id);
            }
        }
    }
}
type Failure = (ErrorCode, String);

fn wait_for_closed_tabs(tabs: Vec<TabId>, sessions: Vec<Arc<Session>>) -> Response {
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let mut remaining: Vec<_> = sessions.iter().collect();
    loop {
        remaining.retain(|session| !session.discard_complete());
        if remaining.is_empty() || std::time::Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let pending: HashSet<_> = remaining.iter().map(|session| session.id).collect();
    Response::ClosedTabs {
        tabs,
        closed: sessions
            .iter()
            .filter(|session| !pending.contains(&session.id))
            .map(|session| session.id)
            .collect(),
        pending: remaining.iter().map(|session| session.id).collect(),
    }
}

fn failure(code: ErrorCode, message: impl Into<String>) -> Failure {
    (code, message.into())
}
fn operation_error(code: ErrorCode) -> Failure {
    failure(
        code,
        match code {
            ErrorCode::QueueFull => "input queue is full; input was not accepted",
            ErrorCode::Exited => "session has exited",
            ErrorCode::OutputTooLarge => "terminal buffer is too large; request fewer lines",
            ErrorCode::SessionUnavailable => {
                "terminal owner is unavailable; the session was not replaced"
            }
            _ => "invalid terminal operation",
        },
    )
}
fn message_error(code: ErrorCode) -> Failure {
    if code == ErrorCode::UnknownSession {
        return failure(code, "unknown session");
    }
    operation_error(code)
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
        mailbox: None,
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
