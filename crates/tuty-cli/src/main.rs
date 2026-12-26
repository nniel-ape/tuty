mod agent;
mod automation;
mod session;
use anyhow::{Context, Result, bail};
use automation::{EventOptions, HookOperation, MessageOperation};
use clap::{Parser, Subcommand, ValueEnum};
use serde::Serialize;
use session::{QuickOperation, RecentOperation, SessionOperation};
use std::{path::PathBuf, time::Duration};
use tuty_client::Client;
use tuty_protocol::{
    Launch, Layout, LayoutAction, Navigate, Order, Placement, Request, Response, SessionId,
    SurfaceId, SurfaceTarget, TabId, Workspace, WorkspaceId,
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
    Sidebar {
        #[command(subcommand)]
        command: SidebarOperation,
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
    Surface {
        #[command(subcommand)]
        command: SurfaceOperation,
    },
    Session {
        #[command(subcommand)]
        command: SessionOperation,
    },
    Quick {
        #[command(subcommand)]
        command: QuickOperation,
    },
    Recent {
        #[command(subcommand)]
        command: RecentOperation,
    },
    Msg {
        #[command(subcommand)]
        command: MessageOperation,
    },
    Agent {
        #[command(subcommand)]
        command: agent::Operation,
    },
    Commands,
    Run {
        id: String,
        #[arg(long)]
        workspace: Option<WorkspaceId>,
    },
    ReloadConfig,
    Events(EventOptions),
    Hooks {
        #[command(subcommand)]
        command: HookOperation,
    },
}

#[derive(Subcommand)]
enum WorkspaceOperation {
    #[command(visible_alias = "new")]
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
    Go {
        #[arg(long, value_enum)]
        to: WorkspaceDirection,
    },
    Move {
        #[arg(long)]
        target: Option<WorkspaceId>,
        #[arg(long, value_enum)]
        to: Reorder,
    },
    Collapse {
        #[arg(long)]
        target: Option<WorkspaceId>,
    },
    Expand {
        #[arg(long)]
        target: Option<WorkspaceId>,
    },
    #[command(visible_alias = "delete")]
    Close {
        id: WorkspaceId,
    },
}
#[derive(Subcommand)]
enum SidebarOperation {
    Collapse,
    Expand,
}

#[derive(Clone, Copy, ValueEnum)]
enum WorkspaceDirection {
    Next,
    #[value(name = "prev", alias = "previous")]
    Previous,
}

#[derive(Subcommand)]
enum SurfaceOperation {
    /// Read the zero-based cursor column of an existing terminal surface.
    Cursor {
        /// A surface ID, active, or quick. With --pane-id, use a session ID or active.
        #[arg(long, default_value = "active")]
        target: String,
        #[arg(long)]
        pane_id: Option<SurfaceId>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Reorder {
    Up,
    Down,
    Top,
    Bottom,
}

impl From<Reorder> for Order {
    fn from(order: Reorder) -> Self {
        match order {
            Reorder::Up => Self::Up,
            Reorder::Down => Self::Down,
            Reorder::Top => Self::Top,
            Reorder::Bottom => Self::Bottom,
        }
    }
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
enum Destination {
    Tab,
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
fn main() -> Result<()> {
    let options = Options::parse();
    let socket = if options.socket.is_none()
        && matches!(
            options.command,
            Some(Operation::Session {
                command: SessionOperation::Current
            })
        )
        && std::env::var_os("CODEX_THREAD_ID").is_some()
        && std::env::var_os("TUTY_SOCKET").is_some_and(|path| !std::path::Path::new(&path).exists())
    {
        tuty_client::standard_socket()?
    } else {
        options
            .socket
            .map_or_else(tuty_client::default_socket, Ok)?
    };
    let json = options.json;
    let command = match options.command.unwrap_or(Operation::Open { session: None }) {
        Operation::Agent { command } => return agent::run(command, &socket),
        command => command,
    };
    if let Operation::Open { session } = command {
        return tuty_client::request_window(&socket, session);
    }
    let timeout = match &command {
        Operation::Msg {
            command: MessageOperation::Read { timeout, .. },
        }
        | Operation::Session {
            command: SessionOperation::Wait { timeout, .. },
        } => *timeout,
        _ => None,
    };
    if let Some(seconds) = timeout {
        if seconds == 0 {
            std::process::exit(124);
        }
        // Bound connection and handshake time as well as polling. The server
        // may already have applied an acknowledgement when this timer fires.
        std::thread::Builder::new()
            .name("tuty-command-deadline".into())
            .spawn(move || {
                std::thread::sleep(Duration::from_secs(u64::from(seconds)));
                std::process::exit(124);
            })?;
    }
    let mut client = Client::connect(&socket).map_err(|error| {
        if tuty_client::app_absent(&error) {
            error.context("Tuty is not running. Open Tuty or run tuty open")
        } else {
            error
        }
    })?;
    match command {
        Operation::Agent { .. } => unreachable!("agent handled before connecting"),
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
            let collapsed = matches!(command, WorkspaceOperation::Collapse { .. });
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
                WorkspaceOperation::Go { to } => LayoutAction::NavigateWorkspaces {
                    direction: match to {
                        WorkspaceDirection::Next => Navigate::Next,
                        WorkspaceDirection::Previous => Navigate::Previous,
                    },
                },
                WorkspaceOperation::Move { target, to } => LayoutAction::MoveWorkspace {
                    workspace: target,
                    order: to.into(),
                },
                WorkspaceOperation::Collapse { target } | WorkspaceOperation::Expand { target } => {
                    let workspace = selected_workspace(&tree(&mut client)?, target)?.id;
                    change(
                        &mut client,
                        LayoutAction::SetWorkspaceCollapsed {
                            workspace,
                            collapsed,
                        },
                    )?;
                    if json {
                        output_json(&workspace)?;
                    } else {
                        println!("{workspace}");
                    }
                    return Ok(());
                }
                WorkspaceOperation::Close { id } => LayoutAction::CloseWorkspace { workspace: id },
            };
            let print_id = matches!(
                action,
                LayoutAction::CreateWorkspace { .. } | LayoutAction::NavigateWorkspaces { .. }
            );
            let layout = change(&mut client, action)?;
            if print_id {
                let id = layout.tree.active.context("expected selected workspace")?;
                if json {
                    output_json(&id)?;
                } else {
                    println!("{id}");
                }
            } else if json {
                output_json(&layout)?;
            }
        }
        Operation::Sidebar { command } => {
            let collapsed = matches!(command, SidebarOperation::Collapse);
            let layout = change(&mut client, LayoutAction::SetSidebarCollapsed { collapsed })?;
            if json {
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
        Operation::Quick { command } => session::quick(&mut client, command, json)?,
        Operation::Surface {
            command: SurfaceOperation::Cursor { target, pane_id },
        } => {
            let target = match (target.as_str(), pane_id) {
                ("active", None) => SurfaceTarget::Active,
                ("quick", None) => SurfaceTarget::Quick,
                (id, None) => SurfaceTarget::Id {
                    id: id.parse().context("expected a surface ID")?,
                },
                (id, Some(pane)) => SurfaceTarget::Pane {
                    session: if id == "active" {
                        None
                    } else {
                        Some(id.parse().context("expected a session ID with --pane-id")?)
                    },
                    id: pane,
                },
            };
            let Response::SurfaceCursor { id, column } =
                client.request(Request::SurfaceCursor { target })?
            else {
                bail!("expected a surface cursor");
            };
            if json {
                output_json(&serde_json::json!({"id": id, "cursor": {"column": column}}))?;
            } else {
                println!("{column}");
            }
        }
        Operation::Session { command } => session::run(&mut client, command, json)?,
        Operation::Recent { command } => session::recent(&mut client, command, json)?,
        Operation::Msg { command } => automation::messages(&mut client, &socket, command, json)?,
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
        Operation::Events(options) => automation::events(&mut client, options, json)?,
        Operation::Hooks { command } => automation::hooks(&mut client, command, json)?,
    }
    Ok(())
}

fn terminal(client: &mut Client, command: TerminalOperation, json: bool) -> Result<()> {
    let action = match command {
        TerminalOperation::Run {
            command,
            workspace,
            name,
        } => {
            let workspace = selected_workspace(&tree(client)?, workspace)?.id;
            return print_launch(
                client.request(Request::Launch(Launch {
                    cwd: None,
                    workspace,
                    name,
                    placement: Placement::Tab,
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
            println!("    tab  {}  {}", tab.id, tab.name);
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
