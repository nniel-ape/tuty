//! Local session owner. The GUI is a disposable client.
mod session;
use anyhow::{Context, Result};
use fs2::FileExt;
use session::Session;
use std::{
    collections::HashMap,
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
use tuty_protocol::{ErrorCode, MAX_FRAME, Request, Response, SessionId, Status, VERSION};
use uuid::Uuid;

struct Registry {
    sessions: HashMap<SessionId, Arc<Session>>,
    attachments: HashMap<SessionId, Uuid>,
}
type Shared = Arc<Mutex<Registry>>;
/// Bound socket and lifetime lock. Bind before reporting readiness to callers.
pub struct Server {
    listener: UnixListener,
    path: PathBuf,
    _lock: File,
    registry: Shared,
    instance: Uuid,
}
impl Server {
    pub fn bind(path: &Path) -> Result<Self> {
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
        let listener = UnixListener::bind(path).context("bind control socket")?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        Ok(Self {
            listener,
            path: path.into(),
            _lock: lock,
            registry: Arc::new(Mutex::new(Registry {
                sessions: HashMap::new(),
                attachments: HashMap::new(),
            })),
            instance: Uuid::new_v4(),
        })
    }
    pub async fn run(self, shutdown: impl Future<Output = ()>) -> Result<()> {
        tokio::pin!(shutdown);
        let mut clients = JoinSet::new();
        loop {
            tokio::select! {
             _=&mut shutdown=>break,
             Some(_)=clients.join_next(),if !clients.is_empty()=>{},
             connection=self.listener.accept()=>{let (socket,_)=connection?;if clients.len()>=64 {drop(socket);continue;}let registry=self.registry.clone();let instance=self.instance;clients.spawn(async move {let _=connection_loop(socket,registry,instance).await;});}
            }
        }
        clients.abort_all();
        while clients.join_next().await.is_some() {}
        let sessions: Vec<_> = self
            .registry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .sessions
            .values()
            .cloned()
            .collect();
        for session in &sessions {
            session.terminate();
        }
        tokio::task::spawn_blocking(move || drop(sessions)).await?;
        Ok(())
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}
struct Connection {
    registry: Shared,
    owner: Uuid,
    attached: Option<SessionId>,
    last_view: Option<(u64, usize)>,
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
                    if create.args.len() > 4096
                        || create.program.as_ref().is_some_and(|p| p.is_empty())
                        || !create.size.is_valid()
                    {
                        return Err(failure(
                            ErrorCode::InvalidRequest,
                            "invalid create arguments",
                        ));
                    }
                    let session = tokio::task::spawn_blocking(move || Session::spawn(create))
                        .await
                        .map_err(internal)?
                        .map_err(|e| failure(ErrorCode::InvalidRequest, format!("{e:#}")))?;
                    let info = session.info();
                    self.registry
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .sessions
                        .insert(info.id, Arc::new(session));
                    Response::Created(info)
                }
                Request::Attach { id } => {
                    self.session(id, false)?;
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
                    match session.screen(revision, scroll_offset) {
                        Some(screen) => {
                            self.last_view = Some((screen.revision, scroll_offset));
                            Response::Screen(screen)
                        }
                        None => Response::Unchanged,
                    }
                }
                Request::Copy {
                    id,
                    revision,
                    scroll_offset,
                    start,
                    end,
                } => {
                    let session = self.session(id, true)?;
                    let state = session.state.lock().unwrap_or_else(|e| e.into_inner());
                    if state.terminal.revision() != revision {
                        return Err(failure(
                            ErrorCode::StaleScreen,
                            "terminal changed; select again",
                        ));
                    }
                    Response::Text(state.terminal.copy(scroll_offset, start, end))
                }
                Request::Terminate { id } => {
                    let session = self.session(id, false)?;
                    session.terminate();
                    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
                    while matches!(session.info().status, Status::Running) {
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
            _ => "invalid terminal operation",
        },
    )
}
fn internal(error: impl std::fmt::Display) -> Failure {
    failure(ErrorCode::Internal, error.to_string())
}
async fn read_request(socket: &mut UnixStream) -> Result<Request> {
    let len = socket.read_u32().await? as usize;
    anyhow::ensure!(len > 0 && len <= MAX_FRAME, "invalid frame length");
    let mut bytes = vec![0; len];
    tokio::time::timeout(Duration::from_secs(5), socket.read_exact(&mut bytes)).await??;
    Ok(serde_json::from_slice(&bytes)?)
}
async fn respond(socket: &mut UnixStream, response: &Response) -> Result<()> {
    let bytes = serde_json::to_vec(response)?;
    anyhow::ensure!(bytes.len() <= MAX_FRAME, "response too large");
    tokio::time::timeout(Duration::from_secs(5), async {
        socket.write_u32(bytes.len() as u32).await?;
        socket.write_all(&bytes).await
    })
    .await??;
    Ok(())
}
async fn connection_loop(mut socket: UnixStream, registry: Shared, instance: Uuid) -> Result<()> {
    let hello = tokio::time::timeout(Duration::from_secs(5), read_request(&mut socket)).await??;
    if !matches!(hello, Request::Hello { version: VERSION }) {
        respond(
            &mut socket,
            &Response::error(
                ErrorCode::IncompatibleVersion,
                "incompatible protocol version",
            ),
        )
        .await?;
        return Ok(());
    }
    respond(
        &mut socket,
        &Response::Hello {
            version: VERSION,
            server: instance,
        },
    )
    .await?;
    let mut connection = Connection {
        registry,
        owner: Uuid::new_v4(),
        attached: None,
        last_view: None,
    };
    loop {
        let request = read_request(&mut socket).await?;
        let response = connection.dispatch(request).await;
        respond(&mut socket, &response).await?;
    }
}
