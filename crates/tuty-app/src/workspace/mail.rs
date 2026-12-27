//! Present the workspace mailbox without sending input to a terminal.
use super::{Builtin, LayoutAction, WorkspaceView};
use gpui_kit::{
    component::{
        ActiveTheme, Disableable, WindowExt,
        button::{Button, ButtonVariants},
        input::{Textarea, TextareaState},
    },
    prelude::FluentBuilder,
    *,
};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};
use tuty_client::{Client, RemoteError};
use tuty_protocol::{
    ErrorCode, Message, MessageBatch, MessageTarget, Request, Response, SessionId, Status,
};

const MESSAGE_LIMIT: usize = 64 * 1024;

struct Inbox {
    host: WeakEntity<WorkspaceView>,
    _subscription: Subscription,
    batch: MessageBatch,
    live: HashSet<SessionId>,
    refresh_pending: bool,
}

fn queued_time(seconds: u64) -> String {
    format!(
        "{:02}:{:02}:{:02} UTC",
        seconds / 3600 % 24,
        seconds / 60 % 60,
        seconds % 60
    )
}

struct Compose {
    body: Entity<TextareaState>,
    _subscription: Subscription,
    recipients: Vec<(SessionId, String)>,
    recipient: Option<SessionId>,
    reply_to: Option<SessionId>,
}

enum Content {
    Compose(Compose),
    Inbox(Inbox),
}

struct Mailbox {
    socket: PathBuf,
    owner: SessionId,
    labels: HashMap<SessionId, String>,
    content: Content,
    busy: bool,
    notice: Option<(String, bool)>,
}

impl WorkspaceView {
    pub(super) fn mail_session(&self) -> Option<SessionId> {
        self.layout
            .as_ref()?
            .surface(self.presented_focus()?)?
            .session
    }

    fn mail_labels(&self, layout: &tuty_protocol::Layout, cx: &App) -> HashMap<SessionId, String> {
        let mut labels = HashMap::new();
        for workspace in &layout.tree.workspaces {
            let project = self.effective_workspace_name(workspace);
            for tab in workspace.tabs() {
                let title = self.tab_title(tab, cx);
                for surface in tab.surfaces() {
                    if let Some(session) =
                        layout.surface(surface).and_then(|surface| surface.session)
                    {
                        let pane = if tab.right.is_none() {
                            ""
                        } else if surface == tab.left {
                            " · Primary pane"
                        } else {
                            " · Split pane"
                        };
                        labels.insert(session, format!("{project} / {title}{pane}"));
                    }
                }
            }
        }
        labels
    }

    pub(super) fn open_mail(
        &mut self,
        command: Builtin,
        owner: SessionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_mail_to(command, owner, None, window, cx);
    }

    fn open_mail_to(
        &mut self,
        command: Builtin,
        owner: SessionId,
        reply_to: Option<SessionId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.connected || window.has_active_dialog(cx) {
            return;
        }
        let Some(layout) = &self.layout else {
            return;
        };
        if !layout
            .surfaces
            .iter()
            .any(|surface| surface.session == Some(owner))
        {
            self.message = "This terminal session is no longer available.".into();
            self.restore_focus(window, cx);
            cx.notify();
            return;
        }
        command.record(cx);
        let labels = self.mail_labels(layout, cx);
        let sending = command == Builtin::SendMessage;
        let input = sending.then(|| {
            cx.new(|cx| {
                TextareaState::new(window, cx)
                    .placeholder("Message")
                    .auto_grow(3, 5)
            })
        });
        let host = cx.entity();
        let mut revisions = (layout.tree.revision, layout.activity_revision);
        let panel = cx.new(|cx: &mut Context<Mailbox>| {
            let content = match &input {
                Some(body) => Content::Compose(Compose {
                    body: body.clone(),
                    _subscription: cx.observe(body, |_, _, cx| cx.notify()),
                    recipients: Vec::new(),
                    recipient: None,
                    reply_to,
                }),
                None => Content::Inbox(Inbox {
                    host: host.downgrade(),
                    batch: MessageBatch::default(),
                    live: HashSet::new(),
                    refresh_pending: false,
                    _subscription: cx.observe_in(&host, window, move |panel, host, window, cx| {
                        let view = host.read(cx);
                        let Some(layout) = &view.layout else { return };
                        let next = (layout.tree.revision, layout.activity_revision);
                        if next != revisions {
                            if revisions.0 != next.0 {
                                panel.labels = view.mail_labels(layout, cx);
                            }
                            revisions = next;
                            if panel.busy {
                                if let Content::Inbox(inbox) = &mut panel.content {
                                    inbox.refresh_pending = true;
                                }
                            } else {
                                panel.refresh(window, cx);
                            }
                        }
                    }),
                }),
            };
            Mailbox {
                socket: self.socket.clone(),
                owner,
                labels,
                content,
                busy: false,
                notice: None,
            }
        });
        let handle = panel.clone();
        let host = cx.weak_entity();
        window.open_dialog(cx, move |dialog, window, _| {
            let host = host.clone();
            let width = (window.viewport_size().width - px(36.)).clamp(px(240.), px(570.));
            dialog
                .title(if reply_to.is_some() {
                    "Reply"
                } else if sending {
                    "Send Message"
                } else {
                    "Open Inbox"
                })
                .width(width)
                .centered()
                .overlay_closable(false)
                .child(handle.clone())
                .on_close(move |_, window, cx| {
                    let host = host.clone();
                    window.defer(cx, move |window, cx| {
                        if !window.has_active_dialog(cx) {
                            let _ = host.update(cx, |view, cx| view.restore_focus(window, cx));
                        }
                    });
                })
        });
        if let Some(input) = input {
            cx.focus_view(&input, window);
        }
        panel.update(cx, |panel, cx| panel.refresh(window, cx));
    }
}

impl Mailbox {
    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let request = match self.content {
            Content::Compose(_) => Request::List,
            Content::Inbox(_) => Request::ReadMessages {
                id: self.owner,
                acknowledge: false,
                all: false,
            },
        };
        self.exchange(request, window, cx);
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Content::Compose(compose) = &self.content else {
            return;
        };
        let Some(to) = compose.recipient else { return };
        let input = compose.body.read(cx);
        let body = input.value().to_string();
        if input.is_composing() || body.trim().is_empty() || body.len() > MESSAGE_LIMIT {
            return;
        }
        self.exchange(
            Request::SendMessage {
                from: Some(self.owner),
                target: MessageTarget::Sessions { ids: vec![to] },
                body,
            },
            window,
            cx,
        );
    }

    fn exchange(&mut self, request: Request, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.notice = None;
        let sent_body = match &request {
            Request::SendMessage { body, .. } => Some(body.clone()),
            _ => None,
        };
        let socket = self.socket.clone();
        cx.spawn_in(window, async move |panel, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut client = Client::connect(&socket)?;
                    let response = client.request(request)?;
                    let live = if matches!(response, Response::Messages(_)) {
                        let Response::Sessions(sessions) = client.request(Request::List)? else {
                            anyhow::bail!("Expected live sessions");
                        };
                        Some(
                            sessions
                                .into_iter()
                                .filter(|s| s.status == Status::Running)
                                .map(|s| s.id)
                                .collect(),
                        )
                    } else {
                        None
                    };
                    Ok::<_, anyhow::Error>((response, live))
                })
                .await;
            let _ = panel.update_in(cx, |panel, window, cx| {
                panel.busy = false;
                match result {
                    Ok((response, live)) => {
                        if let (Content::Inbox(inbox), Some(live)) = (&mut panel.content, live) {
                            inbox.live = live;
                        }
                        panel.apply_reply(response, sent_body.as_deref(), window, cx);
                    }
                    Err(error) => {
                        let message = if sent_body.is_some()
                            && error.downcast_ref::<RemoteError>().is_none()
                        {
                            format!("Could not confirm queueing. {error:#}")
                        } else {
                            format!("{error:#}")
                        };
                        if let Content::Inbox(inbox) = &mut panel.content {
                            inbox.batch = MessageBatch::default();
                        }
                        panel.notice = Some((message, true));
                    }
                }
                if !panel.busy
                    && let Content::Inbox(inbox) = &mut panel.content
                    && std::mem::take(&mut inbox.refresh_pending)
                {
                    panel.refresh(window, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn apply_reply(
        &mut self,
        response: Response,
        sent_body: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match (&mut self.content, response) {
            (Content::Compose(compose), Response::Sessions(sessions)) => {
                compose.recipients = sessions
                    .into_iter()
                    .filter(|session| session.id != self.owner && session.status == Status::Running)
                    .filter(|session| compose.reply_to.is_none_or(|id| id == session.id))
                    .map(|session| {
                        let label = self.labels.get(&session.id).cloned().unwrap_or_else(|| {
                            if session.title.is_empty() {
                                session.cwd.display().to_string()
                            } else {
                                session.title
                            }
                        });
                        (session.id, label)
                    })
                    .collect();
                compose
                    .recipients
                    .sort_by(|left, right| left.1.cmp(&right.1).then(left.0.cmp(&right.0)));
                compose.recipient = match compose.recipients.as_slice() {
                    [(id, _)] => Some(*id),
                    _ => None,
                };
            }
            (Content::Compose(compose), Response::MessageDelivery(delivery)) => {
                if let Some((_, error)) = delivery.rejected.first() {
                    let reason = match error {
                        ErrorCode::Exited
                        | ErrorCode::UnknownSession
                        | ErrorCode::SessionUnavailable => {
                            compose.recipient = None;
                            "Recipient is no longer available.".into()
                        }
                        ErrorCode::QueueFull => "Recipient’s inbox is full.".into(),
                        _ => format!("Message rejected: {error:?}"),
                    };
                    self.notice = Some((reason, true));
                } else if delivery.queued.as_slice() != compose.recipient.as_slice()
                    || delivery.queued.is_empty()
                {
                    self.notice = Some(("Could not confirm queueing.".into(), true));
                } else {
                    compose.body.update(cx, |body, cx| {
                        if !body.is_composing()
                            && sent_body.is_some_and(|sent| body.value().as_ref() == sent)
                        {
                            body.set_value("", window, cx);
                        }
                    });
                    self.notice = Some(("Message queued.".into(), false));
                }
            }
            (Content::Inbox(inbox), Response::Messages(batch)) => {
                inbox.batch = batch;
            }
            (Content::Inbox(inbox), Response::AcknowledgedMessages(ids)) => {
                inbox
                    .batch
                    .messages
                    .retain(|message| !ids.contains(&message.id));
                inbox.refresh_pending = false;
                self.refresh(window, cx);
            }
            _ => self.notice = Some(("Unexpected mailbox response.".into(), true)),
        }
    }

    fn compose(&self, compose: &Compose, cx: &Context<Self>) -> AnyElement {
        let input = compose.body.read(cx);
        let body = input.value();
        let ready = compose.recipient.is_some()
            && !input.is_composing()
            && !body.trim().is_empty()
            && body.len() <= MESSAGE_LIMIT;
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_sm().child("Recipient"))
            .child(
                div()
                    .id("mail-recipients")
                    .flex()
                    .flex_col()
                    .gap_1()
                    .max_h(px(150.))
                    .overflow_y_scroll()
                    .children(compose.recipients.iter().map(|(id, label)| {
                        let id = *id;
                        let selected = compose.recipient == Some(id);
                        let label = format!("{} · {label}", &id.to_string()[..8]);
                        Button::new(format!("mail-to-{id}"))
                            .label(label)
                            .when(selected, |button| button.primary())
                            .when(!selected, |button| button.ghost())
                            .disabled(self.busy)
                            .on_click(cx.listener(move |panel, _, _, cx| {
                                if let Content::Compose(compose) = &mut panel.content {
                                    compose.recipient = Some(id);
                                    cx.notify();
                                }
                            }))
                    }))
                    .children((compose.recipients.is_empty() && !self.busy).then(|| {
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(if compose.reply_to.is_some() {
                                "Sender is no longer available."
                            } else {
                                "No other live terminals."
                            })
                    })),
            )
            .children(compose.recipient.map(|id| {
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(id.to_string())
            }))
            .child(Textarea::new(&compose.body))
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(
                        "Queued means the message entered the inbox. Processing is unconfirmed.",
                    ),
            )
            .children((body.len() > MESSAGE_LIMIT).then(|| {
                div()
                    .text_sm()
                    .text_color(cx.theme().danger)
                    .child("A message can contain up to 64 KiB.")
            }))
            .child(
                div().flex().justify_end().child(
                    Button::new("mail-send")
                        .label("Send")
                        .primary()
                        .disabled(!ready || self.busy)
                        .on_click(cx.listener(|panel, _, window, cx| panel.send(window, cx))),
                ),
            )
            .into_any_element()
    }

    fn sender_action(
        &mut self,
        from: SessionId,
        reply: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Content::Inbox(inbox) = &self.content else {
            return;
        };
        let owner = self.owner;
        let _ = inbox.host.update(cx, |view, cx| {
            if reply {
                window.close_dialog(cx);
                view.open_mail_to(Builtin::SendMessage, owner, Some(from), window, cx);
            } else if let Some(surface) = view.layout.as_ref().and_then(|layout| {
                layout
                    .tree
                    .workspaces
                    .iter()
                    .flat_map(|workspace| workspace.tabs())
                    .flat_map(|tab| tab.surfaces())
                    .find(|id| layout.surface(*id).is_some_and(|s| s.session == Some(from)))
            }) {
                window.close_dialog(cx);
                view.navigate(Request::Layout(LayoutAction::Focus { surface }), window, cx);
            } else {
                self.notice = Some(("Sender is no longer in a tab.".into(), true));
            }
        });
        cx.notify();
    }

    fn message_row(
        &self,
        inbox: &Inbox,
        message: &Message,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let id = message.id;
        let body = message.body.clone();
        let sender = message.from.filter(|id| inbox.live.contains(id));
        let from = match message.from {
            None => "Outside Tuty".into(),
            Some(id) if sender.is_none() => format!("Unavailable · {id}"),
            Some(id) => self.labels.get(&id).map_or_else(
                || id.to_string(),
                |label| format!("{label} · {}", &id.to_string()[..8]),
            ),
        };
        let time = inbox
            .batch
            .queued_at
            .get(&id)
            .copied()
            .map(queued_time)
            .unwrap_or_else(|| "Time unknown".into());
        div()
            .id(format!("mail-message-{id}"))
            .test_support()
            .role(Role::Group)
            .aria_label(format!("{from} · {time}"))
            .flex()
            .flex_col()
            .gap_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .pb_2()
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().truncate().child(from))
                    .child(div().flex_shrink_0().child(time)),
            )
            .child(div().text_sm().child(message.body.clone()))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .flex_wrap()
                    .children(
                        sender
                            .filter(|from| self.labels.contains_key(from))
                            .map(|from| {
                                Button::new(format!("mail-jump-{id}"))
                                    .label("Go to sender")
                                    .ghost()
                                    .disabled(self.busy)
                                    .on_click(cx.listener(move |panel, _, window, cx| {
                                        panel.sender_action(from, false, window, cx)
                                    }))
                            }),
                    )
                    .children(sender.filter(|from| *from != self.owner).map(|from| {
                        Button::new(format!("mail-reply-{id}"))
                            .label("Reply")
                            .ghost()
                            .disabled(self.busy)
                            .on_click(cx.listener(move |panel, _, window, cx| {
                                panel.sender_action(from, true, window, cx)
                            }))
                    }))
                    .child(
                        Button::new(format!("mail-copy-{id}"))
                            .label("Copy")
                            .ghost()
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(body.clone()))
                            }),
                    )
                    .child(
                        Button::new(format!("mail-ack-{id}"))
                            .label("Acknowledge")
                            .ghost()
                            .disabled(self.busy)
                            .on_click(cx.listener(move |panel, _, window, cx| {
                                panel.exchange(
                                    Request::AcknowledgeMessages {
                                        id: panel.owner,
                                        messages: vec![id],
                                    },
                                    window,
                                    cx,
                                );
                            })),
                    ),
            )
    }

    fn inbox(&self, inbox: &Inbox, cx: &Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .id("mail-inbox")
                    .flex()
                    .flex_col()
                    .gap_3()
                    .max_h(px(280.))
                    .overflow_y_scroll()
                    .children(inbox.batch.messages.iter().map(|message| self.message_row(inbox, message, cx)))
                    .children((inbox.batch.messages.is_empty() && !self.busy && self.notice.is_none()).then(|| {
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child("No pending messages.")
                    })),
            )
            .children((inbox.batch.remaining > 0).then(|| {
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(format!("{} more pending", inbox.batch.remaining))
            }))
            .child(div().text_sm().text_color(cx.theme().muted_foreground)
                .child("Acknowledging removes mail from the queue. It does not confirm processing."))
            .child(
                div().flex().justify_end().child(
                    Button::new("mail-refresh")
                        .label("Refresh")
                        .disabled(self.busy)
                        .on_click(cx.listener(|panel, _, window, cx| panel.refresh(window, cx))),
                ),
            )
            .into_any_element()
    }
}

impl Render for Mailbox {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match &self.content {
            Content::Compose(compose) => self.compose(compose, cx),
            Content::Inbox(inbox) => self.inbox(inbox, cx),
        };
        div()
            .id("mailbox-dialog")
            .test_support()
            .role(Role::Group)
            .aria_label(if matches!(self.content, Content::Compose(_)) {
                "Compose message"
            } else {
                "Pending messages"
            })
            .flex()
            .flex_col()
            .gap_2()
            .child(content)
            .children(self.notice.as_ref().map(|(message, error)| {
                div()
                    .id("mail-notice")
                    .test_support()
                    .role(Role::Status)
                    .aria_label(message.clone())
                    .text_sm()
                    .text_color(if *error {
                        cx.theme().danger
                    } else {
                        cx.theme().muted_foreground
                    })
                    .child(message.clone())
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::{Compose, Content, Mailbox};
    use gpui_kit::{
        AppContext, Context, TestAppContext, base::Root, component::input::TextareaState,
    };
    use std::{collections::HashMap, path::PathBuf};
    use tuty_protocol::{MessageDelivery, MessageId, Response, SessionId};

    #[test]
    fn queue_time_uses_the_server_clock_in_utc() {
        assert_eq!(super::queued_time(86_399), "23:59:59 UTC");
        assert_eq!(super::queued_time(86_400), "00:00:00 UTC");
    }

    #[gpui_kit::test]
    fn sent_response_preserves_a_new_draft(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let recipient = SessionId::new();
        let mut panel = None;
        let window = cx.add_window(|window, cx| {
            let body = cx.new(|cx| TextareaState::new(window, cx).default_value("outgoing"));
            let mailbox = cx.new(|cx: &mut Context<Mailbox>| Mailbox {
                socket: PathBuf::new(),
                owner: SessionId::new(),
                labels: HashMap::new(),
                content: Content::Compose(Compose {
                    _subscription: cx.observe(&body, |_, _, cx| cx.notify()),
                    body,
                    recipients: Vec::new(),
                    recipient: Some(recipient),
                    reply_to: None,
                }),
                busy: false,
                notice: None,
            });
            panel = Some(mailbox.clone());
            Root::new(mailbox, window, cx)
        });
        let panel = panel.unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            let accepted = || {
                Response::MessageDelivery(MessageDelivery {
                    id: MessageId::new(),
                    queued: vec![recipient],
                    rejected: Vec::new(),
                })
            };
            panel.update(cx, |panel, cx| {
                let Content::Compose(compose) = &panel.content else {
                    unreachable!("fixture is a composer");
                };
                let body = compose.body.clone();
                body.update(cx, |body, cx| {
                    body.set_value("outgoing\nnext draft", window, cx)
                });

                panel.apply_reply(
                    Response::MessageDelivery(MessageDelivery {
                        id: MessageId::new(),
                        queued: vec![SessionId::new()],
                        rejected: Vec::new(),
                    }),
                    Some("outgoing\nnext draft"),
                    window,
                    cx,
                );
                assert!(matches!(panel.notice, Some((_, true))));
                assert_eq!(body.read(cx).value().as_ref(), "outgoing\nnext draft");

                panel.apply_reply(accepted(), Some("outgoing"), window, cx);
                assert_eq!(body.read(cx).value().as_ref(), "outgoing\nnext draft");

                panel.apply_reply(accepted(), Some("outgoing\nnext draft"), window, cx);
                assert!(body.read(cx).value().is_empty());
            });
        })
        .unwrap();
    }
}
