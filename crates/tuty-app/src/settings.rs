//! User-wide presentation settings and their dialog.
use crate::terminal::colors::TerminalColors;
pub(crate) mod agents;
mod dock_icon;
pub(crate) mod extension_bar;
pub(crate) mod projects;
use dock_icon::DockIcon;
mod storage;
mod themes;
use gpui_kit::{assets::IconName, component::switch::Switch};
use gpui_kit::{
    base::Selectable,
    component::{
        ActiveTheme, Disableable, IndexPath, Sizable, Theme, ThemeMode, WindowExt,
        button::{Button, ButtonVariants},
        scroll::ScrollableElement,
        searchable_list::SearchableVec,
        select::{Select, SelectEvent, SelectState},
    },
    prelude::FluentBuilder,
    *,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};
use storage::{Edit, Writer, load};
use themes::Catalog;

pub(crate) fn notification_text(theme: &Theme) -> Hsla {
    theme.link
}

pub(crate) const SOFT_ORANGE: u32 = 0xff854d;
const SYSTEM_FONT: &str = "System Default";
const TERMINAL_FONT: &str = "Menlo";
const MIN_SIZE: u16 = 10;
const MAX_SIZE: u16 = 32;

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ColorMode {
    System,
    Light,
    #[default]
    Dark,
}

#[derive(Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct Appearance {
    pub agents: agents::Agents,
    pub general: General,
    pub appearance: Style,
    pub terminal: Terminal,
    pub interface: Interface,
    pub extension_bar: extension_bar::ExtensionBar,
    pub projects: projects::Projects,
    pub extensions: projects::EnabledExtensions,
    pub dashboard: Dashboard,
    pub keybindings: Keybindings,
}

macro_rules! preferences {
    ($name:ident { $($field:ident: $ty:ty = $value:expr),* $(,)? }) => {
        #[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
        #[serde(default)]
        pub(crate) struct $name {
            $(pub $field: $ty,)*
        }

        impl Default for $name {
            fn default() -> Self {
                Self { $($field: $value,)* }
            }
        }
    };
}

preferences!(General {
    scroll_speed: u16 = 1,
    right_click_paste: bool = false,
    click_to_expand: bool = false,
    confirm_terminate: bool = true,
});
preferences!(Style {
    theme: ColorMode = ColorMode::Dark,
    dock_icon: DockIcon = DockIcon::FollowTheme,
    light: String = themes::LIGHT.into(),
    dark: String = themes::DARK.into(),
    interface_font: String = SYSTEM_FONT.into(),
    interface_size: u16 = 15,
    sidebar_size: u16 = 13,
    row_height: u16 = 26,
    bold: bool = true,
    inactive_mute: u16 = 20,
});
#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ScratchScope {
    Application,
    Workspace,
    Tab,
}

preferences!(Terminal {
    quick_shortcut: crate::quick::Shortcut = crate::quick::Shortcut::default(),
    scratch_scope: ScratchScope = ScratchScope::Workspace,
    terminal_font: String = TERMINAL_FONT.into(),
    terminal_size: u16 = 14,
    theme: String = "Inherit".into(),
    line_height: u16 = 130,
    padding: u16 = 8,
    cursor: Cursor = Cursor::Default,
    blink: bool = false,
});
#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Cursor {
    Default,
    Block,
    Beam,
    Underline,
}
#[derive(Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct Keybindings {
    pub current_workspace_only: bool,
    pub commands: BTreeMap<String, String>,
}

preferences!(Dashboard {
    current_workspace: bool = false,
});
#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TitleAction {
    Dashboard,
    Scratch,
    Split,
    ToolActions,
}

impl TitleAction {
    pub(crate) const DEFAULT: [Self; 4] = [
        Self::Dashboard,
        Self::Scratch,
        Self::Split,
        Self::ToolActions,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Dashboard => "Dashboard",
            Self::Scratch => "Scratch Terminal",
            Self::Split => "Split controls",
            Self::ToolActions => "Tool actions",
        }
    }
}

preferences!(Interface {
    sidebar_toggle: bool = true,
    workspace_name: bool = true,
    session_name: bool = true,
    split: bool = true,
    new_workspace: bool = true,
    new_tab: bool = true,
    workspace_icons: bool = true,
    session_icons: bool = true,
    activity: bool = true,
    tool_animations: bool = true,
    show_git_popup_on_click: bool = false,
    dashboard_button: bool = true,
    scratch_button: bool = true,
    tool_buttons: bool = true,
    title_action_order: Vec<TitleAction> = TitleAction::DEFAULT.to_vec(),
});

impl Interface {
    pub(crate) fn title_actions(&self) -> Vec<TitleAction> {
        let mut order = Vec::new();
        for action in self
            .title_action_order
            .iter()
            .copied()
            .chain(TitleAction::DEFAULT)
        {
            if !order.contains(&action) {
                order.push(action);
            }
        }
        order
    }
}

pub(crate) fn edit_project_bar(
    window: &mut Window,
    cx: &mut App,
    root: String,
    panel: extension_bar::ExtensionBar,
) {
    let store = cx.global::<Settings>().0.clone();
    store.update(cx, |store, cx| {
        store.change(window, cx, |appearance| {
            let project = appearance.projects.overrides.entry(root).or_default();
            let density = panel.density;
            let previous = project.panel.as_ref().and_then(|p| p.density);
            let mut next = projects::PersonalPanel::from(panel);
            next.density = if density == previous.unwrap_or(appearance.extension_bar.density) {
                previous
            } else {
                Some(density)
            };
            project.panel = Some(next);
        })
    });
}

pub(crate) fn set_project_bar_position(
    window: &mut Window,
    cx: &mut App,
    root: String,
    position: extension_bar::BarPosition,
) {
    let store = cx.global::<Settings>().0.clone();
    store.update(cx, |store, cx| {
        store.change(window, cx, |appearance| {
            appearance
                .projects
                .overrides
                .entry(root)
                .or_default()
                .position = Some(position);
        })
    });
}

pub(crate) fn reset_bar(window: &mut Window, cx: &mut App, root: Option<String>) {
    let store = cx.global::<Settings>().0.clone();
    store.update(cx, |store, cx| {
        if let Some(root) = root {
            store.change(window, cx, |a| {
                if let Some(p) = a.projects.overrides.get_mut(&root) {
                    p.panel = None;
                    p.position = None;
                }
            })
        } else {
            store.edit(window, cx, Some(Reset::ExtensionBar), |a| {
                a.extension_bar = extension_bar::ExtensionBar::default()
            })
        }
    });
}

pub(crate) fn edit_global_bar(
    window: &mut Window,
    cx: &mut App,
    panel: extension_bar::ExtensionBar,
) {
    let store = cx.global::<Settings>().0.clone();
    store.update(cx, |store, cx| {
        store.change(window, cx, |appearance| appearance.extension_bar = panel)
    });
}

pub(super) fn installed(cx: &App) -> bool {
    cx.try_global::<Settings>().is_some()
}

pub(crate) fn current(cx: &App) -> &Appearance {
    &cx.global::<Settings>().0.read(cx).appearance
}

pub(crate) fn observe_workspace_preferences(cx: &mut Context<crate::workspace::WorkspaceView>) {
    let store = cx.global::<Settings>().0.clone();
    cx.observe(&store, |view, _, cx| view.sync_contributions(cx))
        .detach();
}

pub(crate) fn symbol_fallback(cx: &App) -> Option<FontFallbacks> {
    cx.global::<Settings>().0.read(cx).symbol_fallback.clone()
}

fn symbol_font(names: &[String]) -> Option<&str> {
    names
        .iter()
        .map(String::as_str)
        .filter(|name| name.ends_with("Nerd Font Mono") || name.ends_with("Nerd Font"))
        .min_by_key(|name| {
            (
                !name.ends_with(" Mono"),
                !name.starts_with("Symbols "),
                *name,
            )
        })
}
pub(crate) fn colors(cx: &App) -> &TerminalColors {
    cx.global::<TerminalColors>()
}
impl Global for TerminalColors {}

pub(super) struct Startup {
    path: Option<PathBuf>,
    appearance: Appearance,
    error: Option<String>,
}

impl Startup {
    pub(crate) fn enabled_extensions(&self) -> &projects::EnabledExtensions {
        &self.appearance.extensions
    }

    pub fn quick_shortcut(&self) -> crate::quick::Shortcut {
        self.appearance.terminal.quick_shortcut
    }
    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        Self {
            path: None,
            appearance: Appearance::default(),
            error: None,
        }
    }

    pub(super) fn load() -> Self {
        let path = std::env::var_os("TUTY_SETTINGS")
            .map(PathBuf::from)
            .or_else(|| {
                Some(
                    PathBuf::from(std::env::var_os("HOME")?)
                        .join("Library/Application Support/Tuty/settings-v2.toml"),
                )
            });
        let result = path.as_deref().map(load).transpose();
        let (appearance, error) = match result {
            Ok(appearance) => (appearance.unwrap_or_default(), None),
            Err(error) => (
                Appearance::default(),
                Some(format!("Could not load appearance. {error:#}")),
            ),
        };
        Self {
            path,
            appearance,
            error,
        }
    }

    pub(super) fn install(self, window: &mut Window, cx: &mut App) {
        let Startup {
            path,
            mut appearance,
            error,
        } = self;
        let text = cx.text_system();
        let fonts = text.all_font_names();
        let symbol_fallback =
            symbol_font(&fonts).map(|name| FontFallbacks::from_fonts(vec![name.to_owned()]));
        if !fonts.contains(&appearance.appearance.interface_font) {
            appearance.appearance.interface_font = SYSTEM_FONT.into();
        }
        if !fonts.contains(&appearance.terminal.terminal_font)
            || !monospace(text, &appearance.terminal.terminal_font)
        {
            appearance.terminal.terminal_font = TERMINAL_FONT.into();
        }
        let writer = path.clone().map(Writer::start);
        let results = writer.as_ref().map(|writer| writer.results.clone());
        let state = cx.new(|_| Store {
            path,
            writer,
            appearance,
            symbol_fallback,
            error,
            revision: 0,
        });
        if let Some(mut results) = results {
            let store = state.downgrade();
            cx.spawn(async move |cx| {
                while results.changed().await.is_ok() {
                    let result = results.borrow_and_update().clone();
                    if store
                        .update(cx, |store, cx| {
                            if result.revision == store.revision {
                                store.error = result.error;
                                cx.notify();
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        }
        cx.set_global(Catalog::builtin());
        // Keep external file I/O off the launch path. Resolve the current
        // preferences when discovery completes, even after an intervening edit.
        if !cfg!(test) {
            let main = window.window_handle();
            let discovery = cx.background_spawn(async { Catalog::load() });
            cx.spawn(async move |cx| {
                let catalog = discovery.await;
                cx.update(|cx| {
                    cx.set_global(catalog);
                    let _ = main.update(cx, |_, window, cx| apply_theme(window, cx));
                });
            })
            .detach();
        }
        cx.set_global(Settings(state));
        cx.on_app_quit(|cx| drain_writes(cx)).detach();
        apply_theme(window, cx);
        window
            .observe_window_appearance(|window, cx| {
                if cx
                    .global::<Settings>()
                    .0
                    .read(cx)
                    .appearance
                    .appearance
                    .theme
                    == ColorMode::System
                {
                    apply_theme(window, cx);
                }
            })
            .detach();
    }
}

struct Settings(Entity<Store>);
impl Global for Settings {}

struct Store {
    path: Option<PathBuf>,
    writer: Option<Writer>,
    appearance: Appearance,
    symbol_fallback: Option<FontFallbacks>,
    error: Option<String>,
    revision: u64,
}

#[derive(Clone, Copy)]
enum Reset {
    All,
    ExtensionBar,
}

impl Store {
    fn change(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut Appearance),
    ) {
        self.edit(window, cx, None, edit);
    }

    fn edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        reset: Option<Reset>,
        edit: impl FnOnce(&mut Appearance),
    ) {
        let previous = self.appearance.clone();
        edit(&mut self.appearance);
        if self.appearance.terminal.quick_shortcut != previous.terminal.quick_shortcut {
            crate::quick::bind(self.appearance.terminal.quick_shortcut, cx);
        }
        if self.appearance != previous {
            apply(&self.appearance, window, cx);
        } else if reset.is_none() && self.error.is_none() {
            return;
        }

        if let Some(writer) = &self.writer {
            self.revision += 1;
            writer.send(
                self.revision,
                match reset {
                    Some(Reset::ExtensionBar) => Edit::reset_extension_bar(&self.appearance),
                    _ => Edit::between(&previous, &self.appearance, reset.is_some()),
                },
            );
        } else {
            self.error =
                Some("Could not save appearance. The home directory is unavailable.".into());
        }
        cx.notify();
    }
}

pub(super) fn drain_writes(cx: &App) -> impl Future<Output = ()> + use<> {
    let active = cx.try_global::<Settings>().and_then(|settings| {
        let store = settings.0.read(cx);
        Some((store.writer.as_ref()?.results.clone(), store.revision))
    });
    async move {
        if let Some((mut results, revision)) = active {
            let _ = results.wait_for(|result| result.revision >= revision).await;
        }
    }
}

pub(super) fn apply_theme(window: &mut Window, cx: &mut App) {
    let appearance = cx.global::<Settings>().0.read(cx).appearance.clone();
    apply(&appearance, window, cx);
}

fn resolve_theme(
    appearance: &Appearance,
    system: ThemeMode,
    catalog: &Catalog,
) -> (ThemeMode, themes::Ui, TerminalColors) {
    let mode = match appearance.appearance.theme {
        ColorMode::System => system,
        ColorMode::Light => ThemeMode::Light,
        ColorMode::Dark => ThemeMode::Dark,
    };

    let chosen = if mode.is_dark() {
        &appearance.appearance.dark
    } else {
        &appearance.appearance.light
    };
    let selected = catalog
        .find(chosen)
        .filter(|t| t.dark == mode.is_dark())
        .unwrap_or_else(|| catalog.base(mode.is_dark()));
    let palette = catalog
        .find(&appearance.terminal.theme)
        .unwrap_or(selected)
        .colors
        .clone();
    (mode, selected.ui, palette)
}

fn apply(appearance: &Appearance, window: &mut Window, cx: &mut App) {
    let (mode, ui, palette) = resolve_theme(
        appearance,
        ThemeMode::from(window.appearance()),
        cx.global::<Catalog>(),
    );
    appearance.appearance.dock_icon.apply(mode, cx);
    Theme::change(mode, None, cx);
    cx.set_global(palette);
    Theme::update(cx, |theme| {
        ui.apply(theme);
        theme.font_family = if appearance.appearance.interface_font == SYSTEM_FONT {
            ".SystemUIFont".into()
        } else {
            appearance.appearance.interface_font.clone().into()
        };
        theme.font_size = px(f32::from(appearance.appearance.interface_size));
        theme.mono_font_family = appearance.terminal.terminal_font.clone().into();
        theme.mono_font_size = px(f32::from(appearance.terminal.terminal_size));
    });
    cx.refresh_windows();
    fit_controls(window, cx);
}

/// Keep compact windows usable at large interface sizes. This affects
/// rem-based controls only. Terminal cells and sidebar text keep their own sizes.
pub(super) fn fit_controls(window: &mut Window, cx: &App) {
    let size = window.viewport_size();
    let limit = (size.width / 20.).min(size.height / 16.).max(px(15.));
    window.set_rem_size(cx.theme().font_size.min(limit));
}

pub(super) fn is_open(window: &mut Window, cx: &mut App) -> bool {
    window.has_active_dialog(cx)
}

pub(super) fn show(
    workspace: Option<WeakEntity<crate::workspace::WorkspaceView>>,
    window: &mut Window,
    cx: &mut App,
) {
    show_page(workspace, 0, window, cx);
}

pub(super) fn show_page(
    workspace: Option<WeakEntity<crate::workspace::WorkspaceView>>,
    page: usize,
    window: &mut Window,
    cx: &mut App,
) {
    let store = cx.global::<Settings>().0.clone();
    let root = workspace
        .as_ref()
        .and_then(|view| view.upgrade())
        .and_then(|view| view.read(cx).project_root());
    let panel = cx.new(|cx| {
        let mut panel = Panel::new(store, window, cx);
        panel.workspace = workspace.clone();
        panel.project_root = root;
        panel.page = page;
        panel
    });
    let selected = panel.read(cx).pages[panel.read(cx).page].clone();
    window.open_dialog(cx, move |dialog, window, _| {
        let workspace = workspace.clone();
        let height = (window.viewport_size().height - px(100.)).clamp(px(140.), px(680.));
        dialog
            .title("Settings")
            .width(px(720.))
            .margin_top(px(24.))
            .overlay_closable(false)
            .entrance(gpui_kit::component::dialog::DialogEntrance::None)
            .on_close(move |_, window, cx| {
                let workspace = workspace.clone();
                window.defer(cx, move |window, cx| {
                    if !is_open(window, cx)
                        && let Some(view) = workspace.and_then(|view| view.upgrade())
                    {
                        view.update(cx, |view, cx| view.apply_scratch_scope(window, cx));
                    }
                });
            })
            .child(div().h(height).child(panel.clone()))
    });
    selected.focus(window, cx);
}

type FontSelect = SelectState<SearchableVec<SharedString>>;

struct Panel {
    pages: [FocusHandle; 11],
    installation: agents::Installation,
    agent_busy: bool,
    agent_help: bool,
    agent_error: Option<String>,
    workspace: Option<WeakEntity<crate::workspace::WorkspaceView>>,
    recording_shortcut: Option<crate::workspace::Builtin>,
    shortcut_error: Option<String>,
    project_root: Option<PathBuf>,
    page: usize,
    themes: [Entity<FontSelect>; 3],
    store: Entity<Store>,
    interface: Entity<FontSelect>,
    terminal: Entity<FontSelect>,
}

impl Panel {
    const WORKSPACE_KEYBINDINGS_HINT: &str =
        "Open Settings from a workspace window to change workspace shortcuts.";

    fn keybinding_settings(&self, cx: &Context<Self>) -> Div {
        use crate::workspace::Builtin;
        if self
            .workspace
            .as_ref()
            .and_then(WeakEntity::upgrade)
            .is_none()
        {
            return div().child(
                div()
                    .id("workspace-keybindings-required")
                    .test_support()
                    .role(Role::Status)
                    .aria_label(Self::WORKSPACE_KEYBINDINGS_HINT)
                    .child(Self::WORKSPACE_KEYBINDINGS_HINT),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_1()
            .children(self.shortcut_error.as_ref().map(|error| {
                div()
                    .id("shortcut-conflict")
                    .test_support()
                    .role(Role::Status)
                    .aria_label(error.clone())
                    .text_sm()
                    .text_color(cx.theme().danger)
                    .child(error.clone())
            }))
            .children(
                Builtin::ALL
                    .iter()
                    .copied()
                    .filter(|command| *command != Builtin::Settings)
                    .map(|command| {
                        let key = command.preference_key();
                        let override_set = self
                            .store
                            .read(cx)
                            .appearance
                            .keybindings
                            .commands
                            .contains_key(key);
                        let mut label = command.shortcut(cx);
                        if label.is_empty() {
                            label = "Set Shortcut".into();
                        }
                        if self.recording_shortcut == Some(command) {
                            label = "Press a Shortcut".into();
                        }
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(div().truncate().child(command.title()))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        Button::new(format!("shortcut-{key}"))
                                            .small()
                                            .outline()
                                            .label(label)
                                            .on_click(cx.listener(move |panel, _, _, cx| {
                                                panel.recording_shortcut = Some(command);
                                                panel.shortcut_error = None;
                                                cx.notify();
                                            })),
                                    )
                                    .children(override_set.then(|| {
                                        Button::new(format!("reset-shortcut-{key}"))
                                            .small()
                                            .ghost()
                                            .label("Reset")
                                            .on_click(cx.listener(move |panel, _, window, cx| {
                                                panel.store.update(cx, |store, cx| {
                                                    store.change(window, cx, |appearance| {
                                                        appearance.keybindings.commands.remove(key);
                                                    })
                                                });
                                            }))
                                    })),
                            )
                    }),
            )
    }

    fn record_shortcut(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::workspace::Builtin;
        let Some(command) = self.recording_shortcut else {
            return;
        };
        let stroke = &event.keystroke;
        if stroke.key == "escape" && !stroke.modifiers.modified() {
            self.recording_shortcut = None;
            self.shortcut_error = None;
            cx.notify();
            return;
        }
        let name = stroke.unparse(OperatingSystem::Mac);
        let Some(workspace) = self.workspace.as_ref().and_then(WeakEntity::upgrade) else {
            self.recording_shortcut = None;
            cx.notify();
            return;
        };
        if let Err(error) = workspace.read(cx).check_trusted_shortcut(stroke) {
            self.shortcut_error = Some(error);
            cx.notify();
            return;
        }
        let reserved = [
            "cmd-q",
            "cmd-w",
            "cmd-shift-w",
            "cmd-shift-n",
            "cmd-shift-=",
            "cmd-+",
            "cmd-,",
            "cmd-shift-p",
            "ctrl-tab",
            "ctrl-cmd-tab",
            "ctrl-shift-tab",
            "ctrl-cmd-shift-tab",
            "cmd-c",
            "cmd-v",
            "cmd-a",
        ];
        let conflict = Builtin::ALL.iter().copied().any(|other| {
            other != command
                && (!other.default_key().is_empty()
                    && Keystroke::parse(other.default_key())
                        .is_ok_and(|key| key.unparse(OperatingSystem::Mac) == name)
                    || self
                        .store
                        .read(cx)
                        .appearance
                        .keybindings
                        .commands
                        .get(other.preference_key())
                        .is_some_and(|key| key == &name))
        });
        if !stroke.modifiers.platform && !stroke.modifiers.control
            || reserved.contains(&name.as_str())
            || conflict
        {
            self.shortcut_error =
                Some("Choose an unused key combination with Command or Control.".into());
            cx.notify();
            return;
        }
        self.store.update(cx, |store, cx| {
            store.change(window, cx, |appearance| {
                appearance
                    .keybindings
                    .commands
                    .insert(command.preference_key().into(), name);
            })
        });
        self.recording_shortcut = None;
        self.shortcut_error = None;
        cx.notify();
    }

    fn theme_names(index: usize, cx: &App) -> Vec<SharedString> {
        let mut names: Vec<SharedString> = cx
            .global::<Catalog>()
            .0
            .iter()
            .filter(|e| index == 2 || e.dark == (index == 0))
            .map(|e| e.label.clone().into())
            .collect();
        if index == 2 {
            names.insert(0, "Inherit".into());
        }
        names
    }
    fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let appearance = store.read(cx).appearance.clone();
        let mut names = cx.text_system().all_font_names();
        names.sort_unstable_by_key(|name| name.to_lowercase());
        names.dedup();
        let text = cx.text_system().clone();
        let monospace_names = names.iter().filter(|name| monospace(&text, name));
        let terminal = font_select(
            std::iter::once(TERMINAL_FONT.into()).chain(
                monospace_names
                    .filter(|name| name.as_str() != TERMINAL_FONT)
                    .map(|name| name.clone().into()),
            ),
            &appearance.terminal.terminal_font,
            window,
            cx,
        );
        let interface = font_select(
            std::iter::once(SYSTEM_FONT.into()).chain(names.into_iter().map(Into::into)),
            &appearance.appearance.interface_font,
            window,
            cx,
        );
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        cx.subscribe_in(
            &interface,
            window,
            |panel, _, event: &SelectEvent<_>, window, cx| {
                let SelectEvent::Confirm(Some(name)) = event else {
                    return;
                };
                panel.store.update(cx, |store, cx| {
                    store.change(window, cx, |appearance| {
                        appearance.appearance.interface_font = name.to_string()
                    });
                });
            },
        )
        .detach();
        cx.subscribe_in(
            &terminal,
            window,
            |panel, _, event: &SelectEvent<_>, window, cx| {
                let SelectEvent::Confirm(Some(name)) = event else {
                    return;
                };
                panel.store.update(cx, |store, cx| {
                    store.change(window, cx, |appearance| {
                        appearance.terminal.terminal_font = name.to_string()
                    });
                });
            },
        )
        .detach();

        cx.observe_global_in::<Catalog>(window, |panel, window, cx| {
            let prefs = panel.store.read(cx).appearance.clone();
            let selected = [
                prefs.appearance.dark,
                prefs.appearance.light,
                prefs.terminal.theme,
            ];
            for (index, select) in panel.themes.iter().enumerate() {
                let items = Self::theme_names(index, cx);
                select.update(cx, |state, cx| {
                    state.set_items(SearchableVec::new(items), window, cx);
                    state.set_selected_value(&selected[index].clone().into(), window, cx);
                });
            }
        })
        .detach();
        let themes = [
            &appearance.appearance.dark,
            &appearance.appearance.light,
            &appearance.terminal.theme,
        ]
        .map(|s| s.clone());
        let themes = std::array::from_fn(|index| {
            let names = Self::theme_names(index, cx);
            let select = font_select(names.into_iter(), &themes[index], window, cx);
            cx.subscribe_in(
                &select,
                window,
                move |panel, _, event: &SelectEvent<_>, window, cx| {
                    if let SelectEvent::Confirm(Some(name)) = event {
                        panel.store.update(cx, |store, cx| {
                            store.change(window, cx, |a| {
                                let target = match index {
                                    0 => &mut a.appearance.dark,
                                    1 => &mut a.appearance.light,
                                    _ => &mut a.terminal.theme,
                                };
                                *target = name.to_string();
                            })
                        });
                    }
                },
            )
            .detach();
            select
        });
        Self {
            installation: Default::default(),
            agent_busy: false,
            agent_help: false,
            agent_error: None,
            pages: std::array::from_fn(|_| cx.focus_handle()),
            workspace: None,
            project_root: None,
            recording_shortcut: None,
            shortcut_error: None,
            page: 1,
            themes,
            store,
            interface,
            terminal,
        }
    }

    fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let defaults = Appearance::default();
        for (select, font) in [
            (&self.themes[0], &defaults.appearance.dark),
            (&self.themes[1], &defaults.appearance.light),
            (&self.themes[2], &defaults.terminal.theme),
            (&self.interface, &defaults.appearance.interface_font),
            (&self.terminal, &defaults.terminal.terminal_font),
        ] {
            select.update(cx, |select, cx| {
                select.set_selected_value(&font.clone().into(), window, cx)
            });
        }
        self.store.update(cx, |store, cx| {
            store.edit(window, cx, Some(Reset::All), |appearance| {
                *appearance = defaults
            })
        });
    }
}

impl Panel {
    fn title_action_order(&self, cx: &Context<Self>) -> Div {
        let order = self.store.read(cx).appearance.interface.title_actions();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .children(order.into_iter().enumerate().map(|(index, action)| {
                let controls = [
                    ("Earlier", index.checked_sub(1)),
                    (
                        "Later",
                        (index + 1 < TitleAction::DEFAULT.len()).then_some(index + 1),
                    ),
                ];
                setting(action.label(), "Set this action’s order in the title bar.").row(
                    div()
                        .flex()
                        .children(controls.into_iter().map(|(label, target)| {
                            Button::new(format!("title-action-{}-{label}", action.label()))
                                .small()
                                .outline()
                                .label(label)
                                .disabled(target.is_none())
                                .on_click(cx.listener(move |panel, _, window, cx| {
                                    let Some(target) = target else { return };
                                    panel.store.update(cx, |store, cx| {
                                        store.change(window, cx, |appearance| {
                                            let mut order = appearance.interface.title_actions();
                                            if let Some(current) =
                                                order.iter().position(|&entry| entry == action)
                                            {
                                                order.swap(current, target);
                                                appearance.interface.title_action_order = order;
                                            }
                                        })
                                    });
                                }))
                        })),
                )
            }))
    }

    fn toggle(
        &self,
        option: Setting,
        field: fn(&mut Appearance) -> &mut bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let checked = *field(&mut self.store.read(cx).appearance.clone());
        let store = self.store.clone();
        let change = move |next, window: &mut Window, cx: &mut App| {
            store.update(cx, |store, cx| {
                store.change(window, cx, |a| *field(a) = next)
            });
        };
        let click = change.clone();
        div()
            .flex()
            .items_center()
            .gap_3()
            .child(
                option
                    .caption()
                    .flex_1()
                    .cursor_pointer()
                    .hover(|style| {
                        style
                            .text_color(cx.theme().link)
                            .underline()
                            .text_decoration_color(cx.theme().button_primary_hover)
                    })
                    .on_click(move |_, w, cx| click(!checked, w, cx)),
            )
            .child(
                Switch::new(option.label)
                    .accessibility_label(option.label)
                    .checked(checked)
                    .tooltip(option.help)
                    .tooltip_show_delay(std::time::Duration::from_millis(500))
                    .on_change(move |next, w, cx| change(*next, w, cx)),
            )
            .into_any_element()
    }

    fn step(
        &self,
        option: Setting,
        range: std::ops::RangeInclusive<u16>,
        step: i16,
        unit: &'static str,
        field: fn(&mut Appearance) -> &mut u16,
        cx: &Context<Self>,
    ) -> AnyElement {
        let value = *field(&mut self.store.read(cx).appearance.clone());
        let button = |amount: i16| {
            let next = value
                .saturating_add_signed(amount)
                .clamp(*range.start(), *range.end());
            let store = self.store.clone();
            let verb = if amount < 0 { "Decrease" } else { "Increase" };
            let id = format!("{}-{}", option.id(), verb.to_lowercase());
            let label = format!("{verb} {}", option.label.to_lowercase());
            let hint = if value == next {
                let bound = if amount < 0 { "Minimum" } else { "Maximum" };
                format!("{bound} {} · {value}{unit}", option.label.to_lowercase())
            } else {
                format!("{label} to {next}{unit}")
            };
            crate::hint(format!("hint-{id}"), hint).child(
                Button::new(id)
                    .label(if amount < 0 { "−" } else { "+" })
                    .accessibility_label(label)
                    .outline()
                    .disabled(value == next)
                    .on_click(move |_, window, cx| {
                        store.update(cx, |store, cx| {
                            store.change(window, cx, |a| *field(a) = next)
                        })
                    }),
            )
        };
        option
            .row(
                div()
                    .flex()
                    .items_center()
                    .child(button(-step))
                    .child(
                        div()
                            .w(px(76.))
                            .text_sm()
                            .text_center()
                            .child(format!("{value}{unit}")),
                    )
                    .child(button(step)),
            )
            .into_any_element()
    }
}
impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.read(cx);
        let appearance = &store.appearance;
        let theme = cx.theme();
        fit_controls(window, cx);
        let colors = colors(cx);
        let width = window.viewport_size().width.min(px(680.));
        let compact = width < px(90.) + window.rem_size() * 23.;
        let narrow = width < px(100.) + window.rem_size() * 16.;
        let group = |name: &'static str| {
            div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .gap_2()
                .bg(theme.muted)
                .rounded_lg()
                .p_3()
                .child(section_title(name))
        };
        let toggle = |label, field| self.toggle(label, field, cx);
        let pick = |i: usize, id: &'static str| {
            Select::new(&self.themes[i])
                .id(id)
                .accessibility_label(["Dark theme", "Light theme", "Terminal colors"][i])
                .search_placeholder("Find a theme…")
        };
        let body = div().flex().flex_col().gap_4().p_4();
        let mode_control = div().flex().flex_wrap().gap_1().children(
            [
                (ColorMode::System, "System", "theme-system"),
                (ColorMode::Light, "Light", "theme-light"),
                (ColorMode::Dark, "Dark", "theme-dark"),
            ]
            .map(|(mode, label, id)| {
                Button::new(id)
                    .label(label)
                    .selected(appearance.appearance.theme == mode)
                    .aria_selected(appearance.appearance.theme == mode)
                    .on_click(cx.listener(move |panel, _, window, cx| {
                        panel.store.update(cx, |store, cx| {
                            store.change(window, cx, |appearance| {
                                appearance.appearance.theme = mode
                            });
                        });
                    }))
            }),
        );
        let dock_control = div().flex().flex_wrap().gap_1().children(
            [
                (DockIcon::FollowTheme, "Follow Theme", "dock-auto"),
                (DockIcon::Plum, "Plum", "dock-plum"),
                (DockIcon::Orange, "Orange", "dock-orange"),
            ]
            .map(|(choice, label, id)| {
                let selected = appearance.appearance.dock_icon == choice;
                Button::new(id)
                    .label(label)
                    .selected(selected)
                    .aria_selected(selected)
                    .on_click(cx.listener(move |panel, _, window, cx| {
                        panel.store.update(cx, |store, cx| {
                            store.change(window, cx, |a| a.appearance.dock_icon = choice);
                        });
                    }))
            }),
        );
        let cursor_control = div().flex().flex_wrap().children(
            [
                (Cursor::Default, "Auto"),
                (Cursor::Block, "Block"),
                (Cursor::Beam, "Beam"),
                (Cursor::Underline, "Line"),
            ]
            .map(|(shape, label)| {
                Button::new(label)
                    .label(label)
                    .ghost()
                    .selected(appearance.terminal.cursor == shape)
                    .aria_selected(appearance.terminal.cursor == shape)
                    .on_click(cx.listener(move |panel, _, w, cx| {
                        panel
                            .store
                            .update(cx, |s, cx| s.change(w, cx, |a| a.terminal.cursor = shape))
                    }))
            }),
        );
        const SESSION_HELP: &str = "Closing the window keeps sessions running. After a server restart, visible terminals start new shells in their saved folders.";
        let body = match self.page {
            0 => {
                let mouse = group("Mouse")
                    .child(self.step(
                        setting("Scroll speed", "Multiply the distance of each local scroll through terminal history."),
                        1..=10,
                        1,
                        "×",
                        |a| &mut a.general.scroll_speed,
                        cx,
                    ))
                    .child(toggle(
                        setting(
                            "Right-click pastes",
                            "Paste instead of opening the terminal menu. When a program handles the mouse, hold Shift for the local action.",
                        ),
                        |a| &mut a.general.right_click_paste,
                    ))
                    .child(toggle(
                        setting(
                            "Click workspace row to expand",
                            "Click the active workspace name to collapse or expand its tabs. The disclosure arrow always works.",
                        ),
                        |a| &mut a.general.click_to_expand,
                    ));
                let sessions = group("Sessions")
                    .child(toggle(
                        setting(
                            "Confirm before terminating",
                            "Ask before using Terminate Session. Closing a tab or pane always checks for running processes.",
                        ),
                        |a| &mut a.general.confirm_terminate,
                    ))
                    .child(div().text_sm().text_color(theme.muted_foreground).child(SESSION_HELP));
                body.child(mouse).child(sessions)
            }
            1 | 7 => {
                let appearance_group = group("Appearance")
                    .child(setting("Theme", "System follows the light or dark appearance of macOS.").row(mode_control))
                    .child(setting("Dark theme", "The interface palette used in dark mode.").row(pick(0, "dark-theme")))
                    .child(setting("Light theme", "The interface palette used in light mode.").row(pick(1, "light-theme")))
                    .child(setting("Dock icon", "Follow Theme uses Plum in dark mode and Orange in light mode.").row(dock_control))
                    .child(
                        setting("Interface font", "The font for menus, controls and workspace labels.")
                            .row(Select::new(&self.interface).id("interface-font").accessibility_label("Interface font")),
                    )
                    .child(self.step(
                        setting("Interface size", "Adjust text and spacing in the interface. Terminal text has a separate size."),
                        MIN_SIZE..=MAX_SIZE,
                        1,
                        " px",
                        |a| &mut a.appearance.interface_size,
                        cx,
                    ));
                let scratch_scope = div().flex().flex_wrap().children(
                    [
                        ("Application", ScratchScope::Application),
                        ("Workspace", ScratchScope::Workspace),
                        ("Tab", ScratchScope::Tab),
                    ]
                    .map(|(label, scope)| {
                        Button::new(format!("scratch-scope-{label}"))
                            .small()
                            .outline()
                            .label(label)
                            .selected(appearance.terminal.scratch_scope == scope)
                            .aria_selected(appearance.terminal.scratch_scope == scope)
                            .on_click(cx.listener(move |panel, _, window, cx| {
                                panel.store.update(cx, |store, cx| {
                                    store.change(window, cx, |appearance| {
                                        appearance.terminal.scratch_scope = scope;
                                    })
                                });
                            }))
                    }),
                );
                let quick_shortcut = div().flex().flex_wrap().children(
                    [
                        ("⌃⌥Space", crate::quick::Shortcut::ControlOptionSpace),
                        ("⌃⌥`", crate::quick::Shortcut::ControlOptionGrave),
                        ("Disabled", crate::quick::Shortcut::Disabled),
                    ]
                    .map(|(label, shortcut)| {
                        Button::new(format!("quick-shortcut-{label}"))
                            .small()
                            .outline()
                            .label(label)
                            .selected(appearance.terminal.quick_shortcut == shortcut)
                            .aria_selected(appearance.terminal.quick_shortcut == shortcut)
                            .on_click(cx.listener(move |panel, _, window, cx| {
                                panel.store.update(cx, |store, cx| {
                                    store.change(window, cx, |appearance| {
                                        appearance.terminal.quick_shortcut = shortcut;
                                    })
                                });
                            }))
                    }),
                );
                let terminals = group("Terminal")
                    .child(
                        setting("Terminal font", "Choose a monospaced font for the terminal grid.")
                            .row(Select::new(&self.terminal).id("terminal-font").accessibility_label("Terminal font")),
                    )
                    .child(self.step(
                        setting("Terminal size", "Change the size of terminal cells. Programs receive the updated window size."),
                        MIN_SIZE..=MAX_SIZE,
                        1,
                        " px",
                        |a| &mut a.terminal.terminal_size,
                        cx,
                    ))
                    .child(
                        setting(
                            "Colors",
                            "Inherit follows the interface theme. Choose a separate palette to keep the same terminal colors.",
                        )
                        .row(pick(2, "terminal-theme")),
                    )
                    .child(
                        div()
                            .rounded_md()
                            .px_3()
                            .py_2()
                            .mt_1()
                            .border_1()
                            .border_color(theme.border)
                            .bg(colors.background_hsla())
                            .text_color(colors.foreground_hsla())
                            .font_family(appearance.terminal.terminal_font.clone())
                            .text_size(px(f32::from(appearance.terminal.terminal_size)))
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(div().text_color(colors.ansi_hsla(2)).child("$"))
                            .child("echo ‘Hello, Tuty’")
                            .child(div().text_color(colors.ansi_hsla(4)).child("Aa  0O  1l")),
                    )
                    .child(self.step(
                        setting("Line height", "Adjust space between terminal rows. The minimum depends on the selected font."),
                        100..=200,
                        5,
                        "%",
                        |a| &mut a.terminal.line_height,
                        cx,
                    ))
                    .child(self.step(
                        setting("Padding", "Set the space between terminal text and the edge of each pane."),
                        0..=32,
                        1,
                        " px",
                        |a| &mut a.terminal.padding,
                        cx,
                    ))
                    .child(setting("Cursor", "Auto follows the cursor shape requested by the running program.").row(cursor_control))
                    .child(toggle(
                        setting("Blink cursor", "Allow the terminal cursor to blink in the focused pane."),
                        |a| &mut a.terminal.blink,
                    ));
                let sidebar = group("Sidebar and panes")
                    .child(self.step(
                        setting("Sidebar font", "Set the size of workspace and tab names."),
                        10..=22,
                        1,
                        " px",
                        |a| &mut a.appearance.sidebar_size,
                        cx,
                    ))
                    .child(self.step(
                        setting("Row height", "Set the minimum height of a sidebar row. Large text can make rows taller."),
                        22..=40,
                        2,
                        " px",
                        |a| &mut a.appearance.row_height,
                        cx,
                    ))
                    .child(toggle(
                        setting("Bold workspace names", "Use a heavier weight for project names in the sidebar."),
                        |a| &mut a.appearance.bold,
                    ))
                    .child(self.step(
                        setting(
                            "Dim inactive pane",
                            "Darken the unfocused half of a split. Set to 0% to keep both panes equally bright.",
                        ),
                        0..=80,
                        5,
                        "%",
                        |a| &mut a.appearance.inactive_mute,
                        cx,
                    ));
                if self.page == 1 { body.child(appearance_group).child(sidebar) } else {
                    body.child(terminals)
                    .child(
                        group("Scratch Terminal").child(
                            setting("Scope", "Choose where Scratch Terminal keeps its shell.")
                                .row(scratch_scope),
                        ),
                    )
                    .child(
                        group("Quick Terminal")
                            .child(
                                setting(
                                    "Global shortcut",
                                    "Open Quick Terminal while Tuty is running.",
                                )
                                .row(quick_shortcut),
                            )
                            .children(
                                crate::quick::error(cx)
                                    .map(|error| div().text_sm().child(error.to_owned())),
                            ),
                    )
                }
            }
            2 => {
                let titlebar = group("Title bar")
                    .child(toggle(
                        setting(
                            "Sidebar toggle",
                            "Show the button above the sidebar. You can also press ⌃⌘S.",
                        ),
                        |a| &mut a.interface.sidebar_toggle,
                    ))
                    .child(toggle(
                        setting(
                            "Workspace name",
                            "Show the active project name in the title bar.",
                        ),
                        |a| &mut a.interface.workspace_name,
                    ))
                    .child(toggle(
                        setting(
                            "Session name",
                            "Show the current tab name or live terminal title in the title bar.",
                        ),
                        |a| &mut a.interface.session_name,
                    ))
                    .child(toggle(
                        setting(
                            "Split view",
                            "Show the button to split a tab or switch between its two panes.",
                        ),
                        |a| &mut a.interface.split,
                    ))
                    .child(toggle(setting("Dashboard button", "Show Dashboard in the title bar."), |a| &mut a.interface.dashboard_button))
                    .child(toggle(setting("Scratch button", "Show Scratch Terminal in the title bar."), |a| &mut a.interface.scratch_button))
                    .child(toggle(setting("Tool action buttons", "Show placement and close actions for fullscreen tools."), |a| &mut a.interface.tool_buttons))
                    .child(self.title_action_order(cx))
                    .child(toggle(setting("Tool transitions", "Animate opening fullscreen tools and returning to the workspace."), |a| &mut a.interface.tool_animations));
                let sidebar = group("Sidebar")
                    .child(toggle(
                        setting("New workspace", "Show the button to open a workspace in the sidebar."),
                        |a| &mut a.interface.new_workspace,
                    ))
                    .child(toggle(
                        setting(
                            "New tab",
                            "Show terminal options in the sidebar footer and a plus button on hovered workspaces.",
                        ),
                        |a| &mut a.interface.new_tab,
                    ))
                    .child(toggle(
                        setting(
                            "Workspace icons",
                            "Show project icons beside the disclosure arrows. Click an icon to expand or collapse.",
                        ),
                        |a| &mut a.interface.workspace_icons,
                    ))
                    .child(toggle(setting("Session icons", "Show terminal and split icons beside tab names."), |a| {
                        &mut a.interface.session_icons
                    }))
                    .child(toggle(
                        setting(
                            "Activity indicators",
                            "Show session status, progress and notifications in the sidebar.",
                        ),
                        |a| &mut a.interface.activity,
                    ));
                body.child(titlebar).child(sidebar)
            }
            3 if self.workspace.is_none() => body.child(group("Extension Bar").child("Open Settings in the workspace window to customize the extension bar.")),
            3 => body.child(extension_bar::controls(group, cx)),
            4 => body.child(group("Personal project settings").child(projects::project_controls(appearance, self.project_root.as_deref(), cx))),
            5 => body.child(group("Built-in extensions").children(crate::workspace::registered_extensions().map(|(id, title)| {
                let enabled = appearance.extensions.0.get(id).copied().unwrap_or(true);
                setting(title, "Allow this extension by default in newly opened projects.").row(
                    Switch::new(format!("enabled-{id}")).checked(enabled).on_click(cx.listener(move |panel, value, window, cx| {
                        panel.store.update(cx, |store, cx| store.change(window, cx, |appearance| {
                            appearance.extensions.0.insert(id.into(), *value);
                        }));
                    })),
                )
            }))).child(group("Git").child(toggle(
                setting("Show Git popup on click", "Show quick actions instead of opening Git directly from the Extension Bar or title bar."),
                |a| &mut a.interface.show_git_popup_on_click,
            ))),
            6 => body.child(group("Dashboard").child(toggle(
                setting("Current Workspace", "Start Dashboard with the current workspace selected."),
                |a| &mut a.dashboard.current_workspace,
            ))),
            10 => body
                .child(group("Agent status").child(toggle(
                    setting("Show status indicators", "Display each agent’s state in the sidebar."),
                    |a| &mut a.agents.show,
                )).child(toggle(
                    setting("Animate indicators", "Gently pulse the fill while agents work or wait for input."),
                    |a| &mut a.agents.animate,
                )))
                .child(group("Integrations").child(self.integration(cx)))
                .child(group("Status colors and behavior")
                    .child(self.agent_options(cx))
                    .child(toggle(
                        setting("Focus agent waiting for input", "Select the waiting pane when opening a split from the sidebar."),
                        |a| &mut a.agents.focus,
                    ))),
            8 => body.child(group("Tab Switching").child(toggle(setting("Current workspace only", "Turn off to switch across all workspaces with Control-Tab."), |a| &mut a.keybindings.current_workspace_only))).child(group("Workspace shortcuts").child(self.keybinding_settings(cx))),
            _ => body.child(group("Automation").child(div().text_sm().child(
                "Automation commands and hooks are configured in the user config.toml. Project settings describe the workspace interface.",
            ))),

        };
        div()
            .id("appearance-settings")
            .test_support()
            .role(Role::Group)
            .aria_label("Settings")
            .capture_key_down(cx.listener(|panel, event: &KeyDownEvent, window, cx| {
                if panel.recording_shortcut.is_some() {
                    panel.record_shortcut(event, window, cx);
                    cx.stop_propagation();
                }
            }))
            .on_key_down(cx.listener(|panel, event: &KeyDownEvent, w, cx| {
                if let Some(i) = panel.pages.iter().position(|f| f.is_focused(w)) {
                    let len = panel.pages.len();
                    panel.page = match event.keystroke.key.as_str() {
                        "left" => (i + len - 1) % len,
                        "right" => (i + 1) % len,
                        _ => return,
                    };
                    if panel.page == 10 {
                        panel.check_agents(agents::HookAction::Check, cx)
                    }
                    panel.pages[panel.page].focus(w, cx);
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .on_action(|_: &crate::CloseWindow, window, cx| {
                window.dispatch_action(Box::new(gpui_kit::base::actions::Cancel), cx);
            })
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                div()
                    .flex()
                    .justify_center()
                    .flex_wrap()
                    .gap_2()
                    .py_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .children(
                        [
                            ("General", IconName::Settings),
                            ("Appearance", IconName::Palette),
                            ("Interface", IconName::AppWindow),
                            ("Extension Bar", IconName::LayoutGrid),
                            ("Workspaces", IconName::Folder),
                            ("Extensions", IconName::FileCode),
                            ("Dashboard", IconName::LayoutGrid),
                            ("Terminal", IconName::SquareTerminal),
                            ("Keybindings", IconName::Command),
                            ("Automation", IconName::Terminal),
                            ("Agents", IconName::Command),
                        ]
                        .into_iter()
                        .enumerate()
                        .map(|(i, (label, icon))| {
                            crate::hint(format!("hint-{label}"), label).child(
                                Button::new(label)
                                    .icon(icon)
                                    .accessibility_label(label)
                                    .track_focus(&self.pages[i])
                                    .when(!compact, |b| b.label(label))
                                    .when(compact, |b| b.small())
                                    .ghost()
                                    .selected(self.page == i)
                                    .aria_selected(self.page == i)
                                    .on_click(cx.listener(move |panel, _, w, cx| {
                                        panel.page = i;
                                        if i == 10 {
                                            panel.check_agents(agents::HookAction::Check, cx)
                                        }
                                        panel.pages[i].focus(w, cx);
                                        cx.notify();
                                    })),
                            )
                        }),
                    ),
            )
            .child(
                div()
                    .id(format!("settings-page-{}", self.page))
                    .flex_1()
                    .min_h_0()
                    .child(body)
                    .overflow_y_scrollbar(),
            )
            .children(
                store
                    .error
                    .as_ref()
                    .map(|e| div().text_color(theme.danger).child(e.clone())),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .p_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        Button::new("reset-appearance")
                            .label(if narrow { "Reset" } else { "Reset to Defaults" })
                            .accessibility_label("Reset to Defaults")
                            .tooltip("Restore defaults across all settings pages")
                            .tooltip_show_delay(std::time::Duration::from_millis(500))
                            .ghost()
                            .on_click(cx.listener(|panel, _, w, cx| panel.reset(w, cx))),
                    )
                    .child(
                        Button::new("done-appearance")
                            .label("Done")
                            .tooltip("Close Settings  Esc")
                            .tooltip_show_delay(std::time::Duration::from_millis(500))
                            .primary()
                            .on_click(|_, w, cx| {
                                w.dispatch_action(Box::new(gpui_kit::base::actions::Cancel), cx)
                            }),
                    ),
            )
    }
}

fn section_title(label: &'static str) -> impl IntoElement {
    div()
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .child(label)
}

#[derive(Clone, Copy)]
struct Setting {
    label: &'static str,
    help: &'static str,
}

fn setting(label: &'static str, help: &'static str) -> Setting {
    Setting { label, help }
}

impl Setting {
    fn id(self) -> String {
        self.label.to_ascii_lowercase().replace(' ', "-")
    }

    fn caption(self) -> impl StatefulInteractiveElement + Styled + IntoElement {
        crate::hint(format!("help-{}", self.id()), self.help)
            .test_support()
            .role(Role::Label)
            .aria_label(self.label)
            .aria_description(self.help)
            .min_w_0()
            .text_sm()
            .child(self.label)
    }

    fn row(self, field: impl IntoElement) -> impl IntoElement {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(self.caption().w(px(214.)).max_w_full())
            .child(
                div()
                    .flex_1()
                    .min_w(px(174.))
                    .max_w_full()
                    .flex()
                    .justify_end()
                    .child(div().w_full().max_w(px(306.)).child(field)),
            )
    }
}

fn font_select(
    names: impl Iterator<Item = SharedString>,
    current: &str,
    window: &mut Window,
    cx: &mut Context<Panel>,
) -> Entity<FontSelect> {
    let names = names.collect::<Vec<_>>();
    let index = names
        .iter()
        .position(|name| name.as_ref() == current)
        .map(|index| IndexPath::default().row(index));
    cx.new(|cx| FontSelect::new(SearchableVec::new(names), index, window, cx).searchable(true))
}

fn monospace(text: &TextSystem, family: &str) -> bool {
    let id = text.resolve_font(&font(family.to_owned()));
    let Ok(reference) = text.advance(id, px(16.), 'M') else {
        return false;
    };
    reference.width > px(0.)
        && ['i', 'W', '0', ' '].into_iter().all(|ch| {
            text.advance(id, px(16.), ch)
                .is_ok_and(|advance| f32::from(advance.width - reference.width).abs() < 0.01)
        })
}

pub(crate) fn confirm_terminate<V: 'static>(
    window: &mut Window,
    cx: &mut Context<V>,
    run: impl FnOnce(&mut V, &mut Context<V>) + 'static,
) {
    if current(cx).general.confirm_terminate {
        return prompt_terminate(window, cx, run);
    }
    // Another GUI process may have enabled confirmation since startup.
    let path = cx.global::<Settings>().0.read(cx).path.clone();
    let check = cx.background_spawn(async move {
        path.is_none_or(|path| storage::requires_confirmation(&path))
    });
    cx.spawn_in(window, async move |view, cx| {
        let confirm = check.await;
        let _ = view.update_in(cx, |view, window, cx| {
            if confirm || current(cx).general.confirm_terminate {
                prompt_terminate(window, cx, run);
            } else {
                run(view, cx);
            }
        });
    })
    .detach();
}

fn prompt_terminate<V: 'static>(
    window: &mut Window,
    cx: &mut Context<V>,
    run: impl FnOnce(&mut V, &mut Context<V>) + 'static,
) {
    let result = window.prompt(
        PromptLevel::Warning,
        "Terminate this session?",
        Some("The running process will stop."),
        &["Cancel", "Terminate"],
        cx,
    );
    cx.spawn(async move |view, cx| {
        if result.await == Ok(1) {
            let _ = view.update(cx, run);
        }
    })
    .detach();
}

#[cfg(test)]
pub(crate) fn change_for_test(
    window: &mut Window,
    cx: &mut App,
    edit: impl FnOnce(&mut Appearance),
) {
    cx.global::<Settings>()
        .0
        .clone()
        .update(cx, |store, cx| store.change(window, cx, edit));
}

#[cfg(test)]
mod tests {
    use super::{Appearance, Catalog, ColorMode, Panel, ThemeMode, resolve_theme, symbol_font};
    use gpui_kit::TestAppContext;

    #[test]
    fn icon_fallback_prefers_fixed_width_symbols_and_is_optional() {
        let mut names = vec!["Menlo".to_string(), "Example Nerd Font Propo".into()];
        assert_eq!(symbol_font(&names), None);
        names.push("Example Nerd Font".into());
        assert_eq!(symbol_font(&names), Some("Example Nerd Font"));
        names.push("Example Nerd Font Mono".into());
        assert_eq!(symbol_font(&names), Some("Example Nerd Font Mono"));
        names.push("Symbols Nerd Font Mono".into());
        names.reverse();
        assert_eq!(symbol_font(&names), Some("Symbols Nerd Font Mono"));
    }
    #[gpui_kit::test]
    fn signature_theme_choices_defaults_and_fallback(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let catalog = Catalog::builtin();
            assert_eq!(catalog.0.len(), 3);
            cx.set_global(catalog);
            let names = |i| {
                Panel::theme_names(i, cx)
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
            };
            assert_eq!(names(0), ["Tuty Dark", "Tuty Aubergine"]);
            assert_eq!(names(1), ["Tuty Porcelain"]);
            assert_eq!(
                names(2),
                ["Inherit", "Tuty Dark", "Tuty Porcelain", "Tuty Aubergine"]
            );
            let catalog = cx.global::<Catalog>();
            let mut a = Appearance::default();
            assert!(a.appearance.theme == ColorMode::Dark);
            assert_eq!(a.appearance.dark, "Tuty Dark");
            assert_eq!(a.appearance.light, "Tuty Porcelain");
            assert_eq!(a.terminal.theme, "Inherit");
            a.appearance.dark = "missing".into();
            a.appearance.light = "Tuty Dark".into();
            a.terminal.theme = "missing".into();
            assert_eq!(resolve_theme(&a, ThemeMode::Light, catalog).2.background, 0);
            a.appearance.theme = ColorMode::Light;
            assert_eq!(
                resolve_theme(&a, ThemeMode::Dark, catalog).2.background,
                0xfff8ee
            );
        });
    }
}
