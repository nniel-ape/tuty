//! Application-wide subscription limit requests and cache.
use super::{LimitGroup, ReadError, ReadResult, codex, inline_status, primary_quota};
use gpui_kit::*;
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::oneshot;
use tuty_extension::BarStatus;

const REFRESH: Duration = Duration::from_secs(60);
const RETRIES: [Duration; 5] = [
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(16),
    Duration::from_secs(32),
];
const MAX_QUOTA_AGE: Duration = Duration::from_secs(210);

#[derive(Default)]
pub(super) struct Cache {
    result: Option<ReadResult>,
    failure: Option<ReadError>,
    next_read: Option<Instant>,
    retry_step: usize,
    valid_until: Option<Instant>,
    earliest_reset: Option<SystemTime>,
}

impl Cache {
    fn publish(&mut self, result: ReadResult, now: Instant) {
        if let Err(error) = result
            && error.is_transient()
        {
            self.failure = Some(error);
            let delay = if let Some(delay) = RETRIES.get(self.retry_step) {
                self.retry_step += 1;
                *delay
            } else {
                self.retry_step = 0;
                self.clear_quota();
                REFRESH
            };
            if self.result.as_ref().and_then(primary_quota).is_none() {
                self.clear_quota();
            }
            self.next_read = Some(now + delay);
            return;
        }

        self.failure = None;
        self.retry_step = 0;
        self.next_read = Some(now + REFRESH);
        self.earliest_reset = result.as_ref().ok().and_then(|groups| {
            groups
                .iter()
                .flat_map(|group| &group.windows)
                .filter_map(|limit| limit.resets_at)
                .min()
        });
        self.valid_until = result
            .as_ref()
            .ok()
            .filter(|groups| !groups.is_empty())
            .map(|_| now + MAX_QUOTA_AGE);
        self.result = Some(result);
    }

    fn clear_quota(&mut self) {
        self.result = None;
        self.valid_until = None;
        self.earliest_reset = None;
    }

    fn expiry(&self, now: Instant, wall_now: SystemTime) -> Option<Instant> {
        self.valid_until.map(|valid_until| {
            self.earliest_reset
                .and_then(|reset| {
                    now.checked_add(reset.duration_since(wall_now).unwrap_or_default())
                })
                .map_or(valid_until, |reset| valid_until.min(reset))
        })
    }

    fn expire(&mut self, now: Instant, wall_now: SystemTime) -> Option<Instant> {
        let expiry = self.expiry(now, wall_now)?;
        if now >= expiry {
            self.clear_quota();
            None
        } else {
            Some(expiry)
        }
    }

    pub(super) fn can_refresh(&self, now: Instant) -> bool {
        self.failure.is_none() || self.next_read.is_none_or(|due| now >= due)
    }

    pub(super) fn groups(&self) -> &[LimitGroup] {
        self.result
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .map_or(&[], Vec::as_slice)
    }

    pub(super) fn stale(&self) -> bool {
        self.failure.is_some() && !self.groups().is_empty()
    }

    fn status(&self, pending: bool) -> BarStatus {
        if let Some(result) = &self.result {
            let mut status = inline_status(result);
            if let Some(error) = self.failure {
                status.text.insert(0, '~');
                if let Some(badge) = &mut status.badge_text {
                    badge.insert(0, '~');
                }
                status.detail = format!("Stale · {} · {}", status.detail, error.message());
            }
            status
        } else if let Some(error) = self.failure {
            inline_status(&Err(error))
        } else {
            let (text, detail) = if pending {
                ("Loading Codex limits…", "")
            } else if self.next_read.is_some() {
                (
                    "Codex limits expired",
                    "Codex limits expired. Select Refresh for current limits.",
                )
            } else {
                (
                    "Refresh Codex limits",
                    "Select Refresh to load Codex limits.",
                )
            };
            BarStatus {
                text: text.into(),
                detail: detail.into(),
                relevant: true,
                ..BarStatus::default()
            }
        }
    }
}

struct Read {
    cancel: oneshot::Sender<()>,
    result: oneshot::Receiver<Option<ReadResult>>,
}

struct Provider(Box<dyn Fn() -> Read>);

impl Default for Provider {
    fn default() -> Self {
        Self(Box::new(|| {
            let (cancel, cancelled) = oneshot::channel();
            let (send, result) = oneshot::channel();
            let _ = std::thread::Builder::new()
                .name("tuty-usage-limits".into())
                .spawn(move || {
                    let _ = send.send(codex::read(cancelled));
                });
            Read { cancel, result }
        }))
    }
}

struct Pending {
    cancel: Option<oneshot::Sender<()>>,
    _task: Task<()>,
}

#[derive(Default)]
pub(super) struct Service {
    pub(super) cache: Cache,
    provider: Provider,
    inline: usize,
    panels: usize,
    disabled: bool,
    refresh_after_cancel: bool,
    pending: Option<Pending>,
    wake: Option<Task<()>>,
}

struct Shared(Entity<Service>);
impl Global for Shared {}

pub(super) fn set_enabled(enabled: bool, cx: &mut App) {
    if let Some(service) = cx.try_global::<Shared>().map(|shared| shared.0.clone()) {
        service.update(cx, |state, cx| {
            let disabled = !enabled;
            if state.disabled != disabled {
                state.disabled = disabled;
                state.drive(cx);
            }
        });
    }
}

#[derive(Clone, Copy)]
pub(super) enum Consumer {
    Inline,
    Panel,
}

pub(super) fn subscribe<T: 'static>(consumer: Consumer, cx: &mut Context<T>) -> Entity<Service> {
    if !cx.has_global::<Shared>() {
        let entity = cx.new(|_| Service::default());
        cx.set_global(Shared(entity));
    }
    let service = cx.global::<Shared>().0.clone();
    cx.on_release({
        let service = service.downgrade();
        move |_, cx| {
            if let Some(service) = service.upgrade() {
                service.update(cx, |state, cx| {
                    match consumer {
                        Consumer::Inline => state.inline -= 1,
                        Consumer::Panel => {
                            state.panels -= 1;
                            if state.panels == 0 {
                                state.refresh_after_cancel = false;
                            }
                        }
                    }
                    state.drive(cx);
                });
            }
        }
    })
    .detach();
    service.update(cx, |state, cx| match consumer {
        Consumer::Inline => {
            state.inline += 1;
            state.drive(cx);
        }
        Consumer::Panel => {
            state.panels += 1;
            state.refresh(cx);
        }
    });
    service
}

impl Service {
    pub(super) fn status(&self) -> BarStatus {
        self.cache.status(self.busy())
    }

    pub(super) fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn refresh(&mut self, cx: &mut Context<Self>) {
        if !self.disabled && self.cache.can_refresh(Instant::now()) {
            match &self.pending {
                None => self.start(cx),
                Some(request) if request.cancel.is_none() => self.refresh_after_cancel = true,
                Some(_) => {}
            }
        }
        self.drive(cx);
    }

    fn drive(&mut self, cx: &mut Context<Self>) {
        self.wake = None;
        if self.disabled || (self.inline == 0 && self.panels == 0) {
            self.refresh_after_cancel = false;
            if let Some(request) = &mut self.pending {
                // Keep the slot occupied until Codex acknowledges that it reaped the child.
                request.cancel.take();
            }
            return;
        }

        let now = Instant::now();
        let expiry = self.cache.expire(now, SystemTime::now());
        let due = self.cache.next_read.is_none_or(|at| now >= at);
        if self.pending.is_none()
            && ((self.inline > 0 && due)
                || (self.refresh_after_cancel && self.cache.can_refresh(now)))
        {
            self.start(cx);
        }

        let refresh_at = self
            .cache
            .next_read
            .filter(|at| now < *at && (self.inline > 0 || self.cache.failure.is_some()));
        if let Some(at) = expiry.into_iter().chain(refresh_at).min() {
            let timer = cx
                .background_executor()
                .timer(at.saturating_duration_since(Instant::now()));
            self.wake = Some(cx.spawn(async move |entity, cx| {
                timer.await;
                let _ = entity.update(cx, |state, cx| state.drive(cx));
            }));
        }
        cx.notify();
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        self.refresh_after_cancel = false;
        let Read { cancel, result } = (self.provider.0)();
        self.pending = Some(Pending {
            cancel: Some(cancel),
            _task: cx.spawn(async move |entity, cx| {
                let result = result.await.unwrap_or(Some(Err(ReadError::Unavailable)));
                let _ = entity.update(cx, |state, cx| {
                    let was_active = state
                        .pending
                        .take()
                        .is_some_and(|request| request.cancel.is_some());
                    if was_active && let Some(result) = result {
                        state.cache.publish(result, Instant::now());
                    }
                    state.drive(cx);
                });
            }),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Cache, Consumer, MAX_QUOTA_AGE, Provider, REFRESH, RETRIES, Read, Service, Shared,
        inline_status, set_enabled, subscribe,
    };
    use crate::{Limit, LimitGroup, ReadError, ReadResult};
    use gpui_kit::{AppContext, TestAppContext};
    use std::{
        cell::RefCell,
        collections::VecDeque,
        rc::Rc,
        time::{Duration, Instant, SystemTime},
    };
    use tokio::sync::oneshot;

    fn quota(reset: Option<SystemTime>) -> ReadResult {
        Ok(vec![LimitGroup {
            is_main_quota: true,
            name: "Codex".into(),
            windows: vec![Limit {
                label: "Primary",
                used_percent: 25.,
                duration_minutes: Some(300),
                resets_at: reset,
            }],
        }])
    }

    #[test]
    fn backoff_uses_five_cooldowns_then_waits_a_minute() {
        let start = Instant::now();
        let mut cache = Cache::default();
        cache.publish(quota(None), start);
        let mut now = start + REFRESH;
        for (index, seconds) in [2, 4, 8, 16, 32, 60, 2].into_iter().enumerate() {
            cache.publish(Err(ReadError::Unavailable), now);
            let stale = index < RETRIES.len();
            assert_eq!(cache.stale(), stale);
            assert_eq!(cache.status(false).progress, stale.then_some(75));
            assert_eq!(
                cache.status(false).badge_text.as_deref(),
                stale.then_some("~75%")
            );
            assert_eq!(cache.groups().is_empty(), !stale);
            let next = now + Duration::from_secs(seconds);
            assert_eq!(cache.next_read, Some(next));
            assert!(!cache.can_refresh(next - Duration::from_millis(1)));
            assert!(cache.can_refresh(next));
            now = next;
        }
        cache.publish(quota(None), now);
        assert!(cache.can_refresh(now));
        assert_eq!(cache.status(false).progress, Some(75));
        assert_eq!(cache.next_read, Some(now + REFRESH));
        cache.publish(Err(ReadError::TimedOut), now + REFRESH);
        assert_eq!(cache.next_read, Some(now + REFRESH + RETRIES[0]));
    }

    #[test]
    fn terminal_results_remove_cached_quota_and_reset_backoff() {
        let now = Instant::now();
        let Ok(mut image_only) = quota(None) else {
            unreachable!()
        };
        image_only[0].is_main_quota = false;
        for result in [
            Err(ReadError::SignIn),
            Err(ReadError::NoSubscription),
            Err(ReadError::MissingCodex),
            Ok(Vec::new()),
            Ok(image_only),
        ] {
            let mut cache = Cache::default();
            cache.publish(quota(None), now);
            cache.publish(Err(ReadError::Unavailable), now);
            let expected = inline_status(&result);
            cache.publish(result, now);
            assert_eq!(cache.status(false), expected);
            assert!(!cache.stale());
            assert!(cache.can_refresh(now));
            assert_eq!(cache.next_read, Some(now + REFRESH));
            cache.publish(Err(ReadError::TimedOut), now + REFRESH);
            assert_eq!(cache.next_read, Some(now + REFRESH + RETRIES[0]));
            assert!(cache.groups().is_empty());
        }
    }

    #[test]
    fn cache_expiry_clears_displayed_quota_with_or_without_a_failure() {
        let now = Instant::now();
        let wall = SystemTime::UNIX_EPOCH;
        for reset_after in [None, Some(Duration::from_secs(90))] {
            for transient in [false, true] {
                let mut cache = Cache::default();
                let reset = reset_after.map(|after| wall + after);
                cache.publish(quota(reset), now);
                let age = reset_after.unwrap_or(MAX_QUOTA_AGE);
                if transient {
                    cache.publish(Err(ReadError::TimedOut), now + REFRESH);
                }
                let boundary = now + age;
                let before = age - Duration::from_millis(1);
                assert_eq!(cache.expire(now + before, wall + before), Some(boundary));
                assert_eq!(cache.status(false).progress, Some(75));
                assert_eq!(cache.expire(boundary, wall + age), None);
                assert!(cache.groups().is_empty());
                assert!(cache.status(false).progress.is_none());
                assert!(cache.status(false).badge_text.is_none());
                if transient {
                    assert_eq!(cache.status(false).detail, ReadError::TimedOut.message());
                } else {
                    assert_eq!(cache.status(false).text, "Codex limits expired");
                    assert_eq!(cache.status(true).text, "Loading Codex limits…");
                }
            }
        }
    }

    struct HeldRead {
        cancelled: oneshot::Receiver<()>,
        finish: oneshot::Sender<Option<ReadResult>>,
    }

    fn check_shared_reads(cx: &mut TestAppContext, first: Consumer) {
        let started = Rc::new(RefCell::new(VecDeque::new()));
        cx.update(|cx| {
            let started = started.clone();
            let service = cx.new(|_| Service {
                provider: Provider(Box::new(move || {
                    let (cancel, cancelled) = oneshot::channel();
                    let (finish, result) = oneshot::channel();
                    started
                        .borrow_mut()
                        .push_back(HeldRead { cancelled, finish });
                    Read { cancel, result }
                })),
                ..Service::default()
            });
            cx.set_global(Shared(service));
        });

        let first_view = cx.new(|cx| subscribe(first, cx));
        let other_kind = match first {
            Consumer::Inline => Consumer::Panel,
            Consumer::Panel => Consumer::Inline,
        };
        let other_view = cx.new(|cx| subscribe(other_kind, cx));
        let second_bar = cx.new(|cx| subscribe(Consumer::Inline, cx));
        let second_panel = cx.new(|cx| subscribe(Consumer::Panel, cx));
        let service = cx.read_entity(&first_view, |service, _| service.clone());
        for view in [&other_view, &second_bar, &second_panel] {
            assert_eq!(cx.read_entity(view, |service, _| service.clone()), service);
        }
        let mut initial = started.borrow_mut().pop_front().unwrap();
        cx.update_entity(&service, |service, cx| service.refresh(cx));
        assert!(started.borrow().is_empty());

        // The second inline bar remains subscribed after the other views disappear.
        cx.update(|_| drop((first_view, other_view, second_panel)));
        assert_eq!(
            initial.cancelled.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        );
        assert!(initial.finish.send(Some(quota(None))).is_ok());
        cx.run_until_parked();
        assert_eq!(
            cx.read_entity(&service, |service, _| service.status().progress),
            Some(75)
        );

        cx.update_entity(&service, |service, cx| service.refresh(cx));
        let mut cancelled = started.borrow_mut().pop_front().unwrap();
        cx.update(|_| drop(second_bar));
        assert_eq!(
            cancelled.cancelled.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        );

        let replacement_view = cx.new(|cx| subscribe(Consumer::Panel, cx));
        assert!(
            started.borrow().is_empty(),
            "the cancelled request has not been reaped"
        );
        assert!(cancelled.finish.send(None).is_ok());
        cx.run_until_parked();
        let replacement = started.borrow_mut().pop_front().unwrap();
        let Ok(mut fresh) = quota(None) else {
            unreachable!()
        };
        fresh[0].windows[0].used_percent = 95.;
        assert!(replacement.finish.send(Some(Ok(fresh))).is_ok());
        cx.run_until_parked();
        assert_eq!(
            cx.read_entity(&service, |service, _| service.status().progress),
            Some(5)
        );
        assert!(started.borrow().is_empty());

        let last_panel = cx.new(|cx| subscribe(Consumer::Panel, cx));
        let mut disabled = started.borrow_mut().pop_front().unwrap();
        cx.update(|_| drop(replacement_view));
        assert_eq!(
            disabled.cancelled.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        );
        cx.update(|cx| set_enabled(false, cx));
        assert_eq!(
            disabled.cancelled.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        );
        assert!(disabled.finish.send(None).is_ok());
        cx.run_until_parked();
        assert!(started.borrow().is_empty());
        cx.update(|_| drop(last_panel));
    }

    #[gpui_kit::test]
    fn inline_request_is_shared_with_popovers_and_other_bars(cx: &mut TestAppContext) {
        check_shared_reads(cx, Consumer::Inline);
    }

    #[gpui_kit::test]
    fn popover_request_is_shared_with_inline_bars_and_other_popovers(cx: &mut TestAppContext) {
        check_shared_reads(cx, Consumer::Panel);
    }
}
