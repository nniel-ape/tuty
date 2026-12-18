//! Native terminal client; all process and socket work belongs to the worker.
mod connection;
mod terminal;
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
actions!(
    tuty,
    [
        Quit,
        CloseWindow,
        Copy,
        Paste,
        NewSession,
        Reconnect,
        Terminate
    ]
);
fn main() -> Result<()> {
    let options = Options::parse();
    let path = options
        .socket
        .map_or_else(tuty_client::default_socket, Ok)?;
    let cwd = std::env::current_dir()?;
    application().with_assets(assets::Assets).run(move |cx| {
        init(cx);
        gpui_kit::component::Theme::change(gpui_kit::component::ThemeMode::Dark, None, cx);
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-w", CloseWindow, None),
            KeyBinding::new("cmd-c", Copy, Some("Terminal")),
            KeyBinding::new("cmd-v", Paste, Some("Terminal")),
        ]);
        workspace::bind(cx);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.set_menus(vec![
            Menu {
                disabled: false,
                name: "Tuty".into(),
                items: vec![
                    MenuItem::action("Open Project…", workspace::OpenProject),
                    MenuItem::action("New Session", NewSession),
                    MenuItem::action("Command Palette", workspace::OpenPalette),
                    MenuItem::action("Reconnect", Reconnect),
                    MenuItem::separator(),
                    MenuItem::action("Close Window", CloseWindow),
                    MenuItem::action("Quit Tuty", Quit),
                ],
            },
            Menu {
                disabled: false,
                name: "Edit".into(),
                items: vec![
                    MenuItem::action("Copy", Copy),
                    MenuItem::action("Paste", Paste),
                ],
            },
        ]);
        open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1000.), px(700.)),
                    cx,
                ))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Tuty".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            cx,
            move |window, cx| {
                let view = if let Some(id) = options.session {
                    AnyView::from(cx.new(|cx| TerminalView::new(path, Some(id), cwd, window, cx)))
                } else {
                    AnyView::from(cx.new(|cx| workspace::WorkspaceView::new(path, cwd, window, cx)))
                };
                cx.new(|_| AppView(view))
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
    Ok(())
}

struct AppView(AnyView);
impl Render for AppView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.0.clone()
    }
}
