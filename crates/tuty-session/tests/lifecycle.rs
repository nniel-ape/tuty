//! Public workflows against isolated sockets and real PTYs.
mod support;

use std::{
    path::Path,
    time::{Duration, Instant},
};
use tuty_client::Client;
use tuty_protocol::{
    Create, Input, Request, Response, Rgb, SessionId, Size, Status, TerminalPalette,
};

async fn with_server(test: impl FnOnce(&Path) + Send + 'static) {
    with_terminals(move |path, _| test(path)).await
}

async fn with_terminals(test: impl FnOnce(&Path, tuty_workspace::Terminals) + Send + 'static) {
    let temp = support::Runtime::new();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let path = temp.path().join("control.sock");
    let server = support::service(&path);
    let terminals = server.terminals();
    let (stop, shutdown) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(server.run(async {
        let _ = shutdown.await;
    }));
    let result = tokio::task::spawn_blocking(move || test(&path, terminals)).await;
    let _ = stop.send(());
    task.await.unwrap().unwrap();
    result.unwrap();
}
fn create(client: &mut Client, program: &str, args: &[&str]) -> tuty_protocol::SessionInfo {
    let Response::Created(info) = client
        .request(Request::Create(Create {
            cwd: std::env::temp_dir(),
            program: Some(program.into()),
            args: args.iter().map(|s| s.to_string()).collect(),
            size: Size::default(),
        }))
        .unwrap()
    else {
        panic!("expected created")
    };
    info
}
fn wait_screen(
    client: &mut Client,
    id: SessionId,
    condition: impl Fn(&tuty_protocol::Screen) -> bool,
) -> tuty_protocol::Screen {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let Response::Screen(screen) = client
            .request(Request::Screen {
                id,
                revision: None,
                scroll_offset: 0,
            })
            .unwrap()
        else {
            panic!("expected screen")
        };
        if condition(&screen) {
            return screen;
        }
        assert!(Instant::now() < deadline, "screen condition timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}
fn text(screen: &tuty_protocol::Screen) -> String {
    screen.cells.iter().map(|c| c.text.as_str()).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_find_returns_the_selected_history_viewport() {
    with_terminals(|path, terminals| {
        let mut client = Client::connect(path).unwrap();
        let id = create(
            &mut client,
            "/bin/sh",
            &[
                "-c",
                "echo first-needle; seq 100; echo second-needle; seq 100; echo READY; read line",
            ],
        )
        .id;
        client.request(Request::Attach { id }).unwrap();
        wait_screen(&mut client, id, |s| text(s).contains("READY"));
        for (index, line) in [(0, "first-needle"), (1, "second-needle")] {
            let hits = terminals
                .find(
                    id,
                    tuty_session::Find {
                        text: "needle".into(),
                        sensitive: false,
                        index,
                    },
                )
                .unwrap();
            assert_eq!((hits.index, hits.count), (index, 2));
            let screen = hits.viewport.unwrap();
            assert_eq!(screen.revision, hits.revision);
            assert_eq!(screen.scroll_offset, hits.offset);
            let &(start, end, _) = hits.spans.iter().find(|span| span.2).unwrap();
            let row = start / usize::from(screen.size.columns);
            assert!(text(&screen)[row * usize::from(screen.size.columns)..].starts_with(line));
            assert_eq!(&text(&screen)[start..=end], "needle");
        }
        client.request(Request::Terminate { id }).unwrap();
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resize_rejects_one_column_and_transfers_the_largest_screen() {
    with_server(|path| {
        let mut client = Client::connect(path).unwrap();
        let id = create(&mut client, "/bin/cat", &[]).id;
        client.request(Request::Attach { id }).unwrap();
        let resize = |columns, rows| Request::Resize {
            id,
            size: Size {
                columns,
                rows,
                ..Size::default()
            },
        };
        assert!(client.request(resize(1, 24)).is_err());
        client.request(resize(Size::MIN_COLUMNS, 2)).unwrap();
        client
            .request(Request::Input {
                id,
                input: Input::Text("界".into()),
            })
            .unwrap();
        wait_screen(&mut client, id, |s| s.size.columns == 2 && s.cells[0].wide);
        client
            .request(resize(Size::MAX_COLUMNS, Size::MAX_ROWS))
            .unwrap();
        let screen = wait_screen(&mut client, id, |s| s.size.columns == Size::MAX_COLUMNS);
        assert_eq!(
            screen.cells.len(),
            usize::from(Size::MAX_COLUMNS) * usize::from(Size::MAX_ROWS)
        );
        client.request(Request::Terminate { id }).unwrap();
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn process_survives_disconnect_and_replies_without_gui() {
    with_server(|path|{
 let mut control=Client::connect(path).unwrap();
 let info=create(&mut control,"/usr/bin/python3",&["-c","import os,tty; tty.setraw(0); print('READY',flush=True); os.write(1,b'\\x1b[6n'); reply=b''\nwhile not reply.endswith(b'R'): reply+=os.read(0,1)\nprint('REPLIED',flush=True)\nwhile True:\n b=os.read(0,1)\n if b==b'x': print('SAME_PROCESS',flush=True)"]);
 // No attachment exists while the program waits for the terminal's DSR response.
 control.request(Request::Attach{id:info.id}).unwrap();
 wait_screen(&mut control,info.id,|s|text(s).contains("REPLIED"));
 let mut competitor=Client::connect(path).unwrap();assert!(competitor.request(Request::Attach{id:info.id}).is_err());
 drop(control);
 let deadline=Instant::now()+Duration::from_secs(2);
 loop {if competitor.request(Request::Attach{id:info.id}).is_ok(){break;}assert!(Instant::now()<deadline);std::thread::yield_now();}
 competitor.request(Request::Input{id:info.id,input:Input::Text("x".into())}).unwrap();
 wait_screen(&mut competitor,info.id,|s|text(s).contains("SAME_PROCESS"));
 let Response::Sessions(items)=competitor.request(Request::List).unwrap() else {panic!()};assert_eq!(items[0].pid,info.pid);
 competitor.request(Request::Resize{id:info.id,size:Size{columns:100,rows:30,..Size::default()}}).unwrap();
 wait_screen(&mut competitor,info.id,|s|s.size.columns==100&&s.size.rows==30);
 competitor.request(Request::Terminate{id:info.id}).unwrap();
 wait_screen(&mut competitor,info.id,|s|matches!(s.status,Status::Exited{..}));
 assert!(competitor.request(Request::Input{id:info.id,input:Input::Text("never".into())}).is_err());
 assert!(competitor.request(Request::Terminate{id:SessionId::new()}).is_err());
 }).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn controlling_view_sets_the_palette_reported_by_the_pty() {
    with_server(|path| {
        let mut controller = Client::connect(path).unwrap();
        let program = r#"import os, tty
tty.setraw(0)
os.write(1, b'READY\r\n')
while os.read(0, 1) == b'x':
    os.write(1, b'\x1b]11;?\x07')
    data = b''
    while not data.endswith(b'\x07'):
        data += os.read(0, 1)
    os.write(1, data[2:-1] + b'\r\n')
"#;
        let info = create(&mut controller, "/usr/bin/python3", &["-c", program]);
        let id = info.id;
        let palette = TerminalPalette {
            foreground: Rgb(0x26, 0x2a, 0x33),
            background: Rgb(0xf8, 0xf9, 0xfc),
            cursor: Rgb(0x26, 0x2a, 0x33),
            ansi: [Rgb(1, 2, 3); 16],
        };
        let request = Request::SetTerminalPalette { id, palette };
        assert!(controller.request(request.clone()).is_err());
        controller.request(Request::Attach { id }).unwrap();
        wait_screen(&mut controller, id, |screen| text(screen).contains("READY"));
        controller.request(request).unwrap();
        controller
            .request(Request::Input {
                id,
                input: Input::Text("x".into()),
            })
            .unwrap();
        wait_screen(&mut controller, id, |screen| {
            text(screen).contains("rgb:f8f8/f9f9/fcfc")
        });

        controller.request(Request::Detach).unwrap();
        let mut next = Client::connect(path).unwrap();
        next.request(Request::Attach { id }).unwrap();
        next.request(Request::Input {
            id,
            input: Input::Text("x".into()),
        })
        .unwrap();
        wait_screen(&mut next, id, |screen| {
            text(screen).contains("rgb:1e1e/2121/2727")
        });
        next.request(Request::Terminate { id }).unwrap();
    })
    .await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn natural_exit_preserves_screen_and_terminal_modes() {
    with_server(|path|{
 let mut client=Client::connect(path).unwrap();let info=create(&mut client,"/bin/sh",&["-c","printf '\\033[?1049h\\033[31mFINAL'; exit 7"]);
 client.request(Request::Attach{id:info.id}).unwrap();
 let screen=wait_screen(&mut client,info.id,|s|matches!(s.status,Status::Exited{code:7}));
 assert!(text(&screen).contains("FINAL"));assert!(screen.modes.alternate_screen);assert!(screen.cells[0].foreground.0>screen.cells[0].foreground.1);
 assert!(matches!(client.request(Request::Screen{id:info.id,revision:Some(screen.revision),scroll_offset:0}).unwrap(),Response::Unchanged));
 assert!(client.request(Request::Copy{id:info.id,revision:screen.revision-1,scroll_offset:0,start:0,end:4}).is_err());
 assert!(matches!(client.request(Request::Copy{id:info.id,revision:screen.revision,scroll_offset:0,start:0,end:4}).unwrap(),Response::Text(s) if s=="FINAL"));
 }).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_gui_does_not_block_sustained_output() {
    with_server(|path| {
        let marker = path.parent().unwrap().join("drained");
        let command = format!(
            "head -c 2097152 /dev/zero | tr '\\000' x; printf done > '{}'; sleep 60",
            marker.display()
        );
        let mut client = Client::connect(path).unwrap();
        let info = create(&mut client, "/bin/sh", &["-c", &command]);
        let deadline = Instant::now() + Duration::from_secs(8);
        while !marker.exists() {
            assert!(Instant::now() < deadline, "PTY output stalled without GUI");
            std::thread::sleep(Duration::from_millis(5));
        }
        client.request(Request::Attach { id: info.id }).unwrap();
        let screen = wait_screen(&mut client, info.id, |s| s.history_lines > 0);
        assert!(screen.history_lines <= 10000);
        client.request(Request::Terminate { id: info.id }).unwrap();
    })
    .await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_owner_and_private_socket() {
    with_server(|path| {
        use std::os::unix::fs::PermissionsExt;
        assert!(tuty_workspace::Server::bind(path).is_err());
        assert_eq!(
            std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let mut bad = std::os::unix::net::UnixStream::connect(path).unwrap();
        use std::io::{Read, Write};
        let body = br#"{"operation":"hello","arguments":{"version":999}}"#;
        bad.write_all(&(body.len() as u32).to_be_bytes()).unwrap();
        bad.write_all(body).unwrap();
        let mut size = [0; 4];
        bad.read_exact(&mut size).unwrap();
        let mut bytes = vec![0; u32::from_be_bytes(size) as usize];
        bad.read_exact(&mut bytes).unwrap();
        assert!(matches!(
            serde_json::from_slice::<Response>(&bytes).unwrap(),
            Response::Error {
                code: tuty_protocol::ErrorCode::IncompatibleVersion,
                ..
            }
        ));
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn blocked_input_is_bounded_and_can_be_terminated() {
    with_server(|path| {
        let mut client = Client::connect(path).unwrap();
        let info = create(
            &mut client,
            "/usr/bin/python3",
            &[
                "-c",
                "import tty,time; tty.setraw(0); print('READY',flush=True); time.sleep(60)",
            ],
        );
        client.request(Request::Attach { id: info.id }).unwrap();
        wait_screen(&mut client, info.id, |s| text(s).contains("READY"));
        let mut refused = false;
        for _ in 0..100 {
            if let Err(error) = client.request(Request::Input {
                id: info.id,
                input: Input::Text("x".repeat(65536)),
            }) {
                assert_eq!(
                    error
                        .downcast_ref::<tuty_client::RemoteError>()
                        .unwrap()
                        .code,
                    tuty_protocol::ErrorCode::QueueFull
                );
                refused = true;
                break;
            }
        }
        assert!(refused, "a non-reading child must bound accepted input");
        client.request(Request::Terminate { id: info.id }).unwrap();
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn long_runtime_and_other_profiles_keep_independent_terminal_endpoints() {
    let runtime = support::Runtime::new();
    let long = runtime
        .path()
        .join("a-very-long-runtime-name-used-to-reproduce-the-macos-limit");
    let other = runtime.path().join("other");
    for directory in [&long, &other] {
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(directory)
            .unwrap();
    }
    use std::os::unix::fs::DirBuilderExt;
    let first = long.join("control.sock");
    let second = other.join("control.sock");
    let (shutdown, done) = tokio::sync::oneshot::channel();
    let service = tokio::spawn(support::service(&first).run(async {
        let _ = done.await;
    }));
    let socket = first.clone();
    let original = tokio::task::spawn_blocking(move || {
        create(&mut Client::connect(&socket).unwrap(), "/bin/sh", &[])
    })
    .await
    .unwrap();
    shutdown.send(()).unwrap();
    service.await.unwrap().unwrap();
    let (shutdown, done) = tokio::sync::oneshot::channel();
    let service = tokio::spawn(support::service(&first).run(async {
        let _ = done.await;
    }));
    let copied = other.join("sessions");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&copied)
        .unwrap();
    for entry in std::fs::read_dir(long.join("sessions")).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), copied.join(entry.file_name())).unwrap();
    }
    let (stop_other, done) = tokio::sync::oneshot::channel();
    let other_service = tokio::spawn(support::service(&second).run(async {
        let _ = done.await;
    }));
    let checks = tokio::task::spawn_blocking(move || {
        let mut client = Client::connect(&first).unwrap();
        let reply = client.request(Request::List).unwrap();
        let mut other = Client::connect(&second).unwrap();
        let independent = other.request(Request::List).unwrap();
        client.request(Request::SessionInput {
            id: original.id,
            input: Input::Text("printf 'ORIGINAL_%s\\n' INTACT\r".into()),
        }).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let text = client.request(Request::SessionText { id: original.id, scroll_offset: 0 }).unwrap();
            if matches!(text, Response::Text(text) if text.contains("ORIGINAL_INTACT")) {
                break;
            }
            assert!(Instant::now() < deadline, "opening a copied profile broke the original terminal");
            std::thread::sleep(Duration::from_millis(10));
        }
        client.request(Request::Terminate { id: original.id }).unwrap();
        assert!(matches!(reply, Response::Sessions(items) if items.iter().any(|item| item.id == original.id && item.pid == original.pid)));
        assert!(matches!(independent, Response::Sessions(items) if items.is_empty()));
    }).await;
    shutdown.send(()).unwrap();
    stop_other.send(()).unwrap();
    service.await.unwrap().unwrap();
    other_service.await.unwrap().unwrap();
    checks.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exited_screen_reports_only_the_retained_viewport() {
    with_server(|path| {
        let mut client = Client::connect(path).unwrap();
        let info = create(&mut client, "/bin/sh", &["-c", "seq 1 100"]);
        client.request(Request::Attach { id: info.id }).unwrap();
        let screen = wait_screen(&mut client, info.id, |screen| {
            matches!(screen.status, Status::Exited { .. }) && screen.history_lines == 0
        });
        let reply = client
            .request(Request::Screen {
                id: info.id,
                revision: Some(screen.revision.wrapping_sub(1)),
                scroll_offset: 0,
            })
            .unwrap();
        assert!(matches!(reply, Response::Screen(archived)
            if archived.revision == screen.revision && archived.history_lines == 0));
        let saved = client
            .request(Request::SessionText {
                id: info.id,
                scroll_offset: 40,
            })
            .unwrap();
        assert!(matches!(saved, Response::Text(text) if text.contains("100")));
        assert!(matches!(
            client
                .request(Request::Screen {
                    id: info.id,
                    revision: Some(screen.revision),
                    scroll_offset: 0,
                })
                .unwrap(),
            Response::Unchanged
        ));
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn paused_helper_stays_owned_and_lost_helper_reports_failure() {
    use nix::{
        sys::signal::{Signal, kill},
        unistd::Pid,
    };
    use std::os::unix::fs::PermissionsExt;

    let runtime = support::Runtime::new();
    std::fs::set_permissions(runtime.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let socket = runtime.path().join("control.sock");
    let helper = runtime.path().join("helper");
    let pid_path = runtime.path().join("helper.pid");
    let script = format!(
        "#!/bin/sh\nprintf '%s' \"$$\" > '{}'\nexec '{}' \"$@\"\n",
        pid_path.display(),
        env!("CARGO_BIN_EXE_tuty-session"),
    );
    std::fs::write(&helper, script).unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut service = support::service(&socket);
    service.set_session_executable(helper);
    let (shutdown, done) = tokio::sync::oneshot::channel();
    let service = tokio::spawn(service.run(async {
        let _ = done.await;
    }));
    let checks = tokio::task::spawn_blocking(move || {
        let mut client = Client::connect(&socket).unwrap();
        let info = create(&mut client, "/bin/sleep", &["2"]);
        let pid = Pid::from_raw(std::fs::read_to_string(pid_path).unwrap().parse().unwrap());
        kill(pid, Signal::SIGSTOP).unwrap();
        struct Resume(Pid);
        impl Drop for Resume {
            fn drop(&mut self) {
                let _ = kill(self.0, Signal::SIGCONT);
            }
        }
        let resume = Resume(pid);
        let input = || Request::SessionInput {
            id: info.id,
            input: Input::Text("x".into()),
        };
        let unavailable = client.request(input()).unwrap_err();
        assert!(unavailable.to_string().contains("SessionUnavailable"));
        let Response::Sessions(items) = client.request(Request::List).unwrap() else {
            panic!("expected sessions")
        };
        assert_eq!(items[0].status, Status::Running);
        kill(pid, Signal::SIGKILL).unwrap();
        drop(resume);
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let Response::Sessions(items) = client.request(Request::List).unwrap() else {
                panic!("expected sessions")
            };
            if matches!(items[0].status, Status::Failed { .. }) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "lost terminal owner remained running"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    })
    .await;
    shutdown.send(()).unwrap();
    service.await.unwrap().unwrap();
    checks.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn paused_display_does_not_block_input_or_release_control() {
    use tuty_session::LiveCommand;
    with_terminals(|path, terminals| {
        let mut client = Client::connect(path).unwrap();
        let id = create(&mut client, "/bin/sh", &[]).id;
        let lease = terminals.attach(id).unwrap();
        assert!(client.request(Request::Attach { id }).is_err());
        let (mut channel, paused) = lease.session.interactive().unwrap();
        channel
            .send(LiveCommand::Resize(Size {
                columns: Size::MAX_COLUMNS,
                rows: Size::MAX_ROWS,
                ..Size::default()
            }))
            .unwrap();
        let marker = path.with_file_name("received");
        let text = format!("echo ok > '{}'\r", marker.display());
        channel
            .send(LiveCommand::InputBatch(vec![(Input::Text(text), 1)]))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !marker.exists() {
            assert!(Instant::now() < deadline, "input stalled behind display");
            std::thread::sleep(Duration::from_millis(5));
        }
        drop((channel, paused, lease));
        client.request(Request::Attach { id }).unwrap();
        client.request(Request::Terminate { id }).unwrap();
    })
    .await;
}
