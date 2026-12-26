use super::{
    Reorder, automation, change, environment_id, output_json, print_launch, session_id, tree,
};
use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand, ValueEnum};
use std::{
    io::{self, Read},
    num::NonZeroUsize,
    path::PathBuf,
    process::{Command, Stdio},
};
use tuty_client::Client;
use tuty_protocol::{
    ActivityUpdate, AuxiliaryKey, Create, Input, Layout, LayoutAction, MAX_INPUT, Navigate, NewTab,
    NewTabPlacement, Pane, Request, Response, SessionId, Size, SplitAxis, SplitMode, Tab,
    TabControl, TabMove, UndoId, WorkspaceId,
};

#[derive(Args)]
pub(super) struct TextRange {
    /// Read the viewport and all retained scrollback.
    #[arg(long, conflicts_with = "lines")]
    all: bool,
    /// Read the last N content lines, including scrollback.
    #[arg(long)]
    lines: Option<NonZeroUsize>,
}

#[derive(Args)]
pub(super) struct TypeText {
    #[arg(required_unless_present = "stdin", conflicts_with = "stdin")]
    text: Option<String>,
    /// Read text from standard input as UTF-8.
    #[arg(long)]
    stdin: bool,
    /// Submit the input with Enter.
    #[arg(long)]
    enter: bool,
}

impl TypeText {
    fn read(self) -> Result<String> {
        let mut text = self.text.unwrap_or_default();
        if self.stdin {
            io::stdin()
                .take((MAX_INPUT + 1) as u64)
                .read_to_string(&mut text)?;
        }
        if self.enter {
            text.push('\r');
        }
        anyhow::ensure!(
            text.len() <= MAX_INPUT,
            "text exceeds the terminal input limit"
        );
        Ok(text)
    }
}

#[derive(Subcommand)]
pub(super) enum QuickOperation {
    /// Read text from the Quick Terminal, even when hidden.
    Text(TextRange),
    /// Send text to the Quick Terminal, even when hidden.
    Type(TypeText),
}

#[derive(Clone, Copy, ValueEnum)]
pub(super) enum PaneChoice {
    #[value(alias = "primary", alias = "top")]
    Left,
    #[value(alias = "split", alias = "bottom")]
    Right,
    Other,
}

#[derive(Clone, Copy, ValueEnum)]
pub(super) enum SplitDirection {
    Vertical,
    Horizontal,
}

#[derive(Clone, Copy, ValueEnum)]
pub(super) enum Visibility {
    On,
    Off,
    Toggle,
}

#[derive(Subcommand)]
pub(super) enum SplitOperation {
    /// Start a program on the right, retaining focus on the current session.
    Launch {
        #[arg(long)]
        target: Option<SessionId>,
        #[arg(last=true, required=true, num_args=1..)]
        command: Vec<String>,
    },
    Visibility {
        #[arg(value_enum, default_value = "toggle")]
        mode: Visibility,
        #[arg(long, value_enum)]
        axis: Option<SplitDirection>,
        #[arg(long)]
        target: Option<SessionId>,
    },
    Close {
        #[arg(long)]
        target: Option<SessionId>,
        /// Allow closing the split even if its process is busy.
        #[arg(long)]
        force: bool,
    },
}

#[derive(Subcommand)]
pub(super) enum SessionOperation {
    /// Identify this terminal, resolving Codex conversations experimentally.
    Current,
    Create {
        #[arg(long)]
        cwd: Option<PathBuf>,
        #[arg(last = true)]
        command: Vec<String>,
    },
    List,
    /// Launch a terminal in a new tab.
    #[command(group(clap::ArgGroup::new("tab_placement").args(["workspace", "before", "after"])))]
    New {
        #[arg(long)]
        workspace: Option<WorkspaceId>,
        /// Insert before a session ID or the active tab.
        #[arg(long)]
        before: Option<String>,
        /// Insert after a session ID or the active tab.
        #[arg(long)]
        after: Option<String>,
        /// Leave the current tab and focused pane selected.
        #[arg(long)]
        no_select: bool,
        #[arg(long)]
        cwd: Option<PathBuf>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, conflicts_with = "argv")]
        command: Option<String>,
        #[arg(last = true)]
        argv: Vec<String>,
    },
    /// Open a fresh shell beside the source tab, using its focused terminal's directory.
    Duplicate {
        #[arg(long)]
        target: Option<String>,
    },
    /// Close one or more whole terminal tabs and stop their sessions.
    Close {
        #[arg(long)]
        target: Vec<String>,
        /// Stop jobs even when a terminal is busy.
        #[arg(long)]
        force: bool,
        /// Keep the sessions running briefly so the close can be undone.
        #[arg(long)]
        undoable: bool,
    },
    /// Reopen a group of tabs within its close grace period.
    Undo {
        #[arg(long)]
        target: UndoId,
    },
    Select {
        #[arg(long)]
        target: Option<SessionId>,
    },
    Go {
        /// Select next, prev, first, last or a one-based tab position.
        #[arg(long)]
        to: String,
    },
    #[command(group(clap::ArgGroup::new("destination").required(true).args(["workspace", "before", "after", "to"])))]
    Move {
        workspace: Option<WorkspaceId>,
        #[arg(long)]
        target: Vec<SessionId>,
        #[arg(long)]
        before: Option<SessionId>,
        #[arg(long)]
        after: Option<SessionId>,
        #[arg(long, value_enum)]
        to: Option<Reorder>,
    },
    Focus {
        #[arg(value_enum, default_value = "other")]
        pane: PaneChoice,
        #[arg(long)]
        target: Option<SessionId>,
    },
    Swap {
        #[arg(long)]
        target: Option<SessionId>,
    },
    Split {
        #[command(subcommand)]
        command: SplitOperation,
    },
    Rename {
        name: String,
        #[arg(long)]
        target: Option<SessionId>,
    },
    /// Set or clear the purpose shown for a workspace tab.
    #[command(group(clap::ArgGroup::new("value").required(true).args(["text", "clear"])))]
    Context {
        text: Option<String>,
        #[arg(long)]
        clear: bool,
        #[arg(long)]
        target: Option<SessionId>,
    },
    /// Dismiss a terminal's notification without selecting its tab.
    Seen {
        #[arg(long)]
        target: Option<SessionId>,
    },
    #[command(group(clap::ArgGroup::new("ratio").required(true).args(["split_ratio", "grow_left", "grow_right"])))]
    Resize {
        #[arg(long)]
        split_ratio: Option<f64>,
        #[arg(
            long,
            alias = "grow-primary",
            alias = "grow-top",
            allow_negative_numbers = true
        )]
        grow_left: Option<f64>,
        #[arg(
            long,
            alias = "grow-split",
            alias = "grow-bottom",
            allow_negative_numbers = true
        )]
        grow_right: Option<f64>,
        #[arg(long)]
        target: Option<SessionId>,
    },
    /// Reveal the focused pane's working directory in Finder.
    Reveal {
        #[arg(long)]
        target: Option<SessionId>,
    },
    /// Paste text from stdin or from the local clipboard.
    Paste {
        #[arg(long)]
        stdin: bool,
        #[arg(long, alias = "id")]
        target: Option<SessionId>,
    },
    /// Wait for an activity status or for the session process to exit.
    #[command(group(clap::ArgGroup::new("condition").required(true).args(["until", "exit"])))]
    Wait {
        #[arg(long)]
        id: Option<SessionId>,
        #[arg(long)]
        until: Vec<String>,
        #[arg(long)]
        exit: bool,
        #[arg(long)]
        timeout: Option<u32>,
    },
    Terminate {
        id: Option<SessionId>,
    },
    Text {
        id: Option<SessionId>,
        #[arg(long, default_value_t = 0, conflicts_with_all = ["all", "lines"])]
        scroll: usize,
        #[command(flatten)]
        range: TextRange,
    },
    /// Send text to one shell. Use --enter to submit a line.
    Type {
        #[command(flatten)]
        text: TypeText,
        #[arg(long)]
        id: Option<SessionId>,
        #[arg(long, conflicts_with = "enter")]
        paste: bool,
    },
    AgentStatus {
        #[arg(value_parser=["idle","working","waiting","completed","failed"])]
        state: String,
        #[arg(long)]
        id: Option<SessionId>,
    },
    Status {
        text: Option<String>,
        #[arg(long)]
        id: Option<SessionId>,
    },
    Progress {
        /// Percentage, pause [PERCENT], error [PERCENT], indeterminate or clear. Omit to clear.
        value: Option<String>,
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

#[derive(Subcommand)]
pub(super) enum RecentOperation {
    /// List recently closed tabs and workspaces, newest first.
    List,
    /// Reopen the most recent item or select one by ID or unique prefix.
    Open { target: Option<String> },
    /// Clear the recently closed list.
    Clear,
}

pub(super) fn recent(client: &mut Client, action: RecentOperation, json: bool) -> Result<()> {
    match action {
        RecentOperation::List => {
            let Response::Recent(items) = client.request(Request::ListRecent)? else {
                bail!("expected recently closed items");
            };
            if json {
                output_json(&items)?;
            } else {
                for item in items {
                    println!("{}  {}  {}", item.id, item.title, item.subtitle);
                }
            }
        }
        RecentOperation::Open { target } => {
            let Response::RecentOpened {
                item,
                layout,
                failures,
            } = client.request(Request::OpenRecent { target })?
            else {
                bail!("expected a reopened item");
            };
            if json {
                output_json(&serde_json::json!({
                    "item": item, "layout": layout, "complete": failures.is_empty(), "failures": failures
                }))?;
            }
            if let Some((id, message)) = failures.first() {
                bail!(
                    "Reopened {}. Terminal {id} could not start: {message}",
                    item.title
                );
            }
            if !json {
                println!("{}", item.workspace);
            }
        }
        RecentOperation::Clear => {
            client.request(Request::ClearRecent)?;
            if json {
                output_json(&true)?;
            } else {
                println!("ok");
            }
        }
    }
    Ok(())
}

pub(super) fn run(client: &mut Client, action: SessionOperation, json: bool) -> Result<()> {
    match action {
        SessionOperation::Context { text, target, .. } => {
            output_layout(control(client, target, TabControl::Context { text })?, json)?;
        }
        SessionOperation::Seen { target } => {
            let id = match tab_target(target)? {
                Some(id) => id,
                None => {
                    let layout = tree(client)?;
                    let tab = target_tab(&layout, None)?;
                    layout
                        .surface(tab.focus)
                        .and_then(|surface| surface.session)
                        .context("the focused pane has no terminal session")?
                }
            };
            client.request(Request::Activity {
                id,
                update: ActivityUpdate::Notification { text: None },
            })?;
        }
        SessionOperation::Current => {
            let thread = environment_id("CODEX_THREAD_ID")?;
            let session = if thread.is_none() {
                Some(session_id(None)?)
            } else {
                None
            };
            let Response::CurrentSession {
                session_id,
                workspace_id,
                surface_id,
                tab_id,
            } = client.request(Request::CurrentSession { thread, session })?
            else {
                bail!("unexpected session response")
            };
            if json {
                output_json(&serde_json::json!({
                    "session_id": session_id,
                    "workspace_id": workspace_id,
                    "surface_id": surface_id,
                    "tab_id": tab_id,
                    "source": if thread.is_some() { "codex_thread" } else { "environment" }
                }))?
            } else {
                println!("{session_id}")
            }
        }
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
        SessionOperation::New {
            workspace,
            before,
            after,
            no_select,
            cwd,
            name,
            command,
            argv,
        } => {
            let placement = match (before, after) {
                (Some(anchor), _) => NewTabPlacement::Before {
                    session: session_selector(&anchor)?,
                },
                (_, Some(anchor)) => NewTabPlacement::After {
                    session: session_selector(&anchor)?,
                },
                _ => NewTabPlacement::Workspace {
                    workspace: match workspace {
                        Some(id) => Some(id),
                        None => environment_id("TUTY_WORKSPACE_ID")?,
                    },
                },
            };
            let cwd = cwd
                .map(|path| path.canonicalize())
                .transpose()
                .context("resolve working directory")?;
            let (program, args) = if let Some(command) = command {
                anyhow::ensure!(!command.is_empty(), "command must not be empty");
                (Some("/bin/sh".into()), vec!["-c".into(), command])
            } else {
                let mut argv = argv.into_iter();
                (argv.next(), argv.collect())
            };
            print_launch(
                client.request(Request::LaunchTab(NewTab {
                    cwd,
                    placement,
                    name,
                    program,
                    args,
                    background: no_select,
                }))?,
                json,
            )?;
        }
        SessionOperation::Duplicate { target } => {
            let session = match target {
                Some(target) => session_selector(&target)?,
                None => tab_target(None)?,
            };
            print_launch(client.request(Request::DuplicateTab { session })?, json)?;
        }
        SessionOperation::Close {
            target,
            force,
            undoable,
        } => {
            let sessions = if target.is_empty() {
                tab_target(None)?.into_iter().map(Some).collect()
            } else {
                target
                    .iter()
                    .map(|target| session_selector(target))
                    .collect::<Result<Vec<_>>>()?
            };
            let response = client.request(Request::CloseTabs {
                sessions,
                confirmed: force,
                undoable,
            })?;
            if let Response::DeferredClose { id, tabs, sessions } = response {
                if json {
                    output_json(&serde_json::json!({
                        "affected": tabs.len(), "tabs": tabs, "sessions": sessions,
                        "undoable": true, "undoID": id
                    }))?;
                } else {
                    println!("{} tab(s) held for undo. Undo ID {id}", tabs.len());
                }
                return Ok(());
            }
            let Response::ClosedTabs {
                tabs,
                closed,
                pending,
            } = response
            else {
                bail!("expected closed tabs");
            };
            let affected = tabs.len();
            if json {
                output_json(&serde_json::json!({
                    "affected": affected, "tabs": tabs, "closed": closed, "pending": pending
                }))?;
            }
            if !pending.is_empty() {
                let ids = pending
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                bail!("Removed {affected} tab(s). Still waiting for terminal exit for {ids}");
            }
            if json {
                return Ok(());
            } else if affected == 1 {
                println!("ok");
            } else {
                println!("{affected} tabs");
            }
        }
        SessionOperation::Undo { target } => {
            let Response::Layout(layout) = client.request(Request::UndoClose { id: target })?
            else {
                bail!("expected reopened tabs");
            };
            if json {
                output_json(&layout)?;
            } else {
                println!("ok");
            }
        }
        SessionOperation::Select { target } => {
            output_layout(control(client, target, TabControl::Select)?, json)?;
        }
        SessionOperation::Go { to } => {
            let direction = match to.as_str() {
                "next" => Navigate::Next,
                "prev" | "previous" => Navigate::Previous,
                "first" => Navigate::First,
                "last" => Navigate::Last,
                number => Navigate::Index {
                    index: number
                        .parse()
                        .context("expected next, prev, first, last or a one-based tab position")?,
                },
            };
            let layout = change(client, LayoutAction::NavigateTabs { direction })?;
            let tab = target_tab(&layout, None)?;
            let session_id = std::iter::once(tab.focus)
                .chain(tab.surfaces().filter(|&surface| surface != tab.focus))
                .find_map(|surface| layout.surface(surface)?.session);
            if json {
                output_json(&session_id)?;
            } else if let Some(id) = session_id {
                println!("{id}");
            }
        }
        SessionOperation::Move {
            workspace,
            mut target,
            before,
            after,
            to,
        } => {
            let destination = if let Some(id) = workspace {
                TabMove::Workspace { id }
            } else if let Some(session) = before {
                TabMove::Before { session }
            } else if let Some(session) = after {
                TabMove::After { session }
            } else {
                TabMove::Relative {
                    order: to.context("specify a move destination")?.into(),
                }
            };
            if target.is_empty() {
                target.extend(tab_target(None)?);
            }
            output_layout(
                change(
                    client,
                    LayoutAction::MoveSessionTabs {
                        sessions: target,
                        destination,
                    },
                )?,
                json,
            )?;
        }
        SessionOperation::Focus { pane, target } => {
            let pane = match pane {
                PaneChoice::Left => Pane::Left,
                PaneChoice::Right => Pane::Right,
                PaneChoice::Other => Pane::Other,
            };
            output_layout(control(client, target, TabControl::Focus { pane })?, json)?;
        }
        SessionOperation::Split { command } => split(client, command, json)?,
        SessionOperation::Swap { target } => {
            output_layout(control(client, target, TabControl::Swap)?, json)?;
        }
        SessionOperation::Rename { name, target } => {
            output_layout(control(client, target, TabControl::Rename { name })?, json)?;
        }
        SessionOperation::Resize {
            split_ratio,
            grow_left,
            grow_right,
            target,
        } => {
            let target = tab_target(target)?;
            let operation = if let Some(ratio) = split_ratio {
                anyhow::ensure!(
                    (0.0..=1.0).contains(&ratio),
                    "split ratio must be between 0 and 1"
                );
                TabControl::Resize {
                    ratio: (ratio * 1000.0).round().clamp(100.0, 900.0) as u16,
                }
            } else {
                let delta = grow_left
                    .or(grow_right.map(|value| -value))
                    .context("specify a split adjustment")?;
                anyhow::ensure!(
                    (-1.0..=1.0).contains(&delta),
                    "split adjustment must be between -1 and 1"
                );
                TabControl::Grow {
                    delta: (delta * 1000.0).round() as i16,
                }
            };
            let layout = change(
                client,
                LayoutAction::ControlTab {
                    session: target,
                    operation,
                },
            )?;
            let ratio = f64::from(target_tab(&layout, target)?.ratio) / 1000.0;
            if json {
                output_json(&serde_json::json!({ "ratio": ratio }))?;
            } else {
                println!("{ratio}");
            }
        }
        SessionOperation::Reveal { target } => {
            let layout = tree(client)?;
            let tab = target_tab(&layout, tab_target(target)?)?;
            let surface = layout
                .surface(tab.focus)
                .context("focused pane is unavailable")?;
            let directory = if let Some(id) = surface.session {
                let Response::Directory(directory) =
                    client.request(Request::SessionDirectory { id })?
                else {
                    bail!("expected terminal directory");
                };
                directory
            } else {
                surface.directory.clone()
            };
            anyhow::ensure!(
                directory.is_dir(),
                "working directory does not exist: {}",
                directory.display()
            );
            let status = Command::new("/usr/bin/open")
                .arg("-R")
                .arg(&directory)
                .status()
                .context("open working directory")?;
            anyhow::ensure!(status.success(), "opening the working directory failed");
            if json {
                output_json(&directory)?;
            }
        }
        SessionOperation::Paste { stdin, target } => {
            let id = session_id(target)?;
            let mut text = String::new();
            if stdin {
                io::stdin()
                    .take((MAX_INPUT + 1) as u64)
                    .read_to_string(&mut text)?;
            } else {
                let mut child = Command::new("/usr/bin/pbpaste")
                    .stdout(Stdio::piped())
                    .spawn()
                    .context("read local clipboard")?;
                let read = child
                    .stdout
                    .take()
                    .expect("piped clipboard output")
                    .take((MAX_INPUT + 1) as u64)
                    .read_to_string(&mut text);
                let status = child.wait().context("wait for clipboard read")?;
                read.context("clipboard text must be UTF-8")?;
                anyhow::ensure!(
                    text.len() <= MAX_INPUT,
                    "paste exceeds the terminal input limit"
                );
                anyhow::ensure!(status.success(), "reading the local clipboard failed");
            }
            anyhow::ensure!(
                text.len() <= MAX_INPUT,
                "paste exceeds the terminal input limit"
            );
            client.request(Request::PasteText { id, text })?;
        }
        SessionOperation::Wait {
            id, until, exit, ..
        } => {
            automation::wait_session(client, session_id(id)?, &until, exit, json)?;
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
        SessionOperation::Text { id, scroll, range } => {
            read_text(client, session_id(id)?, range, scroll, json)?;
        }
        SessionOperation::Type { text, id, paste } => {
            let id = session_id(id)?;
            let text = text.read()?;
            let input = if paste {
                Input::Paste(text)
            } else {
                Input::Text(text)
            };
            client.request(Request::SessionInput { id, input })?;
        }
        SessionOperation::AgentStatus { state, id } => {
            let state = serde_json::from_value(serde_json::Value::String(state))?;
            client.request(Request::Activity {
                id: session_id(id)?,
                update: ActivityUpdate::AgentStatus {
                    agent: tuty_protocol::AgentStatus {
                        state,
                        ..Default::default()
                    },
                    expected: None,
                },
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
        SessionOperation::Progress { value, percent, id } => {
            use tuty_protocol::Progress;
            let progress = match (value.as_deref(), percent) {
                (Some("pause"), percent) => Some(Progress::Paused { percent }),
                (Some("error"), percent) => Some(Progress::Error { percent }),
                (Some("indeterminate"), None) => Some(Progress::Indeterminate),
                (Some("clear") | None, None) => None,
                (Some(n), None) => Some(Progress::Normal {
                    percent: n
                        .parse()
                        .context("expected 0–100, pause, error, indeterminate or clear")?,
                }),
                _ => bail!("only pause and error take an optional percentage"),
            };
            if progress
                .and_then(Progress::percent)
                .is_some_and(|p| p > 100)
            {
                bail!("progress must be 0–100");
            }
            client.request(Request::Activity {
                id: session_id(id)?,
                update: ActivityUpdate::Progress {
                    progress,
                    source: tuty_protocol::ProgressSource::Cli,
                    reason: None,
                },
            })?;
        }
    }
    Ok(())
}

pub(super) fn quick(client: &mut Client, action: QuickOperation, json: bool) -> Result<()> {
    let layout = tree(client)?;
    let surface = layout
        .tree
        .auxiliary(AuxiliaryKey::Quick)
        .context("quick terminal has not been opened")?;
    let id = layout
        .surface(surface)
        .and_then(|item| item.session)
        .context("quick terminal has no session")?;
    match action {
        QuickOperation::Text(range) => read_text(client, id, range, 0, json),
        QuickOperation::Type(text) => {
            let text = text.read()?;
            anyhow::ensure!(!text.contains('\0'), "text must not contain a NUL byte");
            let text = text.replace("\r\n", "\r").replace('\n', "\r");
            client.request(Request::SessionInput {
                id,
                input: Input::Text(text),
            })?;
            Ok(())
        }
    }
}

fn read_text(
    client: &mut Client,
    id: SessionId,
    range: TextRange,
    scroll: usize,
    json: bool,
) -> Result<()> {
    let request = if range.all || range.lines.is_some() {
        Request::SessionBuffer {
            id,
            lines: range.lines,
        }
    } else {
        Request::SessionText {
            id,
            scroll_offset: scroll,
        }
    };
    let Response::Text(text) = client.request(request)? else {
        bail!("expected terminal text");
    };
    if json {
        output_json(&text)?;
    } else {
        println!("{text}");
    }
    Ok(())
}

fn split(client: &mut Client, action: SplitOperation, json: bool) -> Result<()> {
    match action {
        SplitOperation::Launch {
            target,
            mut command,
        } => {
            let response = client.request(Request::LaunchPeer {
                session: session_id(target)?,
                cwd: std::env::current_dir()?,
                program: command.remove(0),
                args: command,
            })?;
            print_launch(response, json)
        }
        SplitOperation::Visibility { mode, axis, target } => {
            let mode = match mode {
                Visibility::On => SplitMode::On,
                Visibility::Off => SplitMode::Off,
                Visibility::Toggle => SplitMode::Toggle,
            };
            let axis = axis.map(|axis| match axis {
                SplitDirection::Vertical => SplitAxis::Vertical,
                SplitDirection::Horizontal => SplitAxis::Horizontal,
            });
            match client.request(Request::SetSplit {
                session: tab_target(target)?,
                mode,
                axis,
            })? {
                Response::Layout(layout) => output_layout(layout, json),
                launched @ Response::Launched(_) => print_launch(launched, json),
                _ => bail!("expected split result"),
            }
        }
        SplitOperation::Close { target, force } => {
            let layout = tree(client)?;
            let tab = target_tab(&layout, tab_target(target)?)?;
            let Some(pane) = tab.right else {
                return output_layout(layout, json);
            };
            let workspace = layout
                .tree
                .workspaces
                .iter()
                .find(|workspace| workspace.tabs().any(|entry| entry.id == tab.id))
                .context("split workspace is unavailable")?;
            let target = layout
                .close_target(workspace.id, tab.id, Some(pane))
                .context("split pane is unavailable")?;
            match client.request(Request::CloseSplit {
                target,
                confirmed: force,
            })? {
                Response::Layout(layout) => output_layout(layout, json),
                Response::ConfirmClose { .. } => {
                    bail!("split pane is busy; pass --force to stop it")
                }
                _ => bail!("expected closed split layout"),
            }
        }
    }
}

fn tab_target(explicit: Option<SessionId>) -> Result<Option<SessionId>> {
    match explicit {
        Some(id) => Ok(Some(id)),
        None => environment_id("TUTY_SESSION_ID"),
    }
}

fn session_selector(target: &str) -> Result<Option<SessionId>> {
    if target == "active" {
        return Ok(None);
    }
    Ok(Some(
        target.parse().context("expected a session ID or active")?,
    ))
}

fn control(
    client: &mut Client,
    target: Option<SessionId>,
    operation: TabControl,
) -> Result<Layout> {
    change(
        client,
        LayoutAction::ControlTab {
            session: tab_target(target)?,
            operation,
        },
    )
}

fn target_tab(layout: &Layout, target: Option<SessionId>) -> Result<&Tab> {
    if let Some(target) = target {
        let surface = layout
            .surfaces
            .iter()
            .find(|surface| surface.session == Some(target))
            .context("session has no workspace tab")?;
        return layout
            .tree
            .workspaces
            .iter()
            .flat_map(|workspace| workspace.tabs())
            .find(|tab| tab.surfaces().any(|id| id == surface.id))
            .context("session has no workspace tab");
    }
    layout
        .tree
        .active_workspace()
        .and_then(|workspace| workspace.visible_tab())
        .context("no active tab")
}

fn output_layout(layout: Layout, json: bool) -> Result<()> {
    if json {
        output_json(&layout)?;
    }
    Ok(())
}
