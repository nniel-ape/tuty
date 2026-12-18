//! Unix process boundary. Descriptor duplication is the only unsafe operation here.
use super::State;
use anyhow::{Context, Result};
use nix::{
    errno::Errno,
    fcntl::{FcntlArg, OFlag, fcntl},
    poll::{PollFd, PollFlags, poll},
    sys::signal::{Signal, killpg},
    unistd::{Pid, dup},
};
use portable_pty::{CommandBuilder, MasterPty, PtySize};
use std::{
    fs::File,
    io::{Read, Write},
    os::fd::{AsFd, BorrowedFd},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tuty_protocol::{Create, SessionId, Size};

pub(super) struct Process {
    pub pid: u32,
    master: Box<dyn MasterPty + Send>,
    reader: File,
    writer: File,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    reaped: bool,
}
impl Process {
    pub fn spawn(create: &Create, id: SessionId) -> Result<Self> {
        let pair = portable_pty::native_pty_system().openpty(size(&create.size))?;
        let raw = pair
            .master
            .as_raw_fd()
            .context("PTY has no Unix descriptor")?;
        // SAFETY: pair.master owns this valid descriptor and remains alive throughout dup.
        let borrowed = unsafe { BorrowedFd::borrow_raw(raw) };
        let reader = File::from(dup(borrowed)?);
        let writer = reader.try_clone()?;
        let flags = OFlag::from_bits_truncate(fcntl(&reader, FcntlArg::F_GETFL)?);
        fcntl(&reader, FcntlArg::F_SETFL(flags | OFlag::O_NONBLOCK))?;
        let program = create
            .program
            .clone()
            .unwrap_or_else(|| std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into()));
        let mut command = CommandBuilder::new(program);
        command.args(&create.args);
        command.cwd(&create.cwd);
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        command.env("TUTY_SESSION_ID", id.to_string());
        let child = pair
            .slave
            .spawn_command(command)
            .context("spawn PTY child")?;
        let pid = child.process_id().context("child has no PID")?;
        drop(pair.slave);
        Ok(Self {
            pid,
            master: pair.master,
            reader,
            writer,
            child,
            reaped: false,
        })
    }
    pub fn read(&mut self, bytes: &mut [u8]) -> Result<Option<usize>> {
        match self.reader.read(bytes) {
            Ok(n) => Ok(Some(n)),
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::Interrupted =>
            {
                Ok(None)
            }
            Err(e) if e.raw_os_error() == Some(Errno::EIO as i32) => Ok(Some(0)),
            Err(e) => Err(e.into()),
        }
    }
    pub fn write(&mut self, bytes: &[u8]) -> Result<usize> {
        match self.writer.write(bytes) {
            Ok(n) => Ok(n),
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::Interrupted =>
            {
                Ok(0)
            }
            Err(e) => Err(e.into()),
        }
    }
    pub fn resize(&self, value: &Size) -> Result<()> {
        self.master.resize(size(value))
    }
    pub fn try_wait(&mut self) -> Result<Option<u32>> {
        let exit = self.child.try_wait()?;
        if exit.is_some() {
            self.reaped = true;
        }
        Ok(exit.map(|e| e.exit_code()))
    }
    pub fn wait(&mut self) -> Result<u32> {
        let status = self.child.wait()?;
        self.reaped = true;
        Ok(status.exit_code())
    }
    pub fn terminate(&mut self) -> Result<()> {
        if self.reaped {
            return Ok(());
        }
        // Do not reap until after signalling: the child PID cannot be reused in between.
        if let Some(group) = self.master.process_group_leader().filter(|g| *g > 1) {
            let _ = killpg(Pid::from_raw(group), Signal::SIGKILL);
        }
        match killpg(Pid::from_raw(self.pid as i32), Signal::SIGKILL) {
            Ok(()) | Err(Errno::ESRCH) => {}
            Err(e) => return Err(e.into()),
        }
        Ok(())
    }
    pub fn ready(&self, writable: bool) -> Result<()> {
        let mut flags = PollFlags::POLLIN;
        if writable {
            flags |= PollFlags::POLLOUT;
        }
        let mut fds = [PollFd::new(self.reader.as_fd(), flags)];
        match poll(&mut fds, 10u16) {
            Ok(_) | Err(Errno::EINTR) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
    pub fn drain(&mut self, shared: &Arc<Mutex<State>>) -> Result<()> {
        let deadline = Instant::now() + Duration::from_millis(100);
        let mut bytes = [0; 8192];
        loop {
            match self.read(&mut bytes)? {
                Some(0) => break,
                Some(n) => {
                    shared
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .terminal
                        .advance(&bytes[..n]);
                }
                None => {
                    if Instant::now() >= deadline {
                        break;
                    }
                    self.ready(false)?;
                }
            }
            if Instant::now() >= deadline {
                break;
            }
        }
        Ok(())
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = self.terminate();
            let _ = self.wait();
        }
    }
}
fn size(value: &Size) -> PtySize {
    PtySize {
        rows: value.rows,
        cols: value.columns,
        pixel_width: value.columns.saturating_mul(value.cell_width),
        pixel_height: value.rows.saturating_mul(value.cell_height),
    }
}
