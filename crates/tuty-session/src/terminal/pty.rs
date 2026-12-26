//! Unix process boundary for PTY descriptors and process inspection.
use super::{CloseState, State};
use anyhow::{Context, Result};
use nix::{
    errno::Errno,
    fcntl::{FcntlArg, OFlag, fcntl},
    poll::{PollFd, PollFlags, poll},
    sys::signal::{Signal, kill, killpg},
    unistd::{Pid, dup},
};
use portable_pty::{CommandBuilder, MasterPty, PtySize};
use std::{
    fs::File,
    io::{Read, Write},
    os::fd::{AsFd, BorrowedFd},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tuty_protocol::{Create, EventTarget, Size};

/// Only a recognized interactive shell in control of its own terminal with
/// no foreground or background children can close without prompting. Never
/// inspect command lines or screen contents to infer activity.
#[cfg(target_os = "macos")]
pub(super) fn close_state(pid: u32) -> CloseState {
    use nix::libc::{PROC_PIDTASKALLINFO, SRUN, SSLEEP, proc_pidinfo, proc_taskallinfo};
    let mut info = std::mem::MaybeUninit::<proc_taskallinfo>::uninit();
    let size = std::mem::size_of::<proc_taskallinfo>() as i32;
    // SAFETY: this buffer has the alignment and length required by PROC_PIDTASKALLINFO.
    let copied = unsafe {
        proc_pidinfo(
            pid as i32,
            PROC_PIDTASKALLINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if copied != size {
        return CloseState::Busy;
    }
    // SAFETY: a complete result initialized the C structure.
    let task = unsafe { info.assume_init() };
    let info = task.pbsd;
    if info.pbi_pid != pid
        || info.pbi_pgid != pid
        || info.e_tpgid != pid
        || !matches!(info.pbi_status, SRUN | SSLEEP)
    {
        return CloseState::Busy;
    }
    let name = info.pbi_comm.map(|byte| byte as u8);
    let name = name.split(|&byte| byte == 0).next().unwrap_or_default();
    if !matches!(
        name,
        b"sh" | b"zsh" | b"bash" | b"fish" | b"dash" | b"ksh" | b"tcsh" | b"csh"
    ) {
        return CloseState::Busy;
    }
    let Some(children) = children(pid) else {
        return CloseState::Busy;
    };
    if children.is_empty() && task.ptinfo.pti_numrunning == 0 {
        return CloseState::Idle;
    }
    // A job in a separate process group is active even when the shell
    // owns the foreground. Short prompt helpers often share its group.
    let shell = Pid::from_raw(pid as i32);
    if children.into_iter().any(|id| {
        id > 1 && nix::unistd::getpgid(Some(Pid::from_raw(id))).is_ok_and(|group| group != shell)
    }) {
        CloseState::Busy
    } else {
        CloseState::Recheck
    }
}

#[cfg(target_os = "macos")]
fn children(pid: u32) -> Option<Vec<i32>> {
    let mut pids = vec![0i32; 16];
    loop {
        // SAFETY: libproc writes PIDs up to the supplied buffer size in bytes.
        // proc_listchildpids returns the number of PIDs, or -1 on error.
        let count = unsafe {
            nix::libc::proc_listchildpids(
                pid as i32,
                pids.as_mut_ptr().cast(),
                std::mem::size_of_val(pids.as_slice()) as i32,
            )
        };
        let count = usize::try_from(count).ok()?;
        if count < pids.len() || pids.len() >= 65536 {
            pids.truncate(count);
            return Some(pids);
        }
        pids.resize(pids.len() * 2, 0);
    }
}

/// Job control gives background pipelines their own process groups. Restrict
/// signals to jobs in this PTY's session, leaving independent daemons alone.
#[cfg(target_os = "macos")]
fn stop_jobs(pid: Pid) {
    use nix::unistd::{getpgid, getsid};
    for child in children(pid.as_raw() as u32).unwrap_or_default() {
        if child <= 1 {
            continue;
        }
        let child = Pid::from_raw(child);
        if let Ok(group) = getpgid(Some(child))
            && group.as_raw() > 1
            && group != pid
            && getsid(Some(child)) == Ok(pid)
        {
            let _ = killpg(group, Signal::SIGKILL);
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub(super) fn close_state(_: u32) -> CloseState {
    CloseState::Busy
}

pub(super) struct Process {
    pub pid: u32,
    master: Box<dyn MasterPty + Send>,
    reader: File,
    writer: File,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    reaped: bool,
}
impl Process {
    pub fn spawn(
        create: &Create,
        socket: &Path,
        target: EventTarget,
        login_shell: bool,
        token: &str,
        record: &Path,
    ) -> Result<Self> {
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
        let mut command = if login_shell {
            anyhow::ensure!(
                create.program.is_none() && create.args.is_empty(),
                "a login shell uses the default program"
            );
            // The Unix PTY builder starts the user's default shell with a login argv[0].
            CommandBuilder::new_default_prog()
        } else {
            let program = create
                .program
                .clone()
                .unwrap_or_else(|| std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into()));
            let mut command = CommandBuilder::new(program);
            command.args(&create.args);
            command
        };
        command.cwd(&create.cwd);
        command.env("OSC7577_TOKEN", token);
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        command.env("TERM_PROGRAM", "tuty");
        command.env("TUTY_SOCKET", socket.as_os_str());
        let id = target.session.expect("live session has an ID");
        command.env("TUTY_SESSION_ID", id.to_string());
        command.env_remove("TUTY_WORKSPACE_ID");
        command.env_remove("TUTY_SURFACE_ID");
        if let Some(workspace) = target.workspace {
            command.env("TUTY_WORKSPACE_ID", workspace.to_string());
        }
        if let Some(surface) = target.surface {
            command.env("TUTY_SURFACE_ID", surface.to_string());
        }
        let child = crate::daemon::spawn_child(record, id, || {
            pair.slave.spawn_command(command).context("spawn PTY child")
        })?;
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
    #[cfg(target_os = "macos")]
    pub fn current_directory(&self) -> Option<PathBuf> {
        use nix::libc::{PROC_PIDVNODEPATHINFO, proc_pidinfo, proc_vnodepathinfo};
        let mut info = std::mem::MaybeUninit::<proc_vnodepathinfo>::uninit();
        let size = std::mem::size_of::<proc_vnodepathinfo>() as i32;
        // SAFETY: the buffer is correctly sized and aligned for this flavor of proc_pidinfo.
        // The worker still owns the child and has not reaped its PID.
        let copied = unsafe {
            proc_pidinfo(
                self.pid as i32,
                PROC_PIDVNODEPATHINFO,
                0,
                info.as_mut_ptr().cast(),
                size,
            )
        };
        if copied != size {
            return None;
        }
        // SAFETY: a full-size result has initialized the C struct.
        let info = unsafe { info.assume_init() };
        let bytes: Vec<u8> = info
            .pvi_cdir
            .vip_path
            .into_iter()
            .flatten()
            .take_while(|&byte| byte != 0)
            .map(|byte| byte as u8)
            .collect();
        let path = PathBuf::from(std::str::from_utf8(&bytes).ok()?);
        path.is_absolute().then_some(path)
    }

    #[cfg(not(target_os = "macos"))]
    pub fn current_directory(&self) -> Option<PathBuf> {
        None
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
    pub fn terminate(&mut self) -> Result<u32> {
        let deadline = Instant::now() + Duration::from_secs(1);
        let pid = Pid::from_raw(self.pid as i32);
        #[cfg(target_os = "macos")]
        stop_jobs(pid);
        loop {
            // Signal before reaping so this PID cannot be reused between the two operations.
            if let Some(group) = self
                .master
                .process_group_leader()
                .filter(|group| *group > 1)
                && group != self.pid as i32
            {
                let _ = killpg(Pid::from_raw(group), Signal::SIGKILL);
            }
            match killpg(pid, Signal::SIGKILL) {
                Ok(()) => {}
                // macOS can reject a process-group signal while the shell is entering exec.
                Err(Errno::ESRCH | Errno::EPERM) => match kill(pid, Signal::SIGKILL) {
                    Ok(()) | Err(Errno::ESRCH | Errno::EPERM) => {}
                    Err(error) => return Err(error.into()),
                },
                Err(error) => return Err(error.into()),
            }
            if let Some(code) = self.try_wait()? {
                return Ok(code);
            }
            anyhow::ensure!(
                Instant::now() < deadline,
                "PTY child did not exit after SIGKILL"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    pub fn ready(&self, writable: bool, wake: &std::os::unix::net::UnixDatagram) -> Result<()> {
        let mut flags = PollFlags::POLLIN;
        if writable {
            flags |= PollFlags::POLLOUT;
        }
        let mut fds = [
            PollFd::new(self.reader.as_fd(), flags),
            PollFd::new(wake.as_fd(), PollFlags::POLLIN),
        ];
        match poll(&mut fds, 50u16) {
            Ok(_)
                if fds[1]
                    .revents()
                    .is_some_and(|v| v.contains(PollFlags::POLLIN)) =>
            {
                while wake.recv(&mut [0]).is_ok() {}
                Ok(())
            }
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
                    let mut state = shared.lock().unwrap_or_else(|e| e.into_inner());
                    let State {
                        terminal,
                        directory,
                        ..
                    } = &mut *state;
                    terminal.advance_in(&bytes[..n], directory);
                }
                None => {
                    if Instant::now() >= deadline {
                        break;
                    }
                    poll(
                        &mut [PollFd::new(self.reader.as_fd(), PollFlags::POLLIN)],
                        10u16,
                    )?;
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
