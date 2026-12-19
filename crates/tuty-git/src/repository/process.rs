//! Run the user's Git without a shell. Reads are cancelable and never take
//! optional locks. Limit captured output while continuing to drain both pipes.
use anyhow::{Context, Result, bail, ensure};
use nix::{
    sys::signal::{Signal, killpg},
    unistd::Pid,
};
use std::{ffi::OsStr, io, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::{Child, Command},
    time::timeout,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Read,
    Untracked,
    Write,
}

struct Group(Child);

impl Drop for Group {
    fn drop(&mut self) {
        if let Some(pid) = self.0.id() {
            // Cancellation must also stop the helpers still using our pipes.
            let _ = killpg(Pid::from_raw(pid as i32), Signal::SIGKILL);
        }
    }
}

async fn capture(mut source: impl AsyncRead + Unpin, limit: usize) -> io::Result<Vec<u8>> {
    let mut buffer = vec![0; 16 * 1024];
    let mut output = Vec::new();
    loop {
        let n = source.read(&mut buffer).await?;
        if n == 0 {
            return Ok(output);
        }
        let keep = n.min((limit + 1).saturating_sub(output.len()));
        output.extend_from_slice(&buffer[..keep]);
    }
}

pub(super) async fn run(
    root: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    mode: Mode,
) -> Result<Vec<u8>> {
    run_with_index(root, args, mode, None).await
}

pub(super) async fn run_with_index(
    root: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    mode: Mode,
    index: Option<&Path>,
) -> Result<Vec<u8>> {
    const LIMIT: usize = 8 * 1024 * 1024;
    let mut command = Command::new("git");
    command
        .current_dir(root)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .env_remove("GIT_PREFIX")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args([
            "--no-pager",
            "--literal-pathspecs",
            "-c",
            "core.quotePath=false",
        ])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", index);
    }
    let deadline = if mode == Mode::Write {
        Duration::from_secs(120)
    } else {
        command.env("GIT_OPTIONAL_LOCKS", "0");
        Duration::from_secs(20)
    };
    let mut child = Group(command.spawn().context("Start Git")?);
    let stdout = child.0.stdout.take().context("Missing Git output")?;
    let stderr = child.0.stderr.take().context("Missing Git diagnostics")?;
    let result = timeout(deadline, async {
        // Keep the child ID reserved until helpers have closed both pipes.
        // On cancellation the entire process group can still be stopped.
        let (out, err) = tokio::try_join!(capture(stdout, LIMIT), capture(stderr, 64 * 1024),)?;
        let status = child.0.wait().await?;
        Ok::<_, io::Error>((status, out, err))
    })
    .await;
    if result.is_err()
        && mode == Mode::Write
        && let Some(pid) = child.0.id()
    {
        // Give Git a chance to remove its lockfiles before a hard timeout.
        let _ = killpg(Pid::from_raw(pid as i32), Signal::SIGTERM);
        let _ = timeout(Duration::from_secs(2), child.0.wait()).await;
    }
    let (status, out, err) = result.context("Git timed out")??;
    if !(status.success() || mode == Mode::Untracked && status.code() == Some(1)) {
        let message = if err.is_empty() { &out } else { &err };
        let details = String::from_utf8_lossy(message);
        let details = details.trim();
        ensure!(!details.is_empty(), "Git failed with {status}");
        bail!("{}", details.chars().take(2048).collect::<String>());
    }
    ensure!(
        mode == Mode::Write || out.len() <= LIMIT,
        "Git output exceeds the 8 MiB viewer limit"
    );
    Ok(out)
}

pub(super) async fn read(
    root: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
) -> Result<Vec<u8>> {
    run(root, args, Mode::Read).await
}
