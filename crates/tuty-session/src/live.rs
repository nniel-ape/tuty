//! Long-lived private connections. Input acknowledgements never wait for display I/O.
use super::*;
use crate::frame::{self, Frame};
use nix::poll::{PollFd, PollFlags, poll};
use std::{
    net::Shutdown,
    os::{fd::AsFd, unix::net::UnixDatagram},
    sync::Arc,
};

#[derive(Serialize, Deserialize)]
pub enum Command {
    Clear,
    InputBatch(Vec<(Input, u16)>),
    Resize(Size),
    Palette(TerminalPalette),
}
pub struct Interactive {
    input: UnixStream,
    viewport: UnixStream,
}
pub struct Display(UnixStream);

impl Session {
    /// Called only by the holder of the workspace controlling attachment.
    pub fn interactive(&self) -> Result<(Interactive, Display)> {
        let open = |op| -> Result<UnixStream> {
            let mut socket = UnixStream::connect(&self.endpoint)?;
            socket.set_write_timeout(Some(Duration::from_secs(2)))?;
            socket.set_read_timeout(Some(Duration::from_secs(2)))?;
            write_message(&mut socket, &op)?;
            anyhow::ensure!(
                matches!(read_message(&mut socket)?, Reply::Done),
                "session refused stream"
            );
            socket.set_read_timeout(None)?;
            Ok(socket)
        };
        let input = open(Operation::Interactive(self.id))?;
        input.set_read_timeout(Some(Duration::from_secs(2)))?;
        let viewport = open(Operation::Display(self.id))?;
        let display = Display(viewport.try_clone()?);
        Ok((Interactive { input, viewport }, display))
    }
}
impl Interactive {
    pub fn scroll(&mut self, offset: usize) -> Result<()> {
        self.viewport.write_all(&(offset as u64).to_be_bytes())?;
        Ok(())
    }
    pub fn send(&mut self, command: Command) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            // An uncertain write or missing acknowledgement invalidates the stream.
            // Never associate a late reply with the next command.
            let reply = write_message(&mut self.input, &command)
                .and_then(|()| read_message(&mut self.input))
                .inspect_err(|_| {
                    let _ = self.input.shutdown(Shutdown::Both);
                    let _ = self.viewport.shutdown(Shutdown::Both);
                })?;
            match reply {
                Reply::Done => return Ok(()),
                Reply::Error(ErrorCode::QueueFull) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(1))
                }
                Reply::Error(code) => anyhow::bail!("terminal rejected command: {code:?}"),
                _ => anyhow::bail!("unexpected input acknowledgement"),
            }
        }
    }
}
impl Drop for Interactive {
    fn drop(&mut self) {
        let _ = self.viewport.shutdown(Shutdown::Both);
        let _ = self.input.shutdown(Shutdown::Both);
    }
}
impl Display {
    pub fn read(&mut self, old: Option<&Frame>) -> Result<Frame> {
        loop {
            let mut len = [0; 4];
            self.0.read_exact(&mut len)?;
            let len = u32::from_be_bytes(len) as usize;
            anyhow::ensure!(len <= LIMIT, "oversize display frame");
            let mut buf = vec![0; len];
            self.0.read_exact(&mut buf)?;
            if let Some(frame) = frame::decode(&buf, old)? {
                return Ok(frame);
            }
            self.0.write_all(&u64::MAX.to_be_bytes())?;
        }
    }
}

// One pending edge per subscriber is enough; the state itself always lives in the terminal.
#[derive(Default)]
pub(super) struct Changes(Mutex<Vec<std::sync::Weak<UnixDatagram>>>);
impl Changes {
    pub fn notify(&self) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|w| {
                let Some(tx) = w.upgrade() else { return false };
                let _ = tx.send(&[1]);
                true
            });
    }
    fn subscribe(&self) -> Result<(Arc<UnixDatagram>, UnixDatagram)> {
        let (tx, rx) = UnixDatagram::pair()?;
        tx.set_nonblocking(true)?;
        rx.set_nonblocking(true)?;
        let tx = Arc::new(tx);
        let mut watchers = self.0.lock().unwrap_or_else(|e| e.into_inner());
        watchers.retain(|w| w.strong_count() > 0);
        anyhow::ensure!(watchers.len() < 8, "too many observers");
        watchers.push(Arc::downgrade(&tx));
        Ok((tx, rx))
    }
}

pub(super) fn serve(
    session: Arc<terminal::Session>,
    mut socket: UnixStream,
    op: Operation,
) -> Result<()> {
    socket.set_read_timeout(None)?;
    socket.set_write_timeout(Some(Duration::from_secs(2)))?;
    if let Operation::GoalMonitor(id, pid, token) = op {
        anyhow::ensure!(session.id == id && token == session.token, "wrong terminal");
        let _owner = session
            .goal_monitor
            .try_lock()
            .map_err(|_| anyhow::anyhow!("already monitored"))?;
        let started = registration::identity(pid, session.pid).context("not foreground")?;
        write_message(&mut socket, &Reply::Done)?;
        let update = |active| {
            let changed = session
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .terminal
                .reports()
                .set_goal_active(active);
            if changed {
                session.changes.notify();
            }
        };
        // This stream owns the refinement. Drop it on EOF or loss of the same
        // foreground process, including when a shell job is suspended.
        while session.status() == Status::Running {
            let mut pending = [PollFd::new(socket.as_fd(), PollFlags::POLLIN)];
            let Ok(count) = poll(&mut pending, 500u16) else {
                break;
            };
            if registration::identity(pid, session.pid) != Some(started) {
                break;
            }
            if count > 0 {
                let mut byte = [0];
                if socket.read_exact(&mut byte).is_err() || byte[0] > 1 {
                    break;
                }
                update(byte[0] == 1);
            }
        }
        update(false);
        return Ok(());
    }
    if let Operation::Interactive(id) = op {
        anyhow::ensure!(session.id == id, "wrong session");
        write_message(&mut socket, &Reply::Done)?;
        loop {
            let result = match read_message(&mut socket)? {
                Command::InputBatch(inputs) => session.input_batch(inputs),
                Command::Resize(size) => session.resize(size),
                Command::Clear => {
                    session
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .terminal
                        .clear_output();
                    session.changes.notify();
                    Ok(())
                }
                Command::Palette(p) => {
                    session.set_view_palette(Some(p));
                    Ok(())
                }
            };
            write_message(
                &mut socket,
                &result.map_or_else(Reply::Error, |()| Reply::Done),
            )?;
        }
    }
    let metadata = matches!(op, Operation::Watch);
    anyhow::ensure!(
        metadata || matches!(op,Operation::Display(id) if id==session.id),
        "wrong display"
    );
    let (_tx, rx) = session.changes.subscribe()?;
    write_message(&mut socket, &Reply::Done)?;
    let mut previous = None;
    let mut encoder = frame::Encoder::default();
    let mut offset = 0;
    let mut reset = true;
    let mut reprojection = false;
    let mut last_info = None;
    let mut last_sent = None::<Instant>;
    loop {
        let mut timeout = None;
        if metadata {
            let ((snapshot, deadline), agent, binding) = {
                let mut state = session.state.lock().unwrap_or_else(|e| e.into_inner());
                (
                    state.terminal.progress(),
                    state.terminal.reports().status(),
                    state.binding,
                )
            };
            let info = (session.info(), snapshot, agent, binding);
            if last_info.as_ref() != Some(&info) {
                write_message(&mut socket, &info)?;
                last_info = Some(info);
                // Only throttle this subscriber. PTY reads and input never wait
                // for a workspace that is consuming a burst of progress reports.
                if snapshot.progress.is_some() {
                    std::thread::sleep(Duration::from_millis(16));
                }
            }
            timeout = deadline
                .map(|end| (end.saturating_duration_since(Instant::now()).as_millis() + 1) as u16);
        } else {
            // Coalesce bursts at 120 Hz without delaying the first frame after idle.
            if let Some(last) = last_sent {
                std::thread::sleep(Duration::from_micros(8333).saturating_sub(last.elapsed()));
            }
            let update = {
                let mut state = session.state.lock().unwrap_or_else(|e| e.into_inner());
                let status = state.status.clone();
                let term = &mut state.terminal;
                if reset || reprojection || previous != Some(term.revision()) {
                    let update = term.display(
                        offset,
                        status,
                        if reset { None } else { previous },
                        reprojection,
                    );
                    previous = Some(term.revision());
                    Some(update)
                } else {
                    None
                }
            };
            if let Some((screen, dirty, full)) = update {
                last_sent = Some(Instant::now());
                let bytes = encoder.encode(screen, &dirty, full)?;
                socket.write_all(&(bytes.len() as u32).to_be_bytes())?;
                socket.write_all(&bytes)?;
                reset = false;
                reprojection = false;
            }
        }
        let mut fds = [
            PollFd::new(rx.as_fd(), PollFlags::POLLIN),
            PollFd::new(socket.as_fd(), PollFlags::POLLIN),
        ];
        poll(&mut fds, timeout)?;
        if !fds[1].revents().unwrap_or(PollFlags::empty()).is_empty() {
            if metadata {
                return Ok(());
            }
            // Absolute offsets supersede earlier positions in a wheel burst.
            for _ in 0..64 {
                let mut bytes = [0; 8];
                socket.read_exact(&mut bytes)?;
                let next = u64::from_be_bytes(bytes);
                if next != u64::MAX {
                    offset = next as usize;
                    reprojection = true;
                } else {
                    reset = true;
                }
                let mut pending = [PollFd::new(socket.as_fd(), PollFlags::POLLIN)];
                if poll(&mut pending, 0u16)? == 0 {
                    break;
                }
            }
        }
        while rx.recv(&mut [0]).is_ok() {}
    }
}

impl Session {
    /// One metadata subscription per owner, shared by every window. EOF is
    /// reconciled against the lifetime lock and the final record.
    pub fn watch(
        self: &Arc<Self>,
        changed: impl Fn(
            bool,
            Option<(
                tuty_protocol::ProgressSnapshot,
                tuty_protocol::AgentStatus,
                Option<Binding>,
            )>,
        ) + Send
        + 'static,
    ) -> std::io::Result<()> {
        let weak = Arc::downgrade(self);
        std::thread::Builder::new()
            .name("session metadata".into())
            .spawn(move || {
                while let Some(session) = weak.upgrade() {
                    let result = (|| -> Result<()> {
                        let mut socket = UnixStream::connect(&session.endpoint)?;
                        socket.set_read_timeout(Some(Duration::from_secs(2)))?;
                        socket.set_write_timeout(Some(Duration::from_secs(2)))?;
                        write_message(&mut socket, &Operation::Watch)?;
                        anyhow::ensure!(
                            matches!(read_message(&mut socket)?, Reply::Done),
                            "watch refused"
                        );
                        loop {
                            if Arc::strong_count(&session) == 1 {
                                return Ok(());
                            }
                            if poll(
                                &mut [PollFd::new(socket.as_fd(), PollFlags::POLLIN)],
                                500u16,
                            )? == 0
                            {
                                continue;
                            }
                            let (info, progress, agent, binding): (
                                SessionInfo,
                                tuty_protocol::ProgressSnapshot,
                                tuty_protocol::AgentStatus,
                                Option<Binding>,
                            ) = read_message(&mut socket)?;
                            anyhow::ensure!(info.id == session.id, "wrong session");
                            let mut cache =
                                session.cached.lock().unwrap_or_else(|e| e.into_inner());
                            cache.info = info;
                            cache.cwd_confirmed = true;
                            drop(cache);
                            changed(false, Some((progress, agent, binding)));
                        }
                    })();
                    if result.is_ok() {
                        break;
                    }
                    if let Ok(info) = session.try_info() {
                        changed(info.status != Status::Running, None);
                        if info.status != Status::Running {
                            break;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            })?;
        Ok(())
    }
}

/// Open a session-local goal status stream for the foreground agent launched
/// by this process. Send 1 for an active goal between turns, 0 to withdraw it.
/// Closing the stream also withdraws the report, independently of GUI lifetime.
pub fn goal_monitor(control: &Path, id: SessionId, pid: u32) -> Result<UnixStream> {
    let token = std::env::var("OSC7577_TOKEN")?;
    let mut socket = UnixStream::connect(session_endpoint(control, id)?)?;
    socket.set_write_timeout(Some(Duration::from_secs(2)))?;
    socket.set_read_timeout(Some(Duration::from_secs(2)))?;
    write_message(&mut socket, &Operation::GoalMonitor(id, pid, token))?;
    anyhow::ensure!(
        matches!(read_message(&mut socket)?, Reply::Done),
        "monitor rejected"
    );
    socket.set_nonblocking(true)?;
    Ok(socket)
}
