//! User-wide presentation settings and their native dialog.
use crate::terminal::colors::TerminalColors;
mod storage;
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

actions!(settings, [OpenSettings]);

const SYSTEM_FONT: &str = "System Default";
const TERMINAL_FONT: &str = "Menlo";
const MIN_SIZE: u16 = 10;
const MAX_SIZE: u16 = 32;

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum ColorMode {
    System,
    Light,
    #[default]
    Dark,
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
struct Appearance {
    theme: ColorMode,
    interface_font: String,
    interface_size: u16,
    terminal_font: String,
    terminal_size: u16,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            theme: ColorMode::Dark,
            interface_font: SYSTEM_FONT.into(),
            interface_size: 16,
            terminal_font: TERMINAL_FONT.into(),
            terminal_size: 14,
        }
    }
}

pub(super) struct Startup {
    path: Option<PathBuf>,
    appearance: Appearance,
    error: Option<String>,
}

impl Startup {
    pub(super) fn load() -> Self {
        let path = std::env::var_os("TUTY_APPEARANCE")
            .map(PathBuf::from)
            .or_else(|| {
                Some(
                    PathBuf::from(std::env::var_os("HOME")?)
                        .join("Library/Application Support/Tuty/appearance.toml"),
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
        if !fonts.contains(&appearance.interface_font) {
            appearance.interface_font = SYSTEM_FONT.into();
        }
        if !fonts.contains(&appearance.terminal_font) || !monospace(text, &appearance.terminal_font)
        {
            appearance.terminal_font = TERMINAL_FONT.into();
        }
        let writer = path.map(Writer::start);
        let results = writer.as_ref().map(|writer| writer.results.clone());
        let state = cx.new(|_| Store {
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
        cx.set_global(Settings(state));
        cx.on_app_quit(|cx| drain_writes(cx)).detach();
        apply_theme(window, cx);
        window
            .observe_window_appearance(|window, cx| {
                if cx.global::<Settings>().0.read(cx).appearance.theme == ColorMode::System {
                    apply_theme(window, cx);
                }
            })
            .detach();
    }
}

struct Settings(Entity<Store>);
impl Global for Settings {}

struct Store {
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
    let mode = match appearance.theme {
        ColorMode::System => ThemeMode::from(window.appearance()),
        ColorMode::Light => ThemeMode::Light,
        ColorMode::Dark => ThemeMode::Dark,
    };
    if cx.theme().mode != mode {
        Theme::change(mode, None, cx);
    }
    Theme::update(cx, |theme| {
        theme.font_family = if appearance.interface_font == SYSTEM_FONT {
            ".SystemUIFont".into()
        } else {
            appearance.interface_font.clone().into()
        };
        theme.font_size = px(f32::from(appearance.interface_size));
        theme.mono_font_family = appearance.terminal_font.clone().into();
        theme.mono_font_size = px(f32::from(appearance.terminal_size));
    });
    window.set_rem_size(px(f32::from(appearance.interface_size)));
}

pub(super) fn is_open(window: &mut Window, cx: &mut App) -> bool {
    window.has_active_dialog(cx)
}

pub(super) fn show(
    window: &mut Window,
    cx: &mut App,
    restore: impl Fn(&mut Window, &mut App) -> bool + 'static,
) {
    if is_open(window, cx) {
        return;
    }
    let store = cx.global::<Settings>().0.clone();
    let previous = window.focused(cx).map(|handle| handle.downgrade());
    let panel = cx.new(|cx| Panel::new(store, window, cx));
    let restore = std::rc::Rc::new(restore);
    let restore_focus = move |window: &mut Window, cx: &mut App| {
        let previous = previous.clone();
        let restore = restore.clone();
        window.defer(cx, move |window, cx| {
            if !restore(window, cx)
                && let Some(handle) = previous.as_ref().and_then(WeakFocusHandle::upgrade)
                && handle.is_rendered(window)
            {
                handle.focus(window, cx);
            }
        });
    };
    window.open_dialog(cx, move |dialog, _, _| {
        let restore = restore_focus.clone();
        dialog
            .title("Settings")
            .w(px(530.))
            .centered()
            .overlay_closable(false)
            .on_close(move |_, window, cx| restore(window, cx))
            .child(panel.clone())
    });
}

type FontSelect = SelectState<SearchableVec<SharedString>>;

struct Panel {
    store: Entity<Store>,
    interface: Entity<FontSelect>,
    terminal: Entity<FontSelect>,
}

impl Panel {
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
            &appearance.terminal_font,
            window,
            cx,
        );
        let interface = font_select(
            std::iter::once(SYSTEM_FONT.into()).chain(names.into_iter().map(Into::into)),
            &appearance.interface_font,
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
                        appearance.interface_font = name.to_string()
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
                        appearance.terminal_font = name.to_string()
                    });
                });
            },
        )
        .detach();
        Self {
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
                Button::new(format!("{name}-size-{verb}"))
                    .label(if step < 0 { "−" } else { "+" })
                    .tooltip(format!("{verb} {name} font size"))
                    .outline()
                    .disabled(!(MIN_SIZE..=MAX_SIZE).contains(&next))
                    .on_click(cx.listener(move |panel, _, window, cx| {
                        panel.store.update(cx, |store, cx| {
                            store.change(window, cx, |appearance| {
                                let size = if terminal {
                                    &mut appearance.terminal_size
                                } else {
                                    &mut appearance.interface_size
                                };
                                *size = size.saturating_add_signed(step).clamp(MIN_SIZE, MAX_SIZE);
                            });
                        });
                    }))
                    .into_any_element()
            }))
    }

    fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let defaults = Appearance::default();
        for (select, font) in [
            (&self.interface, &defaults.interface_font),
            (&self.terminal, &defaults.terminal_font),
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

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.read(cx);
        let appearance = &store.appearance;
        let theme = cx.theme();
        let colors = TerminalColors::new(theme.mode.is_dark());
        let available_height = (window.viewport_size().height - px(136.)).max(px(180.));
        div()
            .id("appearance-settings")
            .test_support()
            .role(Role::Group)
            .aria_label("Appearance settings")
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .id("appearance-settings-content")
                    .max_h(available_height)
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .pr_2()
                    .py_1()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(section_title("Appearance"))
                            .child(row(
                                "Theme",
                                div().flex().gap_1().children(
                                    [
                                        (ColorMode::System, "System", "theme-system"),
                                        (ColorMode::Light, "Light", "theme-light"),
                                        (ColorMode::Dark, "Dark", "theme-dark"),
                                    ]
                                    .map(
                                        |(mode, label, id)| {
                                            Button::new(id)
                                                .label(label)
                                                .outline()
                                                .selected(appearance.theme == mode)
                                                .aria_selected(appearance.theme == mode)
                                                .on_click(cx.listener(
                                                    move |panel, _, window, cx| {
                                                        panel.store.update(cx, |store, cx| {
                                                            store.change(
                                                                window,
                                                                cx,
                                                                |appearance| {
                                                                    appearance.theme = mode
                                                                },
                                                            );
                                                        });
                                                    },
                                                ))
                                        },
                                    ),
                                ),
                            ))
                            .child(row(
                                "Interface font",
                                Select::new(&self.interface)
                                    .id("interface-font")
                                    .accessibility_label("Interface font")
                                    .search_placeholder("Find a font…"),
                            ))
                            .child(row(
                                "Interface size",
                                self.size_control(false, appearance.interface_size, cx),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .pt_3()
                            .border_t_1()
                            .border_color(theme.border)
                            .child(section_title("Terminal"))
                            .child(row(
                                "Terminal font",
                                Select::new(&self.terminal)
                                    .id("terminal-font")
                                    .accessibility_label("Terminal font")
                                    .search_placeholder("Find a fixed-width font…"),
                            ))
                            .child(row(
                                "Terminal size",
                                self.size_control(true, appearance.terminal_size, cx),
                            ))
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
                                    .font_family(appearance.terminal_font.clone())
                                    .text_size(px(f32::from(appearance.terminal_size)))
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(div().text_color(colors.ansi_hsla(2)).child("$"))
                                    .child("echo ‘Hello, Tuty’")
                                    .child(
                                        div().text_color(colors.ansi_hsla(4)).child("Aa  0O  1l"),
                                    ),
                            ),
                    ),
            )
            .children(store.error.as_ref().map(|message| {
                div()
                    .id("appearance-error")
                    .text_sm()
                    .text_color(theme.danger)
                    .child(message.clone())
            }))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .justify_between()
                    .child(
                        Button::new("reset-appearance")
                            .label("Reset to Defaults")
                            .ghost()
                            .on_click(cx.listener(|panel, _, window, cx| panel.reset(window, cx))),
                    )
                    .child(
                        Button::new("done-appearance")
                            .label("Done")
                            .primary()
                            .on_click(|_, window, cx| {
                                window.dispatch_action(
                                    Box::new(gpui_kit::component::dialog::Confirm {
                                        secondary: false,
                                    }),
                                    cx,
                                )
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

fn row(label: &'static str, field: impl IntoElement) -> impl IntoElement {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .child(div().w(px(126.)).text_sm().child(label))
        .child(
            div()
                .flex_1()
                .min_w(px(180.))
                .flex()
                .justify_end()
                .child(div().w_full().max_w(px(250.)).child(field)),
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
