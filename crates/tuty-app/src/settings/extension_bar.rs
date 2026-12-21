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

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum BarDensity {
    #[default]
    Compact,
    Comfortable,
}

impl BarDensity {
    pub fn thickness(self, vertical: bool) -> Pixels {
        px(match (self, vertical) {
            (Self::Compact, false) => 27.,
            (Self::Compact, true) => 38.,
            (Self::Comfortable, false) => 32.,
            (Self::Comfortable, true) => 44.,
        })
    }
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
    Indicator,
    Custom,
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

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize)]
#[serde(transparent)]
pub(crate) struct ExtensionItem(&'static str);

impl<'de> Deserialize<'de> for ExtensionItem {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let id = String::deserialize(deserializer)?;
        Self::all()
            .find(|item| item.key() == id)
            .ok_or_else(|| serde::de::Error::custom(format!("unknown extension bar item {id}")))
    }
}

impl ExtensionItem {
    #[allow(non_upper_case_globals)]
    pub const Editor: Self = Self("editor");
    #[allow(non_upper_case_globals)]
    pub const Git: Self = Self("git");
    const USAGE_LIMITS: Self = Self("usage-limits");

    pub fn all() -> impl Iterator<Item = Self> {
        crate::workspace::registered_bar_items().map(|(_, item)| Self(item.id))
    }

    pub fn key(self) -> &'static str {
        self.0
    }

    pub fn owner(self) -> &'static str {
        self.registration().0
    }

    pub fn label(self) -> &'static str {
        self.registration().1.label
    }

    pub fn icon(self) -> gpui_kit::assets::IconName {
        self.registration().1.icon
    }

    pub(crate) fn registration(self) -> (&'static str, &'static tuty_extension::BarItem) {
        crate::workspace::registered_bar_items()
            .find(|(_, item)| item.id == self.0)
            .expect("extension bar item comes from the registry")
    }

    pub fn supports(self, display: ItemDisplay) -> bool {
        let registration = self.registration().1;
        match display {
            ItemDisplay::Indicator => registration.indicator,
            ItemDisplay::Custom => registration.custom.is_some(),
            _ => true,
        }
    }

    pub fn displays(self) -> Vec<(ItemDisplay, &'static str)> {
        DISPLAYS
            .into_iter()
            .filter(|(mode, _)| self.supports(*mode))
            .collect()
    }

    fn supports_visibility(self, display: ItemDisplay, visibility: ItemVisibility) -> bool {
        self != Self::USAGE_LIMITS
            || !matches!(visibility, ItemVisibility::Active)
                && (visibility != ItemVisibility::Attention || display != ItemDisplay::Icon)
    }

    pub fn visibilities(self, display: ItemDisplay) -> Vec<(ItemVisibility, &'static str)> {
        VISIBILITY
            .into_iter()
            .filter(|(mode, _)| self.supports_visibility(display, *mode))
            .collect()
    }

    pub(super) fn preference(self) -> ItemPreference {
        use tuty_extension::BarDisplay;
        let display = match self.registration().1.default_display {
            BarDisplay::Icon => ItemDisplay::Icon,
            BarDisplay::Indicator => ItemDisplay::Indicator,
            BarDisplay::Custom => ItemDisplay::Custom,
            BarDisplay::Badge => ItemDisplay::Badge,
            BarDisplay::Status => ItemDisplay::Status,
            BarDisplay::Text => ItemDisplay::Text,
        };
        ItemPreference {
            location: ItemLocation::Leading,
            display,
            visibility: ItemVisibility::Always,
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
    pub density: BarDensity,
    pub preferences: std::collections::BTreeMap<ExtensionItem, ItemPreference>,
    pub order: Vec<ExtensionItem>,
}

impl Default for ExtensionBar {
    fn default() -> Self {
        Self {
            position: BarPosition::Bottom,
            density: BarDensity::default(),
            preferences: ExtensionItem::all()
                .map(|item| (item, item.preference()))
                .collect(),
            order: ExtensionItem::all().collect(),
        }
    }
}

impl ExtensionBar {
    pub fn item(&self, item: ExtensionItem) -> ItemPreference {
        let mut preference = self
            .preferences
            .get(&item)
            .copied()
            .unwrap_or_else(|| item.preference());
        if !item.supports_visibility(preference.display, preference.visibility) {
            preference.visibility = ItemVisibility::Always;
        }
        preference
    }

    pub fn item_mut(&mut self, item: ExtensionItem) -> &mut ItemPreference {
        self.preferences
            .entry(item)
            .or_insert_with(|| item.preference())
    }

    pub fn items(&self, location: ItemLocation) -> impl Iterator<Item = ExtensionItem> + '_ {
        let mut seen = std::collections::HashSet::new();
        self.order
            .iter()
            .copied()
            .chain(ExtensionItem::all())
            .filter(move |&item| self.item(item).location == location && seen.insert(item))
    }

    pub fn arrange(
        &mut self,
        item: ExtensionItem,
        location: ItemLocation,
        before: Option<ExtensionItem>,
    ) {
        let current = self.item(item).location;
        if before == Some(item)
            || (current == location
                && self
                    .items(location)
                    .skip_while(|&candidate| candidate != item)
                    .nth(1)
                    == before)
        {
            return;
        }
        self.item_mut(item).location = location;
        for registered in ExtensionItem::all() {
            if !self.order.contains(&registered) {
                self.order.push(registered);
            }
        }
        self.order.retain(|candidate| *candidate != item);
        let index = before
            .and_then(|before| self.order.iter().position(|candidate| *candidate == before))
            .unwrap_or(self.order.len());
        self.order.insert(index, item);
    }
}

pub(crate) const POSITIONS: [(BarPosition, &str); 5] = [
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

pub(crate) const DISPLAYS: [(ItemDisplay, &str); 6] = [
    (ItemDisplay::Icon, "Icon"),
    (ItemDisplay::Badge, "Icon & Badge"),
    (ItemDisplay::Status, "Icon & Status"),
    (ItemDisplay::Text, "Text"),
    (ItemDisplay::Indicator, "Indicator"),
    (ItemDisplay::Custom, "Custom"),
];

const VISIBILITY: [(ItemVisibility, &str); 5] = [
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
            setting("Density", "Choose the thickness of the extension bar.").row(choices(
                "extension-bar-density",
                &[
                    (BarDensity::Compact, "Compact"),
                    (BarDensity::Comfortable, "Comfortable"),
                ],
                bar.density,
                |a, density| a.extension_bar.density = density,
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
                                        appearance.extension_bar.items(preference.location).next();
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
            &item.displays(),
            preference.display,
            move |a, display| a.extension_bar.item_mut(item).display = display,
            cx,
        ))
        .child(choices(
            item.key(),
            &item.visibilities(preference.display),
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

#[cfg(test)]
mod tests {
    use super::{ExtensionBar, ExtensionItem, ItemDisplay, ItemVisibility};

    #[test]
    fn arranging_in_place_does_not_change_the_panel() {
        let mut bar = ExtensionBar::default();
        let original = bar.clone();
        let item = ExtensionItem::Editor;
        let location = bar.item(item).location;
        let next = bar
            .items(location)
            .skip_while(|&candidate| candidate != item)
            .nth(1);
        bar.arrange(item, location, Some(item));
        bar.arrange(item, location, next);
        assert!(bar == original);
    }

    #[test]
    fn usage_limits_visibility_matches_the_selected_display() {
        let item = ExtensionItem::USAGE_LIMITS;
        let mut bar = ExtensionBar::default();
        bar.item_mut(item).visibility = ItemVisibility::Attention;
        assert_eq!(bar.item(item).visibility, ItemVisibility::Always);
        assert!(
            !item
                .visibilities(ItemDisplay::Icon)
                .iter()
                .any(|(visibility, _)| {
                    matches!(
                        visibility,
                        ItemVisibility::Active | ItemVisibility::Attention
                    )
                })
        );

        bar.item_mut(item).display = ItemDisplay::Text;
        assert_eq!(bar.item(item).visibility, ItemVisibility::Attention);
        bar.item_mut(item).visibility = ItemVisibility::Active;
        assert_eq!(bar.item(item).visibility, ItemVisibility::Always);
        assert!(
            item.visibilities(ItemDisplay::Text)
                .iter()
                .any(|(visibility, _)| { *visibility == ItemVisibility::Attention })
        );
    }
}
