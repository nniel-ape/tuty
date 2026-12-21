use super::{super::Shared, config::Hook};
use anyhow::{Context, Result, ensure};
use nix::{
    sys::signal::{Signal, killpg},
    unistd::Pid,
};
use std::{
    collections::{BTreeMap, VecDeque},
    path::Path,
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{
    process::Command,
    sync::{Notify, oneshot},
};
use tuty_protocol::{Event, EventKind, HookInfo, HookRuntime};

const QUEUE_LIMIT: usize = 128;

struct HookState {
    definition: Arc<Hook>,
    runtime: HookRuntime,
}

struct PendingEvent {
    event: Arc<Event>,
    hooks: VecDeque<Arc<Hook>>,
}

pub(super) struct Invocation {
    event: Arc<Event>,
    hook: Arc<Hook>,
}

#[derive(Default)]
pub(super) struct HookQueue {
    active: BTreeMap<String, HookState>,
    pending: VecDeque<PendingEvent>,
    pub ready: Arc<Notify>,
    pub dropped_events: u64,
}

impl HookQueue {
    pub fn new(definitions: &[Hook]) -> Self {
        let mut queue = Self::default();
        queue.reload(definitions);
        queue
    }

    pub fn reload(&mut self, definitions: &[Hook]) {
        self.active
            .retain(|_, state| definitions.contains(&state.definition));
        for hook in definitions {
            self.active
                .entry(hook.id.clone())
                .or_insert_with(|| HookState {
                    definition: Arc::new(hook.clone()),
                    runtime: HookRuntime::default(),
                });
        }
        self.pending.retain_mut(|event| {
            event.hooks.retain(|hook| {
                self.active
                    .get(&hook.id)
                    .is_some_and(|state| Arc::ptr_eq(hook, &state.definition))
            });
            !event.hooks.is_empty()
        });
    }

    pub fn list(&self, definitions: &[Hook]) -> Vec<HookInfo> {
        definitions
            .iter()
            .map(|hook| {
                let state = &self.active[&hook.id];
                let mut runtime = state.runtime.clone();
                runtime.pending = self
                    .pending
                    .iter()
                    .filter(|event| {
                        event
                            .hooks
                            .iter()
                            .any(|hook| Arc::ptr_eq(hook, &state.definition))
                    })
                    .count();
                HookInfo {
                    id: hook.id.clone(),
                    on: hook.on.name().into(),
                    runtime,
                }
            })
            .collect()
    }

    /// The oldest waiting event is dropped at capacity. An invocation already
    /// taken by the worker is independent of the queue.
    pub fn enqueue(&mut self, definitions: &[Hook], event: &Event) -> bool {
        let hooks: VecDeque<_> = definitions
            .iter()
            .filter(|hook| hook.on.matches(&event.kind))
            .map(|hook| self.active[&hook.id].definition.clone())
            .collect();
        if hooks.is_empty() {
            return false;
        }
        let dropped = self.pending.len() == QUEUE_LIMIT;
        if dropped {
            let oldest = self.pending.pop_front().expect("full hook queue");
            for hook in oldest.hooks {
                self.active
                    .get_mut(&hook.id)
                    .expect("queued hook is active")
                    .runtime
                    .dropped += 1;
            }
            self.dropped_events += 1;
        }
        self.pending.push_back(PendingEvent {
            event: Arc::new(event.clone()),
            hooks,
        });
        self.ready.notify_one();
        dropped
    }

    pub fn next(&mut self) -> Option<Invocation> {
        let pending = self.pending.front_mut()?;
        let hook = pending.hooks.pop_front().expect("pending event has a hook");
        let event = pending.event.clone();
        if pending.hooks.is_empty() {
            self.pending.pop_front();
        }
        self.active
            .get_mut(&hook.id)
            .expect("queued hook is active")
            .runtime
            .running_sequence = Some(event.sequence);
        Some(Invocation { event, hook })
    }

    fn finish(&mut self, hook: &Arc<Hook>, result: &Result<bool>, failure: Option<&String>) {
        let Some(state) = self
            .active
            .get_mut(&hook.id)
            .filter(|state| Arc::ptr_eq(hook, &state.definition))
        else {
            return;
        };
        state.runtime.running_sequence = None;
        if let Some(message) = failure {
            state.runtime.failures += 1;
            state.runtime.last_failure = Some(message.clone());
        } else if matches!(result, Ok(true)) {
            state.runtime.completed += 1;
            state.runtime.last_failure = None;
        }
    }
}

async fn take_next(registry: &Shared, ready: &Notify) -> Invocation {
    loop {
        if let Some(invocation) = registry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .automation
            .next_hook()
        {
            return invocation;
        }
        ready.notified().await;
    }
}

pub(in crate::automation) async fn run(
    registry: Shared,
    ready: Arc<Notify>,
    mut stop: oneshot::Receiver<()>,
) {
    let socket = registry
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .socket
        .clone();
    loop {
        let Invocation { event, hook } = tokio::select! {
            biased;
            _ = &mut stop => return,
            invocation = take_next(&registry, &ready) => invocation,
        };
        let result = execute(&hook, &event, &socket, &mut stop).await;
        let failure = result.as_ref().err().map(|error| format!("{error:#}"));
        let mut registry = registry.lock().unwrap_or_else(|e| e.into_inner());
        registry
            .automation
            .hooks
            .finish(&hook, &result, failure.as_ref());
        if let Some(message) = failure {
            registry.automation.publish(
                event.target,
                EventKind::HookFailed {
                    hook: hook.id.clone(),
                    message,
                },
            );
        }
        if matches!(result, Ok(false)) {
            return;
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::automation::config::Trigger;

    fn definition(id: &str, program: &str) -> Hook {
        Hook {
            id: id.into(),
            on: Trigger::Layout,
            program: program.into(),
            args: Vec::new(),
        }
    }

    fn event(sequence: u64) -> Event {
        Event {
            sequence,
            target: Default::default(),
            kind: EventKind::Layout { revision: sequence },
        }
    }

    #[test]
    fn replacement_drops_waiting_calls_and_old_completion() {
        let old = [
            definition("replace", "/usr/bin/false"),
            definition("keep", "/usr/bin/true"),
        ];
        let mut queue = HookQueue::new(&old);
        queue.enqueue(&old, &event(1));
        queue.enqueue(&old, &event(2));
        let running = queue.next().unwrap();
        assert_eq!(running.hook.id, "replace");
        assert_eq!(queue.list(&old)[0].runtime.pending, 1);
        assert_eq!(queue.list(&old)[1].runtime.pending, 2);

        let new = [definition("replace", "/usr/bin/true"), old[1].clone()];
        queue.reload(&new);
        queue.finish(&running.hook, &Ok(true), None);
        assert_eq!(queue.list(&new)[0].runtime.completed, 0);
        assert_eq!(queue.list(&new)[0].runtime.pending, 0);
        for sequence in [1, 2] {
            let next = queue.next().unwrap();
            assert_eq!(next.event.sequence, sequence);
            assert_eq!(next.hook.id, "keep");
            queue.finish(&next.hook, &Ok(true), None);
        }
        assert!(queue.next().is_none());
        assert_eq!(queue.list(&new)[1].runtime.completed, 2);
    }

    #[test]
    fn overflow_counts_and_drops_the_oldest_waiting_event() {
        let definitions = [definition("layout", "/usr/bin/true")];
        let mut queue = HookQueue::new(&definitions);
        for sequence in 1..=QUEUE_LIMIT {
            assert!(!queue.enqueue(&definitions, &event(sequence as u64)));
        }
        assert!(queue.enqueue(&definitions, &event(QUEUE_LIMIT as u64 + 1)));
        assert_eq!(queue.dropped_events, 1);
        assert_eq!(queue.list(&definitions)[0].runtime.pending, QUEUE_LIMIT);
        assert_eq!(queue.list(&definitions)[0].runtime.dropped, 1);
        assert_eq!(queue.next().unwrap().event.sequence, 2);
    }
}
