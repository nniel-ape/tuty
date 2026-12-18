use anyhow::{Context, Result};
#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    anyhow::ensure!(
        args.next().as_deref() == Some(std::ffi::OsStr::new("--socket")),
        "usage: tuty-server --socket PATH"
    );
    let path = args.next().context("missing socket path")?;
    let server = tuty_server::Server::bind(std::path::Path::new(&path))?;
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    server
        .run(async move {
            tokio::select! {_=tokio::signal::ctrl_c()=>{},_=terminate.recv()=>{}}
        })
        .await
}
