//! Host-owned layout and presentation preferences for native extension items.
use super::{Group, Panel, group, setting};
use gpui_kit::{
    component::{Disableable, Sizable, WindowExt, button::Button},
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
    pub(crate) const USAGE_LIMITS: Self = Self("usage-limits");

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

#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Space {
    Fixed,
    Flexible,
    Separator,
}

impl Space {
    pub fn label(self) -> &'static str {
        match self {
            Self::Fixed => "Space",
            Self::Flexible => "Flexible Space",
            Self::Separator => "Separator",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub(crate) enum Slot {
    Item(ExtensionItem),
    Space { id: u64, kind: Space },
}
impl Slot {
    pub fn label(self) -> &'static str {
        match self {
            Self::Item(i) => i.label(),
            Self::Space { kind, .. } => kind.label(),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct ExtensionBar {
    pub position: BarPosition,
    pub density: BarDensity,
    pub preferences: std::collections::BTreeMap<ExtensionItem, ItemPreference>,
    pub order: Vec<Slot>,
}

impl Default for ExtensionBar {
    fn default() -> Self {
        Self {
            position: BarPosition::Bottom,
            density: BarDensity::default(),
            preferences: ExtensionItem::all()
                .map(|item| (item, item.preference()))
                .collect(),
            order: ExtensionItem::all()
                .map(Slot::Item)
                .chain([Slot::Space {
                    id: 1,
                    kind: Space::Flexible,
                }])
                .collect(),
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
            .filter_map(|s| match s {
                Slot::Item(i) => Some(*i),
                _ => None,
            })
            .chain(ExtensionItem::all())
            .filter(move |&i| self.item(i).location == location && seen.insert(i))
    }

    pub fn strip(&self) -> Vec<Slot> {
        let mut slots = Vec::new();
        for slot in self
            .order
            .iter()
            .copied()
            .chain(ExtensionItem::all().map(Slot::Item))
        {
            if let Slot::Item(i) = slot
                && (self.item(i).location != ItemLocation::Leading || slots.contains(&slot))
            {
                continue;
            }
            slots.push(slot);
        }
        let trailing: Vec<_> = self.items(ItemLocation::Trailing).map(Slot::Item).collect();
        if !trailing.is_empty()
            && !slots.iter().any(|s| {
                matches!(
                    s,
                    Slot::Space {
                        kind: Space::Flexible,
                        ..
                    }
                )
            })
        {
            // Shared project files can pin a trailing group without defining a spacer.
            // Reserve zero for this boundary so new palette items have distinct IDs.
            slots.push(Slot::Space {
                id: 0,
                kind: Space::Flexible,
            });
        }
        slots.extend(trailing);
        slots
    }

    pub fn new_space(&self, kind: Space) -> Slot {
        let id = self
            .order
            .iter()
            .filter_map(|s| match s {
                Slot::Space { id, .. } => Some(*id),
                _ => None,
            })
            .max()
            .unwrap_or(0)
            .wrapping_add(1);
        Slot::Space { id, kind }
    }

    pub fn place(&mut self, slot: Slot, location: ItemLocation, before: Option<Slot>) {
        if before == Some(slot) {
            return;
        }
        if matches!(slot, Slot::Space { .. })
            && !matches!(location, ItemLocation::Leading | ItemLocation::Hidden)
        {
            return;
        }
        let mut order = self.strip();
        for loc in [ItemLocation::TitleBar, ItemLocation::Hidden] {
            order.extend(self.items(loc).map(Slot::Item));
        }
        for item in ExtensionItem::all() {
            if self.item(item).location == ItemLocation::Trailing {
                self.item_mut(item).location = ItemLocation::Leading;
            }
        }
        if let Slot::Item(i) = slot {
            self.item_mut(i).location = location;
        }
        order.retain(|s| *s != slot);
        if location == ItemLocation::Hidden && matches!(slot, Slot::Space { .. }) {
            self.order = order;
            return;
        }
        let index = before
            .and_then(|target| order.iter().position(|s| *s == target))
            .unwrap_or(order.len());
        order.insert(index, slot);
        self.order = order;
    }
}

pub(crate) const POSITIONS: [(BarPosition, &str); 5] = [
    (BarPosition::Bottom, "Bottom"),
    (BarPosition::Top, "Top"),
    (BarPosition::Left, "Left"),
    (BarPosition::Right, "Right"),
    (BarPosition::Hidden, "Hidden"),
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

pub(super) fn controls(cx: &Context<Panel>, available: bool) -> Group {
    group("Layout").child(
        setting(
            "Customize Extension Bar",
            if available {
                "Arrange extensions, spaces and separators directly in the window."
            } else {
                "Open Settings in a workspace window to customize the extension bar."
            },
        )
        .row(
            Button::new("customize-extension-bar")
                .small()
                .outline()
                .label("Customize…")
                .disabled(!available)
                .on_click(cx.listener(|panel, _, window, cx| {
                    let Some(owner) = panel.workspace.clone() else {
                        return;
                    };
                    window.close_dialog(cx);
                    window.defer(cx, move |w, cx| {
                        let _ = owner.update(cx, |v, cx| v.start_bar_edit(w, cx));
                    });
                })),
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::{ExtensionBar, ExtensionItem, ItemDisplay, ItemVisibility};

    #[test]
    fn repeated_spaces_move_and_round_trip_independently() {
        use super::{ItemLocation, Slot, Space};
        let mut bar = ExtensionBar::default();
        let git = Slot::Item(ExtensionItem::Git);
        let first = bar.new_space(Space::Flexible);
        bar.place(first, ItemLocation::Leading, Some(git));
        let second = bar.new_space(Space::Flexible);
        bar.place(second, ItemLocation::Leading, Some(git));
        assert_ne!(first, second);
        bar.place(first, ItemLocation::Leading, None);
        bar.place(second, ItemLocation::Hidden, None);
        let encoded = toml::to_string(&bar).unwrap();
        let decoded: ExtensionBar = toml::from_str(&encoded).unwrap();
        assert_eq!(decoded.strip().last(), Some(&first));
        assert!(!decoded.strip().contains(&second));
        assert_eq!(decoded.strip().iter().filter(|s| **s == git).count(), 1);
    }

    #[test]
    fn adding_space_preserves_a_project_trailing_group() {
        use super::{ItemLocation, Slot, Space};
        let mut bar = ExtensionBar::default();
        bar.order.retain(|s| matches!(s, Slot::Item(_)));
        bar.item_mut(ExtensionItem::Git).location = ItemLocation::Trailing;
        let gap = bar.new_space(Space::Fixed);
        bar.place(
            gap,
            ItemLocation::Leading,
            Some(Slot::Item(ExtensionItem::Git)),
        );
        let strip = bar.strip();
        assert!(strip.ends_with(&[
            Slot::Space {
                id: 0,
                kind: Space::Flexible
            },
            gap,
            Slot::Item(ExtensionItem::Git)
        ]));
    }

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
        bar.place(
            super::Slot::Item(item),
            location,
            Some(super::Slot::Item(item)),
        );
        bar.place(
            super::Slot::Item(item),
            location,
            next.map(super::Slot::Item),
        );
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
