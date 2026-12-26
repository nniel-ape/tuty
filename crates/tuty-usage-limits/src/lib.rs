//! Application contribution for subscription limits.
mod codex;
mod service;

use gpui_kit::{
    assets::IconName,
    base::StyledExt,
    component::{ActiveTheme, Disableable, Sizable, button::Button, scroll::ScrollableElement},
    prelude::FluentBuilder,
    *,
};
use std::{
    path::PathBuf,
    time::{Instant, SystemTime},
};
use tuty_extension::{
    BarAction, BarDisplay, BarItem, BarStatus, BarWorkspace, Contribution, ContributionScope,
};

pub struct UsageLimits;

impl UsageLimits {
    /// Stop reads immediately when the host disables the application contribution.
    pub fn set_enabled(enabled: bool, cx: &mut App) {
        service::set_enabled(enabled, cx);
    }

    /// Apply the current warning policy to a cached inline reading.
    pub fn needs_attention(remaining: Option<u8>, threshold: u16) -> bool {
        remaining.is_some_and(|percent| u16::from(percent) <= threshold)
    }
}

impl Contribution for UsageLimits {
    const KEY: &'static str = "usage-limits";
    const TITLE: &'static str = "Usage Limits";
    const ICON: IconName = IconName::Gauge;
    const SCOPE: ContributionScope = ContributionScope::Application;
    const BAR_ITEMS: &'static [BarItem] = &[BarItem {
        id: Self::KEY,
        label: Self::TITLE,
        icon: Self::ICON,
        default_display: BarDisplay::Icon,
        popover: Some(popover),
        command: None,
        indicator: true,
        custom: None,
        read_status_in_icon_mode: false,
        read_status: None,
    }];

    fn new(_: Option<PathBuf>, _: &mut Context<Self>) -> Self {
        Self
    }

    fn status(&self, _: &str, _: &App) -> BarStatus {
        BarStatus {
            text: Self::TITLE.into(),
            relevant: true,
            ..Default::default()
        }
    }
}

struct LimitGroup {
    is_main_quota: bool,
    name: String,
    windows: Vec<Limit>,
}

struct Limit {
    label: &'static str,
    used_percent: f64,
    duration_minutes: Option<u64>,
    resets_at: Option<SystemTime>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReadError {
    MissingCodex,
    SignIn,
    NoSubscription,
    TimedOut,
    Unavailable,
}

impl ReadError {
    fn is_transient(self) -> bool {
        matches!(self, Self::TimedOut | Self::Unavailable)
    }

    fn message(&self) -> &'static str {
        match self {
            Self::MissingCodex => "Install the Codex CLI, then refresh.",
            Self::SignIn => "Run codex login in a terminal, then refresh.",
            Self::NoSubscription => "Sign in to Codex with ChatGPT to view subscription limits.",
            Self::TimedOut => "Codex took too long to respond.",
            Self::Unavailable => "Could not read Codex subscription limits.",
        }
    }
}

type ReadResult = Result<Vec<LimitGroup>, ReadError>;

/// Holds a window's inline subscription while its Usage Limits status is visible.
pub struct InlineUsage {
    lifetime: Entity<InlineConsumer>,
    _subscription: Subscription,
}

struct InlineConsumer(Entity<service::Service>);

impl InlineUsage {
    pub fn new<T: 'static>(
        window: &mut Window,
        cx: &mut Context<T>,
        mut notify: impl FnMut(&mut T, &mut Window, &mut Context<T>) + 'static,
    ) -> Self {
        let lifetime =
            cx.new(|cx| InlineConsumer(service::subscribe(service::Consumer::Inline, cx)));
        let service = lifetime.read(cx).0.clone();
        let subscription = cx.observe_in(&service, window, move |view, _, window, cx| {
            notify(view, window, cx);
        });
        Self {
            lifetime,
            _subscription: subscription,
        }
    }

    pub fn status(&self, cx: &App) -> BarStatus {
        self.lifetime.read(cx).0.read(cx).status()
    }
}

fn primary_quota(result: &ReadResult) -> Option<&LimitGroup> {
    result
        .as_ref()
        .ok()?
        .iter()
        .find(|group| group.is_main_quota && !group.windows.is_empty())
}

fn inline_status(result: &ReadResult) -> BarStatus {
    let mut status = BarStatus {
        relevant: true,
        ..Default::default()
    };
    let Some(group) = primary_quota(result) else {
        status.text = "Codex limits unavailable".into();
        status.detail = result.as_ref().err().map_or_else(
            || "Codex returned no subscription limits.".into(),
            |error| error.message().into(),
        );
        return status;
    };
    let remaining = group
        .windows
        .iter()
        .map(Limit::remaining)
        .min()
        .unwrap_or_default();
    status.text = group
        .windows
        .iter()
        .map(|limit| format!("{} {}%", limit.window_label(), limit.remaining()))
        .collect::<Vec<_>>()
        .join(" · ");
    status.detail = format!("{} · {} remaining", group.name, status.text);
    status.badge_text = Some(format!("{remaining}%"));
    status.progress = Some(remaining);
    status
}

impl Limit {
    fn remaining(&self) -> u8 {
        (100. - self.used_percent).round() as u8
    }

    fn window_label(&self) -> String {
        self.duration_minutes
            .map_or_else(|| self.label.into(), duration_label)
    }
}

fn popover(
    _: &BarStatus,
    _: BarAction,
    _: BarWorkspace,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    window
        .use_keyed_state("usage-limits-panel", cx, |_, cx| {
            let service = service::subscribe(service::Consumer::Panel, cx);
            cx.observe(&service, |_, _, cx| cx.notify()).detach();
            Panel { service }
        })
        .into_any_element()
}

struct Panel {
    service: Entity<service::Service>,
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let service = self.service.read(cx);
        let busy = service.busy();
        let stale = service.cache.stale();
        let can_refresh = service.cache.can_refresh(Instant::now());
        let status = service.status();
        let groups = service.cache.groups();
        div()
            .id("usage-limits-panel")
            .test_support()
            .role(Role::Group)
            .aria_label("Usage Limits")
            .w(px(288.))
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(div().font_semibold().child("Usage Limits"))
                    .child(
                        Button::new("usage-limits-refresh")
                            .small()
                            .outline()
                            .label("Refresh")
                            .disabled(busy || !can_refresh)
                            .on_click(cx.listener(|panel, _, _, cx| {
                                panel.service.update(cx, |service, cx| service.refresh(cx));
                            })),
                    ),
            )
            .child(
                div()
                    .max_h((window.viewport_size().height - px(112.)).max(px(40.)))
                    .overflow_y_scrollbar()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .when(stale || status.progress.is_none(), |panel| {
                        let message = if status.detail.is_empty() {
                            status.text
                        } else {
                            status.detail
                        };
                        panel.child(
                            div()
                                .id("usage-limits-status")
                                .test_support()
                                .role(Role::Status)
                                .aria_label(message.clone())
                                .text_sm()
                                .text_color(muted)
                                .child(message),
                        )
                    })
                    .children(groups.iter().map(|group| {
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(div().text_sm().font_semibold().child(group.name.clone()))
                            .children(
                                group
                                    .windows
                                    .iter()
                                    .map(|limit| limit_row(limit, stale, cx)),
                            )
                    })),
            )
    }
}

fn limit_row(limit: &Limit, stale: bool, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let remaining = limit.remaining();
    let balance = if stale {
        format!("~{remaining}% left")
    } else {
        format!("{remaining}% left")
    };
    let label = limit.window_label();
    let resets_in = limit
        .resets_at
        .map(|reset| match reset.duration_since(SystemTime::now()) {
            Ok(duration) => format!(
                "Resets in {}",
                duration_label(duration.as_secs().div_ceil(60))
            ),
            Err(_) => "Reset time passed · refresh for current limits".into(),
        });
    div()
        .id(limit.label)
        .test_support()
        .role(Role::Group)
        .aria_label(format!("{label}, {balance}"))
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .flex()
                .justify_between()
                .text_sm()
                .child(label)
                .child(balance),
        )
        .child(
            div()
                .w_full()
                .h(px(4.))
                .rounded_full()
                .bg(theme.muted)
                .child(
                    div()
                        .w(relative(f32::from(remaining) / 100.))
                        .h_full()
                        .rounded_full()
                        .bg(theme.primary),
                ),
        )
        .children(resets_in.map(|text| {
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(text)
        }))
}

fn duration_label(minutes: u64) -> String {
    match (minutes / 1440, minutes % 1440 / 60, minutes % 60) {
        (0, 0, minutes) => format!("{minutes}m"),
        (0, hours, 0) => format!("{hours}h"),
        (0, hours, minutes) => format!("{hours}h {minutes}m"),
        (days, 0, 0) => format!("{days}d"),
        (days, hours, _) => format!("{days}d {hours}h"),
    }
}

#[cfg(test)]
mod tests {
    use super::{Limit, LimitGroup, ReadError, inline_status};

    #[test]
    fn warning_uses_known_remaining_quota_inclusively() {
        use super::UsageLimits;
        assert!(UsageLimits::needs_attention(Some(0), 0));
        assert!(!UsageLimits::needs_attention(Some(1), 0));
        assert!(UsageLimits::needs_attention(Some(10), 10));
        assert!(UsageLimits::needs_attention(Some(9), 10));
        assert!(!UsageLimits::needs_attention(Some(11), 10));
        assert!(!UsageLimits::needs_attention(None, 100));
        let empty = Ok(vec![LimitGroup {
            is_main_quota: true,
            name: "Codex".into(),
            windows: vec![],
        }]);
        assert_eq!(inline_status(&empty).progress, None);
    }

    #[test]
    fn inline_status_shows_both_windows_and_uses_the_lower_balance_for_compact_modes() {
        let limits = Ok(vec![LimitGroup {
            is_main_quota: true,
            name: "Codex".into(),
            windows: vec![
                Limit {
                    label: "Primary",
                    used_percent: 0.,
                    duration_minutes: Some(300),
                    resets_at: None,
                },
                Limit {
                    label: "Secondary",
                    used_percent: 75.,
                    duration_minutes: Some(10080),
                    resets_at: None,
                },
            ],
        }]);
        let status = inline_status(&limits);
        assert_eq!(status.text, "5h 100% · 7d 25%");
        assert_eq!(status.badge_text.as_deref(), Some("25%"));
        assert_eq!(status.progress, Some(25));
        assert_eq!(inline_status(&Err(ReadError::Unavailable)).progress, None);
    }

    #[test]
    fn inline_status_ignores_additional_quotas_when_the_primary_quota_is_absent() {
        let limits = Ok(vec![LimitGroup {
            is_main_quota: false,
            name: "Image generation".into(),
            windows: vec![Limit {
                label: "Primary",
                used_percent: 90.,
                duration_minutes: Some(60),
                resets_at: None,
            }],
        }]);
        let status = inline_status(&limits);
        assert!(status.progress.is_none());
        assert!(status.badge_text.is_none());
    }
}
