use super::{External, resolve_executable};
use anyhow::Result;
use std::{os::unix::process::CommandExt, path::Path, process::Command};

pub(super) fn run(name: &str, options: External, socket: &Path) -> Result<()> {
    super::terminal_inbox()?;
    let program = resolve_executable(options.executable.as_deref().unwrap_or(Path::new(name)))?;
    let mut command = Command::new("/usr/bin/python3");
    if name == "pi" {
        command.env("TUTY_PI_EXTENSION", include_str!("pi.ts"));
    }
    command
        .args(["-I", "-c", include_str!("external.py"), name])
        .arg(program)
        .arg(std::env::current_exe()?)
        .arg(options.peer.map(|id| id.to_string()).unwrap_or_default())
        .arg(options.instructions.unwrap_or_default())
        .args(options.args)
        .env("TUTY_SOCKET", std::path::absolute(socket)?);
    Err(command.exec().into())
}
