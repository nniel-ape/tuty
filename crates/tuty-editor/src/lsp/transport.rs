//! One stdio server per language project, isolated from the render thread.
use super::{Project, position};
use anyhow::{Context, Result, bail, ensure};
use gpui_kit::component::input::{Position, Rope};
use lsp_types::PublishDiagnosticsParams;
use serde_json::{Value, json};
use std::{collections::HashMap, env, path::PathBuf, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{ChildStdin, Command},
    sync::{mpsc, oneshot, watch},
    time::{Instant, timeout},
};
use url::Url;

const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_FRAME: usize = 16 * 1024 * 1024;
type Reply = oneshot::Sender<Result<Value>>;

#[derive(Clone)]
pub(super) struct Snapshot {
    pub uri: String,
    pub version: i32,
    pub text: Rope,
}

pub(super) enum Request {
    Reopen(Vec<Snapshot>),
    Sync(Snapshot),
    Save(Snapshot),
    Query(Snapshot, &'static str, Position, Reply),
    Close(String),
}

pub(super) enum Update {
    Ready,
    Diagnostics(PathBuf, i32, Vec<lsp_types::Diagnostic>),
    Failed(String),
}

pub(super) type Sender = mpsc::Sender<Request>;

pub(super) fn start(
    project: Project,
    mut quit: watch::Receiver<bool>,
) -> (Sender, mpsc::Receiver<Update>) {
    let (sender, inbox) = mpsc::channel(64);
    let (updates, receiver) = mpsc::channel(16);
    let errors = updates.clone();
    let worker = std::thread::Builder::new()
        .name(project.server().into())
        .spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(anyhow::Error::from)
                .and_then(|runtime| runtime.block_on(run(project, inbox, &updates, &mut quit)));
            if let Err(error) = result {
                let _ = updates.blocking_send(Update::Failed(format!("{error:#}")));
            }
        });
    if let Err(error) = worker {
        let _ = errors.try_send(Update::Failed(error.to_string()));
    }
    (sender, receiver)
}

async fn run(
    project: Project,
    inbox: mpsc::Receiver<Request>,
    updates: &mpsc::Sender<Update>,
    quit: &mut watch::Receiver<bool>,
) -> Result<()> {
    // Finder launches do not normally inherit the interactive shell's PATH.
    let mut paths: Vec<_> = env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .filter(|p| p.is_absolute())
        .collect();
    if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
        paths.extend([home.join(".cargo/bin"), home.join("go/bin")]);
    }
    paths.extend([
        "/opt/homebrew/bin".into(),
        "/usr/local/bin".into(),
        "/usr/bin".into(),
    ]);
    let mut child = Command::new(project.executable())
        .current_dir(&project.root)
        .env("PATH", env::join_paths(paths)?)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("Start {} in {}", project.server(), project.root.display()))?;
    let stdin = child.stdin.take().context("Missing server stdin")?;
    let stdout = child.stdout.take().context("Missing server stdout")?;
    let (messages, incoming) = mpsc::channel(8);
    // A partial frame must survive selection of an outgoing command.
    let reader = tokio::spawn(async move {
        let mut reader = BufReader::new(stdout);
        loop {
            let frame = read_frame(&mut reader).await;
            let failed = frame.is_err();
            // Drain through EOF even after the session stops handling messages.
            // Closing stdout while gopls flushes late diagnostics can cause SIGPIPE.
            let _ = messages.send(frame).await;
            if failed {
                break;
            }
        }
    });
    let mut session = Session {
        project,
        stdin,
        incoming,
        updates,
        documents: HashMap::new(),
        queries: HashMap::new(),
        sequence: 1,
        incremental: false,
        save_text: false,
    };
    // A window can close during initialization, a blocked write, or shutdown.
    // Bound the entire remaining exchange on quit, independently for each worker.
    let result = tokio::select! {
        result = async {
            let result = session.serve(inbox).await;
            if result.is_ok() {
                // gopls waits for ongoing analysis before replying to shutdown.
                let _ = timeout(TIMEOUT, session.shutdown()).await;
            }
            result
        } => Some(result),
        _ = async {
            let _ = quit.wait_for(|quitting| *quitting).await;
            tokio::time::sleep(Duration::from_secs(4)).await;
        } => None,
    };
    drop(session);
    if result.is_none() || timeout(Duration::from_secs(2), child.wait()).await.is_err() {
        let _ = child.kill().await;
    }
    reader.abort();
    result.unwrap_or(Ok(()))
}

async fn read_frame(reader: &mut (impl AsyncBufRead + Unpin)) -> Result<Value> {
    let mut buf = Vec::new();
    let mut remaining = 8192;
    let mut length = None;
    loop {
        buf.clear();
        let count = (&mut *reader)
            .take(remaining as u64)
            .read_until(b'\n', &mut buf)
            .await?;
        ensure!(count > 0, "Language server closed its output");
        remaining -= count;
        ensure!(remaining > 0 && buf.ends_with(b"\n"), "Invalid LSP headers");
        let line = std::str::from_utf8(&buf)?.trim_end();
        if line.is_empty() {
            break;
        }
        let (key, value) = line.split_once(':').context("Malformed LSP header")?;
        if key.eq_ignore_ascii_case("Content-Length") {
            ensure!(length.is_none(), "Repeated Content-Length");
            length = Some(value.trim().parse::<usize>()?);
        }
    }
    let size = length.context("Missing Content-Length")?;
    ensure!((1..=MAX_FRAME).contains(&size), "Invalid LSP frame length");
    buf.resize(size, 0);
    reader.read_exact(&mut buf).await?;
    Ok(serde_json::from_slice(&buf)?)
}

struct Session<'a> {
    project: Project,
    stdin: ChildStdin,
    incoming: mpsc::Receiver<Result<Value>>,
    updates: &'a mpsc::Sender<Update>,
    documents: HashMap<String, Snapshot>,
    queries: HashMap<u64, (Instant, Reply)>,
    sequence: u64,
    incremental: bool,
    save_text: bool,
}

impl Session<'_> {
    async fn write(&mut self, message: Value) -> Result<()> {
        let body = serde_json::to_vec(&message)?;
        let header = format!("Content-Length: {}\r\n\r\n", body.len());
        timeout(TIMEOUT, async {
            self.stdin.write_all(header.as_bytes()).await?;
            self.stdin.write_all(&body).await
        })
        .await
        .context("Language server stopped reading")??;
        Ok(())
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        self.write(json!({"jsonrpc":"2.0", "method":method, "params":params}))
            .await
    }

    fn folders(&self) -> Result<Value> {
        let root = &self.project.root;
        let uri =
            Url::from_directory_path(root).map_err(|_| anyhow::anyhow!("Invalid project path"))?;
        Ok(json!([{"uri":uri.as_str(), "name":crate::name(root)}]))
    }

    async fn initialize(&mut self) -> Result<()> {
        let folders = self.folders()?;
        self.write(json!({
            "jsonrpc":"2.0", "id":1, "method":"initialize",
            "params":{
                "processId":std::process::id(),
                "clientInfo":{"name":"Tuty","version":env!("CARGO_PKG_VERSION")},
                "rootUri":folders[0]["uri"],
                "workspaceFolders":folders,
                "capabilities":{
                    "general":{"positionEncodings":["utf-16"]},
                    "workspace":{"workspaceFolders":true},
                    "textDocument":{
                        "synchronization":{"didSave":true},
                        "hover":{"contentFormat":["markdown","plaintext"]},
                        "definition":{"linkSupport":true},
                        "publishDiagnostics":{"versionSupport":true}
                    }
                }
            }
        }))
        .await?;
        let result = self.until_response(1).await?;
        let caps = &result["capabilities"];
        ensure!(
            caps["positionEncoding"]
                .as_str()
                .is_none_or(|s| s == "utf-16"),
            "Unsupported server position encoding"
        );
        let mode = &caps["textDocumentSync"];
        self.incremental = mode["change"].as_u64().or_else(|| mode.as_u64()) == Some(2);
        self.save_text = mode["save"]["includeText"] == true;
        self.notify("initialized", json!({})).await?;
        self.updates.send(Update::Ready).await?;
        Ok(())
    }

    async fn shutdown(&mut self) -> Result<()> {
        self.queries.clear();
        self.sequence += 1;
        self.write(json!({"jsonrpc":"2.0", "id":self.sequence, "method":"shutdown"}))
            .await?;
        self.until_response(self.sequence).await?;
        self.write(json!({"jsonrpc":"2.0", "method":"exit"})).await
    }

    async fn until_response(&mut self, id: u64) -> Result<Value> {
        loop {
            let frame = self
                .incoming
                .recv()
                .await
                .context("Language server stopped")??;
            if frame["method"].is_null() && frame["id"] == id {
                return result(frame);
            }
            self.handle(frame).await?;
        }
    }

    async fn serve(&mut self, mut inbox: mpsc::Receiver<Request>) -> Result<()> {
        tokio::select! {
            _ = self.updates.closed() => return Ok(()),
            result = timeout(Duration::from_secs(40), self.initialize()) => {
                result.context("Language server startup timed out")??;
            }
        }
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        loop {
            // All senders belong to the service. Drain its last didSave/didClose
            // in order even when the editor has already stopped receiving updates.
            tokio::select! {
                request = inbox.recv() => match request {
                    Some(request) => self.send(request).await?,
                    None => return Ok(()),
                },
                frame = self.incoming.recv() => self.handle(frame.context("Language server stopped")??).await?,
                _ = tick.tick() => {
                    let expired: Vec<_> = self.queries.iter()
                        .filter(|(_, (deadline, reply))| reply.is_closed() || *deadline <= Instant::now())
                        .map(|(&id,_)| id).collect();
                    for id in expired {
                        if let Some((_, reply)) = self.queries.remove(&id) {
                            let _ = reply.send(Err(anyhow::anyhow!("Request timed out")));
                            self.notify("$/cancelRequest", json!({"id":id})).await?;
                        }
                    }
                }
            }
        }
    }

    async fn handle(&mut self, mut message: Value) -> Result<()> {
        let Some(method) = message["method"].as_str() else {
            if let Some(id) = message["id"].as_u64()
                && let Some((_, reply)) = self.queries.remove(&id)
            {
                let _ = reply.send(result(message));
            }
            return Ok(());
        };
        if let Some(id) = message.get("id") {
            let response = match method {
                "workspace/workspaceFolders" => self.folders()?,
                "workspace/configuration" => {
                    let len = message["params"]["items"].as_array().map_or(0, Vec::len);
                    Value::Array(vec![Value::Null; len])
                }
                "client/registerCapability"
                | "client/unregisterCapability"
                | "window/workDoneProgress/create"
                | "window/showMessageRequest" => Value::Null,
                _ => {
                    return self
                        .write(json!({"jsonrpc":"2.0", "id":id,
                    "error":{"code":-32601,"message":"Unsupported client method"}}))
                        .await;
                }
            };
            return self
                .write(json!({"jsonrpc":"2.0","id":id,"result":response}))
                .await;
        }
        if method == "textDocument/publishDiagnostics" {
            let notice: PublishDiagnosticsParams =
                serde_json::from_value(message["params"].take())?;
            // Servers may encode more characters than url::Url (notably Go's
            // net/url escapes parentheses). Compare the same file URI encoding.
            if let Ok(url) = Url::parse(notice.uri.as_str())
                && let Ok(path) = url.to_file_path()
                && let Ok(uri) = Url::from_file_path(&path)
                && let Some(snapshot) = self.documents.get(uri.as_str())
                && notice.version.is_none_or(|v| v == snapshot.version)
            {
                let _ = self
                    .updates
                    .send(Update::Diagnostics(
                        path,
                        snapshot.version,
                        notice.diagnostics,
                    ))
                    .await;
            }
        }
        Ok(())
    }

    async fn sync(&mut self, doc: Snapshot) -> Result<()> {
        if let Some(old) = self.documents.get(&doc.uri) {
            if old.version >= doc.version {
                return Ok(());
            }
            let edit = if self.incremental {
                change(&old.text, &doc.text)
            } else {
                json!({"text":doc.text.to_string()})
            };
            self.notify(
                "textDocument/didChange",
                json!({
                    "textDocument":{"uri":doc.uri, "version":doc.version},
                    "contentChanges":[edit],
                }),
            )
            .await?;
        } else {
            self.notify(
                "textDocument/didOpen",
                json!({"textDocument":{
                    "uri":doc.uri, "version":doc.version, "languageId":self.project.language,
                    "text":doc.text.to_string()
                }}),
            )
            .await?;
        }
        self.documents.insert(doc.uri.clone(), doc);
        Ok(())
    }

    async fn send(&mut self, request: Request) -> Result<()> {
        match request {
            Request::Reopen(documents) => {
                for doc in documents {
                    self.sync(doc).await?;
                    // Let the server make progress while a large project opens.
                    for _ in 0..self.incoming.len() {
                        let frame = self.incoming.try_recv()??;
                        self.handle(frame).await?;
                    }
                }
                Ok(())
            }
            Request::Sync(doc) => self.sync(doc).await,
            Request::Close(uri) => {
                self.documents.remove(&uri);
                self.notify("textDocument/didClose", json!({"textDocument":{"uri":uri}}))
                    .await
            }
            Request::Save(doc) => {
                let mut params = json!({"textDocument":{"uri":doc.uri}});
                if self.save_text {
                    params["text"] = doc.text.to_string().into();
                }
                self.sync(doc).await?;
                self.notify("textDocument/didSave", params).await
            }
            Request::Query(doc, method, at, reply) => {
                if reply.is_closed() {
                    return Ok(());
                }
                // An outstanding GPUI callback must never resurrect a closed
                // document or navigate in a newly opened generation of it.
                if self
                    .documents
                    .get(&doc.uri)
                    .is_none_or(|open| open.version > doc.version)
                {
                    let _ = reply.send(Err(anyhow::anyhow!("Document changed or closed")));
                    return Ok(());
                }
                if self.queries.len() >= 32 {
                    let _ = reply.send(Err(anyhow::anyhow!("Language server is busy")));
                    return Ok(());
                }
                let params = json!({"textDocument":{"uri":doc.uri}, "position":at});
                self.sync(doc).await?;
                self.sequence += 1;
                self.queries
                    .insert(self.sequence, (Instant::now() + TIMEOUT, reply));
                self.write(
                    json!({"jsonrpc":"2.0","method":method,"id":self.sequence,"params":params}),
                )
                .await
            }
        }
    }
}

fn result(mut frame: Value) -> Result<Value> {
    if let Some(error) = frame.get("error") {
        bail!(
            "{}",
            error["message"]
                .as_str()
                .unwrap_or("Language server request failed")
        );
    }
    Ok(frame["result"].take())
}

/// Collapse all edits during a debounce interval into one replacement on UTF-8 boundaries.
fn change(before: &Rope, after: &Rope) -> Value {
    let a = before.to_string();
    let b = after.to_string();
    let mut start = a.bytes().zip(b.bytes()).take_while(|(a, b)| a == b).count();
    while !a.is_char_boundary(start) {
        start -= 1;
    }
    let mut suffix = a[start..]
        .bytes()
        .rev()
        .zip(b[start..].bytes().rev())
        .take_while(|(a, b)| a == b)
        .count();
    while !a.is_char_boundary(a.len() - suffix) {
        suffix -= 1;
    }
    json!({
        "range":{"start":position(before,start), "end":position(before,a.len()-suffix)},
        "text":&b[start..b.len()-suffix]
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn incremental_changes_respect_surrogates_and_shared_partial_sequences() {
        let a = Rope::from("a🦀界🙂\nxy");
        let b = Rope::from("a🦀畑🙂\nxy");
        assert_eq!(
            change(&a, &b),
            json!({"range":{
            "start":{"line":0,"character":3}, "end":{"line":0,"character":4}
        },"text":"畑"})
        );
        let c = Rope::from("a🦀界🙂\n🦀\nxy");
        assert_eq!(change(&a, &c)["text"], "🦀\n");
        assert_eq!(
            change(&c, &a)["range"]["end"],
            json!({"line":2,"character":0})
        );
        assert_eq!(change(&a, &a)["text"], "");
    }

    #[tokio::test]
    async fn frames_are_bounded_and_length_is_in_bytes() {
        let mut frame: &[u8] =
            "Content-Length: 6\r\nContent-Type: application/json\r\n\r\n\"🦀\"".as_bytes();
        assert_eq!(read_frame(&mut frame).await.unwrap(), "🦀");
        for bad in [
            "Content-Length: 16777217\r\n\r\n",
            "Content-Length: 4\r\nContent-Length: 4\r\n\r\nnull",
            "Content-Length: 6\r\n\r\n{}",
            "Other: 2\r\n\r\n{}",
        ] {
            assert!(read_frame(&mut bad.as_bytes()).await.is_err());
        }
    }
}
