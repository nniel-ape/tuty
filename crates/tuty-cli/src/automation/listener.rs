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
    requested: watch::Sender<bool>,
    in_request: Mutex<Option<Disconnect>>,
}

impl StopState {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            requested: watch::channel(false).0,
            in_request: Mutex::new(None),
        })
    }

    fn stop(&self) {
        let in_request = {
            let mut active = self.in_request.lock().unwrap_or_else(|e| e.into_inner());
            self.requested.send_replace(true);
            active.take()
        };
        // Keep the mailbox claimed during adapter cancellation and cleanup.
        if let Some(disconnect) = in_request {
            let _ = disconnect();
        }
    }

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
            .subscribe()
            .wait_for(|requested| *requested)
            .await;
    }
}

pub(super) fn run(
    client: Client,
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

pub(crate) struct NativeListener {
    stopping: Arc<StopState>,
    task: tokio::task::JoinHandle<Result<()>>,
}

impl NativeListener {
    pub(crate) async fn wait(&mut self) -> Result<()> {
        (&mut self.task).await?
    }

    pub(crate) async fn stop(mut self) {
        self.stopping.stop();
        let _ = self.wait().await;
    }
}

impl Drop for NativeListener {
    fn drop(&mut self) {
        self.stopping.stop();
    }
}

// Drive blocking control requests off the supervisor's runtime thread.
// The supervisor can interrupt even a stalled handshake through StopState.
pub(crate) fn run_native(
    socket: &Path,
    id: SessionId,
    mut poll: impl AsyncFnMut(&[Message]) -> Result<Option<MessageId>> + Send + 'static,
) -> NativeListener {
    let stopping = StopState::new();
    let worker = stopping.clone();
    let socket = socket.to_owned();
    let task = tokio::task::spawn_blocking(move || {
        tokio::runtime::Handle::current().block_on(listen(
            Source::Managed,
            &socket,
            id,
            async |batch, stopping| {
                tokio::select! {
                    biased;
                    _ = stopping.wait() => Ok(None),
                    received = poll(batch) => received,
                }
            },
            &worker,
        ))
    });
    NativeListener { stopping, task }
}

enum Source {
    Adapter { client: Client, once: bool },
    Managed,
}

fn run_with(
    client: Client,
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
        let stopping = StopState::new();
        let stopping_for_signals = stopping.clone();
        // The worker can disconnect the socket while the calling thread waits on a blocking RPC.
        let signals = tokio::spawn(async move {
            tokio::select! {
                _ = interrupt.recv() => (),
                _ = terminate.recv() => (),
                _ = hangup.recv() => (),
            }
            stopping_for_signals.stop();
        });
        let result = listen(
            Source::Adapter { client, once },
            socket,
            id,
            handler,
            &stopping,
        )
        .await;
        signals.abort();
        if *stopping.requested.borrow() {
            Ok(())
        } else {
            result
        }
    })
}

const INITIAL_DELAY: Duration = Duration::from_millis(100);

async fn listen(
    source: Source,
    socket: &Path,
    id: SessionId,
    mut handler: impl AsyncFnMut(&[Message], &StopState) -> Result<Option<MessageId>>,
    stopping: &StopState,
) -> Result<()> {
    let managed = matches!(source, Source::Managed);
    let once = matches!(source, Source::Adapter { once: true, .. });
    let mut initial = match source {
        Source::Adapter { client, .. } => Some(client),
        Source::Managed => None,
    };
    let mut accepted_id = None;
    let mut delay = INITIAL_DELAY;
    loop {
        let connected = match initial.take() {
            Some(client) => Ok(client),
            None => tokio::select! {
                _ = stopping.wait() => return Ok(()),
                result = connect(socket, stopping) => result,
            },
        };
        let mut client = match connected.and_then(|mut client| {
            claim(&mut client, id, stopping)?;
            Ok(client)
        }) {
            Ok(client) => client,
            Err(error) => {
                backoff(stopping, managed, &mut delay, error).await?;
                continue;
            }
        };
        let error = loop {
            let batch = match stopping.request(
                &mut client,
                Request::ReadMessages {
                    id,
                    acknowledge: false,
                    // Include receipts and uncertain submissions beyond the
                    // first 32. Older services still return their usual FIFO batch.
                    all: managed,
                },
            ) {
                Ok(Response::Messages(batch)) => batch,
                Ok(_) => bail!("expected mailbox contents"),
                Err(error) => break error,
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
                delay = INITIAL_DELAY;
                tokio::select! {
                    _ = stopping.wait() => return Ok(()),
                    _ = sleep(Duration::from_millis(100)) => continue,
                }
            };
            ensure!(
                batch.messages.iter().any(|m| m.id == letter),
                "unexpected mailbox receipt"
            );
            if let Err(error) = acknowledge(&mut client, id, letter, stopping) {
                accepted_id = Some((client.server, letter));
                break error;
            }
            if once {
                return Ok(());
            }
            delay = INITIAL_DELAY;
        };
        // A timed-out socket can still own the exclusive claim.
        drop(client);
        backoff(stopping, managed, &mut delay, error).await?;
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

async fn connect(socket: &Path, stopping: &StopState) -> Result<Client> {
    let stream = tokio::net::UnixStream::connect(socket).await?.into_std()?;
    stream.set_nonblocking(false)?;
    let cancel = stream.try_clone()?;
    stopping.interruptible(
        Box::new(move || cancel.shutdown(std::net::Shutdown::Both)),
        || Client::from_socket(stream),
    )
}

fn recoverable(error: &anyhow::Error, managed: bool) -> bool {
    use std::io::ErrorKind;
    use tuty_protocol::ErrorCode;
    if let Some(remote) = error.downcast_ref::<tuty_client::RemoteError>() {
        return managed
            && matches!(
                remote.code,
                ErrorCode::Busy | ErrorCode::SessionUnavailable | ErrorCode::UnknownSession
            );
    }
    tuty_client::app_absent(error)
        || error.downcast_ref::<std::io::Error>().is_some_and(|e| {
            matches!(
                e.kind(),
                ErrorKind::BrokenPipe
                    | ErrorKind::ConnectionReset
                    | ErrorKind::ConnectionAborted
                    | ErrorKind::UnexpectedEof
                    | ErrorKind::NotConnected
            ) || managed
                && matches!(
                    e.kind(),
                    ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted
                )
        })
}

async fn backoff(
    stopping: &StopState,
    managed: bool,
    delay: &mut Duration,
    error: anyhow::Error,
) -> Result<()> {
    if !recoverable(&error, managed) {
        return Err(error);
    }
    tokio::select! {
        _ = stopping.wait() => return Err(error),
        _ = sleep(*delay) => (),
    }
    *delay = (*delay * 2).min(Duration::from_secs(2));
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Error, ErrorKind};
    use tuty_protocol::ErrorCode;

    #[test]
    fn managed_recovery_distinguishes_sleep_from_terminal_failures() {
        for kind in [
            ErrorKind::WouldBlock,
            ErrorKind::TimedOut,
            ErrorKind::Interrupted,
        ] {
            let error = anyhow::Error::from(Error::from(kind)).context("read mailbox");
            assert!(recoverable(&error, true));
        }
        for (code, retry) in [
            (ErrorCode::Busy, true),
            (ErrorCode::SessionUnavailable, true),
            (ErrorCode::UnknownSession, true),
            (ErrorCode::Exited, false),
            (ErrorCode::IncompatibleVersion, false),
            (ErrorCode::InvalidRequest, false),
        ] {
            let error = tuty_client::RemoteError {
                code,
                message: String::new(),
            }
            .into();
            assert_eq!(recoverable(&error, true), retry);
            assert!(!recoverable(&error, false));
        }
    }
}
