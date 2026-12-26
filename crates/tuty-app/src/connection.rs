//! The command worker owns the controlling lease. Its independent display reader
//! publishes only the newest complete frame, and joins before the lease changes hands.
use anyhow::{Context, Result};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    thread,
};
use tuty_client::Client;
use tuty_protocol::{
    Create, Input, Request, Response, SessionId, SessionInfo, Size, Status, TerminalPalette,
};

use tuty_session::{Frame as Screen, LiveCommand};
pub(super) enum Command {
    Clear(SessionId),
    Wheel(SessionId, Input, u16),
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
}
#[derive(Clone, Default)]
struct Publisher {
    updates: Arc<Mutex<Updates>>,
    wake: Arc<tokio::sync::Notify>,
}
impl Publisher {
    fn publish(&self, apply: impl FnOnce(&mut Updates)) {
        apply(&mut self.updates.lock().unwrap_or_else(|e| e.into_inner()));
        self.wake.notify_one();
    }
}

pub(super) struct Connection {
    #[cfg(test)]
    test: Option<mpsc::SyncSender<Command>>,
    tx: mpsc::SyncSender<()>,
    pending: Arc<Mutex<Vec<Command>>>,
    pub updates: Arc<Mutex<Updates>>,
    pub wake: Arc<tokio::sync::Notify>,
}

struct Attached {
    channel: Option<tuty_session::Interactive>,
    reader: Option<thread::JoinHandle<()>>,
    lease: tuty_workspace::Attachment,
    closing: Arc<std::sync::atomic::AtomicBool>,
}
impl Drop for Attached {
    fn drop(&mut self) {
        self.closing
            .store(true, std::sync::atomic::Ordering::Release);
        self.channel.take();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}
impl Attached {
    fn open(
        access: &tuty_workspace::Terminals,
        id: SessionId,
        palette: TerminalPalette,
        offset: usize,
        out: &Publisher,
    ) -> Result<Self> {
        let lease = access.attach(id)?;
        let session = lease.session.clone();
        let info = session.try_info()?;
        let running = matches!(info.status, Status::Running);
        let streams = if running {
            Some(session.interactive()?)
        } else {
            None
        };
        out.publish(|u| {
            u.screen = None;
            u.active = Some(info);
            u.connected = Some(true);
            u.sessions = Some(Vec::new());
            u.message = Some(String::new());
        });
        let Some((mut channel, mut display)) = streams else {
            // The final status is authoritative even when a crashed owner
            // could not archive its viewport.
            if let Ok(Some(frame)) = session.screen(None, 0) {
                out.publish(|u| u.screen = Some(Arc::new(frame.into())));
            }
            return Ok(Self {
                channel: None,
                reader: None,
                lease,
                closing: Default::default(),
            });
        };
        channel.send(LiveCommand::Palette(palette))?;
        if offset != 0 {
            channel.scroll(offset)?;
        }
        let out = out.clone();
        let closing = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancelled = closing.clone();
        let reader = thread::spawn(move || {
            let mut last = None;
            loop {
                match display.read(last.as_deref()) {
                    Ok(frame) => {
                        let frame = Arc::new(frame);
                        out.publish(|u| u.screen = Some(frame.clone()));
                        last = Some(frame);
                    }
                    Err(error) => {
                        if cancelled.load(std::sync::atomic::Ordering::Acquire) {
                            return;
                        }
                        if let Ok(Some(screen)) = session.screen(None, 0)
                            && !matches!(screen.status, Status::Running)
                        {
                            out.publish(|u| u.screen = Some(Arc::new(screen.into())));
                        } else if let Ok(info) = session.try_info()
                            && info.status != Status::Running
                        {
                            out.publish(|u| {
                                u.active = Some(info);
                                u.message = Some(String::new());
                            });
                        } else {
                            out.publish(|u| {
                                u.connected = Some(false);
                                u.message = Some(format!("Display disconnected: {error}"));
                            });
                        }
                        return;
                    }
                }
            }
        });
        Ok(Self {
            channel: Some(channel),
            reader: Some(reader),
            lease,
            closing,
        })
    }
    fn channel(&mut self, id: SessionId) -> Result<&mut tuty_session::Interactive> {
        anyhow::ensure!(self.lease.session.id == id, "terminal target changed");
        self.channel.as_mut().context("terminal exited")
    }
}

impl Connection {
    #[cfg(test)]
    pub(crate) fn for_test() -> (Self, mpsc::Receiver<Command>) {
        let (tx, rx) = mpsc::sync_channel(16);
        (
            Self {
                test: Some(tx),
                tx: mpsc::sync_channel(1).0,
                pending: Default::default(),
                updates: Default::default(),
                wake: Default::default(),
            },
            rx,
        )
    }
    pub fn start(
        path: PathBuf,
        initial: Option<SessionId>,
        cwd: PathBuf,
        mut palette: TerminalPalette,
        access: tuty_workspace::Terminals,
    ) -> Self {
        let (tx, rx) = mpsc::sync_channel(1);
        let pending = Arc::new(Mutex::new(Vec::new()));
        let out = Publisher::default();
        let connection = Self {
            #[cfg(test)]
            test: None,
            tx,
            pending: pending.clone(),
            updates: out.updates.clone(),
            wake: out.wake.clone(),
        };
        thread::spawn(move || {
            let mut target = initial;
            let mut offset = 0;
            let mut attached = None;
            let start = (|| -> Result<()> {
                if target.is_none() {
                    let mut client = Client::connect(&path)?;
                    let Response::Sessions(mut items) = client.request(Request::List)? else {
                        anyhow::bail!("unexpected session list")
                    };
                    items.retain(|i| matches!(i.status, Status::Running));
                    target = match items.as_slice() {
                        [] => Some(create_session(&mut client, &cwd)?),
                        [one] => Some(one.id),
                        _ => {
                            out.publish(|u| {
                                u.sessions = Some(items);
                                u.connected = Some(true);
                                u.message = Some("Choose a session".into());
                            });
                            None
                        }
                    };
                }
                if let Some(id) = target {
                    attached = Some(Attached::open(&access, id, palette, offset, &out)?);
                }
                Ok(())
            })();
            if let Err(e) = start {
                out.publish(|u| {
                    u.connected = Some(false);
                    u.message = Some(format!("{e:#}"));
                });
            }
            while rx.recv().is_ok() {
                let commands =
                    std::mem::take(&mut *pending.lock().unwrap_or_else(|e| e.into_inner()));
                let mut commands = commands.into_iter().peekable();
                while let Some(command) = commands.next() {
                    let result = (|| -> Result<()> {
                        match command {
                            Command::New => {
                                let mut client = Client::connect(&path)?;
                                let id = create_session(&mut client, &cwd)?;
                                client.request(Request::OpenWindow { session: Some(id) })?;
                            }
                            Command::Visibility(false) => {
                                drop(attached.take());
                                out.publish(|u| {
                                    u.connected = Some(false);
                                    u.screen = None;
                                });
                            }
                            Command::Reconnect | Command::Visibility(true) | Command::Attach(_) => {
                                if let Command::Attach(id) = command {
                                    target = Some(id);
                                    offset = 0;
                                }
                                drop(attached.take());
                                if let Some(id) = target {
                                    attached =
                                        Some(Attached::open(&access, id, palette, offset, &out)?);
                                }
                            }
                            Command::Scroll(value) => {
                                offset = value;
                                if let Some(channel) =
                                    attached.as_mut().and_then(|a| a.channel.as_mut())
                                {
                                    channel.scroll(value)?;
                                }
                            }
                            Command::Palette(value) => {
                                palette = value;
                                if let Some(channel) =
                                    attached.as_mut().and_then(|a| a.channel.as_mut())
                                {
                                    channel.send(LiveCommand::Palette(value))?;
                                }
                            }
                            Command::Request(Request::Terminate { id }) => {
                                Client::connect(&path)?.request(Request::Terminate { id })?;
                            }
                            other => {
                                let (id, mut action) = match other {
                                    Command::Request(Request::Input { id, input }) => {
                                        (id, LiveCommand::InputBatch(vec![(input, 1)]))
                                    }
                                    Command::Clear(id) => (id, LiveCommand::Clear),
                                    Command::Wheel(id, input, n) => {
                                        (id, LiveCommand::InputBatch(vec![(input, n)]))
                                    }
                                    Command::Request(Request::Resize { id, size }) => {
                                        (id, LiveCommand::Resize(size))
                                    }
                                    Command::PasteImage { id, image, kind } => {
                                        let text = crate::terminal::paste::save(
                                            image,
                                            &std::env::temp_dir(),
                                        )
                                        .context("Cannot paste image")?;
                                        (id, LiveCommand::InputBatch(vec![(kind.input(text), 1)]))
                                    }
                                    _ => anyhow::bail!("unsupported terminal command"),
                                };
                                if let LiveCommand::InputBatch(batch) = &mut action {
                                    let mut cost =
                                        batch[0].0.byte_len() + 32 * usize::from(batch[0].1);
                                    while batch.len() < 64 && cost <= tuty_protocol::MAX_INPUT {
                                        let Some(next) = commands.next_if(|next| {
                                            matches!(next,
                                                Command::Request(Request::Input {id:target,..})
                                                | Command::Wheel(target,..) if *target==id)
                                        }) else {
                                            break;
                                        };
                                        let item = match next {
                                            Command::Request(Request::Input { input, .. }) => {
                                                (input, 1)
                                            }
                                            Command::Wheel(_, input, n) => (input, n),
                                            _ => unreachable!(),
                                        };
                                        cost += item.0.byte_len() + 32 * usize::from(item.1);
                                        batch.push(item);
                                    }
                                }
                                attached
                                    .as_mut()
                                    .context("disconnected; input was not sent")?
                                    .channel(id)?
                                    .send(action)?;
                            }
                        }
                        Ok(())
                    })();
                    if let Err(e) = result {
                        out.publish(|u| {
                            if attached.is_none() {
                                u.connected = Some(false)
                            }
                            u.message = Some(format!("{e:#}"));
                        });
                    }
                }
            }
        });
        connection
    }
    pub fn send(&self, command: Command) -> Result<()> {
        #[cfg(test)]
        if let Some(tx) = &self.test {
            return tx
                .try_send(command)
                .map_err(|_| anyhow::anyhow!("test receiver closed"));
        }
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        // Preserve room for detach even when the child has stopped reading.
        let lifecycle = matches!(
            command,
            Command::Visibility(_) | Command::Reconnect | Command::Attach(_)
        );
        let before = pending.len();
        push_command(&mut pending, command);
        if pending.len() > if lifecycle { 272 } else { 256 } && pending.len() > before {
            pending.pop();
            anyhow::bail!("GUI input queue is full; input was not accepted")
        }
        match self.tx.try_send(()) {
            Ok(()) | Err(mpsc::TrySendError::Full(())) => Ok(()),
            Err(_) => anyhow::bail!("connection worker stopped"),
        }
    }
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
    if let (Some(Command::Scroll(last)), Command::Scroll(next)) = (commands.last_mut(), &command) {
        *last = *next;
        return;
    }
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
