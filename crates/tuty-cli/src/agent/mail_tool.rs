//! A narrow stdio MCP capability for sending local Tuty mail from an agent.
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, Read, Write},
    path::Path,
};
use tuty_client::Client;
use tuty_protocol::{MAX_INPUT, MessageTarget, Request, Response, SessionId};

pub(super) fn serve(socket: &Path, session: SessionId, peer: Option<SessionId>) -> Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let max_frame = (MAX_INPUT * 6 + 16 * 1024) as u64;
    loop {
        let mut line = String::new();
        if (&mut input).take(max_frame).read_line(&mut line)? == 0 {
            return Ok(());
        }
        ensure!(line.ends_with('\n'), "incomplete or oversized MCP message");
        let request: Value = serde_json::from_str(&line)?;
        let Some(id) = request.get("id") else {
            continue;
        };
        let result = match request["method"].as_str() {
            Some("initialize") => {
                let version = request["params"]["protocolVersion"]
                    .as_str()
                    .filter(|version| {
                        matches!(
                            *version,
                            "2024-11-05" | "2025-03-26" | "2025-06-18" | "2025-11-25"
                        )
                    })
                    .unwrap_or("2025-11-25");
                json!({"protocolVersion": version, "capabilities": {"tools": {}},
                       "serverInfo": {"name": "tuty_mail", "version": env!("CARGO_PKG_VERSION")}})
            }
            Some("ping") => json!({}),
            Some("tools/list") => json!({"tools": [{
                "name": "send",
                "description": "Queue a text message for another live Tuty session. Omit to for the configured peer or current split partner.",
                "inputSchema": {"type": "object", "required": ["text"], "additionalProperties": false,
                    "properties": {"text": {"type": "string"}, "to": {"type": "string", "format": "uuid"}}},
            }]}),
            Some("tools/call") => {
                let (text, failed) = match send(socket, session, peer, &request["params"]) {
                    Ok(text) => (text, false),
                    Err(error) => (format!("{error:#}"), true),
                };
                json!({"content": [{"type": "text", "text": text}], "isError": failed})
            }
            _ => {
                reply(
                    &mut output,
                    json!({"jsonrpc": "2.0", "id": id,
                                          "error": {"code": -32601, "message": "Method not found"}}),
                )?;
                continue;
            }
        };
        reply(
            &mut output,
            json!({"jsonrpc": "2.0", "id": id, "result": result}),
        )?;
    }
}

fn reply(output: &mut impl Write, response: Value) -> Result<()> {
    serde_json::to_writer(&mut *output, &response)?;
    writeln!(output)?;
    output.flush()?;
    Ok(())
}

fn send(
    socket: &Path,
    session: SessionId,
    peer: Option<SessionId>,
    params: &Value,
) -> Result<String> {
    ensure!(params["name"] == "send", "unknown mailbox tool");
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Arguments {
        text: String,
        to: Option<SessionId>,
    }
    let arguments =
        Arguments::deserialize(&params["arguments"]).context("invalid mailbox tool arguments")?;
    let target = arguments
        .to
        .or(peer)
        .map_or(MessageTarget::Peer, |id| MessageTarget::Sessions {
            ids: vec![id],
        });
    let mut client = Client::connect(socket)?;
    let Response::MessageDelivery(delivery) = client.request(Request::SendMessage {
        from: Some(session),
        target,
        body: arguments.text,
    })?
    else {
        anyhow::bail!("expected a mailbox delivery result");
    };
    ensure!(
        delivery.rejected.is_empty() && delivery.queued.len() == 1,
        "target did not accept the message: {:?}",
        delivery.rejected
    );
    Ok("Message queued".into())
}
