use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use serde::Serialize;
use std::{
    io::{self, Write},
    path::PathBuf,
    time::Duration,
};
use tuty_client::Client;
use tuty_protocol::{
    ActivityUpdate, Create, Input, Launch, Layout, LayoutAction, Placement, Request, Response,
    SessionId, Size, SurfaceId, TabId, Workspace, WorkspaceId,
};

#[derive(Parser)]
#[command(name = "tuty", version, about = "Persistent local terminals")]
struct Options {
    #[arg(long, global = true)]
    socket: Option<PathBuf>,
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Option<Operation>,
}

#[derive(Subcommand)]
enum Operation {
    Open {
        #[arg(long)]
        session: Option<SessionId>,
    },
    Tree,
    Workspace {
        #[command(subcommand)]
        command: WorkspaceOperation,
    },
    Tab {
        #[command(subcommand)]
        command: TabOperation,
    },
    Split {
        direction: Side,
        #[arg(long)]
        workspace: Option<WorkspaceId>,
        #[arg(long)]
        tab: Option<TabId>,
    },
    Terminal {
        #[command(subcommand)]
        command: TerminalOperation,
    },
    Overlay {
        mode: OverlayMode,
        #[arg(long)]
        workspace: Option<WorkspaceId>,
    },
    Session {
        #[command(subcommand)]
        command: SessionOperation,
    },
    Commands,
    Run {
        id: String,
        #[arg(long)]
        workspace: Option<WorkspaceId>,
    },
    ReloadConfig,
    Events {
        /// Replay events strictly after this sequence before following.
        #[arg(long)]
        after: Option<u64>,
        #[arg(long)]
        once: bool,
    },
}

#[derive(Subcommand)]
enum WorkspaceOperation {
    Create {
        root: PathBuf,
        #[arg(long)]
        name: Option<String>,
    },
    Select {
        id: WorkspaceId,
    },
    Rename {
        id: WorkspaceId,
        name: String,
    },
    Close {
        id: WorkspaceId,
    },
}
#[derive(Subcommand)]
enum TabOperation {
    New {
        #[arg(long)]
        workspace: Option<WorkspaceId>,
        #[arg(long)]
        name: Option<String>,
    },
    Select {
        id: TabId,
        #[arg(long)]
        workspace: Option<WorkspaceId>,
    },
    Rename {
        id: TabId,
        name: String,
    },
    Resize {
        id: TabId,
        ratio: u16,
    },
}
#[derive(Clone, Copy, ValueEnum)]
enum Side {
    Left,
    Right,
}
#[derive(Clone, Copy, ValueEnum)]
enum OverlayMode {
    Show,
    Hide,
    Toggle,
}
#[derive(Clone, Copy, ValueEnum)]
enum Destination {
    Tab,
    Overlay,
    Left,
    Right,
}
#[derive(Subcommand)]
enum TerminalOperation {
    /// Start a command line in a new terminal at the project root.
    Run {
        command: String,
        #[arg(long)]
        workspace: Option<WorkspaceId>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        overlay: bool,
    },
    Move {
        destination: Destination,
        #[arg(long)]
        surface: Option<SurfaceId>,
        #[arg(long)]
        tab: Option<TabId>,
    },
    Focus {
        #[arg(long)]
        surface: Option<SurfaceId>,
    },
    Close {
        #[arg(long)]
        surface: Option<SurfaceId>,
    },
    Restore {
        #[arg(long)]
        surface: Option<SurfaceId>,
    },
}
#[derive(Subcommand)]
enum SessionOperation {
    Create {
        #[arg(long)]
        cwd: Option<PathBuf>,
        #[arg(last = true)]
        command: Vec<String>,
    },
    List,
    Terminate {
        id: Option<SessionId>,
    },
    Text {
        id: Option<SessionId>,
        #[arg(long, default_value_t = 0)]
        scroll: usize,
    },
    /// Send text to one shell. Use --enter to submit a line.
    Type {
        text: String,
        #[arg(long)]
        id: Option<SessionId>,
        #[arg(long)]
        enter: bool,
        #[arg(long, conflicts_with = "enter")]
        paste: bool,
    },
    Status {
        text: Option<String>,
        #[arg(long)]
        id: Option<SessionId>,
    },
    Progress {
        percent: Option<u8>,
        #[arg(long)]
        id: Option<SessionId>,
    },
    Notify {
        text: Option<String>,
        #[arg(long)]
        id: Option<SessionId>,
    },
}

fn main() -> Result<()> {
    let options = Options::parse();
    let socket = options
        .socket
        .map_or_else(tuty_client::default_socket, Ok)?;
    let json = options.json;
    let command = options.command.unwrap_or(Operation::Open { session: None });
    if let Operation::Open { session } = command {
        return tuty_client::request_window(&socket, session);
    }
    let mut client = Client::connect(&socket).map_err(|error| {
        if tuty_client::app_absent(&error) {
            error.context("Tuty is not running. Open Tuty or run tuty open")
        } else {
            error
        }
    })?;
    match command {
        Operation::Open { .. } => unreachable!("open handled before connecting"),
        Operation::Tree => {
            let layout = tree(&mut client)?;
            if json {
                output_json(&layout)?;
            } else {
                display_tree(&layout);
            }
        }
        Operation::Workspace { command } => {
            let action = match command {
                WorkspaceOperation::Create { root, name } => LayoutAction::CreateWorkspace {
                    root: root.canonicalize().context("resolve workspace root")?,
                    name,
                },
                WorkspaceOperation::Select { id } => {
                    LayoutAction::ActivateWorkspace { workspace: id }
                }
                WorkspaceOperation::Rename {
                    id: workspace,
                    name,
                } => LayoutAction::RenameWorkspace { workspace, name },
                WorkspaceOperation::Close { id } => LayoutAction::CloseWorkspace { workspace: id },
            };
            let created = matches!(action, LayoutAction::CreateWorkspace { .. });
            let layout = change(&mut client, action)?;
            if created {
                let id = layout.tree.active.context("expected new workspace")?;
                if json {
                    output_json(&id)?;
                } else {
                    println!("{id}");
                }
            } else if json {
                output_json(&layout)?;
            }
        }
        Operation::Tab { command } => match command {
            TabOperation::New { workspace, name } => {
                let workspace = selected_workspace(&tree(&mut client)?, workspace)?.id;
                print_launch(
                    client.request(Request::Launch(Launch {
                        cwd: None,
                        workspace,
                        placement: Placement::Tab,
                        name,
                        program: None,
                        args: Vec::new(),
                    }))?,
                    json,
                )?;
            }
            other => {
                let action = match other {
                    TabOperation::Select { id: tab, workspace } => LayoutAction::ActivateTab {
                        workspace: selected_workspace(&tree(&mut client)?, workspace)?.id,
                        tab,
                    },
                    TabOperation::Rename { id: tab, name } => LayoutAction::RenameTab { tab, name },
                    TabOperation::Resize { id: tab, ratio } => LayoutAction::Resize { tab, ratio },
                    TabOperation::New { .. } => unreachable!(),
                };
                let layout = change(&mut client, action)?;
                if json {
                    output_json(&layout)?;
                }
            }
        },
        Operation::Split {
            direction,
            workspace,
            tab,
        } => {
            let layout = tree(&mut client)?;
            let workspace = selected_workspace(&layout, workspace)?;
            let tab = tab
                .or(workspace.active_tab)
                .context("open a main tab first")?;
            let placement = match direction {
                Side::Left => Placement::Left { tab },
                Side::Right => Placement::Right { tab },
            };
            print_launch(
                client.request(Request::Launch(Launch {
                    cwd: None,
                    workspace: workspace.id,
                    placement,
                    name: None,
                    program: None,
                    args: Vec::new(),
                }))?,
                json,
            )?;
        }
        Operation::Terminal { command } => terminal(&mut client, command, json)?,
        Operation::Overlay { mode, workspace } => {
            let workspace = selected_workspace(&tree(&mut client)?, workspace)?.id;
            let visible = match mode {
                OverlayMode::Show => Some(true),
                OverlayMode::Hide => Some(false),
                OverlayMode::Toggle => None,
            };
            let Response::Layout(layout) =
                client.request(Request::PresentOverlay { workspace, visible })?
            else {
                bail!("expected workspace layout");
            };
            if json {
                output_json(&layout)?;
            }
        }
        Operation::Session { command } => session(&mut client, command, json)?,
        Operation::Commands | Operation::ReloadConfig => {
            let request = if matches!(command, Operation::ReloadConfig) {
                Request::ReloadConfig
            } else {
                Request::Commands { revision: None }
            };
            let Response::Commands(commands) = client.request(request)? else {
                bail!("expected user commands");
            };
            if json {
                output_json(&commands)?;
            } else {
                for command in commands.commands {
                    println!(
                        "{}  {}  {}",
                        command.id,
                        command.title,
                        command.shortcut.as_deref().unwrap_or("")
                    );
                }
            }
            if let Some(error) = commands.error {
                bail!("{error}");
            }
        }
        Operation::Run { id, workspace } => {
            let workspace = selected_workspace(&tree(&mut client)?, workspace)?.id;
            print_launch(client.request(Request::RunCommand { workspace, id })?, json)?;
        }
        Operation::Events { after, once } => events(&mut client, after, once, json)?,
    }
    Ok(())
}

fn session(client: &mut Client, action: SessionOperation, json: bool) -> Result<()> {
    match action {
        SessionOperation::Create { cwd, command } => {
            let cwd = cwd
                .map_or_else(std::env::current_dir, Ok)?
                .canonicalize()
                .context("resolve working directory")?;
            let create = Create {
                cwd,
                program: command.first().cloned(),
                args: command.into_iter().skip(1).collect(),
                size: Size::default(),
            };
            let Response::Created(info) = client.request(Request::Create(create))? else {
                bail!("expected created session");
            };
            if json {
                output_json(&info)?;
            } else {
                println!("{}", info.id);
            }
        }
        SessionOperation::List => {
            let Response::Sessions(items) = client.request(Request::List)? else {
                bail!("expected sessions");
            };
            if json {
                output_json(&items)?;
            } else {
                for session in items {
                    println!(
                        "{}  pid={}  {:?}  {}  {}",
                        session.id,
                        session.pid,
                        session.status,
                        session.cwd.display(),
                        session.title
                    );
                }
            }
        }
        SessionOperation::Terminate { id } => {
            client.request(Request::Terminate {
                id: session_id(id)?,
            })?;
        }
        SessionOperation::Text { id, scroll } => {
            let Response::Text(text) = client.request(Request::SessionText {
                id: session_id(id)?,
                scroll_offset: scroll,
            })?
            else {
                bail!("expected terminal text");
            };
            if json {
                output_json(&text)?;
            } else {
                println!("{text}");
            }
        }
        SessionOperation::Type {
            mut text,
            id,
            enter,
            paste,
        } => {
            if enter {
                text.push('\r');
            }
            let input = if paste {
                Input::Paste(text)
            } else {
                Input::Text(text)
            };
            client.request(Request::SessionInput {
                id: session_id(id)?,
                input,
            })?;
        }
        SessionOperation::Status { text, id } => {
            client.request(Request::Activity {
                id: session_id(id)?,
                update: ActivityUpdate::Status { text },
            })?;
        }
        SessionOperation::Notify { text, id } => {
            client.request(Request::Activity {
                id: session_id(id)?,
                update: ActivityUpdate::Notification { text },
            })?;
        }
        SessionOperation::Progress { percent, id } => {
            client.request(Request::Activity {
                id: session_id(id)?,
                update: ActivityUpdate::Progress { percent },
            })?;
        }
    }
    Ok(())
}

fn terminal(client: &mut Client, command: TerminalOperation, json: bool) -> Result<()> {
    let action = match command {
        TerminalOperation::Run {
            command,
            workspace,
            name,
            overlay,
        } => {
            let workspace = selected_workspace(&tree(client)?, workspace)?.id;
            return print_launch(
                client.request(Request::Launch(Launch {
                    cwd: None,
                    workspace,
                    name,
                    placement: if overlay {
                        Placement::Overlay
                    } else {
                        Placement::Tab
                    },
                    program: Some("/bin/sh".into()),
                    args: vec!["-c".into(), command],
                }))?,
                json,
            );
        }
        TerminalOperation::Restore { surface } => {
            return print_launch(
                client.request(Request::Restore {
                    surface: surface_id(surface)?,
                })?,
                json,
            );
        }
        TerminalOperation::Focus { surface } => LayoutAction::Focus {
            surface: surface_id(surface)?,
        },
        TerminalOperation::Close { surface } => LayoutAction::Close {
            surface: surface_id(surface)?,
        },
        TerminalOperation::Move {
            destination,
            surface,
            tab,
        } => {
            let surface = surface_id(surface)?;
            let placement = match destination {
                Destination::Tab => Placement::Tab,
                Destination::Overlay => Placement::Overlay,
                side => {
                    let layout = tree(client)?;
                    let workspace = layout
                        .tree
                        .workspaces
                        .iter()
                        .find(|workspace| {
                            workspace
                                .tabs()
                                .any(|tab| tab.surfaces().any(|id| id == surface))
                        })
                        .context("unknown surface")?;
                    let tab = tab.or(workspace.active_tab).context("no main tab")?;
                    if matches!(side, Destination::Left) {
                        Placement::Left { tab }
                    } else {
                        Placement::Right { tab }
                    }
                }
            };
            LayoutAction::Move { surface, placement }
        }
    };
    let layout = change(client, action)?;
    if json {
        output_json(&layout)?;
    }
    Ok(())
}

fn events(client: &mut Client, mut after: Option<u64>, once: bool, json: bool) -> Result<()> {
    loop {
        let Response::EventBatch(batch) = client.request(Request::Events { after })? else {
            bail!("expected event batch");
        };
        if once {
            if json {
                output_json(&batch)?;
            } else {
                for event in batch.events {
                    println!("{}  {:?}  {:?}", event.sequence, event.target, event.kind);
                }
            }
            return Ok(());
        }
        if batch.missed {
            eprintln!("event history gap; refresh the workspace tree");
        }
        for event in batch.events {
            if json {
                output_json(&event)?;
            } else {
                println!("{}  {:?}  {:?}", event.sequence, event.target, event.kind);
            }
        }
        io::stdout().flush()?;
        after = Some(batch.cursor);
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn tree(client: &mut Client) -> Result<Layout> {
    let Response::Layout(layout) = client.request(Request::Tree {
        revision: None,
        activity_revision: None,
    })?
    else {
        bail!("expected workspace layout");
    };
    Ok(layout)
}
fn selected_workspace(layout: &Layout, explicit: Option<WorkspaceId>) -> Result<&Workspace> {
    let id = match explicit {
        Some(id) => id,
        None => environment_id("TUTY_WORKSPACE_ID")?
            .or(layout.tree.active)
            .context("create a workspace first")?,
    };
    layout.tree.workspace(id).context("unknown workspace")
}
fn environment_id<T: std::str::FromStr>(key: &str) -> Result<Option<T>>
where
    T::Err: std::error::Error + Send + Sync + 'static,
{
    match std::env::var(key) {
        Ok(value) => value
            .parse()
            .with_context(|| format!("invalid {key}"))
            .map(Some),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(error) => Err(error).with_context(|| format!("invalid {key}")),
    }
}
fn session_id(id: Option<SessionId>) -> Result<SessionId> {
    id.map_or_else(
        || environment_id("TUTY_SESSION_ID")?.context("specify a session ID"),
        Ok,
    )
}
fn surface_id(id: Option<SurfaceId>) -> Result<SurfaceId> {
    id.map_or_else(
        || {
            environment_id("TUTY_SURFACE_ID")?
                .context("specify --surface or run inside a workspace terminal")
        },
        Ok,
    )
}
fn change(client: &mut Client, action: LayoutAction) -> Result<Layout> {
    let Response::Layout(layout) = client.request(Request::Layout(action))? else {
        bail!("expected workspace layout");
    };
    Ok(layout)
}
fn print_launch(response: Response, json: bool) -> Result<()> {
    let Response::Launched(info) = response else {
        bail!("expected launched terminal");
    };
    if json {
        output_json(&info)
    } else {
        println!("{}", info.session.id);
        Ok(())
    }
}
fn output_json(value: &impl Serialize) -> Result<()> {
    println!("{}", serde_json::to_string(value)?);
    Ok(())
}
fn display_tree(layout: &Layout) {
    for workspace in &layout.tree.workspaces {
        let active = if layout.tree.active == Some(workspace.id) {
            "*"
        } else {
            " "
        };
        println!(
            "{active} {}  {}  {}",
            workspace.id,
            workspace.name,
            workspace.root.display()
        );
        for tab in workspace.tabs() {
            let group = if workspace.overlay.iter().any(|item| item.id == tab.id) {
                "overlay"
            } else {
                "tab"
            };
            println!("    {group}  {}  {}", tab.id, tab.name);
            for surface in tab.surfaces().filter_map(|id| layout.surface(id)) {
                let session = match (&surface.extension, surface.session) {
                    (Some(extension), _) => extension.title.clone(),
                    (_, Some(id)) => id.to_string(),
                    _ => "restorable".into(),
                };
                println!(
                    "        {}  {}  {}",
                    surface.id,
                    session,
                    surface.directory.display()
                );
            }
        }
    }
}
