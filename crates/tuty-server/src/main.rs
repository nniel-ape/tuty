use anyhow::{Context, Result};
use std::path::PathBuf;
#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    anyhow::ensure!(
        args.next().as_deref() == Some(std::ffi::OsStr::new("--socket")),
        "usage: tuty-server --socket PATH"
    );
    let path = PathBuf::from(args.next().context("missing socket path")?);
    let absolute_socket = std::env::current_dir()?.join(&path);
    let config = match args.next() {
        Some(flag) if flag == "--config" => {
            Some(PathBuf::from(args.next().context("missing config path")?))
        }
        Some(_) => anyhow::bail!("usage: tuty-server --socket PATH [--config PATH]"),
        None => std::env::var_os("TUTY_CONFIG")
            .map(PathBuf::from)
            .or_else(|| {
                let directory = PathBuf::from(std::env::var_os("HOME")?)
                    .join("Library/Application Support/Tuty");
                (directory.join("runtime/control.sock") == absolute_socket)
                    .then(|| directory.join("config.toml"))
            }),
    };
    anyhow::ensure!(
        args.next().is_none(),
        "usage: tuty-server --socket PATH [--config PATH]"
    );
    let server = tuty_server::Server::bind_with_config(&path, config)?;
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    server
        .run(async move {
            tokio::select! {_=tokio::signal::ctrl_c()=>{},_=terminate.recv()=>{}}
        })
        .await
}
