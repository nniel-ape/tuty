//! Optional native adapters for agents that expose a local input API.
mod codex;
mod external;
mod mail_tool;

use anyhow::{Context, Result};
use clap::{Args, Subcommand};
use std::path::{Path, PathBuf};

use tuty_protocol::SessionId;
use uuid::Uuid;

#[derive(Subcommand)]
pub(super) enum Operation {
    #[command(hide = true)]
    CodexStatus,
    /// Open Codex in this terminal with a Tuty mailbox and no initial prompt.
    Codex {
        #[arg(long, default_value = "codex")]
        codex: PathBuf,
        #[command(flatten)]
        options: Options,
    },
    /// Open Claude Code with a session-local mail hook.
    Claude(External),
    /// Attach to a private OpenCode session with mail.
    Opencode(External),
    /// Open Pi with a temporary mail extension.
    Pi(External),
    #[command(hide = true)]
    CodexServer {
        #[arg(long)]
        codex: PathBuf,
        #[command(flatten)]
        options: Options,
    },
    #[command(hide = true)]
    CodexInbox {
        #[arg(long)]
        endpoint: PathBuf,
        #[arg(long)]
        thread: Uuid,
        #[arg(long)]
        peer: Option<SessionId>,
    },
    #[command(hide = true)]
    MailTool {
        #[arg(long = "as")]
        session: SessionId,
        #[arg(long)]
        peer: Option<SessionId>,
    },
}

#[derive(Args)]
pub(super) struct External {
    #[arg(long)]
    executable: Option<PathBuf>,
    #[arg(long)]
    peer: Option<SessionId>,
    #[arg(long)]
    instructions: Option<String>,
    #[arg(last = true)]
    args: Vec<String>,
}

#[derive(Args)]
pub(super) struct Options {
    #[arg(long)]
    peer: Option<SessionId>,
    #[arg(long)]
    instructions: Option<String>,
    #[arg(long)]
    model: Option<String>,
    #[arg(long)]
    effort: Option<String>,
    #[arg(long)]
    read_only: bool,
}

fn terminal_inbox() -> Result<SessionId> {
    use std::io::IsTerminal;
    anyhow::ensure!(
        std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
        "Agent needs an interactive terminal"
    );
    super::session_id(None)
}

pub(super) fn run(operation: Operation, socket: &Path) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    match operation {
        Operation::CodexStatus => codex::status(socket),
        Operation::Codex { codex, options } => {
            runtime.block_on(codex::launch(&codex, socket, &options))
        }
        Operation::CodexServer { codex, options } => {
            runtime.block_on(codex::serve(&codex, socket, &options))
        }
        Operation::CodexInbox {
            endpoint,
            thread,
            peer,
        } => runtime.block_on(codex::deliver(&endpoint, thread, peer)),
        Operation::MailTool { session, peer } => mail_tool::serve(socket, session, peer),
        Operation::Claude(args) => external::run("claude", args, socket),
        Operation::Opencode(args) => external::run("opencode", args, socket),
        Operation::Pi(args) => external::run("pi", args, socket),
    }
}

fn resolve_executable(program: &Path) -> Result<PathBuf> {
    let candidate = if program.components().count() > 1 || program.is_absolute() {
        Some(program.to_owned())
    } else {
        let path = std::env::var_os("PATH").unwrap_or_default();
        std::env::split_paths(&path)
            .map(|path| path.join(program))
            .find(|path| executable(path))
    };
    let candidate = candidate
        .filter(|path| executable(path))
        .context("Codex executable does not exist or is not executable")?;
    Ok(std::path::absolute(candidate)?)
}

fn executable(path: &Path) -> bool {
    path.is_file() && nix::unistd::access(path, nix::unistd::AccessFlags::X_OK).is_ok()
}
