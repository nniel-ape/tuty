//! Shared blocking local client. GUI callers must use a background worker.
use anyhow::{Context, Result};
use std::{
    io::{Read, Write},
    net::Shutdown,
    os::unix::{net::UnixStream, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use tuty_protocol::{MAX_REQUEST_FRAME, MAX_RESPONSE_FRAME, Request, Response, VERSION};
use uuid::Uuid;

pub struct Client {
    socket: UnixStream,
    pub server: Uuid,
}
impl Client {
    pub fn connect(path: &Path) -> Result<Self> {
        Self::from_socket(UnixStream::connect(path).context("connect to Tuty server")?)
    }
    /// Perform the control handshake on an already connected blocking stream.
    pub fn from_socket(socket: UnixStream) -> Result<Self> {
        socket.set_read_timeout(Some(Duration::from_secs(5)))?;
        socket.set_write_timeout(Some(Duration::from_secs(5)))?;
        let mut client = Self {
            socket,
            server: Uuid::nil(),
        };
        let reply = client.request(Request::Hello { version: VERSION }).map_err(|error| {
            if error.downcast_ref::<RemoteError>().is_some_and(|remote| {
                remote.code == tuty_protocol::ErrorCode::IncompatibleVersion
            }) {
                error.context(format!("This Tuty application uses a different control protocol (expected {VERSION})"))
            } else {
                error
            }
        })?;
        match reply {
            Response::Hello {
                version: VERSION,
                server,
            } => client.server = server,
            _ => anyhow::bail!("incompatible server handshake"),
        }
        Ok(client)
    }
    /// Return a handle that disconnects this client and interrupts pending I/O.
    pub fn shutdown_handle(&self) -> Result<impl FnOnce() -> std::io::Result<()> + Send + use<>> {
        let socket = self.socket.try_clone()?;
        Ok(move || socket.shutdown(Shutdown::Both))
    }

    /// A failed operation is never replayed: the server might have accepted input.
    pub fn request(&mut self, request: Request) -> Result<Response> {
        let bytes = serde_json::to_vec(&request)?;
        anyhow::ensure!(bytes.len() <= MAX_REQUEST_FRAME, "request too large");
        self.socket.write_all(&(bytes.len() as u32).to_be_bytes())?;
        self.socket.write_all(&bytes)?;
        let mut len = [0; 4];
        self.socket.read_exact(&mut len)?;
        let len = u32::from_be_bytes(len) as usize;
        anyhow::ensure!(
            len > 0 && len <= MAX_RESPONSE_FRAME,
            "invalid response length"
        );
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
    standard_socket()
}
pub fn standard_socket() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").context("HOME is not set; specify --socket")?;
    Ok(PathBuf::from(home).join("Library/Application Support/Tuty/local-v2/control.sock"))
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
pub fn request_window(path: &Path, id: Option<tuty_protocol::SessionId>) -> Result<()> {
    let mut client = match Client::connect(path) {
        Ok(client) => client,
        Err(error) if app_absent(&error) => {
            let executable = sibling("tuty-app", "TUTY_APP_BIN")?;
            let mut child = Command::new(&executable)
                .arg("--socket")
                .arg(path)
                .arg("--start-without-window")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .process_group(0)
                .spawn()
                .with_context(|| format!("start {}", executable.display()))?;
            let deadline = Instant::now() + Duration::from_secs(5);
            let result = loop {
                match Client::connect(path) {
                    Err(error) if app_absent(&error) && Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    result => break result,
                }
            };
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            result.context("Tuty did not become ready")?
        }
        Err(error) => return Err(error),
    };
    anyhow::ensure!(
        matches!(
            client.request(Request::OpenWindow { session: id })?,
            Response::Ok
        ),
        "unexpected window reply"
    );
    Ok(())
}

pub fn app_absent(error: &anyhow::Error) -> bool {
    error.downcast_ref::<std::io::Error>().is_some_and(|error| {
        matches!(
            error.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
        )
    })
}
