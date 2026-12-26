//! Commands and hooks are loaded from the private server runtime directory.
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::{
    collections::HashSet,
    fs::OpenOptions,
    io::{self, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};
use tuty_protocol::{CommandList, EventKind, Launch, Placement, UserCommand, WorkspaceId};

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Config {
    pub palette_shortcut: Option<String>,
    commands: Vec<Command>,
    pub hooks: Vec<Hook>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Command {
    id: String,
    title: String,
    program: String,
    #[serde(default)]
    args: Vec<String>,
    shortcut: Option<String>,
}
#[derive(Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Hook {
    pub id: String,
    pub on: Trigger,
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
}
#[derive(Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Trigger {
    #[serde(rename = "app.launched")]
    AppLaunched,
    #[serde(rename = "session.selected")]
    SessionSelected,
    #[serde(rename = "pane.focused")]
    PaneFocused,
    Started,
    Exited,
    Layout,
    Status,
    Progress,
    Notification,
    AgentStatus,
    Message,
}
impl Trigger {
    pub fn name(&self) -> &'static str {
        match self {
            Self::AppLaunched => "app.launched",
            Self::SessionSelected => "session.selected",
            Self::PaneFocused => "pane.focused",
            Self::Started => "started",
            Self::Exited => "exited",
            Self::Layout => "layout",
            Self::Status => "status",
            Self::Progress => "progress",
            Self::AgentStatus => "agent_status",
            Self::Notification => "notification",
            Self::Message => "message",
        }
    }

    pub fn matches(&self, event: &EventKind) -> bool {
        self.name() == event.topic()
    }
}
impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let mut config = match OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
            .open(path)
        {
            Ok(file) => {
                let meta = file.metadata()?;
                ensure!(
                    meta.is_file()
                        && meta.uid() == nix::unistd::geteuid().as_raw()
                        && meta.mode() & 0o022 == 0,
                    "configuration must be a regular file owned by the current user without group or public write access"
                );
                let mut text = String::new();
                file.take(256 * 1024 + 1).read_to_string(&mut text)?;
                ensure!(text.len() <= 256 * 1024, "configuration exceeds 256 KiB");
                // Parser errors can include the source line. Report its location without its contents.
                toml::from_str::<Self>(&text).map_err(|error| {
                    let line = error.span().map_or_else(String::new, |span| {
                        let prefix = &text.as_bytes()[..span.start.min(text.len())];
                        format!(
                            " at line {}",
                            1 + prefix.iter().filter(|&&byte| byte == b'\n').count()
                        )
                    });
                    anyhow::anyhow!("invalid config.toml{line}")
                })?
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Self::default(),
            Err(error) => return Err(error).context("open config.toml"),
        };
        config.validate()?;
        Ok(config)
    }

    fn validate(&mut self) -> Result<()> {
        ensure!(
            self.commands.len() <= 128 && self.hooks.len() <= 16,
            "too many commands or hooks"
        );
        let mut ids = HashSet::new();
        let mut keys = HashSet::new();
        if let Some(key) = &mut self.palette_shortcut {
            *key = shortcut(key)?;
        }
        keys.insert(
            self.palette_shortcut
                .clone()
                .unwrap_or_else(|| "cmd-shift-p".into()),
        );
        for command in &mut self.commands {
            ensure!(
                command.id.starts_with("user.") && identifier(&command.id),
                "command IDs must begin with user. and contain only letters, digits, dots, hyphens or underscores"
            );
            ensure!(
                ids.insert(&command.id),
                "duplicate command ID {}",
                command.id
            );
            ensure!(
                !command.title.trim().is_empty()
                    && command.title.len() <= 256
                    && !command.title.chars().any(char::is_control),
                "invalid command title"
            );
            validate_program(&command.program, &command.args)?;
            if let Some(key) = &mut command.shortcut {
                *key = shortcut(key)?;
                ensure!(keys.insert(key.clone()), "duplicate shortcut");
            }
        }
        ids.clear();
        for hook in &self.hooks {
            ensure!(
                identifier(&hook.id) && ids.insert(&hook.id),
                "invalid or duplicate hook ID"
            );
            validate_program(&hook.program, &hook.args)?;
        }
        Ok(())
    }

    pub fn commands(&self, revision: u64, error: Option<String>) -> CommandList {
        CommandList {
            revision,
            error,
            palette_shortcut: self.palette_shortcut.clone(),
            commands: self
                .commands
                .iter()
                .map(|command| UserCommand {
                    id: command.id.clone(),
                    title: command.title.clone(),
                    shortcut: command.shortcut.clone(),
                })
                .collect(),
        }
    }

    pub fn launch(&self, workspace: WorkspaceId, id: &str) -> Result<Launch> {
        let command = self
            .commands
            .iter()
            .find(|command| command.id == id)
            .context("unknown user command")?;
        Ok(Launch {
            cwd: None,
            workspace,
            placement: Placement::Tab,
            name: Some(command.title.clone()),
            program: Some(command.program.clone()),
            args: command.args.clone(),
        })
    }
}
fn identifier(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}
fn shortcut(value: &str) -> Result<String> {
    let source = value.to_ascii_lowercase();
    let mut parts = source.split('-');
    ensure!(
        matches!(parts.next(), Some("cmd" | "secondary")),
        "shortcuts must begin with cmd-"
    );
    let mut modifiers = [false; 3];
    let remaining: Vec<_> = parts.collect();
    let (&key, labels) = remaining.split_last().context("missing shortcut key")?;
    for label in labels {
        let slot = match *label {
            "ctrl" => 0,
            "alt" => 1,
            "shift" => 2,
            _ => anyhow::bail!("unknown shortcut modifier"),
        };
        ensure!(!modifiers[slot], "duplicate shortcut modifier");
        modifiers[slot] = true;
    }
    let function_key = key
        .strip_prefix('f')
        .and_then(|n| n.parse::<u8>().ok())
        .is_some_and(|n| (1..=12).contains(&n) && key == format!("f{n}"));
    ensure!(
        (key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric())
            || function_key
            || matches!(key, "up" | "down" | "left" | "right" | "space" | "enter"),
        "unsupported shortcut key"
    );
    let mut canonical = String::from("cmd-");
    for (enabled, label) in modifiers.into_iter().zip(["ctrl-", "alt-", "shift-"]) {
        if enabled {
            canonical.push_str(label);
        }
    }
    canonical.push_str(key);
    ensure!(
        !matches!(
            canonical.as_str(),
            "cmd-q"
                | "cmd-w"
                | "cmd-o"
                | "cmd-t"
                | "cmd-d"
                | "cmd-a"
                | "cmd-c"
                | "cmd-v"
                | "cmd-j"
                | "cmd-shift-w"
                | "cmd-alt-w"
                | "cmd-shift-t"
                | "cmd-shift-n"
                | "cmd-alt-e"
                | "cmd-alt-g"
                | "cmd-p"
                | "cmd-shift-f"
                | "cmd-alt-0"
                | "cmd-shift-enter"
                | "cmd-k"
                | "cmd-f"
                | "cmd-g"
                | "cmd-shift-g"
                | "cmd-0"
                | "cmd-1"
                | "cmd-2"
                | "cmd-3"
                | "cmd-4"
                | "cmd-5"
                | "cmd-6"
                | "cmd-7"
                | "cmd-8"
                | "cmd-9"
                | "cmd-ctrl-s"
                | "cmd-alt-left"
                | "cmd-alt-right"
                | "cmd-alt-up"
                | "cmd-alt-down"
                | "cmd-ctrl-down"
                | "cmd-ctrl-up"
        ),
        "shortcut {value} conflicts with a workspace binding"
    );
    Ok(canonical)
}
fn validate_program(program: &str, args: &[String]) -> Result<()> {
    ensure!(
        !program.is_empty()
            && !program.contains('\0')
            && args.len() <= 4096
            && args.iter().all(|arg| !arg.contains('\0')),
        "invalid command program or arguments"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn pane_focus_shortcuts_are_reserved() {
        for direction in ["left", "right", "up", "down"] {
            for modifier in ["cmd", "secondary"] {
                let chord = format!("{modifier}-alt-{direction}");
                let error = super::shortcut(&chord).unwrap_err();
                assert!(error.to_string().contains("conflicts"), "{chord}: {error}");
            }
        }
    }
}
