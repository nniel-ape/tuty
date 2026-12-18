use super::{
    super::Shared,
    config::{Config, Hook},
};
use anyhow::{Context, Result, ensure};
use nix::{
    sys::signal::{Signal, killpg},
    unistd::Pid,
};
use std::{path::Path, process::Stdio, sync::Arc, time::Duration};
use tokio::{
    process::Command,
    sync::{broadcast, oneshot},
};
use tuty_protocol::{Event, EventKind, EventTarget};

#[derive(Clone)]
pub(super) struct Invocation {
    pub event: Event,
    pub config: Arc<Config>,
}

pub(in crate::automation) async fn run(
    registry: Shared,
    mut events: broadcast::Receiver<Invocation>,
    mut stop: oneshot::Receiver<()>,
) {
    loop {
        let event = tokio::select! {
            biased;
            _ = &mut stop => return,
            event = events.recv() => event,
        };
        let Invocation { event, config } = match event {
            Ok(invocation) => invocation,
            Err(broadcast::error::RecvError::Lagged(count)) => {
                publish_failure(
                    &registry,
                    EventTarget::default(),
                    "queue",
                    format!("{count} matching events exceeded the hook queue"),
                );
                continue;
            }
            Err(broadcast::error::RecvError::Closed) => return,
        };
        let socket = registry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .socket
            .clone();
        for hook in config
            .hooks
            .iter()
            .filter(|hook| hook.on.matches(&event.kind))
        {
            match execute(hook, &event, &socket, &mut stop).await {
                Ok(true) => {}
                Ok(false) => return,
                Err(error) => {
                    publish_failure(&registry, event.target, &hook.id, format!("{error:#}"))
                }
            }
        }
    }
}

fn publish_failure(registry: &Shared, target: EventTarget, hook: &str, message: String) {
    registry
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .automation
        .publish(
            target,
            EventKind::HookFailed {
                hook: hook.into(),
                message,
            },
        );
}

async fn execute(
    hook: &Hook,
    event: &Event,
    socket: &Path,
    stop: &mut oneshot::Receiver<()>,
) -> Result<bool> {
    let mut command = Command::new(&hook.program);
    command
        .args(&hook.args)
        .current_dir(socket.parent().context("missing runtime directory")?)
        .env("TUTY_SOCKET", socket)
        .env("TUTY_EVENT_JSON", serde_json::to_string(event)?)
        .env_remove("TUTY_SESSION_ID")
        .env_remove("TUTY_WORKSPACE_ID")
        .env_remove("TUTY_SURFACE_ID")
        .process_group(0)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(id) = event.target.session {
        command.env("TUTY_SESSION_ID", id.to_string());
    }
    if let Some(id) = event.target.workspace {
        command.env("TUTY_WORKSPACE_ID", id.to_string());
    }
    if let Some(id) = event.target.surface {
        command.env("TUTY_SURFACE_ID", id.to_string());
    }
    let mut child = command.spawn().context("launch hook")?;
    let result = tokio::select! {
        biased;
        _ = &mut *stop => None,
        result = tokio::time::timeout(Duration::from_secs(5), child.wait()) => Some(result),
    };
    if let Some(Ok(status)) = result {
        let status = status?;
        ensure!(status.success(), "hook returned {status}");
        return Ok(true);
    }
    if let Some(pid) = child.id() {
        let _ = killpg(Pid::from_raw(pid as i32), Signal::SIGKILL);
        let _ = child.start_kill();
    }
    let _ = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;
    ensure!(result.is_none(), "hook exceeded its five-second time limit");
    Ok(false)
}
