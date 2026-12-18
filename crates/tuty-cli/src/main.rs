use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use tuty_client::Client;
use tuty_protocol::{Create, Request, Response, SessionId, Size};
#[derive(Parser)]
#[command(name = "tuty", version, about = "Persistent local terminals")]
struct Options {
    #[arg(long, global = true)]
    socket: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Operation>,
}
#[derive(Subcommand)]
enum Operation {
    Session {
        #[command(subcommand)]
        command: SessionOperation,
    },
    Open {
        #[arg(long)]
        session: Option<SessionId>,
    },
}
#[derive(Subcommand)]
enum SessionOperation {
    Create {
        #[arg(long)]
        cwd: Option<PathBuf>,
        #[arg(long)]
        json: bool,
        #[arg(last = true)]
        command: Vec<String>,
    },
    List {
        #[arg(long)]
        json: bool,
    },
    Terminate {
        id: SessionId,
    },
}
fn main() -> Result<()> {
    let options = Options::parse();
    let path = options
        .socket
        .map_or_else(tuty_client::default_socket, Ok)?;
    match options.command.unwrap_or(Operation::Open { session: None }) {
        Operation::Open { session } => {
            let mut client = Client::connect_or_start(&path)?;
            if let Some(id) = session {
                let Response::Sessions(items) = client.request(Request::List)? else {
                    anyhow::bail!("unexpected server response")
                };
                anyhow::ensure!(items.iter().any(|s| s.id == id), "unknown session {id}");
            }
            tuty_client::open_window(&path, session)?;
        }
        Operation::Session { command } => {
            let mut client = Client::connect_or_start(&path)?;
            match command {
                SessionOperation::Create { cwd, json, command } => {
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
                        anyhow::bail!("unexpected server response")
                    };
                    if json {
                        println!("{}", serde_json::to_string(&info)?);
                    } else {
                        println!("{}", info.id);
                    }
                }
                SessionOperation::List { json } => {
                    let Response::Sessions(items) = client.request(Request::List)? else {
                        anyhow::bail!("unexpected server response")
                    };
                    if json {
                        println!("{}", serde_json::to_string(&items)?);
                    } else {
                        for s in items {
                            println!(
                                "{}  pid={}  {:?}  {}  {}",
                                s.id,
                                s.pid,
                                s.status,
                                s.cwd.display(),
                                s.title
                            );
                        }
                    }
                }
                SessionOperation::Terminate { id } => {
                    client.request(Request::Terminate { id })?;
                }
            }
        }
    }
    Ok(())
}
