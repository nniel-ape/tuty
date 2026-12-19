//! Native terminal client; all process and socket work belongs to the worker.
mod connection;
mod settings;
mod terminal;
#[cfg(target_os = "macos")]
mod termination;
mod workspace;
use anyhow::Result;
use clap::Parser;
use gpui_kit::*;
use std::path::PathBuf;
use terminal::TerminalView;
use tuty_protocol::SessionId;
#[derive(Parser)]
#[command(version)]
struct Options {
    #[arg(long)]
    socket: Option<PathBuf>,
    #[arg(long)]
    session: Option<SessionId>,
}
actions!(tuty, [Quit, CloseWindow]);
use gpui_kit::component::input::{Copy, Paste, SelectAll as SelectScreen};
use workspace::{NewTab as NewSession, Reconnect, Terminate};
// Keep native verification windows off the desktop. GPUI still renders
// their frames on demand through the debug driver.
fn background_test() -> bool {
    cfg!(all(debug_assertions, feature = "ui-driver"))
        && std::env::var_os("TUTY_TEST_HIDDEN").is_some()
        && std::env::var_os("GPUI_KIT_DRIVER").is_some()
}

// GPUI's final quit hook allows only 200 ms. Start the asynchronous drain
// when the window closes, before asking the platform to terminate.
fn quit(cx: &mut App) {
    let writes = settings::drain_writes(cx);
    let servers = tuty_editor::shutdown_language_servers(cx);
    let git = tuty_git::drain_writes(cx);
    cx.spawn(async move |cx| {
        tokio::join!(writes, servers, git);
        #[cfg(target_os = "macos")]
        if termination::finish() {
            return;
        }
        cx.update(|cx| cx.quit());
    })
    .detach();
}

fn cancel_quit() {
    #[cfg(target_os = "macos")]
    termination::cancel();
}

fn main() -> Result<()> {
    let options = Options::parse();
    let path = options
        .socket
        .map_or_else(tuty_client::default_socket, Ok)?;
    let cwd = if options.session.is_none() {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or(std::env::current_dir()?)
    } else {
        std::env::current_dir()?
    };
    let appearance = settings::Startup::load();
    #[cfg(target_os = "macos")]
    let mut system_quit = termination::install()?;
    application().with_assets(assets::AllAssets).run(move |cx| {
        init(cx);
        if background_test() {
            // Keep modal prompts in the hidden driver window as well.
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
            KeyBinding::new("cmd-c", Copy, Some("Terminal")),
            KeyBinding::new("cmd-v", Paste, Some("Terminal")),
            KeyBinding::new("cmd-a", SelectScreen, Some("Terminal")),
        ]);
        workspace::bind(cx);
        if options.session.is_some() {
            cx.on_action(|_: &Quit, cx| quit(cx));
        }
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                quit(cx);
            }
        })
        .detach();
        cx.set_menus(workspace::menus(options.session.is_some()));
        open_window(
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
                    appears_transparent: options.session.is_none(),
                    traffic_light_position: options.session.is_none().then(|| {
                        // Center the 14 pt macOS buttons above the title bar's 1 pt rule.
                        let top = (workspace::TITLE_BAR_HEIGHT - 1. - 14.) / 2.;
                        point(px(12.), px(top))
                    }),
                }),
                ..Default::default()
            },
            cx,
            move |window, cx| {
                appearance.install(window, cx);
                let (content, workspace) = if let Some(id) = options.session {
                    (
                        AnyView::from(
                            cx.new(|cx| TerminalView::new(path, Some(id), cwd, window, cx)),
                        ),
                        None,
                    )
                } else {
                    let workspace =
                        cx.new(|cx| workspace::WorkspaceView::new(path, cwd, window, cx));
                    (AnyView::from(workspace.clone()), Some(workspace))
                };
                cx.new(|_| AppView { content, workspace })
            },
        )
        .detach_and_log_err(cx);
        if !background_test() {
            cx.activate(true);
        }
    });
    Ok(())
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
            .on_action(
                cx.listener(|view, _: &workspace::OpenSettings, window, cx| {
                    if settings::is_open(window, cx) {
                        return;
                    }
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
