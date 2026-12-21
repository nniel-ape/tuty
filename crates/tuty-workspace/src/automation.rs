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
    let ready = {
        let mut registry = registry.lock().unwrap_or_else(|e| e.into_inner());
        let ready = registry.automation.hooks.ready.clone();
        registry
            .automation
            .publish(EventTarget::default(), EventKind::AppLaunched);
        ready
    };
    let (stop, signal) = tokio::sync::oneshot::channel();
    (stop, tokio::spawn(hooks::run(registry, ready, signal)))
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
