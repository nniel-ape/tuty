//! Hand off mailbox messages to a local adapter before acknowledging them.
use super::read_messages;
use anyhow::{Context, Result, bail, ensure};
use nix::{
    sys::signal::{Signal, killpg},
    unistd::Pid,
};
use std::{ffi::OsString, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::AsyncWriteExt,
    process::{Child, Command},
    signal::unix::{SignalKind, signal},
    time::{sleep, timeout},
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
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(listen(client, socket, id, handler, once, timeout))
}

async fn listen(
    client: &mut Client,
    socket: &Path,
    id: SessionId,
    handler: &[OsString],
    once: bool,
    handler_timeout: Duration,
) -> Result<()> {
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut hangup = signal(SignalKind::hangup())?;
    let shutdown = async {
        tokio::select! {
            _ = interrupt.recv() => (),
            _ = terminate.recv() => (),
            _ = hangup.recv() => (),
        }
    };
    tokio::pin!(shutdown);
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
        .env("TUTY_SOCKET", std::path::absolute(socket)?)
        .process_group(0)
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::null());
    let session = id.to_string();
    if std::env::var_os("TUTY_SESSION_ID").as_deref() != Some(session.as_ref()) {
        command
            .env_remove("TUTY_WORKSPACE_ID")
            .env_remove("TUTY_SURFACE_ID");
    }
    command.env("TUTY_SESSION_ID", session);

    loop {
        let batch = read_messages(client, id, false, false)?;
        let Some(message) = batch.messages.first() else {
            tokio::select! {
                _ = &mut shutdown => return Ok(()),
                _ = sleep(Duration::from_millis(100)) => continue,
            }
        };
        let accepted = handoff(&mut command, message, handler_timeout, shutdown.as_mut())
            .await
            .with_context(|| format!("adapter did not accept message {}", message.id))?;
        if !accepted {
            return Ok(());
        }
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

async fn handoff(
    command: &mut Command,
    message: &Message,
    duration: Duration,
    shutdown: impl Future<Output = ()>,
) -> Result<bool> {
    let mut bytes = serde_json::to_vec(message)?;
    bytes.push(b'\n');
    let mut child = command.spawn().context("launch mailbox adapter")?;
    let group = Pid::from_raw(child.id().context("missing adapter process ID")? as i32);
    let result = tokio::select! {
        biased;
        _ = shutdown => Ok(false),
        result = timeout(duration, finish_handoff(&bytes, &mut child)) => {
            result.context("adapter timed out").and_then(|result| result).map(|()| true)
        }
    };
    if !matches!(result, Ok(true)) {
        let _ = killpg(group, Signal::SIGKILL);
        let _ = child.wait().await;
    }
    result
}

async fn finish_handoff(bytes: &[u8], child: &mut Child) -> Result<()> {
    let mut stdin = child.stdin.take().context("missing adapter stdin")?;
    stdin
        .write_all(bytes)
        .await
        .context("write message to adapter")?;
    drop(stdin);
    let status = child.wait().await?;
    ensure!(status.success(), "adapter exited with {status}");
    Ok(())
}
