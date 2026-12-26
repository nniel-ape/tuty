use super::{OpenPalette, WorkspaceView};
use gpui_kit::*;
use tuty_protocol::{CommandList, Request, UserCommand, WorkspaceId};

pub(super) struct Commands {
    pub items: Vec<(UserCommand, Option<KeyBinding>)>,
    palette: KeyBinding,
    loaded: bool,
    pub error: Option<String>,
}
impl Default for Commands {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            palette: KeyBinding::new("cmd-shift-p", OpenPalette, None),
            loaded: false,
            error: None,
        }
    }
}

impl Commands {
    pub(super) fn palette_shortcut(&self) -> Option<String> {
        shortcut_label(&self.palette)
    }
}

impl WorkspaceView {
    pub(crate) fn check_trusted_shortcut(&self, stroke: &Keystroke) -> Result<(), String> {
        if !self.custom.loaded {
            return Err("Workspace shortcuts are still loading. Try again in a moment.".into());
        }
        let pressed = std::slice::from_ref(stroke);
        if self.custom.palette.match_keystrokes(pressed).is_some() {
            return Err("This shortcut is assigned to Command Palette.".into());
        }
        if let Some(owner) = self.custom.items.iter().find_map(|(command, binding)| {
            binding
                .as_ref()?
                .match_keystrokes(pressed)
                .map(|_| command.title.as_str())
        }) {
            return Err(format!("This shortcut is assigned to {owner}."));
        }
        Ok(())
    }

    pub(super) fn configure(&mut self, list: CommandList, cx: &App) {
        let mut commands = Commands {
            error: list.error,
            loaded: true,
            ..Default::default()
        };
        if let Some(keys) = list.palette_shortcut {
            match binding(&keys, cx) {
                Ok(binding) => commands.palette = binding,
                Err(error) => commands.error = Some(error),
            }
        }
        for command in list.commands {
            let shortcut = command
                .shortcut
                .as_ref()
                .and_then(|keys| match binding(keys, cx) {
                    Ok(binding) => Some(binding),
                    Err(error) => {
                        commands.error = Some(error);
                        None
                    }
                });
            commands.items.push((command, shortcut));
        }
        self.custom = commands;
    }

    pub(super) fn user_command(
        &mut self,
        workspace: WorkspaceId,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.navigation.is_some()
            || !self.connected
            || self
                .layout
                .as_ref()
                .and_then(|layout| layout.tree.workspace(workspace))
                .is_none()
            || !self
                .custom
                .items
                .iter()
                .any(|(command, _)| command.id == id)
        {
            self.restore_focus(window, cx);
            return;
        }
        let key = format!("user:{id}");
        self.navigate(Request::RunCommand { workspace, id }, window, cx);
        if self.navigation.is_some() {
            crate::command_history::record(cx, key);
        }
    }

    pub(super) fn custom_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if crate::settings::is_open(window, cx)
            || (event.keystroke.modifiers.platform && event.keystroke.key == ",")
        {
            return;
        }
        let pressed = std::slice::from_ref(&event.keystroke);
        if self.custom.palette.match_keystrokes(pressed) == Some(false) {
            if !event.is_held {
                window.dispatch_action(Box::new(OpenPalette), cx);
            }
            cx.stop_propagation();
        } else if self.navigation.is_none()
            && self.palette.is_none()
            && self.rename.is_none()
            && self.menu.is_none()
            && event.keystroke.modifiers.modified()
            && let Some(&command) = super::Builtin::ALL.iter().find(|command| {
                self.available(**command, cx)
                    && command
                        .override_binding(cx)
                        .is_some_and(|binding| binding.match_keystrokes(pressed) == Some(false))
            })
        {
            if !event.is_held {
                self.perform(command, window, cx);
            }
            cx.stop_propagation();
        } else if self.scenes.active.is_none()
            && self.dashboard.is_none()
            && self.navigation.is_none()
            && self.connected
            && self.palette.is_none()
            && self.rename.is_none()
            && self.menu.is_none()
            && let Some(workspace) = self.active().map(|workspace| workspace.id)
            && let Some((command, _)) = self.custom.items.iter().find(|(_, binding)| {
                binding
                    .as_ref()
                    .is_some_and(|binding| binding.match_keystrokes(pressed) == Some(false))
            })
        {
            if !event.is_held {
                self.user_command(workspace, command.id.clone(), window, cx);
            }
            cx.stop_propagation();
        } else {
            let origin = self.origin();
            let contribution = if self.dashboard.is_none()
                && self.navigation.is_none()
                && self.palette.is_none()
                && self.rename.is_none()
                && self.menu.is_none()
            {
                self.contribution_commands(origin, cx)
                    .find_map(|(entry, command)| {
                        (!command.shortcut.is_empty())
                            .then(|| binding(command.shortcut, cx).ok())
                            .flatten()
                            .filter(|binding| binding.match_keystrokes(pressed) == Some(false))
                            .map(|_| (entry.key, command.id))
                    })
            } else {
                None
            };
            if let Some((key, id)) = contribution {
                if !event.is_held {
                    self.invoke_contribution(key, id, origin, window, cx);
                }
                cx.stop_propagation();
            } else {
                self.extension_key(event, window, cx);
            }
        }
    }
}

fn binding(keys: &str, cx: &App) -> Result<KeyBinding, String> {
    KeyBinding::load(keys, Box::new(OpenPalette), None, false, None, cx)
        .map_err(|error| format!("Invalid shortcut {keys}: {error}"))
}

pub(super) fn shortcut_label(binding: &KeyBinding) -> Option<String> {
    let key = binding.keystrokes().first()?;
    Some(gpui_kit::component::kbd::Kbd::format(&Keystroke {
        modifiers: *key.modifiers(),
        key: key.key().into(),
        key_char: None,
    }))
}
