//! Translate the model's first/second slots into their visible positions.
use super::{Builtin, IconName, SplitAxis, SurfaceId, Tab};

pub(super) fn icon(tab: &Tab) -> IconName {
    match tab.split_axis {
        SplitAxis::Vertical => IconName::Columns2,
        SplitAxis::Horizontal => IconName::Rows2,
    }
}

pub(super) fn side(tab: &Tab, surface: SurfaceId) -> &'static str {
    match (tab.split_axis, surface == tab.left) {
        (SplitAxis::Vertical, true) => "Left",
        (SplitAxis::Vertical, false) => "Right",
        (SplitAxis::Horizontal, true) => "Top",
        (SplitAxis::Horizontal, false) => "Bottom",
    }
}

pub(super) fn switch_label(tab: &Tab) -> &'static str {
    match (tab.split_axis, tab.focus == tab.left) {
        (SplitAxis::Vertical, true) => "Switch to Right Pane",
        (SplitAxis::Vertical, false) => "Switch to Left Pane",
        (SplitAxis::Horizontal, true) => "Switch to Bottom Pane",
        (SplitAxis::Horizontal, false) => "Switch to Top Pane",
    }
}

impl Builtin {
    pub(super) fn tab_icon(self, tab: Option<&Tab>) -> IconName {
        match (self, tab) {
            (Self::SplitRight | Self::BalanceSplit, Some(tab)) => icon(tab),
            (Self::NextPane, Some(tab)) if tab.split_axis == SplitAxis::Horizontal => {
                IconName::ArrowUpDown
            }
            _ => self.icon(),
        }
    }

    pub(super) fn tab_title(self, tab: Option<&Tab>, zoomed: Option<SurfaceId>) -> &'static str {
        match (self, tab) {
            (Self::SplitRight, Some(tab)) if tab.right.is_some() => {
                if tab.split_hidden || zoomed == Some(tab.focus) {
                    "Show Split"
                } else {
                    "Hide Split"
                }
            }
            (Self::SplitRight, _) => "Split Right",
            (Self::NextPane, Some(tab)) => switch_label(tab),
            _ => self.title(),
        }
    }
}
