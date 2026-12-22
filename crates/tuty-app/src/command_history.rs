//! Recent GUI command invocations, shared by windows in the same runtime.
use gpui_kit::{App, Global};
use serde::{Deserialize, Serialize};
use std::{
    io::Write,
    path::{Path, PathBuf},
};
use tokio::sync::watch;

const LIMIT: usize = 32;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct HistoryFile {
    tuty_recent_commands: Vec<String>,
}

#[derive(Default)]
pub(crate) struct History {
    keys: Vec<String>,
    revision: u64,
    writer: Option<watch::Sender<(u64, Vec<String>)>>,
    saved: Option<watch::Receiver<u64>>,
}

impl Global for History {}

pub(crate) fn path_for(socket: &Path) -> Option<PathBuf> {
    let path = socket.with_file_name("command-history.json");
    let explicit = ["TUTY_CONFIG", "TUTY_SETTINGS"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from);
    history_path(path, explicit)
}

fn history_path(path: PathBuf, explicit: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    let location = file_location(&path)?;
    // A settings path belongs to its reader and writer even before the
    // file exists. In this case keep command history in memory.
    let reserved_name = location.file_name()?;
    let collides = explicit
        .into_iter()
        .filter_map(|config| file_location(&config))
        .any(|config| {
            // macOS commonly uses case-insensitive volumes. Compare the reserved
            // ASCII file name even when neither spelling has been created yet.
            config.parent() == location.parent()
                && config
                    .file_name()
                    .is_some_and(|name| name.eq_ignore_ascii_case(reserved_name))
        });
    (!collides).then_some(path)
}

fn file_location(path: &Path) -> Option<PathBuf> {
    let mut path = std::env::current_dir().ok()?.join(path);
    for _ in 0..40 {
        match std::fs::read_link(&path) {
            Ok(target) => path = path.parent()?.join(target),
            Err(_) => return Some(path.parent()?.canonicalize().ok()?.join(path.file_name()?)),
        }
    }
    None
}

impl History {
    pub(crate) fn load(path: &Path) -> Self {
        let keys = match read(path) {
            Ok(Some(file)) => file.tuty_recent_commands,
            Ok(None) => Vec::new(),
            Err(error) => {
                eprintln!("Could not load command history: {error:#}");
                Vec::new()
            }
        };
        let mut history = Self::default();
        for key in keys {
            if !history.keys.contains(&key) {
                history.keys.push(key);
            }
            if history.keys.len() == LIMIT {
                break;
            }
        }
        history
    }

    pub(crate) fn install(mut self, path: Option<PathBuf>, cx: &mut App) {
        let Some(path) = path else {
            cx.set_global(self);
            return;
        };
        let (writer, mut pending) = watch::channel((0_u64, Vec::<String>::new()));
        let (complete, saved) = watch::channel(0_u64);
        cx.background_executor()
            .spawn(async move {
                while pending.changed().await.is_ok() {
                    let (revision, keys) = pending.borrow_and_update().clone();
                    if let Err(error) = save(&path, &keys) {
                        eprintln!("Could not save command history: {error:#}");
                    }
                    complete.send_replace(revision);
                }
            })
            .detach();
        self.writer = Some(writer);
        self.saved = Some(saved);
        cx.set_global(self);
    }

    fn remember(&mut self, key: String) {
        self.keys.retain(|entry| entry != &key);
        self.keys.insert(0, key);
        self.keys.truncate(LIMIT);
    }
}

// A private runtime can still contain files chosen by the user. Only
// recognize our own format and never replace symlinks or unrelated files.
fn read(path: &Path) -> anyhow::Result<Option<HistoryFile>> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => {
            let bytes = std::fs::read(path)?;
            Ok(Some(serde_json_lenient::from_slice(&bytes)?))
        }
        Ok(_) => anyhow::bail!("command history path is not a regular file"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn save(path: &Path, keys: &[String]) -> anyhow::Result<()> {
    let directory = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let replaces_history = read(path)?.is_some();
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(&serde_json_lenient::to_vec(&HistoryFile {
        tuty_recent_commands: keys.to_vec(),
    })?)?;
    file.as_file().sync_all()?;
    if replaces_history {
        file.persist(path)?;
    } else {
        file.persist_noclobber(path)?;
    }
    Ok(())
}

pub(crate) fn record(cx: &mut App, key: String) {
    if !cx.has_global::<History>() {
        return;
    }
    let history = cx.global_mut::<History>();
    history.remember(key);
    history.revision += 1;
    if let Some(writer) = &history.writer {
        writer.send_replace((history.revision, history.keys.clone()));
    }
}

pub(crate) fn keys(cx: &App) -> &[String] {
    cx.try_global::<History>()
        .map_or(&[], |history| history.keys.as_slice())
}

pub(crate) fn drain(cx: &App) -> impl Future<Output = ()> + use<> {
    let pending = cx
        .try_global::<History>()
        .and_then(|history| Some((history.saved.clone()?, history.revision)));
    async move {
        if let Some((mut saved, revision)) = pending {
            let _ = saved.wait_for(|saved| *saved >= revision).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_avoids_explicit_config_paths_before_they_exist() {
        let runtime = tempfile::tempdir().unwrap();
        let path = runtime.path().join("command-history.json");
        let alias = runtime.path().join("settings.toml");
        std::os::unix::fs::symlink("command-history.json", &alias).unwrap();

        assert!(!path.exists());
        assert_eq!(history_path(path.clone(), [path.clone()]), None);
        assert_eq!(history_path(path.clone(), [alias]), None);
        let uppercase = runtime.path().join("COMMAND-HISTORY.JSON");
        assert_eq!(history_path(path.clone(), [uppercase]), None);
        let config = runtime.path().join("config.toml");
        assert_eq!(history_path(path.clone(), [config]), Some(path));
    }

    #[test]
    fn history_round_trips_in_recent_order_and_is_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        let mut history = History::default();
        for n in 0..40 {
            history.remember(format!("builtin:{n}"));
        }
        history.remember("builtin:20".into());
        save(&path, &history.keys).unwrap();
        let restored = History::load(&path);
        assert_eq!(restored.keys.len(), LIMIT);
        assert_eq!(&restored.keys[..2], ["builtin:20", "builtin:39"]);
        assert_eq!(restored.keys, history.keys);
        let foreign = "palette_shortcut = \"cmd-shift-l\"\n";
        std::fs::write(&path, foreign).unwrap();
        assert!(History::load(&path).keys.is_empty());
        assert!(save(&path, &history.keys).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), foreign);
    }
}
