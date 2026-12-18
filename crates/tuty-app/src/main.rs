//! Native terminal client; all process and socket work belongs to the worker.
mod connection;
mod terminal;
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
                    MenuItem::action("New Session", NewSession),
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
                cx.new(|cx| TerminalView::new(path, options.session, cwd, window, cx))
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
    Ok(())
}
