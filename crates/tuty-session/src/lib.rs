//! Private transport to the process that owns a single terminal.
mod daemon;
mod search;
pub use search::{Find, Matches};
mod registration;
pub use registration::Binding;
mod frame;
mod live;
pub use frame::Frame;
pub use live::goal_monitor;
pub use live::{Command as LiveCommand, Display, Interactive};
mod terminal;

use anyhow::{Context, Result};
pub use daemon::run_daemon;
use fs2::FileExt;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
        net::UnixStream,
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
    time::{Duration, Instant},
};
pub use terminal::CloseState;
use tuty_protocol::{
    Create, ErrorCode, EventTarget, Input, Screen, SessionId, SessionInfo, Size, Status,
    TerminalPalette,
};

const LIMIT: usize = 96 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct Launch {
    create: Create,
    control: PathBuf,
    target: EventTarget,
    login_shell: bool,
}

#[derive(Serialize, Deserialize)]
enum Operation {
    Interactive(SessionId),
    Display(SessionId),
    Watch,
    GoalMonitor(SessionId, u32, String),
    Acknowledge(tuty_protocol::AgentStatus),
    Progress(Option<tuty_protocol::Progress>),
    Preview(Option<u64>),
    Info,
    Directory,
    CloseState,
    Text(usize),
    Find(Find),
    Buffer(Option<std::num::NonZeroUsize>),
    CursorColumn,
    Screen(Option<u64>, usize),
    Copy(u64, usize, usize, usize),
    Palette(Option<TerminalPalette>),
    Input(Input),
    Resize(Size),
    Terminate,
}

#[derive(Serialize, Deserialize)]
enum Reply {
    Agent(tuty_protocol::AgentStatus),
    Matches(Matches),
    Preview(Option<tuty_protocol::Preview>),
    Info(SessionInfo),
    Progress(tuty_protocol::ProgressSnapshot, bool),
    Directory(PathBuf),
    CloseState(CloseState),
    Text(String),
    CursorColumn(usize),
    Screen(Option<Screen>),
    Done,
    Error(ErrorCode),
}

#[derive(Clone, Serialize, Deserialize)]
struct Record {
    // Only the original placeholder proves that no PTY child was started.
    #[serde(default)]
    unstarted: bool,
    target: EventTarget,
    info: SessionInfo,
    revision: Option<u64>,
}

fn read_message<T: DeserializeOwned>(mut stream: impl Read) -> Result<T> {
    let mut length = [0; 4];
    stream.read_exact(&mut length)?;
    let length = u32::from_be_bytes(length) as usize;
    anyhow::ensure!(length <= LIMIT, "terminal response exceeds frame limit");
    let mut data = vec![0; length];
    stream.read_exact(&mut data)?;
    Ok(serde_json::from_slice(&data)?)
}

fn write_message(mut stream: impl Write, value: &impl Serialize) -> Result<()> {
    let data = serde_json::to_vec(value)?;
    anyhow::ensure!(data.len() <= LIMIT, "terminal request exceeds frame limit");
    stream.write_all(&(data.len() as u32).to_be_bytes())?;
    stream.write_all(&data)?;
    Ok(())
}

pub struct Session {
    pub id: SessionId,
    pub target: EventTarget,
    endpoint: PathBuf,
    record: PathBuf,
    cached: Mutex<SessionCache>,
}

struct SessionCache {
    info: SessionInfo,
    revision: Option<u64>,
    cwd_confirmed: bool,
}

fn child_exited(info: &SessionInfo) -> bool {
    // A positive PID can be reused. Probe only for absence, never send a signal.
    matches!(info.status, Status::Exited { .. })
        || (2..=i32::MAX as u32).contains(&info.pid)
            && matches!(
                nix::sys::signal::kill(nix::unistd::Pid::from_raw(info.pid as i32), None),
                Err(nix::errno::Errno::ESRCH)
            )
}

fn sibling() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("TUTY_SESSION_BIN") {
        return Ok(path.into());
    }
    let exe = std::env::current_exe()?;
    let directory = exe.parent().context("missing executable directory")?;
    let directory = if directory.ends_with("deps") {
        directory.parent().context("missing target directory")?
    } else {
        directory
    };
    Ok(directory.join("tuty-session"))
}

fn private_directory(directory: &Path) -> Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(directory) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    let metadata = fs::symlink_metadata(directory)?;
    anyhow::ensure!(
        metadata.is_dir()
            && metadata.uid() == nix::unistd::geteuid().as_raw()
            && metadata.permissions().mode() & 0o077 == 0,
        "invalid session directory"
    );
    Ok(())
}

fn session_directory(control: &Path) -> Result<PathBuf> {
    let directory = control
        .parent()
        .context("missing runtime directory")?
        .join("sessions");
    private_directory(&directory)?;
    Ok(directory)
}

/// A Unix socket has a much shorter path limit than the workspace files.
fn session_endpoint(control: &Path, id: SessionId) -> Result<PathBuf> {
    let directory = PathBuf::from(format!("/tmp/tuty-{}", nix::unistd::geteuid()));
    private_directory(&directory)?;
    // The runtime lock and the socket must refer to the same profile even
    // when someone copies its session records into a new directory.
    let profile = fs::metadata(control.parent().context("missing runtime directory")?)?;
    let id = id.to_string().replace('-', "");
    Ok(directory.join(format!("{:x}-{:x}-{id}.sock", profile.dev(), profile.ino())))
}

use std::os::unix::fs::DirBuilderExt;

impl Session {
    /// Rediscover owners and preserve records referenced by the workspace or pending closes.
    pub fn discover(
        control: &Path,
        protected: &[SessionId],
        bound: &[SessionId],
    ) -> Result<Vec<Self>> {
        let directory = session_directory(control)?;
        let mut sessions = Vec::new();
        for entry in fs::read_dir(&directory)? {
            let path = entry?.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let Some(id) = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .and_then(|stem| stem.parse::<SessionId>().ok())
            else {
                continue;
            };
            if path != Self::record_in(&directory, id) {
                continue;
            }
            // A rolled-back launch can leave a truncated placeholder. Preserve
            // the bytes and fail closed for live or referenced sessions.
            let record: Record = match serde_json::from_reader(File::open(&path)?) {
                Err(error)
                    if (error.is_syntax() || error.is_eof())
                        && !protected.contains(&id)
                        && !bound.contains(&id)
                        && !Self::record_owned(&path)? =>
                {
                    continue;
                }
                result => result?,
            };
            anyhow::ensure!(record.info.id == id, "terminal session identity mismatch");
            let session = Self::from_record(control, path, record)?;
            if let Some(session) =
                session.reconcile(protected.contains(&id), bound.contains(&id))?
            {
                sessions.push(session);
            }
        }
        Ok(sessions)
    }

    fn from_record(control: &Path, path: PathBuf, record: Record) -> Result<Self> {
        Ok(Self {
            id: record.info.id,
            target: record.target,
            endpoint: session_endpoint(control, record.info.id)?,
            record: path,
            cached: Mutex::new(SessionCache {
                info: record.info,
                revision: record.revision,
                cwd_confirmed: false,
            }),
        })
    }

    fn reconcile(self, protected: bool, bound: bool) -> Result<Option<Self>> {
        if self.is_owned()? {
            return Ok(Some(self));
        }

        // Opening the old metadata inode does not pin the daemon's
        // state. Re-read after the lifetime lock has been released.
        let mut record = self.read_record()?;
        let owner_lost = matches!(record.info.status, Status::Running);
        if protected
            || (owner_lost && bound && !record.unstarted && !child_exited(&record.info))
            || (!owner_lost && !self.discard_requested())
        {
            if owner_lost {
                record.info.status = Status::Failed {
                    message: "Terminal owner lost. The process may still be running.".into(),
                };
            }
            *self.cached.lock().unwrap_or_else(|e| e.into_inner()) = SessionCache {
                info: record.info,
                revision: record.revision,
                cwd_confirmed: !owner_lost,
            };
            Ok(Some(self))
        } else {
            self.remove_records()?;
            Ok(None)
        }
    }

    fn record_path(control: &Path, id: SessionId) -> Result<PathBuf> {
        Ok(Self::record_in(&session_directory(control)?, id))
    }

    fn record_in(directory: &Path, id: SessionId) -> PathBuf {
        directory
            .join(id.to_string().replace('-', ""))
            .with_extension("json")
    }

    /// Examine only the attempted launch. A failed spawn may not have written
    /// its first record, and unrelated sessions must never affect rollback.
    pub fn recover_launch(control: &Path, id: SessionId) -> Result<Option<Self>> {
        let path = Self::record_path(control, id)?;
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let record: Record = serde_json::from_reader(file)?;
        anyhow::ensure!(record.info.id == id, "terminal session identity mismatch");
        Self::from_record(control, path, record)?.reconcile(false, true)
    }

    pub fn is_owned(&self) -> Result<bool> {
        Self::record_owned(&self.record)
    }

    fn record_owned(record: &Path) -> Result<bool> {
        let lock = match File::open(record.with_extension("lock")) {
            Ok(lock) => lock,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        match FileExt::try_lock_exclusive(&lock) {
            Ok(()) => Ok(false),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => Ok(true),
            Err(error) => Err(error.into()),
        }
    }

    pub fn spawn(
        id: SessionId,
        create: Create,
        control: &Path,
        mut target: EventTarget,
        executable: Option<&Path>,
        login_shell: bool,
    ) -> Result<Self> {
        target.session = Some(id);
        let endpoint = session_endpoint(control, id)?;
        let record = Self::record_path(control, id)?;
        let initial = SessionInfo {
            id,
            pid: 0,
            cwd: create.cwd.clone(),
            title: String::new(),
            status: Status::Running,
        };
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(record.with_extension("lock"))?;
        FileExt::try_lock_exclusive(&lock)?;
        save(
            &record,
            &Record {
                unstarted: true,
                target,
                info: initial.clone(),
                revision: None,
            },
        )?;
        let session = Self {
            id,
            endpoint,
            target,
            record,
            cached: Mutex::new(SessionCache {
                info: initial,
                revision: None,
                cwd_confirmed: false,
            }),
        };
        let executable = executable.map(Path::to_path_buf).map_or_else(sibling, Ok)?;
        let mut child = Command::new(executable)
            .arg(&session.endpoint)
            .arg(&session.record)
            .stdin(Stdio::piped())
            // The helper inherits the open file description, so ownership
            // has no gap even if the application dies during spawn.
            .stdout(Stdio::from(lock))
            .process_group(0)
            .spawn()
            .context("start terminal session helper")?;
        let started = write_message(
            child.stdin.take().context("missing helper startup pipe")?,
            &Launch {
                create,
                control: control.into(),
                target,
                login_shell,
            },
        );
        if let Err(error) = started {
            let _ = child.wait();
            return Err(error);
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if session.try_info().is_ok_and(|info| info.pid != 0) {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                return Ok(session);
            }
            if let Some(status) = child.try_wait()? {
                anyhow::bail!("terminal session helper exited: {status}");
            }
            if Instant::now() >= deadline {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                anyhow::bail!("terminal session startup could not be confirmed");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn call(&self, operation: Operation) -> Result<Reply> {
        let mut socket = UnixStream::connect(&self.endpoint)?;
        // Large control snapshots can take longer to encode than small control replies.
        let response_timeout = if matches!(operation, Operation::Buffer(_) | Operation::Screen(..))
        {
            Duration::from_secs(3)
        } else {
            Duration::from_millis(500)
        };
        socket.set_read_timeout(Some(response_timeout))?;
        socket.set_write_timeout(Some(Duration::from_millis(500)))?;
        write_message(&mut socket, &operation)?;
        read_message(socket)
    }

    fn read_record(&self) -> Result<Record> {
        let record: Record = serde_json::from_reader(File::open(&self.record)?)?;
        anyhow::ensure!(
            record.info.id == self.id,
            "terminal session identity mismatch"
        );
        Ok(record)
    }

    fn finished(&self) -> Result<Screen> {
        anyhow::ensure!(!self.discard_requested(), "terminal output was discarded");
        let archive = fs::read(self.record.with_extension("exit"))?;
        anyhow::ensure!(!self.discard_requested(), "terminal output was discarded");
        Ok(serde_json::from_slice(&archive)?)
    }

    fn finished_revision(&self) -> Option<u64> {
        self.cached
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .revision
    }

    fn archived_screen(&self) -> Result<Screen> {
        let screen = self.finished()?;
        // The helper publishes its final record after writing the viewport.
        // Remember the revision even when the last live poll raced with exit.
        self.cached
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .revision = Some(screen.revision);
        Ok(screen)
    }

    pub fn preview(
        &self,
        revision: Option<u64>,
    ) -> Result<Option<tuty_protocol::Preview>, ErrorCode> {
        match self.call(Operation::Preview(revision)) {
            Ok(Reply::Preview(p)) => Ok(p),
            _ => self
                .archived_screen()
                .map(|s| {
                    (Some(s.revision) != revision).then(|| tuty_protocol::Preview::from_screen(s))
                })
                .map_err(|_| ErrorCode::SessionUnavailable),
        }
    }

    pub fn try_info(&self) -> Result<SessionInfo> {
        let (info, revision, confirmed) = match self.call(Operation::Info) {
            Ok(Reply::Info(info)) => (info, None, true),
            _ => {
                let owned = self.is_owned()?;
                let record = self.read_record()?;
                if !matches!(record.info.status, Status::Running) {
                    (record.info, record.revision, true)
                } else if owned {
                    anyhow::bail!("terminal owner is unavailable");
                } else {
                    let mut info = self.info();
                    if info.pid == 0 {
                        info.pid = record.info.pid;
                    }
                    info.status = Status::Failed {
                        message: "Terminal owner lost. The process may still be running.".into(),
                    };
                    (info, None, false)
                }
            }
        };
        anyhow::ensure!(info.id == self.id, "terminal session identity mismatch");
        let mut cached = self.cached.lock().unwrap_or_else(|e| e.into_inner());
        cached.info = info.clone();
        cached.revision = revision;
        cached.cwd_confirmed |= confirmed;
        Ok(info)
    }

    pub fn info(&self) -> SessionInfo {
        self.cached
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .info
            .clone()
    }

    pub fn confirmed_directory(&self) -> Option<PathBuf> {
        let cache = self.cached.lock().unwrap_or_else(|e| e.into_inner());
        cache.cwd_confirmed.then(|| cache.info.cwd.clone())
    }

    fn discard_requested(&self) -> bool {
        self.record.with_extension("discard").exists()
    }

    /// A lost owner can leave an unreachable child. Keep its identity until
    /// absence is confirmed even when another shell replaces it in the layout.
    pub fn needs_exit_tracking(&self) -> bool {
        let info = self.info();
        matches!(info.status, Status::Failed { .. })
            && !child_exited(&info)
            && !(info.pid == 0 && self.read_record().is_ok_and(|record| record.unstarted))
    }

    /// Keep a lost binding visible on Undo if its child might still exist.
    pub fn can_restore_surface(&self) -> bool {
        !self.discard_requested()
            && (self.needs_exit_tracking()
                || !matches!(self.is_owned(), Ok(false))
                || matches!(self.record.with_extension("exit").try_exists(), Ok(true)))
    }

    fn remove_records(&self) -> Result<()> {
        for path in [
            self.endpoint.clone(),
            self.record.with_extension("exit"),
            self.record.with_extension("lock"),
            self.record.with_extension("discard"),
            self.record.clone(),
        ] {
            remove_if_present(&path)?;
        }
        Ok(())
    }

    /// True once the output is discarded and the PTY child has exited.
    pub fn discard_complete(&self) -> bool {
        if !matches!(self.record.with_extension("exit").try_exists(), Ok(false))
            || (!self.discard_requested() && !matches!(self.record.try_exists(), Ok(false)))
        {
            return false;
        }
        // An inherited lock can outlive a timed-out launch. Only trust the
        // placeholder after that lock has been released and the record reread.
        let unowned = matches!(self.record.with_extension("lock").try_exists(), Ok(true))
            && matches!(self.is_owned(), Ok(false));
        match self.read_record() {
            Ok(record) => {
                child_exited(&record.info) || (unowned && record.info.pid == 0 && record.unstarted)
            }
            Err(_) => child_exited(&self.info()),
        }
    }

    /// Cancel a delayed launch without waiting for its owner. Only call after
    /// the binding has been committed for permanent removal.
    pub fn request_discard(&self) -> Result<()> {
        let marker = self.record.with_extension("discard");
        if !marker.try_exists()? {
            save(&marker, &())?;
        }
        Ok(())
    }

    /// Request termination and report whether it has already been confirmed.
    pub fn discard(&self) -> Result<bool, ErrorCode> {
        if self.discard_complete() {
            return Ok(true);
        }
        self.request_discard().map_err(|_| ErrorCode::Internal)?;
        remove_if_present(&self.record.with_extension("exit")).map_err(|_| ErrorCode::Internal)?;
        if !self.discard_complete() && self.is_owned().map_err(|_| ErrorCode::Internal)? {
            self.terminate()?;
        }
        Ok(self.discard_complete())
    }

    /// Sample the running child's directory through its owner. An ended
    /// session can still provide the directory recorded at exit.
    pub fn directory(&self) -> Result<PathBuf, ErrorCode> {
        match self.call(Operation::Directory) {
            Ok(Reply::Directory(directory)) => Ok(directory),
            Ok(Reply::Error(error)) if error != ErrorCode::Exited => Err(error),
            _ => self
                .read_record()
                .ok()
                .filter(|record| record.info.status != Status::Running)
                .map(|record| record.info.cwd)
                .ok_or(ErrorCode::SessionUnavailable),
        }
    }

    pub fn status(&self) -> Status {
        self.info().status
    }

    pub fn close_state(&self) -> CloseState {
        match self.call(Operation::CloseState) {
            Ok(Reply::CloseState(state)) => state,
            _ if matches!(self.is_owned(), Ok(false))
                && self
                    .read_record()
                    .is_ok_and(|record| child_exited(&record.info)) =>
            {
                CloseState::Idle
            }
            _ => CloseState::Busy,
        }
    }

    pub fn text(&self, offset: usize) -> Result<String, ErrorCode> {
        match self.call(Operation::Text(offset)) {
            Ok(Reply::Text(text)) => Ok(text),
            _ => self.archived_text(),
        }
    }

    pub fn find(&self, query: Find) -> Result<Matches, ErrorCode> {
        match self.call(Operation::Find(query)) {
            Ok(Reply::Matches(hits)) => Ok(hits),
            Ok(Reply::Error(e)) => Err(e),
            _ => Err(ErrorCode::SessionUnavailable),
        }
    }
    pub fn buffer_text(&self, lines: Option<std::num::NonZeroUsize>) -> Result<String, ErrorCode> {
        match self.call(Operation::Buffer(lines)) {
            Ok(Reply::Text(text)) => Ok(text),
            Ok(Reply::Error(error)) => Err(error),
            _ => self.archived_text().map(|mut text| {
                if let Some(lines) = lines
                    && let Some((index, _)) = text.rmatch_indices('\n').nth(lines.get() - 1)
                {
                    text.drain(..=index);
                }
                text
            }),
        }
    }

    fn archived_text(&self) -> Result<String, ErrorCode> {
        self.finished()
            .map(|screen| {
                screen_text(&screen, 0, screen.cells.len().saturating_sub(1))
                    .trim_end_matches('\n')
                    .to_owned()
            })
            .map_err(|_| ErrorCode::SessionUnavailable)
    }

    /// Read the PTY's cursor without attaching or transferring its viewport.
    pub fn cursor_column(&self) -> Result<usize, ErrorCode> {
        match self.call(Operation::CursorColumn) {
            Ok(Reply::CursorColumn(column)) => Ok(column),
            _ => self
                .finished()
                .map(|screen| screen.cursor.column)
                .map_err(|_| ErrorCode::SessionUnavailable),
        }
    }

    pub fn screen(
        &self,
        revision: Option<u64>,
        offset: usize,
    ) -> Result<Option<Screen>, ErrorCode> {
        if revision.is_some() && self.finished_revision() == revision && !self.discard_requested() {
            return Ok(None);
        }
        match self.call(Operation::Screen(revision, offset)) {
            Ok(Reply::Screen(screen)) => Ok(screen),
            _ => self
                .archived_screen()
                .map(|screen| (Some(screen.revision) != revision).then_some(screen))
                .map_err(|_| ErrorCode::SessionUnavailable),
        }
    }

    pub fn copy(
        &self,
        revision: u64,
        offset: usize,
        start: usize,
        end: usize,
    ) -> Result<String, ErrorCode> {
        match self.call(Operation::Copy(revision, offset, start, end)) {
            Ok(Reply::Text(text)) => Ok(text),
            Ok(Reply::Error(code)) => Err(code),
            _ => {
                let screen = self.finished().map_err(|_| ErrorCode::StaleScreen)?;
                if screen.revision != revision || offset != screen.scroll_offset {
                    return Err(ErrorCode::StaleScreen);
                }
                Ok(screen_text(&screen, start, end))
            }
        }
    }

    fn change(&self, operation: Operation) -> Result<(), ErrorCode> {
        match self.call(operation) {
            Ok(Reply::Done) => Ok(()),
            Ok(Reply::Error(code)) => Err(code),
            _ if self
                .try_info()
                .is_ok_and(|info| info.status != Status::Running && child_exited(&info)) =>
            {
                Err(ErrorCode::Exited)
            }
            _ => Err(ErrorCode::SessionUnavailable),
        }
    }

    /// The helper serializes CLI writes with OSC reports under the PTY state lock.
    pub fn set_progress(
        &self,
        value: Option<tuty_protocol::Progress>,
    ) -> Result<(tuty_protocol::ProgressSnapshot, bool), ErrorCode> {
        match self.call(Operation::Progress(value)) {
            Ok(Reply::Progress(snapshot, changed)) => Ok((snapshot, changed)),
            Ok(Reply::Error(code)) => Err(code),
            _ => Err(ErrorCode::SessionUnavailable),
        }
    }

    /// Return the current native report, even when the acknowledgement was stale.
    pub fn acknowledge(
        &self,
        expected: tuty_protocol::AgentStatus,
    ) -> Result<tuty_protocol::AgentStatus, ErrorCode> {
        match self.call(Operation::Acknowledge(expected)) {
            Ok(Reply::Agent(status)) => Ok(status),
            Ok(Reply::Error(code)) => Err(code),
            _ => Err(ErrorCode::SessionUnavailable),
        }
    }

    pub fn set_view_palette(&self, value: Option<TerminalPalette>) -> Result<(), ErrorCode> {
        match self.change(Operation::Palette(value)) {
            Err(ErrorCode::Exited) => Ok(()),
            outcome => outcome,
        }
    }
    pub fn input(&self, input: Input) -> Result<(), ErrorCode> {
        self.change(Operation::Input(input))
    }
    pub fn resize(&self, size: Size) -> Result<(), ErrorCode> {
        self.change(Operation::Resize(size))
    }
    pub fn terminate(&self) -> Result<(), ErrorCode> {
        match self.change(Operation::Terminate) {
            Err(ErrorCode::Exited) => Ok(()),
            result => result,
        }
    }
}

fn remove_if_present(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn save(path: &Path, value: &impl Serialize) -> Result<()> {
    let mut file =
        tempfile::NamedTempFile::new_in(path.parent().context("missing record directory")?)?;
    {
        let mut writer = std::io::BufWriter::new(&mut file);
        serde_json::to_writer(&mut writer, value)?;
        writer.flush()?;
    }
    file.persist(path)?;
    Ok(())
}

/// Extract a selection from a saved viewport.
fn screen_text(screen: &Screen, start: usize, end: usize) -> String {
    let columns = usize::from(screen.size.columns);
    if columns == 0 || start >= screen.cells.len() || end >= screen.cells.len() {
        return String::new();
    }
    let (start, end) = (start.min(end), start.max(end));
    let mut text = String::new();
    for row in start / columns..=end / columns {
        let first = start.max(row * columns);
        let last = end.min((row + 1) * columns - 1);
        let line: String = screen.cells[first..=last]
            .iter()
            .filter(|cell| !cell.spacer)
            .map(|cell| cell.text.as_str())
            .collect();
        let wraps = last < end && screen.cells[last].wrapline;
        text.push_str(if wraps { &line } else { line.trim_end() });
        if last < end && !wraps {
            text.push('\n');
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_pid_close_requires_an_unstarted_record_and_released_owner() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let control = directory.path().join("control.sock");
        let id = SessionId::new();
        let path = Session::record_path(&control, id)?;
        let lock = File::create(path.with_extension("lock"))?;
        FileExt::try_lock_exclusive(&lock)?;
        let initial = Record {
            unstarted: true,
            target: EventTarget {
                session: Some(id),
                ..Default::default()
            },
            info: SessionInfo {
                id,
                pid: 0,
                cwd: directory.path().into(),
                title: String::new(),
                status: Status::Running,
            },
            revision: None,
        };
        save(&path, &initial)?;
        let session = Session::from_record(&control, path.clone(), initial)?;
        save(&path.with_extension("discard"), &())?;
        assert!(!session.discard_complete());
        assert!(daemon::spawn_child::<()>(&path, id, || panic!("cancelled launch")).is_err());
        drop(lock);
        assert!(session.discard_complete());
        fs::remove_file(path.with_extension("discard"))?;
        assert!(daemon::spawn_child::<()>(&path, id, || anyhow::bail!("exec failed")).is_err());
        assert!(session.read_record()?.unstarted);

        // Simulate owner loss after spawn, before publishing a PID.
        daemon::spawn_child(&path, id, || Ok(()))?;
        let lost = Session::recover_launch(&control, id)?.expect("retain uncertain child");
        assert!(lost.needs_exit_tracking());
        assert_eq!(lost.discard(), Ok(false));
        let recovered = Session::discover(&control, &[id], &[])?;
        assert_eq!(recovered.len(), 1);
        assert!(!recovered[0].discard_complete());
        Ok(())
    }

    #[test]
    fn only_unreferenced_unowned_truncated_records_are_skipped() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let control = directory.path().join("control.sock");
        let id = SessionId::new();
        let path = Session::record_path(&control, id)?;
        fs::write(&path, "{")?;
        let lock = File::create(path.with_extension("lock"))?;
        FileExt::try_lock_exclusive(&lock)?;
        assert!(Session::discover(&control, &[], &[]).is_err());
        drop(lock);
        assert!(Session::discover(&control, &[id], &[]).is_err());
        assert!(Session::discover(&control, &[], &[id]).is_err());
        assert!(Session::discover(&control, &[], &[])?.is_empty());
        assert_eq!(fs::read_to_string(path)?, "{");
        Ok(())
    }
}
