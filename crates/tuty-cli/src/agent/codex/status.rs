//! Passive listener for the private server's global status broadcasts.
//! Never resume a thread (that would also subscribe us to prompts and approvals).
use super::{RPC_TIMEOUT, Rpc};
use anyhow::{Result, bail};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    time::{sleep, timeout},
};
use tokio_tungstenite::tungstenite::Message;
use tuty_protocol::SessionId;
use uuid::Uuid;

pub(super) async fn observe(
    endpoint: &Path,
    control: &Path,
    id: SessionId,
    pid: u32,
    rpc: Rpc,
    thread: Uuid,
) {
    let mut initial = Some(rpc);
    loop {
        let control = control.to_owned();
        let open =
            tokio::task::spawn_blocking(move || tuty_session::goal_monitor(&control, id, pid));
        if let Ok(Ok(stream)) = open.await
            && let Ok(stream) = UnixStream::from_std(stream)
        {
            let (mut reader, mut writer) = stream.into_split();
            let mut byte = [0];
            tokio::select! {
                _ = reader.read(&mut byte) => {}
                result = listen(endpoint, &mut writer, initial.take(), thread) => {
                    if result.is_ok() { break; }
                }
            }
        }
        initial = None;
        // Only transport retries use a timer. No elapsed time implies a turn ended.
        sleep(Duration::from_secs(2)).await;
    }
}

async fn listen(
    endpoint: &Path,
    stream: &mut tokio::net::unix::OwnedWriteHalf,
    initial: Option<Rpc>,
    thread: Uuid,
) -> Result<()> {
    let mut rpc = if let Some(rpc) = initial {
        rpc
    } else {
        let mut rpc = timeout(RPC_TIMEOUT, Rpc::connect(endpoint)).await??;
        if rpc.first_thread().await? != Some(thread) {
            return Ok(());
        }
        rpc
    };
    let Some(mut state) = std::mem::take(&mut rpc.registration).bind(thread) else {
        return Ok(());
    };
    if state.completed {
        state.pending = Some(fetch_goal(&mut rpc, thread).await?);
    }
    while let Some(frame) = rpc.socket.next().await {
        let Message::Text(text) = frame? else {
            continue;
        };
        let event: Value = serde_json::from_str(text.as_str())?;
        let old = state.quiet;
        match state.apply(thread, &event) {
            Action::Stop => return Ok(()),
            Action::Fetch => {
                state.pending = Some(fetch_goal(&mut rpc, thread).await?);
            }
            Action::None => {}
        }
        if old != state.quiet {
            stream.write_all(&[u8::from(state.quiet)]).await?;
        }
    }
    bail!("Codex status stream closed")
}

// Do not block the event loop awaiting the reply. A new turn invalidates it.
async fn fetch_goal(rpc: &mut Rpc, thread: Uuid) -> Result<u64> {
    rpc.id += 1;
    rpc.send(json!({"id":rpc.id,"method":"thread/goal/get","params":{"threadId":thread}}))
        .await?;
    Ok(rpc.id)
}

/// Registration and the first turn can overlap. Reduce status broadcasts
/// immediately, retaining no payloads and publishing nothing until the sole
/// loaded thread matches. An early idle transition needs a fresh goal snapshot.
#[derive(Default)]
pub(super) struct Registration {
    thread: Option<Uuid>,
    phase: Monitor,
    ambiguous: bool,
}

impl Registration {
    pub(super) fn record(&mut self, event: &Value) {
        let params = &event["params"];
        let id = match event["method"].as_str() {
            Some("thread/started") => &params["thread"]["id"],
            Some("thread/status/changed" | "thread/closed") => &params["threadId"],
            _ => return,
        };
        let Some(id) = id.as_str().and_then(|s| Uuid::parse_str(s).ok()) else {
            self.ambiguous = true;
            return;
        };
        let thread = *self.thread.get_or_insert(id);
        if self.phase.apply(thread, event) == Action::Stop {
            self.ambiguous = true;
        }
    }

    pub(super) fn matches(&self, thread: Uuid) -> bool {
        !self.ambiguous && self.thread.is_none_or(|id| id == thread)
    }

    fn bind(self, thread: Uuid) -> Option<Monitor> {
        self.matches(thread).then_some(self.phase)
    }
}

#[derive(Default)]
struct Monitor {
    running: bool,
    completed: bool,
    pending: Option<u64>,
    quiet: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    None,
    Fetch,
    Stop,
}

impl Monitor {
    fn apply(&mut self, thread: Uuid, event: &Value) -> Action {
        let active_goal = |goal: &Value| {
            goal["status"] == "active"
                && goal["threadId"]
                    .as_str()
                    .and_then(|s| Uuid::parse_str(s).ok())
                    == Some(thread)
        };
        let Some(method) = event["method"].as_str() else {
            if self.pending.is_some() && self.pending == event["id"].as_u64() {
                self.pending = None;
                self.quiet = self.completed && active_goal(&event["result"]["goal"]);
            }
            return Action::None;
        };
        let params = &event["params"];
        let id = match method {
            "thread/started" => &params["thread"]["id"],
            "thread/status/changed"
            | "thread/goal/updated"
            | "thread/goal/cleared"
            | "thread/closed" => &params["threadId"],
            _ => return Action::None,
        };
        // Remote TUIs may not register their current conversation via OSC 7577.
        // Once another thread appears we cannot prove which one is displayed.
        if id.as_str().and_then(|s| Uuid::parse_str(s).ok()) != Some(thread)
            || method == "thread/closed"
        {
            return Action::Stop;
        }
        match method {
            "thread/status/changed" => {
                let status = &params["status"]["type"];
                if status == "idle" && self.running {
                    self.running = false;
                    self.completed = true;
                    return Action::Fetch;
                }
                if status != "idle" {
                    *self = Self {
                        running: status == "active",
                        ..Self::default()
                    };
                }
            }
            "thread/goal/updated" | "thread/goal/cleared" => {
                self.pending = None;
                self.quiet = self.completed
                    && method == "thread/goal/updated"
                    && active_goal(&params["goal"]);
            }
            _ => {}
        }
        Action::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::SinkExt;
    use tokio::net::UnixListener;
    use tokio_tungstenite::{WebSocketStream, accept_async};

    fn status(thread: Uuid, kind: &str) -> Value {
        json!({"method":"thread/status/changed","params":{
            "threadId":thread,"status":{"type":kind,"activeFlags":[]}
        }})
    }

    fn goal(thread: Uuid, kind: &str) -> Value {
        json!({"method":"thread/goal/updated","params":{
            "threadId":thread,"turnId":null,"goal":{"threadId":thread,"status":kind}
        }})
    }

    #[test]
    fn registration_cannot_rebind_after_an_early_thread_change() {
        let first = Uuid::new_v4();
        let replacement = Uuid::new_v4();
        let mut registration = Registration::default();
        registration.record(&status(first, "active"));
        assert!(registration.matches(first));
        assert!(!registration.matches(replacement));
        registration.record(&status(replacement, "idle"));
        assert!(!registration.matches(first));
        assert!(!registration.matches(replacement));
    }

    #[test]
    fn only_a_finished_turn_with_an_active_goal_is_quiet() {
        let thread = Uuid::new_v4();
        let mut m = Monitor::default();
        let active = status(thread, "active");
        let idle = status(thread, "idle");
        let update = goal(thread, "active");
        m.apply(thread, &idle);
        m.apply(thread, &update);
        assert!(!m.quiet);
        m.apply(thread, &active);
        assert_eq!(m.apply(thread, &idle), Action::Fetch);
        assert!(!m.quiet);
        m.pending = Some(1);
        let reply = json!({"id":1,"result":{"goal":{"threadId":thread,"status":"active"}}});
        m.apply(thread, &reply);
        assert!(m.quiet);
        let waiting = json!({"method":"thread/status/changed","params":{
            "threadId":thread,"status":{"type":"active","activeFlags":["waitingOnApproval"]}
        }});
        m.apply(thread, &waiting);
        m.apply(thread, &update);
        assert!(!m.quiet);
        m.apply(thread, &active);
        assert!(!m.quiet);
        m.apply(thread, &idle);
        m.apply(thread, &update);
        assert!(m.quiet);
        for kind in ["paused", "complete", "budgetLimited", "unknown"] {
            m.apply(thread, &goal(thread, kind));
            assert!(!m.quiet);
        }
        m.apply(thread, &update);
        m.apply(
            thread,
            &json!({"method":"thread/goal/cleared","params":{"threadId":thread}}),
        );
        assert!(!m.quiet);
        m.apply(thread, &update);
        m.apply(thread, &status(thread, "systemError"));
        assert!(!m.quiet);
    }

    #[test]
    fn stale_snapshots_reconnects_and_thread_switches_fail_closed() {
        let thread = Uuid::new_v4();
        let mut m = Monitor::default();
        m.apply(thread, &status(thread, "active"));
        m.apply(thread, &status(thread, "idle"));
        m.pending = Some(1);
        m.apply(thread, &status(thread, "active"));
        m.apply(
            thread,
            &json!({"id":1,"result":{"goal":{"threadId":thread,"status":"active"}}}),
        );
        assert!(!m.quiet);
        let mut reconnected = Monitor::default();
        reconnected.apply(thread, &goal(thread, "active"));
        assert!(!reconnected.quiet);
        let other = Uuid::new_v4();
        for event in [
            json!({"method":"thread/started","params":{"thread":{"id":other}}}),
            status(other, "idle"),
            goal(other, "active"),
            json!({"method":"thread/closed","params":{"threadId":thread}}),
        ] {
            assert_eq!(m.apply(thread, &event), Action::Stop);
        }
    }

    #[tokio::test]
    async fn private_status_socket_withdraws_on_disconnect_and_rearms_after_reconnect() {
        async fn receive(ws: &mut WebSocketStream<UnixStream>) -> Value {
            let frame = ws.next().await.unwrap().unwrap();
            serde_json::from_str(frame.to_text().unwrap()).unwrap()
        }
        async fn send(ws: &mut WebSocketStream<UnixStream>, event: Value) {
            ws.send(Message::Text(event.to_string().into()))
                .await
                .unwrap();
        }
        let directory = tempfile::tempdir_in("/tmp").unwrap();
        let endpoint = directory.path().join("agent.sock");
        let listener = UnixListener::bind(&endpoint).unwrap();
        let thread = Uuid::new_v4();
        for completed_early in [false, true] {
            let (mut helper, launcher) = UnixStream::pair().unwrap();
            let (_, mut writer) = launcher.into_split();
            let fixture = async {
                let mut ws = accept_async(listener.accept().await.unwrap().0)
                    .await
                    .unwrap();
                let init = receive(&mut ws).await;
                assert_eq!(init["method"], "initialize");
                send(&mut ws, json!({"id":init["id"],"result":{}})).await;
                assert_eq!(receive(&mut ws).await["method"], "initialized");
                let loaded = receive(&mut ws).await;
                assert_eq!(loaded["method"], "thread/loaded/list");
                send(&mut ws, status(thread, "active")).await;
                if completed_early {
                    send(&mut ws, status(thread, "idle")).await;
                }
                send(
                    &mut ws,
                    json!({"id":loaded["id"],"result":{"data":[thread]}}),
                )
                .await;
                for turn in 0..2 {
                    if turn != 0 || !completed_early {
                        send(&mut ws, status(thread, "idle")).await;
                    }
                    let request = receive(&mut ws).await;
                    assert_eq!(request["method"], "thread/goal/get");
                    assert_eq!(request["params"]["threadId"], thread.to_string());
                    send(&mut ws, json!({"id":request["id"],"result":{"goal":{"threadId":thread,"status":"active"}}})).await;
                    assert_eq!(helper.read_u8().await.unwrap(), 1);
                    send(&mut ws, status(thread, "active")).await;
                    assert_eq!(helper.read_u8().await.unwrap(), 0);
                }
                send(&mut ws, status(thread, "idle")).await;
                send(&mut ws, goal(thread, "active")).await;
                assert_eq!(helper.read_u8().await.unwrap(), 1);
                drop(ws);
                assert_eq!(helper.read(&mut [0]).await.unwrap(), 0);
            };
            let monitor = async {
                assert!(listen(&endpoint, &mut writer, None, thread).await.is_err());
                drop(writer);
            };
            timeout(Duration::from_secs(3), async {
                tokio::join!(monitor, fixture);
            })
            .await
            .unwrap();
        }
    }
}
