//! Optional native adapters for agents that expose a local input API.
mod codex;
mod mail_tool;

use anyhow::{Context, Result, ensure};
use clap::{Subcommand, ValueEnum};
use std::path::{Path, PathBuf};
use tuty_client::Client;
use tuty_protocol::{Request, Response};
use uuid::Uuid;

#[derive(Subcommand)]
pub(super) enum Operation {
    /// Open Codex in this terminal with a Tuty mailbox and no initial prompt.
    Codex {
        #[arg(long, default_value = "codex")]
        codex: PathBuf,
        #[arg(long, value_enum)]
        role: Option<Role>,
    },
    /// Run Sol in this terminal and open read-only Astra beside it.
    CodexPair {
        #[arg(long, default_value = "codex")]
        codex: PathBuf,
    },
    #[command(hide = true)]
    CodexServer {
        #[arg(long)]
        codex: PathBuf,
        #[arg(long, value_enum)]
        role: Option<Role>,
    },
    #[command(hide = true)]
    CodexInbox {
        #[arg(long)]
        endpoint: PathBuf,
        #[arg(long)]
        thread: Uuid,
    },
    #[command(hide = true)]
    MailTool {
        #[arg(long = "as")]
        session: tuty_protocol::SessionId,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(super) enum Role {
    Sol,
    Astra,
}

impl Role {
    fn name(self) -> &'static str {
        match self {
            Self::Sol => "sol",
            Self::Astra => "astra",
        }
    }
}

pub(super) fn run(operation: Operation, socket: &Path) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    match operation {
        Operation::Codex { codex, role } => runtime.block_on(codex::launch(&codex, socket, role)),
        Operation::CodexPair { codex } => {
            let codex = resolve_executable(&codex)?;
            launch_astra(&codex, socket)?;
            runtime.block_on(codex::launch(&codex, socket, Some(Role::Sol)))
        }
        Operation::CodexServer { codex, role } => {
            runtime.block_on(codex::serve(&codex, socket, role))
        }
        Operation::CodexInbox { endpoint, thread } => {
            runtime.block_on(codex::deliver(&endpoint, thread))
        }
        Operation::MailTool { session } => mail_tool::serve(socket, session),
    }
}

fn launch_astra(codex: &Path, socket: &Path) -> Result<()> {
    let session = codex::terminal_inbox()?;
    let program = std::env::current_exe()?;
    let mut client = Client::connect(socket)?;
    let reply = client.request(Request::LaunchPeer {
        session,
        cwd: std::env::current_dir()?,
        program: program
            .to_str()
            .context("Tuty executable path must be UTF-8")?
            .into(),
        args: vec![
            "agent".into(),
            "codex".into(),
            "--role".into(),
            "astra".into(),
            "--codex".into(),
            codex
                .to_str()
                .context("Codex executable path must be UTF-8")?
                .into(),
        ],
    })?;
    ensure!(
        matches!(reply, Response::Launched(_)),
        "expected the Astra peer launch result"
    );
    Ok(())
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
