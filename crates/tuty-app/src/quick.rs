//! Application-wide terminal window and its return focus.
#[cfg(target_os = "macos")]
mod hotkey;

use crate::{LocalApp, background_test, settings, terminal::TerminalView};
use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonVariants},
    },
    *,
};
#[cfg(target_os = "macos")]
use objc2::rc::Retained;
#[cfg(target_os = "macos")]
use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication, NSWorkspace};
use serde::{Deserialize, Serialize};
use tuty_protocol::{AuxiliaryKey, Request, Response};

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Shortcut {
    #[default]
    ControlOptionSpace,
    ControlOptionGrave,
    Disabled,
}

#[derive(Default)]
struct Quick {
    window: Option<AnyWindowHandle>,
    pending: bool,
    previous_window: Option<AnyWindowHandle>,
    #[cfg(target_os = "macos")]
    previous_app: Option<Retained<NSRunningApplication>>,
    error: Option<String>,
    #[cfg(target_os = "macos")]
    hotkey: Option<hotkey::Hotkey>,
}
impl Global for Quick {}

pub fn init(shortcut: Shortcut, cx: &mut App) {
    cx.set_global(Quick::default());
    #[cfg(target_os = "macos")]
    if !background_test() {
        let (sender, mut presses) = tokio::sync::mpsc::channel(1);
        match hotkey::Hotkey::new(sender) {
            Ok(hotkey) => cx.global_mut::<Quick>().hotkey = Some(hotkey),
            Err(error) => cx.global_mut::<Quick>().error = Some(error),
        }
        bind(shortcut, cx);
        cx.spawn(async move |cx| {
            while presses.recv().await.is_some() {
                cx.update(toggle);
            }
        })
        .detach();
    }
}

pub fn bind(shortcut: Shortcut, cx: &mut App) {
    #[cfg(target_os = "macos")]
    if cx.try_global::<Quick>().is_some() {
        let quick = cx.global_mut::<Quick>();
        if let Some(hotkey) = &mut quick.hotkey {
            quick.error = hotkey.bind(shortcut);
        }
    }
}

pub fn error(cx: &App) -> Option<&str> {
    cx.try_global::<Quick>()?.error.as_deref()
}

fn restore_previous(cx: &mut App) {
    let state = cx.global_mut::<Quick>();
    let window = state.previous_window.take();
    #[cfg(target_os = "macos")]
    let previous_app = state.previous_app.take();
    cx.defer(move |cx| {
        #[cfg(target_os = "macos")]
        if let Some(app) = previous_app.filter(|app| !app.isTerminated()) {
            app.activateWithOptions(NSApplicationActivationOptions::empty());
            return;
        }
        if let Some(window) = window {
            let _ = window.update(cx, |_, window, _| window.activate_window());
        }
    });
}

fn hide(window: &mut Window, cx: &mut App) {
    let active = window.is_window_active() && !background_test();
    cx.global_mut::<Quick>().window = None;
    window.remove_window();
    if active {
        restore_previous(cx);
    }
}

pub fn toggle(cx: &mut App) {
    let Some(state) = cx.try_global::<Quick>() else {
        return;
    };
    if let Some(handle) = state.window
        && handle.update(cx, |_, window, cx| hide(window, cx)).is_ok()
    {
        crate::workspace::Builtin::QuickTerminal.record(cx);
        return;
    }
    if cx.global::<Quick>().pending || cx.global::<LocalApp>().quitting {
        return;
    }
    crate::workspace::Builtin::QuickTerminal.record(cx);
    let socket = cx.global::<LocalApp>().path.clone();
    let previous = cx.active_window();
    let state = cx.global_mut::<Quick>();
    state.pending = true;
    state.previous_window = previous;
    #[cfg(target_os = "macos")]
    {
        state.previous_app = NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .filter(|app| app.processIdentifier() as u32 != std::process::id());
    }
    cx.spawn(async move |cx| {
        let path = socket.clone();
        let result = cx
            .background_executor()
            .spawn(async move {
                let mut client = tuty_client::Client::connect(&path)?;
                match client.request(Request::OpenAuxiliary {
                    key: AuxiliaryKey::Quick,
                    cwd: None,
                })? {
                    Response::Launched(info) => Ok(info.session.id),
                    _ => anyhow::bail!("unexpected Quick Terminal response"),
                }
            })
            .await;
        if cx.update(|cx| cx.global::<LocalApp>().quitting) {
            cx.update(|cx| cx.global_mut::<Quick>().pending = false);
            return;
        }
        let result = match result {
            Ok(session) => {
                let task = cx.update(|cx| {
                    let hidden = background_test();
                    open_window(
                        WindowOptions {
                            kind: WindowKind::Floating,
                            show: !hidden,
                            focus: !hidden,
                            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                                None,
                                size(px(800.), px(370.)),
                                cx,
                            ))),
                            titlebar: Some(TitlebarOptions {
                                title: Some("Quick Terminal".into()),
                                ..Default::default()
                            }),
                            ..Default::default()
                        },
                        cx,
                        move |window, cx| {
                            if !settings::installed(cx) {
                                settings::Startup::load().install(window, cx);
                            } else {
                                settings::apply_theme(window, cx);
                            }
                            let terminal = cx.new(|cx| {
                                let mut view = TerminalView::pane(socket, session, window, cx);
                                view.separate_window = true;
                                view
                            });
                            terminal.read(cx).focus_handle(cx).focus(window, cx);
                            window.on_window_should_close(cx, |window, cx| {
                                cx.global_mut::<Quick>().window = None;
                                if window.is_window_active() && !background_test() {
                                    restore_previous(cx);
                                }
                                true
                            });
                            cx.new(|_| QuickView(terminal))
                        },
                    )
                });
                task.await.map(|(handle, _)| handle)
            }
            Err(error) => Err(error),
        };
        cx.update(|cx| {
            let state = cx.global_mut::<Quick>();
            state.pending = false;
            match result {
                Ok(handle) => state.window = Some(handle),
                Err(error) => {
                    state.error = Some(format!("Quick Terminal could not open: {error:#}"))
                }
            }
            let shown = state.window;
            if let Some(window) = shown.filter(|_| !background_test()) {
                cx.activate(true);
                let _ = window.update(cx, |_, window, _| window.activate_window());
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

struct QuickView(Entity<TerminalView>);

impl Render for QuickView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .id("quick-terminal")
            .test_support()
            .role(Role::Group)
            .aria_label("Quick Terminal")
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .on_action(cx.listener(|_, _: &crate::CloseWindow, window, cx| hide(window, cx)))
            .child(
                div().flex().justify_end().px_2().py_1().child(
                    Button::new("hide-quick-terminal")
                        .small()
                        .ghost()
                        .icon(IconName::ChevronDown)
                        .accessibility_label("Hide Quick Terminal")
                        .on_click(cx.listener(|_, _, window, cx| hide(window, cx))),
                ),
            )
            .child(div().flex_1().min_h_0().child(self.0.clone()))
    }
}
