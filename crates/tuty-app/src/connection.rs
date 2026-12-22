//! Bounded GUI-to-server worker. No socket or process work runs on the UI thread.
use anyhow::{Context, Result};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        mpsc::{self, SyncSender, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};
use tuty_client::Client;
use tuty_protocol::{
    Create, Request, Response, Screen, SessionId, SessionInfo, Size, Status, TerminalPalette,
};

pub(super) enum Command {
    Attach(SessionId),
    New,
    Reconnect,
    Visibility(bool),
    Request(Request),
    PasteImage {
        id: SessionId,
        image: gpui_kit::Image,
        kind: crate::terminal::paste::Kind,
    },
    Scroll(usize),
    Palette(TerminalPalette),
}
#[derive(Default)]
pub(super) struct Updates {
    pub screen: Option<Arc<Screen>>,
    pub sessions: Option<Vec<SessionInfo>>,
    pub active: Option<SessionInfo>,
    pub connected: Option<bool>,
    pub message: Option<String>,
    pub clipboard: Option<String>,
}
pub(super) struct Connection {
    tx: SyncSender<Command>,
    pub updates: Arc<Mutex<Updates>>,
}
impl Connection {
    #[cfg(test)]
    pub(crate) fn for_test() -> (Self, mpsc::Receiver<Command>) {
        let (tx, rx) = mpsc::sync_channel(16);
        (
            Self {
                tx,
                updates: Arc::new(Mutex::new(Updates::default())),
            },
            rx,
        )
    }

    pub fn start(
        path: PathBuf,
        initial: Option<SessionId>,
        cwd: PathBuf,
        mut palette: TerminalPalette,
    ) -> Self {
        let (tx, rx) = mpsc::sync_channel(256);
        let updates = Arc::new(Mutex::new(Updates::default()));
        let shared = updates.clone();
        thread::spawn(move || {
            let mut client = None;
            let mut target = initial;
            let mut revision = None;
            let mut offset = 0;
            let mut suspended = false;
            let mut last_screen = Instant::now() - Duration::from_secs(1);
            let publish_error = |error: &anyhow::Error, disconnected: bool| {
                let mut out = shared.lock().unwrap_or_else(|e| e.into_inner());
                out.message = Some(format!("{error:#}"));
                if disconnected {
                    out.connected = Some(false);
                }
            };
            let start = (|| -> Result<()> {
                let mut connection = Client::connect(&path)?;
                if let Some(id) = target {
                    attach(&mut connection, id, palette, &shared)?;
                } else {
                    let Response::Sessions(items) = connection.request(Request::List)? else {
                        anyhow::bail!("unexpected session list")
                    };
                    let running: Vec<_> = items
                        .into_iter()
                        .filter(|s| matches!(s.status, Status::Running))
                        .collect();
                    match running.as_slice() {
                        [] => {
                            target = Some(create(&mut connection, &cwd, palette, &shared)?);
                        }
                        [session] => {
                            target = Some(session.id);
                            attach(&mut connection, session.id, palette, &shared)?;
                        }
                        _ => {
                            let mut out = shared.lock().unwrap_or_else(|e| e.into_inner());
                            out.sessions = Some(running);
                            out.connected = Some(true);
                            out.message = Some("Choose a session".into());
                        }
                    }
                }
                client = Some(connection);
                Ok(())
            })();
            if let Err(error) = start {
                publish_error(&error, true);
            }
            loop {
                let received = if suspended {
                    rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected)
                } else {
                    rx.recv_timeout(Duration::from_millis(8))
                };
                let command = match received {
                    Ok(command) => Some(command),
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                };
                let mut commands = Vec::new();
                if let Some(command) = command {
                    push_command(&mut commands, command);
                }
                for _ in 0..15 {
                    match rx.try_recv() {
                        Ok(command) => push_command(&mut commands, command),
                        Err(TryRecvError::Disconnected) => return,
                        Err(TryRecvError::Empty) => break,
                    }
                }
                for command in commands {
                    let result = (|| -> Result<()> {
                        match command {
                            Command::Reconnect => {
                                drop(client.take());
                                let mut c = Client::connect(&path)?;
                                if let Some(id) = target {
                                    attach(&mut c, id, palette, &shared)?;
                                }
                                client = Some(c);
                                revision = None;
                            }
                            Command::Visibility(false) => {
                                suspended = true;
                                client = None;
                                revision = None;
                                let mut out = shared.lock().unwrap_or_else(|e| e.into_inner());
                                out.connected = Some(false);
                            }
                            Command::Visibility(true) => {
                                suspended = false;
                                if client.is_none() {
                                    let mut c = Client::connect(&path)?;
                                    if let Some(id) = target {
                                        attach(&mut c, id, palette, &shared)?;
                                    }
                                    client = Some(c);
                                    revision = None;
                                }
                            }
                            Command::New => {
                                if client.is_none() {
                                    client = Some(Client::connect(&path)?);
                                }
                                let c = client.as_mut().context("disconnected")?;
                                let id = create_session(c, &cwd)?;
                                anyhow::ensure!(
                                    matches!(
                                        c.request(Request::OpenWindow { session: Some(id) })?,
                                        Response::Ok
                                    ),
                                    "unexpected window reply"
                                );
                            }
                            Command::Attach(id) => {
                                let c = client.as_mut().context("disconnected")?;
                                attach(c, id, palette, &shared)?;
                                target = Some(id);
                                offset = 0;
                                revision = None;
                            }
                            Command::Palette(next) => {
                                palette = next;
                                if let (Some(c), Some(id)) = (client.as_mut(), target) {
                                    set_palette(c, id, palette)?;
                                }
                            }
                            Command::Scroll(value) => {
                                offset = value;
                                revision = None;
                            }
                            Command::PasteImage { id, image, kind } => {
                                let c = client
                                    .as_mut()
                                    .context("disconnected; image was not sent")?;
                                let text = match crate::terminal::paste::save(
                                    image,
                                    &std::env::temp_dir(),
                                ) {
                                    Ok(text) => text,
                                    Err(error) => {
                                        publish_error(&error.context("Cannot paste image"), false);
                                        return Ok(());
                                    }
                                };
                                c.request(Request::Input {
                                    id,
                                    input: kind.input(text),
                                })?;
                            }
                            Command::Request(request) => {
                                let c = client
                                    .as_mut()
                                    .context("disconnected; input was not sent")?;
                                if let Response::Text(text) = c.request(request)? {
                                    shared.lock().unwrap_or_else(|e| e.into_inner()).clipboard =
                                        Some(text);
                                }
                            }
                        }
                        Ok(())
                    })();
                    if let Err(error) = result {
                        let disconnected =
                            error.downcast_ref::<tuty_client::RemoteError>().is_none();
                        publish_error(&error, disconnected);
                        if disconnected {
                            client = None;
                        }
                    }
                }
                if let (Some(c), Some(id)) = (client.as_mut(), target)
                    && last_screen.elapsed() >= Duration::from_millis(34)
                {
                    last_screen = Instant::now();
                    match c.request(Request::Screen {
                        id,
                        revision,
                        scroll_offset: offset,
                    }) {
                        Ok(Response::Screen(screen)) => {
                            revision = Some(screen.revision);
                            shared.lock().unwrap_or_else(|e| e.into_inner()).screen =
                                Some(Arc::new(screen));
                        }
                        Ok(_) => {}
                        Err(error) => {
                            publish_error(&error, true);
                            client = None;
                        }
                    }
                }
            }
        });
        Self { tx, updates }
    }
    pub fn send(&self, command: Command) -> Result<()> {
        self.tx.try_send(command).map_err(|error| match error {
            mpsc::TrySendError::Full(_) => {
                anyhow::anyhow!("GUI input queue is full; input was not accepted")
            }
            mpsc::TrySendError::Disconnected(_) => anyhow::anyhow!("connection worker stopped"),
        })
    }
}
fn set_palette(client: &mut Client, id: SessionId, palette: TerminalPalette) -> Result<()> {
    client.request(Request::SetTerminalPalette { id, palette })?;
    Ok(())
}

fn attach(
    client: &mut Client,
    id: SessionId,
    palette: TerminalPalette,
    shared: &Arc<Mutex<Updates>>,
) -> Result<()> {
    client.request(Request::Attach { id })?;
    set_palette(client, id, palette)?;
    let Response::Sessions(items) = client.request(Request::List)? else {
        anyhow::bail!("unexpected session list")
    };
    let info = items
        .into_iter()
        .find(|s| s.id == id)
        .context("session disappeared")?;
    let mut out = shared.lock().unwrap_or_else(|e| e.into_inner());
    out.screen = None;
    out.active = Some(info);
    out.connected = Some(true);
    out.sessions = Some(Vec::new());
    out.message = Some(String::new());
    Ok(())
}
fn create(
    client: &mut Client,
    cwd: &std::path::Path,
    palette: TerminalPalette,
    shared: &Arc<Mutex<Updates>>,
) -> Result<SessionId> {
    let id = create_session(client, cwd)?;
    attach(client, id, palette, shared)?;
    Ok(id)
}

fn create_session(client: &mut Client, cwd: &std::path::Path) -> Result<SessionId> {
    let Response::Created(info) = client.request(Request::Create(Create {
        cwd: cwd.into(),
        program: None,
        args: Vec::new(),
        size: Size::default(),
    }))?
    else {
        anyhow::bail!("unexpected create response")
    };
    Ok(info.id)
}

// IME and native typing can deliver many text commits in one UI turn. Batch only
// adjacent text for the same live ID; keys and control operations remain barriers.
fn push_command(commands: &mut Vec<Command>, command: Command) {
    if let (
        Some(Command::Request(Request::Input {
            id: previous_id,
            input: tuty_protocol::Input::Text(previous),
        })),
        Command::Request(Request::Input {
            id,
            input: tuty_protocol::Input::Text(next),
        }),
    ) = (commands.last_mut(), &command)
        && previous_id == id
        && previous.len() + next.len() <= tuty_protocol::MAX_INPUT
    {
        previous.push_str(next);
        return;
    }
    commands.push(command);
}
#[cfg(test)]
mod tests {
    use super::{Command, push_command};
    use tuty_protocol::{Input, Request, SessionId};
    #[test]
    fn batching_preserves_targets_and_operation_order() {
        let a = SessionId::new();
        let b = SessionId::new();
        let text = |id, s: &str| {
            Command::Request(Request::Input {
                id,
                input: Input::Text(s.into()),
            })
        };
        let mut commands = Vec::new();
        push_command(&mut commands, text(a, "one"));
        push_command(&mut commands, text(a, "two"));
        push_command(&mut commands, Command::Scroll(0));
        push_command(&mut commands, text(a, "three"));
        push_command(&mut commands, text(b, "four"));
        assert_eq!(commands.len(), 4);
        assert!(
            matches!(&commands[0], Command::Request(Request::Input { input: Input::Text(s), .. }) if s == "onetwo")
        );
    }
}
