//! Live project preference projection. The service remains the owner of the workspace tree.
use super::WorkspaceView;
use crate::settings::{
    self,
    extension_bar::{ExtensionBar, ExtensionItem},
    projects::{self, Loaded, ProjectConfig},
};
use gpui_kit::{component::WindowExt, *};
use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::Notify;
use tuty_protocol::{Workspace, WorkspaceId};

impl WorkspaceView {
    pub(crate) fn project_root(&self) -> Option<PathBuf> {
        self.active().map(|workspace| workspace.root.clone())
    }

    pub(super) fn project_config(&self, workspace: WorkspaceId) -> Option<&ProjectConfig> {
        self.project_settings.get(&workspace)?.config.as_ref()
    }

    pub(super) fn effective_bar(&self, cx: &App) -> ExtensionBar {
        let appearance = settings::current(cx);
        if self.bar_is_editing() && !self.project_bar_edit() {
            return appearance.extension_bar.clone();
        }
        let Some(workspace) = self.active() else {
            return appearance.extension_bar.clone();
        };
        projects::bar(
            appearance,
            &workspace.root,
            self.project_config(workspace.id),
        )
    }

    pub(super) fn extension_enabled(
        &self,
        workspace: &Workspace,
        item: ExtensionItem,
        cx: &App,
    ) -> bool {
        self.project_extension_enabled(workspace, item.owner(), cx)
    }

    pub(super) fn project_extension_enabled(
        &self,
        workspace: &Workspace,
        id: &str,
        cx: &App,
    ) -> bool {
        let Some(loaded) = self.project_settings.get(&workspace.id) else {
            // The first background read must decide whether to create a tool.
            return false;
        };
        projects::enabled(
            settings::current(cx),
            &workspace.root,
            loaded.config.as_ref(),
            id,
        )
    }

    pub(super) fn effective_workspace_name<'a>(&'a self, workspace: &'a Workspace) -> &'a str {
        self.project_config(workspace.id)
            .and_then(|config| config.workspace.name.as_deref())
            .unwrap_or(&workspace.name)
    }

    pub(super) fn watch_projects(reload: Arc<Notify>, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |view, cx| {
            loop {
                let projects = view.update_in(cx, |view, _, _| {
                    view.layout.as_ref().map(|layout| {
                        layout
                            .tree
                            .workspaces
                            .iter()
                            .map(|workspace| {
                                (
                                    workspace.id,
                                    workspace.root.clone(),
                                    view.project_settings
                                        .get(&workspace.id)
                                        .cloned()
                                        .unwrap_or_default(),
                                )
                            })
                            .collect::<Vec<_>>()
                    })
                });
                match projects {
                    Ok(Some(projects)) => {
                        let loaded = cx
                            .background_executor()
                            .spawn(async move {
                                projects
                                    .into_iter()
                                    .map(|(id, root, previous)| {
                                        (id, projects::refresh(&root, previous))
                                    })
                                    .collect::<HashMap<WorkspaceId, Loaded>>()
                            })
                            .await;
                        if view
                            .update_in(cx, |view, window, cx| {
                                let loaded: HashMap<_, _> = loaded
                                    .into_iter()
                                    .filter(|(id, _)| {
                                        view.layout.as_ref().is_some_and(|layout| {
                                            layout.tree.workspace(*id).is_some()
                                        })
                                    })
                                    .collect();
                                if view.project_settings != loaded {
                                    let previous_focus = view.presented_focus();
                                    view.project_settings = loaded;
                                    view.sync_extension_preferences(window, cx);
                                    view.sync_contributions(cx);
                                    if let Some(layout) = view.layout.clone() {
                                        view.sync_scratch(&layout, window, cx);
                                    }
                                    if previous_focus != view.presented_focus()
                                        && view.palette.is_none()
                                        && view.rename.is_none()
                                        && view.menu.is_none()
                                        && !window.has_active_dialog(cx)
                                    {
                                        view.bar.popover = None;
                                        view.restore_focus(window, cx);
                                    }
                                    cx.notify();
                                }
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                    Ok(None) => {}
                    Err(_) => break,
                }
                tokio::select! {
                    _ = reload.notified() => {},
                    _ = cx.background_executor().timer(Duration::from_secs(2)) => {},
                }
            }
        })
        .detach();
    }

    pub(super) fn project_configuration_error(&self) -> Option<&str> {
        self.project_settings
            .get(&self.active()?.id)?
            .error
            .as_deref()
    }
}
