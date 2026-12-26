//! Small GUI state files beside the runtime socket, saved on a single background writer.
use gpui_kit::App;
use serde::{Serialize, de::DeserializeOwned};
use std::{
    io::Write,
    path::{Path, PathBuf},
};
use tokio::sync::watch;

pub(crate) fn path_for(socket: &Path, name: &str) -> Option<PathBuf> {
    let path = socket.with_file_name(name);
    let explicit = ["TUTY_CONFIG", "TUTY_SETTINGS"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from);
    state_path(path, explicit)
}

fn state_path(path: PathBuf, explicit: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    let location = file_location(&path)?;
    // A settings path belongs to its reader and writer even before the
    // file exists. In this case keep GUI state in memory.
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

// A private runtime can still contain files chosen by the user. Only
// recognize our own format and never replace symlinks or unrelated files.
pub(crate) fn read<T: DeserializeOwned>(path: &Path) -> anyhow::Result<Option<T>> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => {
            let bytes = std::fs::read(path)?;
            Ok(Some(serde_json_lenient::from_slice(&bytes)?))
        }
        Ok(_) => anyhow::bail!("state path is not a regular file"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn save<T: Serialize + DeserializeOwned>(path: &Path, state: &T) -> anyhow::Result<()> {
    let directory = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let replaces_state = read::<T>(path)?.is_some();
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(&serde_json_lenient::to_vec(state)?)?;
    file.as_file().sync_all()?;
    if replaces_state {
        file.persist(path)?;
    } else {
        file.persist_noclobber(path)?;
    }
    // A durable rename needs both the file contents and its directory entry.
    std::fs::File::open(directory)?.sync_all()?;
    Ok(())
}

#[derive(Clone, Copy, Default)]
struct Completion {
    revision: u64,
    failed: bool,
}

pub(crate) struct Writer<T> {
    pending: watch::Sender<Option<(u64, T)>>,
    revision: u64,
    saved: watch::Receiver<Completion>,
}

impl<T: Send + Sync + Clone + Serialize + DeserializeOwned + 'static> Writer<T> {
    pub fn new(path: PathBuf, cx: &App) -> Self {
        let (sender, mut pending) = watch::channel::<Option<(u64, T)>>(None);
        let (complete, saved) = watch::channel(Completion::default());
        cx.background_executor()
            .spawn(async move {
                while pending.changed().await.is_ok() {
                    let Some((revision, state)) = pending.borrow_and_update().clone() else {
                        continue;
                    };
                    let failed = save(&path, &state).is_err();
                    if failed {
                        // File paths and parse errors can contain private user data.
                        eprintln!("Could not save GUI state.");
                    }
                    complete.send_replace(Completion { revision, failed });
                }
            })
            .detach();
        Self {
            pending: sender,
            revision: 0,
            saved,
        }
    }
    pub fn failed(&self) -> bool {
        self.saved.borrow().failed || self.pending.is_closed()
    }
    pub fn write(&mut self, state: T) {
        self.revision += 1;
        self.pending.send_replace(Some((self.revision, state)));
    }
    pub fn drain(writer: Option<&Self>) -> impl Future<Output = ()> + use<T> {
        let pending = writer.map(|writer| (writer.saved.clone(), writer.revision));
        async move {
            if let Some((mut saved, revision)) = pending {
                let _ = saved.wait_for(|saved| saved.revision >= revision).await;
            }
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
        assert_eq!(state_path(path.clone(), [path.clone()]), None);
        assert_eq!(state_path(path.clone(), [alias]), None);
        let uppercase = runtime.path().join("COMMAND-HISTORY.JSON");
        assert_eq!(state_path(path.clone(), [uppercase]), None);
        let config = runtime.path().join("config.toml");
        assert_eq!(state_path(path.clone(), [config]), Some(path));
    }
}
