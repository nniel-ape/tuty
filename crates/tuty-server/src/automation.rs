//! A bounded journal of control events. Terminal contents stay on the text API.
mod config;
mod hooks;
use super::Shared;
use config::Config;
use hooks::Invocation;
use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    sync::Arc,
};
use tokio::sync::broadcast;

use tuty_protocol::{
    Activity, ActivityUpdate, Event, EventBatch, EventKind, EventTarget, SessionId,
};

const HISTORY: usize = 512;

pub(super) struct Automation {
    sequence: u64,
    broadcast: broadcast::Sender<Invocation>,
    config: Arc<Config>,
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
            broadcast: broadcast::channel(128).0,
            config: Arc::new(config),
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
        self.config = Arc::new(loaded?);
        self.config_revision += 1;
        self.config_error = None;
        Ok(())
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

    fn subscribe(&self) -> broadcast::Receiver<Invocation> {
        self.broadcast.subscribe()
    }

    pub fn publish(&mut self, target: EventTarget, kind: EventKind) {
        self.sequence += 1;
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        let event = Event {
            sequence: self.sequence,
            target,
            kind,
        };
        if self
            .config
            .hooks
            .iter()
            .any(|hook| hook.on.matches(&event.kind))
        {
            let invocation = Invocation {
                event: event.clone(),
                config: self.config.clone(),
            };
            let _ = self.broadcast.send(invocation);
        }
        self.history.push_back(event);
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

    pub fn clear_activity(&mut self, id: SessionId) {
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
        match &update {
            ActivityUpdate::Status { text } | ActivityUpdate::Notification { text } => {
                anyhow::ensure!(
                    text.as_ref().is_none_or(|text| text.len() <= 512 && !text.chars().any(char::is_control)),
                    "activity text must fit in 512 bytes and be printable"
                );
            }
            ActivityUpdate::Progress { percent } => {
                anyhow::ensure!(
                    percent.is_none_or(|value| value <= 100),
                    "progress must be 0–100"
                );
            }
        }
        let activity = self.activity.entry(id).or_default();
        match &update {
            ActivityUpdate::Status { text } => activity.status.clone_from(text),
            ActivityUpdate::Progress { percent } => activity.progress = *percent,
            ActivityUpdate::Notification { text } => activity.notification.clone_from(text),
        }
        self.activity_revision += 1;
        self.publish(target, EventKind::Activity { update });
        Ok(())
    }
}

pub(super) fn spawn_hooks(
    registry: Shared,
) -> (
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<()>,
) {
    let events = registry
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .automation
        .subscribe();
    let (stop, signal) = tokio::sync::oneshot::channel();
    (stop, tokio::spawn(hooks::run(registry, events, signal)))
}
