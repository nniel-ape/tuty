//! Run the real supervisor against two isolated Unix sockets. No PTY, GUI,
//! Codex account or model endpoint is needed.
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{
    fs,
    os::{
        fd::OwnedFd,
        unix::{fs::PermissionsExt, net::UnixStream as LocalSocket},
    },
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    process::Command,
    time::timeout,
};
use tokio_tungstenite::{WebSocketStream, accept_async, tungstenite::Message as Frame};
use tuty_protocol::{
    ErrorCode, MailboxStatus, Message, MessageBatch, MessageId, Request, Response, SessionId,
    VERSION,
};
use uuid::Uuid;

async fn request(stream: &mut UnixStream) -> Request {
    let len = stream.read_u32().await.unwrap();
    let mut bytes = vec![0; len as usize];
    stream.read_exact(&mut bytes).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

async fn reply(stream: &mut UnixStream, response: Response) {
    let bytes = serde_json::to_vec(&response).unwrap();
    stream.write_u32(bytes.len() as u32).await.unwrap();
    stream.write_all(&bytes).await.unwrap();
}

async fn handshake(control: &UnixListener, server: Uuid) -> UnixStream {
    let mut stream = control.accept().await.unwrap().0;
    assert!(matches!(
        request(&mut stream).await,
        Request::Hello { version: VERSION }
    ));
    reply(
        &mut stream,
        Response::Hello {
            version: VERSION,
            server,
        },
    )
    .await;
    stream
}

async fn claim(control: &UnixListener, server: Uuid, inbox: SessionId) -> UnixStream {
    let mut stream = handshake(control, server).await;
    assert!(matches!(request(&mut stream).await, Request::ClaimMailbox { id } if id == inbox));
    stream
}

async fn read(stream: &mut UnixStream, inbox: SessionId) {
    assert!(
        matches!(request(stream).await, Request::ReadMessages { id, acknowledge: false, all: true } if id == inbox)
    );
}

async fn batch(stream: &mut UnixStream, inbox: SessionId, ids: &[MessageId]) {
    read(stream, inbox).await;
    send_batch(stream, inbox, ids, 0).await;
}

async fn send_batch(
    stream: &mut UnixStream,
    inbox: SessionId,
    ids: &[MessageId],
    remaining: usize,
) {
    reply(
        stream,
        Response::Messages(MessageBatch {
            messages: ids
                .iter()
                .map(|&id| Message {
                    id,
                    from: None,
                    to: inbox,
                    body: "test".into(),
                })
                .collect(),
            remaining,
            ..Default::default()
        }),
    )
    .await;
}

async fn ack(stream: &mut UnixStream, inbox: SessionId, letter: MessageId) {
    assert!(
        matches!(request(stream).await, Request::AcknowledgeMessages { id, messages } if id == inbox && messages == [letter])
    );
}

#[tokio::test]
async fn recovery_holds_a_claim_even_after_an_unclaimed_status() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let socket = dir.path().join("control");
    let control = UnixListener::bind(&socket).unwrap();
    let server = Uuid::new_v4();
    let inbox = SessionId::new();
    let letter = MessageId::new();
    let cli = |action: &str, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_tuty"))
            .env_clear()
            .arg("--socket")
            .arg(&socket)
            .args(["--json", "msg", action, "--as", &inbox.to_string()])
            .args(args)
            .kill_on_drop(true)
            .output()
    };
    timeout(Duration::from_secs(5), async {
        let status = tokio::spawn(cli("status", &[]));
        let mut stream = handshake(&control, server).await;
        assert!(matches!(request(&mut stream).await, Request::MailboxStatus { id } if id == inbox));
        reply(
            &mut stream,
            Response::MailboxStatus(MailboxStatus {
                claimed: false,
                pending: 33,
            }),
        )
        .await;
        let output = status.await.unwrap().unwrap();
        assert!(output.status.success());
        assert_eq!(
            serde_json::from_slice::<Value>(&output.stdout).unwrap(),
            json!({"claimed":false,"pending":33})
        );

        let peek = tokio::spawn(cli("read", &["--all"]));
        let mut stream = handshake(&control, server).await;
        read(&mut stream, inbox).await;
        send_batch(&mut stream, inbox, &[letter], 0).await;
        assert!(peek.await.unwrap().unwrap().status.success());

        let partial = tokio::spawn(cli("read", &["--all"]));
        let mut stream = handshake(&control, server).await;
        read(&mut stream, inbox).await;
        send_batch(&mut stream, inbox, &[letter], 1).await;
        let output = partial.await.unwrap().unwrap();
        assert!(!output.status.success() && output.stdout.is_empty());

        let conflict = cli("read", &["--all", "--ack"]).await.unwrap();
        assert_eq!(conflict.status.code(), Some(2));

        // A listener can arrive between status and recovery. No ack may be
        // sent after a refused claim, even with an older service.
        let guarded = || tokio::spawn(cli("ack", &["--if-unclaimed", &letter.to_string()]));
        let busy = guarded();
        let mut stream = claim(&control, server, inbox).await;
        reply(
            &mut stream,
            Response::error(ErrorCode::Busy, "already claimed"),
        )
        .await;
        assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
        assert!(!busy.await.unwrap().unwrap().status.success());

        let recovered = guarded();
        let mut stream = claim(&control, server, inbox).await;
        reply(&mut stream, Response::Ok).await;
        ack(&mut stream, inbox, letter).await;
        reply(&mut stream, Response::AcknowledgedMessages(vec![letter])).await;
        assert!(recovered.await.unwrap().unwrap().status.success());
        assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
    })
    .await
    .unwrap();
}

type Socket = WebSocketStream<UnixStream>;

async fn rpc(ws: &mut Socket, method: &str, result: Option<Value>) -> Value {
    let frame = ws.next().await.unwrap().unwrap();
    let req: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
    assert_eq!(req["method"], method);
    if let Some(result) = result {
        let reply = json!({"id": req["id"], "result": result});
        ws.send(Frame::Text(reply.to_string().into()))
            .await
            .unwrap();
    }
    req["params"].clone()
}

async fn connect(codex: &UnixListener) -> Socket {
    let mut ws = accept_async(codex.accept().await.unwrap().0).await.unwrap();
    rpc(&mut ws, "initialize", Some(json!({}))).await;
    rpc(&mut ws, "initialized", None).await;
    ws
}

async fn submit(codex: &UnixListener, thread: Uuid, id: MessageId, confirm: bool) {
    let mut ws = connect(codex).await;
    rpc(&mut ws, "thread/turns/list", Some(json!({"data":[]}))).await;
    let receipt = confirm.then(|| json!({"queuedSubmission":{"clientUserMessageId":id}}));
    let params = rpc(&mut ws, "thread/queue/add", receipt).await;
    assert_eq!(params["threadId"], json!(thread));
    assert_eq!(params["clientUserMessageId"], json!(id));
}

async fn exercise(control: UnixListener, codex: UnixListener, inbox: SessionId) -> UnixStream {
    let thread = Uuid::new_v4();
    let mut registration = connect(&codex).await;
    rpc(
        &mut registration,
        "thread/loaded/list",
        Some(json!({"data":[thread]})),
    )
    .await;

    let server = Uuid::new_v4();
    let mut busy = claim(&control, server, inbox).await;
    let start = Instant::now();
    reply(
        &mut busy,
        Response::error(ErrorCode::Busy, "already claimed"),
    )
    .await;
    assert_eq!(busy.read(&mut [0]).await.unwrap(), 0);
    let mut stream = claim(&control, server, inbox).await;
    assert!(start.elapsed() >= Duration::from_millis(80));
    reply(&mut stream, Response::Ok).await;

    let uncertain = MessageId::new();
    batch(&mut stream, inbox, &[uncertain]).await;
    // Lose both read-only connections. Only a fresh peek may retry this letter.
    for _ in 0..2 {
        drop(codex.accept().await.unwrap());
    }
    batch(&mut stream, inbox, &[uncertain]).await;
    submit(&codex, thread, uncertain, false).await;
    read(&mut stream, inbox).await;
    reply(
        &mut stream,
        Response::error(ErrorCode::SessionUnavailable, "recovering"),
    )
    .await;
    assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);

    // Skip the ambiguous mutation across reconnects. Lose the Tuty ack
    // response for the next letter and retry only that ack on the same server.
    let accepted = MessageId::new();
    let mut stream = claim(&control, server, inbox).await;
    reply(&mut stream, Response::Ok).await;
    // Fill the default window, lose the receipt for #33 too, and ensure
    // neither the next poll nor an ack retry resubmits an uncertain ID.
    let mut ids = vec![uncertain];
    for _ in 2..=33 {
        let id = MessageId::new();
        ids.push(id);
        batch(&mut stream, inbox, &ids).await;
        submit(&codex, thread, id, false).await;
    }
    ids.push(accepted);
    batch(&mut stream, inbox, &ids).await;
    submit(&codex, thread, accepted, true).await;
    ack(&mut stream, inbox, accepted).await;
    drop(stream);
    let mut stream = claim(&control, server, inbox).await;
    reply(&mut stream, Response::Ok).await;
    batch(&mut stream, inbox, &ids).await;
    ack(&mut stream, inbox, accepted).await;
    drop(stream);

    // A previous v11 service ignores the new field. Its first 32 must
    // still flow, exposing #33 as acknowledgements release capacity.
    let mut stream = claim(&control, Uuid::new_v4(), inbox).await;
    reply(&mut stream, Response::Ok).await;
    let fresh: Vec<_> = (0..33).map(|_| MessageId::new()).collect();
    for (index, &id) in fresh.iter().enumerate() {
        read(&mut stream, inbox).await;
        let pending = &fresh[index..];
        let count = pending.len().min(32);
        send_batch(&mut stream, inbox, &pending[..count], pending.len() - count).await;
        submit(&codex, thread, id, true).await;
        ack(&mut stream, inbox, id).await;
        reply(&mut stream, Response::AcknowledgedMessages(vec![id])).await;
    }
    read(&mut stream, inbox).await;
    stream // Deliberately stall the last read during shutdown.
}

#[tokio::test]
async fn managed_mail_survives_cli_replacement_and_service_outages() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let root = dir.path();
    let inbox = SessionId::new();
    let socket = root.join("control");
    let control = UnixListener::bind(&socket).unwrap();
    let binary = root.join("tuty");
    fs::copy(env!("CARGO_BIN_EXE_tuty"), &binary).unwrap();
    fs::write(root.join("replacement"), "must never be executed").unwrap();
    let fake = root.join("codex");
    // Replace the executable before the supervisor discovers its thread.
    // The test serves RPCs at the address passed to this placeholder child.
    fs::write(
        &fake,
        r#"#!/bin/sh
set -eu
/bin/mv replacement tuty
for arg do
    case "$arg" in unix://*) echo "${arg#unix://}" >&2 ;; esac
done
exec /bin/sleep 30
"#,
    )
    .unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    let (lifetime, child) = LocalSocket::pair().unwrap();
    let mut supervisor = Command::new(&binary)
        .env_clear()
        .env("HOME", root)
        .env("TUTY_SESSION_ID", inbox.to_string())
        .current_dir(root)
        .arg("--socket")
        .arg(&socket)
        .args(["agent", "codex-server", "--codex"])
        .arg(fake)
        .stdin(Stdio::from(OwnedFd::from(child)))
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let stderr = supervisor.stderr.take().unwrap();
    let fixture = tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        let endpoint = lines.next_line().await.unwrap().unwrap();
        let codex = UnixListener::bind(endpoint).unwrap();
        exercise(control, codex, inbox).await
    });
    let outcome = timeout(Duration::from_secs(15), fixture).await;
    drop(lifetime);
    let status = timeout(Duration::from_secs(2), supervisor.wait())
        .await
        .unwrap()
        .unwrap();
    let mut stream = outcome.unwrap().unwrap();
    assert!(status.success(), "{status}");
    assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
}
