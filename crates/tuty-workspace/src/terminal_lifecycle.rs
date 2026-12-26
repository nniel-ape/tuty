//! Registration and observation of terminal owners.
use super::{Registry, Shared, event_target};
use crate::workspace::{Model, Store};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};
use tokio::sync::{Notify, watch};
use tuty_protocol::{EventKind, SessionId, Status};
use tuty_session::Session;

#[derive(Default)]
pub(super) struct Lifecycle {
    launching: HashMap<SessionId, watch::Sender<()>>,
    running: HashSet<SessionId>,
    observing: HashSet<SessionId>,
    awaiting_pid: HashSet<SessionId>,
    refresh: Arc<Notify>,
}

impl Lifecycle {
    pub(super) fn begin_launch(&mut self, id: SessionId) {
        self.launching.insert(id, watch::channel(()).0);
    }

    pub(super) fn finish_launch(&mut self, id: SessionId) {
        self.launching.remove(&id);
    }

    pub(super) fn from_discovered(sessions: &HashMap<SessionId, Arc<Session>>) -> Self {
        let mut lifecycle = Self::default();
        for (&id, session) in sessions {
            let info = session.info();
            if info.status == Status::Running {
                lifecycle.running.insert(id);
                // Only an owned startup placeholder needs a future Started event.
                // Rediscovered live shells have already announced their PID.
                if info.pid == 0 {
                    lifecycle.awaiting_pid.insert(id);
                }
            }
        }
        lifecycle
    }

    pub(super) fn is_running(&self, id: &SessionId) -> bool {
        self.running.contains(id)
    }

    pub(super) fn running_sessions(&self) -> impl Iterator<Item = SessionId> + '_ {
        self.running.iter().copied()
    }

    pub(super) fn refresh_signal(&self) -> Arc<Notify> {
        self.refresh.clone()
    }
}

pub(super) fn refresh(registry: &Shared, store: &Arc<Mutex<Store>>) {
    registry
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .subscribe_sessions(registry, store);
    let store = store.lock().unwrap_or_else(|e| e.into_inner());
    registry
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .observe_exits(&store.model);
}

impl Registry {
    pub(super) fn launch_waiter(&self, id: SessionId) -> Option<watch::Receiver<()>> {
        if let Some(launch) = self.lifecycle.launching.get(&id) {
            return Some(launch.subscribe());
        }
        // A timed-out helper may have started its child before the
        // metadata watcher picked up the first confirmed PID.
        self.lifecycle
            .awaiting_pid
            .contains(&id)
            .then(|| self.changes.subscribe())
    }

    pub(super) fn register(&mut self, session: Arc<Session>) {
        self.lifecycle.running.insert(session.id);
        let pid = session.info().pid;
        if pid == 0 {
            self.lifecycle.awaiting_pid.insert(session.id);
        } else {
            self.automation
                .publish(session.target, EventKind::Started { pid });
        }
        self.sessions.insert(session.id, session);
        self.lifecycle.refresh.notify_one();
    }

    fn observe_start(&mut self, id: SessionId, layout: &Model) {
        if self.lifecycle.awaiting_pid.contains(&id) {
            let session = &self.sessions[&id];
            let info = session.info();
            if info.pid != 0 {
                self.lifecycle.awaiting_pid.remove(&id);
                self.automation.publish(
                    event_target(layout, session),
                    EventKind::Started { pid: info.pid },
                );
            } else if info.status != Status::Running {
                self.lifecycle.awaiting_pid.remove(&id);
            }
        }
    }

    fn subscribe_sessions(&mut self, registry: &Shared, store: &Arc<Mutex<Store>>) {
        for id in self
            .lifecycle
            .running
            .difference(&self.lifecycle.observing)
            .copied()
            .collect::<Vec<_>>()
        {
            let changes = self.changes.clone();
            let refresh = self.lifecycle.refresh.clone();
            if let Some(session) = self.sessions.get(&id) {
                let registry = Arc::downgrade(registry);
                let store = Arc::downgrade(store);
                match session.watch(move |exited, progress| {
                    if let (Some(store), Some(registry)) = (store.upgrade(), registry.upgrade()) {
                        let store = store.lock().unwrap_or_else(|e| e.into_inner());
                        let mut registry = registry.lock().unwrap_or_else(|e| e.into_inner());
                        registry.observe_start(id, &store.model);
                        if let Some((snapshot, agent, binding)) = progress
                            && registry.lifecycle.is_running(&id)
                            && let Some(session) = registry.sessions.get(&id)
                        {
                            let target = event_target(&store.model, session);
                            if let Some(binding) = binding {
                                registry.automation.bindings.insert(id, binding);
                            } else {
                                registry.automation.bindings.remove(&id);
                            }
                            registry.automation.terminal_agent(id, target, agent);
                            if snapshot.revision != 0 {
                                registry.automation.progress(id, target, snapshot, false);
                            }
                        }
                    }
                    changes.send_replace(());
                    if exited {
                        refresh.notify_one();
                    }
                }) {
                    Ok(()) => {
                        self.lifecycle.observing.insert(id);
                    }
                    Err(error) => {
                        eprintln!("watch session: {error}");
                        self.lifecycle.refresh.notify_one();
                    }
                }
            }
        }
        self.lifecycle
            .observing
            .retain(|id| self.lifecycle.running.contains(id));
    }

    fn observe_exits(&mut self, layout: &Model) {
        self.lifecycle.running.retain(|id| {
            // The watcher updates the cache before acquiring the registry.
            // Let it publish the confirmed start before processing a fast exit.
            if self.lifecycle.awaiting_pid.contains(id) {
                return true;
            }
            let session = &self.sessions[id];
            let status = session.status();
            if matches!(status, Status::Running) {
                true
            } else {
                if self.mailboxes.remove(*id) {
                    self.automation.activity_revision += 1;
                }
                self.mailbox_readers.remove(id);
                self.automation
                    .clear_activity(*id, event_target(layout, session));
                self.automation
                    .publish(event_target(layout, session), EventKind::Exited { status });
                false
            }
        });
    }
}
