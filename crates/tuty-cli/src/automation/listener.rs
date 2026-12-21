//! Hand off mailbox messages to a local adapter before acknowledging them.
use anyhow::{Context, Result, bail, ensure};
use nix::{
    sys::signal::{Signal, killpg},
    unistd::Pid,
};
use std::{
    ffi::OsString,
    path::Path,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::AsyncWriteExt,
    process::{Child, Command},
    signal::unix::{SignalKind, signal},
    sync::watch,
    time::{sleep, timeout},
};
use tuty_client::Client;
use tuty_protocol::{Message, Request, Response, SessionId};

struct StopState {
    requested: watch::Receiver<bool>,
    in_request: Mutex<bool>,
}

impl StopState {
    fn request(&self, client: &mut Client, request: Request) -> Result<Response> {
        {
            let mut in_request = self.in_request.lock().unwrap_or_else(|e| e.into_inner());
            ensure!(!*self.requested.borrow(), "mailbox listener is stopping");
            *in_request = true;
        }
        let response = client.request(request);
        *self.in_request.lock().unwrap_or_else(|e| e.into_inner()) = false;
        response
    }

    async fn wait(&self) {
        let _ = self
            .requested
            .clone()
            .wait_for(|requested| *requested)
            .await;
    }
}

pub(super) fn run(
    client: &mut Client,
    socket: &Path,
    id: SessionId,
    handler: &[OsString],
    once: bool,
    timeout: Duration,
) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let disconnect = client.shutdown_handle()?;
        let mut interrupt = signal(SignalKind::interrupt())?;
        let mut terminate = signal(SignalKind::terminate())?;
        let mut hangup = signal(SignalKind::hangup())?;
        let (stop, requested) = watch::channel(false);
        let stopping = Arc::new(StopState {
            requested,
            in_request: Mutex::new(false),
        });
        let stopping_for_signals = stopping.clone();
        // The worker can disconnect the socket while the calling thread waits on a blocking RPC.
        let signals = tokio::spawn(async move {
            tokio::select! {
                _ = interrupt.recv() => (),
                _ = terminate.recv() => (),
                _ = hangup.recv() => (),
            }
            let in_request = {
                let in_request = stopping_for_signals
                    .in_request
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                stop.send_replace(true);
                *in_request
            };
            // Keep the mailbox claimed during adapter cancellation and cleanup.
            if in_request {
                let _ = disconnect();
            }
        });
        let result = listen(client, socket, id, handler, once, timeout, &stopping).await;
        signals.abort();
        if *stopping.requested.borrow() {
            Ok(())
        } else {
            result
        }
    })
}

async fn listen(
    client: &mut Client,
    socket: &Path,
    id: SessionId,
    handler: &[OsString],
    once: bool,
    handler_timeout: Duration,
    stopping: &StopState,
) -> Result<()> {
    ensure!(
        matches!(
            stopping.request(client, Request::ClaimMailbox { id })?,
            Response::Ok
        ),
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
        let Response::Messages(batch) = stopping.request(
            client,
            Request::ReadMessages {
                id,
                acknowledge: false,
            },
        )?
        else {
            bail!("expected mailbox contents");
        };
        let Some(message) = batch.messages.first() else {
            tokio::select! {
                _ = stopping.wait() => return Ok(()),
                _ = sleep(Duration::from_millis(100)) => continue,
            }
        };
        if *stopping.requested.borrow() {
            return Ok(());
        }
        let accepted = handoff(&mut command, message, handler_timeout, stopping.wait())
            .await
            .with_context(|| format!("adapter did not accept message {}", message.id))?;
        if !accepted {
            return Ok(());
        }
        let Response::AcknowledgedMessages(acked) = stopping
            .request(
                client,
                Request::AcknowledgeMessages {
                    id,
                    messages: vec![message.id],
                },
            )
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
