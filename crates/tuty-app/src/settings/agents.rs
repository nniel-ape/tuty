//! Agent display preferences and opt-in Codex hook management.
use super::*;
use anyhow::{Context as _, Result, ensure};
use gpui_kit::component::Icon;
use serde_json::{Value, json};
use std::{fs, io::Write, path::Path};
use tuty_protocol::AgentState;

#[derive(Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Clear {
    #[default]
    Typing,
    Visit,
    Manual,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum DisplayMode {
    Hidden,
    Neutral,
    Colored,
}

const STATES: [(AgentState, &str, IconName); 4] = [
    (AgentState::Working, "Working", IconName::LoaderCircle),
    (
        AgentState::Waiting,
        "Waiting for input",
        IconName::CircleQuestionMark,
    ),
    (AgentState::Completed, "Completed", IconName::Check),
    (AgentState::Failed, "Failed", IconName::TriangleAlert),
];

impl Agents {
    pub(crate) fn indicator(
        &self,
        state: AgentState,
        theme: &Theme,
    ) -> Option<(&'static str, Icon)> {
        let i = STATES.iter().position(|entry| entry.0 == state)?;
        let color = match self.modes[i] {
            DisplayMode::Hidden => return None,
            DisplayMode::Neutral => theme.muted_foreground,
            DisplayMode::Colored => rgb(self.colors[i]).into(),
        };
        Some((
            STATES[i].1,
            Icon::new(STATES[i].2).with_size(px(12.)).text_color(color),
        ))
    }
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct Agents {
    pub show: bool,
    pub focus: bool,
    pub clear: Clear,
    modes: [DisplayMode; 4],
    colors: [u32; 4],
}
const PALETTE: [u32; 7] = [
    0xa083e7, 0xe29b26, 0x33ac77, 0xe45454, 0x419be2, 0xdf67aa, 0x85909f,
];
impl Default for Agents {
    fn default() -> Self {
        Self {
            show: true,
            focus: true,
            clear: Clear::Typing,
            modes: [
                DisplayMode::Neutral,
                DisplayMode::Colored,
                DisplayMode::Neutral,
                DisplayMode::Colored,
            ],
            colors: [PALETTE[0], PALETTE[1], PALETTE[2], PALETTE[3]],
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Installation {
    #[default]
    Unknown,
    Missing,
    Installed,
    Repair,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum HookAction {
    Check,
    Install,
    Repair,
    Remove,
}
impl HookAction {
    fn label(self) -> &'static str {
        match self {
            Self::Check => "Check",
            Self::Install => "Install",
            Self::Repair => "Repair",
            Self::Remove => "Remove",
        }
    }
}
const EVENTS: [&str; 8] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PermissionRequest",
    "Stop",
    "Interrupt",
    "SessionEnd",
];
const PREFIX: &str = r#"[ -n "$TUTY_SESSION_ID" ] && [ -n "$TUTY_SOCKET" ] && "#;
const SUFFIX: &str = " agent codex-status >/dev/null 2>&1 || true";

// A concurrently spawned child can briefly inherit the descriptor before exec.
// Release the advisory lock explicitly even on a failed or cancelled edit.
struct HookLock(fs::File);
impl Drop for HookLock {
    fn drop(&mut self) {
        let _ = fs2::FileExt::unlock(&self.0);
    }
}

fn configure(path: &Path, bin: &Path, action: HookAction) -> Result<Installation> {
    use Installation::*;
    let write = action != HookAction::Check;
    if !path.exists() && !write {
        return Ok(Missing);
    }
    let parent = path.parent().context("missing Codex home")?;
    let _lock = if write {
        fs::create_dir_all(parent)?;
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(parent.join(".tuty-hooks.lock"))?;
        fs2::FileExt::try_lock_exclusive(&file)?;
        Some(HookLock(file))
    } else {
        None
    };
    ensure!(!path.is_symlink(), "Refusing to replace a symlink");
    let original = match fs::read(path) {
        Ok(b) => Some(b),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let mut doc: Value = match &original {
        Some(bytes) => serde_json::from_slice(bytes).context("Invalid hooks.json")?,
        None => json!({}),
    };
    let hooks = doc
        .as_object_mut()
        .context("Expected a JSON object")?
        .entry("hooks")
        .or_insert(json!({}))
        .as_object_mut()
        .context("Invalid hooks section")?;
    let quoted = bin
        .to_str()
        .context("Invalid CLI path")?
        .replace('\'', "'\"'\"'");
    let command = format!("{PREFIX}'{quoted}'{SUFFIX}");
    let entry = json!({"hooks":[{"type":"command","command":command,"timeout":2}]});
    let mut found = 0;
    let mut exact = 0;
    for event in EVENTS {
        let groups = hooks
            .entry(event)
            .or_insert(json!([]))
            .as_array_mut()
            .context("Invalid hook event")?;
        let mut matched = false;
        groups.retain(|group| {
            let owned = group["hooks"].as_array().is_some_and(|handlers| {
                handlers.len() == 1
                    && handlers[0]["command"]
                        .as_str()
                        .is_some_and(|s| s.starts_with(PREFIX) && s.ends_with(SUFFIX))
            });
            if owned {
                found += 1;
                matched |= group == &entry;
            }
            !owned
        });
        exact += usize::from(matched);
        if action != HookAction::Remove {
            groups.push(entry.clone())
        }
        if groups.is_empty() {
            hooks.remove(event);
        }
    }
    let installed = if found == 0 {
        Missing
    } else if exact == EVENTS.len() && found == exact && bin.is_file() {
        Installed
    } else {
        Repair
    };
    if !write {
        return Ok(installed);
    }
    if action != HookAction::Remove {
        ensure!(bin.is_file(), "Tuty CLI is missing")
    }
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(&mut temp, &doc)?;
    writeln!(temp)?;
    temp.as_file().sync_all()?;
    ensure!(
        match fs::read(path) {
            Ok(now) => Some(now) == original,
            Err(e) => e.kind() == std::io::ErrorKind::NotFound && original.is_none(),
        },
        "hooks.json changed during installation"
    );
    temp.persist(path)?;
    Ok(if action == HookAction::Remove {
        Missing
    } else {
        Installed
    })
}

impl Panel {
    pub(super) fn check_agents(&mut self, action: HookAction, cx: &mut Context<Self>) {
        if self.agent_busy {
            return;
        }
        self.agent_busy = true;
        self.agent_error = None;
        cx.notify();
        cx.spawn(async move |panel, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let home = std::env::var_os("CODEX_HOME")
                        .map(PathBuf::from)
                        .or_else(|| {
                            std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".codex"))
                        })
                        .context("Missing home directory")?;
                    configure(
                        &home.join("hooks.json"),
                        &tuty_client::sibling("tuty", "TUTY_CLI_BIN")?,
                        action,
                    )
                })
                .await;
            let _ = panel.update(cx, |p, cx| {
                p.agent_busy = false;
                match result {
                    Ok(state) => p.installation = state,
                    Err(err) => p.agent_error = Some(format!("{err:#}")),
                }
                cx.notify();
            });
        })
        .detach();
    }
    pub(super) fn integration(&self, cx: &Context<Self>) -> Div {
        use Installation::*;
        let connected = self
            .workspace
            .as_ref()
            .and_then(WeakEntity::upgrade)
            .is_some_and(|v| v.read(cx).codex_connected());
        let (state, action) = match self.installation {
            Unknown => (
                if self.agent_error.is_some() {
                    "Check failed"
                } else {
                    "Checking…"
                },
                HookAction::Check,
            ),
            Missing => ("Not installed", HookAction::Install),
            Repair => ("Needs repair", HookAction::Repair),
            Installed if connected => ("Connected", HookAction::Remove),
            Installed => ("Installed", HookAction::Remove),
        };
        let button = |operation: HookAction| {
            let label = operation.label();
            Button::new(format!("codex-{label}"))
                .small()
                .outline()
                .label(label)
                .disabled(self.agent_busy)
                .on_click(cx.listener(move |p, _, _, cx| p.check_agents(operation, cx)))
        };
        let row = div()
            .flex()
            .items_center()
            .gap_2()
            .flex_wrap()
            .child(div().flex_1().child("Codex"))
            .child(
                div()
                    .id("codex-state")
                    .test_support()
                    .role(Role::Status)
                    .aria_label(state)
                    .text_sm()
                    .child(state),
            )
            .child(button(HookAction::Check))
            .when(action != HookAction::Check, |d| d.child(button(action)))
            .when(self.installation == Repair, |d| {
                d.child(button(HookAction::Remove))
            });
        let help = "Install in Codex hooks.json, then review Tuty hooks with /hooks in a new Codex session. Tuty checks the terminal footer locally for approval and input dialogs.";
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(row)
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(help),
            )
            .children(self.agent_error.as_ref().map(|s| {
                div()
                    .text_sm()
                    .text_color(cx.theme().danger)
                    .child(s.clone())
            }))
    }
    pub(super) fn agent_options(&self, cx: &Context<Self>) -> Div {
        let prefs = &self.store.read(cx).appearance.agents;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .children(STATES.into_iter().enumerate().map(|(i, (state, name, _))| {
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_1()
                    .child(
                        div()
                            .w(px(16.))
                            .children(prefs.indicator(state, cx.theme()).map(|(_, icon)| icon)),
                    )
                    .child(div().w(px(135.)).child(name))
                    .children(
                        [
                            ("Hidden", DisplayMode::Hidden),
                            ("Neutral", DisplayMode::Neutral),
                            ("Colored", DisplayMode::Colored),
                        ]
                        .into_iter()
                        .map(|(label, mode)| {
                            let selected = prefs.modes[i] == mode;
                            Button::new(format!("agent-{i}-{label}"))
                                .small()
                                .outline()
                                .label(label)
                                .selected(selected)
                                .aria_selected(selected)
                                .accessibility_label(format!("{name} {label}"))
                                .on_click(cx.listener(move |p, _, w, cx| {
                                    p.store.update(cx, |s, cx| {
                                        s.change(w, cx, |a| a.agents.modes[i] = mode)
                                    })
                                }))
                        }),
                    )
                    .children(
                        PALETTE
                            .into_iter()
                            .filter(move |_| prefs.modes[i] == DisplayMode::Colored)
                            .map(|color| {
                                let selected = prefs.colors[i] == color;
                                Button::new(format!("agent-{i}-{color}"))
                                    .small()
                                    .ghost()
                                    .selected(selected)
                                    .aria_selected(selected)
                                    .accessibility_label(format!("{name} #{color:06X}"))
                                    .child(div().size(px(12.)).rounded_full().bg(rgb(color)))
                                    .on_click(cx.listener(move |p, _, w, cx| {
                                        p.store.update(cx, |s, cx| {
                                            s.change(w, cx, |a| a.agents.colors[i] = color)
                                        })
                                    }))
                            }),
                    )
            }))
            .child(
                Button::new("agent-defaults")
                    .small()
                    .outline()
                    .label("Restore default indicators")
                    .on_click(cx.listener(|p, _, w, cx| {
                        p.store.update(cx, |s, cx| {
                            s.change(w, cx, |a| {
                                let defaults = Agents::default();
                                a.agents.colors = defaults.colors;
                                a.agents.modes = defaults.modes;
                            })
                        })
                    })),
            )
            .child(div().text_sm().child("Clear completed status"))
            .child(
                div().flex().flex_wrap().gap_1().children(
                    [
                        ("On typing", Clear::Typing),
                        ("On visit", Clear::Visit),
                        ("Manually", Clear::Manual),
                    ]
                    .map(|(label, mode)| {
                        Button::new(format!("clear-{label}"))
                            .small()
                            .outline()
                            .label(label)
                            .selected(prefs.clear == mode)
                            .aria_selected(prefs.clear == mode)
                            .on_click(cx.listener(move |p, _, w, cx| {
                                p.store
                                    .update(cx, |s, cx| s.change(w, cx, |a| a.agents.clear = mode))
                            }))
                    }),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{HookAction, Installation, Value, configure, fs, json};
    #[test]
    fn codex_install_preserves_other_handlers_and_rejects_invalid_json() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("hooks.json");
        let bin = std::env::current_exe().unwrap();
        let foreign = json!({"hooks":{"Stop":[{"hooks":[{"type":"command","command":"other"}]}]},"description":"personal"});
        fs::write(&path, foreign.to_string()).unwrap();
        let run = |op| configure(&path, &bin, op).unwrap();
        assert!(run(HookAction::Check) == Installation::Missing);
        run(HookAction::Install);
        let installed = fs::read(&path).unwrap();
        run(HookAction::Install);
        assert_eq!(fs::read(&path).unwrap(), installed);
        assert!(run(HookAction::Check) == Installation::Installed);
        let mut broken: Value = serde_json::from_slice(&installed).unwrap();
        broken["hooks"].as_object_mut().unwrap().remove("Interrupt");
        fs::write(&path, broken.to_string()).unwrap();
        assert!(run(HookAction::Check) == Installation::Repair);
        run(HookAction::Repair);
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap(),
            serde_json::from_slice::<Value>(&installed).unwrap()
        );
        run(HookAction::Remove);
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap(),
            foreign
        );
        fs::write(&path, "{").unwrap();
        assert!(configure(&path, &bin, HookAction::Install).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"{");
    }
}
