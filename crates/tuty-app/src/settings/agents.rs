//! Agent display preferences, native integrations and legacy hook cleanup.
pub(super) mod codex_title;
use super::*;
use anyhow::{Context as _, Result, ensure};
use serde_json::Value;
use std::{fs, io::Write, path::Path};
use tuty_protocol::AgentState;

#[derive(Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Clear {
    Typing,
    #[default]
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

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Motion {
    None,
    Pulse,
    Sweep,
}

const STATES: [(AgentState, &str); 4] = [
    (AgentState::Working, "Working"),
    (AgentState::Waiting, "Waiting for input"),
    (AgentState::Completed, "Completed"),
    (AgentState::Failed, "Failed"),
];

impl Agents {
    pub(crate) fn display_title<'a>(
        &self,
        title: &'a str,
        agent: Option<&tuty_protocol::AgentStatus>,
    ) -> &'a str {
        use tuty_protocol::AgentSource;
        let Some(agent) = agent else { return title };
        if agent.source != Some(AgentSource::Osc) || agent.name.as_deref() != Some("Codex") {
            return title;
        }
        // Codex can animate the title even while its native status is idle.
        if let Some((prefix, rest)) = title.split_once(' ')
            && matches!(
                prefix,
                "⠋" | "⠙" | "⠹" | "⠸" | "⠼" | "⠴" | "⠦" | "⠧" | "⠇" | "⠏"
            )
            && !rest.is_empty()
        {
            return rest;
        }
        if agent.state == AgentState::Waiting
            && self.show
            && STATES
                .iter()
                .position(|s| s.0 == agent.state)
                .is_some_and(|i| self.modes[i] != DisplayMode::Hidden)
            && let Some((frame, name)) = title.split_once("Action Required | ")
            && frame.starts_with('[')
            && frame.ends_with("] ")
            && frame.len() <= 10
            && !name.is_empty()
        {
            return name;
        }
        title
    }

    pub(crate) fn motion(&self, state: AgentState, reduce_motion: bool) -> Motion {
        if !self.animate || reduce_motion {
            return Motion::None;
        }
        match state {
            AgentState::Working => self.working_motion,
            AgentState::Waiting => self.waiting_motion,
            _ => Motion::None,
        }
    }

    pub(crate) fn indicator(
        &self,
        state: AgentState,
        theme: &Theme,
    ) -> Option<(&'static str, Hsla)> {
        // Goal activity follows Working visibility without adding a preference row.
        let goal = state == AgentState::GoalActive;
        let mode = if goal { AgentState::Working } else { state };
        let i = STATES.iter().position(|entry| entry.0 == mode)?;
        let color = match self.modes[i] {
            DisplayMode::Hidden => return None,
            DisplayMode::Neutral => theme.muted_foreground,
            DisplayMode::Colored if goal => {
                let fill = if self.colors[i] == PALETTE[0] {
                    PALETTE[7]
                } else {
                    PALETTE[0]
                };
                rgb(fill).into()
            }
            DisplayMode::Colored => rgb(self.colors[i]).into(),
        };
        Some((if goal { "Goal active" } else { STATES[i].1 }, color))
    }
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct Agents {
    pub show: bool,
    pub clear: Clear,
    pub animate: bool,
    pub(super) working_motion: Motion,
    pub(super) waiting_motion: Motion,
    modes: [DisplayMode; 4],
    colors: [u32; 4],
}
const PALETTE: [u32; 8] = [
    0xa083e7, 0xe29b26, 0x33ac77, 0xe45454, 0x419be2, 0xdf67aa, 0x85909f, 0x508ac9,
];
impl Default for Agents {
    fn default() -> Self {
        Self {
            show: true,
            clear: Clear::Visit,
            animate: true,
            working_motion: Motion::Sweep,
            waiting_motion: Motion::Pulse,
            modes: [DisplayMode::Colored; 4],
            colors: [PALETTE[7], PALETTE[1], PALETTE[2], PALETTE[3]],
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Installation {
    #[default]
    Unknown,
    Missing,
    Found(usize),
    Removed,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum HookAction {
    Check,
    Remove,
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

fn configure(path: &Path, action: HookAction) -> Result<Installation> {
    use Installation::*;
    let write = action == HookAction::Remove;
    if !path.try_exists()? {
        return Ok(Missing);
    }
    let parent = path.parent().context("missing Codex home")?;
    let _lock = if write {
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
        None => return Ok(Missing),
    };
    let Some(hooks) = doc
        .as_object_mut()
        .context("Expected a JSON object")?
        .get_mut("hooks")
    else {
        return Ok(Missing);
    };
    let hooks = hooks.as_object_mut().context("Invalid hooks section")?;
    let mut count = 0;
    for event in EVENTS {
        let Some(groups) = hooks.get_mut(event) else {
            continue;
        };
        let groups = groups.as_array_mut().context("Invalid hook event")?;
        let before = count;
        groups.retain_mut(|group| {
            let Some(handlers) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
                return true;
            };
            let original_len = handlers.len();
            handlers.retain(|h| {
                let owned = h["type"] == "command"
                    && h["command"]
                        .as_str()
                        .and_then(|s| {
                            s.strip_prefix(PREFIX)?
                                .strip_suffix(SUFFIX)?
                                .strip_prefix('\'')?
                                .strip_suffix('\'')
                        })
                        .is_some_and(|path| {
                            path.starts_with('/') && !path.replace("'\"'\"'", "").contains('\'')
                        });
                count += usize::from(owned);
                !owned
            });
            handlers.len() == original_len || !handlers.is_empty()
        });
        if before != count && groups.is_empty() {
            hooks.remove(event);
        }
    }
    if count == 0 {
        return Ok(Missing);
    }
    if !write {
        return Ok(Found(count));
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
        "hooks.json changed during removal"
    );
    temp.persist(path)?;
    ensure!(
        configure(path, HookAction::Check)? == Missing,
        "Tuty hooks still present"
    );
    Ok(Removed)
}
fn hooks_path() -> Result<PathBuf> {
    Ok(std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".codex")))
        .context("Missing home directory")?
        .join("hooks.json"))
}

impl Panel {
    pub(super) fn check_agents(&mut self, action: HookAction, cx: &mut Context<Self>) {
        if self.agent_busy {
            return;
        }
        if action == HookAction::Check {
            self.load_codex_title(cx);
        }
        self.agent_busy = true;
        self.agent_error = None;
        cx.notify();
        cx.spawn(async move |panel, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { configure(&hooks_path()?, action) })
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
    pub(super) fn integration(&self, cx: &Context<Self>) -> Group {
        use Installation::*;
        let button = |action: HookAction, label: &'static str| {
            Button::new(if action == HookAction::Check {
                "codex-Check"
            } else {
                "codex-Remove"
            })
            .small()
            .outline()
            .label(label)
            .disabled(self.agent_busy)
            .on_click(cx.listener(move |p, _, _, cx| p.check_agents(action, cx)))
        };
        let note = |s: String| {
            div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(s)
        };
        let copy = |state: &'static str| {
            let command = format!("tuty session agent-status {state}");
            div()
                .flex()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap_1()
                .child(div().text_sm().child(command.clone()))
                .child(
                    Button::new(format!("copy-agent-{state}"))
                        .small()
                        .outline()
                        .label("Copy")
                        .accessibility_label(format!("Copy {state} command"))
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(command.clone()))
                        }),
                )
        };
        let identification = "Run tuty session current after Codex saves the conversation. The first request may be too early. Opening the same conversation twice makes identification ambiguous.";
        let instructions = "Set working at prompt submission, waiting when input is required, completed on success, failed on error and idle on cancellation or exit. Run each command with the terminal’s TUTY_SOCKET and TUTY_SESSION_ID, or pass --id explicitly.";
        let help = Button::new("agent-help")
            .small()
            .outline()
            .label(if self.agent_help {
                "Hide setup instructions"
            } else {
                "View setup instructions"
            })
            .on_click(cx.listener(|p, _, _, cx| {
                p.agent_help = !p.agent_help;
                cx.notify()
            }));
        let mut section = div()
            .flex()
            .w_full()
            .min_w_0()
            .flex_col()
            .items_end()
            .gap_2();
        if let Some(error) = &self.agent_error {
            section = section
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().danger)
                        .child(error.clone()),
                )
                .child(button(HookAction::Check, "Retry"));
        } else {
            section = match self.installation {
                Unknown => section.child(note("Checking for legacy hooks…".into())),
                Found(n) => {
                    let noun = if n == 1 { "hook" } else { "hooks" };
                    let path = hooks_path().unwrap_or_default();
                    section
                        .child("Legacy Codex hooks")
                        .child(
                            crate::hint("legacy-hooks-path", path.display().to_string())
                                .child(note(format!("{n} Tuty {noun} in hooks.json"))),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .flex_wrap()
                                .justify_end()
                                .child(button(HookAction::Check, "Check"))
                                .child(button(HookAction::Remove, "Remove Tuty hooks")),
                        )
                }
                Removed => section.child(note(
                    "Tuty hooks removed. Restart existing Codex clients to reload hooks.".into(),
                )),
                Missing => section,
            };
        }
        group("Integrations")
            .child(
                setting(
                    "Codex",
                    "Built-in status updates arrive automatically via OSC 7501. No hooks required.",
                )
                .row(section)
                .keywords("Check Remove legacy Codex hooks Retry"),
            )
            .child(self.codex_title_row(cx))
            .child(setting("Session identification (experimental)", identification).row(div()))
            .child(
                setting(
                    "Other agents",
                    "Use lifecycle hooks to report activity from the agent’s terminal.",
                )
                .row(help)
                .append(div().flex().flex_col().gap_2().child(copy("working")).when(
                    self.agent_help,
                    |d| {
                        d.child(note(instructions.into()))
                            .children(["waiting", "completed", "failed", "idle"].map(copy))
                    },
                ))
                .keywords(instructions)
                .keywords("View setup instructions Copy tuty session agent-status"),
            )
    }

    pub(super) fn motion_choice(
        &self,
        option: Setting,
        field: Field<Motion>,
        cx: &Context<Self>,
    ) -> Row {
        let current = *(field.get)(&self.store.read(cx).appearance);
        let edit = field.edit;
        option
            .row(
                div().flex().justify_end().flex_wrap().gap_1().children(
                    [
                        ("None", Motion::None),
                        ("Pulse", Motion::Pulse),
                        ("Sweep", Motion::Sweep),
                    ]
                    .map(|(label, motion)| {
                        choice_button(format!("{}-{label}", option.id()), label, current == motion)
                            .on_click(cx.listener(move |panel, _, w, cx| {
                                panel.store.update(cx, |store, cx| {
                                    store.change(w, cx, |prefs| *edit(prefs) = motion)
                                })
                            }))
                    }),
                ),
            )
            .preference(self, field, cx)
            .keywords("None Pulse Sweep")
    }

    pub(super) fn agent_options(&self, cx: &Context<Self>) -> Group {
        let prefs = &self.store.read(cx).appearance.agents;
        group("Status colors")
            .children(STATES.into_iter().enumerate().map(|(i, (state, name))| {
                let row = setting(name, "Choose a hidden, neutral or colored indicator.").row(
                    div()
                        .flex()
                        .justify_end()
                        .items_center()
                        .flex_wrap()
                        .gap_1()
                        .child(
                            div()
                                .size(px(16.))
                                .border_1()
                                .border_color(cx.theme().muted_foreground)
                                .rounded(px(3.))
                                .p(px(1.))
                                .children(
                                    prefs.indicator(state, cx.theme()).map(|(_, color)| {
                                        div().size_full().rounded(px(1.)).bg(color)
                                    }),
                                ),
                        )
                        .children(
                            [
                                ("Hidden", DisplayMode::Hidden),
                                ("Neutral", DisplayMode::Neutral),
                                ("Colored", DisplayMode::Colored),
                            ]
                            .into_iter()
                            .map(|(label, mode)| {
                                let selected = prefs.modes[i] == mode;
                                choice_button(format!("agent-{i}-{label}"), label, selected)
                                    .accessibility_label(format!("{name} {label}"))
                                    .on_click(cx.listener(move |p, _, w, cx| {
                                        p.store.update(cx, |s, cx| {
                                            s.change(w, cx, |a| a.agents.modes[i] = mode)
                                        })
                                    }))
                            }),
                        )
                        .when(prefs.modes[i] == DisplayMode::Colored, |d| {
                            d.child(
                                div()
                                    .flex()
                                    .justify_end()
                                    .w_full()
                                    .flex_wrap()
                                    .gap_1()
                                    .children(PALETTE.into_iter().map(|color| {
                                        let selected = prefs.colors[i] == color;
                                        Button::new(format!("agent-{i}-{color}"))
                                            .small()
                                            .ghost()
                                            .selected(selected)
                                            .aria_selected(selected)
                                            .accessibility_label(format!("{name} #{color:06X}"))
                                            .child(
                                                div()
                                                    .size(px(18.))
                                                    .rounded_full()
                                                    .border_2()
                                                    .border_color(if selected {
                                                        cx.theme().foreground
                                                    } else {
                                                        transparent_black()
                                                    })
                                                    .p(px(1.))
                                                    .child(
                                                        div()
                                                            .size_full()
                                                            .rounded_full()
                                                            .bg(rgb(color)),
                                                    ),
                                            )
                                            .on_click(cx.listener(move |p, _, w, cx| {
                                                p.store.update(cx, |s, cx| {
                                                    s.change(w, cx, |a| a.agents.colors[i] = color)
                                                })
                                            }))
                                    })),
                            )
                        }),
                );
                let defaults = &self.defaults.agents;
                if prefs.modes[i] == defaults.modes[i] && prefs.colors[i] == defaults.colors[i] {
                    row
                } else {
                    row.reset_with(ResetTarget::Default, cx, move |prefs| {
                        let defaults = Agents::default();
                        prefs.agents.modes[i] = defaults.modes[i];
                        prefs.agents.colors[i] = defaults.colors[i];
                    })
                }
            }))
            .child(Row::note(
                "Restore default indicators",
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
                                a.agents.animate = defaults.animate;
                                a.agents.working_motion = defaults.working_motion;
                                a.agents.waiting_motion = defaults.waiting_motion;
                            })
                        })
                    })),
            ))
            .child(
                setting(
                    "Clear completed status",
                    "Choose when a completed agent returns to idle.",
                )
                .row(
                    div().flex().justify_end().flex_wrap().gap_1().children(
                        [
                            ("On typing", Clear::Typing),
                            ("On visit", Clear::Visit),
                            ("Manually", Clear::Manual),
                        ]
                        .map(|(label, mode)| {
                            choice_button(format!("clear-{label}"), label, prefs.clear == mode)
                                .on_click(cx.listener(move |p, _, w, cx| {
                                    p.store.update(cx, |s, cx| {
                                        s.change(w, cx, |a| a.agents.clear = mode)
                                    })
                                }))
                        }),
                    ),
                )
                .preference(self, field!(agents.clear), cx)
                .keywords("On typing On visit Manually"),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{HookAction, Installation, PREFIX, SUFFIX, Value, configure, fs};
    #[test]
    fn native_titles_and_defaults() {
        use tuty_protocol::{AgentSource, AgentState, AgentStatus};
        let mut prefs: super::Agents = toml::from_str("").unwrap();
        assert!(prefs.animate && prefs.clear == super::Clear::Visit);
        let mut agent = AgentStatus {
            source: Some(AgentSource::Osc),
            name: Some("Codex".into()),
            state: AgentState::Working,
            ..Default::default()
        };
        let title = "⠋ Review | tuty";
        assert_eq!(prefs.display_title(title, Some(&agent)), "Review | tuty");
        assert_eq!(prefs.display_title(title, None), title);
        // Codex animates its title during startup while OSC 7501 still reports idle.
        agent.state = AgentState::Idle;
        assert_eq!(prefs.display_title("⠋ tuty", Some(&agent)), "tuty");
        assert_eq!(prefs.display_title("tuty ⠋", Some(&agent)), "tuty ⠋");
        assert_eq!(prefs.display_title("⠋ ", Some(&agent)), "⠋ ");
        agent.state = AgentState::Working;
        prefs.modes[0] = super::DisplayMode::Hidden;
        assert_eq!(prefs.display_title(title, Some(&agent)), "Review | tuty");
        agent.state = AgentState::Waiting;
        assert_eq!(
            prefs.display_title("[ . ] Action Required | Review", Some(&agent)),
            "Review"
        );
        prefs.show = false;
        assert_eq!(prefs.display_title("⠙ tuty", Some(&agent)), "tuty");
        let waiting = "[ . ] Action Required | Review";
        assert_eq!(prefs.display_title(waiting, Some(&agent)), waiting);
        prefs.show = true;
        agent.name = Some("Other".into());
        assert_eq!(prefs.display_title(title, Some(&agent)), title);
        agent.name = Some("Codex".into());
        agent.source = Some(AgentSource::Cli);
        assert_eq!(prefs.display_title(title, Some(&agent)), title);
    }
    #[test]
    fn default_indicator_fills() {
        use super::DisplayMode::Colored;
        let prefs = super::Agents::default();
        assert!(prefs.modes == [Colored; 4]);
        assert_eq!(&prefs.colors, &[0x508ac9, 0xe29b26, 0x33ac77, 0xe45454]);
        assert!(!toml::to_string(&prefs).unwrap().contains("placement"));
    }

    #[test]
    fn motion_defaults_and_saved_preferences() {
        use super::{Agents, DisplayMode, Motion};
        use tuty_protocol::AgentState::*;
        let mut prefs: Agents = toml::from_str(
            r#"
            modes = ["neutral", "hidden", "colored", "colored"]
            colors = [10519527, 14850854, 3386487, 14963796]
        "#,
        )
        .unwrap();
        assert!(prefs.modes[0] == DisplayMode::Neutral && prefs.modes[1] == DisplayMode::Hidden);
        assert_eq!(prefs.colors[0], 0xa083e7);
        assert!(prefs.motion(Working, false) == Motion::Sweep);
        assert!(prefs.motion(Waiting, false) == Motion::Pulse);
        for state in [Completed, Failed, Idle, GoalActive] {
            assert!(prefs.motion(state, false) == Motion::None);
        }
        prefs.working_motion = Motion::None;
        prefs.waiting_motion = Motion::Sweep;
        let mut saved: Agents = toml::from_str(&toml::to_string(&prefs).unwrap()).unwrap();
        assert!(saved.motion(Working, false) == Motion::None);
        assert!(saved.motion(Waiting, false) == Motion::Sweep);
        assert!(saved.motion(Waiting, true) == Motion::None);
        saved.animate = false;
        assert!(saved.motion(Waiting, false) == Motion::None);
    }

    #[test]
    fn remove_only_tuty_handlers() {
        use serde_json::json;
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("hooks.json");
        let run = |op| configure(&path, op).unwrap();
        assert!(run(HookAction::Remove) == Installation::Missing && !path.exists());
        let ours = json!({"type":"command","command":format!("{PREFIX}'/old/tuty'{SUFFIX}")});
        let other = json!({"type":"command","command":"other"});
        let doc =
            json!({"hooks":{"Stop":[{"hooks":[ours,other]},{"hooks":[ours]}]},"personal":true});
        fs::write(&path, doc.to_string()).unwrap();
        assert!(run(HookAction::Check) == Installation::Found(2));
        assert!(run(HookAction::Remove) == Installation::Removed);
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap(),
            json!({"hooks":{"Stop":[{"hooks":[other]}]},"personal":true})
        );
        fs::write(&path, "{").unwrap();
        assert!(configure(&path, HookAction::Remove).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"{");
    }
}
