//! Window chrome places extension items. Extension views keep their own layout.
use super::{Builtin, WorkspaceView, commands::Origin};
use crate::settings::{
    self,
    extension_bar::{
        BarPosition, ExtensionItem, ItemDisplay, ItemLocation, ItemVisibility, Slot, Space,
    },
};
use gpui_kit::{
    assets::IconName,
    base::Selectable,
    component::{
        ActiveTheme, Disableable, Icon, Sizable,
        button::{Button, ButtonVariants},
        menu::{ContextMenuExt, PopupMenu, PopupMenuItem},
        popover::{Popover, PopoverState},
        scroll::ScrollableElement,
    },
    prelude::FluentBuilder,
    *,
};
use std::{collections::HashMap, rc::Rc, time::Duration};
use tuty_extension::BarStatus;
use tuty_protocol::WorkspaceId;

mod editor;

#[derive(Clone, Copy)]
enum Activation {
    Popover(tuty_extension::BarPopover),
    Direct { toggle: bool },
}

fn activation(item: ExtensionItem, show_git_popup: bool) -> Activation {
    if item == ExtensionItem::Git && !show_git_popup {
        return Activation::Direct { toggle: false };
    }
    match item.registration().1.popover {
        Some(render) => Activation::Popover(render),
        None => Activation::Direct { toggle: true },
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PopoverTrigger {
    Item(ExtensionItem),
    TitleOverflow,
    BarOverflow,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct BarDrag {
    workspace: Option<WorkspaceId>,
    item: Slot,
    from_palette: bool,
}

struct DragLabel(&'static str);

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .rounded_md()
            .bg(cx.theme().popover)
            .text_color(cx.theme().popover_foreground)
            .border_1()
            .border_color(cx.theme().border)
            .px_2()
            .py_1()
            .child(self.0)
    }
}

#[derive(Default)]
pub(super) struct Bar {
    statuses: HashMap<ExtensionItem, (Origin, BarStatus)>,
    usage_limits: Option<tuty_usage_limits::InlineUsage>,
    pub(super) popover: Option<(Origin, PopoverTrigger)>,
    overflow_item: Option<ExtensionItem>,
    dragging: Option<BarDrag>,
    properties: Option<(Point<Pixels>, Entity<PopupMenu>)>,
    editing: Option<Editing>,
}

struct Editing {
    workspace: Option<WorkspaceId>,
    project: bool,
    focus: FocusHandle,
}

impl Bar {
    fn close_item_popover(&mut self, item: ExtensionItem) -> bool {
        let targets_item = self.popover.is_some_and(|(_, trigger)| match trigger {
            PopoverTrigger::Item(open) => open == item,
            PopoverTrigger::TitleOverflow | PopoverTrigger::BarOverflow => {
                self.overflow_item == Some(item)
            }
        });
        if targets_item {
            self.popover = None;
            self.overflow_item = None;
        }
        targets_item
    }
}

pub(super) struct TitleControl {
    pub id: &'static str,
    pub label: &'static str,
    pub icon: IconName,
    pub command: Builtin,
}

impl TitleControl {
    fn is_tool_action(&self) -> bool {
        matches!(
            self.command,
            Builtin::MoveToolToTab | Builtin::MoveToolToSplit | Builtin::CloseTool
        )
    }
}

fn group_boundary(controls: &[TitleControl], index: usize) -> bool {
    index > 0 && controls[index - 1].is_tool_action() != controls[index].is_tool_action()
}

fn visible_slots(length: Pixels, slot: Pixels, count: usize) -> usize {
    if length >= slot * count as f32 {
        return count;
    }
    ((length - px(36.)) / slot).floor().max(0.) as usize
}

fn fit_bar_items(
    items: &mut [(ExtensionItem, Pixels, bool)],
    length: Pixels,
    slot: Pixels,
    overflow: Pixels,
    vertical: bool,
) -> usize {
    if vertical {
        for (_, width, compact) in &mut *items {
            *width = slot;
            *compact = true;
        }
    }
    let mut total: Pixels = items.iter().map(|&(_, width, _)| width).sum();
    for (_, width, compact) in items.iter_mut().rev() {
        if total <= length {
            break;
        }
        total -= *width - slot;
        *width = slot;
        *compact = true;
    }
    if total <= length {
        items.len()
    } else {
        ((length - overflow) / slot).floor().max(0.) as usize
    }
}

fn visible_status(
    status: BarStatus,
    visibility: ItemVisibility,
    focused: bool,
) -> Option<(BarStatus, bool)> {
    let active = status.active || focused;
    let visible = match visibility {
        ItemVisibility::Always => true,
        ItemVisibility::Active => active,
        ItemVisibility::Relevant => status.relevant,
        ItemVisibility::Attention => status.attention,
        ItemVisibility::Hidden => false,
    };
    visible.then_some((status, active))
}

impl WorkspaceView {
    fn reads_bar_status(&self, item: ExtensionItem, cx: &App) -> bool {
        let preference = self.effective_bar(cx).item(item);
        let shown = preference.location == ItemLocation::TitleBar
            || (self.effective_bar(cx).position != BarPosition::Hidden
                && preference.location != ItemLocation::Hidden);
        let registration = item.registration().1;
        shown
            && (preference.display != ItemDisplay::Icon || registration.read_status_in_icon_mode)
            && preference.visibility != ItemVisibility::Hidden
            && self.bar_item_enabled(item, cx)
    }

    pub(super) fn sync_usage_limits(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let item = ExtensionItem::USAGE_LIMITS;
        // A missing project entry can still override the global display or placement.
        let preferences_ready = self.layout.is_some()
            && self
                .active()
                .is_none_or(|workspace| self.project_settings.contains_key(&workspace.id));
        if preferences_ready && self.zoomed.is_none() && self.reads_bar_status(item, cx) {
            self.bar.usage_limits.get_or_insert_with(|| {
                tuty_usage_limits::InlineUsage::new(window, cx, move |host, window, cx| {
                    if host.item_status(item, cx).is_none()
                        && host.bar.close_item_popover(item)
                        && !settings::is_open(window, cx)
                    {
                        host.restore_focus(window, cx);
                    }
                    cx.notify();
                })
            });
        } else {
            self.bar.usage_limits = None;
        }
        if !self.bar_item_enabled(item, cx) {
            self.bar.close_item_popover(item);
        }
    }

    pub(super) fn observe_bar_status(window: &mut Window, cx: &mut Context<Self>) {
        for item in ExtensionItem::all() {
            let Some(reader) = item.registration().1.read_status.and_then(|start| start()) else {
                continue;
            };
            cx.spawn_in(window, async move |view, cx| {
                loop {
                    let query = view.update_in(cx, |host, _, cx| {
                        host.reads_bar_status(item, cx).then(|| {
                            let origin = host.bar_item_origin(item);
                            let root = host
                                .active()
                                .filter(|_| origin.workspace.is_some())
                                .map(|workspace| workspace.root.clone());
                            (origin, reader(root, cx))
                        })
                    });
                    match query {
                        Ok(Some((origin, read))) => {
                            let status = read.await;
                            if view
                                .update_in(cx, |host, window, cx| {
                                    if host.bar_item_origin(item) == origin
                                        && host.bar.statuses.get(&item)
                                            != Some(&(origin, status.clone()))
                                    {
                                        host.bar.statuses.insert(item, (origin, status));
                                        if host.item_status(item, cx).is_none()
                                            && host.bar.close_item_popover(item)
                                            && !settings::is_open(window, cx)
                                        {
                                            host.restore_focus(window, cx);
                                        }
                                        cx.notify();
                                    }
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                        Ok(None) => {}
                        Err(_) => break,
                    }
                    cx.background_executor().timer(Duration::from_secs(2)).await;
                }
            })
            .detach();
        }
    }

    pub(super) fn close_overflow_for_resize(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.bar.popover.is_some_and(|(_, trigger)| {
            matches!(
                trigger,
                PopoverTrigger::TitleOverflow | PopoverTrigger::BarOverflow
            )
        }) {
            self.bar.popover = None;
            self.bar.overflow_item = None;
            if !settings::is_open(window, cx) {
                self.restore_focus(window, cx);
            }
            cx.notify();
        }
    }

    pub(super) fn cancel_bar_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.bar.dragging.take().is_some() && cx.has_active_drag() {
            cx.stop_active_drag(window);
            cx.notify();
            return true;
        }
        false
    }

    pub(super) fn release_bar_drag(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.bar.dragging.is_some() {
            let owner = cx.weak_entity();
            window.defer(cx, move |_, cx| {
                let _ = owner.update(cx, |view, cx| {
                    if view.bar.dragging.take().is_some() {
                        cx.notify();
                    }
                });
            });
        }
    }

    fn bar_drop_target(
        &self,
        id: impl Into<ElementId>,
        location: ItemLocation,
        before: Option<Slot>,
        vertical: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let workspace = self.active().map(|active| active.id);
        let editing = self.bar_is_editing();
        div().id(id).when(editing, |element| {
            element
                .drag_over::<BarDrag>(move |style, _, _, cx| {
                    let style = if vertical {
                        style.border_t_1()
                    } else {
                        style.border_l_1()
                    };
                    style.border_color(cx.theme().primary)
                })
                .on_drop(cx.listener(move |view, drag: &BarDrag, window, cx| {
                    if view.bar.dragging.take() == Some(*drag)
                        && view.bar_is_editing()
                        && drag.workspace == workspace
                    {
                        view.move_slot(drag.item, location, before, window, cx);
                    }
                    cx.notify();
                }))
        })
    }

    fn activate_bar_item(
        &mut self,
        item: ExtensionItem,
        origin: Origin,
        toggle: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.bar_item_origin(item) != super::contributions::bar_origin(item.owner(), origin)
            || !self.bar_item_enabled(item, cx)
        {
            return;
        }
        if let Some(command) = item.registration().1.command {
            self.invoke_contribution(item.owner(), command, origin, window, cx);
        } else if let Some(workspace) = origin.workspace {
            self.open_registered_tool(item.owner(), workspace, toggle, window, cx);
        }
    }

    fn item_status(&self, item: ExtensionItem, cx: &App) -> Option<(BarStatus, bool)> {
        if !self.bar_item_enabled(item, cx) {
            return None;
        }
        let instance = self.active().and_then(|active| {
            active.surfaces().find(|&surface| {
                self.layout
                    .as_ref()
                    .and_then(|layout| layout.surface(surface))
                    .and_then(|info| info.extension.as_ref())
                    .is_some_and(|kind| kind.key == item.owner())
            })
        });
        let focused = instance.is_some_and(|id| Some(id) == self.presented_focus());
        let preference = self.effective_bar(cx).item(item);
        let registration = item.registration().1;
        let mut status = if item == ExtensionItem::USAGE_LIMITS
            && let Some(limits) = &self.bar.usage_limits
        {
            limits.status(cx)
        } else if registration.read_status.is_some()
            && (preference.display != ItemDisplay::Icon || registration.read_status_in_icon_mode)
        {
            self.bar
                .statuses
                .get(&item)
                .filter(|(origin, _)| *origin == self.bar_item_origin(item))
                .map_or_else(BarStatus::default, |(_, status)| status.clone())
        } else {
            self.contribution_status(item.owner(), item.key(), cx)
                .or_else(|| {
                    instance
                        .and_then(|id| self.extensions.get(&id))
                        .map(|view| view.bar_status(cx))
                })
                .unwrap_or_else(|| BarStatus {
                    relevant: true,
                    text: item.label().into(),
                    ..Default::default()
                })
        };
        if item == ExtensionItem::USAGE_LIMITS {
            status.attention = tuty_usage_limits::UsageLimits::needs_attention(
                status.progress,
                settings::current(cx).usage_limits.warning_threshold,
            );
        }
        visible_status(
            status,
            if self.bar_is_editing() {
                ItemVisibility::Always
            } else {
                preference.visibility
            },
            focused,
        )
    }

    fn bar_item_width(
        &self,
        item: ExtensionItem,
        status: &BarStatus,
        window: &Window,
        cx: &App,
    ) -> Pixels {
        match self.effective_bar(cx).item(item).display {
            ItemDisplay::Status | ItemDisplay::Text => {
                let content = if status.text.is_empty() {
                    item.label()
                } else {
                    status.text.as_str()
                };
                let width = window
                    .text_system()
                    .shape_line(
                        content.to_owned().into(),
                        px(12.),
                        &[TextRun {
                            len: content.len(),
                            font: window.text_style().font(),
                            color: cx.theme().foreground,
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        }],
                        None,
                    )
                    .width
                    .ceil()
                    .min(px(130.));
                let chrome = if self.effective_bar(cx).item(item).display == ItemDisplay::Status {
                    30.
                } else {
                    12.
                };
                (width + px(chrome)).max(px(32.))
            }
            ItemDisplay::Custom => px(142.),
            ItemDisplay::Indicator => px(44.),
            ItemDisplay::Badge
                if status
                    .badge_text
                    .as_ref()
                    .is_some_and(|text| !text.is_empty()) =>
            {
                px(62.)
            }
            ItemDisplay::Badge if status.badge.is_some() => px(52.),
            _ => px(32.),
        }
    }

    fn bar_item(
        &self,
        item: ExtensionItem,
        anchor: Anchor,
        compact: bool,
        vertical: bool,
        width: Pixels,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let workspace = self.active().map(|active| active.id);
        let editing = self.bar_is_editing();
        let (status, active) = self.item_status(item, cx)?;
        let preference = self.effective_bar(cx).item(item);
        let display = if compact || !item.supports(preference.display) {
            ItemDisplay::Badge
        } else {
            preference.display
        };
        let icon = item.icon();
        let label = if status.detail.is_empty() {
            item.label().to_owned()
        } else {
            format!("{} · {}", item.label(), status.detail)
        };
        let custom = item
            .registration()
            .1
            .custom
            .filter(|_| display == ItemDisplay::Custom)
            .map(|render| render(&status));
        let badge = status.badge_text.clone().unwrap_or_else(|| {
            status.badge.map_or(String::new(), |n| {
                let count = if n > 99 { "99+".into() } else { n.to_string() };
                if status.approximate {
                    format!("~{count}")
                } else {
                    count
                }
            })
        });
        let button = Button::new(format!("extension-bar-{}", item.key()))
            .ghost()
            .small()
            .selected(active)
            .w(width)
            .when(vertical, |button| button.h(px(23.)))
            .px_1()
            .accessibility_label(label.clone())
            .tooltip(label.clone())
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .gap_1()
                    .children(
                        (!matches!(
                            display,
                            ItemDisplay::Text | ItemDisplay::Indicator | ItemDisplay::Custom
                        ))
                        .then(|| Icon::new(icon).small()),
                    )
                    .children(
                        matches!(display, ItemDisplay::Status | ItemDisplay::Text).then(|| {
                            div().min_w_0().truncate().text_size(px(12.)).child(
                                if status.text.is_empty() {
                                    item.label().into()
                                } else {
                                    status.text.clone()
                                },
                            )
                        }),
                    )
                    .children((display == ItemDisplay::Indicator).then(|| {
                        let percent = status.progress.map(|value| value.min(100));
                        div()
                            .id(format!("bar-progress-{}", item.key()))
                            .test_support()
                            .role(Role::Status)
                            .aria_label(match percent {
                                Some(value) if status.detail.is_empty() => {
                                    format!("{} {value}%", item.label())
                                }
                                _ => label.clone(),
                            })
                            .w(px(32.))
                            .h(px(4.))
                            .rounded_full()
                            .bg(cx.theme().border)
                            .children(percent.map(|value| {
                                div()
                                    .w(px(32. * f32::from(value) / 100.))
                                    .h_full()
                                    .rounded_full()
                                    .bg(cx.theme().primary)
                            }))
                    }))
                    .children(custom.map(|element| {
                        div()
                            .w(px(130.))
                            .h(px(20.))
                            .overflow_hidden()
                            .child(element)
                    }))
                    .children(
                        (display == ItemDisplay::Badge && !compact && !badge.is_empty()).then(
                            || {
                                div()
                                    .w(px(if status.badge_text.is_some() {
                                        30.
                                    } else {
                                        20.
                                    }))
                                    .text_xs()
                                    .text_center()
                                    .child(badge.clone())
                            },
                        ),
                    )
                    .children((compact && !badge.is_empty()).then(|| {
                        div()
                            .absolute()
                            .right(px(-5.))
                            .bottom(px(-4.))
                            .text_size(px(8.))
                            .line_height(px(9.))
                            .px_0p5()
                            .rounded_sm()
                            .bg(cx.theme().sidebar)
                            .child(badge)
                    }))
                    .children(status.attention.then(|| {
                        div()
                            .absolute()
                            .top_0()
                            .right_0()
                            .size(px(5.))
                            .rounded_full()
                            .bg(cx.theme().primary)
                    })),
            );
        let origin = self.origin();
        let opened = match activation(
            item,
            settings::current(cx).interface.show_git_popup_on_click,
        ) {
            _ if editing => self.property_button(button, item, cx).into_any_element(),
            Activation::Popover(render) => {
                let owner = cx.weak_entity();
                self.extension_popover(PopoverTrigger::Item(item), anchor, button, cx)
                    .content(move |_, window, cx| {
                        render(
                            &status,
                            Self::popover_action(item, origin, &owner, cx),
                            Self::popover_workspace(item, origin, &owner),
                            window,
                            cx,
                        )
                    })
                    .into_any_element()
            }
            Activation::Direct { toggle } => button
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.activate_bar_item(item, origin, toggle, window, cx);
                }))
                .into_any_element(),
        };
        let owner = cx.weak_entity();
        let target = self.bar_drop_target(
            format!("bar-item-{}", item.key()),
            if preference.location == ItemLocation::TitleBar {
                ItemLocation::TitleBar
            } else {
                ItemLocation::Leading
            },
            Some(Slot::Item(item)),
            vertical,
            cx,
        );
        let target = if editing {
            self.movable(target, Slot::Item(item), false, cx)
        } else {
            target
        };
        Some(
            target
                .child(opened)
                .context_menu(move |menu, window, cx| {
                    Self::arrange_item_menu(menu, item, workspace, &owner, window, cx)
                })
                .into_any_element(),
        )
    }

    pub(super) fn extension_bar(
        &self,
        position: BarPosition,
        sidebar: Option<Pixels>,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let bar = self.effective_bar(cx);
        if bar.position != position || position == BarPosition::Hidden {
            return None;
        }
        let vertical = matches!(position, BarPosition::Left | BarPosition::Right);
        let anchor = match position {
            BarPosition::Bottom => Anchor::BottomLeft,
            BarPosition::Top => Anchor::TopLeft,
            BarPosition::Left => Anchor::LeftCenter,
            BarPosition::Right => Anchor::RightCenter,
            BarPosition::Hidden => return None,
        };
        let strip = bar.strip();
        let editing = self.bar_is_editing();
        let mut visible: Vec<_> = strip
            .iter()
            .filter_map(|s| match *s {
                Slot::Item(i) => Some(i),
                _ => None,
            })
            .filter_map(|item| {
                let (status, _) = self.item_status(item, cx)?;
                Some((item, self.bar_item_width(item, &status, window, cx), false))
            })
            .collect();
        let size = window.viewport_size();
        let target_length = if editing { px(12.) } else { px(0.) };
        let padding = window.rem_size() / 2.;
        let length = if vertical {
            size.height - px(super::TITLE_BAR_HEIGHT)
        } else {
            size.width - sidebar.unwrap_or_default()
        } - padding
            - target_length;
        let slot = if vertical { px(23.) } else { px(32.) };
        let overflow_size = if vertical { px(23.) } else { px(32.) };
        let capacity = fit_bar_items(&mut visible, length, slot, overflow_size, vertical);
        let overflow = visible
            .split_off(capacity)
            .into_iter()
            .map(|(item, _, _)| item)
            .collect::<Vec<_>>();
        let target = |location, id, label| {
            self.bar_drop_target(id, location, None, vertical, cx)
                .test_support()
                .role(Role::Group)
                .aria_label(label)
                .when(vertical, |this| this.w_full().min_h(target_length))
                .when(!vertical, |this| this.h_full().min_w(target_length))
        };
        let free = (length
            - visible.iter().map(|(_, width, _)| *width).sum::<Pixels>()
            - if overflow.is_empty() {
                px(0.)
            } else {
                overflow_size
            })
        .max(px(0.));
        let fixed = strip
            .iter()
            .map(|s| match s {
                Slot::Space {
                    kind: Space::Fixed, ..
                } => 16.,
                Slot::Space {
                    kind: Space::Separator,
                    ..
                } => 12.,
                _ => 0.,
            })
            .sum::<f32>();
        let flex = strip
            .iter()
            .filter(|s| {
                matches!(
                    s,
                    Slot::Space {
                        kind: Space::Flexible,
                        ..
                    }
                )
            })
            .count();
        let scale =
            (free / px((fixed + if editing { flex as f32 * 16. } else { 0. }).max(1.))).min(1.);
        let children = strip
            .iter()
            .enumerate()
            .filter_map(|(index, &entry)| match entry {
                Slot::Item(item) => {
                    let &(_, width, compact) = visible.iter().find(|(i, _, _)| *i == item)?;
                    self.bar_item(
                        item,
                        anchor,
                        compact,
                        vertical,
                        if vertical { px(32.) } else { width },
                        cx,
                    )
                }
                Slot::Space { id, kind } => {
                    let length = match kind {
                        Space::Flexible => (free - px(fixed * scale)) / flex as f32,
                        Space::Fixed => px(16. * scale),
                        Space::Separator => px(12. * scale),
                    };
                    if length < px(1.) {
                        return None;
                    }
                    let gap = self
                        .bar_drop_target(
                            format!("space-{id}"),
                            ItemLocation::Leading,
                            Some(entry),
                            vertical,
                            cx,
                        )
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .when(vertical, |d| d.w_full().h(length))
                        .when(!vertical, |d| d.h_full().w(length))
                        .when(kind == Space::Separator, |d| {
                            d.child(
                                div()
                                    .bg(cx.theme().border)
                                    .when(vertical, |d| d.h(px(1.)).w(px(16.)))
                                    .when(!vertical, |d| d.w(px(1.)).h(px(16.))),
                            )
                        });
                    if !editing {
                        return Some(gap.into_any_element());
                    }
                    let owner = cx.weak_entity();
                    let earlier = index.checked_sub(1).map(|i| strip[i]);
                    let later = strip.get(index + 2).copied();
                    let last = index + 1 == strip.len();
                    Some(
                        self.movable(gap, entry, false, cx)
                            .focusable()
                            .tab_stop(true)
                            .border_dashed()
                            .border_1()
                            .rounded_sm()
                            .border_color(cx.theme().muted_foreground)
                            .bg(cx.theme().list_active)
                            .when(length > px(10.), |gap| {
                                gap.child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(match kind {
                                            Space::Flexible if length > px(122.) && !vertical => {
                                                "‹   Flexible Space   ›"
                                            }
                                            Space::Flexible if vertical => "↕",
                                            Space::Flexible => "↔",
                                            Space::Fixed => "⠿",
                                            Space::Separator => "",
                                        }),
                                )
                            })
                            .test_support()
                            .role(Role::Group)
                            .aria_label(kind.label())
                            .context_menu(move |mut m, _, _| {
                                for (label, before, enabled) in [
                                    ("Move Earlier", earlier, earlier.is_some()),
                                    ("Move Later", later, !last),
                                    ("Remove", None, true),
                                ] {
                                    let owner = owner.clone();
                                    m = m.item(
                                        PopupMenuItem::new(label).disabled(!enabled).on_click(
                                            move |_, w, cx| {
                                                let _ = owner.update(cx, |v, cx| {
                                                    v.move_slot(
                                                        entry,
                                                        if label == "Remove" {
                                                            ItemLocation::Hidden
                                                        } else {
                                                            ItemLocation::Leading
                                                        },
                                                        before,
                                                        w,
                                                        cx,
                                                    )
                                                });
                                            },
                                        ),
                                    );
                                }
                                m
                            })
                            .into_any_element(),
                    )
                }
            })
            .collect::<Vec<_>>();
        let owner = cx.weak_entity();
        let theme = cx.theme();
        let thickness = bar.density.thickness(vertical);
        let extensions = div()
            .id("extension-bar")
            .test_support()
            .role(Role::Group)
            .aria_label("Extension Bar")
            .flex()
            .flex_shrink_0()
            .items_center()
            .when(vertical, |this| {
                this.w(thickness).h_full().flex_col().py_1()
            })
            .when(!vertical, |this| this.h(thickness).px_1())
            .when(!vertical && sidebar.is_none(), |this| this.w_full())
            .when(sidebar.is_some(), |this| this.flex_1().min_w_0())
            .when(position == BarPosition::Bottom, |this| this.border_t_1())
            .when(position == BarPosition::Top, |this| this.border_b_1())
            .when(position == BarPosition::Left, |this| this.border_r_1())
            .when(position == BarPosition::Right, |this| this.border_l_1())
            .border_color(theme.border)
            .bg(theme.sidebar)
            .when(editing && self.bar.dragging.is_some(), |d| {
                d.bg(theme.primary.opacity(0.12))
            })
            .children(children)
            .when(editing, |d| {
                d.child(
                    target(ItemLocation::Leading, "drop-bar-trailing", "Append to Bar")
                        .flex_1()
                        .bg(theme.list_active),
                )
            })
            .context_menu(move |menu, _, _| menu.item(Self::edit_bar_menu_item(owner.clone())))
            .children((!overflow.is_empty()).then(|| {
                self.overflow_menu(
                    PopoverTrigger::BarOverflow,
                    overflow,
                    Vec::new(),
                    anchor,
                    cx,
                )
            }))
            .into_any_element();
        Some(match sidebar {
            Some(width) => div()
                .flex()
                .flex_shrink_0()
                .bg(theme.sidebar)
                .child(
                    self.sidebar_actions(cx)
                        .relative()
                        .w(width)
                        .h(thickness)
                        .text_color(theme.sidebar_foreground)
                        .border_t_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .absolute()
                                .right_0()
                                .top_0()
                                .bottom_0()
                                .w(px(1.))
                                .bg(theme.sidebar_border),
                        ),
                )
                .child(extensions)
                .into_any_element(),
            None => extensions,
        })
    }

    fn extension_popover(
        &self,
        trigger: PopoverTrigger,
        anchor: Anchor,
        button: Button,
        cx: &Context<Self>,
    ) -> Popover {
        let owner = cx.weak_entity();
        let current = (self.popover_origin(trigger), trigger);
        Popover::new(match trigger {
            PopoverTrigger::Item(item) => format!("{}-bar-popover", item.key()),
            PopoverTrigger::TitleOverflow => "pinned-tools-popover".into(),
            PopoverTrigger::BarOverflow => "extension-items-overflow".into(),
        })
        .anchor(anchor)
        .arrow(true)
        .open(self.bar.popover == Some(current))
        .on_open_change(move |open, _, cx| {
            let _ = owner.update(cx, |view, cx| {
                if (*open && view.popover_origin(trigger) == current.0)
                    || (!*open && view.bar.popover == Some(current))
                {
                    view.bar.popover = open.then_some(current);
                    view.bar.overflow_item = None;
                    cx.notify();
                }
            });
        })
        .trigger(button)
    }

    fn popover_origin(&self, trigger: PopoverTrigger) -> Origin {
        match trigger {
            PopoverTrigger::Item(item) => self.bar_item_origin(item),
            PopoverTrigger::TitleOverflow | PopoverTrigger::BarOverflow => {
                let origin = self.origin();
                Origin {
                    workspace: origin.workspace,
                    tab: origin.tab,
                    ..Origin::default()
                }
            }
        }
    }

    pub(super) fn revalidate_bar_popover(&mut self) {
        if self
            .bar
            .popover
            .is_some_and(|(origin, trigger)| self.popover_origin(trigger) != origin)
        {
            self.bar.popover = None;
            self.bar.overflow_item = None;
        }
    }

    fn popover_workspace(
        item: ExtensionItem,
        origin: Origin,
        owner: &WeakEntity<Self>,
    ) -> tuty_extension::BarWorkspace {
        let owner = owner.clone();
        Rc::new(move |cx| {
            let view = owner.upgrade()?;
            let view = view.read(cx);
            let active = view.active()?;
            let is_open = view.bar.popover.is_some_and(|(_, trigger)| match trigger {
                PopoverTrigger::Item(open) => open == item,
                PopoverTrigger::TitleOverflow | PopoverTrigger::BarOverflow => {
                    view.bar.overflow_item == Some(item)
                }
            });
            if !is_open
                || !view.connected
                || view.navigation.is_some()
                || view.confirming
                || Some(active.id) != origin.workspace
                || view.bar_item_origin(item)
                    != super::contributions::bar_origin(item.owner(), origin)
                || !view.bar_item_enabled(item, cx)
            {
                return None;
            }
            Some(tuty_extension::BarWorkspaceState {
                root: active.root.clone(),
                drafts: view
                    .extensions
                    .values()
                    .flat_map(|instance| instance.draft_paths(cx))
                    .collect(),
            })
        })
    }

    fn popover_action(
        item: ExtensionItem,
        origin: Origin,
        owner: &WeakEntity<Self>,
        cx: &Context<PopoverState>,
    ) -> tuty_extension::BarAction {
        let owner = owner.clone();
        let state = cx.weak_entity();
        Rc::new(move |window, cx| {
            let _ = state.update(cx, |state, cx| state.dismiss(window, cx));
            let _ = owner.update(cx, |host, cx| {
                host.activate_bar_item(item, origin, false, window, cx)
            });
        })
    }

    pub(super) fn title_bar_controls(
        &self,
        available: Pixels,
        controls: Vec<TitleControl>,
        cx: &Context<Self>,
    ) -> Div {
        let bar = self.effective_bar(cx);
        let mut pinned: Vec<_> = bar
            .items(ItemLocation::TitleBar)
            .filter(|&item| self.item_status(item, cx).is_some())
            .collect();
        // Keep a readable title and the workspace return button within the chrome.
        let edit_space = if self.bar_is_editing() {
            px(18.)
        } else {
            px(0.)
        };
        let separators = (1..controls.len())
            .filter(|&i| group_boundary(&controls, i))
            .count();
        let budget = (available - px(200.) - edit_space - px(5.) * separators as f32).max(px(0.));
        let slots = visible_slots(budget, px(36.), pinned.len() + controls.len());
        let system_slots = slots.min(controls.len());
        let hidden_pins = pinned.split_off(slots.saturating_sub(system_slots).min(pinned.len()));
        let mut controls = controls;
        let hidden_controls = controls.split_off(system_slots);
        let show_separator = !pinned.is_empty() || self.bar_is_editing();
        div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .gap_1()
            .children(
                pinned.into_iter().filter_map(|item| {
                    self.bar_item(item, Anchor::TopRight, true, false, px(32.), cx)
                }),
            )
            .children(self.bar_is_editing().then(|| {
                self.bar_drop_target("drop-title-bar", ItemLocation::TitleBar, None, false, cx)
                    .test_support()
                    .role(Role::Group)
                    .aria_label("Drop in Title Bar")
                    .bg(cx.theme().list_active)
                    .border_dashed()
                    .when(
                        self.bar
                            .dragging
                            .is_some_and(|d| matches!(d.item, Slot::Item(_))),
                        |d| d.bg(cx.theme().primary.opacity(0.2)),
                    )
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::new(IconName::Plus).small())
                    .border_1()
                    .border_color(cx.theme().muted_foreground)
                    .w(px(18.))
                    .h(px(24.))
            }))
            .children((show_separator && !controls.is_empty()).then(|| {
                div()
                    .h(px(17.))
                    .border_l_1()
                    .border_color(cx.theme().border)
            }))
            .children(controls.iter().enumerate().flat_map(|(i, control)| {
                let separator = group_boundary(&controls, i).then(|| {
                    div()
                        .h(px(17.))
                        .border_l_1()
                        .border_color(cx.theme().border)
                        .into_any_element()
                });
                separator.into_iter().chain([self
                    .tool(control.id, control.icon, control.label, control.command, cx)
                    .into_any_element()])
            }))
            .children(
                (!hidden_pins.is_empty() || !hidden_controls.is_empty()).then(|| {
                    self.overflow_menu(
                        PopoverTrigger::TitleOverflow,
                        hidden_pins,
                        hidden_controls,
                        Anchor::TopRight,
                        cx,
                    )
                }),
            )
    }

    fn overflow_menu(
        &self,
        trigger: PopoverTrigger,
        items: Vec<ExtensionItem>,
        controls: Vec<TitleControl>,
        anchor: Anchor,
        cx: &Context<Self>,
    ) -> Popover {
        let owner = cx.weak_entity();
        let origin = self.origin();
        let show_git_popup = settings::current(cx).interface.show_git_popup_on_click;
        let detail = self
            .bar
            .overflow_item
            .filter(|item| !self.bar_is_editing() && items.contains(item))
            .and_then(|item| {
                let Activation::Popover(render) = activation(item, show_git_popup) else {
                    return None;
                };
                Some((item, render, self.item_status(item, cx)?.0))
            });
        let (id, label) = match trigger {
            PopoverTrigger::TitleOverflow => {
                ("pinned-extension-overflow", "More title bar actions")
            }
            _ => ("extension-bar-overflow", "More extension items"),
        };
        let editing = self.bar_is_editing();
        let button = Button::new(id)
            .w(px(32.))
            .when(
                matches!(anchor, Anchor::LeftCenter | Anchor::RightCenter),
                |button| button.h(px(23.)),
            )
            .small()
            .ghost()
            .icon(IconName::Ellipsis)
            .accessibility_label(label);
        self.extension_popover(trigger, anchor, button, cx)
            .content(move |_, window, cx| {
                if let Some((item, render, status)) = &detail {
                    return render(
                        status,
                        Self::popover_action(*item, origin, &owner, cx),
                        Self::popover_workspace(*item, origin, &owner),
                        window,
                        cx,
                    );
                }
                div()
                    .id("overflow-menu-scroll")
                    .test_support()
                    .role(Role::Group)
                    .aria_label(label)
                    .max_h((window.viewport_size().height - px(64.)).max(px(28.)))
                    .overflow_y_scrollbar()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(items.iter().copied().map(|item| {
                        let owner = owner.clone();
                        let drag_owner = owner.clone();
                        let popover = cx.weak_entity();
                        div()
                            .id(format!("overflow-drag-{}", item.key()))
                            .when(editing, |element| {
                                element.cursor_grab().on_drag(
                                    BarDrag {
                                        workspace: origin.workspace,
                                        from_palette: false,
                                        item: Slot::Item(item),
                                    },
                                    move |drag, _, window, cx| {
                                        let _ = popover
                                            .update(cx, |state, cx| state.dismiss(window, cx));
                                        let _ = drag_owner.update(cx, |view, cx| {
                                            view.bar.popover = None;
                                            view.bar.overflow_item = None;
                                            view.bar.dragging = Some(*drag);
                                            cx.notify();
                                        });
                                        cx.new(|_| DragLabel(drag.item.label()))
                                    },
                                )
                            })
                            .child(
                                Button::new(format!("overflow-{}", item.key()))
                                    .small()
                                    .ghost()
                                    .label(item.label())
                                    .on_click(cx.listener(move |state, _, window, cx| {
                                        if editing {
                                            return;
                                        }
                                        match activation(item, show_git_popup) {
                                            Activation::Direct { toggle } => {
                                                state.dismiss(window, cx);
                                                let _ = owner.update(cx, |view, cx| {
                                                    view.activate_bar_item(
                                                        item, origin, toggle, window, cx,
                                                    );
                                                });
                                            }
                                            Activation::Popover(_) => {
                                                let _ = owner.update(cx, |view, cx| {
                                                    if view.bar_item_origin(item)
                                                        == super::contributions::bar_origin(
                                                            item.owner(),
                                                            origin,
                                                        )
                                                        && view.bar_item_enabled(item, cx)
                                                    {
                                                        view.bar.overflow_item = Some(item);
                                                        cx.notify();
                                                    }
                                                });
                                            }
                                        }
                                    })),
                            )
                    }))
                    .children(
                        (!controls.is_empty() && !items.is_empty())
                            .then(|| div().border_t_1().border_color(cx.theme().border)),
                    )
                    .children(controls.iter().enumerate().flat_map(|(i, control)| {
                        let owner = owner.clone();
                        let action = control.command;
                        let available = owner
                            .upgrade()
                            .is_some_and(|view| view.read(cx).available_at(action, origin, cx));
                        let separator = group_boundary(&controls, i).then(|| {
                            div()
                                .border_t_1()
                                .border_color(cx.theme().border)
                                .into_any_element()
                        });
                        let button = Button::new(format!("overflow-{}", control.id))
                            .small()
                            .ghost()
                            .icon(control.icon)
                            .label(action.with_shortcut(control.label, cx))
                            .disabled(!available)
                            .on_click(cx.listener(move |state, _, window, cx| {
                                state.dismiss(window, cx);
                                let _ = owner.update(cx, |view, cx| {
                                    if view.origin() == origin {
                                        view.perform(action, window, cx);
                                    }
                                });
                            }));
                        separator.into_iter().chain([button.into_any_element()])
                    }))
                    .into_any_element()
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Bar, ExtensionItem, ItemVisibility, Origin, PopoverTrigger, fit_bar_items, visible_slots,
        visible_status,
    };

    #[test]
    fn git_click_selects_open_or_popup_without_changing_editor_toggle() {
        use super::{Activation, activation};
        assert!(matches!(
            activation(ExtensionItem::Git, false),
            Activation::Direct { toggle: false }
        ));
        assert!(matches!(
            activation(ExtensionItem::Git, true),
            Activation::Popover(_)
        ));
        for enabled in [false, true] {
            assert!(matches!(
                activation(ExtensionItem::Editor, enabled),
                Activation::Direct { toggle: true }
            ));
        }
    }

    #[test]
    fn disappearing_item_clears_its_direct_and_overflow_popover_state() {
        let item = ExtensionItem::Git;
        for trigger in [
            PopoverTrigger::Item(item),
            PopoverTrigger::TitleOverflow,
            PopoverTrigger::BarOverflow,
        ] {
            let mut bar = Bar {
                popover: Some((Origin::default(), trigger)),
                overflow_item: (!matches!(trigger, PopoverTrigger::Item(_))).then_some(item),
                ..Bar::default()
            };
            assert!(!bar.close_item_popover(ExtensionItem::Editor));
            assert!(bar.close_item_popover(item));
            assert!(bar.popover.is_none());
            assert!(bar.overflow_item.is_none());
        }
    }
    use gpui_kit::px;
    use tuty_extension::BarStatus;

    #[test]
    fn when_active_accepts_indicator_activity_and_surface_focus() {
        let mut status = BarStatus::default();
        assert!(visible_status(status.clone(), ItemVisibility::Active, false).is_none());
        assert!(
            visible_status(status.clone(), ItemVisibility::Active, true)
                .unwrap()
                .1
        );
        status.active = true;
        assert!(
            visible_status(status.clone(), ItemVisibility::Active, false)
                .unwrap()
                .1
        );
        assert!(visible_status(status, ItemVisibility::Hidden, false).is_none());
    }

    #[test]
    fn fitting_keeps_short_statuses_and_compacts_before_overflowing() {
        let entries = [
            (ExtensionItem::Git, px(82.), false),
            (ExtensionItem::Editor, px(32.), false),
            (ExtensionItem::Git, px(160.), false),
        ];
        for (length, count, widths) in [
            (274., 3, [82., 32., 160.]),
            (146., 3, [82., 32., 32.]),
            (96., 3, [32., 32., 32.]),
            (95., 1, [32., 32., 32.]),
        ] {
            let mut items = entries;
            assert_eq!(
                fit_bar_items(&mut items, px(length), px(32.), px(32.), false),
                count
            );
            assert_eq!(items.map(|(_, width, _)| width), widths.map(px));
        }
    }

    #[test]
    fn overflow_reserves_a_slot_only_when_needed() {
        assert_eq!(visible_slots(px(108.), px(36.), 3), 3);
        assert_eq!(visible_slots(px(107.), px(36.), 3), 1);
        assert_eq!(visible_slots(px(36.), px(36.), 3), 0);
        assert_eq!(visible_slots(px(36.), px(36.), 1), 1);
    }
}
