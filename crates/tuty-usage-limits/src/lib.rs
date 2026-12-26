//! Application contribution for subscription limits.
mod codex;

use gpui_kit::{
    assets::IconName,
    base::StyledExt,
    component::{ActiveTheme, Disableable, Sizable, button::Button, scroll::ScrollableElement},
    *,
};
use std::{
    path::PathBuf,
    time::{Duration, Instant, SystemTime},
};
use tokio::sync::oneshot;
use tuty_extension::{
    BarAction, BarDisplay, BarItem, BarStatus, BarStatusReader, BarWorkspace, Contribution,
    ContributionScope,
};

pub struct UsageLimits;

impl UsageLimits {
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
        read_status: Some(bar_reader),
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

#[derive(Debug, PartialEq, Eq)]
enum ReadError {
    MissingCodex,
    SignIn,
    NoSubscription,
    TimedOut,
    Unavailable,
}

impl ReadError {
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

struct Provider {
    name: &'static str,
    read: fn(oneshot::Sender<ReadResult>),
}

const PROVIDERS: &[Provider] = &[Provider {
    name: "Codex",
    read: codex::read,
}];

const INLINE_REFRESH: Duration = Duration::from_secs(60);

fn start_read(provider: &Provider) -> oneshot::Receiver<ReadResult> {
    let (send, receive) = oneshot::channel();
    let read = provider.read;
    // A failed spawn drops the sender and resolves the receiver with an error.
    let _ = std::thread::Builder::new()
        .name("tuty-usage-limits".into())
        .spawn(move || read(send));
    receive
}

#[derive(Default)]
struct InlineStatus {
    status: BarStatus,
    requested_at: Option<Instant>,
    last_started: u64,
    last_published: u64,
    pending: Option<(u64, Task<()>)>,
}

struct SharedStatus(Entity<InlineStatus>);
impl Global for SharedStatus {}

fn shared_status(cx: &mut App) -> Entity<InlineStatus> {
    if !cx.has_global::<SharedStatus>() {
        let state = cx.new(|_| InlineStatus::default());
        cx.set_global(SharedStatus(state));
    }
    cx.global::<SharedStatus>().0.clone()
}

fn bar_reader() -> Option<BarStatusReader> {
    Some(Box::new(|_, cx| {
        Task::ready(shared_status(cx).update(cx, |state, cx| {
            if state.pending.is_none()
                && state
                    .requested_at
                    .is_none_or(|last| last.elapsed() >= INLINE_REFRESH)
            {
                state.requested_at = Some(Instant::now());
                let request = state.begin_request();
                let receive = start_read(&PROVIDERS[0]);
                let task = cx.spawn(async move |entity, cx| {
                    let result = receive.await.unwrap_or(Err(ReadError::Unavailable));
                    let _ = entity.update(cx, |state, _| state.publish(request, &result));
                });
                state.pending = Some((request, task));
            }
            if state.requested_at.is_some() && state.status.text.is_empty() {
                return BarStatus {
                    text: "Loading Codex limits…".into(),
                    relevant: true,
                    ..BarStatus::default()
                };
            }
            state.status.clone()
        }))
    }))
}

impl InlineStatus {
    fn begin_request(&mut self) -> u64 {
        self.last_started += 1;
        self.last_started
    }

    fn publish_from_panel(&mut self, request: u64, result: &ReadResult) {
        if matches!(
            result,
            Ok(_) | Err(ReadError::SignIn | ReadError::NoSubscription)
        ) {
            self.publish(request, result);
        }
    }

    fn publish(&mut self, request: u64, result: &ReadResult) {
        if request <= self.last_published {
            return;
        }
        // Keep newer inline reads alive when an older panel request finishes first.
        if self
            .pending
            .as_ref()
            .is_some_and(|(pending, _)| *pending <= request)
        {
            self.pending = None;
        }
        self.last_published = request;
        self.requested_at = Some(Instant::now());
        self.status = inline_status(result);
    }
}

fn inline_status(result: &ReadResult) -> BarStatus {
    let mut status = BarStatus {
        relevant: true,
        ..Default::default()
    };
    let Some(group) = result.as_ref().ok().and_then(|groups| {
        groups
            .iter()
            .find(|group| group.is_main_quota && !group.windows.is_empty())
    }) else {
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
            let mut panel = Panel {
                requests: Vec::new(),
                results: Vec::new(),
            };
            panel.refresh(cx);
            panel
        })
        .into_any_element()
}

struct Panel {
    requests: Vec<Option<Task<()>>>,
    results: Vec<Option<ReadResult>>,
}

impl Panel {
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.requests.clear();
        self.results = PROVIDERS.iter().map(|_| None).collect();
        for (index, provider) in PROVIDERS.iter().enumerate() {
            let inline = (index == 0).then(|| {
                let state = shared_status(cx);
                let request = state.update(cx, |state, _| state.begin_request());
                (state, request)
            });
            let receive = start_read(provider);
            self.requests.push(Some(cx.spawn(async move |panel, cx| {
                let result = receive.await.unwrap_or(Err(ReadError::Unavailable));
                let _ = panel.update(cx, |panel, cx| {
                    if let Some((inline, request)) = inline {
                        inline.update(cx, |inline, _| inline.publish_from_panel(request, &result));
                    }
                    panel.results[index] = Some(result);
                    panel.requests[index] = None;
                    cx.notify();
                });
            })));
        }
        cx.notify();
    }
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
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
                            .disabled(self.requests.iter().any(Option::is_some))
                            .on_click(cx.listener(|panel, _, _, cx| panel.refresh(cx))),
                    ),
            )
            .child(
                div()
                    .max_h((window.viewport_size().height - px(112.)).max(px(40.)))
                    .overflow_y_scrollbar()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .children(
                        PROVIDERS.iter().zip(&self.results).map(
                            |(provider, result)| match result {
                                Some(Ok(groups)) if !groups.is_empty() => {
                                    div().flex().flex_col().gap_3().children(groups.iter().map(
                                        |group| {
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_semibold()
                                                        .child(group.name.clone()),
                                                )
                                                .children(
                                                    group
                                                        .windows
                                                        .iter()
                                                        .map(|limit| limit_row(limit, cx)),
                                                )
                                        },
                                    ))
                                }
                                Some(Ok(_)) => div().text_sm().text_color(muted).child(format!(
                                    "{} returned no subscription limits.",
                                    provider.name
                                )),
                                Some(Err(error)) => {
                                    div().text_sm().text_color(muted).child(error.message())
                                }
                                None => div()
                                    .text_sm()
                                    .text_color(muted)
                                    .child(format!("Loading {} limits…", provider.name)),
                            },
                        ),
                    ),
            )
    }
}

fn limit_row(limit: &Limit, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let remaining = limit.remaining();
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
        .aria_label(format!("{label}, {remaining}% left"))
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .flex()
                .justify_between()
                .text_sm()
                .child(label)
                .child(format!("{remaining}% left")),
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
    use super::{InlineStatus, Limit, LimitGroup, ReadError, inline_status};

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

    #[test]
    fn confirmed_auth_changes_clear_the_inline_quota_but_temporary_panel_errors_do_not() {
        let limits = Ok(vec![LimitGroup {
            is_main_quota: true,
            name: "Codex".into(),
            windows: vec![Limit {
                label: "Primary",
                used_percent: 75.,
                duration_minutes: Some(300),
                resets_at: None,
            }],
        }]);
        let mut inline = InlineStatus::default();
        for auth_error in [ReadError::SignIn, ReadError::NoSubscription] {
            let request = inline.begin_request();
            inline.publish(request, &limits);
            let request = inline.begin_request();
            inline.publish_from_panel(request, &Err(ReadError::Unavailable));
            assert_eq!(inline.status.progress, Some(25));
            let request = inline.begin_request();
            inline.publish_from_panel(request, &Err(auth_error));
            assert!(inline.status.progress.is_none());
            assert!(inline.status.badge_text.is_none());
        }
    }

    #[test]
    fn delayed_panel_result_cannot_replace_newer_auth_state_or_extend_its_ttl() {
        let limits = Ok(vec![LimitGroup {
            is_main_quota: true,
            name: "Codex".into(),
            windows: vec![Limit {
                label: "Primary",
                used_percent: 25.,
                duration_minutes: Some(300),
                resets_at: None,
            }],
        }]);
        let mut inline = InlineStatus::default();
        let initial = inline.begin_request();
        inline.publish(initial, &limits);
        let panel = inline.begin_request();
        let newer = inline.begin_request();
        inline.publish(newer, &Err(ReadError::SignIn));
        let requested_at = inline.requested_at;
        inline.publish_from_panel(panel, &limits);
        assert!(inline.status.badge_text.is_none());
        assert_eq!(inline.status.detail, ReadError::SignIn.message());
        assert_eq!(inline.requested_at, requested_at);
    }
}
