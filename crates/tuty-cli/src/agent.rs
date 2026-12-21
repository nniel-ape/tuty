//! Optional native adapters for agents that expose a local input API.
mod codex;

use anyhow::Result;
use clap::Subcommand;
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Subcommand)]
pub(super) enum Operation {
    /// Open Codex in this terminal with a Tuty mailbox and no initial prompt.
    Codex {
        #[arg(long, default_value = "codex")]
        codex: PathBuf,
    },
    #[command(hide = true)]
    CodexServer {
        #[arg(long)]
        codex: PathBuf,
    },
    #[command(hide = true)]
    CodexInbox {
        #[arg(long)]
        endpoint: PathBuf,
        #[arg(long)]
        thread: Uuid,
    },
}

pub(super) fn run(operation: Operation, socket: &Path) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    match operation {
        Operation::Codex { codex } => runtime.block_on(codex::launch(&codex, socket)),
        Operation::CodexServer { codex } => runtime.block_on(codex::serve(&codex, socket)),
        Operation::CodexInbox { endpoint, thread } => {
            runtime.block_on(codex::deliver(&endpoint, thread))
        }
    }
}
