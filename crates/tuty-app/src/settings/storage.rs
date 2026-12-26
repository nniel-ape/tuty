//! Serializes appearance edits across windows and app processes.
use super::{Appearance, MAX_SIDEBAR_WIDTH, MAX_SIZE, MIN_SIDEBAR_WIDTH, MIN_SIZE};
use anyhow::{Context as _, Result};
use fs2::FileExt;
use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tokio::sync::{mpsc, watch};

pub(super) fn load(path: &Path) -> Result<Appearance> {
    let source = match fs::read_to_string(path) {
        Ok(source) => source,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Appearance::default()),
        Err(error) => return Err(error).context("read settings.toml"),
    };
    parse(&source)
}

pub(super) fn requires_confirmation(path: &Path) -> bool {
    load(path).map_or(true, |settings| settings.general.confirm_terminate)
}

fn parse(source: &str) -> Result<Appearance> {
    let mut appearance: Appearance = toml::from_str(source).context("parse settings.toml")?;
    appearance.usage_limits.warning_threshold = appearance.usage_limits.warning_threshold.min(100);
    let style = &mut appearance.appearance;
    style.interface_size = style.interface_size.clamp(MIN_SIZE, MAX_SIZE);
    style.sidebar_size = style.sidebar_size.clamp(10, 22);
    style.row_height = style.row_height.clamp(22, 40);
    style.inactive_mute = style.inactive_mute.min(80);
    appearance.general.scroll_speed = appearance.general.scroll_speed.clamp(1, 10);
    let width = &mut appearance.interface.sidebar_width;
    *width = (*width).clamp(MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH);
    let terminal = &mut appearance.terminal;
    terminal.terminal_size = terminal.terminal_size.clamp(MIN_SIZE, MAX_SIZE);
    terminal.padding = terminal.padding.min(32);
    terminal.line_height = terminal.line_height.clamp(100, 200);
    Ok(appearance)
}

// Merge only explicitly edited keys, including edits from other GUI processes.
#[derive(Default)]
pub(super) struct Edit(std::collections::BTreeMap<Vec<String>, Option<toml::Value>>);
impl Edit {
    fn table(value: &Appearance) -> toml::Table {
        // A missing entry inherits the same defaults as an explicit entry. Diff
        // and apply must agree on those defaults when another process writes first.
        let mut value = value.clone();
        let panels = value
            .projects
            .overrides
            .values_mut()
            .filter_map(|project| project.panel.as_mut().map(|panel| &mut panel.preferences));
        for preferences in std::iter::once(&mut value.extension_bar.preferences).chain(panels) {
            for item in super::extension_bar::ExtensionItem::all() {
                preferences.entry(item).or_insert_with(|| item.preference());
            }
        }
        for (id, _) in crate::workspace::registered_extensions() {
            value.extensions.0.entry(id.into()).or_insert(true);
        }
        toml::Table::try_from(&value).expect("settings consist of serializable sections")
    }

    pub(super) fn between(previous: &Appearance, next: &Appearance, reset: bool) -> Self {
        let mut edit = Self::default();
        edit.collect(
            &mut Vec::new(),
            &Self::table(previous),
            &Self::table(next),
            reset,
        );
        edit
    }

    pub(super) fn reset_extension_bar(next: &Appearance) -> Self {
        let table = Self::table(next);
        let section = table["extension_bar"]
            .as_table()
            .expect("extension bar settings section");
        let mut edit = Self::default();
        edit.collect(&mut vec!["extension_bar".into()], section, section, true);
        edit
    }

    pub(super) fn sidebar_width(width: u16) -> Self {
        Self(
            [(
                Self::sidebar_width_key(),
                Some(toml::Value::from(i64::from(width))),
            )]
            .into(),
        )
    }

    pub(super) fn reset_preferences(previous: &Appearance, next: &Appearance) -> Self {
        let mut edit = Self::between(previous, next, true);
        edit.0.remove(&Self::sidebar_width_key());
        edit
    }

    fn sidebar_width_key() -> Vec<String> {
        vec!["interface".into(), "sidebar_width".into()]
    }

    fn collect(
        &mut self,
        path: &mut Vec<String>,
        previous: &toml::Table,
        next: &toml::Table,
        reset: bool,
    ) {
        let empty = toml::Table::new();
        for key in previous
            .keys()
            .chain(next.keys().filter(|key| !previous.contains_key(*key)))
        {
            path.push(key.clone());
            let before = previous.get(key);
            let after = next.get(key);
            match (before, after) {
                (Some(toml::Value::Table(before)), Some(toml::Value::Table(after))) => {
                    self.collect(path, before, after, reset);
                }
                (None, Some(toml::Value::Table(after))) => self.collect(path, &empty, after, reset),
                _ if reset || before != after => {
                    self.0.insert(path.clone(), after.cloned());
                }
                _ => {}
            }
            path.pop();
        }
    }

    fn merge(&mut self, next: Self) {
        for (path, value) in next.0 {
            if value.is_none() {
                self.0.retain(|earlier, _| !earlier.starts_with(&path));
            }
            self.0.insert(path, value);
        }
    }

    fn apply(&self, appearance: Appearance) -> toml::Table {
        let mut table = Self::table(&appearance);
        for (path, value) in &self.0 {
            let (key, sections) = path.split_last().expect("settings edit has a field");
            let mut section = &mut table;
            if let Some(value) = value {
                for part in sections {
                    section = section
                        .entry(part.clone())
                        .or_insert_with(|| toml::Value::Table(toml::Table::new()))
                        .as_table_mut()
                        .expect("settings section");
                }
                section.insert(key.clone(), value.clone());
            } else {
                let mut target = Some(section);
                for part in sections {
                    target = target.and_then(|table| table.get_mut(part)?.as_table_mut());
                }
                if let Some(section) = target {
                    section.remove(key);
                }
            }
        }
        table
    }
}

fn save(path: &Path, edit: &Edit) -> Result<()> {
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(directory).context("create appearance directory")?;

    // Keep a separate lock file. Atomic replacement changes the inode of the TOML file.
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("toml.lock"))
        .context("open appearance lock")?;
    FileExt::lock_exclusive(&lock).context("lock appearance")?;
    let appearance = match fs::read_to_string(path) {
        Ok(source) => parse(&source).context("read appearance before saving")?,
        Err(error) if error.kind() == ErrorKind::NotFound => Appearance::default(),
        Err(error) => return Err(error).context("read appearance before saving"),
    };

    let mut file =
        tempfile::NamedTempFile::new_in(directory).context("create temporary appearance file")?;
    file.write_all(toml::to_string(&edit.apply(appearance))?.as_bytes())
        .context("write settings.toml")?;
    file.as_file().sync_all().context("flush settings.toml")?;
    file.persist(path).context("replace settings.toml")?;
    Ok(())
}

#[derive(Clone, Default)]
pub(super) struct WriteResult {
    pub(super) revision: u64,
    pub(super) error: Option<String>,
}

pub(super) struct Writer {
    pending: Arc<Mutex<Option<(u64, Edit)>>>,
    wake: mpsc::Sender<()>,
    pub(super) results: watch::Receiver<WriteResult>,
}

impl Writer {
    pub(super) fn start(path: PathBuf) -> Self {
        let pending = Arc::new(Mutex::new(None::<(u64, Edit)>));
        let shared = pending.clone();
        let (wake, mut reader) = mpsc::channel(1);
        let (sender, results) = watch::channel(WriteResult::default());
        std::thread::spawn(move || {
            let mut failed = Edit::default();
            while reader.blocking_recv().is_some() {
                let work = shared
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .take();
                let Some((revision, edit)) = work else {
                    continue;
                };
                failed.merge(edit);
                let error = match save(&path, &failed) {
                    Ok(()) => {
                        failed = Edit::default();
                        None
                    }
                    Err(error) => Some(format!("Could not save appearance. {error:#}")),
                };
                sender.send_replace(WriteResult { revision, error });
            }
        });
        Self {
            pending,
            wake,
            results,
        }
    }

    pub(super) fn send(&self, revision: u64, edit: Edit) {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some((latest, edits)) = &mut *pending {
            *latest = revision;
            edits.merge(edit);
        } else {
            *pending = Some((revision, edit));
        }
        // A full channel already has a wake queued for this batch.
        self.wake.try_send(()).ok();
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ColorMode, Style, Terminal};
    use super::{Appearance, Edit, MAX_SIZE, MIN_SIZE, Writer, load, save};
    use std::{
        fs,
        time::{Duration, Instant},
    };

    #[test]
    fn sidebar_width_survives_stale_preference_edits_and_reset() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("settings.toml");
        fs::write(&path, "[terminal]\npadding = 17").unwrap();
        let original = load(&path).unwrap();
        assert_eq!(original.interface.sidebar_width, 220);

        save(&path, &Edit::sidebar_width(331)).unwrap();
        let mut preference = original.clone();
        preference.general.scroll_speed = 2;
        save(&path, &Edit::between(&original, &preference, false)).unwrap();
        let saved = load(&path).unwrap();
        assert_eq!(saved.interface.sidebar_width, 331);
        assert_eq!(saved.terminal.padding, 17);
        assert_eq!(saved.general.scroll_speed, 2);

        let defaults = Appearance::default();
        save(&path, &Edit::reset_preferences(&preference, &defaults)).unwrap();
        let reset = load(&path).unwrap();
        assert_eq!(reset.interface.sidebar_width, 331);
        assert_eq!(reset.terminal.padding, defaults.terminal.padding);
        assert_eq!(reset.general.scroll_speed, defaults.general.scroll_speed);
    }

    #[test]
    fn warning_threshold_round_trips_and_resets_independently() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("settings.toml");
        fs::write(&path, "[extensions]\nusage-limits = false").unwrap();
        let before = load(&path).unwrap();
        assert_eq!(before.usage_limits.warning_threshold, 0);
        let mut next = before.clone();
        next.usage_limits.warning_threshold = 15;
        save(&path, &Edit::between(&before, &next, false)).unwrap();
        assert_eq!(load(&path).unwrap().usage_limits.warning_threshold, 15);
        let mut concurrent = next.clone();
        concurrent.terminal.padding = 17;
        save(&path, &Edit::between(&next, &concurrent, false)).unwrap();
        save(&path, &Edit::between(&next, &before, false)).unwrap();
        let reset = load(&path).unwrap();
        assert_eq!(reset.usage_limits.warning_threshold, 0);
        assert_eq!(reset.terminal.padding, 17);
        assert!(!reset.extensions.0["usage-limits"]);
        fs::write(&path, "[usage_limits]\nwarning_threshold = 150").unwrap();
        assert_eq!(load(&path).unwrap().usage_limits.warning_threshold, 100);
    }

    #[test]
    fn signature_theme_storage_system_override_and_reset() {
        use super::super::{Catalog, ThemeMode, resolve_theme};
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("settings.toml");
        let dir = root.path().join(".config/zed/themes");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("paper.json"), r##"{"themes":[{"name":"Paper","appearance":"light","style":{"terminal.background":"#fedcba"}}]}"##).unwrap();
        let catalog = Catalog::from_home(Some(root.path()));
        let defaults = Appearance::default();
        let mut a = defaults.clone();
        a.appearance.theme = ColorMode::System;
        a.appearance.dock_icon = super::super::DockIcon::Orange;
        a.appearance.dark = "Tuty Aubergine".into();
        a.appearance.light = "Paper · Zed/paper".into();
        a.terminal.theme = "Tuty Dark".into();
        save(&path, &Edit::between(&defaults, &a, false)).unwrap();
        let mut saved = load(&path).unwrap();
        assert!(saved == a);
        for (system, bg) in [(ThemeMode::Light, 0xfedcba), (ThemeMode::Dark, 0x1c181e)] {
            let (mode, _, colors) = resolve_theme(&saved, system, &catalog);
            assert_eq!(mode, system);
            assert_eq!(colors.background, 0);
            let mut inherited = saved.clone();
            inherited.terminal.theme = "Inherit".into();
            assert_eq!(resolve_theme(&inherited, system, &catalog).2.background, bg);
        }
        save(&path, &Edit::between(&saved, &defaults, true)).unwrap();
        saved = load(&path).unwrap();
        assert!(saved == defaults);
        assert!(
            resolve_theme(&saved, ThemeMode::Light, &catalog)
                .0
                .is_dark()
        );
    }

    #[test]
    fn preferences_round_trip_reset_and_report_invalid_paths() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("settings/settings.toml");
        let mut appearance = load(&path).unwrap();
        assert!(appearance == Appearance::default());
        appearance.appearance.theme = ColorMode::Light;
        appearance.appearance.interface_font = "Helvetica".into();
        appearance.terminal.terminal_font = "Monaco".into();
        appearance.appearance.interface_size = 22;
        appearance.terminal.terminal_size = 25;
        save(
            &path,
            &Edit::between(&Appearance::default(), &appearance, true),
        )
        .unwrap();
        assert!(load(&path).unwrap() == appearance);

        fs::write(
            &path,
            "[terminal]\nterminal_size = 200\n[appearance]\ninterface_size = 0",
        )
        .unwrap();
        let oversized = load(&path).unwrap();
        assert_eq!(oversized.terminal.terminal_size, MAX_SIZE);
        assert_eq!(oversized.appearance.interface_size, MIN_SIZE);
        let defaults = Edit::between(&appearance, &Appearance::default(), true);
        save(&path, &defaults).unwrap();
        assert!(load(&path).unwrap() == Appearance::default());
        assert!(save(&path.join("nested.toml"), &defaults).is_err());
    }

    #[test]
    fn only_a_current_explicit_opt_out_skips_confirmation() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("settings.toml");
        assert!(super::requires_confirmation(&path));
        for (value, expected) in [("false", false), ("true", true), ("invalid", true)] {
            std::fs::write(&path, format!("[general]\nconfirm_terminate = {value}")).unwrap();
            assert_eq!(super::requires_confirmation(&path), expected);
        }
    }

    #[test]
    fn git_click_defaults_to_direct_for_new_and_existing_profiles() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("settings.toml");
        assert!(!load(&path).unwrap().interface.show_git_popup_on_click);
        std::fs::write(&path, "[interface]\ntool_animations = false").unwrap();
        assert!(!load(&path).unwrap().interface.show_git_popup_on_click);
    }

    #[test]
    fn git_click_round_trips_both_values_and_preserves_concurrent_edits() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("settings.toml");
        let mut previous = Appearance::default();
        std::fs::write(
            &path,
            "[interface]\ntool_animations = false\n[terminal]\npadding = 17",
        )
        .unwrap();
        for enabled in [true, false] {
            let mut next = previous.clone();
            next.interface.show_git_popup_on_click = enabled;
            save(&path, &Edit::between(&previous, &next, false)).unwrap();
            let saved = load(&path).unwrap();
            assert_eq!(saved.interface.show_git_popup_on_click, enabled);
            assert!(!saved.interface.tool_animations);
            assert_eq!(saved.terminal.padding, 17);
            previous = next;
        }
    }

    #[test]
    fn extension_item_edits_merge_independently() {
        use super::super::extension_bar::{ExtensionItem, ItemDisplay, ItemLocation};
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("settings.toml");
        let original = Appearance::default();
        let mut display = original.clone();
        let mut location = original.clone();
        display.extension_bar.item_mut(ExtensionItem::Git).display = ItemDisplay::Text;
        location.extension_bar.item_mut(ExtensionItem::Git).location = ItemLocation::TitleBar;
        save(&path, &Edit::between(&original, &display, false)).unwrap();
        save(&path, &Edit::between(&original, &location, false)).unwrap();
        let saved = load(&path).unwrap().extension_bar.item(ExtensionItem::Git);
        assert_eq!(saved.display, ItemDisplay::Text);
        assert_eq!(saved.location, ItemLocation::TitleBar);
    }

    #[test]
    fn sparse_panel_profiles_merge_before_and_after_a_concurrent_item_edit() {
        use super::super::extension_bar::{ExtensionItem, ItemDisplay, ItemLocation};
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.toml");
        let editor_only = "[extension_bar.preferences.editor]\nlocation = 'leading'\ndisplay = 'icon'\nvisibility = 'always'\n";
        let git_text = "[extension_bar.preferences.git]\nlocation = 'leading'\ndisplay = 'text'\nvisibility = 'always'\n";

        for (in_memory, on_disk, expected) in [
            ("", editor_only, ItemDisplay::Status),
            (
                editor_only,
                &format!("{editor_only}{git_text}"),
                ItemDisplay::Text,
            ),
        ] {
            let before = super::parse(in_memory).unwrap();
            let mut after = before.clone();
            after.extension_bar.item_mut(ExtensionItem::Git).location = ItemLocation::Trailing;
            fs::write(&path, on_disk).unwrap();
            save(&path, &Edit::between(&before, &after, false)).unwrap();
            let saved = load(&path).unwrap().extension_bar.item(ExtensionItem::Git);
            assert_eq!(saved.location, ItemLocation::Trailing);
            assert_eq!(saved.display, expected);
        }
    }

    #[test]
    fn reset_reenables_an_extension_disabled_by_a_concurrent_writer() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.toml");
        let defaults = Appearance::default();
        fs::write(
            &path,
            "[extensions]\ngit = false\n[terminal]\npadding = 17\n",
        )
        .unwrap();
        save(&path, &Edit::between(&defaults, &defaults, true)).unwrap();
        let saved = load(&path).unwrap();
        assert_eq!(saved.extensions.0.get("git"), Some(&true));
        assert_eq!(saved.terminal.padding, defaults.terminal.padding);
    }

    #[test]
    fn resetting_a_personal_panel_preserves_an_independent_terminal_edit() {
        use super::super::{
            extension_bar::{BarPosition, ExtensionBar, ExtensionItem, ItemDisplay},
            projects::PersonalOverride,
        };

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.toml");
        let root = "/project";
        let mut original = Appearance::default();
        original.projects.overrides.insert(
            root.into(),
            PersonalOverride {
                panel: Some(ExtensionBar::default().into()),
                enabled: [("git".into(), false)].into(),
                ..Default::default()
            },
        );
        let mut changed = original.clone();
        changed
            .projects
            .overrides
            .get_mut(root)
            .unwrap()
            .panel
            .as_mut()
            .unwrap()
            .preferences
            .get_mut(&ExtensionItem::Git)
            .unwrap()
            .display = ItemDisplay::Text;
        let mut inherited = changed.clone();
        inherited.projects.overrides.get_mut(root).unwrap().panel = None;
        let mut positioned = inherited.clone();
        positioned
            .projects
            .overrides
            .get_mut(root)
            .unwrap()
            .position = Some(BarPosition::Right);

        let mut on_disk = original.clone();
        on_disk.terminal.padding = 17;
        fs::write(&path, toml::to_string(&on_disk).unwrap()).unwrap();
        let mut pending = Edit::between(&original, &changed, false);
        pending.merge(Edit::between(&changed, &inherited, false));
        save(&path, &pending).unwrap();
        assert!(
            load(&path).unwrap().projects.overrides[root]
                .panel
                .is_none()
        );

        save(&path, &Edit::between(&inherited, &positioned, false)).unwrap();
        let saved = load(&path).unwrap();
        assert_eq!(saved.terminal.padding, 17);
        assert_eq!(
            saved.projects.overrides[root].enabled.get("git"),
            Some(&false)
        );
        assert_eq!(
            saved.projects.overrides[root].position,
            Some(BarPosition::Right)
        );
    }

    #[test]
    fn edits_leave_an_unreadable_profile_intact() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.toml");
        let contents = "[terminal]\npadding = 17\n[interface]\nsidebar = invalid\n";
        fs::write(&path, contents).unwrap();
        let before = Appearance::default();
        let mut after = before.clone();
        after.terminal.terminal_size = 24;
        assert!(save(&path, &Edit::between(&before, &after, false)).is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), contents);
    }

    #[test]
    fn independent_writers_merge_edits_and_report_the_latest_revision() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("settings.toml");
        let first = Writer::start(path.clone());
        let second = Writer::start(path.clone());
        let original = Appearance::default();
        for revision in 1..=4 {
            first.send(
                revision,
                Edit::between(
                    &original,
                    &Appearance {
                        appearance: Style {
                            theme: ColorMode::Light,
                            interface_size: 16 + revision as u16,
                            ..Style::default()
                        },
                        ..original.clone()
                    },
                    false,
                ),
            );
        }
        second.send(
            1,
            Edit::between(
                &original,
                &Appearance {
                    terminal: Terminal {
                        terminal_size: 24,
                        ..Terminal::default()
                    },
                    ..original.clone()
                },
                false,
            ),
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        while first.results.borrow().revision < 4 || second.results.borrow().revision < 1 {
            assert!(
                Instant::now() < deadline,
                "appearance writer never finished"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(first.results.borrow().error.is_none());
        assert!(second.results.borrow().error.is_none());
        let saved = load(&path).unwrap();
        assert!(saved.appearance.theme == ColorMode::Light);
        assert_eq!(saved.appearance.interface_size, 20);
        assert_eq!(saved.terminal.terminal_size, 24);
    }
}
