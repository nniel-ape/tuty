//! Session ownership and nonblocking PTY pump. No client can stop output draining.
mod pty;
use anyhow::{Context, Result};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tuty_protocol::{
    Create, ErrorCode, EventTarget, Input, Screen, SessionId, SessionInfo, Size, Status,
    TerminalPalette,
};
use tuty_terminal::Terminal;

pub(super) struct State {
    pub terminal: Terminal,
    pub status: Status,
    directory: PathBuf,
}
#[derive(PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CloseState {
    Idle,
    Busy,
    /// Input in flight or a shell still drawing its prompt.
    Recheck,
}

pub(super) struct Session {
    pub id: SessionId,
    pub pid: u32,
    pub state: Arc<Mutex<State>>,
    interactive: bool,
    tx: SyncSender<Action>,
    stop: Arc<AtomicBool>,
    input_bytes: Arc<AtomicUsize>,
    worker: Mutex<Option<JoinHandle<()>>>,
}
enum Action {
    Input(Input, usize),
    Resize(Size),
    Directory(SyncSender<Option<PathBuf>>),
}
impl Session {
    pub fn spawn(
        id: SessionId,
        create: Create,
        socket: &Path,
        mut target: EventTarget,
        login_shell: bool,
    ) -> Result<Self> {
        anyhow::ensure!(create.size.is_valid(), "invalid terminal dimensions");
        anyhow::ensure!(create.cwd.is_dir(), "working directory does not exist");
        target.session = Some(id);
        let mut process = pty::Process::spawn(&create, socket, target, login_shell)?;
        let pid = process.pid;
        let state = Arc::new(Mutex::new(State {
            terminal: Terminal::new(create.size),
            status: Status::Running,
            directory: create.cwd,
        }));
        let (tx, rx) = mpsc::sync_channel(32);
        let stop = Arc::new(AtomicBool::new(false));
        let shared = state.clone();
        let stopping = stop.clone();
        let input_bytes = Arc::new(AtomicUsize::new(0));
        let outstanding = input_bytes.clone();
        let worker = thread::Builder::new()
            .name(format!("pty-{id}"))
            .spawn(move || {
                let result = (|| -> Result<()> {
                    let mut pending = VecDeque::new();
                    let mut accepted_cost = 0;
                    let mut output = [0; 8192];
                    let mut exit = None;
                    let mut next_directory_check = Instant::now();
                    loop {
                        if stopping.load(Ordering::Acquire) {
                            if target.surface.is_some() {
                                Self::sample_directory(&process, &shared);
                            }
                            exit = Some(process.terminate()?);
                        }
                        for _ in 0..32 {
                            let Ok(action) = rx.try_recv() else { break };
                            match action {
                                Action::Input(input, cost) => {
                                    accepted_cost += cost;
                                    let bytes = shared
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .terminal
                                        .input(input);
                                    anyhow::ensure!(
                                        pending.len() + bytes.len() <= 4 * 1024 * 1024,
                                        "PTY input backlog exceeded"
                                    );
                                    pending.extend(bytes);
                                }
                                Action::Directory(reply) => {
                                    let directory = if exit.is_none() {
                                        process.current_directory().inspect(|directory| {
                                            shared
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner())
                                                .directory
                                                .clone_from(directory);
                                        })
                                    } else {
                                        Some(
                                            shared
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner())
                                                .directory
                                                .clone(),
                                        )
                                    };
                                    let _ = reply.try_send(directory);
                                }
                                Action::Resize(size) => {
                                    process.resize(&size)?;
                                    shared
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .terminal
                                        .resize(size);
                                }
                            }
                        }
                        // Drain a bounded chunk, then service input; sustained output cannot starve it.
                        for _ in 0..8 {
                            match process.read(&mut output)? {
                                Some(0) => break,
                                Some(n) => {
                                    // Snapshot the shell cwd at output time. A later directory
                                    // checkpoint cannot tell where an older visible line came from.
                                    let directory = if target.surface.is_some() && exit.is_none() {
                                        process.current_directory()
                                    } else {
                                        None
                                    };
                                    let replies = {
                                        let mut state =
                                            shared.lock().unwrap_or_else(|e| e.into_inner());
                                        if let Some(directory) = directory {
                                            state.directory = directory;
                                        }
                                        let State {
                                            terminal,
                                            directory,
                                            ..
                                        } = &mut *state;
                                        terminal.advance_in(&output[..n], directory)
                                    };
                                    anyhow::ensure!(
                                        pending.len() + replies.len() <= 4 * 1024 * 1024,
                                        "terminal reply backlog exceeded"
                                    );
                                    pending.extend(replies);
                                }
                                None => break,
                            }
                        }
                        if !pending.is_empty() && exit.is_none() {
                            let (bytes, _) = pending.as_slices();
                            let count = process.write(&bytes[..bytes.len().min(16384)])?;
                            pending.drain(..count);
                        }
                        if pending.is_empty() && accepted_cost != 0 {
                            outstanding.fetch_sub(accepted_cost, Ordering::AcqRel);
                            accepted_cost = 0;
                        }
                        if exit.is_none()
                            && target.surface.is_some()
                            && Instant::now() >= next_directory_check
                        {
                            next_directory_check = Instant::now() + Duration::from_millis(500);
                            Self::sample_directory(&process, &shared);
                        }
                        if exit.is_none() {
                            exit = process.try_wait()?;
                        }
                        if let Some(code) = exit {
                            // A child can exit before the final PTY bytes become readable. Drain until EOF,
                            // bounded so descendants retaining the slave cannot keep the worker alive forever.
                            process.drain(&shared)?;
                            let mut state = shared.lock().unwrap_or_else(|e| e.into_inner());
                            state.status = Status::Exited { code };
                            state.terminal.changed();
                            break;
                        }
                        process.ready(!pending.is_empty())?;
                    }
                    Ok(())
                })();
                if let Err(error) = result {
                    let mut state = shared.lock().unwrap_or_else(|e| e.into_inner());
                    state.status = Status::Failed {
                        message: format!("{error:#}"),
                    };
                    state.terminal.changed();
                }
            })
            .context("start PTY worker")?;
        Ok(Self {
            id,
            pid,
            // A shell invoked with a script or -c can itself be the job.
            interactive: create.args.iter().all(|arg| {
                matches!(
                    arg.as_str(),
                    "-i" | "-l" | "--login" | "-f" | "--no-config" | "--norc" | "--noprofile"
                )
            }),
            state,
            tx,
            stop,
            worker: Mutex::new(Some(worker)),
            input_bytes,
        })
    }
    fn sample_directory(process: &pty::Process, state: &Mutex<State>) {
        if let Some(directory) = process.current_directory() {
            state.lock().unwrap_or_else(|e| e.into_inner()).directory = directory;
        }
    }

    pub fn join_worker(&self) {
        let worker = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(worker) = worker {
            let _ = worker.join();
        }
    }

    pub fn info(&self) -> SessionInfo {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        SessionInfo {
            id: self.id,
            pid: self.pid,
            cwd: state.directory.clone(),
            title: state.terminal.title().into(),
            status: state.status.clone(),
        }
    }
    pub fn directory(&self) -> Result<PathBuf, ErrorCode> {
        let info = self.info();
        if info.status != Status::Running {
            return Ok(info.cwd);
        }
        let (reply, response) = mpsc::sync_channel(1);
        self.enqueue(Action::Directory(reply))?;
        response
            .recv_timeout(Duration::from_millis(200))
            .map_err(|_| ErrorCode::SessionUnavailable)?
            .ok_or(ErrorCode::SessionUnavailable)
    }

    pub fn status(&self) -> Status {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .status
            .clone()
    }
    pub fn close_state(&self) -> CloseState {
        if !matches!(self.status(), Status::Running) {
            CloseState::Idle
        } else if !self.interactive {
            CloseState::Busy
        } else if self.input_bytes.load(Ordering::Acquire) > 0 {
            CloseState::Recheck
        } else {
            pty::close_state(self.pid)
        }
    }
    pub fn copy(
        &self,
        revision: u64,
        offset: usize,
        start: usize,
        end: usize,
    ) -> Result<String, ErrorCode> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.terminal.revision() != revision {
            return Err(ErrorCode::StaleScreen);
        }
        Ok(state.terminal.copy(offset, start, end))
    }

    pub fn text(&self, offset: usize) -> String {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .terminal
            .visible_text(offset)
    }

    pub fn buffer_text(&self, lines: Option<std::num::NonZeroUsize>) -> Result<String, ErrorCode> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .terminal
            .buffer_text(lines)
    }
    pub fn cursor_column(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .terminal
            .cursor_column()
    }

    pub fn screen(&self, revision: Option<u64>, offset: usize) -> Option<Screen> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if revision == Some(state.terminal.revision()) {
            None
        } else {
            Some(state.terminal.screen(offset, state.status.clone()))
        }
    }
    pub fn set_view_palette(&self, palette: Option<TerminalPalette>) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .terminal
            .set_view_palette(palette);
    }

    pub fn input(&self, input: Input) -> Result<(), ErrorCode> {
        if input.byte_len() > tuty_protocol::MAX_INPUT {
            return Err(ErrorCode::InvalidRequest);
        }
        let cost = input.byte_len() + 32;
        self.input_bytes
            .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                current
                    .checked_add(cost)
                    .filter(|next| *next <= 1024 * 1024)
            })
            .map_err(|_| ErrorCode::QueueFull)?;
        let result = self.enqueue(Action::Input(input, cost));
        if result.is_err() {
            self.input_bytes.fetch_sub(cost, Ordering::AcqRel);
        }
        result
    }
    pub fn resize(&self, size: Size) -> Result<(), ErrorCode> {
        if !size.is_valid() {
            return Err(ErrorCode::InvalidRequest);
        }
        self.enqueue(Action::Resize(size))
    }
    fn enqueue(&self, action: Action) -> Result<(), ErrorCode> {
        if !matches!(self.status(), Status::Running) || self.stop.load(Ordering::Acquire) {
            return Err(ErrorCode::Exited);
        }
        self.tx.try_send(action).map_err(|error| match error {
            mpsc::TrySendError::Full(_) => ErrorCode::QueueFull,
            mpsc::TrySendError::Disconnected(_) => ErrorCode::Exited,
        })
    }
    pub fn terminate(&self) {
        self.stop.store(true, Ordering::Release);
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.terminate();
        self.join_worker();
    }
}
