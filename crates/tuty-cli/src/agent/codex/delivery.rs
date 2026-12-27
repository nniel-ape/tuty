//! Submit mail in order on the initial thread. A steer can take a model or
//! tool boundary to appear in history, so observe receipts independently.
use super::{RPC_TIMEOUT, Rpc, RpcError};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{collections::HashSet, path::Path, time::Duration};
use tokio::{
    task::JoinSet,
    time::{sleep, timeout},
};
use tuty_protocol::{Message, MessageId, SessionId};
use uuid::Uuid;

const MAX_CONFIRMATIONS: usize = 8;

pub(super) fn listen(
    socket: &Path,
    inbox: SessionId,
    endpoint: &Path,
    thread: Uuid,
    peer: Option<SessionId>,
) -> crate::automation::NativeListener {
    let endpoint = endpoint.to_owned();
    let mut submitted = HashSet::new();
    let mut delay = Duration::ZERO;
    let mut confirmations = JoinSet::<(MessageId, Result<()>)>::new();
    crate::automation::run_native(socket, inbox, async move |batch| {
        // IDs remain here even on uncertain outcomes. Never replay a mutation.
        submitted.retain(|id| batch.iter().any(|m| m.id == *id));
        while let Some(done) = confirmations.try_join_next() {
            let (id, result) = done?;
            if !submitted.contains(&id) {
                continue;
            }
            match result {
                Ok(()) => return Ok(Some(id)),
                Err(error) => eprintln!("Tuty mail {id} pending: {error}"),
            }
        }
        let Some((message, steer)) = next_letter(batch, &submitted, confirmations.len()) else {
            return Ok(None);
        };
        ensure!(message.to == inbox, "mail belongs to another Tuty session");
        let id = message.id;
        let Ok((rpc, target)) = prepare(&endpoint, thread, steer).await else {
            // No mutation yet. Re-read the inbox after backing off so that a
            // removed letter cannot be submitted from this stale batch.
            if delay.is_zero() {
                eprintln!("Tuty mail {id} waiting for the Codex app server.");
            }
            delay = (delay * 2).clamp(Duration::from_millis(100), Duration::from_secs(2));
            sleep(delay).await;
            return Ok(None);
        };
        delay = Duration::ZERO;
        submitted.insert(id);
        let body = prompt(message, peer);
        match handoff(rpc, target, thread, &id.to_string(), &body).await {
            Ok(None) => return Ok(Some(id)),
            Ok(Some((mut rpc, mut target))) => {
                // JoinSet cancels observers when the listener stops. Only RPCs
                // have a deadline, not the intervening model or tool work.
                confirmations.spawn(async move {
                    let result = target.confirm(&mut rpc, &id.to_string()).await;
                    (id, result)
                });
            }
            Err(error) => eprintln!("Tuty mail {id} pending: {error}"),
        }
        Ok(None)
    })
}

fn next_letter<'a>(
    batch: &'a [Message],
    submitted: &HashSet<MessageId>,
    confirming: usize,
) -> Option<(&'a Message, bool)> {
    // Uncertain IDs suppress replay, but only live observers occupy slots.
    let message = batch.iter().find(|m| !submitted.contains(&m.id))?;
    Some((message, confirming < MAX_CONFIRMATIONS))
}

fn prompt(message: &Message, peer: Option<SessionId>) -> String {
    match message.from {
        Some(sender) if Some(sender) == peer => format!("Peer: {}", message.body),
        Some(sender) => format!(
            "{}\n\n[Tuty mail {} from session {}. To reply, use the `tuty_mail` tool `send` with `to` set to {}.]",
            message.body, message.id, sender, sender
        ),
        None => format!(
            "{}\n\n[Tuty mail {} from outside a terminal session.]",
            message.body, message.id
        ),
    }
}

// Everything before handoff is read-only. A failed probe permits a fresh
// connection for the queue, or a later retry if Codex is unavailable.
async fn prepare(endpoint: &Path, thread: Uuid, steer: bool) -> Result<(Rpc, Option<Target>)> {
    let probe = async {
        let mut rpc = Rpc::connect(endpoint).await?;
        let target = if steer {
            match Target::probe(&mut rpc, thread).await {
                Err(error) if error.is::<RpcError>() => None,
                result => result?,
            }
        } else {
            None
        };
        Ok::<_, anyhow::Error>((rpc, target))
    };
    match timeout(RPC_TIMEOUT, probe).await {
        Ok(Ok(pair)) => Ok(pair),
        _ => Ok((timeout(RPC_TIMEOUT, Rpc::connect(endpoint)).await??, None)),
    }
}

async fn handoff(
    mut rpc: Rpc,
    target: Option<Target>,
    thread: Uuid,
    id: &str,
    prompt: &str,
) -> Result<Option<(Rpc, Target)>> {
    let params = || {
        json!({
            "threadId": thread,
            "clientUserMessageId": id,
            "input": [{"type":"text","text":prompt}],
        })
    };
    if let Some(target) = target {
        let mut request = params();
        request["expectedTurnId"] = json!(target.turn);
        match timeout(RPC_TIMEOUT, rpc.call("turn/steer", request)).await? {
            Ok(reply) => {
                ensure!(
                    reply["turnId"] == target.turn,
                    "Codex confirmed a different turn"
                );
                return Ok(Some((rpc, target)));
            }
            Err(error)
                if error
                    .downcast_ref::<RpcError>()
                    .is_some_and(|e| declined(&e.0, &target.turn)) => {}
            Err(error) => return Err(error),
        }
    }
    let reply = timeout(RPC_TIMEOUT, rpc.call("thread/queue/add", params())).await??;
    ensure!(
        reply["queuedSubmission"]["clientUserMessageId"] == id,
        "Codex did not confirm the requested mailbox message"
    );
    Ok(None)
}

// Only explicit non-submission permits a second mutation. Codex 0.180 reports
// both finish races as invalid requests without structured error data.
fn declined(error: &Value, turn: &str) -> bool {
    if error["code"] == -32601 {
        return true; // Method not found.
    }
    if error["code"] != -32600 {
        return false;
    }
    if matches!(
        error["data"]["codexErrorInfo"]["activeTurnNotSteerable"]["turnKind"].as_str(),
        Some("review" | "compact")
    ) {
        return true;
    }
    let message = error["message"].as_str().unwrap_or_default();
    message == "no active turn to steer"
        || message
            .strip_prefix(&format!("expected active turn id `{turn}` but found `"))
            .and_then(|id| id.strip_suffix('`'))
            .is_some_and(|id| id != turn && Uuid::parse_str(id).is_ok())
}

async fn latest_turn(rpc: &mut Rpc, thread: Uuid) -> Result<Value> {
    let page = rpc
        .call(
            "thread/turns/list",
            json!({
                "threadId": thread, "limit": 1, "sortDirection":"desc", "itemsView":"notLoaded"
            }),
        )
        .await?;
    let Some([turn]) = page["data"].as_array().map(Vec::as_slice) else {
        return Ok(Value::Null);
    };
    Ok(turn.clone())
}

struct Target {
    thread: Uuid,
    turn: String,
    after: String,
}

impl Target {
    // All probes are read-only. Missing capabilities or incomplete history
    // can safely use the original queue, including the first empty thread.
    async fn probe(rpc: &mut Rpc, thread: Uuid) -> Result<Option<Self>> {
        let header = latest_turn(rpc, thread).await?;
        let Some(turn) = header["id"]
            .as_str()
            .filter(|id| header["status"] == "inProgress" && Uuid::parse_str(id).is_ok())
        else {
            return Ok(None);
        };
        // A previous letter can still be queued after an approval closes.
        // Steer only if the entire queue is known to be empty.
        let queue = rpc
            .call("thread/queue/list", json!({"threadId":thread,"limit":1}))
            .await?;
        if !queue["data"].as_array().is_some_and(Vec::is_empty)
            || queue.get("nextCursor") != Some(&Value::Null)
        {
            return Ok(None);
        }
        let items = rpc
            .call(
                "thread/items/list",
                json!({
                    "threadId":thread, "turnId":turn, "limit":1, "sortDirection":"desc",
                    "deferImages":true, "deferOutput":{"commandExecution":true,"mcpToolCall":true},
                }),
            )
            .await?;
        let last = &items["data"][0];
        let Some(after) = last["item"]["id"]
            .as_str()
            .filter(|id| !id.is_empty() && last["turnId"] == turn)
        else {
            return Ok(None);
        };
        let target = Self {
            thread,
            turn: turn.to_owned(),
            after: after.to_owned(),
        };
        // Some versions support listing items but not object cursors.
        target.following(rpc).await?;
        let reply = rpc.call("thread/read", json!({"threadId":thread})).await?;
        let current = &reply["thread"];
        let status = &current["status"];
        Ok((current["id"] == thread.to_string()
            && current["canAcceptDirectInput"] == true
            && status["type"] == "active"
            && status["activeFlags"].as_array().is_some_and(Vec::is_empty))
        .then_some(target))
    }

    async fn following(&self, rpc: &mut Rpc) -> Result<Vec<Value>> {
        let mut page = rpc
            .call(
                "thread/items/list",
                json!({
                    "threadId":self.thread, "turnId":self.turn, "limit":16, "sortDirection":"asc",
                    "cursor":{"type":"item","itemId":self.after},
                    "deferImages":true, "deferOutput":{"commandExecution":true,"mcpToolCall":true},
                }),
            )
            .await?;
        let entries = page["data"]
            .as_array_mut()
            .context("missing Codex turn items")?;
        for entry in entries.iter() {
            ensure!(
                entry["turnId"] == self.turn
                    && entry["item"]["id"]
                        .as_str()
                        .is_some_and(|id| !id.is_empty() && id != self.after),
                "invalid Codex history cursor"
            );
        }
        Ok(std::mem::take(entries))
    }

    // A successful steer is volatile until Codex records the user item.
    // Interrupting before the next model boundary can discard it entirely.
    // Stay passive. Resuming the conversation would subscribe to approvals.
    async fn confirm(&mut self, rpc: &mut Rpc, id: &str) -> Result<()> {
        let mut delay = Duration::from_millis(100);
        let mut finished = None;
        loop {
            let entries = timeout(RPC_TIMEOUT, self.following(rpc)).await??;
            for entry in &entries {
                let item = &entry["item"];
                if item["type"] == "userMessage" && item["clientId"] == id {
                    return Ok(());
                }
                self.after = item["id"]
                    .as_str()
                    .context("missing Codex item id")?
                    .to_owned();
            }
            if entries.is_empty() {
                // A completion can race the item read. Drain once more after observing it.
                if let Some(reason) = finished {
                    anyhow::bail!("Codex turn {reason} without recording the letter");
                }
                let latest = timeout(RPC_TIMEOUT, latest_turn(rpc, self.thread)).await??;
                if latest["id"] != self.turn {
                    finished = Some("changed");
                } else if latest["status"] != "inProgress" {
                    finished = Some(match latest["status"].as_str() {
                        Some("interrupted") => "interrupted",
                        Some("completed") => "completed",
                        _ => "ended",
                    });
                } else {
                    sleep(delay).await;
                    delay = (delay * 2).min(Duration::from_secs(2));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use tokio::net::UnixListener;
    use tokio_tungstenite::{accept_async, tungstenite::Message as Frame};

    const TURN: &str = "11111111-1111-4111-8111-111111111111";
    const TURNS: &str = "thread/turns/list";
    const ITEMS: &str = "thread/items/list";
    const STEER: &str = "turn/steer";
    const LIST: &str = "thread/queue/list";
    const QUEUE: &str = "thread/queue/add";
    type Step = (&'static str, Value);

    #[test]
    fn interrupted_steers_suppress_replay_without_occupying_slots() {
        let inbox = SessionId::new();
        let batch: Vec<_> = (0..=MAX_CONFIRMATIONS)
            .map(|_| Message {
                id: MessageId::new(),
                from: None,
                to: inbox,
                body: String::new(),
            })
            .collect();
        let submitted = batch[..MAX_CONFIRMATIONS].iter().map(|m| m.id).collect();
        for (confirming, expected) in [(MAX_CONFIRMATIONS, false), (0, true)] {
            let (letter, steer) = next_letter(&batch, &submitted, confirming).unwrap();
            assert_eq!(letter.id, batch[MAX_CONFIRMATIONS].id);
            assert_eq!(steer, expected);
        }
    }

    fn active(flags: Value) -> Vec<Step> {
        vec![
            (
                TURNS,
                json!({"result":{"data":[{"id":TURN,"status":"inProgress"}]}}),
            ),
            (LIST, json!({"result":{"data":[],"nextCursor":null}})),
            (
                ITEMS,
                json!({"result":{"data":[{"turnId":TURN,"item":{"id":"anchor"}}]}}),
            ),
            (ITEMS, json!({"result":{"data":[]}})),
            (
                "thread/read",
                json!({"result":{"thread":{
                    "id":Uuid::nil(),"canAcceptDirectInput":true,
                    "status":{"type":"active","activeFlags":flags}
                }}}),
            ),
        ]
    }

    fn queued() -> Step {
        (
            QUEUE,
            json!({"result":{"queuedSubmission":{"clientUserMessageId":"letter"}}}),
        )
    }

    // Exercise the real transport. Unexpected writes (including a second
    // mutation after an uncertain steer) fail even if the client returns Err.
    async fn check(steps: Vec<Step>, accepted: bool) {
        let directory = tempfile::tempdir_in("/tmp").unwrap();
        let endpoint = directory.path().join("codex.sock");
        let listener = UnixListener::bind(&endpoint).unwrap();
        let adapter = async {
            let (rpc, target) = prepare(&endpoint, Uuid::nil(), true).await.unwrap();
            let result = match handoff(rpc, target, Uuid::nil(), "letter", "Peer: hello").await {
                Ok(Some((mut rpc, mut target))) => target.confirm(&mut rpc, "letter").await,
                Ok(None) => Ok(()),
                Err(e) => Err(e),
            };
            assert_eq!(result.is_ok(), accepted, "{result:?}");
        };
        let fixture = async {
            let mut steps = steps.into_iter();
            let mut cursor = "anchor";
            while !steps.as_slice().is_empty() {
                let mut ws = accept_async(listener.accept().await.unwrap().0)
                    .await
                    .unwrap();
                while let Some(Ok(frame)) = ws.next().await {
                    let request: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
                    let method = request["method"].as_str().unwrap();
                    let mut reply = match method {
                        "initialize" => json!({"result":{}}),
                        "initialized" => continue,
                        _ => {
                            let (expected, response) = steps.next().expect("unexpected RPC");
                            assert_eq!(method, expected);
                            let params = &request["params"];
                            assert_eq!(params["threadId"], Uuid::nil().to_string());
                            if matches!(method, STEER | QUEUE) {
                                assert_eq!(params["clientUserMessageId"], "letter");
                                assert_eq!(params["input"][0]["text"], "Peer: hello");
                                assert_eq!(
                                    params.get("expectedTurnId"),
                                    (method == STEER).then(|| json!(TURN)).as_ref()
                                );
                            }
                            if method == ITEMS {
                                assert_eq!(params["turnId"], TURN);
                                if params["sortDirection"] == "asc" {
                                    assert_eq!(
                                        params["cursor"],
                                        json!({"type":"item","itemId":cursor})
                                    );
                                    if response["result"]["data"][0]["item"]["id"] == "other" {
                                        cursor = "other";
                                    }
                                } else {
                                    assert_eq!(params["limit"], 1);
                                }
                            }
                            response
                        }
                    };
                    if reply.is_null() {
                        // Lost response.
                        break;
                    }
                    reply["id"] = request["id"].clone();
                    ws.send(Frame::Text(reply.to_string().into()))
                        .await
                        .unwrap();
                }
            }
        };
        timeout(Duration::from_secs(3), async {
            tokio::join!(adapter, fixture);
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn idle_blocked_and_unsupported_use_the_queue() {
        check(
            vec![
                (
                    TURNS,
                    json!({"result":{"data":[{"status":"completed","id":TURN}]}}),
                ),
                queued(),
            ],
            true,
        )
        .await;
        check(
            vec![(TURNS, json!({"error":{"code":-32601}})), queued()],
            true,
        )
        .await;
        check(
            vec![
                (TURNS, json!({"result":{"data":[]}})),
                (
                    QUEUE,
                    json!({"result":{"queuedSubmission":{"clientUserMessageId":"different"}}}),
                ),
            ],
            false,
        )
        .await;
        for flag in ["waitingOnApproval", "waitingOnUserInput", "futureFlag"] {
            let mut steps = active(json!([flag]));
            steps.push(queued());
            check(steps, true).await;
        }
    }

    #[tokio::test]
    async fn active_turn_does_not_overtake_a_queued_letter() {
        for page in [
            json!({"data":[{"clientUserMessageId":"earlier"}],"nextCursor":null}),
            json!({"data":[],"nextCursor":"more"}),
            json!({"data":[]}),
        ] {
            let first = active(json!([])).remove(0);
            check(vec![first, (LIST, json!({"result":page})), queued()], true).await;
        }
    }

    #[tokio::test]
    async fn missing_cursor_support_or_disconnected_probe_can_queue() {
        for response in [
            json!({"error":{"code":-32602,"message":"invalid cursor"}}),
            json!({"result":{"data":[{"turnId":TURN,"item":{"id":"anchor"}}]}}),
            Value::Null, // Lost connection before any mutation.
        ] {
            let mut steps = active(json!([]));
            steps.truncate(3);
            steps.extend([(ITEMS, response), queued()]);
            check(steps, true).await;
        }
    }

    #[tokio::test]
    async fn only_explicit_declines_can_fall_back() {
        for error in [
            json!({"code":-32600,"message":"no active turn to steer"}),
            json!({"code":-32600,"message":format!("expected active turn id `{TURN}` but found `{}`",Uuid::new_v4())}),
            json!({"code":-32600,"data":{"codexErrorInfo":{"activeTurnNotSteerable":{"turnKind":"compact"}}}}),
            json!({"code":-32601,"message":"Method not found"}),
        ] {
            let mut steps = active(json!([]));
            steps.extend([(STEER, json!({"error":error})), queued()]);
            check(steps, true).await;
        }
        for uncertain in [
            Value::Null,
            json!({"result":{"turnId":"other"}}),
            json!({"error":{"code":-32600,"message":"unknown"}}),
            json!({"error":{"code":-32601},"result":{}}),
            json!({"error":{"code":-32603,"message":"no active turn to steer"}}),
        ] {
            let mut steps = active(json!([]));
            steps.push((STEER, uncertain));
            check(steps, false).await;
        }
    }

    #[tokio::test]
    async fn cancellation_and_completion_races_require_a_matching_receipt() {
        for recorded in [true, false] {
            let mut steps = active(json!([]));
            let mut items = vec![];
            if recorded {
                items
                    .push(json!({"turnId":TURN,"item":{"type":"userMessage","clientId":"letter","id":"receipt"}}));
            }
            steps.extend([
                (STEER,json!({"result":{"turnId":TURN}})),
                (ITEMS,json!({"result":{"data":[{"turnId":TURN,"item":{"id":"other","type":"userMessage","clientId":"other"}}]}})),
                (ITEMS,json!({"result":{"data":[]}})),
                (TURNS,json!({"result":{"data":[{"id":TURN,"status":"interrupted"}]}})),
                (ITEMS,json!({"result":{"data":items}})),
            ]);
            check(steps, recorded).await;
        }
    }
}
