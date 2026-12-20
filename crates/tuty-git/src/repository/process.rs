//! Run the user's Git without a shell. Reads are cancelable and never take
//! optional locks. Limit captured output while continuing to drain both pipes.
use anyhow::{Context, Result, bail, ensure};
use nix::{
    sys::signal::{Signal, killpg},
    unistd::Pid,
};
use std::{ffi::OsStr, io, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    time::timeout,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Read,
    Passive,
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
    run_git(root, args, mode, None, None).await
}

pub(super) async fn write_input(
    root: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    input: &[u8],
) -> Result<()> {
    run_git(root, args, Mode::Write, Some(input), None).await?;
    Ok(())
}

type RecordVisitor<'a> = &'a mut (dyn FnMut(&[u8]) -> bool + Send);

async fn run_git(
    root: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    mode: Mode,
    input: Option<&[u8]>,
    visitor: Option<RecordVisitor<'_>>,
) -> Result<Vec<u8>> {
    const LIMIT: usize = 8 * 1024 * 1024;
    let mut command = Command::new("git");
    for name in crate::REPOSITORY_ENV {
        command.env_remove(name);
    }
    command
        .current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args([
            "--no-pager",
            "--literal-pathspecs",
            "-c",
            "core.quotePath=false",
        ])
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    if mode == Mode::Passive {
        command.env("GIT_NO_LAZY_FETCH", "1").args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
        ]);
    }
    if mode == Mode::Write {
        command
            .args(["-c", "credential.interactive=false", "-c", "core.askPass="])
            .env_remove("GIT_ASKPASS")
            .env_remove("SSH_ASKPASS")
            .env("SSH_ASKPASS_REQUIRE", "never");
    }
    command.args(args);
    let mut child = Group(command.spawn().context("Start Git")?);
    let stdin = child.0.stdin.take();
    let stdout = child.0.stdout.take().context("Missing Git output")?;
    let stderr = child.0.stderr.take().context("Missing Git diagnostics")?;
    let deadline = if mode == Mode::Write { 300 } else { 20 };
    let (status, out, err, stopped) = timeout(Duration::from_secs(deadline), async {
        // Keep the child ID reserved until helpers have closed both pipes.
        // On cancellation the entire process group can still be stopped.
        let feed = async move {
            if let (Some(mut stdin), Some(input)) = (stdin, input) {
                match stdin.write_all(input).await {
                    Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {}
                    result => result?,
                }
            }
            Ok::<_, io::Error>(())
        };
        let collect = async move {
            if let Some(visitor) = visitor {
                let mut stdout = BufReader::new(stdout);
                let mut record = Vec::new();
                while (&mut stdout)
                    .take((LIMIT + 1) as u64)
                    .read_until(0, &mut record)
                    .await?
                    > 0
                {
                    if record.len() > LIMIT {
                        return Err(io::Error::other(
                            "Git record exceeds the 8 MiB viewer limit",
                        ));
                    }
                    if !visitor(record.strip_suffix(&[0]).unwrap_or(&record)) {
                        return Ok((vec![], true));
                    }
                    record.clear();
                }
                Ok((vec![], false))
            } else {
                capture(stdout, LIMIT).await.map(|out| (out, false))
            }
        };
        let ((out, stopped), err, ()) =
            tokio::try_join!(collect, capture(stderr, 64 * 1024), feed)?;
        let status = child.0.wait().await?;
        Ok::<_, io::Error>((status, out, err, stopped))
    })
    .await
    .context(if mode == Mode::Write {
        "Git timed out. Check the refreshed repository and remote before retrying."
    } else {
        "Git timed out"
    })??;
    if !(stopped || status.success() || mode == Mode::Untracked && status.code() == Some(1)) {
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

pub(super) async fn visit_records(
    root: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    mut visit: impl FnMut(&[u8]) + Send,
) -> Result<()> {
    visit_records_while(root, args, |record| {
        visit(record);
        true
    })
    .await
}

pub(super) async fn visit_records_while(
    root: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    mut visit: impl FnMut(&[u8]) -> bool + Send,
) -> Result<()> {
    run_git(root, args, Mode::Read, None, Some(&mut visit)).await?;
    Ok(())
}

pub(super) async fn read(
    root: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
) -> Result<Vec<u8>> {
    run(root, args, Mode::Read).await
}
