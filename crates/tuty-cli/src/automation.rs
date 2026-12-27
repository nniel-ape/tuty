mod listener;
pub(crate) use listener::{NativeListener, run_native};

use super::{environment_id, output_json, session_id};
use anyhow::{Context, Result, bail};
use clap::Subcommand;
use std::{
    ffi::OsString,
    io::{self, Read, Write},
    path::Path,
    time::Duration,
};
use tuty_client::Client;
use tuty_protocol::{
    ActivityUpdate, EventKind, MessageBatch, MessageId, MessageTarget, Request, Response,
    SessionId, Status, WorkspaceId,
};

#[derive(clap::Args)]
pub(super) struct EventOptions {
    /// Replay events strictly after this sequence before following.
    #[arg(long)]
    after: Option<u64>,
    /// Server instance from a previous JSON event batch.
    #[arg(long, requires = "after")]
    run: Option<String>,
    /// Event topics such as message, status, or pane.focused.
    #[arg(long = "kind", value_delimiter = ',')]
    kinds: Vec<String>,
    /// Maximum matching events per batch.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=512))]
    limit: Option<u32>,
    #[arg(long)]
    once: bool,
}

#[derive(Subcommand)]
pub(super) enum HookOperation {
    List,
    Reload,
}

#[derive(Subcommand)]
pub(super) enum MessageOperation {
    /// Queue a message without writing to the destination terminal.
    #[command(group(clap::ArgGroup::new("destination").required(true).multiple(true).args(["to", "workspace", "all", "peer"])),
        group(clap::ArgGroup::new("content").required(true).args(["text", "stdin"])))]
    Send {
        #[arg(long, conflicts_with_all = ["workspace", "all", "peer"])]
        to: Vec<SessionId>,
        #[arg(long)]
        workspace: Option<WorkspaceId>,
        /// Send to every other live session, or limit the broadcast with --workspace.
        #[arg(long)]
        all: bool,
        #[arg(long, conflicts_with_all = ["workspace", "all"])]
        peer: bool,
        #[arg(long = "as")]
        sender: Option<SessionId>,
        text: Option<String>,
        #[arg(long)]
        stdin: bool,
    },
    /// Show listener ownership and pending count without reading message bodies.
    Status {
        #[arg(long = "as")]
        id: Option<SessionId>,
    },
    /// Peek at the oldest 32 messages. Use ack after the recipient has accepted them.
    Read {
        #[arg(long = "as")]
        id: Option<SessionId>,
        /// Peek at the entire mailbox (up to 256 messages).
        #[arg(long, conflicts_with = "ack")]
        all: bool,
        /// Remove exactly the returned messages before printing them.
        #[arg(long)]
        ack: bool,
        #[arg(long)]
        wait: bool,
        #[arg(long, requires = "wait")]
        timeout: Option<u32>,
    },
    /// Deliver mailbox messages to a local agent adapter until it exits with an error.
    Listen {
        #[arg(long = "as")]
        id: Option<SessionId>,
        /// Exit after handing off one message successfully.
        #[arg(long)]
        once: bool,
        /// Maximum seconds for one adapter invocation.
        #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u32).range(1..))]
        handler_timeout: u32,
        /// Adapter executable and arguments. Reads one JSON message on stdin.
        #[arg(required = true, last = true, num_args = 1..)]
        handler: Vec<OsString>,
    },
    /// Remove only the specified message IDs.
    Ack {
        #[arg(long = "as")]
        id: Option<SessionId>,
        /// Refuse if a listener owns the mailbox.
        #[arg(long)]
        if_unclaimed: bool,
        #[arg(required = true)]
        messages: Vec<MessageId>,
    },
}

pub(super) fn hooks(client: &mut Client, command: HookOperation, json: bool) -> Result<()> {
    let request = match command {
        HookOperation::List => Request::ListHooks,
        HookOperation::Reload => Request::ReloadHooks,
    };
    let Response::Hooks(hooks) = client.request(request)? else {
        bail!("expected hook list");
    };
    if json {
        output_json(&hooks)?;
    } else {
        if let Some(path) = hooks.path {
            println!("{}", path.display());
        }
        for hook in hooks.hooks {
            let running = if hook.runtime.running_sequence.is_some() {
                "running"
            } else {
                "idle"
            };
            println!(
                "{}  {}  {running}  {} pending  {} completed  {} failed  {} dropped",
                hook.id,
                hook.on,
                hook.runtime.pending,
                hook.runtime.completed,
                hook.runtime.failures,
                hook.runtime.dropped
            );
            if let Some(message) = hook.runtime.last_failure {
                println!("  {message}");
            }
        }
        if hooks.dropped_events > 0 {
            println!("{} events exceeded the hook queue", hooks.dropped_events);
        }
    }
    if let Some(error) = hooks.error {
        bail!("{error}");
    }
    Ok(())
}

pub(super) fn messages(
    mut client: Client,
    socket: &Path,
    action: MessageOperation,
    json: bool,
) -> Result<()> {
    match action {
        MessageOperation::Send {
            to,
            workspace,
            all,
            peer,
            sender,
            text,
            stdin,
        } => {
            let from = match sender {
                Some(id) => Some(id),
                None => environment_id("TUTY_SESSION_ID")?,
            };
            let target = if peer {
                MessageTarget::Peer
            } else if let Some(id) = workspace {
                MessageTarget::Workspace { id }
            } else if all {
                MessageTarget::All
            } else {
                MessageTarget::Sessions { ids: to }
            };
            let mut body = text.unwrap_or_default();
            if stdin {
                io::stdin().take(65537).read_to_string(&mut body)?;
            }
            let Response::MessageDelivery(delivery) =
                client.request(Request::SendMessage { from, target, body })?
            else {
                bail!("expected message delivery result");
            };
            if json {
                output_json(&delivery)?;
            } else {
                println!("{}", delivery.id);
                for (id, error) in &delivery.rejected {
                    eprintln!("{id}: {error:?}");
                }
            }
            if !delivery.rejected.is_empty() {
                bail!("one or more recipients rejected the message");
            }
        }
        MessageOperation::Status { id } => {
            let id = session_id(id)?;
            let Response::MailboxStatus(status) = client.request(Request::MailboxStatus { id })?
            else {
                bail!("expected mailbox status");
            };
            if json {
                output_json(&status)?;
            } else {
                println!("claimed={} pending={}", status.claimed, status.pending);
            }
        }
        MessageOperation::Read {
            id, ack, all, wait, ..
        } => {
            let id = session_id(id)?;
            let batch = read_messages(&mut client, id, ack, all, wait)?;
            if ack {
                let ids = batch.messages.iter().map(|message| message.id);
                anyhow::ensure!(
                    batch
                        .acked
                        .as_ref()
                        .is_some_and(|acked| acked.iter().copied().eq(ids)),
                    "mailbox did not acknowledge the returned batch"
                );
            }
            if json {
                output_json(&batch)?;
            } else if !ack {
                for message in batch.messages {
                    let from = message
                        .from
                        .map_or_else(|| "outside Tuty".into(), |id| id.to_string());
                    println!("{} from {from}\n{}", message.id, message.body);
                }
                if batch.remaining > 0 {
                    eprintln!("{} more pending", batch.remaining);
                }
            }
        }
        MessageOperation::Listen {
            id,
            once,
            handler_timeout,
            handler,
        } => {
            let id = session_id(id)?;
            listener::run(
                client,
                socket,
                id,
                &handler,
                once,
                Duration::from_secs(u64::from(handler_timeout)),
            )?;
        }
        MessageOperation::Ack {
            id,
            messages,
            if_unclaimed,
        } => {
            let id = session_id(id)?;
            // Hold the exclusive claim through the ack on this same connection.
            // Older services would silently ignore an extra field on an ack.
            if if_unclaimed
                && !matches!(client.request(Request::ClaimMailbox { id })?, Response::Ok)
            {
                bail!("expected a mailbox claim");
            }
            let Response::AcknowledgedMessages(removed) =
                client.request(Request::AcknowledgeMessages { id, messages })?
            else {
                bail!("expected acknowledged message IDs");
            };
            if json {
                output_json(&removed)?;
            } else {
                for id in removed {
                    println!("{id}");
                }
            }
        }
    }
    Ok(())
}

fn read_messages(
    client: &mut Client,
    id: SessionId,
    acknowledge: bool,
    all: bool,
    wait: bool,
) -> Result<MessageBatch> {
    loop {
        let Response::Messages(batch) = client.request(Request::ReadMessages {
            id,
            acknowledge,
            all,
        })?
        else {
            bail!("expected mailbox contents");
        };
        if all && batch.remaining > 0 {
            bail!("the running Tuty service returned only part of the mailbox");
        }
        if !wait || !batch.messages.is_empty() {
            return Ok(batch);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

pub(super) fn wait_session(
    client: &mut Client,
    id: SessionId,
    until: &[String],
    exit: bool,
    json: bool,
) -> Result<()> {
    let Response::SessionObservation {
        mut cursor,
        process,
        activity,
    } = client.request(Request::ObserveSession { id })?
    else {
        bail!("expected session observation");
    };
    let status = activity.unwrap_or_else(|| "idle".into());
    let result = if process != Status::Running {
        exit.then_some(ActivityWait::Exited(process))
            .context("session has exited")?
    } else if !exit && until.contains(&status) {
        ActivityWait::Status(status)
    } else {
        'wait: loop {
            let Response::EventBatch(batch) = client.request(Request::Events {
                after: Some(cursor),
            })?
            else {
                bail!("expected event batch");
            };
            if batch.missed {
                bail!("event history gap while waiting for session {id}");
            }
            cursor = batch.cursor;
            for event in batch
                .events
                .into_iter()
                .filter(|event| event.target.session == Some(id))
            {
                match event.kind {
                    EventKind::Exited { status } if exit => {
                        break 'wait ActivityWait::Exited(status);
                    }
                    EventKind::Exited { .. } => bail!("session has exited"),
                    EventKind::Activity {
                        update: ActivityUpdate::Status { text },
                    } if !exit => {
                        let status = text.unwrap_or_else(|| "idle".into());
                        if until.contains(&status) {
                            break 'wait ActivityWait::Status(status);
                        }
                    }
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    match result {
        ActivityWait::Status(status) if !json => println!("{status}"),
        ActivityWait::Status(status) => {
            output_json(&serde_json::json!({ "id": id, "status": status }))?
        }
        ActivityWait::Exited(status) if json => {
            output_json(&serde_json::json!({ "id": id, "status": status }))?
        }
        ActivityWait::Exited(Status::Exited { code }) => println!("{code}"),
        ActivityWait::Exited(Status::Failed { message }) => bail!("{message}"),
        ActivityWait::Exited(Status::Running) => {
            unreachable!("wait completed with a running process")
        }
    }
    Ok(())
}

enum ActivityWait {
    Status(String),
    Exited(Status),
}

pub(super) fn events(client: &mut Client, options: EventOptions, json: bool) -> Result<()> {
    const TOPICS: &[&str] = &[
        "app.launched",
        "session.selected",
        "pane.focused",
        "started",
        "exited",
        "layout",
        "status",
        "progress",
        "notification",
        "agent_status",
        "message",
        "hook_failed",
        "activity",
    ];
    for kind in &options.kinds {
        if !TOPICS.contains(&kind.as_str()) {
            bail!("unknown event kind: {kind}");
        }
    }
    let instance = client.server.to_string();
    if options
        .run
        .as_ref()
        .is_some_and(|run| !run.eq_ignore_ascii_case(&instance))
    {
        bail!("event run changed; refresh the workspace tree before resuming");
    }
    let mut after = options.after;
    loop {
        let Response::EventBatch(mut batch) = client.request(Request::Events { after })? else {
            bail!("expected event batch");
        };
        batch.events.retain(|event| {
            options.kinds.is_empty()
                || options.kinds.iter().any(|kind| {
                    kind == event.kind.topic()
                        || kind == "activity" && matches!(event.kind, EventKind::Activity { .. })
                })
        });
        if let Some(limit) = options
            .limit
            .map(|limit| limit as usize)
            .filter(|limit| batch.events.len() > *limit)
        {
            batch.events.truncate(limit);
            batch.cursor = batch.events[limit - 1].sequence;
        }
        if options.once && json {
            return output_json(&serde_json::json!({
                "run": instance,
                "cursor": batch.cursor,
                "missed": batch.missed,
                "events": batch.events,
            }));
        }
        if batch.missed {
            bail!("event history gap; refresh the workspace tree before resuming");
        }
        let empty = batch.events.is_empty();
        for event in batch.events {
            if json {
                output_json(&event)?;
            } else {
                println!("{}  {:?}  {:?}", event.sequence, event.target, event.kind);
            }
        }
        io::stdout().flush()?;
        if options.once {
            return Ok(());
        }
        after = Some(batch.cursor);
        if empty {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}
