//! Repository actions owned by Git's compact view.
use super::{
    Worker,
    repository::{LocalBranch, Operation, Repository},
    writes,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    component::{
        ActiveTheme, Disableable, Sizable,
        button::{Button, ButtonVariants},
        scroll::ScrollableElement,
    },
    *,
};
use std::sync::Arc;
use tuty_extension::{BarAction, BarStatus, BarWorkspace};

pub(super) fn bar_popover(
    status: &BarStatus,
    open: BarAction,
    workspace: BarWorkspace,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let details = if status.detail.is_empty() {
        "Git status unavailable".to_owned()
    } else {
        status.detail.clone()
    };
    let actions = workspace(cx).map(|origin| {
        window.use_keyed_state(
            format!("git-quick-{}", origin.root.display()),
            cx,
            |_, cx| QuickActions::new(workspace, cx),
        )
    });
    div()
        .id("git-bar-status")
        .test_support()
        .role(Role::Group)
        .aria_label("Git status")
        .w(px(250.))
        .child(
            div()
                .max_h((window.viewport_size().height - px(64.)).max(px(40.)))
                .overflow_y_scrollbar()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().text_sm().child(details))
                .children(actions)
                .child(
                    Button::new("open-git-from-bar")
                        .outline()
                        .small()
                        .label("Open Git")
                        .on_click(move |_, window, cx| open(window, cx)),
                ),
        )
        .into_any_element()
}

struct QuickActions {
    workspace: BarWorkspace,
    snapshot: Option<(Arc<Repository>, Vec<LocalBranch>)>,
    pending: Option<Task<()>>,
    busy: bool,
    choice: Choice,
    error: Option<String>,
}

#[derive(Default)]
enum Choice {
    #[default]
    Overview,
    Branches,
    Confirm(Action),
}

#[derive(Clone)]
enum Action {
    Fetch,
    Pull,
    Push,
    Switch(LocalBranch),
}

impl Action {
    fn title(&self) -> &'static str {
        match self {
            Self::Fetch => "Fetch",
            Self::Pull => "Pull",
            Self::Push => "Push",
            Self::Switch(_) => "Switch branch",
        }
    }

    fn destination(&self, repository: &Repository) -> Option<String> {
        match self {
            Self::Fetch => repository.fetch_remote.clone(),
            Self::Push if repository.push_urls.is_none() => None,
            Self::Pull | Self::Push => repository
                .push_target
                .as_ref()
                .map(|target| format!("{}/{}", target.remote, target.branch)),
            Self::Switch(branch) => Some(branch.name.clone()),
        }
    }

    fn operation(self) -> Operation {
        match self {
            Self::Fetch => Operation::Fetch,
            Self::Pull => Operation::Pull,
            Self::Push => Operation::Push,
            Self::Switch(branch) => Operation::Switch(branch),
        }
    }
}

impl QuickActions {
    fn new(workspace: BarWorkspace, cx: &mut Context<Self>) -> Self {
        let mut actions = Self {
            workspace,
            snapshot: None,
            pending: None,
            busy: false,
            choice: Choice::Overview,
            error: None,
        };
        writes::observe_quick(cx, |view, cx| {
            if let Some((repo, _)) = &view.snapshot {
                let busy = writes::quick_busy(repo, cx);
                if view.busy && !busy {
                    view.load(cx);
                }
                view.busy = busy;
            }
            cx.notify();
        });
        actions.load(cx);
        actions
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let Some(origin) = (self.workspace)(cx) else {
            return;
        };
        let worker = match Worker::start() {
            Ok(worker) => worker,
            Err(error) => {
                self.error = Some(format!("Start Git reader · {error:#}"));
                return;
            }
        };
        self.pending = Some(cx.spawn(async move |view, cx| {
            let result = worker
                .run(async move {
                    let repo = Repository::open(&origin.root).await?;
                    let branches = repo.local_branches().await?;
                    Ok((Arc::new(repo), branches))
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.pending = None;
                match result {
                    Ok(snapshot) => {
                        view.busy = writes::quick_busy(&snapshot.0, cx);
                        view.snapshot = Some(snapshot);
                    }
                    Err(error) => view.error = Some(format!("{error:#}")),
                }
                cx.notify();
            });
        }));
    }

    fn confirm(&mut self, cx: &mut Context<Self>) {
        let (Some((repo, _)), Choice::Confirm(action)) = (&self.snapshot, &self.choice) else {
            return;
        };
        let Some(origin) = (self.workspace)(cx) else {
            self.error = Some("The workspace changed. Reopen Git status to continue.".into());
            cx.notify();
            return;
        };
        if !origin.root.starts_with(&repo.root) {
            self.error = Some("The repository changed. Reopen Git status to continue.".into());
        } else if matches!(action, Action::Switch(_))
            && origin
                .drafts
                .iter()
                .any(|path| path.starts_with(&repo.root))
        {
            self.error = Some(
                "Save the open Editor drafts in this repository before switching branches.".into(),
            );
        } else {
            match writes::start_quick_write(
                repo.clone(),
                origin.root,
                action.clone().operation(),
                cx,
            ) {
                Ok(()) => {
                    self.busy = true;
                    self.choice = Choice::Overview;
                    self.error = None;
                }
                Err(error) => self.error = Some(format!("{error:#}")),
            }
        }
        cx.notify();
    }
}

impl Render for QuickActions {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cx: &Context<Self> = cx;
        let snapshot = self.snapshot.as_ref();
        let working = self.pending.is_some() || self.busy;
        let result = snapshot.and_then(|(repo, _)| writes::quick_feedback(repo, cx));
        let body = div()
            .flex()
            .flex_col()
            .gap_1()
            .children(self.error.as_ref().map(|message| {
                div()
                    .id("git-quick-error")
                    .test_support()
                    .role(Role::Status)
                    .aria_label(message.clone())
                    .text_color(cx.theme().danger)
                    .child(message.clone())
            }))
            .children(
                (self.error.is_none() && !self.busy)
                    .then_some(result)
                    .flatten()
                    .map(|(failed, message)| {
                        div()
                            .id("git-quick-result")
                            .test_support()
                            .role(Role::Status)
                            .aria_label(message.clone())
                            .when(failed, |div| div.text_color(cx.theme().danger))
                            .child(message)
                    }),
            );
        match &self.choice {
            Choice::Overview => body.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .children(
                        [
                            ("fetch", Action::Fetch),
                            ("pull", Action::Pull),
                            ("push", Action::Push),
                        ]
                        .into_iter()
                        .map(|(id, action)| {
                            let destination =
                                snapshot.and_then(|(repo, _)| action.destination(repo));
                            Button::new(format!("git-quick-{id}"))
                                .small()
                                .outline()
                                .label(action.title())
                                .disabled(working || destination.is_none())
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.choice = Choice::Confirm(action.clone());
                                    view.error = None;
                                    cx.notify();
                                }))
                        }),
                    )
                    .child(
                        Button::new("git-quick-branches")
                            .small()
                            .outline()
                            .label("Switch branch")
                            .disabled(
                                working || snapshot.is_none_or(|(_, branches)| branches.is_empty()),
                            )
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.choice = Choice::Branches;
                                view.error = None;
                                cx.notify();
                            })),
                    ),
            ),
            Choice::Branches => body
                .children(snapshot.into_iter().flat_map(|(repo, branches)| {
                    branches.iter().map(move |branch| {
                        let is_current = repo.head.name.as_deref() == Some(&branch.name);
                        let branch = branch.clone();
                        Button::new(format!("git-quick-branch-{}", branch.name))
                            .small()
                            .ghost()
                            .label(branch.name.clone())
                            .disabled(working || is_current)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.choice = Choice::Confirm(Action::Switch(branch.clone()));
                                cx.notify();
                            }))
                    })
                }))
                .child(cancel(cx)),
            Choice::Confirm(action) => {
                let destination = snapshot
                    .and_then(|(repo, _)| action.destination(repo))
                    .unwrap_or_default();
                let label = format!("{} · {destination}", action.title());
                body.child(div().text_sm().child(label))
                    .child(
                        Button::new("git-quick-confirm")
                            .small()
                            .primary()
                            .label(action.title())
                            .disabled(working)
                            .on_click(cx.listener(|view, _, _, cx| view.confirm(cx))),
                    )
                    .child(cancel(cx))
            }
        }
    }
}

fn cancel(cx: &Context<QuickActions>) -> Button {
    Button::new("git-quick-cancel")
        .small()
        .ghost()
        .label("Cancel")
        .on_click(cx.listener(|view, _, _, cx| {
            view.choice = Choice::Overview;
            view.error = None;
            cx.notify();
        }))
}
