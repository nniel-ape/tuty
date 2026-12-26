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
use tuty_protocol::{Message, MessageId, Request, Response, SessionId};

type Disconnect = Box<dyn FnOnce() -> std::io::Result<()> + Send>;

struct StopState {
    requested: watch::Receiver<bool>,
    in_request: Mutex<Option<Disconnect>>,
}

impl StopState {
    fn request(&self, client: &mut Client, request: Request) -> Result<Response> {
        self.interruptible(Box::new(client.shutdown_handle()?), || {
            client.request(request)
        })
    }

    fn interruptible<T>(
        &self,
        disconnect: Disconnect,
        call: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        {
            let mut in_request = self.in_request.lock().unwrap_or_else(|e| e.into_inner());
            ensure!(!*self.requested.borrow(), "mailbox listener is stopping");
            *in_request = Some(disconnect);
        }
        let response = call();
        *self.in_request.lock().unwrap_or_else(|e| e.into_inner()) = None;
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

    run_with(client, socket, id, once, async |batch, stopping| {
        let Some(message) = batch.first() else {
            return Ok(None);
        };
        let accepted = handoff(&mut command, message, timeout, stopping.wait())
            .await
            .with_context(|| format!("adapter did not accept message {}", message.id))?;
        Ok(accepted.then_some(message.id))
    })
}

// A native adapter can submit more than one letter before it has a receipt.
// Keep the exclusive claim, restart handling and acknowledgement in one place.
pub(crate) fn run_native(
    socket: &Path,
    id: SessionId,
    mut poll: impl AsyncFnMut(&[Message]) -> Result<Option<MessageId>>,
) -> Result<()> {
    let mut client = Client::connect(socket)?;
    run_with(&mut client, socket, id, false, async |batch, stopping| {
        tokio::select! {
            biased;
            _ = stopping.wait() => Ok(None),
            received = poll(batch) => received,
        }
    })
}

fn run_with(
    client: &mut Client,
    socket: &Path,
    id: SessionId,
    once: bool,
    handler: impl AsyncFnMut(&[Message], &StopState) -> Result<Option<MessageId>>,
) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let mut interrupt = signal(SignalKind::interrupt())?;
        let mut terminate = signal(SignalKind::terminate())?;
        let mut hangup = signal(SignalKind::hangup())?;
        let (stop, requested) = watch::channel(false);
        let stopping = Arc::new(StopState {
            requested,
            in_request: Mutex::new(None),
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
                let mut in_request = stopping_for_signals
                    .in_request
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                stop.send_replace(true);
                in_request.take()
            };
            // Keep the mailbox claimed during adapter cancellation and cleanup.
            if let Some(disconnect) = in_request {
                let _ = disconnect();
            }
        });
        let result = listen(client, socket, id, handler, once, &stopping).await;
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
    mut handler: impl AsyncFnMut(&[Message], &StopState) -> Result<Option<MessageId>>,
    once: bool,
    stopping: &StopState,
) -> Result<()> {
    if let Err(error) = claim(client, id, stopping) {
        reconnect(client, socket, id, stopping, error).await?;
    }
    let mut accepted_id = None;
    loop {
        let batch = match stopping.request(
            client,
            Request::ReadMessages {
                id,
                acknowledge: false,
            },
        ) {
            Ok(Response::Messages(batch)) => batch,
            Ok(_) => bail!("expected mailbox contents"),
            Err(error) => {
                reconnect(client, socket, id, stopping, error).await?;
                continue;
            }
        };
        // A lost acknowledgement may have succeeded. Retry it only for the
        // same message still present on the same workspace service.
        let pending = accepted_id.take();
        let retry = pending.and_then(|(server, letter)| {
            (server == client.server && batch.messages.iter().any(|m| m.id == letter))
                .then_some(letter)
        });
        if once && pending.is_some() && retry.is_none() {
            return Ok(());
        }
        if *stopping.requested.borrow() {
            return Ok(());
        }
        let receipt = match retry {
            Some(letter) => Some(letter),
            None => handler(&batch.messages, stopping).await?,
        };
        let Some(letter) = receipt else {
            tokio::select! {
                _ = stopping.wait() => return Ok(()),
                _ = sleep(Duration::from_millis(100)) => continue,
            }
        };
        ensure!(
            batch.messages.iter().any(|m| m.id == letter),
            "unexpected mailbox receipt"
        );
        if let Err(error) = acknowledge(client, id, letter, stopping) {
            accepted_id = Some((client.server, letter));
            reconnect(client, socket, id, stopping, error).await?;
            continue;
        }
        if once {
            return Ok(());
        }
    }
}

fn acknowledge(
    client: &mut Client,
    id: SessionId,
    message: MessageId,
    stopping: &StopState,
) -> Result<()> {
    let Response::AcknowledgedMessages(acked) = stopping
        .request(
            client,
            Request::AcknowledgeMessages {
                id,
                messages: vec![message],
            },
        )
        .with_context(|| {
            format!("adapter accepted message {message} but acknowledgement failed")
        })?
    else {
        bail!("unexpected acknowledgement response for message {message}")
    };
    ensure!(
        acked.is_empty() || acked == [message],
        "unexpected acknowledged message IDs"
    );
    Ok(())
}

fn claim(client: &mut Client, id: SessionId, stopping: &StopState) -> Result<()> {
    ensure!(
        matches!(
            stopping.request(client, Request::ClaimMailbox { id })?,
            Response::Ok
        ),
        "expected a mailbox claim"
    );
    Ok(())
}

async fn reconnect(
    client: &mut Client,
    socket: &Path,
    id: SessionId,
    stopping: &StopState,
    mut error: anyhow::Error,
) -> Result<()> {
    use std::io::ErrorKind;
    let mut delay = Duration::from_millis(100);
    loop {
        if !tuty_client::app_absent(&error)
            && !error.downcast_ref::<std::io::Error>().is_some_and(|e| {
                matches!(
                    e.kind(),
                    ErrorKind::BrokenPipe
                        | ErrorKind::ConnectionReset
                        | ErrorKind::ConnectionAborted
                        | ErrorKind::UnexpectedEof
                        | ErrorKind::NotConnected
                )
            })
        {
            return Err(error);
        }
        tokio::select! {
            _ = stopping.wait() => return Err(error),
            _ = sleep(delay) => (),
        }
        delay = (delay * 2).min(Duration::from_secs(2));
        let stream = tokio::select! {
            _ = stopping.wait() => return Err(error),
            result = tokio::net::UnixStream::connect(socket) => match result {
                Ok(stream) => stream.into_std()?,
                Err(e) => { error = e.into(); continue; }
            },
        };
        stream.set_nonblocking(false)?;
        let cancel = stream.try_clone()?;
        let connected = stopping.interruptible(
            Box::new(move || cancel.shutdown(std::net::Shutdown::Both)),
            || Client::from_socket(stream),
        );
        match connected.and_then(|mut next| {
            claim(&mut next, id, stopping)?;
            Ok(next)
        }) {
            Ok(next) => {
                *client = next;
                return Ok(());
            }
            Err(e) => error = e,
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
