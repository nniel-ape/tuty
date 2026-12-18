//! Serializes appearance edits across windows and app processes.
use super::{Appearance, MAX_SIZE, MIN_SIZE};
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
    let style = &mut appearance.appearance;
    style.interface_size = style.interface_size.clamp(MIN_SIZE, MAX_SIZE);
    style.sidebar_size = style.sidebar_size.clamp(10, 22);
    style.row_height = style.row_height.clamp(22, 40);
    style.inactive_mute = style.inactive_mute.min(80);
    appearance.general.scroll_speed = appearance.general.scroll_speed.clamp(1, 10);
    let terminal = &mut appearance.terminal;
    terminal.terminal_size = terminal.terminal_size.clamp(MIN_SIZE, MAX_SIZE);
    terminal.padding = terminal.padding.min(32);
    terminal.line_height = terminal.line_height.clamp(100, 200);
    Ok(appearance)
}

// Merge only explicitly edited keys, including edits from other GUI processes.
#[derive(Default)]
pub(super) struct Edit(std::collections::BTreeMap<(String, String), toml::Value>);
impl Edit {
    fn table(value: &Appearance) -> toml::Table {
        toml::Table::try_from(value).expect("settings consist of serializable scalar sections")
    }
    pub(super) fn between(previous: &Appearance, next: &Appearance, reset: bool) -> Self {
        let old = Self::table(previous);
        let mut edit = Self::default();
        for (section, fields) in Self::table(next) {
            for (key, value) in fields.as_table().expect("settings section") {
                if reset || &old[&section][key] != value {
                    edit.0.insert((section.clone(), key.clone()), value.clone());
                }
            }
        }
        edit
    }
    fn merge(&mut self, next: Self) {
        self.0.extend(next.0);
    }
    fn apply(&self, appearance: Appearance) -> toml::Table {
        let mut table = Self::table(&appearance);
        for ((section, key), value) in &self.0 {
            table[section][key] = value.clone();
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
        Ok(source) => parse(&source).unwrap_or_default(),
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
