//! Hand off mailbox messages to a local adapter before acknowledging them.
use super::read_messages;
use anyhow::{Context, Result, bail, ensure};
use std::{
    ffi::OsString,
    io::{ErrorKind, Write},
    os::{fd::OwnedFd, unix::net::UnixStream},
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use tuty_client::Client;
use tuty_protocol::{Message, Request, Response, SessionId};

pub(super) fn run(
    client: &mut Client,
    socket: &Path,
    id: SessionId,
    handler: &[OsString],
    once: bool,
    timeout: Duration,
) -> Result<()> {
    ensure!(
        matches!(client.request(Request::ClaimMailbox { id })?, Response::Ok),
        "expected a mailbox claim"
    );
    let (program, args) = handler
        .split_first()
        .context("missing adapter executable")?;
    let mut command = Command::new(program);
    command
        .args(args)
        .env("TUTY_SOCKET", socket)
        .stdout(Stdio::null());
    let session = id.to_string();
    if std::env::var_os("TUTY_SESSION_ID").as_deref() != Some(session.as_ref()) {
        command
            .env_remove("TUTY_WORKSPACE_ID")
            .env_remove("TUTY_SURFACE_ID");
    }
    command.env("TUTY_SESSION_ID", session);

    loop {
        let batch = read_messages(client, id, false, true)?;
        let message = batch
            .messages
            .first()
            .expect("waiting read returns a message");
        handoff(&mut command, message, timeout)
            .with_context(|| format!("adapter did not accept message {}", message.id))?;
        let Response::AcknowledgedMessages(acked) = client
            .request(Request::AcknowledgeMessages {
                id,
                messages: vec![message.id],
            })
            .with_context(|| {
                format!(
                    "adapter accepted message {} but acknowledgement failed",
                    message.id
                )
            })?
        else {
            bail!(
                "unexpected acknowledgement response for message {}",
                message.id
            );
        };
        // A manual acknowledgement can race a successful handoff.
        ensure!(
            acked.is_empty() || acked == [message.id],
            "unexpected acknowledged message IDs"
        );
        if once {
            return Ok(());
        }
    }
}

fn handoff(command: &mut Command, message: &Message, timeout: Duration) -> Result<()> {
    let mut bytes = serde_json::to_vec(message)?;
    bytes.push(b'\n');
    // A socket-backed stdin keeps the body off disk and bounds writes to a stalled adapter.
    let (parent, stdin) = UnixStream::pair()?;
    let stdin = OwnedFd::from(stdin);
    let mut child = command
        .stdin(Stdio::from(stdin))
        .spawn()
        .context("launch mailbox adapter")?;
    // The reusable command owns the supplied descriptor even after spawning.
    command.stdin(Stdio::null());
    let result = finish_handoff(parent, &bytes, &mut child, Instant::now() + timeout);
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn finish_handoff(
    mut socket: UnixStream,
    mut bytes: &[u8],
    child: &mut Child,
    deadline: Instant,
) -> Result<()> {
    while !bytes.is_empty() {
        socket.set_write_timeout(Some(time_left(deadline)?))?;
        match socket.write(bytes) {
            Ok(0) => bail!("adapter closed its input"),
            Ok(written) => bytes = &bytes[written..],
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(error).context("write message to adapter"),
        }
    }
    drop(socket);
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "adapter exited with {status}");
            return Ok(());
        }
        std::thread::sleep(time_left(deadline)?.min(Duration::from_millis(20)));
    }
}

fn time_left(deadline: Instant) -> Result<Duration> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    ensure!(!remaining.is_zero(), "adapter timed out");
    Ok(remaining)
}
