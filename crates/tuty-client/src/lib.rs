//! Shared blocking local client. GUI callers must use a background worker.
use anyhow::{Context, Result};
use std::{
    io::{Read, Write},
    os::unix::{net::UnixStream, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use tuty_protocol::{MAX_FRAME, Request, Response, VERSION};
use uuid::Uuid;

pub struct Client {
    socket: UnixStream,
    pub server: Uuid,
    workspaces: bool,
    pub commands: bool,
    pub terminal_palette: bool,
}
impl Client {
    pub fn connect(path: &Path) -> Result<Self> {
        Self::from_socket(UnixStream::connect(path).context("connect to Tuty server")?)
    }
    pub fn connect_or_start(path: &Path) -> Result<Self> {
        match UnixStream::connect(path) {
            Ok(socket) => return Self::from_socket(socket),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                ) => {}
            Err(e) => return Err(e.into()),
        }
        let executable = sibling("tuty-server", "TUTY_SERVER_BIN")?;
        let mut child = Command::new(&executable)
            .arg("--socket")
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .with_context(|| {
                format!("start {}; build the workspace first", executable.display())
            })?;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(socket) = UnixStream::connect(path) {
                return Self::from_socket(socket);
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                anyhow::bail!(
                    "server did not become ready; run tuty-server --socket {} for diagnostics",
                    path.display()
                );
            }
            let _ = child.try_wait();
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    fn from_socket(socket: UnixStream) -> Result<Self> {
        socket.set_read_timeout(Some(Duration::from_secs(5)))?;
        socket.set_write_timeout(Some(Duration::from_secs(5)))?;
        let mut client = Self {
            socket,
            server: Uuid::nil(),
            workspaces: false,
            commands: false,
            terminal_palette: false,
        };
        match client.request(Request::Hello { version: VERSION })? {
            Response::Hello {
                version: VERSION,
                server,
                workspaces,
                commands,
                terminal_palette,
            } => {
                client.server = server;
                client.workspaces = workspaces;
                client.commands = commands;
                client.terminal_palette = terminal_palette;
            }
            _ => anyhow::bail!("incompatible server handshake"),
        };
        Ok(client)
    }
    /// A failed operation is never replayed: the server might have accepted input.
    pub fn request(&mut self, request: Request) -> Result<Response> {
        if !self.workspaces
            && matches!(
                request,
                Request::Tree { .. }
                    | Request::Layout(_)
                    | Request::Launch(_)
                    | Request::Restore { .. }
                    | Request::GuiPresence
                    | Request::PresentOverlay { .. }
                    | Request::Activity { .. }
                    | Request::Events { .. }
                    | Request::SessionText { .. }
                    | Request::SessionInput { .. }
            )
        {
            return Err(RemoteError {
                code: tuty_protocol::ErrorCode::Unsupported,
                message: "the running server predates workspaces; existing sessions remain available through session commands".into(),
            }.into());
        }
        if !self.commands
            && matches!(
                request,
                Request::Commands { .. } | Request::RunCommand { .. } | Request::ReloadConfig
            )
        {
            return Err(RemoteError {
                code: tuty_protocol::ErrorCode::Unsupported,
                message: "the running server predates user commands and hooks".into(),
            }
            .into());
        }
        let bytes = serde_json::to_vec(&request)?;
        anyhow::ensure!(bytes.len() <= MAX_FRAME, "request too large");
        self.socket.write_all(&(bytes.len() as u32).to_be_bytes())?;
        self.socket.write_all(&bytes)?;
        let mut len = [0; 4];
        self.socket.read_exact(&mut len)?;
        let len = u32::from_be_bytes(len) as usize;
        anyhow::ensure!(len > 0 && len <= MAX_FRAME, "invalid response length");
        let mut bytes = vec![0; len];
        self.socket.read_exact(&mut bytes)?;
        let response = serde_json::from_slice(&bytes)?;
        if let Response::Error { code, message } = &response {
            return Err(RemoteError {
                code: *code,
                message: message.clone(),
            }
            .into());
        }
        Ok(response)
    }
}
#[derive(Debug)]
pub struct RemoteError {
    pub code: tuty_protocol::ErrorCode,
    pub message: String,
}
impl std::fmt::Display for RemoteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.code, self.message)
    }
}
impl std::error::Error for RemoteError {}

pub fn default_socket() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("TUTY_SOCKET") {
        return Ok(path.into());
    }
    let home = std::env::var_os("HOME").context("HOME is not set; specify --socket")?;
    Ok(PathBuf::from(home).join("Library/Application Support/Tuty/runtime/control.sock"))
}
pub fn sibling(name: &str, override_var: &str) -> Result<PathBuf> {
    if let Some(path) = std::env::var_os(override_var) {
        return Ok(path.into());
    }
    Ok(std::env::current_exe()?
        .parent()
        .context("executable has no parent")?
        .join(name))
}
pub fn open_window(path: &Path, id: Option<tuty_protocol::SessionId>) -> Result<()> {
    let executable = sibling("tuty-app", "TUTY_APP_BIN")?;
    let mut command = Command::new(&executable);
    command.arg("--socket").arg(path);
    if let Some(id) = id {
        command.arg("--session").arg(id.to_string());
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .with_context(|| format!("open {}; build the workspace first", executable.display()))?;
    Ok(())
}
