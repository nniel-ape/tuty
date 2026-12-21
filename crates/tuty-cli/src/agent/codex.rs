//! Connect the Tuty inbox to the first thread of a private, local Codex app server.
use anyhow::{Context, Result, bail, ensure};
use futures_util::{SinkExt, StreamExt};
use nix::{
    sys::signal::{Signal, kill, killpg},
    unistd::Pid,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::{IsTerminal, Read},
    os::unix::fs::PermissionsExt,
    path::Path,
    pin::Pin,
    process::{ExitStatus, Stdio},
    time::Duration,
};
use tokio::{
    net::UnixStream,
    process::{Child, Command},
    signal::unix::{SignalKind, signal},
    time::{sleep, timeout},
};
use tokio_tungstenite::{WebSocketStream, client_async, tungstenite::Message as Frame};
use tuty_protocol::{Message, SessionId};
use uuid::Uuid;

const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
const RPC_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) async fn launch(codex: &Path, tuty_socket: &Path) -> Result<()> {
    let inbox = super::super::session_id(None)?;
    ensure!(
        std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
        "Codex needs an interactive terminal"
    );
    let tuty_socket = std::path::absolute(tuty_socket)?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut hangup = signal(SignalKind::hangup())?;
    let stopping = async {
        tokio::select! {
            _ = interrupt.recv() => (),
            _ = terminate.recv() => (),
            _ = hangup.recv() => (),
        }
    };
    tokio::pin!(stopping);
    // macOS Unix sockets have a short path limit. tempfile gives each agent a private directory.
    let runtime = tempfile::Builder::new()
        .prefix("tuty-codex-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in("/tmp")?;
    let endpoint = runtime.path().join("agent.sock");
    let address = format!("unix://{}", endpoint.display());
    let mut server = Command::new(codex)
        .args(["app-server", "--listen", &address])
        .env("TUTY_SOCKET", &tuty_socket)
        .env("TUTY_SESSION_ID", inbox.to_string())
        .process_group(0)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .context("start the local Codex app server")?;
    let result = supervise(
        codex,
        &address,
        &endpoint,
        &tuty_socket,
        inbox,
        &mut server,
        stopping.as_mut(),
    )
    .await;
    stop(&mut server, true).await;
    result
}

async fn supervise(
    codex: &Path,
    address: &str,
    endpoint: &Path,
    tuty_socket: &Path,
    inbox: SessionId,
    server: &mut Child,
    mut stopping: Pin<&mut impl Future<Output = ()>>,
) -> Result<()> {
    let mut rpc = tokio::select! {
        _ = stopping.as_mut() => return Ok(()),
        status = server.wait() => bail!("Codex app server stopped before startup: {}", status?),
        rpc = timeout(STARTUP_TIMEOUT, Rpc::connect_when_ready(endpoint)) => rpc.context("waiting for Codex app server")??,
    };
    // Starting the TUI without a prompt creates an empty conversation. Resuming a thread created
    // externally can fail before that thread has any saved history.
    let mut terminal = Command::new(codex)
        .args(["--remote", address])
        .kill_on_drop(true)
        .spawn()
        .context("start the Codex terminal UI")?;
    let result = follow_inbox(
        &mut terminal,
        &mut rpc,
        endpoint,
        tuty_socket,
        inbox,
        stopping,
    )
    .await;
    stop(&mut terminal, false).await;
    result
}

async fn follow_inbox(
    terminal: &mut Child,
    rpc: &mut Rpc,
    endpoint: &Path,
    tuty_socket: &Path,
    inbox: SessionId,
    mut stopping: Pin<&mut impl Future<Output = ()>>,
) -> Result<()> {
    let thread = tokio::select! {
        _ = stopping.as_mut() => return Ok(()),
        status = terminal.wait() => return terminal_result(status?),
        thread = rpc.first_thread() => thread?,
    };
    let tuty = std::env::current_exe()?;
    let mut listener = Command::new(&tuty)
        .arg("--socket")
        .arg(tuty_socket)
        .args(["msg", "listen", "--as", &inbox.to_string(), "--"])
        .arg(&tuty)
        .args(["agent", "codex-inbox", "--endpoint"])
        .arg(endpoint)
        .args(["--thread", &thread.to_string()])
        .process_group(0)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .context("start the Codex mailbox listener")?;
    let result = tokio::select! {
        _ = stopping.as_mut() => Ok(()),
        status = terminal.wait() => status.map_err(Into::into).and_then(terminal_result),
        status = listener.wait() => {
            // The Tuty service can restart without owning the Codex agent's lifetime.
            match status {
                Ok(status) => eprintln!("Tuty mailbox listener exited with {status}."),
                Err(error) => eprintln!("Tuty mailbox listener failed: {error}"),
            }
            tokio::select! {
                _ = stopping.as_mut() => Ok(()),
                status = terminal.wait() => status.map_err(Into::into).and_then(terminal_result),
            }
        }
    };
    stop(&mut listener, true).await;
    result
}

fn terminal_result(status: ExitStatus) -> Result<()> {
    ensure!(status.success(), "Codex terminal UI exited with {status}");
    Ok(())
}

async fn stop(child: &mut Child, group: bool) {
    if let Some(id) = child.id() {
        let id = Pid::from_raw(id as i32);
        let send = if group {
            killpg
        } else {
            |id, signal| kill(id, signal)
        };
        let _ = send(id, Signal::SIGTERM);
        if timeout(Duration::from_secs(3), child.wait()).await.is_err() {
            let _ = send(id, Signal::SIGKILL);
            let _ = child.wait().await;
        }
    }
}

pub(super) async fn deliver(endpoint: &Path, thread: Uuid) -> Result<()> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .take((tuty_protocol::MAX_INPUT * 6 + 1024) as u64)
        .read_to_end(&mut bytes)?;
    let message: Message = serde_json::from_slice(&bytes).context("read a Tuty mailbox message")?;
    ensure!(
        super::super::session_id(None)? == message.to,
        "mail belongs to another Tuty session"
    );
    let prompt = match message.from {
        Some(sender) => format!(
            "{}\n\n[Tuty mail {} from session {}. To reply, use `tuty msg send --to {} TEXT`.]",
            message.body, message.id, sender, sender
        ),
        None => format!(
            "{}\n\n[Tuty mail {} from outside a terminal session.]",
            message.body, message.id
        ),
    };
    timeout(RPC_TIMEOUT, async {
        let mut rpc = Rpc::connect(endpoint).await?;
        let reply = rpc
            .call(
                "thread/queue/add",
                json!({
                    "threadId": thread,
                    "clientUserMessageId": message.id,
                    "input": [{"type": "text", "text": prompt}],
                }),
            )
            .await?;
        ensure!(
            reply["queuedSubmission"]["clientUserMessageId"].as_str()
                == Some(&message.id.to_string()),
            "Codex did not confirm the requested mailbox message"
        );
        Ok(())
    })
    .await
    .context("queueing a message in Codex timed out")?
}

struct Rpc {
    socket: WebSocketStream<UnixStream>,
    id: u64,
}

impl Rpc {
    async fn connect_when_ready(path: &Path) -> Result<Self> {
        loop {
            match UnixStream::connect(path).await {
                Ok(socket) => return Self::initialize(socket).await,
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                    ) =>
                {
                    sleep(Duration::from_millis(50)).await
                }
                Err(error) => return Err(error).context("connect to Codex app server"),
            }
        }
    }

    async fn connect(path: &Path) -> Result<Self> {
        Self::initialize(
            UnixStream::connect(path)
                .await
                .context("connect to Codex app server")?,
        )
        .await
    }

    async fn initialize(stream: UnixStream) -> Result<Self> {
        let (socket, _) = client_async("ws://localhost/", stream)
            .await
            .context("open Codex RPC transport")?;
        let mut rpc = Self { socket, id: 0 };
        rpc.call(
            "initialize",
            json!({
                "clientInfo": {"name": "tuty-mail", "version": env!("CARGO_PKG_VERSION")},
                "capabilities": {"experimentalApi": true},
            }),
        )
        .await?;
        rpc.send(json!({"method": "initialized"})).await?;
        Ok(rpc)
    }

    async fn first_thread(&mut self) -> Result<Uuid> {
        #[derive(Deserialize)]
        struct Loaded {
            data: Vec<Uuid>,
        }
        loop {
            let reply = timeout(RPC_TIMEOUT, self.call("thread/loaded/list", json!({})))
                .await
                .context("reading loaded Codex threads timed out")??;
            let loaded: Loaded = serde_json::from_value(reply)?;
            match loaded.data.as_slice() {
                [thread] => return Ok(*thread),
                [] => sleep(Duration::from_millis(100)).await,
                _ => bail!(
                    "the private Codex app server loaded more than one thread before mailbox registration"
                ),
            }
        }
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.id += 1;
        self.send(json!({"id": self.id, "method": method, "params": params}))
            .await?;
        while let Some(frame) = self.socket.next().await {
            let Frame::Text(text) = frame? else { continue };
            let reply: Value = serde_json::from_str(text.as_str())?;
            if reply.get("method").is_some() || reply["id"].as_u64() != Some(self.id) {
                continue;
            }
            if let Some(error) = reply.get("error") {
                bail!(
                    "Codex {method} failed: {}",
                    error["message"].as_str().unwrap_or("unknown error")
                );
            }
            return reply
                .get("result")
                .cloned()
                .context("missing Codex RPC result");
        }
        bail!("Codex disconnected during {method}");
    }

    async fn send(&mut self, frame: Value) -> Result<()> {
        self.socket
            .send(Frame::Text(frame.to_string().into()))
            .await?;
        Ok(())
    }
}
