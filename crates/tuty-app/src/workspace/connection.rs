//! Layout IPC is independent of terminal rendering and never runs on the UI thread.
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, SyncSender},
    },
    time::{Duration, Instant},
};
use tuty_client::{Client, RemoteError};
use tuty_protocol::{CommandList, Layout, LayoutAction, Request, Response};

pub(super) enum Command {
    Request {
        request: Request,
        navigation: Option<u64>,
    },
    Reconnect,
}
#[derive(Default)]
pub(super) struct Update {
    pub layout: Option<Layout>,
    pub connected: Option<bool>,
    pub message: Option<String>,
    pub navigation: Option<u64>,
    pub commands: Option<CommandList>,
}

pub(super) struct Connection {
    tx: SyncSender<Command>,
    pub update: Arc<Mutex<Update>>,
}
impl Connection {
    pub fn start(socket: PathBuf, cwd: PathBuf) -> Self {
        let (tx, rx) = mpsc::sync_channel(64);
        let update = Arc::new(Mutex::new(Update::default()));
        let mut worker = Worker {
            socket,
            cwd,
            client: None,
            revision: None,
            activity_revision: None,
            commands_revision: None,
            next_commands_poll: Instant::now(),
            update: update.clone(),
        };
        std::thread::spawn(move || worker.run(rx));
        Self { tx, update }
    }

    pub fn send(&self, command: Command) -> anyhow::Result<()> {
        self.tx.try_send(command).map_err(|error| {
            anyhow::anyhow!(match error {
                mpsc::TrySendError::Full(_) => "workspace command queue is full",
                mpsc::TrySendError::Disconnected(_) => "workspace worker stopped",
            })
        })
    }
}

struct Worker {
    socket: PathBuf,
    cwd: PathBuf,
    client: Option<Client>,
    revision: Option<u64>,
    activity_revision: Option<u64>,
    commands_revision: Option<u64>,
    next_commands_poll: Instant,
    update: Arc<Mutex<Update>>,
}
impl Worker {
    fn run(&mut self, rx: Receiver<Command>) {
        let initial = self.connect(true);
        self.report(initial);
        loop {
            let result = match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(Command::Reconnect) => self.connect(false),
                Ok(Command::Request {
                    request,
                    navigation,
                }) => {
                    let result = self.send(request);
                    if navigation.is_some() {
                        self.update
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                            .navigation = navigation;
                    }
                    result
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
                Err(mpsc::RecvTimeoutError::Timeout)
                    if self.client.as_ref().is_some_and(|client| client.commands)
                        && Instant::now() >= self.next_commands_poll =>
                {
                    self.next_commands_poll = Instant::now() + Duration::from_secs(1);
                    self.send(Request::Commands {
                        revision: self.commands_revision,
                    })
                }
                Err(mpsc::RecvTimeoutError::Timeout) if self.client.is_some() => {
                    self.send(Request::Tree {
                        revision: self.revision,
                        activity_revision: self.activity_revision,
                    })
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
            };
            self.report(result);
        }
    }

    fn connect(&mut self, initial: bool) -> anyhow::Result<()> {
        self.client = None;
        self.revision = None;
        self.activity_revision = None;
        self.commands_revision = None;
        let mut client = Client::connect_or_start(&self.socket)?;
        client.request(Request::GuiPresence)?;
        let Response::Layout(mut layout) = client.request(Request::Tree {
            revision: None,
            activity_revision: None,
        })?
        else {
            anyhow::bail!("unexpected workspace response");
        };
        if layout.tree.workspaces.is_empty() && initial {
            let Response::Layout(created) =
                client.request(Request::Layout(LayoutAction::EnsureWorkspace {
                    root: self.cwd.clone(),
                }))?
            else {
                anyhow::bail!("workspace creation did not return a layout");
            };
            layout = created;
        }
        let supports_commands = client.commands;
        self.client = Some(client);
        self.publish(layout);
        if supports_commands {
            self.send(Request::Commands { revision: None })?;
        } else {
            self.update
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .commands = Some(CommandList::default());
        }
        self.next_commands_poll = Instant::now() + Duration::from_secs(1);
        let mut update = self
            .update
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        update.connected = Some(true);
        update.message = Some(String::new());
        Ok(())
    }

    fn send(&mut self, request: Request) -> anyhow::Result<()> {
        let polling = matches!(request, Request::Tree { .. } | Request::Commands { .. });
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("workspace disconnected"))?;
        let mut response = client.request(request)?;
        if matches!(response, Response::Launched(_)) {
            response = client.request(Request::Tree {
                revision: self.revision,
                activity_revision: self.activity_revision,
            })?;
        }
        match response {
            Response::Layout(layout) => self.publish(layout),
            Response::Commands(commands) => {
                self.commands_revision = Some(commands.revision);
                self.update
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .commands = Some(commands);
            }
            _ => {}
        }
        if !polling {
            self.update
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .message = Some(String::new());
        }
        Ok(())
    }

    fn publish(&mut self, layout: Layout) {
        self.revision = Some(layout.tree.revision);
        self.activity_revision = Some(layout.activity_revision);
        self.update
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .layout = Some(layout);
    }

    fn report(&mut self, result: anyhow::Result<()>) {
        if let Err(error) = result {
            let mut update = self
                .update
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if error.downcast_ref::<RemoteError>().is_none() || self.client.is_none() {
                self.client = None;
                update.connected = Some(false);
            }
            update.message = Some(format!("{error:#}"));
        }
    }
}
