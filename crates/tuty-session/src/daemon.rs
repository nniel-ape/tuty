use super::*;
use nix::poll::{PollFd, PollFlags, poll};
use std::os::{fd::AsFd, unix::net::UnixListener};

/// Cross the irreversible spawn boundary only after publishing uncertainty.
/// A crash between spawn and PID publication must never look like cancellation.
pub(super) fn spawn_child<T>(
    path: &Path,
    id: SessionId,
    spawn: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let mut record: Record = serde_json::from_reader(File::open(path)?)?;
    anyhow::ensure!(
        record.info.id == id && record.unstarted && record.info.pid == 0,
        "invalid launch placeholder"
    );
    record.unstarted = false;
    save(path, &record)?;
    let result = if path.with_extension("discard").try_exists()? {
        Err(anyhow::anyhow!("terminal launch cancelled"))
    } else {
        spawn()
    };
    if result.is_err() {
        record.unstarted = true;
        save(path, &record)?;
    }
    result
}

pub fn run_daemon(endpoint: &Path, record: &Path) -> Result<()> {
    let Launch {
        create,
        control,
        target,
        login_shell,
    } = read_message(std::io::stdin().lock())?;
    let id = target.session.context("missing terminal session ID")?;
    anyhow::ensure!(
        !record.with_extension("discard").try_exists()?,
        "terminal launch cancelled"
    );
    let listener = UnixListener::bind(endpoint).context("bind terminal session socket")?;
    struct Socket<'a>(&'a Path);
    impl Drop for Socket<'_> {
        fn drop(&mut self) {
            let _ = fs::remove_file(self.0);
        }
    }
    let _socket = Socket(endpoint);
    listener.set_nonblocking(true)?;
    let session = std::sync::Arc::new(terminal::Session::spawn(
        id,
        create,
        &control,
        target,
        login_shell,
        record,
    )?);
    save(
        record,
        &Record {
            unstarted: false,
            target,
            info: session.info(),
            revision: None,
        },
    )?;
    loop {
        if !matches!(session.status(), Status::Running) {
            session.join_worker();
            let discard = record.with_extension("discard");
            let archive = record.with_extension("exit");
            let mut revision = None;
            if !discard.exists() {
                let screen =
                    archive_viewport(session.screen(None, 0).context("missing final screen")?);
                revision = Some(screen.revision);
                save(&archive, &screen)?;
            }
            if discard.exists() {
                remove_if_present(&archive)?;
                revision = None;
            }
            save(
                record,
                &Record {
                    unstarted: false,
                    target,
                    info: session.info(),
                    revision,
                },
            )?;
            return Ok(());
        }
        let (mut socket, _) = match listener.accept() {
            Ok(connection) => connection,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                let _ = poll(
                    &mut [PollFd::new(listener.as_fd(), PollFlags::POLLIN)],
                    50u16,
                );
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        let timeout = Some(Duration::from_millis(250));
        if socket
            .set_nonblocking(false)
            .and_then(|()| socket.set_read_timeout(timeout))
            .and_then(|()| socket.set_write_timeout(timeout))
            .is_err()
        {
            // A client may have timed out and disconnected before accept.
            continue;
        }
        let Ok(operation) = read_message(&mut socket) else {
            continue;
        };
        let reply = match operation {
            Operation::Interactive(_)
            | Operation::Display(_)
            | Operation::Watch
            | Operation::GoalMonitor(..) => {
                if std::sync::Arc::strong_count(&session) < 16 {
                    let session = session.clone();
                    std::thread::Builder::new()
                        .name("terminal stream".into())
                        .spawn(move || {
                            let _ = live::serve(session, socket, operation);
                        })?;
                }
                continue;
            }
            Operation::Preview(rev) => Reply::Preview(
                session
                    .screen(rev, 0)
                    .map(tuty_protocol::Preview::from_screen),
            ),
            Operation::Acknowledge(expected) => {
                let mut state = session.state.lock().unwrap_or_else(|e| e.into_inner());
                if state.status != Status::Running {
                    Reply::Error(ErrorCode::Exited)
                } else {
                    let status = state.terminal.reports().acknowledge(&expected);
                    drop(state);
                    session.changes.notify();
                    Reply::Agent(status)
                }
            }
            Operation::Progress(value) => {
                let mut state = session.state.lock().unwrap_or_else(|e| e.into_inner());
                if state.status != Status::Running {
                    Reply::Error(ErrorCode::Exited)
                } else if value
                    .and_then(tuty_protocol::Progress::percent)
                    .is_some_and(|p| p > 100)
                {
                    Reply::Error(ErrorCode::InvalidRequest)
                } else {
                    let (snapshot, changed) = state.terminal.set_progress(value);
                    drop(state);
                    if changed {
                        session.changes.notify();
                    }
                    Reply::Progress(snapshot, changed)
                }
            }
            Operation::Info => Reply::Info(session.info()),
            Operation::Directory => session
                .directory()
                .map_or_else(Reply::Error, Reply::Directory),
            Operation::CloseState => Reply::CloseState(session.close_state()),
            Operation::Text(offset) => Reply::Text(session.text(offset)),
            Operation::Find(query) => {
                search::find(&session, query).map_or_else(Reply::Error, Reply::Matches)
            }
            Operation::Buffer(lines) => session
                .buffer_text(lines)
                .map_or_else(Reply::Error, Reply::Text),
            Operation::CursorColumn => Reply::CursorColumn(session.cursor_column()),
            Operation::Screen(revision, offset) => Reply::Screen(session.screen(revision, offset)),
            Operation::Copy(revision, offset, start, end) => session
                .copy(revision, offset, start, end)
                .map_or_else(Reply::Error, Reply::Text),
            Operation::Palette(palette) => {
                session.set_view_palette(palette);
                Reply::Done
            }
            Operation::Input(input) => session
                .input(input)
                .map_or_else(Reply::Error, |()| Reply::Done),
            Operation::Resize(size) => session
                .resize(size)
                .map_or_else(Reply::Error, |()| Reply::Done),
            Operation::Terminate => {
                session.terminate();
                Reply::Done
            }
        };
        let _ = write_message(socket, &reply);
    }
}

fn archive_viewport(mut screen: Screen) -> Screen {
    // The archived viewport has no scrollback. A client may
    // already have read the last live revision after the exit.
    screen.revision = screen.revision.wrapping_add(1);
    screen.history_lines = 0;
    screen
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archived_viewport_invalidates_the_last_live_revision() {
        let terminal = tuty_terminal::Terminal::new(Size::default());
        let mut live = terminal.screen(0, Status::Exited { code: 0 });
        live.history_lines = 77;
        let archived = archive_viewport(live.clone());
        assert_eq!(archived.revision, live.revision.wrapping_add(1));
        assert_eq!(archived.history_lines, 0);
        assert_eq!(archived.status, live.status);
    }
}
