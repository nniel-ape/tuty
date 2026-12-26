//! Agent display preferences, native integrations and legacy hook cleanup.
use super::*;
use anyhow::{Context as _, Result, ensure};
use gpui_kit::component::Icon;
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
pub(crate) enum Placement {
    Replace,
    After,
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
    pub(crate) fn display_title<'a>(
        &self,
        title: &'a str,
        agent: Option<&tuty_protocol::AgentStatus>,
    ) -> &'a str {
        use tuty_protocol::AgentSource;
        let Some(agent) = agent else { return title };
        if !self.show
            || agent.source != Some(AgentSource::Osc)
            || agent.name.as_deref() != Some("Codex")
            || !STATES
                .iter()
                .position(|s| s.0 == agent.state)
                .is_some_and(|i| self.modes[i] != DisplayMode::Hidden)
        {
            return title;
        }
        let Some((prefix, rest)) = title.split_once(' ') else {
            return title;
        };
        if matches!(agent.state, AgentState::Working | AgentState::Waiting)
            && matches!(
                prefix,
                "⠋" | "⠙" | "⠹" | "⠸" | "⠼" | "⠴" | "⠦" | "⠧" | "⠇" | "⠏"
            )
            && !rest.is_empty()
        {
            return rest;
        }
        if agent.state == AgentState::Waiting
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
    pub placement: Placement,
    pub animate: bool,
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
            clear: Clear::Visit,
            placement: Placement::Replace,
            animate: true,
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
    pub(super) fn integration(&self, cx: &Context<Self>) -> Div {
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
        let title = |name: &'static str, mode: &'static str| {
            div()
                .flex()
                .justify_between()
                .child(name)
                .child(note(mode.into()))
        };
        let copy = |state: &'static str| {
            let command = format!("tuty session agent-status {state}");
            div()
                .flex()
                .items_center()
                .justify_between()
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
            .flex_col()
            .gap_2()
            .child(title("Codex", "Built-in"))
            .child(note(
                "Status updates arrive automatically via OSC 7501. No hooks required.".into(),
            ))
            .child(title("Session identification", "Experimental"))
            .child(note(identification.into()));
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
                        .child(note(format!("{n} Tuty {noun} in {}", path.display())))
                        .child(
                            div()
                                .flex()
                                .gap_2()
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
        section
            .child(title("Other agents", "Hooks"))
            .child(note(
                "Use lifecycle hooks to report activity from the agent’s terminal.".into(),
            ))
            .child(copy("working"))
            .child(help)
            .when(self.agent_help, |d| {
                d.child(note(instructions.into()))
                    .children(["waiting", "completed", "failed", "idle"].map(copy))
            })
    }

    pub(super) fn agent_options(&self, cx: &Context<Self>) -> Div {
        let prefs = &self.store.read(cx).appearance.agents;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().text_sm().child("Indicator placement"))
            .child(
                div().flex().flex_wrap().gap_1().children(
                    [
                        (
                            "placement-Replace",
                            "Replace session icon",
                            Placement::Replace,
                        ),
                        ("placement-After", "After session icon", Placement::After),
                    ]
                    .map(|(id, label, placement)| {
                        Button::new(id)
                            .small()
                            .outline()
                            .label(label)
                            .selected(prefs.placement == placement)
                            .aria_selected(prefs.placement == placement)
                            .on_click(cx.listener(move |p, _, w, cx| {
                                p.store.update(cx, |s, cx| {
                                    s.change(w, cx, |a| a.agents.placement = placement)
                                })
                            }))
                    }),
                ),
            )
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
    use super::{HookAction, Installation, PREFIX, SUFFIX, Value, configure, fs};
    #[test]
    fn native_titles_and_defaults() {
        use tuty_protocol::{AgentSource, AgentState, AgentStatus};
        let mut prefs: super::Agents = toml::from_str("").unwrap();
        assert!(
            prefs.animate
                && prefs.placement == super::Placement::Replace
                && prefs.clear == super::Clear::Visit
        );
        let mut agent = AgentStatus {
            source: Some(AgentSource::Osc),
            name: Some("Codex".into()),
            state: AgentState::Working,
            ..Default::default()
        };
        let title = "⠋ Review | tuty";
        assert_eq!(prefs.display_title(title, Some(&agent)), "Review | tuty");
        assert_eq!(prefs.display_title(title, None), title);
        prefs.modes[0] = super::DisplayMode::Hidden;
        assert_eq!(prefs.display_title(title, Some(&agent)), title);
        agent.state = AgentState::Waiting;
        assert_eq!(
            prefs.display_title("[ . ] Action Required | Review", Some(&agent)),
            "Review"
        );
        agent.source = Some(AgentSource::Cli);
        assert_eq!(prefs.display_title(title, Some(&agent)), title);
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
