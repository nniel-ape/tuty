//! PermissionRequest precedes automatic review. Only a live TUI prompt warrants attention.
use super::Shared;
use tuty_protocol::{
    ActivityUpdate,
    AgentState::{Waiting, Working},
};

fn prompt(text: &str) -> bool {
    text.lines().rev().take(12).any(|line| {
        let lower = line.trim().to_ascii_lowercase();
        [
            "press enter to confirm",
            "enter to submit answer",
            "enter to submit all",
            "allow command?",
        ]
        .iter()
        .any(|marker| lower.starts_with(marker) || lower.contains(&format!(" • {marker}")))
    })
}

pub(super) async fn observe(registry: Shared, workspaces: crate::Workspaces) {
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        let active = {
            let locked = registry.lock().unwrap_or_else(|e| e.into_inner());
            locked
                .automation
                .activity
                .iter()
                .filter_map(|(id, a)| {
                    let agent = a.agent.as_ref()?;
                    if agent.name.as_deref() != Some("Codex")
                        || !matches!(agent.state, Working | Waiting)
                    {
                        return None;
                    }
                    Some((locked.sessions.get(id)?.clone(), agent.clone()))
                })
                .collect::<Vec<_>>()
        };
        for (session, previous) in active {
            let registry = registry.clone();
            let store = workspaces.store.clone();
            if let Err(error) = tokio::task::spawn_blocking(move || {
                let Ok(text) = session.text(0) else { return };
                let state = if prompt(&text) { Waiting } else { Working };
                if state == previous.state {
                    return;
                }
                let store = store.lock().unwrap_or_else(|e| e.into_inner());
                let mut locked = registry.lock().unwrap_or_else(|e| e.into_inner());
                let target = crate::event_target(&store.model, &session);
                let mut agent = previous.clone();
                agent.state = state;
                let _ = locked.automation.update(
                    session.id,
                    target,
                    ActivityUpdate::AgentStatus {
                        agent,
                        expected: Some(previous),
                    },
                );
            })
            .await
            {
                eprintln!("Codex status observer: {error}")
            }
        }
    }
}

#[test]
fn detects_only_live_prompt_footer() {
    assert!(prompt(
        "Confirm?\n  Press enter to confirm or esc to cancel"
    ));
    assert!(!prompt("Auto review in progress"));
    assert!(!prompt(&format!(
        "Enter to submit answer\n{}",
        "output\n".repeat(12)
    )));
}
