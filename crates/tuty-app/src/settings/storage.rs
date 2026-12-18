//! Serializes appearance edits across windows and app processes.
use super::{Appearance, ColorMode, MAX_SIZE, MIN_SIZE};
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
        Err(error) => return Err(error).context("read appearance.toml"),
    };
    parse(&source)
}

fn parse(source: &str) -> Result<Appearance> {
    let mut appearance: Appearance = toml::from_str(source).context("parse appearance.toml")?;
    appearance.interface_size = appearance.interface_size.clamp(MIN_SIZE, MAX_SIZE);
    appearance.terminal_size = appearance.terminal_size.clamp(MIN_SIZE, MAX_SIZE);
    Ok(appearance)
}

#[derive(Default)]
pub(super) struct Edit {
    theme: Option<ColorMode>,
    interface_font: Option<String>,
    interface_size: Option<u16>,
    terminal_font: Option<String>,
    terminal_size: Option<u16>,
}

impl Edit {
    pub(super) fn between(previous: &Appearance, next: &Appearance, reset: bool) -> Self {
        Self {
            theme: (reset || next.theme != previous.theme).then_some(next.theme),
            interface_font: (reset || next.interface_font != previous.interface_font)
                .then(|| next.interface_font.clone()),
            interface_size: (reset || next.interface_size != previous.interface_size)
                .then_some(next.interface_size),
            terminal_font: (reset || next.terminal_font != previous.terminal_font)
                .then(|| next.terminal_font.clone()),
            terminal_size: (reset || next.terminal_size != previous.terminal_size)
                .then_some(next.terminal_size),
        }
    }

    fn merge(&mut self, next: Self) {
        self.theme = next.theme.or(self.theme);
        self.interface_font = next.interface_font.or(self.interface_font.take());
        self.interface_size = next.interface_size.or(self.interface_size);
        self.terminal_font = next.terminal_font.or(self.terminal_font.take());
        self.terminal_size = next.terminal_size.or(self.terminal_size);
    }

    fn apply(&self, appearance: Appearance) -> Appearance {
        Appearance {
            theme: self.theme.unwrap_or(appearance.theme),
            interface_font: self
                .interface_font
                .clone()
                .unwrap_or(appearance.interface_font),
            interface_size: self.interface_size.unwrap_or(appearance.interface_size),
            terminal_font: self
                .terminal_font
                .clone()
                .unwrap_or(appearance.terminal_font),
            terminal_size: self.terminal_size.unwrap_or(appearance.terminal_size),
        }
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
        .context("write appearance.toml")?;
    file.as_file().sync_all().context("flush appearance.toml")?;
    file.persist(path).context("replace appearance.toml")?;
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
    use super::{Appearance, ColorMode, Edit, MAX_SIZE, MIN_SIZE, Writer, load, save};
    use std::{
        fs,
        time::{Duration, Instant},
    };

    #[test]
    fn preferences_round_trip_reset_and_report_invalid_paths() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("settings/appearance.toml");
        let mut appearance = load(&path).unwrap();
        assert!(appearance == Appearance::default());
        appearance.theme = ColorMode::Light;
        appearance.interface_font = "Helvetica".into();
        appearance.terminal_font = "Monaco".into();
        appearance.interface_size = 22;
        appearance.terminal_size = 25;
        save(
            &path,
            &Edit::between(&Appearance::default(), &appearance, true),
        )
        .unwrap();
        assert!(load(&path).unwrap() == appearance);

        fs::write(&path, "terminal_size = 200\ninterface_size = 0").unwrap();
        let oversized = load(&path).unwrap();
        assert_eq!(oversized.terminal_size, MAX_SIZE);
        assert_eq!(oversized.interface_size, MIN_SIZE);
        let defaults = Edit::between(&appearance, &Appearance::default(), true);
        save(&path, &defaults).unwrap();
        assert!(load(&path).unwrap() == Appearance::default());
        assert!(save(&path.join("nested.toml"), &defaults).is_err());
    }

    #[test]
    fn independent_writers_merge_edits_and_report_the_latest_revision() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("appearance.toml");
        let first = Writer::start(path.clone());
        let second = Writer::start(path.clone());
        let original = Appearance::default();
        for revision in 1..=4 {
            first.send(
                revision,
                Edit::between(
                    &original,
                    &Appearance {
                        theme: ColorMode::Light,
                        interface_size: 16 + revision as u16,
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
                    terminal_size: 24,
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
        assert!(saved.theme == ColorMode::Light);
        assert_eq!(saved.interface_size, 20);
        assert_eq!(saved.terminal_size, 24);
    }
}
