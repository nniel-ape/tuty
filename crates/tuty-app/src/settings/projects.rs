//! Optional project preferences. Only declarative values cross this boundary.
use super::extension_bar::{
    BarDensity, BarPosition, ExtensionBar, ExtensionItem, ItemDisplay, ItemLocation,
    ItemPreference, ItemVisibility, Slot,
};
use super::{Appearance, Group, Panel, Row, ScratchScope, choice_button, group, setting};
use gpui_kit::{
    assets::IconName,
    component::{Sizable, button::Button},
    *,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs::File,
    io::{ErrorKind, Read},
    path::{Component, Path, PathBuf},
};

#[derive(Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct ProjectConfig {
    pub workspace: WorkspaceMetadata,
    pub extensions: ProjectExtensions,
    pub extension_bar: ProjectBar,
    pub scratch: ScratchConfig,
}

#[derive(Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct WorkspaceMetadata {
    pub name: Option<String>,
    pub icon: Option<WorkspaceIcon>,
    pub color: Option<String>,
}

impl WorkspaceMetadata {
    pub fn color(&self) -> Option<Hsla> {
        let color = self.color.as_ref()?.strip_prefix('#')?;
        (color.len() == 6).then_some(())?;
        u32::from_str_radix(color, 16)
            .ok()
            .map(|value| rgb(value).into())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WorkspaceIcon {
    Folder,
    Code,
    Server,
    Terminal,
}

impl WorkspaceIcon {
    pub fn icon(self) -> IconName {
        match self {
            Self::Folder => IconName::Folder,
            Self::Code => IconName::FileCode,
            Self::Server => IconName::Database,
            Self::Terminal => IconName::SquareTerminal,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub(crate) struct ProjectExtensions {
    pub enabled: Option<Vec<String>>,
    #[serde(flatten)]
    pub tools: BTreeMap<String, ToolPreferences>,
}

#[derive(Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct ToolPreferences {
    pub display: Option<ItemDisplay>,
    pub visibility: Option<ItemVisibility>,
    pub exclude: Vec<PathBuf>,
}

#[derive(Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct ProjectBar {
    pub position: Option<BarPosition>,
    pub leading: Vec<ExtensionItem>,
    pub trailing: Vec<ExtensionItem>,
    pub title_bar: Vec<ExtensionItem>,
    pub hidden: Vec<ExtensionItem>,
}

impl ProjectBar {
    fn groups(&self) -> [(ItemLocation, &[ExtensionItem]); 4] {
        [
            (ItemLocation::Leading, &self.leading),
            (ItemLocation::Trailing, &self.trailing),
            (ItemLocation::TitleBar, &self.title_bar),
            (ItemLocation::Hidden, &self.hidden),
        ]
    }
}

#[derive(Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct ScratchConfig {
    pub scope: Option<ScratchScope>,
    pub directory: Option<PathBuf>,
}

#[derive(Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct PersonalPanel {
    pub preferences: BTreeMap<ExtensionItem, ItemPreference>,
    pub order: Vec<Slot>,
    pub density: Option<BarDensity>,
}

impl From<ExtensionBar> for PersonalPanel {
    fn from(bar: ExtensionBar) -> Self {
        Self {
            preferences: bar.preferences,
            order: bar.order,
            density: Some(bar.density),
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct PersonalOverride {
    pub enabled: BTreeMap<String, bool>,
    pub position: Option<BarPosition>,
    pub panel: Option<PersonalPanel>,
    pub scratch_scope: Option<ScratchScope>,
}

#[derive(Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct Projects {
    pub overrides: BTreeMap<String, PersonalOverride>,
}

impl Projects {
    fn for_root(&self, root: &Path) -> Option<&PersonalOverride> {
        self.overrides.get(root.to_str()?)
    }
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(transparent)]
pub(crate) struct EnabledExtensions(pub BTreeMap<String, bool>);

impl Default for EnabledExtensions {
    fn default() -> Self {
        Self(
            crate::workspace::registered_extensions()
                .map(|(id, _)| (id.into(), true))
                .collect(),
        )
    }
}

pub(crate) fn enabled(
    appearance: &Appearance,
    root: &Path,
    config: Option<&ProjectConfig>,
    owner: &str,
) -> bool {
    let personal = appearance
        .projects
        .for_root(root)
        .and_then(|personal| personal.enabled.get(owner).copied());
    let shared = config
        .and_then(|config| config.extensions.enabled.as_ref())
        .map(|extensions| extensions.iter().any(|id| id == owner));
    personal
        .or(shared)
        .unwrap_or_else(|| appearance.extensions.0.get(owner).copied().unwrap_or(true))
}

pub(crate) fn bar(
    appearance: &Appearance,
    root: &Path,
    config: Option<&ProjectConfig>,
) -> ExtensionBar {
    let mut bar = appearance.extension_bar.clone();
    if let Some(config) = config {
        if let Some(position) = config.extension_bar.position {
            bar.position = position;
        }
        let mut order = Vec::new();
        for (location, items) in config.extension_bar.groups() {
            for &item in items {
                bar.item_mut(item).location = location;
                order.push(Slot::Item(item));
            }
        }
        let remaining: Vec<_> = bar
            .order
            .iter()
            .copied()
            .filter(|item| !order.contains(item))
            .collect();
        order.extend(remaining);
        bar.order = order;
        for item in ExtensionItem::all() {
            let Some(preferences) = config.extensions.tools.get(item.owner()) else {
                continue;
            };
            let item = bar.item_mut(item);
            if let Some(display) = preferences.display {
                item.display = display;
            }
            if let Some(visibility) = preferences.visibility {
                item.visibility = visibility;
            }
        }
    }
    if let Some(personal) = appearance.projects.for_root(root) {
        if let Some(panel) = &personal.panel {
            bar.preferences.clone_from(&panel.preferences);
            bar.order.clone_from(&panel.order);
            if let Some(d) = panel.density {
                bar.density = d;
            }
        }
        if let Some(position) = personal.position {
            bar.position = position;
        }
    }

    bar
}

pub(crate) fn scratch_scope(
    appearance: &Appearance,
    root: &Path,
    config: Option<&ProjectConfig>,
) -> ScratchScope {
    appearance
        .projects
        .for_root(root)
        .and_then(|personal| personal.scratch_scope)
        .or_else(|| config.and_then(|config| config.scratch.scope))
        .unwrap_or(appearance.terminal.scratch_scope)
}

fn relative(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
}

impl ProjectConfig {
    fn validate(&mut self, root: &Path) -> Result<(), String> {
        if self.workspace.name.as_ref().is_some_and(|name| {
            name.trim().is_empty() || name.len() > 256 || name.chars().any(char::is_control)
        }) {
            return Err("workspace.name must contain 1–256 printable bytes.".into());
        }
        if self.workspace.color.is_some() && self.workspace.color().is_none() {
            return Err("workspace.color must use #RRGGBB.".into());
        }
        let mut used = HashSet::new();
        if self
            .extension_bar
            .groups()
            .iter()
            .flat_map(|(_, items)| items.iter())
            .any(|&item| !used.insert(item))
        {
            return Err("Each extension bar item can appear in one group.".into());
        }
        let has_bar_item =
            |id: &str| crate::workspace::registered_bar_items().any(|(owner, _)| owner == id);
        let project_scoped =
            |id: &str| crate::workspace::registered_project_extensions().any(|(key, _)| key == id);
        if self.extensions.tools.keys().any(|id| !has_bar_item(id))
            || self
                .extensions
                .enabled
                .iter()
                .flatten()
                .any(|id| !project_scoped(id))
        {
            return Err("Unknown project extension.".into());
        }
        if self.extensions.tools.iter().any(|(id, preferences)| {
            preferences
                .exclude
                .iter()
                .any(|path| id != "editor" || !relative(path) || path == Path::new("."))
        }) {
            return Err("Editor exclusions must be relative paths inside the project.".into());
        }
        if let Some(directory) = &mut self.scratch.directory {
            if !relative(directory) {
                return Err("scratch.directory must be relative to the project.".into());
            }
            *directory = root
                .join(&*directory)
                .canonicalize()
                .ok()
                .filter(|directory| directory.starts_with(root) && directory.is_dir())
                .ok_or("scratch.directory must exist inside the project.")?;
        }
        Ok(())
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Loaded {
    pub config: Option<ProjectConfig>,
    pub error: Option<String>,
}

fn read(root: &Path) -> Result<Option<ProjectConfig>, String> {
    let path = root.join(".tuty/config.toml");
    let resolved = match path.canonicalize() {
        Ok(path) => path,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("Could not locate .tuty/config.toml.".into()),
    };
    if !resolved.starts_with(root) || !resolved.is_file() {
        return Err(".tuty/config.toml must resolve to a file inside the project.".into());
    }
    const LIMIT: u64 = 64 * 1024;
    let mut content = String::new();
    File::open(resolved)
        .and_then(|file| file.take(LIMIT + 1).read_to_string(&mut content))
        .map_err(|_| "Could not read .tuty/config.toml as UTF-8.")?;
    if content.len() as u64 > LIMIT {
        return Err(".tuty/config.toml exceeds 64 KiB.".into());
    }
    let mut config: ProjectConfig = toml::from_str(&content)
        .map_err(|_| "Invalid .tuty/config.toml. Check the supported project settings.")?;
    config.validate(root)?;
    Ok(Some(config))
}

pub(crate) fn refresh(root: &Path, previous: Loaded) -> Loaded {
    match read(root) {
        Ok(config) => Loaded {
            config,
            error: None,
        },
        Err(error) => Loaded {
            config: previous.config,
            error: Some(error),
        },
    }
}

fn override_row(
    row: Row,
    root: &str,
    overridden: bool,
    cx: &Context<Panel>,
    reset: impl Fn(&mut PersonalOverride) + 'static,
) -> Row {
    if !overridden {
        return row;
    }
    let root = root.to_owned();
    row.reset_with(super::ResetTarget::Project, cx, move |prefs| {
        if let Some(personal) = prefs.projects.overrides.get_mut(&root) {
            reset(personal);
        }
    })
}

pub(super) fn project_controls(
    appearance: &Appearance,
    root: Option<&Path>,
    cx: &Context<Panel>,
) -> Group {
    let group = group("Personal project settings");
    let Some(root) = root.and_then(Path::to_str) else {
        let help = "Open a workspace to edit personal project settings.";
        return group.child(Row::note(help, help));
    };
    let personal = appearance
        .projects
        .overrides
        .get(root)
        .cloned()
        .unwrap_or_default();
    let root = root.to_owned();
    let editors = crate::workspace::registered_project_extensions().map(|(id, title)| {
        let value = personal.enabled.get(id).copied();
        let root = root.clone();
        let controls = [
            ("Inherit", None),
            ("Enabled", Some(true)),
            ("Disabled", Some(false)),
        ]
        .map(|(label, value_to_set)| {
            let root = root.clone();
            choice_button(
                format!("project-{}-{label}", id),
                label,
                value == value_to_set,
            )
            .on_click(cx.listener(move |panel, _, window, cx| {
                panel.store.update(cx, |store, cx| {
                    store.change(window, cx, |appearance| {
                        let entry = appearance
                            .projects
                            .overrides
                            .entry(root.clone())
                            .or_default();
                        if let Some(value) = value_to_set {
                            entry.enabled.insert(id.into(), value);
                        } else {
                            entry.enabled.remove(id);
                        }
                    })
                });
            }))
        });
        override_row(
            setting(title, "Set this project's extension availability.").row(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap_1()
                    .children(controls),
            ),
            &root,
            value.is_some(),
            cx,
            move |personal| {
                personal.enabled.remove(id);
            },
        )
    });
    let roots = root.clone();
    let bar = [
        ("Inherit", None),
        ("Bottom", Some(BarPosition::Bottom)),
        ("Top", Some(BarPosition::Top)),
        ("Left", Some(BarPosition::Left)),
        ("Right", Some(BarPosition::Right)),
        ("Hidden", Some(BarPosition::Hidden)),
    ]
    .map(|(label, position)| {
        let root = roots.clone();
        choice_button(
            format!("project-bar-{label}"),
            label,
            personal.position == position,
        )
        .on_click(cx.listener(move |panel, _, window, cx| {
            panel.store.update(cx, |store, cx| {
                store.change(window, cx, |appearance| {
                    appearance
                        .projects
                        .overrides
                        .entry(root.clone())
                        .or_default()
                        .position = position;
                })
            });
        }))
    });
    let scratch = [
        ("Inherit", None),
        ("Application", Some(ScratchScope::Application)),
        ("Workspace", Some(ScratchScope::Workspace)),
        ("Tab", Some(ScratchScope::Tab)),
    ]
    .map(|(label, scope)| {
        let root = root.clone();
        choice_button(
            format!("project-scratch-{label}"),
            label,
            personal.scratch_scope == scope,
        )
        .on_click(cx.listener(move |panel, _, window, cx| {
            panel.store.update(cx, |store, cx| {
                store.change(window, cx, |appearance| {
                    appearance
                        .projects
                        .overrides
                        .entry(root.clone())
                        .or_default()
                        .scratch_scope = scope;
                })
            });
        }))
    });
    group
        .child(Row::note(
            "Project folder",
            div().truncate().child(root.clone()),
        ))
        .children(editors)
        .child(override_row(
            setting(
                "Extension Bar",
                "Override the panel position in this project.",
            )
            .row(div().flex().flex_wrap().justify_end().gap_1().children(bar)),
            &root,
            personal.position.is_some(),
            cx,
            |p| p.position = None,
        ))
        .children(personal.panel.is_some().then(|| {
            let root = root.clone();
            Row::note(
                "Use Inherited Panel Layout",
                Button::new("reset-personal-panel")
                    .small()
                    .outline()
                    .label("Use Inherited Panel Layout")
                    .on_click(cx.listener(move |panel, _, window, cx| {
                        panel.store.update(cx, |store, cx| {
                            store.change(window, cx, |appearance| {
                                appearance
                                    .projects
                                    .overrides
                                    .entry(root.clone())
                                    .or_default()
                                    .panel = None;
                            })
                        });
                    })),
            )
        }))
        .child(override_row(
            setting(
                "Scratch Terminal",
                "Override the Scratch scope in this project.",
            )
            .row(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap_1()
                    .children(scratch),
            ),
            &root,
            personal.scratch_scope.is_some(),
            cx,
            |p| p.scratch_scope = None,
        ))
}

#[cfg(test)]
mod tests {
    use super::super::extension_bar::{ItemDisplay, ItemVisibility};
    use super::{
        Appearance, BarPosition, ExtensionItem, ItemLocation, Loaded, PersonalOverride,
        ScratchScope, bar, enabled, refresh, scratch_scope,
    };
    use std::fs;

    #[test]
    fn projects_can_style_application_items_but_cannot_enable_them() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().canonicalize().unwrap();
        fs::create_dir(path.join(".tuty")).unwrap();
        let file = path.join(".tuty/config.toml");
        fs::write(
            &file,
            "[extensions.usage-limits]\ndisplay = \"text\"\nvisibility = \"attention\"",
        )
        .unwrap();
        let loaded = refresh(&path, Loaded::default());
        assert_eq!(loaded.error, None);
        let item = ExtensionItem::all()
            .find(|item| item.key() == "usage-limits")
            .unwrap();
        let preference = bar(&Appearance::default(), &path, loaded.config.as_ref()).item(item);
        assert_eq!(preference.display, ItemDisplay::Text);
        assert_eq!(preference.visibility, ItemVisibility::Attention);

        fs::write(&file, "[extensions]\nenabled = [\"usage-limits\"]").unwrap();
        assert!(refresh(&path, loaded).error.is_some());
    }

    #[test]
    fn project_preferences_are_declarative_layered_and_retain_the_last_valid_config() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().canonicalize().unwrap();
        fs::create_dir(path.join(".tuty")).unwrap();
        fs::create_dir(path.join("shell")).unwrap();
        let file = path.join(".tuty/config.toml");
        fs::write(
            &file,
            r##"
[workspace]
name = "Configured project"
color = "#7895CB"
[extensions]
enabled = ["editor"]
[extensions.editor]
display = "text"
exclude = ["vendor"]
[extension_bar]
position = "left"
trailing = ["editor"]
[scratch]
scope = "tab"
directory = "shell"
"##,
        )
        .unwrap();
        let shared = refresh(&path, Loaded::default());
        let config = shared.config.as_ref().unwrap();
        assert_eq!(config.workspace.name.as_deref(), Some("Configured project"));
        assert_eq!(
            config.scratch.directory.as_deref(),
            Some(path.join("shell").as_path())
        );
        let mut appearance = Appearance::default();
        appearance.extensions.0.insert("editor".into(), false);
        assert!(enabled(&appearance, &path, Some(config), "editor"));
        assert!(!enabled(&appearance, &path, Some(config), "git"));
        assert_eq!(
            bar(&appearance, &path, Some(config))
                .item(ExtensionItem::Editor)
                .location,
            ItemLocation::Trailing
        );
        appearance.projects.overrides.insert(
            path.to_string_lossy().into(),
            PersonalOverride {
                enabled: [("git".into(), true)].into(),
                position: Some(BarPosition::Hidden),
                scratch_scope: Some(ScratchScope::Workspace),
                ..Default::default()
            },
        );
        assert!(enabled(&appearance, &path, Some(config), "git"));
        assert_eq!(
            bar(&appearance, &path, Some(config)).position,
            BarPosition::Hidden
        );
        assert!(scratch_scope(&appearance, &path, Some(config)) == ScratchScope::Workspace);
        fs::write(&file, "[[hooks]]\nprogram = \"sh\"").unwrap();
        let bad = refresh(&path, shared);
        assert!(bad.error.is_some());
        assert_eq!(
            bad.config.unwrap().workspace.name.as_deref(),
            Some("Configured project")
        );
    }
}
