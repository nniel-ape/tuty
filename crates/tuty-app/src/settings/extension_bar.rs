//! Host-owned layout and presentation preferences for native extension items.
use super::{Appearance, Panel, setting};
use gpui_kit::{
    base::Selectable,
    component::{
        ActiveTheme, Disableable, Sizable,
        button::{Button, ButtonVariants},
    },
    *,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum BarPosition {
    Bottom,
    Top,
    Left,
    Right,
    Hidden,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ItemLocation {
    Leading,
    Trailing,
    TitleBar,
    Hidden,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ItemDisplay {
    #[serde(alias = "icon-only")]
    Icon,
    #[serde(alias = "icon-badge")]
    Badge,
    #[serde(alias = "icon-status")]
    Status,
    Text,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ItemVisibility {
    Always,
    Active,
    Relevant,
    Attention,
    Hidden,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ExtensionItem {
    Editor,
    Git,
}

impl ExtensionItem {
    pub const ALL: [Self; 2] = [Self::Editor, Self::Git];
    pub fn key(self) -> &'static str {
        match self {
            Self::Editor => "editor",
            Self::Git => "git",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Editor => "Editor",
            Self::Git => "Git",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct ItemPreference {
    pub location: ItemLocation,
    pub display: ItemDisplay,
    pub visibility: ItemVisibility,
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct ExtensionBar {
    pub position: BarPosition,
    pub editor: ItemPreference,
    pub git: ItemPreference,
    pub order: [ExtensionItem; 2],
}

impl Default for ExtensionBar {
    fn default() -> Self {
        Self {
            position: BarPosition::Bottom,
            editor: ItemPreference {
                location: ItemLocation::Leading,
                display: ItemDisplay::Icon,
                visibility: ItemVisibility::Always,
            },
            git: ItemPreference {
                location: ItemLocation::Leading,
                display: ItemDisplay::Status,
                visibility: ItemVisibility::Always,
            },
            order: [ExtensionItem::Git, ExtensionItem::Editor],
        }
    }
}

impl ExtensionBar {
    pub fn item(&self, item: ExtensionItem) -> ItemPreference {
        match item {
            ExtensionItem::Editor => self.editor,
            ExtensionItem::Git => self.git,
        }
    }

    pub fn item_mut(&mut self, item: ExtensionItem) -> &mut ItemPreference {
        match item {
            ExtensionItem::Editor => &mut self.editor,
            ExtensionItem::Git => &mut self.git,
        }
    }

    pub fn items(&self, location: ItemLocation) -> impl Iterator<Item = ExtensionItem> + '_ {
        let order = if self.order[0] == self.order[1] {
            Self::default().order
        } else {
            self.order
        };
        order
            .into_iter()
            .filter(move |&item| self.item(item).location == location)
    }

    pub fn arrange(
        &mut self,
        item: ExtensionItem,
        location: ItemLocation,
        before: Option<ExtensionItem>,
    ) {
        self.item_mut(item).location = location;
        let other = ExtensionItem::ALL
            .into_iter()
            .find(|&other| other != item)
            .expect("two built-in items");
        self.order = if before == Some(other) {
            [item, other]
        } else {
            [other, item]
        };
    }
}

const POSITIONS: [(BarPosition, &str); 5] = [
    (BarPosition::Bottom, "Bottom"),
    (BarPosition::Top, "Top"),
    (BarPosition::Left, "Left"),
    (BarPosition::Right, "Right"),
    (BarPosition::Hidden, "Hidden"),
];

pub(crate) const LOCATIONS: [(ItemLocation, &str); 4] = [
    (ItemLocation::Leading, "Leading"),
    (ItemLocation::Trailing, "Trailing"),
    (ItemLocation::TitleBar, "Title Bar"),
    (ItemLocation::Hidden, "Hidden"),
];

pub(crate) const DISPLAYS: [(ItemDisplay, &str); 4] = [
    (ItemDisplay::Icon, "Icon"),
    (ItemDisplay::Badge, "Icon & Badge"),
    (ItemDisplay::Status, "Icon & Status"),
    (ItemDisplay::Text, "Text"),
];

pub(crate) const VISIBILITY: [(ItemVisibility, &str); 5] = [
    (ItemVisibility::Always, "Always"),
    (ItemVisibility::Active, "When Active"),
    (ItemVisibility::Relevant, "When Relevant"),
    (ItemVisibility::Attention, "On Attention"),
    (ItemVisibility::Hidden, "Hidden"),
];

fn choices<T: Copy + PartialEq + 'static>(
    id: &'static str,
    entries: &[(T, &'static str)],
    selected: T,
    change: impl Fn(&mut Appearance, T) + Copy + 'static,
    cx: &Context<Panel>,
) -> Div {
    div()
        .flex()
        .flex_wrap()
        .children(entries.iter().map(|&(value, label)| {
            Button::new(format!("{id}-{label}"))
                .small()
                .outline()
                .label(label)
                .selected(value == selected)
                .aria_selected(value == selected)
                .on_click(cx.listener(move |panel, _, window, cx| {
                    panel.store.update(cx, |store, cx| {
                        store.change(window, cx, |appearance| change(appearance, value))
                    });
                }))
        }))
}

pub(super) fn controls(
    appearance: &Appearance,
    group: impl Fn(&'static str) -> Div,
    cx: &Context<Panel>,
) -> Div {
    let bar = &appearance.extension_bar;
    let preferences = group("Extension Bar")
        .child(
            setting("Position", "Choose where the extension bar appears.").row(choices(
                "extension-bar-position",
                &POSITIONS,
                bar.position,
                |a, position| a.extension_bar.position = position,
                cx,
            )),
        )
        .child(
            Button::new("reset-extension-bar")
                .small()
                .outline()
                .label("Restore Extension Bar Defaults")
                .on_click(cx.listener(|panel, _, window, cx| {
                    panel.store.update(cx, |store, cx| {
                        store.edit(window, cx, Some(super::Reset::ExtensionBar), |appearance| {
                            appearance.extension_bar = ExtensionBar::default()
                        })
                    });
                })),
        );
    div()
        .flex()
        .flex_col()
        .gap_3()
        .child(preferences)
        .children(LOCATIONS.map(|(location, label)| {
            group(label)
                .id(format!("extension-group-{label}"))
                .test_support()
                .role(Role::Group)
                .aria_label(label)
                .drag_over::<ExtensionItem>(|style, _, _, cx| style.bg(cx.theme().list_active))
                .on_drop(cx.listener(move |panel, item: &ExtensionItem, window, cx| {
                    let item = *item;
                    panel.store.update(cx, |store, cx| {
                        store.change(window, cx, |appearance| {
                            appearance.extension_bar.arrange(item, location, None)
                        })
                    });
                }))
                .children(bar.items(location).map(|item| item_controls(item, bar, cx)))
        }))
}

fn item_controls(
    item: ExtensionItem,
    bar: &ExtensionBar,
    cx: &Context<Panel>,
) -> impl IntoElement + use<> {
    let preference = bar.item(item);
    let can_move_first = bar
        .items(preference.location)
        .next()
        .is_some_and(|first| first != item);
    div()
        .id(format!("extension-settings-{}", item.key()))
        .test_support()
        .role(Role::Group)
        .aria_label(item.label())
        .flex()
        .flex_col()
        .gap_2()
        .py_2()
        .drag_over::<ExtensionItem>(|style, _, _, cx| {
            style.border_t_2().border_color(cx.theme().primary)
        })
        .on_drop(
            cx.listener(move |panel, moving: &ExtensionItem, window, cx| {
                let moving = *moving;
                if moving != item {
                    cx.stop_propagation();
                    panel.store.update(cx, |store, cx| {
                        store.change(window, cx, |appearance| {
                            appearance.extension_bar.arrange(
                                moving,
                                preference.location,
                                Some(item),
                            )
                        })
                    });
                }
            }),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .id(format!("drag-extension-{}", item.key()))
                        .test_support()
                        .role(Role::Group)
                        .aria_label(format!("Move {}", item.label()))
                        .cursor_grab()
                        .child(format!("⠿ {}", item.label()))
                        .on_drag(item, |item, _, _, cx| cx.new(|_| DragItem(item.label()))),
                )
                .child(
                    Button::new(format!("move-first-{}", item.key()))
                        .small()
                        .ghost()
                        .label("Move Earlier")
                        .disabled(!can_move_first)
                        .on_click(cx.listener(move |panel, _, window, cx| {
                            panel.store.update(cx, |store, cx| {
                                store.change(window, cx, |appearance| {
                                    let other =
                                        ExtensionItem::ALL.into_iter().find(|&other| other != item);
                                    appearance.extension_bar.arrange(
                                        item,
                                        preference.location,
                                        other,
                                    );
                                })
                            });
                        })),
                ),
        )
        .child(choices(
            item.key(),
            &LOCATIONS,
            preference.location,
            move |a, location| {
                a.extension_bar.arrange(item, location, None);
            },
            cx,
        ))
        .child(choices(
            item.key(),
            &DISPLAYS,
            preference.display,
            move |a, display| a.extension_bar.item_mut(item).display = display,
            cx,
        ))
        .child(choices(
            item.key(),
            &VISIBILITY,
            preference.visibility,
            move |a, visibility| a.extension_bar.item_mut(item).visibility = visibility,
            cx,
        ))
}

struct DragItem(&'static str);

impl Render for DragItem {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_3()
            .py_1()
            .rounded_md()
            .shadow_md()
            .bg(cx.theme().popover)
            .child(self.0)
    }
}
