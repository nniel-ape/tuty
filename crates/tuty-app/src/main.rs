//! Native terminal client; all process and socket work belongs to the worker.
mod command_history;
mod connection;
mod quick;
mod runtime_file;
mod settings;
mod terminal;
#[cfg(target_os = "macos")]
mod termination;
mod workspace;
use anyhow::Result;
use clap::Parser;
use gpui_kit::*;
use std::{collections::HashMap, path::PathBuf};
use terminal::TerminalView;
use tokio::sync::{mpsc, oneshot};
use tuty_protocol::{ErrorCode, SessionId};
#[derive(Parser)]
#[command(version)]
struct Options {
    #[arg(long)]
    socket: Option<PathBuf>,
    #[arg(long)]
    session: Option<SessionId>,
    #[arg(long, hide = true)]
    start_without_window: bool,
}
actions!(
    tuty,
    [Quit, CloseWindow, CloseWorkspaceWindow, OpenWorkspace]
);
use gpui_kit::component::input::{Copy, Paste, SelectAll as SelectScreen};
use workspace::{NewTab as NewSession, Reconnect, Terminate};
// Keep native verification windows off the desktop. GPUI still renders
// their frames on demand through the debug driver.
fn background_test() -> bool {
    cfg!(all(debug_assertions, feature = "ui-driver"))
        && std::env::var_os("TUTY_TEST_HIDDEN").is_some()
        && std::env::var_os("GPUI_KIT_DRIVER").is_some()
}

// Close views after confirmation so their LSP senders can drain. Keep the
// process alive until accepted Git work and settings writes finish.
fn quit(cx: &mut App) {
    let service = cx.global_mut::<LocalApp>().service.take();
    if let Some((stop, done)) = service {
        cx.defer(move |cx| {
            let writes = settings::drain_writes(cx);
            let history = command_history::drain(cx);
            let scenes = workspace::scenes::drain(cx);
            let servers = tuty_editor::shutdown_language_servers(cx);
            let git = tuty_git::drain_writes(cx);
            for handle in cx.windows() {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            }
            cx.spawn(async move |cx| {
                tokio::join!(writes, servers, git, async {
                    tokio::join!(history, scenes);
                    let _ = stop.send(());
                    let _ = done.await;
                });
                #[cfg(target_os = "macos")]
                if termination::finish() {
                    return;
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }
}

fn request_quit(_: &Quit, cx: &mut App) {
    let app = cx.global_mut::<LocalApp>();
    if app.quitting {
        return;
    }
    app.quitting = true;
    cx.defer(|cx| {
        let app = cx.global::<LocalApp>();
        if let Some((handle, owner)) = app.windows.get(&None).copied().zip(app.workspace.clone()) {
            let prepared = handle
                .update(cx, |_, window, cx| {
                    owner
                        .update(cx, |view, cx| view.close_with_extensions(None, window, cx))
                        .is_ok()
                })
                .unwrap_or(false);
            if prepared {
                return;
            }
        }
        quit(cx);
    });
}

fn cancel_quit(cx: &mut App) {
    cx.global_mut::<LocalApp>().quitting = false;
    #[cfg(target_os = "macos")]
    termination::cancel();
}

type WindowTask = Task<Result<(AnyWindowHandle, Entity<AppView>)>>;
type Service = (oneshot::Sender<()>, oneshot::Receiver<()>);

type ProjectRequests = tokio::sync::watch::Receiver<Option<tuty_workspace::ProjectNavigation>>;
struct Terminals(tuty_workspace::Terminals);
impl Global for Terminals {}
struct LocalApp {
    project_requests: ProjectRequests,
    path: PathBuf,
    requests: mpsc::Sender<tuty_workspace::OpenWindow>,
    windows: HashMap<Option<SessionId>, AnyWindowHandle>,
    workspace: Option<WeakEntity<workspace::WorkspaceView>>,
    quitting: bool,
    service: Option<Service>,
}
impl Global for LocalApp {}

fn start_service(
    path: PathBuf,
    requests: mpsc::Sender<tuty_workspace::OpenWindow>,
) -> Result<(Service, Terminals, ProjectRequests)> {
    let (ready, startup) = std::sync::mpsc::sync_channel(1);
    let (stop, shutdown) = oneshot::channel();
    let (finished, done) = oneshot::channel();
    std::thread::Builder::new()
        .name("workspace service".into())
        .spawn(move || {
            let run = || -> Result<()> {
                let runtime = tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()?;
                runtime.block_on(async move {
                    let absolute = std::env::current_dir()?.join(&path);
                    let config = std::env::var_os("TUTY_CONFIG")
                        .map(PathBuf::from)
                        .or_else(|| {
                            let home = PathBuf::from(std::env::var_os("HOME")?);
                            let support = home.join("Library/Application Support/Tuty");
                            (absolute == support.join("local-v2/control.sock"))
                                .then(|| support.join("config.toml"))
                        });
                    let mut service = match tuty_workspace::Server::bind_with_config(&path, config)
                    {
                        Ok(service) => service,
                        Err(error) => {
                            let _ = ready.send(Err(error));
                            return Ok(());
                        }
                    };
                    service.set_window_requests(requests);
                    let _ = ready.send(Ok((
                        Terminals(service.terminals()),
                        service.project_navigation(),
                    )));
                    service
                        .run(async {
                            let _ = shutdown.await;
                        })
                        .await
                })
            };
            if let Err(error) = run() {
                eprintln!("workspace service: {error:#}");
            }
            let _ = finished.send(());
        })?;
    let (terminals, navigation) = startup.recv()??;
    Ok(((stop, done), terminals, navigation))
}

fn enqueue_workspace(cx: &mut App) {
    let (reply, _) = oneshot::channel();
    let _ = cx
        .global::<LocalApp>()
        .requests
        .try_send(tuty_workspace::OpenWindow {
            session: None,
            controlled: false,
            reply,
        });
}

fn main() -> Result<()> {
    let options = Options::parse();
    let path = options
        .socket
        .map_or_else(tuty_client::default_socket, Ok)?;
    let (requests, mut windows) = mpsc::channel::<tuty_workspace::OpenWindow>(16);
    let (service, terminals, project_requests) = match start_service(path.clone(), requests.clone())
    {
        Ok(service) => service,
        Err(_) if tuty_client::Client::connect(&path).is_ok() => {
            if !options.start_without_window {
                tuty_client::request_window(&path, options.session)?;
            }
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    #[cfg(target_os = "macos")]
    let mut system_quit = termination::install()?;
    let history_path = runtime_file::path_for(&path, "command-history.json");
    let history = history_path
        .as_deref()
        .map(command_history::History::load)
        .unwrap_or_default();
    let scenes = workspace::scenes::Store::load(&path);
    let app = application().with_assets(assets::AllAssets);
    app.on_reopen(enqueue_workspace);
    app.run(move |cx| {
        init(cx);
        history.install(history_path, cx);
        scenes.install(cx);
        terminal::bind_input(cx);
        let startup = settings::Startup::load();
        workspace::contributions::start(path.clone(), startup.enabled_extensions(), cx);
        cx.set_global(terminals);
        cx.set_global(terminal::Zoom::default());
        cx.set_global(LocalApp {
            project_requests,
            path,
            requests,
            windows: HashMap::new(),
            workspace: None,
            quitting: false,
            service: Some(service),
        });
        quick::init(startup.quick_shortcut(), cx);
        if background_test() {
            cx.set_prompt_builder(fallback_prompt_renderer);
        }
        #[cfg(target_os = "macos")]
        cx.spawn(async move |cx| {
            while system_quit.recv().await.is_some() {
                cx.update(|cx| cx.dispatch_action(&Quit));
            }
        })
        .detach();
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-w", CloseWindow, None),
            KeyBinding::new("cmd-shift-w", CloseWorkspaceWindow, None),
            KeyBinding::new("cmd-shift-n", OpenWorkspace, None),
            KeyBinding::new("cmd-c", Copy, Some("Terminal")),
            KeyBinding::new("cmd-v", Paste, Some("Terminal")),
            KeyBinding::new("cmd-a", SelectScreen, Some("Terminal")),
        ]);
        workspace::bind(cx);
        cx.on_action(|_: &OpenWorkspace, cx| enqueue_workspace(cx));
        cx.on_action(request_quit);
        cx.set_menus(workspace::menus(false));
        if !options.start_without_window {
            let (reply, _) = oneshot::channel();
            let _ = cx
                .global::<LocalApp>()
                .requests
                .try_send(tuty_workspace::OpenWindow {
                    session: options.session,
                    controlled: false,
                    reply,
                });
        }
        cx.spawn(async move |cx| {
            while let Some(tuty_workspace::OpenWindow {
                session,
                controlled,
                reply,
            }) = windows.recv().await
            {
                let task = cx.update(|cx| {
                    let app = cx.global::<LocalApp>();
                    if app.quitting {
                        return Err((ErrorCode::GuiUnavailable, "Tuty is quitting".into()));
                    }
                    let path = app.path.clone();
                    if let Some(handle) = app.windows.get(&session).copied()
                        && handle
                            .update(cx, |_, window, _| window.activate_window())
                            .is_ok()
                    {
                        return Ok(None);
                    }
                    if controlled {
                        return Err((
                            ErrorCode::Busy,
                            "session already has a controlling window".into(),
                        ));
                    }
                    show_window(path, session, cx)
                        .map(Some)
                        .map_err(|error| (ErrorCode::Internal, format!("{error:#}")))
                });
                let result = match task {
                    Ok(Some(task)) => match task.await {
                        Ok((handle, view)) => {
                            cx.update(|cx| {
                                let workspace =
                                    view.read(cx).workspace.as_ref().map(Entity::downgrade);
                                let app = cx.global_mut::<LocalApp>();
                                app.windows.insert(session, handle);
                                if session.is_none() {
                                    app.workspace = workspace;
                                }
                            });
                            Ok(())
                        }
                        Err(error) => Err((ErrorCode::Internal, format!("{error:#}"))),
                    },
                    Ok(None) => Ok(()),
                    Err(error) => Err(error),
                };
                let _ = reply.send(result);
            }
        })
        .detach();
        if !background_test() {
            cx.activate(true);
        }
    });
    Ok(())
}

fn show_window(path: PathBuf, session: Option<SessionId>, cx: &mut App) -> Result<WindowTask> {
    let cwd = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or(std::env::current_dir()?);
    Ok(open_window(
        WindowOptions {
            show: !background_test(),
            focus: !background_test(),
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1000.), px(700.)),
                cx,
            ))),
            titlebar: Some(TitlebarOptions {
                title: Some("Tuty".into()),
                appears_transparent: session.is_none(),
                traffic_light_position: session.is_none().then(|| {
                    // Center the 14 pt macOS buttons above the title bar's 1 pt rule.
                    let top = (workspace::TITLE_BAR_HEIGHT - 1. - 14.) / 2.;
                    point(px(12.), px(top))
                }),
            }),
            ..Default::default()
        },
        cx,
        move |window, cx| {
            settings::Startup::install_for_window(window, cx);
            let (content, workspace) = if let Some(id) = session {
                (
                    AnyView::from(cx.new(|cx| TerminalView::new(path, Some(id), cwd, window, cx))),
                    None,
                )
            } else {
                let workspace = cx.new(|cx| workspace::WorkspaceView::new(path, cwd, window, cx));
                (AnyView::from(workspace.clone()), Some(workspace))
            };
            cx.new(|_| AppView { content, workspace })
        },
    ))
}

struct AppView {
    content: AnyView,
    workspace: Option<Entity<workspace::WorkspaceView>>,
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        settings::fit_controls(window, cx);
        div()
            .size_full()
            .on_action(cx.listener(|view, _: &CloseWorkspaceWindow, window, cx| {
                if let Some(workspace) = view.workspace.clone() {
                    workspace.update(cx, |view, cx| view.close_with_extensions(None, window, cx));
                } else {
                    window.remove_window();
                }
            }))
            .on_action(
                cx.listener(|view, _: &workspace::OpenSettings, window, cx| {
                    if settings::is_open(window, cx) {
                        return;
                    }
                    workspace::Builtin::Settings.record(cx);
                    let workspace = view.workspace.clone();
                    if let Some(workspace) = &workspace {
                        workspace.update(cx, |view, cx| view.prepare_settings(window, cx));
                    }
                    settings::show(workspace.as_ref().map(Entity::downgrade), window, cx);
                }),
            )
            .child(self.content.clone())
    }
}

fn fit_menu(
    menu: gpui_kit::component::menu::PopupMenu,
    window: &Window,
) -> gpui_kit::component::menu::PopupMenu {
    let viewport = window.viewport_size();
    let max_width = (viewport.width - px(16.)).clamp(px(84.), px(520.));
    menu.min_w(px(212.).min(max_width))
        .max_w(max_width)
        .max_h((viewport.height - px(16.)).max(px(64.)))
        .scrollable(true)
}

// Each control owns its delay. The shared component overlay otherwise slides
// directly from one visible tooltip to the next.
fn hint(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    let label = label.into();
    div()
        .id(id)
        .tooltip_show_delay(std::time::Duration::from_millis(500))
        .tooltip(move |w, cx| {
            let content = label.clone();
            gpui_kit::component::tooltip::Tooltip::element(move |_, _| {
                div()
                    .id("hint-content")
                    .test_support()
                    .role(Role::Label)
                    .aria_label(content.clone())
                    .child(content.clone())
            })
            .max_w((w.viewport_size().width - px(36.)).clamp(px(84.), px(460.)))
            .build(w, cx)
        })
}
