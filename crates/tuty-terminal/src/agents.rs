//! Terminal-local status records. Resume reports are opaque until verified by the PTY owner.
use tuty_protocol::{AgentState, AgentStatus};

#[derive(Default)]
pub struct Reports {
    root: Option<AgentStatus>,
    dialogs: Vec<(String, AgentStatus)>,
    revision: u64,
    acknowledged: Option<u64>,
    resume: Option<String>,
    goal_active: bool,
}
impl Reports {
    pub fn status(&self) -> AgentStatus {
        let mut status = self
            .dialogs
            .last()
            .map(|(_, s)| s)
            .or(self.root.as_ref())
            .cloned()
            .unwrap_or_default();
        if self.acknowledged == Some(self.revision) {
            status.state = AgentState::Idle;
        }
        if self.goal_active && self.dialogs.is_empty() && status.state == AgentState::Working {
            status.state = AgentState::GoalActive;
        }
        status.revision = self.revision;
        status
    }
    /// Only refine a live root report. Scoped dialogs and native transitions win.
    pub fn set_goal_active(&mut self, active: bool) -> bool {
        let root = self.root.as_ref().map(|s| s.state);
        // Activating a goal after success can reach the private observer before
        // the TUI redraws Completed as Working. Keep completion visible until then.
        if self.goal_active == active
            || (active && !matches!(root, Some(AgentState::Working | AgentState::Completed)))
        {
            return false;
        }
        self.goal_active = active;
        if self.dialogs.is_empty() && root == Some(AgentState::Working) {
            self.revision += 1;
            return true;
        }
        false
    }

    /// Hide only the completion the user saw. Keep the raw report for deduplication.
    pub fn acknowledge(&mut self, expected: &AgentStatus) -> AgentStatus {
        if expected.state == AgentState::Completed && self.status() == *expected {
            self.revision += 1;
            self.acknowledged = Some(self.revision);
        }
        self.status()
    }
    pub fn take_resume(&mut self) -> Option<String> {
        self.resume.take()
    }
    pub fn reset(&mut self) {
        if self.root.take().is_some() || !self.dialogs.is_empty() {
            self.revision += 1;
        }
        self.goal_active = false;
        self.dialogs.clear();
        self.resume = None;
    }
    pub(super) fn report(&mut self, bytes: &[u8]) {
        if let Some(raw) = bytes.strip_prefix(b"7577;") {
            self.resume = std::str::from_utf8(raw).ok().map(str::to_owned);
            return;
        }
        let Some(raw) = bytes
            .strip_prefix(b"7501;")
            .and_then(|b| std::str::from_utf8(b).ok())
        else {
            return;
        };
        let (mut state, mut app, mut kind, mut id) = (None, None, None, None);
        for pair in raw.split(':') {
            let Some((key, value)) = pair.split_once('=') else {
                return;
            };
            let slot = match key {
                "state" => &mut state,
                "app" => &mut app,
                "kind" => &mut kind,
                "id" => &mut id,
                _ => continue,
            };
            if value.is_empty() || value.len() > 128 || slot.replace(value).is_some() {
                return;
            }
        }
        if app != Some("codex") && !(state == Some("clear") && app.is_none()) {
            return;
        }
        let status = match state {
            Some("clear") => None,
            Some(s) => Some(AgentStatus {
                state: match s {
                    "idle" => AgentState::Idle,
                    "working" => AgentState::Working,
                    "blocked" => AgentState::Waiting,
                    "done" => AgentState::Completed,
                    "error" => AgentState::Failed,
                    _ => return,
                },
                reason: kind
                    .filter(|k| s == "blocked" && matches!(*k, "permission" | "question" | "auth"))
                    .map(str::to_owned),
                name: Some("Codex".into()),
                source: Some(tuty_protocol::AgentSource::Osc),
                revision: 0,
            }),
            None => return,
        };
        if let Some(id) = id {
            let index = self.dialogs.iter().position(|(key, _)| key == id);
            if let Some(i) = index {
                self.dialogs.remove(i);
            } else if status.is_none() || self.dialogs.len() >= 16 {
                return;
            }
            if let Some(status) = status {
                self.dialogs.push((id.into(), status))
            }
        } else {
            if status
                .as_ref()
                .is_none_or(|s| s.state != AgentState::Working)
            {
                self.goal_active = false;
            }
            if self.root == status {
                return;
            }
            self.root = status;
        }
        self.revision += 1;
    }
}

#[test]
fn acknowledge_only_current_completion() {
    let mut r = Reports::default();
    let done = b"7501;state=done:app=codex";
    r.report(done);
    let first = r.status();
    assert_eq!(r.acknowledge(&first).state, AgentState::Idle);
    r.report(done);
    assert_eq!(r.status().state, AgentState::Idle);
    r.report(b"7501;state=working:app=codex");
    r.report(done);
    assert_eq!(r.acknowledge(&first).state, AgentState::Completed);
}

#[test]
fn fragmented_status_and_scoped_clear() {
    let mut t = crate::Terminal::new(Default::default());
    let input = concat!(
        "\x1b]7501;state=working:app=codex\x1b\\",
        "\x1b]7501;state=blocked:app=codex:id=startup/trust:kind=permission\x07"
    );
    for b in input.bytes() {
        t.advance(&[b]);
    }
    assert_eq!(t.reports().status().reason.as_deref(), Some("permission"));
    t.advance(b"\x1b]7501;state=clear:id=startup/trust\x07\x1b]7501;state=invalid:app=codex\x07");
    assert_eq!(t.reports().status().state, AgentState::Working);
    for (state, expected) in [
        ("done", AgentState::Completed),
        ("error", AgentState::Failed),
        ("idle", AgentState::Idle),
    ] {
        t.advance(format!("\x1b]7501;state={state}:app=codex\x07").as_bytes());
        assert_eq!(t.reports().status().state, expected);
    }
    t.advance(b"\x1b]7501;state=clear\x07");
    assert!(t.reports().status().source.is_none());
    for kind in ["permission", "auth", "question"] {
        t.advance(format!("\x1b]7501;state=blocked:app=codex:kind={kind}\x07").as_bytes());
        assert_eq!(t.reports().status().reason.as_deref(), Some(kind));
    }
    t.advance(b"\x1b]7577;pid=123:");
    assert!(t.reports().take_resume().is_none());
    t.advance(b"clear=1\x1b\\");
    assert_eq!(
        t.reports().take_resume().as_deref(),
        Some("pid=123:clear=1")
    );
    t.advance(format!("\x1b]7577;{}\x07", "a".repeat(4096)).as_bytes());
    assert!(t.reports().take_resume().is_none());
}

#[test]
fn goal_activity_refines_only_native_root_work_and_expires_on_clear() {
    let mut r = Reports::default();
    let working = b"7501;state=working:app=codex";
    r.report(working);
    assert_eq!(r.status().state, AgentState::Working);
    let revision = r.status().revision;
    assert!(r.set_goal_active(true));
    assert_eq!(r.status().state, AgentState::GoalActive);
    assert_eq!(r.status().revision, revision + 1);
    r.report(working);
    assert!(!r.set_goal_active(true));
    assert_eq!(r.status().revision, revision + 1);
    r.report(b"7501;state=blocked:app=codex:id=auth:kind=auth");
    assert_eq!(r.status().state, AgentState::Waiting);
    r.report(b"7501;state=clear:id=auth");
    assert_eq!(r.status().state, AgentState::GoalActive);
    assert!(r.set_goal_active(false));
    assert_eq!(r.status().state, AgentState::Working);
    for (state, expected) in [
        ("error", AgentState::Failed),
        ("blocked", AgentState::Waiting),
        ("done", AgentState::Completed),
        ("clear", AgentState::Idle),
    ] {
        r.set_goal_active(true);
        r.report(format!("7501;state={state}:app=codex").as_bytes());
        assert_eq!(r.status().state, expected);
        if expected != AgentState::Completed {
            assert!(!r.set_goal_active(true));
        }
        r.report(working);
        assert_eq!(r.status().state, AgentState::Working);
    }
    r.set_goal_active(true);
    r.reset();
    r.report(working);
    assert_eq!(r.status().state, AgentState::Working);
}

#[test]
fn goal_update_can_precede_the_tui_redrawing_a_completed_turn() {
    let mut r = Reports::default();
    r.report(b"7501;state=done:app=codex");
    let done = r.status();
    assert!(!r.set_goal_active(true));
    assert_eq!(r.status(), done);
    r.report(b"7501;state=working:app=codex");
    assert_eq!(r.status().state, AgentState::GoalActive);
    r.report(b"7501;state=idle:app=codex");
    assert_eq!(r.status().state, AgentState::Idle);
    assert!(!r.set_goal_active(true));
    r.report(b"7501;state=working:app=codex");
    assert_eq!(r.status().state, AgentState::Working);
}
