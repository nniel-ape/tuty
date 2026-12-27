//! Layout IPC is independent of terminal rendering and never runs on the UI thread.
use super::close::PendingClose;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, SyncSender},
    },
    time::{Duration, Instant},
};
use tuty_client::{Client, RemoteError};
use tuty_protocol::{
    CommandList, Layout, LayoutAction, Request, Response, SessionId, SurfaceId, WorkspaceId,
};

pub(super) enum Command {
    Request {
        request: Request,
        navigation: Option<u64>,
    },
    Reconnect,
    PresentProject(bool),
}
#[derive(Clone)]
pub(super) enum ShellRestore {
    Failed(String),
    Replaced(SessionId),
}

#[derive(Default)]
pub(super) struct Update {
    pub layout: Option<Layout>,
    /// Confirmed by this window, recorded atomically with the resulting projection.
    pub closed_here: Vec<SurfaceId>,
    pub connected: Option<bool>,
    pub message: Option<String>,
    pub navigation: Option<u64>,
    pub commands: Option<CommandList>,
    pub confirm_close: Option<(PendingClose, Vec<SessionId>)>,
    pub restores: Option<HashMap<SurfaceId, ShellRestore>>,
}

pub(super) struct Connection {
    tx: SyncSender<Command>,
    pub update: Arc<Mutex<Update>>,
}
impl Connection {
    #[cfg(test)]
    pub(super) fn for_test() -> (Self, Receiver<Command>) {
        let (tx, rx) = mpsc::sync_channel(64);
        let update = Arc::new(Mutex::new(Update::default()));
        (Self { tx, update }, rx)
    }

    pub fn start(socket: PathBuf, cwd: PathBuf, present_project: bool) -> Self {
        let (tx, rx) = mpsc::sync_channel(64);
        let update = Arc::new(Mutex::new(Update::default()));
        let mut worker = Worker {
            present_project,
            socket,
            cwd,
            client: None,
            revision: None,
            activity_revision: None,
            commands_revision: None,
            next_commands_poll: Instant::now(),
            workspace: None,
            restores: HashMap::new(),
            bindings: HashMap::new(),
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
    present_project: bool,
    socket: PathBuf,
    cwd: PathBuf,
    client: Option<Client>,
    revision: Option<u64>,
    activity_revision: Option<u64>,
    commands_revision: Option<u64>,
    next_commands_poll: Instant,
    workspace: Option<WorkspaceId>,
    restores: HashMap<SurfaceId, ShellRestore>,
    bindings: HashMap<SurfaceId, SessionId>,
    update: Arc<Mutex<Update>>,
}
impl Worker {
    fn run(&mut self, rx: Receiver<Command>) {
        let initial = self.connect(true);
        self.report(initial, None);
        loop {
            let result = match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(Command::Reconnect) => self.connect(false),
                Ok(Command::PresentProject(visible)) => {
                    if visible && !self.present_project {
                        // The active tab may still be dormant. Recheck it on the next poll.
                        self.revision = None;
                    }
                    self.present_project = visible;
                    Ok(())
                }
                Ok(Command::Request {
                    request,
                    navigation,
                }) => {
                    let result = self.send(request);
                    self.report(result, navigation);
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
                Err(mpsc::RecvTimeoutError::Timeout)
                    if self.client.is_some() && Instant::now() >= self.next_commands_poll =>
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
            self.report(result, None);
        }
    }

    fn connect(&mut self, initial: bool) -> anyhow::Result<()> {
        self.client = None;
        self.revision = None;
        self.activity_revision = None;
        self.commands_revision = None;
        let mut client = Client::connect(&self.socket)?;
        let Response::Layout(mut layout) = client.request(Request::Tree {
            revision: None,
            activity_revision: None,
        })?
        else {
            anyhow::bail!("unexpected workspace response");
        };
        if layout.tree.workspaces.is_empty() && initial && self.present_project {
            let Response::Layout(created) =
                client.request(Request::Layout(LayoutAction::EnsureWorkspace {
                    root: self.cwd.clone(),
                }))?
            else {
                anyhow::bail!("workspace creation did not return a layout");
            };
            layout = created;
        }
        self.client = Some(client);
        self.workspace = None;
        self.restores
            .retain(|_, state| matches!(state, ShellRestore::Replaced(_)));
        let startup = self.prepare_layout(layout, vec![]);
        self.send(Request::Commands { revision: None })?;
        self.next_commands_poll = Instant::now() + Duration::from_secs(1);
        let mut update = self
            .update
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        update.connected = Some(true);
        update.message = Some(String::new());
        startup
    }

    fn send(&mut self, request: Request) -> anyhow::Result<()> {
        let polling = matches!(request, Request::Tree { .. } | Request::Commands { .. });
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("workspace disconnected"))?;
        let restoring = match &request {
            Request::Restore { surface } => Some(*surface),
            _ => None,
        };
        let closed = match &request {
            Request::CloseWorkspace {
                target: tuty_protocol::WorkspaceClose { targets, .. },
                ..
            }
            | Request::CloseSelectedTabs { targets, .. } => targets
                .iter()
                .flat_map(|t| t.bindings.iter().map(|(id, _)| *id))
                .collect(),
            Request::CloseRestorableTab { target, .. } => {
                target.bindings.iter().map(|(id, _)| *id).collect()
            }
            _ => vec![],
        };
        let mut response = match client.request(request) {
            Ok(response) => response,
            Err(error) => {
                if let Some(surface) = restoring
                    && error.downcast_ref::<RemoteError>().is_some()
                {
                    self.restores
                        .insert(surface, ShellRestore::Failed(error.to_string()));
                    self.update
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .restores = Some(self.restores.clone());
                }
                return Err(error);
            }
        };
        if restoring.is_some()
            && let Response::Launched(info) = &response
        {
            self.restores
                .insert(info.surface, ShellRestore::Replaced(info.session.id));
        }
        if matches!(response, Response::Launched(_)) {
            response = client.request(Request::Tree {
                revision: self.revision,
                activity_revision: self.activity_revision,
            })?;
        }
        match response {
            Response::Layout(layout) => self.prepare_layout(layout, closed)?,
            Response::RecentOpened {
                layout, failures, ..
            } => {
                self.prepare_layout(*layout, closed)?;
                if let Some((_, message)) = failures.first() {
                    anyhow::bail!("Reopened item. Could not start its terminal: {message}");
                }
            }
            Response::ConfirmSelectedTabs { targets, busy } => {
                self.update
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .confirm_close = Some((PendingClose::Selected(targets), busy));
            }
            Response::ConfirmClose { target, busy } => {
                self.update
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .confirm_close = Some((PendingClose::Single(target), busy));
            }
            Response::ConfirmWorkspaceClose { target, busy } => {
                self.update
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .confirm_close = Some((PendingClose::Workspace(target), busy));
            }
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

    fn prepare_layout(&mut self, mut layout: Layout, closed: Vec<SurfaceId>) -> anyhow::Result<()> {
        let result = self.prepare_shells(&mut layout);
        self.revision = if matches!(result, Ok(true)) {
            Some(layout.tree.revision)
        } else {
            None
        };
        self.activity_revision = Some(layout.activity_revision);
        self.bindings.retain(|id, _| layout.surface(*id).is_some());
        for surface in &layout.surfaces {
            if let Some(session) = surface.session
                && self
                    .bindings
                    .insert(surface.id, session)
                    .is_some_and(|previous| previous != session)
            {
                self.restores
                    .insert(surface.id, ShellRestore::Replaced(session));
            }
        }
        let mut update = self
            .update
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        update.layout = Some(layout);
        update.closed_here.extend(closed);
        update.restores = Some(self.restores.clone());
        result.map(|_| ())
    }

    /// A refresh after a launch can reveal a different tab selected by another client.
    /// Bound the work on a busy server and let the next unconditional poll continue.
    fn prepare_shells(&mut self, layout: &mut Layout) -> anyhow::Result<bool> {
        let client = self
            .client
            .as_mut()
            .expect("layout came from the workspace connection");
        // Layouts reference already bound sessions. Never launch a shell for
        // a background project just because it is selected in the service.
        if !self.present_project {
            return Ok(true);
        }
        for _ in 0..4 {
            let entered = self.workspace != layout.tree.active;
            self.workspace = layout.tree.active;
            if let Some(workspace) = layout
                .tree
                .active_workspace()
                .filter(|item| entered && item.tabs.is_empty())
            {
                client.request(Request::EnsureMainTab {
                    workspace: workspace.id,
                })?;
                *layout = read_tree(client)?;
                continue;
            }

            let missing: Vec<_> = layout
                .tree
                .active_workspace()
                .and_then(|item| item.visible_tab())
                .into_iter()
                .flat_map(|tab| tab.visible_surfaces())
                .filter(|&id| {
                    layout.surface(id).is_some_and(|surface| {
                        surface.extension.is_none() && surface.session.is_none()
                    })
                })
                .collect();
            self.restores.retain(|id, state| match state {
                ShellRestore::Failed(_) => missing.contains(id),
                ShellRestore::Replaced(session) => layout
                    .surface(*id)
                    .is_some_and(|surface| surface.session == Some(*session)),
            });

            let mut changed = false;
            for surface in missing {
                if self.restores.contains_key(&surface) {
                    continue;
                }
                let state = match client.request(Request::Restore { surface }) {
                    Ok(Response::Launched(info)) => {
                        changed = true;
                        ShellRestore::Replaced(info.session.id)
                    }
                    Ok(_) => anyhow::bail!("unexpected shell response"),
                    Err(error) if error.downcast_ref::<RemoteError>().is_some() => {
                        ShellRestore::Failed(error.to_string())
                    }
                    Err(error) => return Err(error),
                };
                self.restores.insert(surface, state);
            }
            if changed {
                *layout = read_tree(client)?;
                continue;
            }
            let Some(workspace) = layout
                .tree
                .active_workspace()
                .filter(|item| item.collapsed.is_none())
                .map(|item| item.id)
            else {
                return Ok(true);
            };
            // Save the disclosure before publishing the sidebar rows. The
            // owner checks that this visit is still current and the fold unset.
            let Response::Layout(visited) =
                client.request(Request::Layout(LayoutAction::RememberWorkspaceExpanded {
                    workspace,
                }))?
            else {
                anyhow::bail!("workspace visit did not return a layout");
            };
            *layout = visited;
        }
        Ok(false)
    }

    fn report(&mut self, result: anyhow::Result<()>, navigation: Option<u64>) {
        if result.is_ok() && navigation.is_none() {
            return;
        }
        let mut update = self
            .update
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        // The window must see a failed navigation and its error in the same drain.
        if navigation.is_some() {
            update.navigation = navigation;
        }
        if let Err(error) = result {
            if error.downcast_ref::<RemoteError>().is_none() || self.client.is_none() {
                self.client = None;
                update.connected = Some(false);
            }
            update.message = Some(format!("{error:#}"));
        }
    }
}

fn read_tree(client: &mut Client) -> anyhow::Result<Layout> {
    match client.request(Request::Tree {
        revision: None,
        activity_revision: None,
    })? {
        Response::Layout(layout) => Ok(layout),
        _ => anyhow::bail!("unexpected workspace response"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuty_protocol::ErrorCode;

    #[test]
    fn rejected_navigation_publishes_its_id_and_error_in_one_update() {
        let (connection, _) = Connection::for_test();
        let mut worker = Worker {
            present_project: false,
            socket: PathBuf::new(),
            cwd: PathBuf::new(),
            client: None,
            revision: None,
            activity_revision: None,
            commands_revision: None,
            next_commands_poll: Instant::now(),
            workspace: None,
            restores: HashMap::new(),
            bindings: HashMap::new(),
            update: connection.update.clone(),
        };
        let error = RemoteError {
            code: ErrorCode::InvalidRequest,
            message: "surface limit reached".into(),
        };

        worker.report(Err(error.into()), Some(1));

        let update = std::mem::take(&mut *connection.update.lock().unwrap());
        assert_eq!(update.navigation, Some(1));
        assert_eq!(
            update.message.as_deref(),
            Some("InvalidRequest: surface limit reached")
        );
        assert!(update.layout.is_none());
    }
}
