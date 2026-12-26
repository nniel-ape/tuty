//! A bounded journal of control events. Terminal contents stay on the text API.

mod config;
mod hooks;
pub(super) mod mailbox;
use super::Shared;
use config::Config;
use hooks::{HookQueue, Invocation};
use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
};

use tuty_protocol::{
    Activity, ActivityUpdate, Event, EventBatch, EventKind, EventTarget, HookList, SessionId,
};

const HISTORY: usize = 512;

pub(super) struct Automation {
    sequence: u64,
    // Helper revision and corresponding journal sequence. The metadata
    // stream can arrive before the synchronous CLI acknowledgement.
    pub bindings: BTreeMap<SessionId, tuty_session::Binding>,
    native: BTreeMap<SessionId, u64>,
    manual: BTreeMap<SessionId, tuty_protocol::AgentStatus>,
    progress: BTreeMap<SessionId, (u64, u64, tuty_protocol::ProgressSource)>,
    hooks: HookQueue,
    config: Config,
    pub config_path: Option<PathBuf>,
    config_error: Option<String>,
    config_revision: u64,
    history: VecDeque<Event>,
    pub activity_revision: u64,
    pub activity: BTreeMap<SessionId, Activity>,
}
impl Automation {
    pub fn new(config_path: Option<PathBuf>) -> Self {
        let (config, config_error) = match config_path
            .as_deref()
            .map_or_else(|| Ok(Config::default()), Config::load)
        {
            Ok(config) => (config, None),
            Err(error) => (Config::default(), Some(format!("{error:#}"))),
        };
        Self {
            sequence: 0,
            bindings: BTreeMap::new(),
            native: BTreeMap::new(),
            manual: BTreeMap::new(),
            progress: BTreeMap::new(),
            hooks: HookQueue::new(&config.hooks),
            config,
            config_path,
            config_error,
            config_revision: 0,
            history: VecDeque::new(),
            activity_revision: 0,
            activity: BTreeMap::new(),
        }
    }

    pub fn commands(&self, revision: Option<u64>) -> Option<tuty_protocol::CommandList> {
        (revision != Some(self.config_revision)).then(|| {
            self.config
                .commands(self.config_revision, self.config_error.clone())
        })
    }

    pub fn reload(&mut self, loaded: anyhow::Result<Config>) -> anyhow::Result<()> {
        let loaded = loaded?;
        self.hooks.reload(&loaded.hooks);
        self.config = loaded;
        self.config_revision += 1;
        self.config_error = None;
        Ok(())
    }

    pub fn hooks(&self) -> HookList {
        HookList {
            path: self.config_path.clone(),
            revision: self.config_revision,
            error: self.config_error.clone(),
            dropped_events: self.hooks.dropped_events,
            hooks: self.hooks.list(&self.config.hooks),
        }
    }

    fn next_hook(&mut self) -> Option<Invocation> {
        self.hooks.next()
    }

    pub fn load(path: &std::path::Path) -> anyhow::Result<Config> {
        Config::load(path)
    }

    pub fn launch(
        &self,
        workspace: tuty_protocol::WorkspaceId,
        id: &str,
    ) -> anyhow::Result<tuty_protocol::Launch> {
        self.config.launch(workspace, id)
    }

    pub fn publish(&mut self, target: EventTarget, kind: EventKind) {
        self.record(target, kind);
        let event = self.history.back().expect("event just recorded");
        if self.hooks.enqueue(&self.config.hooks, event) {
            self.record(
                EventTarget::default(),
                EventKind::HookFailed {
                    hook: "queue".into(),
                    message: "one event exceeded the hook queue".into(),
                },
            );
        }
    }

    fn record(&mut self, target: EventTarget, kind: EventKind) {
        self.sequence += 1;
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(Event {
            sequence: self.sequence,
            target,
            kind,
        });
    }

    pub fn events(&self, after: Option<u64>) -> EventBatch {
        let after = after.unwrap_or(self.sequence);
        let missed = self
            .history
            .front()
            .is_some_and(|first| after.saturating_add(1) < first.sequence)
            || after > self.sequence;
        EventBatch {
            cursor: self.sequence,
            missed,
            events: self
                .history
                .iter()
                .filter(|event| event.sequence > after)
                .cloned()
                .collect(),
        }
    }

    pub fn progress(
        &mut self,
        id: SessionId,
        target: EventTarget,
        snapshot: tuty_protocol::ProgressSnapshot,
        cli_write: bool,
    ) {
        let (revision, sequence, _) = self.progress.get(&id).copied().unwrap_or_default();
        if snapshot.revision == 0 || snapshot.revision < revision {
            return;
        }
        let kind = EventKind::Activity {
            update: ActivityUpdate::Progress {
                progress: snapshot.progress,
                source: snapshot.source,
                reason: snapshot.reason,
            },
        };
        let sequence = if revision < snapshot.revision {
            if snapshot.progress.is_none()
                && self.activity.get(&id).and_then(|a| a.progress).is_none()
            {
                self.progress
                    .insert(id, (snapshot.revision, 0, snapshot.source));
                return;
            }
            self.activity.entry(id).or_default().progress = snapshot.progress;
            self.activity_revision += 1;
            self.record(target, kind.clone());
            self.progress
                .insert(id, (snapshot.revision, self.sequence, snapshot.source));
            self.sequence
        } else {
            sequence
        };
        // Only a successful explicit control request can enqueue a hook.
        // Never trust the source field of a report replayed by Watch.
        if cli_write
            && sequence != 0
            && self.hooks.enqueue(
                &self.config.hooks,
                &Event {
                    sequence,
                    target,
                    kind,
                },
            )
        {
            self.record(
                EventTarget::default(),
                EventKind::HookFailed {
                    hook: "queue".into(),
                    message: "one event exceeded the hook queue".into(),
                },
            );
        }
    }

    pub fn clear_activity(&mut self, id: SessionId, target: EventTarget) {
        self.native.remove(&id);
        self.manual.remove(&id);
        self.bindings.remove(&id);
        if let Some((_, _, source)) = self.progress.remove(&id)
            && self.activity.get(&id).and_then(|a| a.progress).is_some()
        {
            self.record(
                target,
                EventKind::Activity {
                    update: ActivityUpdate::Progress {
                        progress: None,
                        source,
                        reason: Some(tuty_protocol::ClearReason::Exited),
                    },
                },
            );
        }
        if self.activity.remove(&id).is_some() {
            self.activity_revision += 1;
        }
    }

    pub fn update(
        &mut self,
        id: SessionId,
        target: EventTarget,
        update: ActivityUpdate,
    ) -> anyhow::Result<()> {
        if let ActivityUpdate::AgentStatus {
            agent,
            expected: None,
        } = &update
        {
            let manual = tuty_protocol::AgentStatus {
                source: Some(tuty_protocol::AgentSource::Cli),
                state: agent.state,
                ..Default::default()
            };

            self.manual.insert(id, manual.clone());
            if self
                .activity
                .get(&id)
                .and_then(|a| a.agent.as_ref())
                .is_some_and(|a| a.source == Some(tuty_protocol::AgentSource::Osc))
            {
                return Ok(());
            }
            return self.apply(
                id,
                target,
                ActivityUpdate::AgentStatus {
                    agent: manual,
                    expected: None,
                },
                true,
            );
        }
        // Acknowledgements are conditional on the displayed revision. Remember
        // a cleared CLI indicator so a later OSC clear cannot resurrect it.
        self.apply(id, target, update, true)?;
        if let Some(status) = self.activity.get(&id).and_then(|a| a.agent.as_ref())
            && status.source == Some(tuty_protocol::AgentSource::Cli)
            && status.state == tuty_protocol::AgentState::Idle
        {
            self.manual.insert(id, status.clone());
        }
        Ok(())
    }

    pub fn terminal_agent(
        &mut self,
        id: SessionId,
        target: EventTarget,
        status: tuty_protocol::AgentStatus,
    ) {
        if status.revision <= self.native.get(&id).copied().unwrap_or_default() {
            return;
        }
        self.native.insert(id, status.revision);
        let agent = if status.source.is_some() {
            status
        } else {
            self.manual.get(&id).cloned().unwrap_or_default()
        };
        if let Err(error) = self.apply(
            id,
            target,
            ActivityUpdate::AgentStatus {
                agent,
                expected: None,
            },
            false,
        ) {
            eprintln!("terminal status: {error}")
        }
    }
    fn apply(
        &mut self,
        id: SessionId,
        target: EventTarget,
        update: ActivityUpdate,
        invoke_hooks: bool,
    ) -> anyhow::Result<()> {
        match &update {
            ActivityUpdate::AgentStatus { agent, expected } => {
                for value in [&agent.name, &agent.reason].into_iter().flatten() {
                    anyhow::ensure!(
                        value.len() <= 128 && !value.chars().any(char::is_control),
                        "invalid agent metadata"
                    );
                }
                let current = self.activity.get(&id).and_then(|a| a.agent.as_ref());
                if expected.is_some() && current != expected.as_ref() || current == Some(agent) {
                    return Ok(());
                }
            }
            ActivityUpdate::Status { text } | ActivityUpdate::Notification { text } => {
                anyhow::ensure!(
                    text.as_ref().is_none_or(|text| text.len() <= 512 && !text.chars().any(char::is_control)),
                    "activity text must fit in 512 bytes and be printable"
                );
            }
            ActivityUpdate::Progress { .. } => {
                anyhow::bail!("progress must be set by the session owner")
            }
        }
        if matches!(update, ActivityUpdate::Notification { text: None })
            && self
                .activity
                .get(&id)
                .is_none_or(|activity| activity.notification.is_none())
        {
            return Ok(());
        }
        let activity = self.activity.entry(id).or_default();
        match &update {
            ActivityUpdate::AgentStatus { agent, .. } => activity.agent = Some(agent.clone()),
            ActivityUpdate::Status { text } => activity.status.clone_from(text),
            ActivityUpdate::Progress { .. } => unreachable!("checked above"),
            ActivityUpdate::Notification { text } => activity.notification.clone_from(text),
        }
        self.activity_revision += 1;
        if invoke_hooks {
            self.publish(target, EventKind::Activity { update });
        } else {
            self.record(target, EventKind::Activity { update });
        }
        Ok(())
    }
}

pub(super) fn spawn_hooks(
    registry: Shared,
) -> (
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<()>,
) {
    let ready = {
        let mut registry = registry.lock().unwrap_or_else(|e| e.into_inner());
        let ready = registry.automation.hooks.ready.clone();
        registry
            .automation
            .publish(EventTarget::default(), EventKind::AppLaunched);
        ready
    };
    let (stop, signal) = tokio::sync::oneshot::channel();
    (
        stop,
        tokio::spawn(async move { hooks::run(registry, ready, signal).await }),
    )
}

pub(super) fn paste_text(text: String) -> Result<String, super::Failure> {
    if text.is_empty() || text.len() > tuty_protocol::MAX_INPUT || text.contains('\0') {
        return Err(super::invalid(
            "paste requires nonempty UTF-8 text without NUL within the terminal input limit",
        ));
    }
    Ok(text
        .chars()
        .map(|character| match character {
            '\t' | '\r' | '\n' => character,
            character if character.is_ascii_control() => ' ',
            character => character,
        })
        .collect())
}

#[cfg(test)]
mod paste_tests {
    use super::paste_text;

    #[test]
    fn automation_paste_rejects_empty_or_nul_and_preserves_line_breaks_and_tabs() {
        assert!(paste_text(String::new()).is_err());
        assert!(paste_text("abc\0def".into()).is_err());
        assert_eq!(
            paste_text("é\x03\x08\x1b\x1c\x1a\x7f\tB\nC\r\n".into()).unwrap(),
            "é      \tB\nC\r\n"
        );
    }
}

#[test]
fn native_revision_preserves_acknowledgement_and_restores_manual_status() {
    use tuty_protocol::{AgentSource, AgentState, AgentStatus};
    let mut service = Automation::new(None);
    let id = SessionId::new();
    let target = EventTarget {
        session: Some(id),
        ..Default::default()
    };
    let done = AgentStatus {
        source: Some(AgentSource::Osc),
        state: AgentState::Completed,
        revision: 1,
        ..Default::default()
    };
    service.terminal_agent(id, target, done.clone());
    service
        .update(
            id,
            target,
            ActivityUpdate::AgentStatus {
                agent: AgentStatus {
                    state: AgentState::Idle,
                    ..done.clone()
                },
                expected: Some(done.clone()),
            },
        )
        .unwrap();
    service.terminal_agent(id, target, done.clone());
    service
        .update(
            id,
            target,
            ActivityUpdate::AgentStatus {
                agent: AgentStatus {
                    state: AgentState::Failed,
                    ..Default::default()
                },
                expected: None,
            },
        )
        .unwrap();
    assert_eq!(
        service.activity[&id].agent.as_ref().unwrap().state,
        AgentState::Idle
    );
    service.terminal_agent(
        id,
        target,
        AgentStatus {
            revision: 2,
            ..Default::default()
        },
    );
    service.terminal_agent(id, target, done);
    assert_eq!(
        service.activity[&id].agent.as_ref().unwrap().state,
        AgentState::Failed
    );
}
