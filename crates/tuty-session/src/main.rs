use anyhow::{Context, Result};
use std::path::PathBuf;

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let endpoint = PathBuf::from(args.next().context("missing terminal session endpoint")?);
    let record = PathBuf::from(args.next().context("missing terminal session record")?);
    anyhow::ensure!(
        args.next().is_none(),
        "unexpected terminal session argument"
    );
    tuty_session::run_daemon(&endpoint, &record)
}
