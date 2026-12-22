//! Present the workspace mailbox without sending input to a terminal.
use super::{Builtin, WorkspaceView};
use gpui_kit::{
    component::{
        ActiveTheme, Disableable, WindowExt,
        button::{Button, ButtonVariants},
        input::{Textarea, TextareaState},
    },
    prelude::FluentBuilder,
    *,
};
use std::{collections::HashMap, path::PathBuf};
use tuty_client::{Client, RemoteError};
use tuty_protocol::{Message, MessageBatch, MessageTarget, Request, Response, SessionId, Status};

const MESSAGE_LIMIT: usize = 64 * 1024;

#[derive(Default)]
struct Inbox {
    messages: Vec<Message>,
    remaining: usize,
}

struct Compose {
    body: Entity<TextareaState>,
    _subscription: Subscription,
    recipients: Vec<(SessionId, String)>,
    recipient: Option<SessionId>,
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

    pub(super) fn open_mail(
        &mut self,
        command: Builtin,
        owner: SessionId,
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
        let sending = command == Builtin::SendMessage;
        let input = sending.then(|| {
            cx.new(|cx| {
                TextareaState::new(window, cx)
                    .placeholder("Message")
                    .auto_grow(3, 5)
            })
        });
        let panel = cx.new(|cx: &mut Context<Mailbox>| {
            let content = match &input {
                Some(body) => Content::Compose(Compose {
                    body: body.clone(),
                    _subscription: cx.observe(body, |_, _, cx| cx.notify()),
                    recipients: Vec::new(),
                    recipient: None,
                }),
                None => Content::Inbox(Inbox::default()),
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
                .title(if sending {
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
                    client.request(request)
                })
                .await;
            let _ = panel.update_in(cx, |panel, window, cx| {
                panel.busy = false;
                match result {
                    Ok(response) => panel.apply_reply(response, sent_body.as_deref(), window, cx),
                    Err(error) => {
                        let message = if sent_body.is_some()
                            && error.downcast_ref::<RemoteError>().is_none()
                        {
                            format!("Could not confirm delivery. {error:#}")
                        } else {
                            format!("{error:#}")
                        };
                        panel.notice = Some((message, true));
                    }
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
                if compose.recipients.len() == 1 {
                    compose.recipient = Some(compose.recipients[0].0);
                }
            }
            (Content::Compose(compose), Response::MessageDelivery(delivery)) => {
                if let Some((_, error)) = delivery.rejected.first() {
                    self.notice =
                        Some((format!("Recipient rejected the message: {error:?}"), true));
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
            (
                Content::Inbox(inbox),
                Response::Messages(MessageBatch {
                    messages,
                    remaining,
                    ..
                }),
            ) => {
                inbox.messages = messages;
                inbox.remaining = remaining;
            }
            (Content::Inbox(inbox), Response::AcknowledgedMessages(ids)) => {
                inbox.messages.retain(|message| !ids.contains(&message.id));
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
                        let label = format!("{label} · {}", &id.to_string()[..8]);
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
                            .child("No other live terminals.")
                    })),
            )
            .child(Textarea::new(&compose.body))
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
                    .children(inbox.messages.iter().map(|message| {
                        let id = message.id;
                        let body = message.body.clone();
                        let from = message.from.map_or_else(
                            || "Outside Tuty".into(),
                            |from| {
                                self.labels
                                    .get(&from)
                                    .cloned()
                                    .unwrap_or_else(|| from.to_string())
                            },
                        );
                        div()
                            .id(format!("mail-message-{id}"))
                            .test_support()
                            .role(Role::Group)
                            .aria_label(from.clone())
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
                                    .child(from),
                            )
                            .child(div().text_sm().child(message.body.clone()))
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .child(
                                        Button::new(format!("mail-copy-{id}"))
                                            .label("Copy")
                                            .ghost()
                                            .on_click(move |_, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    body.clone(),
                                                ))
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
                    }))
                    .children((inbox.messages.is_empty() && !self.busy).then(|| {
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child("No pending messages.")
                    })),
            )
            .children((inbox.remaining > 0).then(|| {
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(format!("{} more pending", inbox.remaining))
            }))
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

    #[gpui_kit::test]
    fn sent_response_preserves_a_new_draft(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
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
                    recipient: None,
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
                    queued: vec![SessionId::new()],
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

                panel.apply_reply(accepted(), Some("outgoing"), window, cx);
                assert_eq!(body.read(cx).value().as_ref(), "outgoing\nnext draft");

                panel.apply_reply(accepted(), Some("outgoing\nnext draft"), window, cx);
                assert!(body.read(cx).value().is_empty());
            });
        })
        .unwrap();
    }
}
