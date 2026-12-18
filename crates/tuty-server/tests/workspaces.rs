//! Exercise workspace mutations through IPC and check the same store through a server restart.
use std::{
    os::unix::fs::PermissionsExt,
    path::Path,
    time::{Duration, Instant},
};
use tuty_client::Client;
use tuty_protocol::{
    Input, Launch, LaunchInfo, Layout, LayoutAction, Placement, Request, Response, Status,
    SurfaceId, WorkspaceId,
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
async fn serve(socket: &Path, workflow: impl FnOnce(&Path) + Send + 'static) {
    let socket = socket.to_path_buf();
    std::fs::set_permissions(
        socket.parent().unwrap(),
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    let server = tuty_server::Server::bind(&socket).unwrap();
    let (stop, signal) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(server.run(async {
        let _ = signal.await;
    }));
    let result = tokio::task::spawn_blocking(move || workflow(&socket)).await;
    stop.send(()).unwrap();
    server.await.unwrap().unwrap();
    result.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workspace_moves_preserve_identity_and_restart_restores_layout() {
    let runtime = tempfile::tempdir_in("/tmp").unwrap();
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
        let shown = action(
            &mut client,
            LayoutAction::Overlay {
                workspace: a,
                visible: Some(true),
            },
        );
        assert_eq!(
            shown.tree.active_workspace().unwrap().focused(),
            Some(build.surface)
        );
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
        let overlay = action(
            &mut client,
            LayoutAction::Move {
                surface: build.surface,
                placement: Placement::Overlay,
            },
        );
        let selected = overlay.tree.active_workspace().unwrap();
        assert!(selected.overlay_visible);
        assert_eq!(selected.focused(), Some(build.surface));
        assert_eq!(live_surface(&overlay, build.surface), build.session.id);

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
        let hidden = action(
            &mut client,
            LayoutAction::Overlay {
                workspace: a,
                visible: Some(false),
            },
        );
        assert_eq!(
            hidden.tree.active_workspace().unwrap().focused(),
            Some(other.surface)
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
        assert!(layout.surfaces.iter().all(|surface| surface.session.is_none()));
        assert!(matches!(client.request(Request::List).unwrap(), Response::Sessions(items) if items.is_empty()));
    }).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restored_surface_keeps_directory_and_gets_a_new_session() {
    let runtime = tempfile::tempdir_in("/tmp").unwrap();
    let project = tempfile::tempdir_in("/tmp").unwrap();
    let root = project.path().canonicalize().unwrap();
    let given_root = root.clone();
    let socket = runtime.path().join("control.sock");
    let (send, receive) = std::sync::mpsc::channel();
    serve(&socket, move |socket| {
        let mut client = Client::connect(socket).unwrap();
        let workspace = workspace(&mut client, &given_root);
        let info = launch(&mut client, workspace, Placement::Tab);
        send.send((info.surface, info.session.id)).unwrap();
    })
    .await;
    let (surface, old_id) = receive.recv_timeout(Duration::from_secs(2)).unwrap();
    serve(&socket, move |socket| {
        let mut client = Client::connect(socket).unwrap();
        assert!(client.request(Request::Attach { id: old_id }).is_err());
        let saved = tree(&mut client);
        assert_eq!(saved.surface(surface).unwrap().directory, root);
        assert_eq!(saved.surface(surface).unwrap().session, None);
        let Response::Launched(first) = client.request(Request::Restore { surface }).unwrap()
        else {
            panic!("expected restored session");
        };
        let Response::Launched(again) = client.request(Request::Restore { surface }).unwrap()
        else {
            panic!("expected existing session");
        };
        assert_ne!(first.session.id, old_id);
        assert_eq!(again.session.id, first.session.id);
        assert_eq!(first.session.cwd, root);
        let id = first.session.id;
        client.request(Request::Attach { id }).unwrap();
        client
            .request(Request::Input {
                id,
                input: Input::Text("printf 'RESTORED_%s\\n' SHELL\r".into()),
            })
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let Response::Screen(screen) = client
                .request(Request::Screen {
                    id,
                    revision: None,
                    scroll_offset: 0,
                })
                .unwrap()
            else {
                panic!("expected screen");
            };
            let content: String = screen.cells.iter().map(|cell| cell.text.as_str()).collect();
            if content.contains("RESTORED_SHELL") {
                break;
            }
            assert!(Instant::now() < deadline, "restored shell did not respond");
            std::thread::sleep(Duration::from_millis(20));
        }
        client.request(Request::Terminate { id }).unwrap();
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn newly_started_shell_can_be_terminated_before_it_renders() {
    let runtime = tempfile::tempdir_in("/tmp").unwrap();
    let socket = runtime.path().join("control.sock");
    serve(&socket, move |socket| {
        let mut client = Client::connect(socket).unwrap();
        let workspace = workspace(&mut client, socket.parent().unwrap());
        for _ in 0..5 {
            let Response::Launched(info) = client
                .request(Request::Launch(Launch {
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
