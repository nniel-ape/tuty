//! User-wide presentation settings and the settings window.
use crate::terminal::colors::TerminalColors;
mod storage;
mod themes;
use gpui_kit::{assets::IconName, component::switch::Switch};
use gpui_kit::{
    base::Selectable,
    component::{
        ActiveTheme, Disableable, IndexPath, Theme, ThemeMode, WindowExt,
        button::{Button, ButtonVariants},
        searchable_list::SearchableVec,
        select::{Select, SelectEvent, SelectState},
    },
    *,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use storage::{Edit, Writer, load};
use themes::Catalog;

actions!(settings, [OpenSettings]);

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
    pub general: General,
    pub appearance: Style,
    pub terminal: Terminal,
    pub interface: Interface,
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
    light: String = "Tuty Light".into(),
    dark: String = "Tuty Dark".into(),
    interface_font: String = SYSTEM_FONT.into(),
    interface_size: u16 = 15,
    sidebar_size: u16 = 13,
    row_height: u16 = 26,
    bold: bool = true,
    inactive_mute: u16 = 20,
});
preferences!(Terminal {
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
preferences!(Interface {
    sidebar_toggle: bool = true,
    workspace_name: bool = true,
    session_name: bool = true,
    split: bool = true,
    overlay: bool = true,
    new_terminal: bool = true,
    new_workspace: bool = true,
    new_tab: bool = true,
    workspace_icons: bool = true,
    session_icons: bool = true,
    activity: bool = true,
    palette: bool = true,
});

pub(crate) fn current(cx: &App) -> &Appearance {
    &cx.global::<Settings>().0.read(cx).appearance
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
                        .join("Library/Application Support/Tuty/settings.toml"),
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
    error: Option<String>,
    revision: u64,
}

impl Store {
    fn change(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut Appearance),
    ) {
        self.edit(window, cx, false, edit);
    }

    fn edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        reset: bool,
        edit: impl FnOnce(&mut Appearance),
    ) {
        let previous = self.appearance.clone();
        edit(&mut self.appearance);
        if self.appearance != previous {
            apply(&self.appearance, window, cx);
        } else if !reset && self.error.is_none() {
            return;
        }

        if let Some(writer) = &self.writer {
            self.revision += 1;
            writer.send(
                self.revision,
                Edit::between(&previous, &self.appearance, reset),
            );
        } else {
            self.error =
                Some("Could not save appearance. The home directory is unavailable.".into());
        }
        cx.notify();
    }
}

fn drain_writes(cx: &App) -> impl Future<Output = ()> + use<> {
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

pub(super) fn quit(cx: &mut App) {
    let pending = drain_writes(cx);
    cx.spawn(async move |cx| {
        pending.await;
        cx.update(|cx| cx.quit());
    })
    .detach();
}

fn apply_theme(window: &mut Window, cx: &mut App) {
    let appearance = cx.global::<Settings>().0.read(cx).appearance.clone();
    apply(&appearance, window, cx);
}

fn apply(appearance: &Appearance, window: &mut Window, cx: &mut App) {
    let mode = match appearance.appearance.theme {
        ColorMode::System => ThemeMode::from(window.appearance()),
        ColorMode::Light => ThemeMode::Light,
        ColorMode::Dark => ThemeMode::Dark,
    };
    Theme::change(mode, None, cx);
    let catalog = cx.global::<Catalog>();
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
    let ui = selected.ui;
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
    window.set_rem_size(px(f32::from(appearance.appearance.interface_size)));
}

pub(super) fn is_open(window: &mut Window, cx: &mut App) -> bool {
    window.has_active_dialog(cx)
}

#[derive(Default)]
struct SettingsWindow {
    handle: Option<AnyWindowHandle>,
    opening: bool,
}
impl Global for SettingsWindow {}
pub(super) fn show(cx: &mut App) {
    let state = cx.default_global::<SettingsWindow>();
    if state.opening {
        return;
    }
    if let Some(handle) = state.handle
        && handle
            .update(cx, |_, window, _| {
                if !crate::background_test() {
                    window.activate_window()
                }
            })
            .is_ok()
    {
        return;
    }
    cx.global_mut::<SettingsWindow>().opening = true;
    let store = cx.global::<Settings>().0.clone();
    let pending = open_window(
        WindowOptions {
            show: !crate::background_test(),
            focus: !crate::background_test(),
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(620.), px(760.)),
                cx,
            ))),
            titlebar: Some(TitlebarOptions {
                title: Some("Settings".into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        cx,
        move |window, cx| cx.new(|cx| Panel::new(store, window, cx)),
    );
    cx.spawn(async move |cx| {
        let result = pending.await;
        cx.update(|cx| {
            let state = cx.global_mut::<SettingsWindow>();
            state.opening = false;
            match result {
                Ok((handle, _)) => state.handle = Some(handle),
                Err(err) => eprintln!("Cannot open settings: {err}"),
            }
        });
    })
    .detach();
}

type FontSelect = SelectState<SearchableVec<SharedString>>;

struct Panel {
    focus: FocusHandle,
    page: usize,
    themes: [Entity<FontSelect>; 3],
    store: Entity<Store>,
    interface: Entity<FontSelect>,
    terminal: Entity<FontSelect>,
}

impl Panel {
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
        let focus = cx.focus_handle();
        focus.focus(window, cx);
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
            focus,
            page: 1,
            themes,
            store,
            interface,
            terminal,
        }
    }

    fn size_control(
        &self,
        terminal: bool,
        size: u16,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let name = if terminal { "terminal" } else { "interface" };
        div()
            .flex()
            .gap_1()
            .items_center()
            .children([-1i16, 0, 1].map(|step| {
                if step == 0 {
                    return div()
                        .w(px(58.))
                        .text_center()
                        .text_sm()
                        .child(format!("{size} px"))
                        .into_any_element();
                }
                let verb = if step < 0 { "decrease" } else { "increase" };
                let next = size.saturating_add_signed(step);
                crate::hint(
                    format!("hint-{name}-{verb}"),
                    format!("{verb} {name} font size"),
                )
                .child(
                    Button::new(format!("{name}-size-{verb}"))
                        .label(if step < 0 { "−" } else { "+" })
                        .outline()
                        .disabled(!(MIN_SIZE..=MAX_SIZE).contains(&next))
                        .on_click(cx.listener(move |panel, _, window, cx| {
                            panel.store.update(cx, |store, cx| {
                                store.change(window, cx, |appearance| {
                                    let size = if terminal {
                                        &mut appearance.terminal.terminal_size
                                    } else {
                                        &mut appearance.appearance.interface_size
                                    };
                                    *size =
                                        size.saturating_add_signed(step).clamp(MIN_SIZE, MAX_SIZE);
                                });
                            });
                        })),
                )
                .into_any_element()
            }))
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
            store.edit(window, cx, true, |appearance| *appearance = defaults)
        });
    }
}

impl Panel {
    fn toggle(
        &self,
        label: &'static str,
        field: fn(&mut Appearance) -> &mut bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let mut value = self.store.read(cx).appearance.clone();
        let store = self.store.clone();
        row(
            label,
            div().flex().justify_end().child(
                Switch::new(label)
                    .accessibility_label(label)
                    .checked(*field(&mut value))
                    .on_change(move |next, window, cx| {
                        store.update(cx, |store, cx| {
                            store.change(window, cx, |a| *field(a) = *next)
                        })
                    }),
            ),
        )
        .into_any_element()
    }
    fn step(
        &self,
        label: &'static str,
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
            Button::new(format!("{label}-{amount}"))
                .label(if amount < 0 { "−" } else { "+" })
                .outline()
                .disabled(value == next)
                .on_click(move |_, window, cx| {
                    store.update(cx, |store, cx| {
                        store.change(window, cx, |a| *field(a) = next)
                    })
                })
        };
        row(
            label,
            div()
                .flex()
                .items_center()
                .justify_end()
                .child(button(-step))
                .child(
                    div()
                        .w(px(76.))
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
        window.set_rem_size(theme.font_size);
        let colors = colors(cx);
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
                .accessibility_label(id)
                .search_placeholder("Find a theme…")
        };
        let body = div().flex().flex_col().gap_4().p_4();
        let mode_control = div().flex().gap_1().children(
            [
                (ColorMode::System, "System", "theme-system"),
                (ColorMode::Light, "Light", "theme-light"),
                (ColorMode::Dark, "Dark", "theme-dark"),
            ]
            .map(|(mode, label, id)| {
                Button::new(id)
                    .label(label)
                    .outline()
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
                    .on_click(cx.listener(move |panel, _, w, cx| {
                        panel
                            .store
                            .update(cx, |s, cx| s.change(w, cx, |a| a.terminal.cursor = shape))
                    }))
            }),
        );
        const SESSION_HELP: &str = "Closing the window keeps sessions running. After a server restart, start a new shell in the saved folder.";
        let body = match self.page {
            0 => body
                .child(
                    group("Mouse")
                        .child(self.step(
                            "Scroll speed",
                            1..=10,
                            1,
                            "×",
                            |a| &mut a.general.scroll_speed,
                            cx,
                        ))
                        .child(toggle("Right-click pastes", |a| {
                            &mut a.general.right_click_paste
                        }))
                        .child(toggle("Click workspace row to expand", |a| {
                            &mut a.general.click_to_expand
                        })),
                )
                .child(
                    group("Sessions")
                        .child(toggle("Confirm before terminating", |a| {
                            &mut a.general.confirm_terminate
                        }))
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(SESSION_HELP),
                        ),
                ),
            1 => body
                .child(
                    group("Appearance")
                        .child(row("Theme", mode_control))
                        .child(row("Dark theme", pick(0, "dark-theme")))
                        .child(row("Light theme", pick(1, "light-theme")))
                        .child(row(
                            "Interface font",
                            Select::new(&self.interface)
                                .id("interface-font")
                                .accessibility_label("Interface font"),
                        ))
                        .child(row(
                            "Interface size",
                            self.size_control(false, appearance.appearance.interface_size, cx),
                        )),
                )
                .child(
                    group("Terminal")
                        .child(row(
                            "Terminal font",
                            Select::new(&self.terminal)
                                .id("terminal-font")
                                .accessibility_label("Terminal font"),
                        ))
                        .child(row(
                            "Terminal size",
                            self.size_control(true, appearance.terminal.terminal_size, cx),
                        ))
                        .child(row("Colors", pick(2, "terminal-theme")))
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
                            "Line height",
                            100..=200,
                            5,
                            "%",
                            |a| &mut a.terminal.line_height,
                            cx,
                        ))
                        .child(self.step(
                            "Padding",
                            0..=32,
                            1,
                            " px",
                            |a| &mut a.terminal.padding,
                            cx,
                        ))
                        .child(row("Cursor", cursor_control))
                        .child(toggle("Blink cursor", |a| &mut a.terminal.blink)),
                )
                .child(
                    group("Sidebar and panes")
                        .child(self.step(
                            "Sidebar font",
                            10..=22,
                            1,
                            " px",
                            |a| &mut a.appearance.sidebar_size,
                            cx,
                        ))
                        .child(self.step(
                            "Row height",
                            22..=40,
                            2,
                            " px",
                            |a| &mut a.appearance.row_height,
                            cx,
                        ))
                        .child(toggle("Bold workspace names", |a| &mut a.appearance.bold))
                        .child(self.step(
                            "Dim inactive pane",
                            0..=80,
                            5,
                            "%",
                            |a| &mut a.appearance.inactive_mute,
                            cx,
                        )),
                ),
            _ => body
                .child(
                    group("Title bar")
                        .child(toggle("Sidebar toggle", |a| {
                            &mut a.interface.sidebar_toggle
                        }))
                        .child(toggle("Workspace name", |a| {
                            &mut a.interface.workspace_name
                        }))
                        .child(toggle("Session name", |a| &mut a.interface.session_name))
                        .child(toggle("Split view", |a| &mut a.interface.split))
                        .child(toggle("Overlay", |a| &mut a.interface.overlay))
                        .child(toggle("New terminal", |a| &mut a.interface.new_terminal)),
                )
                .child(
                    group("Sidebar")
                        .child(toggle("New workspace", |a| &mut a.interface.new_workspace))
                        .child(toggle("New tab", |a| &mut a.interface.new_tab))
                        .child(toggle("Workspace icons", |a| {
                            &mut a.interface.workspace_icons
                        }))
                        .child(toggle("Session icons", |a| &mut a.interface.session_icons))
                        .child(toggle("Activity indicators", |a| &mut a.interface.activity))
                        .child(toggle("Command palette", |a| &mut a.interface.palette)),
                ),
        };
        div()
            .id("appearance-settings")
            .test_support()
            .role(Role::Group)
            .aria_label("Settings")
            .track_focus(&self.focus)
            .on_action(|_: &crate::CloseWindow, w, _| w.remove_window())
            .on_action(|_: &OpenSettings, w, _| {
                if !crate::background_test() {
                    w.activate_window()
                }
            })
            .on_key_down(|e, w, _| {
                if e.keystroke.key == "escape" {
                    w.remove_window()
                }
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
                    .gap_2()
                    .py_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .children(
                        [
                            ("General", IconName::Settings),
                            ("Appearance", IconName::Palette),
                            ("Interface", IconName::AppWindow),
                        ]
                        .into_iter()
                        .enumerate()
                        .map(|(i, (label, icon))| {
                            Button::new(label)
                                .icon(icon)
                                .label(label)
                                .ghost()
                                .selected(self.page == i)
                                .on_click(cx.listener(move |panel, _, _, cx| {
                                    panel.page = i;
                                    cx.notify();
                                }))
                        }),
                    ),
            )
            .child(
                div()
                    .id(format!("settings-page-{}", self.page))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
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
                            .label("Reset to Defaults")
                            .ghost()
                            .on_click(cx.listener(|panel, _, w, cx| panel.reset(w, cx))),
                    )
                    .child(
                        Button::new("done-appearance")
                            .label("Done")
                            .primary()
                            .on_click(|_, w, _| w.remove_window()),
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

fn row(label: &'static str, field: impl IntoElement) -> impl IntoElement {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .child(div().w(px(214.)).text_sm().child(label))
        .child(
            div()
                .flex_1()
                .min_w(px(180.))
                .flex()
                .justify_end()
                .child(div().w_full().max_w(px(306.)).child(field)),
        )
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
