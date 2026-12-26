//! Exercise workspace mutations through IPC and check the same store through a server restart.
mod support;

use std::{
    os::unix::fs::PermissionsExt,
    path::Path,
    time::{Duration, Instant},
};
use tuty_client::Client;
use tuty_protocol::{
    Extension, Input, Launch, LaunchInfo, Layout, LayoutAction, Placement, Request, Response,
    Status, SurfaceId, WorkspaceId,
};

fn tree(client: &mut Client) -> Layout {
    let Response::Layout(layout) = client
        .request(Request::Tree {
            revision: None,
            activity_revision: None,
        })
        .unwrap()
    else {
        panic!("expected layout");
    };
    layout
}
fn action(client: &mut Client, action: LayoutAction) -> Layout {
    let Response::Layout(layout) = client.request(Request::Layout(action)).unwrap() else {
        panic!("expected updated layout");
    };
    layout
}
fn workspace(client: &mut Client, root: &Path) -> WorkspaceId {
    action(
        client,
        LayoutAction::CreateWorkspace {
            root: root.into(),
            name: Some("Project".into()),
        },
    )
    .tree
    .active
    .unwrap()
}
fn launch(client: &mut Client, workspace: WorkspaceId, placement: Placement) -> LaunchInfo {
    let Response::Launched(info) = client
        .request(Request::Launch(Launch {
            cwd: None,
            workspace,
            placement,
            name: Some("Build".into()),
            program: Some("/bin/sh".into()),
            args: Vec::new(),
        }))
        .unwrap()
    else {
        panic!("expected launch");
    };
    info
}
fn live_surface(layout: &Layout, surface: SurfaceId) -> tuty_protocol::SessionId {
    layout.surface(surface).unwrap().session.unwrap()
}
async fn serve<T: Send + 'static>(
    socket: &Path,
    workflow: impl FnOnce(&Path) -> T + Send + 'static,
) -> T {
    let socket = socket.to_path_buf();
    std::fs::set_permissions(
        socket.parent().unwrap(),
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    let server = support::service(&socket);
    let (stop, signal) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(server.run(async {
        let _ = signal.await;
    }));
    let result = tokio::task::spawn_blocking(move || workflow(&socket)).await;
    stop.send(()).unwrap();
    server.await.unwrap().unwrap();
    result.unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn late_helpers_keep_the_launch_error_and_publish_each_transition_once() {
    let runtime = support::Runtime::new();
    let socket = runtime.path().join("control.sock");
    std::fs::set_permissions(runtime.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let helper = runtime.path().join("helper");
    let release = runtime.path().join("release");
    std::fs::write(
        &helper,
        format!(
            r#"#!/bin/sh
for i in $(seq 1 200); do
    if test -f '{}'; then exec '{}' "$@"; fi
    sleep 0.05
done
exit 1
"#,
            release.display(),
            env!("CARGO_BIN_EXE_tuty-session")
        ),
    )
    .unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut service = support::service(&socket);
    service.set_session_executable(helper);
    let (shutdown, done) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(service.run(async {
        let _ = done.await;
    }));
    let result = tokio::task::spawn_blocking(move || check_late_helpers(&socket, &release)).await;
    shutdown.send(()).unwrap();
    task.await.unwrap().unwrap();
    result.unwrap();
}

fn check_late_helpers(socket: &Path, release: &Path) {
    use tuty_protocol::{Create, EventKind, EventTarget};
    let root = socket.parent().unwrap();
    let mut client = Client::connect(socket).unwrap();
    let workspace = workspace(&mut client, root);
    action(
        &mut client,
        LayoutAction::SetWorkspaceCollapsed {
            workspace,
            collapsed: true,
        },
    );
    let Response::EventBatch(before) = client.request(Request::Events { after: None }).unwrap()
    else {
        panic!()
    };
    let request = |request| {
        let error = Client::connect(socket)
            .unwrap()
            .request(request)
            .unwrap_err();
        assert!(
            error.to_string().contains("startup could not be confirmed"),
            "{error}"
        );
    };
    std::thread::scope(|scope| {
        scope.spawn(|| {
            request(Request::Create(Create {
                cwd: root.into(),
                program: Some("/bin/sh".into()),
                args: vec![],
                size: Default::default(),
            }))
        });
        request(Request::NewTerminalTab { workspace });
    });

    let layout = tree(&mut client);
    assert_eq!(
        layout.tree.workspace(workspace).unwrap().collapsed,
        Some(true)
    );
    let tab = layout
        .tree
        .active_workspace()
        .unwrap()
        .visible_tab()
        .unwrap();
    let bound = live_surface(&layout, tab.focus);
    let Response::Sessions(sessions) = client.request(Request::List).unwrap() else {
        panic!()
    };
    assert_eq!(sessions.len(), 2);
    assert!(
        sessions
            .iter()
            .all(|s| s.pid == 0 && s.status == Status::Running)
    );
    let standalone = sessions.iter().find(|s| s.id != bound).unwrap().id;
    let target = EventTarget {
        session: Some(bound),
        workspace: Some(workspace),
        surface: Some(tab.focus),
    };
    let events = |client: &mut Client| {
        let Response::EventBatch(batch) = client
            .request(Request::Events {
                after: Some(before.cursor),
            })
            .unwrap()
        else {
            panic!()
        };
        batch.events
    };
    let published = events(&mut client);
    assert_eq!(published.len(), 2, "{published:?}");
    assert!(published.iter().all(|e| e.target == target));
    assert!(
        matches!(published[0].kind, EventKind::Layout { revision } if revision == layout.tree.revision)
    );
    assert!(
        matches!(published[1].kind, EventKind::SessionSelected { tab: Some(id) } if id == tab.id)
    );

    // Send the first child requests while both late helpers are still gated.
    // Using the sender itself as recipient isolates its readiness from the other helper.
    let mut caller = Client::connect(socket).unwrap();
    let mut sender = Client::connect(socket).unwrap();
    let (done, completion) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let current = scope.spawn(|| {
            let response = caller.request(Request::CurrentSession {
                session: Some(bound),
                thread: None,
            });
            done.send(()).unwrap();
            response
        });
        let send = scope.spawn(|| {
            let response = sender.request(Request::SendMessage {
                from: Some(standalone),
                target: tuty_protocol::MessageTarget::Sessions {
                    ids: vec![standalone],
                },
                body: "ready".into(),
            });
            done.send(()).unwrap();
            response
        });
        let early = completion.recv_timeout(Duration::from_millis(100));
        assert_eq!(tree(&mut client).tree.revision, layout.tree.revision);
        std::fs::write(release, "").unwrap();
        assert_eq!(early, Err(std::sync::mpsc::RecvTimeoutError::Timeout));
        let Response::CurrentSession {
            session_id,
            surface_id,
            ..
        } = current.join().unwrap().unwrap()
        else {
            panic!()
        };
        assert_eq!((session_id, surface_id), (bound, Some(tab.focus)));
        let Response::MessageDelivery(delivery) = send.join().unwrap().unwrap() else {
            panic!()
        };
        assert_eq!(delivery.queued, [standalone]);
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let batch = events(&mut client);
        let starts: Vec<_> = batch
            .iter()
            .filter(|e| matches!(e.kind, EventKind::Started { .. }))
            .collect();
        if starts.len() >= 2 {
            let Response::Sessions(live) = client.request(Request::List).unwrap() else {
                panic!()
            };
            assert_eq!(starts.len(), 2);
            for id in [bound, standalone] {
                let info = live.iter().find(|s| s.id == id).unwrap();
                assert_ne!(info.pid, 0);
                let expected = if id == bound {
                    target
                } else {
                    EventTarget {
                        session: Some(id),
                        ..Default::default()
                    }
                };
                assert!(starts.iter().any(|e| e.target == expected
                    && matches!(e.kind, EventKind::Started { pid } if pid == info.pid)));
            }
            assert_eq!(
                batch
                    .iter()
                    .filter(|e| matches!(
                        e.kind,
                        EventKind::Layout { .. }
                            | EventKind::SessionSelected { .. }
                            | EventKind::PaneFocused { .. }
                    ))
                    .count(),
                2
            );
            break;
        }
        assert!(Instant::now() < deadline, "{batch:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_terminal_tab_expands_only_its_destination_after_success() {
    let runtime = support::Runtime::new();
    let socket = runtime.path().join("control.sock");
    let (destination, other, surface) = serve(&socket, |socket| {
        let mut client = Client::connect(socket).unwrap();
        let root = socket.parent().unwrap();
        let project = root.join("destination");
        std::fs::create_dir(&project).unwrap();
        let destination = workspace(&mut client, &project);
        let other = workspace(&mut client, root);
        for workspace in [destination, other] {
            action(
                &mut client,
                LayoutAction::SetWorkspaceCollapsed {
                    workspace,
                    collapsed: true,
                },
            );
        }
        let request = || Request::NewTerminalTab {
            workspace: destination,
        };
        std::fs::remove_dir(&project).unwrap();
        assert!(client.request(request()).is_err());
        let failed = tree(&mut client);
        assert_eq!(failed.tree.active, Some(other));
        let target = failed.tree.workspace(destination).unwrap();
        assert_eq!(target.collapsed, Some(true));
        assert!(target.tabs.is_empty());

        std::fs::create_dir(&project).unwrap();
        let Response::Launched(info) = client.request(request()).unwrap() else {
            panic!("expected terminal tab");
        };
        action(
            &mut client,
            LayoutAction::ActivateWorkspace { workspace: other },
        );
        (destination, other, info.surface)
    })
    .await;
    serve(&socket, move |socket| {
        let mut client = Client::connect(socket).unwrap();
        let restored = tree(&mut client);
        assert_eq!(restored.tree.active, Some(other));
        assert_eq!(
            restored.tree.workspace(other).unwrap().collapsed,
            Some(true)
        );
        let target = restored.tree.workspace(destination).unwrap();
        assert_eq!(target.collapsed, Some(false));
        assert_eq!(target.visible_tab().unwrap().focus, surface);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn extension_is_unique_movable_and_never_restores_as_a_shell() {
    let runtime = support::Runtime::new();
    let socket = runtime.path().join("control.sock");
    let surface = serve(&socket, |socket| {
        let mut client = Client::connect(socket).unwrap();
        let project = workspace(&mut client, socket.parent().unwrap());
        let terminal = launch(&mut client, project, Placement::Tab);
        let open = LayoutAction::OpenExtension {
            workspace: project,
            extension: Extension {
                key: "fixture".into(),
                title: "Test view".into(),
            },
        };
        let layout = action(&mut client, open.clone());
        let project = layout.tree.active_workspace().unwrap();
        assert_eq!(project.fullscreen_tools.len(), 1);
        let tab = project.active_tab.unwrap();
        let surface = project.fullscreen_tools[0];
        for placement in [
            Placement::Right { tab },
            Placement::Left { tab },
            Placement::Tab,
            Placement::Fullscreen,
        ] {
            let moved = action(&mut client, LayoutAction::Move { surface, placement });
            let row = moved
                .tree
                .active_workspace()
                .unwrap()
                .visible_tab()
                .unwrap();
            if placement != Placement::Fullscreen {
                assert_eq!(row.focus, surface);
            }
            assert_eq!(live_surface(&moved, terminal.surface), terminal.session.id);
            if matches!(placement, Placement::Right { .. }) {
                assert_eq!(row.right, Some(surface));
            } else if placement == Placement::Fullscreen {
                assert_eq!(
                    moved.tree.active_workspace().unwrap().fullscreen_tools,
                    [surface]
                );
                assert_eq!(row.focus, terminal.surface);
            } else {
                assert_eq!(row.left, surface);
            }
            action(
                &mut client,
                LayoutAction::Focus {
                    surface: terminal.surface,
                },
            );
            let again = action(&mut client, open.clone());
            assert_eq!(again.surfaces.len(), 2);
            assert_eq!(
                again.tree.active_workspace().unwrap().focused(),
                if placement == Placement::Fullscreen {
                    Some(terminal.surface)
                } else {
                    Some(surface)
                }
            );
        }
        surface
    })
    .await;
    serve(&socket, move |socket| {
        let mut client = Client::connect(socket).unwrap();
        let layout = tree(&mut client);
        let info = layout.surface(surface).unwrap();
        assert_eq!(info.extension.as_ref().unwrap().key, "fixture");
        assert!(info.session.is_none());
        assert!(client.request(Request::Restore { surface }).is_err());
        let layout = action(
            &mut client,
            LayoutAction::Move {
                surface,
                placement: Placement::Tab,
            },
        );
        let project = layout.tree.active_workspace().unwrap();
        for action in [
            LayoutAction::Close { surface },
            LayoutAction::CloseTab {
                workspace: project.id,
                tab: project.active_tab.unwrap(),
            },
        ] {
            assert!(client.request(Request::Layout(action)).is_err());
            assert!(tree(&mut client).surface(surface).is_some());
        }
        let target = layout
            .close_target(project.id, project.active_tab.unwrap(), None)
            .unwrap();
        client
            .request(Request::CloseTerminals {
                target,
                confirmed: false,
            })
            .unwrap();
        assert!(tree(&mut client).surface(surface).is_none());
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workspace_moves_preserve_identity_and_restart_restores_layout() {
    let runtime = support::Runtime::new();
    let project_a = tempfile::tempdir_in("/tmp").unwrap();
    let project_b = tempfile::tempdir_in("/tmp").unwrap();
    let socket = runtime.path().join("control.sock");
    let a_root = project_a.path().to_path_buf();
    let b_root = project_b.path().to_path_buf();
    serve(&socket, move |socket| {
        let mut client = Client::connect(socket).unwrap();
        let a = workspace(&mut client, &a_root);
        let b = workspace(&mut client, &b_root);
        let build = launch(&mut client, a, Placement::Tab);
        let tab = tree(&mut client)
            .tree
            .workspace(a)
            .unwrap()
            .active_tab
            .unwrap();
        let other = launch(&mut client, a, Placement::Right { tab });
        let initial = action(&mut client, LayoutAction::Resize { tab, ratio: 675 });
        assert_eq!(
            initial
                .tree
                .workspace(a)
                .unwrap()
                .visible_tab()
                .unwrap()
                .ratio,
            675
        );
        assert!(
            client
                .request(Request::Launch(Launch {
                    cwd: None,
                    workspace: a,
                    placement: Placement::Right { tab },
                    name: None,
                    program: None,
                    args: Vec::new(),
                }))
                .is_err()
        );
        assert_eq!(tree(&mut client).tree.revision, initial.tree.revision);

        let swapped = action(
            &mut client,
            LayoutAction::Move {
                surface: other.surface,
                placement: Placement::Left { tab },
            },
        );
        assert_eq!(
            swapped
                .tree
                .active_workspace()
                .unwrap()
                .visible_tab()
                .unwrap()
                .left,
            other.surface
        );
        let detached = action(
            &mut client,
            LayoutAction::Move {
                surface: build.surface,
                placement: Placement::Tab,
            },
        );
        let selected = detached.tree.active_workspace().unwrap();
        assert_eq!(selected.focused(), Some(build.surface));
        assert_eq!(live_surface(&detached, build.surface), build.session.id);

        action(
            &mut client,
            LayoutAction::ActivateWorkspace { workspace: b },
        );
        let returned = action(
            &mut client,
            LayoutAction::ActivateWorkspace { workspace: a },
        );
        assert_eq!(
            returned.tree.active_workspace().unwrap().focused(),
            Some(build.surface)
        );
        action(
            &mut client,
            LayoutAction::Move {
                surface: build.surface,
                placement: Placement::Right { tab },
            },
        );
        let final_tree = action(&mut client, LayoutAction::Resize { tab, ratio: 680 });
        assert_eq!(live_surface(&final_tree, build.surface), build.session.id);
        let Response::Sessions(sessions) = client.request(Request::List).unwrap() else {
            panic!("expected sessions");
        };
        assert_eq!(sessions.len(), 2);
        let session = sessions
            .iter()
            .find(|item| item.id == build.session.id)
            .unwrap();
        assert_eq!(session.pid, build.session.pid);
        assert!(matches!(session.status, Status::Running));
        assert!(matches!(
            client
                .request(Request::Tree {
                    revision: Some(final_tree.tree.revision),
                    activity_revision: Some(0),
                })
                .unwrap(),
            Response::Unchanged
        ));
    })
    .await;
    serve(&socket, |socket| {
        let mut client = Client::connect(socket).unwrap();
        let layout = tree(&mut client);
        assert_eq!(layout.tree.workspaces.len(), 2);
        let tab = layout.tree.active_workspace().unwrap().visible_tab().unwrap();
        assert_eq!(tab.ratio, 680);
        assert_eq!(Some(tab.focus), tab.right);
        assert_eq!(layout.surfaces.iter().filter(|surface| surface.session.is_some()).count(), 2);
        assert!(matches!(client.request(Request::List).unwrap(), Response::Sessions(items) if items.len() == 2));
    }).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restored_surface_keeps_directory_and_reattaches_to_the_same_shell() {
    let runtime = support::Runtime::new();
    let project = tempfile::tempdir_in("/tmp").unwrap();
    let root = project.path().canonicalize().unwrap();
    let expected = if cfg!(target_os = "macos") {
        let nested = root.join("nested");
        std::fs::create_dir(&nested).unwrap();
        nested
    } else {
        root.clone()
    };
    let given_root = root.clone();
    let socket = runtime.path().join("control.sock");
    let (send, receive) = std::sync::mpsc::channel();
    serve(&socket, move |socket| {
        let mut client = Client::connect(socket).unwrap();
        let workspace = workspace(&mut client, &given_root);
        let info = launch(&mut client, workspace, Placement::Tab);
        if cfg!(target_os = "macos") {
            type_line(&mut client, info.session.id, "cd nested");
            let deadline = Instant::now() + Duration::from_secs(5);
            let expected = given_root.join("nested");
            loop {
                let layout = tree(&mut client);
                if layout.surface(info.surface).unwrap().directory == expected {
                    let Response::EventBatch(events) = client.request(Request::Events { after: Some(0) }).unwrap() else {
                        panic!("expected directory layout event");
                    };
                    assert!(events.events.iter().any(|event| matches!(event.kind,
                        tuty_protocol::EventKind::Layout { revision } if revision == layout.tree.revision
                    ) && event.target.surface == Some(info.surface)));
                    break;
                }
                assert!(Instant::now() < deadline, "layout did not checkpoint the current directory");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        type_line(&mut client, info.session.id, "tuty_marker=survived");
        wait_text(&mut client, info.session.id, "tuty_marker=survived");
        send.send((info.surface, info.session.id, info.session.pid)).unwrap();
    })
    .await;
    let (surface, old_id, pid) = receive.recv_timeout(Duration::from_secs(2)).unwrap();
    serve(&socket, move |socket| {
        let mut client = Client::connect(socket).unwrap();
        client.request(Request::Attach { id: old_id }).unwrap();
        let saved = tree(&mut client);
        assert_eq!(saved.surface(surface).unwrap().directory, expected);
        assert_eq!(saved.surface(surface).unwrap().session, Some(old_id));
        let Response::Launched(first) = client.request(Request::Restore { surface }).unwrap()
        else {
            panic!("expected restored session");
        };
        let Response::Launched(again) = client.request(Request::Restore { surface }).unwrap()
        else {
            panic!("expected existing session");
        };
        assert_eq!(first.session.id, old_id);
        assert_eq!(first.session.pid, pid);
        type_line(&mut client, old_id, r#"printf 'STATE_%s\n' "$tuty_marker""#);
        wait_text(&mut client, old_id, "STATE_survived");
        assert_eq!(again.session.id, first.session.id);
        assert_eq!(first.session.cwd, expected);
        let id = first.session.id;
        type_line(&mut client, id, "printf 'RESTORED_%s\\n' SHELL");
        wait_text(&mut client, id, "RESTORED_SHELL");
        client.request(Request::Terminate { id }).unwrap();
        if expected != root {
            std::fs::remove_dir(&expected).unwrap();
            let Response::Launched(fallback) =
                client.request(Request::Restore { surface }).unwrap()
            else {
                panic!("expected replacement shell at workspace root");
            };
            assert_eq!(fallback.session.cwd, root);
        }
    })
    .await;
}

fn type_line(client: &mut Client, id: tuty_protocol::SessionId, command: &str) {
    client
        .request(Request::SessionInput {
            id,
            input: Input::Text(format!("{command}\r")),
        })
        .unwrap();
}

fn wait_text(client: &mut Client, id: tuty_protocol::SessionId, marker: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let Response::Text(text) = client
            .request(Request::SessionText {
                id,
                scroll_offset: 0,
            })
            .unwrap()
        else {
            panic!("expected terminal text");
        };
        if text.contains(marker) {
            return;
        }
        assert!(Instant::now() < deadline, "shell did not produce {marker}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clean_shutdown_captures_directory_without_waiting_for_a_checkpoint() {
    let runtime = support::Runtime::new();
    let project = tempfile::tempdir_in("/tmp").unwrap();
    let root = project.path().canonicalize().unwrap();
    let nested = root.join("nested");
    std::fs::create_dir(&nested).unwrap();
    let socket = runtime.path().join("control.sock");
    serve(&socket, move |socket| {
        let mut client = Client::connect(socket).unwrap();
        let workspace = workspace(&mut client, &root);
        let shell = launch(&mut client, workspace, Placement::Tab);
        type_line(
            &mut client,
            shell.session.id,
            "cd nested && printf 'DIRECTORY_%s\\n' CHANGED",
        );
        wait_text(&mut client, shell.session.id, "DIRECTORY_CHANGED");
        // End the workflow immediately after the shell acknowledges the change.
    })
    .await;
    serve(&socket, move |socket| {
        let mut client = Client::connect(socket).unwrap();
        let layout = tree(&mut client);
        assert_eq!(layout.surfaces[0].directory, nested);
        assert!(layout.surfaces[0].session.is_some());
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn newly_started_shell_can_be_terminated_before_it_renders() {
    let runtime = support::Runtime::new();
    let socket = runtime.path().join("control.sock");
    serve(&socket, move |socket| {
        let mut client = Client::connect(socket).unwrap();
        let workspace = workspace(&mut client, socket.parent().unwrap());
        for _ in 0..5 {
            let Response::Launched(info) = client
                .request(Request::Launch(Launch {
                    cwd: None,
                    workspace,
                    placement: Placement::Tab,
                    name: None,
                    program: None,
                    args: Vec::new(),
                }))
                .unwrap()
            else {
                panic!("expected shell");
            };
            client
                .request(Request::Terminate {
                    id: info.session.id,
                })
                .unwrap();
            let Response::Sessions(sessions) = client.request(Request::List).unwrap() else {
                panic!("expected sessions");
            };
            let status = &sessions
                .iter()
                .find(|item| item.id == info.session.id)
                .unwrap()
                .status;
            assert!(matches!(status, Status::Exited { .. }), "{status:?}");
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whole_tab_moves_preserve_split_and_detach_both_panes_on_close() {
    let runtime = support::Runtime::new();
    let socket = runtime.path().join("control.sock");
    serve(&socket, move |socket| {
        let mut client = Client::connect(socket).unwrap();
        let workspace = workspace(&mut client, socket.parent().unwrap());
        let Response::Launched(first) = client
            .request(Request::EnsureMainTab { workspace })
            .unwrap()
        else {
            panic!("expected first shell");
        };
        assert!(matches!(
            client
                .request(Request::EnsureMainTab { workspace })
                .unwrap(),
            Response::Unchanged
        ));
        let tab = tree(&mut client)
            .tree
            .active_workspace()
            .unwrap()
            .active_tab
            .unwrap();
        let second = launch(&mut client, workspace, Placement::Right { tab });
        let other = launch(&mut client, workspace, Placement::Tab);
        let anchor = tree(&mut client)
            .tree
            .active_workspace()
            .unwrap()
            .active_tab
            .unwrap();
        action(&mut client, LayoutAction::Resize { tab, ratio: 640 });

        let move_tab = |anchor, after| LayoutAction::MoveTab {
            workspace,
            tab,
            anchor,
            after,
        };
        action(&mut client, LayoutAction::ActivateTab { workspace, tab });
        let moved = action(&mut client, move_tab(Some(anchor), true));
        let project = moved.tree.active_workspace().unwrap();
        assert_eq!(
            project.tabs.iter().map(|tab| tab.id).collect::<Vec<_>>(),
            [anchor, tab]
        );
        let split = project.visible_tab().unwrap();
        assert_eq!(
            (split.left, split.right, split.focus, split.ratio),
            (first.surface, Some(second.surface), second.surface, 640)
        );
        assert_eq!(live_surface(&moved, first.surface), first.session.id);
        assert_eq!(live_surface(&moved, second.surface), second.session.id);
        assert!(
            client
                .request(Request::Layout(move_tab(
                    Some(tuty_protocol::TabId::new()),
                    false
                )))
                .is_err()
        );
        let reordered = action(&mut client, move_tab(Some(anchor), false));
        let project = reordered.tree.active_workspace().unwrap();
        assert_eq!(
            project.tabs.iter().map(|tab| tab.id).collect::<Vec<_>>(),
            [tab, anchor]
        );
        assert_eq!(project.focused(), Some(second.surface));
        let closed = action(&mut client, LayoutAction::CloseTab { workspace, tab });
        assert!(closed.surface(first.surface).is_none());
        assert!(closed.surface(second.surface).is_none());
        assert_eq!(live_surface(&closed, other.surface), other.session.id);
        let Response::Sessions(live) = client.request(Request::List).unwrap() else {
            panic!("expected live sessions");
        };
        for saved in [first.session, second.session] {
            assert!(live.iter().any(|session| session.id == saved.id
                && session.pid == saved.pid
                && session.status == Status::Running));
        }
    })
    .await;
}
fn status(client: &mut Client, id: tuty_protocol::SessionId) -> Status {
    let Response::Sessions(sessions) = client.request(Request::List).unwrap() else {
        panic!("expected sessions");
    };
    sessions
        .into_iter()
        .find(|info| info.id == id)
        .unwrap()
        .status
}

fn wait_exit(client: &mut Client, id: tuty_protocol::SessionId) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match status(client, id) {
            Status::Exited { .. } => return,
            Status::Running if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10))
            }
            other => panic!("expected {id} to exit, got {other:?}"),
        }
    }
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_a_split_checks_all_jobs_and_removes_only_that_tab_on_restart() {
    let runtime = support::Runtime::new();
    let socket = runtime.path().join("control.sock");
    let survivor = serve(&socket, move |socket| {
        let mut client = Client::connect(socket).unwrap();
        let workspace = workspace(&mut client, socket.parent().unwrap());
        let left = launch(&mut client, workspace, Placement::Tab);
        let tab = tree(&mut client)
            .tree
            .active_workspace()
            .unwrap()
            .active_tab
            .unwrap();
        let right = launch(&mut client, workspace, Placement::Right { tab });
        let other = launch(&mut client, workspace, Placement::Tab);

        // A foreground job in a hidden split protects the whole tab, including
        // its idle sibling, until the user expressly confirms.
        type_line(
            &mut client,
            right.session.id,
            "sh -c 'printf \"JOB_%s\\n\" READY; exec sleep 15'",
        );
        wait_text(&mut client, right.session.id, "JOB_READY");
        let before = tree(&mut client);
        let target = before.close_target(workspace, tab, None).unwrap();
        let reply = client
            .request(Request::CloseTerminals {
                target: target.clone(),
                confirmed: false,
            })
            .unwrap();
        assert!(
            matches!(reply, Response::ConfirmClose {target: ref echoed, busy}
            if *echoed == target && busy == [right.session.id])
        );
        assert_eq!(tree(&mut client).tree.revision, before.tree.revision);
        for id in [left.session.id, right.session.id, other.session.id] {
            assert!(matches!(status(&mut client, id), Status::Running));
        }
        let Response::Layout(after) = client
            .request(Request::CloseTerminals {
                target,
                confirmed: true,
            })
            .unwrap()
        else {
            panic!("expected a committed close");
        };
        assert_eq!(after.surfaces.len(), 1);
        assert_eq!(live_surface(&after, other.surface), other.session.id);
        wait_exit(&mut client, left.session.id);
        wait_exit(&mut client, right.session.id);
        assert!(matches!(
            status(&mut client, other.session.id),
            Status::Running
        ));
        other.surface
    })
    .await;
    serve(&socket, move |socket| {
        let mut client = Client::connect(socket).unwrap();
        let after = tree(&mut client);
        assert_eq!(after.surfaces.len(), 1);
        assert_eq!(after.surfaces[0].id, survivor);
        assert!(after.surfaces[0].session.is_some());
    })
    .await;
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn close_rechecks_prompt_helpers_without_ignoring_long_running_work() {
    let runtime = support::Runtime::new();
    let socket = runtime.path().join("control.sock");
    serve(&socket, move |socket| {
        let mut client = Client::connect(socket).unwrap();
        let workspace = workspace(&mut client, socket.parent().unwrap());
        for duration in ["0.12", "15"] {
            let shell = launch(&mut client, workspace, Placement::Tab);
            let layout = tree(&mut client);
            let tab = layout.tree.active_workspace().unwrap().active_tab.unwrap();
            let target = layout.close_target(workspace, tab, None).unwrap();
            // Prompt renderers run in the shell's process group. Disable job
            // control to reproduce that shape without any user shell config.
            type_line(&mut client, shell.session.id,
                &format!("set +m; sleep {duration} & printf 'HELPER_%s\\n' STARTED"));
            wait_text(&mut client, shell.session.id, "HELPER_STARTED");
            let response = client.request(Request::CloseTerminals {
                target: target.clone(), confirmed: false,
            }).unwrap();
            if duration == "0.12" {
                assert!(matches!(response, Response::Layout(_)));
            } else {
                assert!(matches!(response, Response::ConfirmClose {busy, ..} if busy == [shell.session.id]));
                client.request(Request::CloseTerminals { target, confirmed: true }).unwrap();
            }
            wait_exit(&mut client, shell.session.id);
        }
    }).await;
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_pane_closes_at_once_and_a_background_job_requires_confirmation() {
    use nix::{errno::Errno, sys::signal::kill, unistd::Pid};
    let runtime = support::Runtime::new();
    let socket = runtime.path().join("control.sock");
    serve(&socket, move |socket| {
        let mut client = Client::connect(socket).unwrap();
        let workspace = workspace(&mut client, socket.parent().unwrap());
        let left = launch(&mut client, workspace, Placement::Tab);
        let tab = tree(&mut client)
            .tree
            .active_workspace()
            .unwrap()
            .active_tab
            .unwrap();
        let right = launch(&mut client, workspace, Placement::Right { tab });
        type_line(&mut client, left.session.id, "printf 'SHELL_%s\\n' READY");
        wait_text(&mut client, left.session.id, "SHELL_READY");
        type_line(
            &mut client,
            right.session.id,
            "sleep 15 & echo $! > bg.pid; printf 'JOB_%s\\n' READY",
        );
        wait_text(&mut client, right.session.id, "JOB_READY");
        let pid = Pid::from_raw(
            std::fs::read_to_string(socket.with_file_name("bg.pid"))
                .unwrap()
                .trim()
                .parse()
                .unwrap(),
        );
        let pane = tree(&mut client)
            .close_target(workspace, tab, Some(left.surface))
            .unwrap();
        let Response::Layout(after) = client
            .request(Request::CloseTerminals {
                target: pane,
                confirmed: false,
            })
            .unwrap()
        else {
            panic!("idle shell should close without a prompt");
        };
        wait_exit(&mut client, left.session.id);
        assert_eq!(
            after.tree.active_workspace().unwrap().focused(),
            Some(right.surface)
        );
        let target = after.close_target(workspace, tab, None).unwrap();
        let reply = client
            .request(Request::CloseTerminals {
                target: target.clone(),
                confirmed: false,
            })
            .unwrap();
        assert!(matches!(reply, Response::ConfirmClose { busy, .. } if busy == [right.session.id]));
        kill(pid, None).expect("background job must survive a canceled close");
        client
            .request(Request::CloseTerminals {
                target,
                confirmed: true,
            })
            .unwrap();
        wait_exit(&mut client, right.session.id);
        let deadline = Instant::now() + Duration::from_secs(2);
        while kill(pid, None) != Err(Errno::ESRCH) {
            assert!(
                Instant::now() < deadline,
                "background job survived a confirmed close"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_rejects_replaced_sessions_and_failed_saves_without_stopping_jobs() {
    let runtime = support::Runtime::new();
    let socket = runtime.path().join("control.sock");
    serve(&socket, move |socket| {
        let mut client = Client::connect(socket).unwrap();
        let workspace = workspace(&mut client, socket.parent().unwrap());
        let shell = launch(&mut client, workspace, Placement::Tab);
        let before = tree(&mut client);
        let tab = before.tree.active_workspace().unwrap().active_tab.unwrap();
        let stale = before.close_target(workspace, tab, None).unwrap();
        client
            .request(Request::Terminate {
                id: shell.session.id,
            })
            .unwrap();
        let Response::Launched(new) = client
            .request(Request::Restore {
                surface: shell.surface,
            })
            .unwrap()
        else {
            panic!("expected replacement session");
        };
        assert!(
            client
                .request(Request::CloseTerminals {
                    target: stale,
                    confirmed: true
                })
                .is_err()
        );
        let current = tree(&mut client);
        assert_eq!(live_surface(&current, shell.surface), new.session.id);
        let target = current.close_target(workspace, tab, None).unwrap();
        // An existing directory cannot be replaced with a layout file.
        let path = socket.with_file_name("layout.json");
        let backup = path.with_extension("backup");
        std::fs::rename(&path, &backup).unwrap();
        std::fs::create_dir(&path).unwrap();
        let result = client.request(Request::CloseTerminals {
            target,
            confirmed: true,
        });
        std::fs::remove_dir(&path).unwrap();
        std::fs::rename(backup, path).unwrap();
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("save workspace layout")
        );
        assert_eq!(
            live_surface(&tree(&mut client), shell.surface),
            new.session.id
        );
        type_line(&mut client, new.session.id, "printf 'STILL_%s\\n' ALIVE");
        wait_text(&mut client, new.session.id, "STILL_ALIVE");
        type_line(&mut client, new.session.id, "exit");
        wait_exit(&mut client, new.session.id);
        let target = current.close_target(workspace, tab, None).unwrap();
        let reply = client
            .request(Request::CloseTerminals {
                target,
                confirmed: false,
            })
            .unwrap();
        assert!(matches!(reply, Response::Layout(layout) if layout.surfaces.is_empty()));
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn confirmed_close_discards_an_already_archived_viewport() {
    let runtime = support::Runtime::new();
    let socket = runtime.path().join("control.sock");
    serve(&socket, move |socket| {
        let mut client = Client::connect(socket).unwrap();
        let workspace = workspace(&mut client, socket.parent().unwrap());
        let Response::Launched(launched) = client
            .request(Request::Launch(Launch {
                cwd: None,
                workspace,
                placement: Placement::Tab,
                name: None,
                program: Some("/bin/sh".into()),
                args: vec!["-c".into(), "printf 'ARCHIVED\\n'".into()],
            }))
            .unwrap()
        else {
            panic!("expected launched terminal");
        };
        let id = launched.session.id;
        let archive = socket
            .parent()
            .unwrap()
            .join("sessions")
            .join(id.to_string().replace('-', ""))
            .with_extension("exit");
        wait_exit(&mut client, id);
        wait_text(&mut client, id, "ARCHIVED");
        assert!(archive.is_file());

        let layout = tree(&mut client);
        let tab = layout.tree.active_workspace().unwrap().active_tab.unwrap();
        let target = layout.close_target(workspace, tab, None).unwrap();
        client
            .request(Request::CloseTerminals {
                target,
                confirmed: true,
            })
            .unwrap();
        assert!(!archive.exists());
        assert!(
            client
                .request(Request::SessionText {
                    id,
                    scroll_offset: 0
                })
                .is_err()
        );
    })
    .await;
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_uses_saved_directory_if_recovered_helper_dies_before_info() {
    use nix::{
        sys::signal::{Signal, kill},
        unistd::Pid,
    };

    let runtime = support::Runtime::new();
    let socket = runtime.path().join("control.sock");
    std::fs::set_permissions(runtime.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let project = tempfile::tempdir_in("/tmp").unwrap();
    let root = project.path().canonicalize().unwrap();
    let nested = root.join("nested");
    std::fs::create_dir(&nested).unwrap();
    let helper = runtime.path().join("helper");
    let helper_pid = runtime.path().join("helper.pid");
    let script = format!(
        "#!/bin/sh\nprintf '%s' \"$$\" > '{}'\nexec '{}' \"$@\"\n",
        helper_pid.display(),
        env!("CARGO_BIN_EXE_tuty-session"),
    );
    std::fs::write(&helper, script).unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();

    let mut service = support::service(&socket);
    service.set_session_executable(helper);
    let (shutdown, done) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(service.run(async {
        let _ = done.await;
    }));
    let path = socket.clone();
    let launched = tokio::task::spawn_blocking(move || {
        let mut client = Client::connect(&path).unwrap();
        let workspace = workspace(&mut client, &root);
        let launched = launch(&mut client, workspace, Placement::Tab);
        type_line(
            &mut client,
            launched.session.id,
            "cd nested && printf 'NESTED_%s\\n' READY",
        );
        wait_text(&mut client, launched.session.id, "NESTED_READY");
        launched
    })
    .await;
    shutdown.send(()).unwrap();
    task.await.unwrap().unwrap();
    let launched = launched.unwrap();

    // Bind observes the live owner without polling Info until run starts.
    let service = support::service(&socket);
    let pid = Pid::from_raw(
        std::fs::read_to_string(helper_pid)
            .unwrap()
            .parse()
            .unwrap(),
    );
    kill(pid, Signal::SIGKILL).unwrap();
    let (shutdown, done) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(service.run(async {
        let _ = done.await;
    }));
    let checks = tokio::task::spawn_blocking(move || {
        let mut client = Client::connect(&socket).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !matches!(
            status(&mut client, launched.session.id),
            Status::Failed { .. }
        ) {
            assert!(
                Instant::now() < deadline,
                "terminal owner loss was not observed"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let surface = launched.surface;
        assert_eq!(
            tree(&mut client).surface(surface).unwrap().directory,
            nested
        );
        let Response::Launched(restored) = client.request(Request::Restore { surface }).unwrap()
        else {
            panic!("expected replacement shell");
        };
        assert_ne!(restored.session.id, launched.session.id);
        assert_eq!(restored.session.cwd, nested);
    })
    .await;
    shutdown.send(()).unwrap();
    task.await.unwrap().unwrap();
    checks.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auxiliary_terminal_scopes_reuse_live_sessions_and_promote_without_restarting() {
    use tuty_protocol::AuxiliaryKey;

    let runtime = support::Runtime::new();
    let socket = runtime.path().join("control.sock");
    let (project, quick, promoted) = serve(&socket, move |socket| {
        let mut client = Client::connect(socket).unwrap();
        let project = workspace(&mut client, socket.parent().unwrap());
        launch(&mut client, project, Placement::Tab);
        let tab = tree(&mut client)
            .tree
            .active_workspace()
            .unwrap()
            .active_tab
            .unwrap();
        let mut open = |key| {
            let Response::Launched(info) = client
                .request(Request::OpenAuxiliary { key, cwd: None })
                .unwrap()
            else {
                panic!("expected auxiliary terminal");
            };
            info
        };
        let quick = open(AuxiliaryKey::Quick);
        let application = open(AuxiliaryKey::ApplicationScratch);
        let workspace_key = AuxiliaryKey::WorkspaceScratch { workspace: project };
        let project_scratch = open(workspace_key);
        let tab_key = AuxiliaryKey::TabScratch {
            workspace: project,
            tab,
        };
        let tab_scratch = open(tab_key);
        for (key, first) in [
            (AuxiliaryKey::Quick, &quick),
            (AuxiliaryKey::ApplicationScratch, &application),
            (workspace_key, &project_scratch),
            (tab_key, &tab_scratch),
        ] {
            let again = open(key);
            assert_eq!(again.surface, first.surface);
            assert_eq!(
                (again.session.id, again.session.pid),
                (first.session.id, first.session.pid)
            );
        }
        assert_eq!(tree(&mut client).surfaces.len(), 5);
        let promoted = action(
            &mut client,
            LayoutAction::PromoteScratch {
                key: workspace_key,
                surface: project_scratch.surface,
                session: project_scratch.session.id,
                workspace: project,
            },
        );
        assert!(promoted.tree.auxiliary(workspace_key).is_none());
        assert_eq!(
            promoted.tree.active_workspace().unwrap().focused(),
            Some(project_scratch.surface)
        );
        assert_eq!(
            live_surface(&promoted, project_scratch.surface),
            project_scratch.session.id
        );
        let closed = action(
            &mut client,
            LayoutAction::CloseTab {
                workspace: project,
                tab,
            },
        );
        assert!(closed.tree.auxiliary(tab_key).is_none());
        assert_eq!(status(&mut client, tab_scratch.session.id), Status::Running);
        assert!(
            client
                .request(Request::OpenAuxiliary {
                    key: tab_key,
                    cwd: None
                })
                .is_err()
        );

        let Response::Launched(replacement) = client
            .request(Request::OpenAuxiliary {
                key: workspace_key,
                cwd: None,
            })
            .unwrap()
        else {
            panic!("expected new scratch terminal");
        };
        assert_ne!(replacement.session.id, project_scratch.session.id);
        let stale_promotion = LayoutAction::PromoteScratch {
            key: workspace_key,
            surface: replacement.surface,
            session: replacement.session.id,
            workspace: project,
        };
        client
            .request(Request::Terminate {
                id: replacement.session.id,
            })
            .unwrap();
        let mut other = Client::connect(socket).unwrap();
        let Response::Launched(new) = other
            .request(Request::OpenAuxiliary {
                key: workspace_key,
                cwd: None,
            })
            .unwrap()
        else {
            panic!("expected replacement session at the same scope");
        };
        assert_eq!(new.surface, replacement.surface);
        assert_ne!(new.session.id, replacement.session.id);
        let before = tree(&mut client);
        assert!(client.request(Request::Layout(stale_promotion)).is_err());
        let after = tree(&mut client);
        assert_eq!(after.tree.revision, before.tree.revision);
        assert_eq!(after.tree.auxiliary(workspace_key), Some(new.surface));
        assert_eq!(live_surface(&after, new.surface), new.session.id);

        (project, quick, project_scratch)
    })
    .await;
    serve(&socket, move |socket| {
        let mut client = Client::connect(socket).unwrap();
        let current = tree(&mut client);
        assert_eq!(
            current.tree.auxiliary(AuxiliaryKey::Quick),
            Some(quick.surface)
        );
        assert_eq!(
            current.tree.workspace(project).unwrap().focused(),
            Some(promoted.surface)
        );
        assert_eq!(
            live_surface(&current, promoted.surface),
            promoted.session.id
        );
        let Response::Launched(reopened) = client
            .request(Request::OpenAuxiliary {
                key: AuxiliaryKey::Quick,
                cwd: None,
            })
            .unwrap()
        else {
            panic!("expected existing quick terminal");
        };
        assert_eq!(
            (reopened.session.id, reopened.session.pid),
            (quick.session.id, quick.session.pid)
        );
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn passive_preview_keeps_the_controlling_attachment_and_pty_geometry() {
    use tuty_protocol::Size;

    let runtime = support::Runtime::new();
    let socket = runtime.path().join("control.sock");
    serve(&socket, move |socket| {
        let mut controller = Client::connect(socket).unwrap();
        let project = workspace(&mut controller, socket.parent().unwrap());
        let target = launch(&mut controller, project, Placement::Tab);
        let id = target.session.id;
        controller.request(Request::Attach { id }).unwrap();
        let size = Size {
            columns: 112,
            rows: 28,
            ..Size::default()
        };
        controller
            .request(Request::Resize {
                id,
                size: size.clone(),
            })
            .unwrap();
        type_line(&mut controller, id, "printf 'preview marker\\n'; stty size");
        wait_text(&mut controller, id, "28 112");

        let mut observer = Client::connect(socket).unwrap();
        let Response::Preview(frame) = observer
            .request(Request::Preview { id, revision: None })
            .unwrap()
        else {
            panic!("expected preview");
        };
        assert_eq!(frame.columns, 112);
        assert!(frame.lines.len() <= tuty_protocol::Preview::MAX_ROWS);
        let text = frame
            .lines
            .iter()
            .flat_map(|line| line.iter().map(|cell| cell.text.as_str()))
            .collect::<String>();
        assert!(text.contains("preview marker"));
        assert!(
            observer
                .request(Request::Resize {
                    id,
                    size: Size::default()
                })
                .is_err()
        );

        controller
            .request(Request::Input {
                id,
                input: Input::Text("echo still-controlling\r".into()),
            })
            .unwrap();
        wait_text(&mut controller, id, "still-controlling");
        let Response::Screen(screen) = controller
            .request(Request::Screen {
                id,
                revision: None,
                scroll_offset: 0,
            })
            .unwrap()
        else {
            panic!("expected controlling viewport");
        };
        assert_eq!(screen.size, size);
    })
    .await;
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workspace_close_checks_the_entire_snapshot_before_stopping_any_job() {
    let runtime = support::Runtime::new();
    let socket = runtime.path().join("control.sock");
    serve(&socket, |socket| {
        let mut client = Client::connect(socket).unwrap();
        let root = socket.parent().unwrap();
        let id = workspace(&mut client, root);
        let left = launch(&mut client, id, Placement::Tab);
        let tab = tree(&mut client)
            .tree
            .active_workspace()
            .unwrap()
            .active_tab
            .unwrap();
        let right = launch(&mut client, id, Placement::Right { tab });
        type_line(
            &mut client,
            right.session.id,
            "sh -c 'printf \"JOB_%s\\n\" READY; exec sleep 15'",
        );
        wait_text(&mut client, right.session.id, "JOB_READY");
        let before = action(
            &mut client,
            LayoutAction::OpenExtension {
                workspace: id,
                extension: Extension {
                    key: "fixture".into(),
                    title: "Test view".into(),
                },
            },
        );
        let target = before.close_workspace(id).unwrap();
        let response = client
            .request(Request::CloseWorkspace {
                target: target.clone(),
                confirmed: false,
            })
            .unwrap();
        let Response::ConfirmWorkspaceClose {
            target: echoed,
            busy,
        } = response
        else {
            panic!("expected confirmation");
        };
        assert_eq!(echoed, target);
        assert!(busy.contains(&right.session.id));
        assert_eq!(tree(&mut client).tree.revision, before.tree.revision);
        let extra = launch(&mut client, id, Placement::Tab);
        assert!(
            client
                .request(Request::CloseWorkspace {
                    target,
                    confirmed: true
                })
                .is_err()
        );
        let sessions = [left.session.id, right.session.id, extra.session.id];
        for session in sessions {
            assert!(matches!(status(&mut client, session), Status::Running));
        }
        let other_root = root.join("other");
        std::fs::create_dir(&other_root).unwrap();
        let other = workspace(&mut client, &other_root);
        let survivor = launch(&mut client, other, Placement::Tab);
        let target = tree(&mut client).close_workspace(id).unwrap();
        let Response::Layout(after) = client
            .request(Request::CloseWorkspace {
                target,
                confirmed: true,
            })
            .unwrap()
        else {
            panic!("expected layout")
        };
        assert_eq!(after.tree.active, Some(other));
        assert!(after.tree.workspace(id).is_none());
        assert_eq!(after.surfaces.len(), 1);
        assert_eq!(live_surface(&after, survivor.surface), survivor.session.id);
        for session in sessions {
            wait_exit(&mut client, session);
        }
        assert!(matches!(
            status(&mut client, survivor.session.id),
            Status::Running
        ));
        let target = after.close_workspace(other).unwrap();
        client
            .request(Request::CloseWorkspace {
                target,
                confirmed: true,
            })
            .unwrap();
        assert!(tree(&mut client).tree.workspaces.is_empty());
        let empty = workspace(&mut client, root);
        let target = tree(&mut client).close_workspace(empty).unwrap();
        client
            .request(Request::CloseWorkspace {
                target,
                confirmed: false,
            })
            .unwrap();
        assert!(tree(&mut client).tree.active.is_none());
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn selected_tabs_recheck_every_binding_after_busy_confirmation() {
    let runtime = support::Runtime::new();
    let socket = runtime.path().join("control.sock");
    serve(&socket, |socket| {
        let mut client = Client::connect(socket).unwrap();
        let mut other = Client::connect(socket).unwrap();
        let ws = workspace(&mut client, socket.parent().unwrap());
        let first = launch(&mut client, ws, Placement::Tab);
        let second = launch(&mut client, ws, Placement::Tab);
        type_line(
            &mut client,
            first.session.id,
            "sh -c 'printf JOB_%s READY; exec sleep 15'",
        );
        wait_text(&mut client, first.session.id, "JOB_READY");
        let before = tree(&mut client);
        let targets = before.close_workspace(ws).unwrap().targets;
        let Response::ConfirmSelectedTabs {
            targets: echoed,
            busy,
        } = client
            .request(Request::CloseSelectedTabs {
                targets: targets.clone(),
                confirmed: false,
            })
            .unwrap()
        else {
            panic!("expected confirmation")
        };
        assert_eq!(echoed, targets);
        assert!(busy.contains(&first.session.id));
        assert_eq!(tree(&mut client).tree.revision, before.tree.revision);
        let reject = |client: &mut Client, targets| {
            assert!(
                client
                    .request(Request::CloseSelectedTabs {
                        targets,
                        confirmed: true
                    })
                    .is_err()
            );
        };
        reject(&mut client, vec![targets[0].clone(); 2]);
        let mut stale = targets.clone();
        stale[1].bindings[0].1 = Some(first.session.id);
        reject(&mut client, stale);
        let mut pane = targets.clone();
        pane[1].pane = Some(second.surface);
        reject(&mut client, pane);
        action(
            &mut other,
            LayoutAction::SetWorkspaceCollapsed {
                workspace: ws,
                collapsed: true,
            },
        );
        reject(&mut client, targets.clone());
        action(
            &mut other,
            LayoutAction::SetWorkspaceCollapsed {
                workspace: ws,
                collapsed: false,
            },
        );
        let peer = launch(
            &mut other,
            ws,
            Placement::Right {
                tab: targets[1].tab.unwrap(),
            },
        );
        let changed = tree(&mut other);
        reject(&mut client, targets);
        assert_eq!(tree(&mut client).tree.revision, changed.tree.revision);
        for id in [first.session.id, second.session.id, peer.session.id] {
            assert!(matches!(status(&mut client, id), Status::Running));
        }
    })
    .await;
}
