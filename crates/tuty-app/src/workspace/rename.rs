//! Rename in place without moving terminal focus to the clicked tab.
use super::{Origin, WorkspaceView};
use gpui_kit::{
    component::{
        ActiveTheme, Sizable,
        input::{Input, InputState},
    },
    *,
};
use tuty_protocol::LayoutAction;

pub(super) struct Rename {
    pub target: Origin,
    original: String,
    input: Entity<InputState>,
    _blur: Subscription,
}

impl WorkspaceView {
    pub(super) fn start_rename(
        &mut self,
        target: Origin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_fold = None;
        let Some(workspace) = self.workspace_at(target) else {
            return;
        };
        let name = match target.tab {
            Some(_) => {
                let Some(tab) = self.tab_at(target) else {
                    return;
                };
                self.tab_title(tab, cx)
            }
            None => workspace.name.clone(),
        };
        let id = workspace.id;
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(name.clone())
                .placeholder("Name")
        });
        let handle = input.focus_handle(cx);
        let blur = cx.on_blur(&handle, window, |view, _, cx| {
            // The new focus belongs to the clicked element, possibly a different pane.
            view.finish_rename(true, cx);
        });
        self.rename = Some(Rename {
            target,
            original: name,
            input: input.clone(),
            _blur: blur,
        });
        if target.tab.is_some() && !target.overlay {
            self.expanded.insert(id);
        }
        self.reveal(target);
        handle.focus(window, cx);
        input.update(cx, |input, cx| input.select_all(window, cx));
        cx.notify();
    }

    pub(super) fn finish_rename(&mut self, commit: bool, cx: &mut Context<Self>) {
        let Some(rename) = self.rename.take() else {
            return;
        };
        cx.notify();
        if !commit || !self.connected || !self.is_live(rename.target) {
            return;
        }
        let name = rename.input.read(cx).value().trim().to_owned();
        if name.is_empty() || name == rename.original {
            return;
        }
        let action = match (rename.target.workspace, rename.target.tab) {
            (_, Some(tab)) => LayoutAction::RenameTab { tab, name },
            (Some(workspace), None) => LayoutAction::RenameWorkspace { workspace, name },
            _ => return,
        };
        self.action(action, cx);
    }

    pub(super) fn rename_field(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        div()
            .id("rename-field")
            .test_support()
            .role(Role::Group)
            .aria_label("Rename")
            .min_w_0()
            .flex_1()
            .capture_key_down(cx.listener(|view, event: &KeyDownEvent, w, cx| {
                let key = event.keystroke.key.as_str();
                if matches!(key, "enter" | "escape") {
                    view.finish_rename(key == "enter", cx);
                    view.restore_focus(w, cx);
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|view, _: &crate::CloseWindow, w, cx| {
                view.finish_rename(false, cx);
                view.restore_focus(w, cx);
            }))
            .on_mouse_down_out(cx.listener(|view, _, w, cx| {
                view.finish_rename(true, cx);
                view.restore_focus(w, cx);
            }))
            .children(
                self.rename
                    .as_ref()
                    .map(|edit| Input::new(&edit.input).small()),
            )
    }

    /// The palette and the macOS menu also work while the sidebar is hidden.
    pub(super) fn floating_rename(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let target = self.rename.as_ref()?.target;
        if target.overlay || self.sidebar_extent(window).is_some() {
            return None;
        }
        let label = if target.tab.is_some() {
            "Rename tab"
        } else {
            "Rename workspace"
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .bg(rgba(0x00000055))
                .flex()
                .justify_center()
                .items_start()
                .pt_12()
                .px_3()
                .child(
                    div()
                        .w(px(380.))
                        .max_w_full()
                        .p_3()
                        .bg(cx.theme().popover)
                        .text_color(cx.theme().popover_foreground)
                        .rounded_lg()
                        .shadow_md()
                        .child(div().text_sm().mb_2().child(label))
                        .child(self.rename_field(cx)),
                )
                .into_any_element(),
        )
    }
}
