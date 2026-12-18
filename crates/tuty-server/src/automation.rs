//! A bounded journal of control events. Terminal contents stay on the text API.
use std::collections::{BTreeMap, VecDeque};
use tuty_protocol::{
    Activity, ActivityUpdate, Event, EventBatch, EventKind, EventTarget, SessionId,
};

const HISTORY: usize = 512;

#[derive(Default)]
pub(super) struct Automation {
    sequence: u64,
    history: VecDeque<Event>,
    pub activity_revision: u64,
    pub activity: BTreeMap<SessionId, Activity>,
}
impl Automation {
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
