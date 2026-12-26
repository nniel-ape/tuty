//! Recent GUI command invocations, shared by windows in the same runtime.
use crate::runtime_file::{self, Writer};
use gpui_kit::{App, Global};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
const LIMIT: usize = 32;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct HistoryFile {
    tuty_recent_commands: Vec<String>,
}

#[derive(Default)]
pub(crate) struct History {
    keys: Vec<String>,
    writer: Option<Writer<HistoryFile>>,
}

impl Global for History {}

impl History {
    pub(crate) fn load(path: &Path) -> Self {
        let keys = match runtime_file::read::<HistoryFile>(path) {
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
        self.writer = path.map(|path| Writer::new(path, cx));
        cx.set_global(self);
    }

    fn remember(&mut self, key: String) {
        self.keys.retain(|entry| entry != &key);
        self.keys.insert(0, key);
        self.keys.truncate(LIMIT);
    }
}

pub(crate) fn record(cx: &mut App, key: String) {
    if !cx.has_global::<History>() {
        return;
    }
    let history = cx.global_mut::<History>();
    history.remember(key);
    if let Some(writer) = &mut history.writer {
        writer.write(HistoryFile {
            tuty_recent_commands: history.keys.clone(),
        });
    }
}
pub(crate) fn keys(cx: &App) -> &[String] {
    cx.try_global::<History>()
        .map_or(&[], |history| history.keys.as_slice())
}

pub(crate) fn drain(cx: &App) -> impl Future<Output = ()> + use<> {
    Writer::drain(
        cx.try_global::<History>()
            .and_then(|history| history.writer.as_ref()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    fn save(path: &Path, keys: &[String]) -> anyhow::Result<()> {
        runtime_file::save(
            path,
            &HistoryFile {
                tuty_recent_commands: keys.to_vec(),
            },
        )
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
