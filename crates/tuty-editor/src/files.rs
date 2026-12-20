//! File system work runs on the background executor.
use anyhow::{Context, Result, ensure};
use gpui_kit::component::input::{InputEdit, Rope, RopeExt};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

const MAX_TEXT: u64 = 32 * 1024 * 1024;

/// Only mixed files need an index. One byte per newline in a persistent rope
/// lets an in-flight save share its snapshot with the next edit.
#[derive(Clone, PartialEq)]
pub(super) enum Endings {
    Lf,
    Crlf,
    Mixed(Rope),
}

impl Endings {
    pub(super) fn label(&self) -> &'static str {
        match self {
            Self::Lf => "LF",
            Self::Crlf => "CRLF",
            Self::Mixed(tags) => {
                let mut bytes = tags.bytes();
                match bytes.next() {
                    None => "LF",
                    Some(first) if bytes.all(|byte| byte == first) => {
                        if first == b'C' {
                            "CRLF"
                        } else {
                            "LF"
                        }
                    }
                    Some(_) => "Mixed",
                }
            }
        }
    }

    fn read(original: &str) -> Self {
        if !original.contains("\r\n") {
            return Self::Lf;
        }
        let lines = || {
            original
                .split_inclusive('\n')
                .filter(|line| line.ends_with('\n'))
        };
        if lines().all(|line| line.ends_with("\r\n")) {
            return Self::Crlf;
        }
        let tags: String = lines()
            .map(|line| if line.ends_with("\r\n") { 'C' } else { 'L' })
            .collect();
        Self::Mixed(Rope::from(tags.as_str()))
    }

    fn encode(&self, text: String) -> Result<String> {
        let tags = match self {
            Self::Lf => return Ok(text),
            Self::Crlf => return Ok(text.replace('\n', "\r\n")),
            Self::Mixed(tags) => tags,
        };
        let mut styles = tags.bytes();
        let mut result = String::with_capacity(text.len());
        for line in text.split_inclusive('\n') {
            if let Some(content) = line.strip_suffix('\n') {
                result.push_str(content);
                if styles.next().context("Missing line ending")? == b'C' {
                    result.push('\r');
                }
                result.push('\n');
            } else {
                result.push_str(line);
            }
        }
        ensure!(styles.next().is_none(), "Unmatched line ending");
        Ok(result)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Replay {
    Undo,
    Redo,
}

struct RowShift {
    before: usize,
    after: usize,
    keep_start: bool,
}

/// Mirror just the newline tokens removed by editor transactions. The input
/// replays their edits in reverse for undo and forward for redo. The text and
/// the transaction boundaries stay entirely with the editor.
#[derive(Default)]
pub(super) struct LineHistory {
    pub replay: Option<Replay>,
    deleted: String,
    undone: String,
    // Row boundaries moved since the on-disk snapshot. A save can finish
    // while the user is still editing, so it only consumes its own prefix.
    shifts: Vec<RowShift>,
    saving_through: usize,
}

impl LineHistory {
    pub fn apply(
        &mut self,
        endings: &mut Endings,
        before: &Rope,
        edit: &InputEdit,
        after: &Rope,
        cursor: impl FnOnce() -> Option<usize>,
    ) {
        let start = edit.start_position.row;
        let old_end = edit.old_end_position.row;
        let new_end = edit.new_end_position.row;
        // GPUI Kit 1.0 reports committed IME text as a single whole-buffer
        // replacement. Exclude the unchanged tail from the replaced rows.
        // Ordinary edits and replay already have their exact ranges.
        let whole = self.replay.is_none()
            && old_end != new_end
            && edit.start_byte == 0
            && edit.old_end_byte == before.len()
            && edit.new_end_byte == after.len();
        let tail = if whole {
            unchanged_tail(before, after, cursor())
        } else {
            0
        };
        let old_end = old_end - tail;
        let new_end = new_end - tail;
        if old_end != new_end {
            // Inserting a newline midway through a line leaves the start of
            // that line in place. Inserting at column zero shifts it too.
            let keep_start = !whole && old_end < new_end && edit.old_end_position.column > 0;
            self.shift(old_end, new_end, keep_start);
        }
        self.edit(endings, start, old_end, new_end);
    }

    fn shift(&mut self, before: usize, after: usize, keep_start: bool) {
        // Compare the actual edit boundaries. The insertion bias only applies
        // when projecting a cursor, never when matching an inverse edit.
        if self.shifts.len() > self.saving_through
            && self
                .shifts
                .last()
                .is_some_and(|s| s.before == after && s.after == before)
        {
            self.shifts.pop();
        } else {
            self.shifts.push(RowShift {
                before,
                after,
                keep_start,
            });
        }
    }

    pub fn begin_save(&mut self) {
        self.saving_through = self.shifts.len();
    }

    pub fn finish_save(&mut self, success: bool) {
        if success {
            self.shifts.drain(..self.saving_through);
        }
        self.saving_through = 0;
    }

    pub fn clear_shifts(&mut self) {
        self.shifts.clear();
    }

    /// Convert a zero-based disk row to its current buffer row. Deleted
    /// sections resolve to the nearest surviving row at the edit boundary.
    pub fn buffer_row(&self, row: usize) -> usize {
        self.shifts.iter().fold(row, |row, shift| {
            if row == shift.before && shift.keep_start {
                row
            } else if row >= shift.before {
                shift.after + (row - shift.before)
            } else {
                row.min(shift.after)
            }
        })
    }

    fn edit(&mut self, endings: &mut Endings, start: usize, old_end: usize, new_end: usize) {
        let Endings::Mixed(tags) = endings else {
            return;
        };
        if self.replay.is_none() {
            self.undone.clear();
        }
        // Shared rows keep their own tokens even if the text is identical.
        if new_end < old_end {
            let removed = if self.replay == Some(Replay::Undo) {
                &mut self.undone
            } else {
                &mut self.deleted
            };
            // Limit each history to one full document's worth of markers.
            if removed.len() + old_end - new_end > MAX_TEXT as usize {
                removed.clear();
            }
            if old_end - new_end <= MAX_TEXT as usize {
                removed.extend(tags.slice(new_end..old_end).chunks());
            }
            tags.remove(new_end..old_end);
        } else if new_end > old_end {
            let count = new_end - old_end;
            let restore = match self.replay {
                Some(Replay::Undo) => Some(&mut self.deleted),
                Some(Replay::Redo) => Some(&mut self.undone),
                None => None,
            };
            if let Some(history) = restore {
                if let Some(at) = history.len().checked_sub(count) {
                    tags.insert(old_end, &history[at..]);
                    history.truncate(at);
                    return;
                }
                history.clear();
            }
            let neighbor = if old_end == start && start < tags.len() {
                start
            } else {
                old_end.saturating_sub(1)
            };
            let style = if tags.get_byte(neighbor) == Some(b'C') {
                "C"
            } else {
                "L"
            };
            tags.insert(old_end, &style.repeat(count));
        }
    }
}

fn unchanged_tail(before: &Rope, after: &Rope, cursor: Option<usize>) -> usize {
    // When the caret belongs to this event it disambiguates repeated text.
    // Compare rope slices directly, without copying the document.
    if let Some(cursor) = cursor
        && let Some(old) = before.len().checked_sub(after.len() - cursor)
        && before
            .try_slice(old..)
            .is_ok_and(|s| s == after.slice(cursor..))
    {
        return after.lines_len() - 1 - after.offset_to_point(cursor).row;
    }
    // A later input event may already have moved the caret.
    before
        .bytes_at(before.len())
        .reversed()
        .zip(after.bytes_at(after.len()).reversed())
        .take_while(|(a, b)| a == b)
        .filter(|(a, _)| *a == b'\n')
        .count()
}

#[derive(Clone)]
pub(super) struct Source {
    pub path: PathBuf,
    pub endings: Endings,
    pub project: Option<super::lsp::Project>,
    /// Exact bytes last observed on disk, including the BOM and line endings.
    pub(super) original: Arc<str>,
}

impl Source {
    pub fn read(path: PathBuf, workspace: &Path) -> Result<Self> {
        let original = read_text(&path)?;
        Ok(Self {
            project: super::lsp::Project::discover(&path, workspace),
            path,
            endings: Endings::read(&original),
            original: original.into(),
        })
    }

    pub fn text(&self) -> String {
        self.original
            .strip_prefix('\u{feff}')
            .unwrap_or(&self.original)
            .replace("\r\n", "\n")
    }

    pub(super) fn reread(&self) -> Result<Option<Self>> {
        let current = self.read_current()?;
        Ok((current.original != self.original).then_some(current))
    }

    pub(super) fn read_current(&self) -> Result<Self> {
        let original = read_text(&self.path)?;
        Ok(Self {
            path: self.path.clone(),
            endings: Endings::read(&original),
            project: self.project.clone(),
            original: original.into(),
        })
    }

    pub(super) fn encode_draft(&self, text: String, endings: &Endings) -> Result<String> {
        let mut text = endings.encode(text)?;
        if self.original.starts_with('\u{feff}') {
            text.insert(0, '\u{feff}');
        }
        ensure!(
            text.len() as u64 <= MAX_TEXT,
            "File exceeds the 32 MiB editing limit"
        );
        Ok(text)
    }

    pub(super) fn save_as(
        &self,
        path: PathBuf,
        workspace: &Path,
        text: String,
        endings: Endings,
    ) -> Result<Self> {
        let text = self.encode_draft(text, &endings)?;
        let parent = path.parent().context("Missing parent directory")?;
        let mut pending = tempfile::NamedTempFile::new_in(parent)?;
        pending.write_all(text.as_bytes())?;
        pending.as_file().sync_all()?;
        pending
            .persist_noclobber(&path)
            .context("Create a new document")?;
        Ok(Self {
            project: super::lsp::Project::discover(&path, workspace),
            path,
            endings,
            original: text.into(),
        })
    }

    /// Keep the previous snapshot on failure so a retry still checks for conflicts.
    pub fn save(&self, text: String, endings: Endings) -> Result<Self> {
        let text = self.encode_draft(text, &endings)?;
        let parent = self.path.parent().context("Missing parent directory")?;
        let meta = fs::symlink_metadata(&self.path)?;
        ensure!(
            meta.is_file() && !meta.permissions().readonly(),
            "File is read-only or has been replaced"
        );
        let mut pending = tempfile::NamedTempFile::new_in(parent)?;
        pending.write_all(text.as_bytes())?;
        pending.as_file().set_permissions(meta.permissions())?;
        pending.as_file().sync_all()?;
        ensure!(
            read_text(&self.path)? == self.original.as_ref(),
            "{} changed on disk. Save a copy of your edits before reloading.",
            self.path.display()
        );
        pending.persist(&self.path).context("Replace document")?;
        Ok(Self {
            path: self.path.clone(),
            project: self.project.clone(),
            endings,
            original: text.into(),
        })
    }
}

fn read_text(path: &Path) -> Result<String> {
    let meta = path.metadata()?;
    ensure!(meta.is_file(), "Expected a regular file");
    ensure!(
        meta.len() <= MAX_TEXT,
        "File exceeds the 32 MiB editing limit"
    );
    let mut text = String::new();
    fs::File::open(path)?
        .take(MAX_TEXT + 1)
        .read_to_string(&mut text)
        .context("Expected UTF-8 text")?;
    ensure!(
        text.len() as u64 <= MAX_TEXT && !text.contains('\0'),
        "Cannot edit this binary or oversized file"
    );
    Ok(text)
}

pub(super) fn language(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "rs" => "rust",
        "go" => "go",
        "md" | "markdown" | "mdown" => "markdown",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "tsx",
        "js" | "jsx" | "mjs" | "cjs" => "javascript",
        "json" | "jsonc" => "json",
        "toml" => "toml",
        "yml" | "yaml" => "yaml",
        "sh" | "bash" | "zsh" => "bash",
        "html" | "htm" => "html",
        "css" => "css",
        "py" | "pyi" => "python",
        "c" | "h" => "c",
        "cc" | "cpp" | "hpp" | "cxx" => "cpp",
        "java" => "java",
        "swift" => "swift",
        "diff" | "patch" => "diff",
        _ => "plaintext",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn disk_locations_follow_inserts_deletions_and_in_flight_saves() {
        let mut history = LineHistory::default();
        history.shift(0, 3, false);
        assert_eq!(history.buffer_row(2), 5);
        history.shift(5, 3, false);
        history.shift(3, 5, true);
        assert_eq!(history.buffer_row(0), 3);
        assert_eq!(history.buffer_row(1), 4);
        history.begin_save();
        history.shift(5, 3, false);
        assert_eq!(history.buffer_row(2), 3);
        assert_eq!(history.buffer_row(3), 4);
        history.finish_save(true);
        assert_eq!(history.buffer_row(1), 1);
        assert_eq!(history.buffer_row(4), 3);
        assert_eq!(history.buffer_row(8), 6);
    }

    #[test]
    fn mixed_line_endings_survive_edits_and_insertions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes");
        std::fs::write(&path, "a\r\nb\nc\n").unwrap();
        let source = Source::read(path.clone(), dir.path()).unwrap();
        let mut styles = source.endings.clone();
        let saved = source
            .save("a\nb\nchanged\n".into(), styles.clone())
            .unwrap();
        assert_eq!(saved.original.as_ref(), "a\r\nb\nchanged\n");
        let mut history = LineHistory::default();
        history.edit(&mut styles, 0, 0, 1);
        let saved = saved
            .save("new\na\nb\nchanged\n".into(), styles.clone())
            .unwrap();
        assert_eq!(saved.original.as_ref(), "new\r\na\r\nb\nchanged\n");
        history.edit(&mut styles, 0, 2, 0);
        let saved = saved.save("b\nchanged\n".into(), styles).unwrap();
        assert_eq!(saved.original.as_ref(), "b\nchanged\n");
    }

    #[test]
    fn duplicate_lines_have_independent_endings_and_snapshots() {
        let first = Endings::read("same\r\nsame\nlast\n");
        for (row, expected) in [(0, "same\nlast\n"), (1, "same\r\nlast\n")] {
            let mut styles = first.clone();
            LineHistory::default().edit(&mut styles, row, row + 1, row);
            assert_eq!(styles.encode("same\nlast\n".into()).unwrap(), expected);
        }
        assert_eq!(
            first.encode("same\nsame\nlast\n".into()).unwrap(),
            "same\r\nsame\nlast\n"
        );
    }

    #[test]
    fn undo_redo_and_branching_restore_the_exact_removed_breaks() {
        let mut styles = Endings::read("same\r\nsame\nlast\r\n");
        let mut history = LineHistory::default();
        history.edit(&mut styles, 0, 1, 0);
        history.edit(&mut styles, 0, 2, 0);
        history.replay = Some(Replay::Undo);
        history.edit(&mut styles, 0, 0, 2);
        history.edit(&mut styles, 0, 0, 1);
        assert_eq!(
            styles.encode("same\nsame\nlast\n!".into()).unwrap(),
            "same\r\nsame\nlast\r\n!"
        );
        history.replay = Some(Replay::Redo);
        history.edit(&mut styles, 0, 1, 0);
        assert_eq!(
            styles.encode("same\nlast\n!".into()).unwrap(),
            "same\nlast\r\n!"
        );
        history.replay = Some(Replay::Undo);
        history.edit(&mut styles, 0, 0, 1);
        history.replay = None;
        history.edit(&mut styles, 1, 2, 1);
        assert_eq!(
            styles.encode("same\nlast\n!".into()).unwrap(),
            "same\r\nlast\r\n!"
        );
        history.edit(&mut styles, 1, 1, 2);
        history.replay = Some(Replay::Undo);
        history.edit(&mut styles, 1, 2, 1);
        history.replay = Some(Replay::Redo);
        history.edit(&mut styles, 1, 1, 2);
        assert_eq!(
            styles.encode("same\nnew\nlast\n!".into()).unwrap(),
            "same\r\nnew\r\nlast\r\n!"
        );
    }

    #[test]
    fn save_preserves_executable_bit_bom_and_crlf_and_rejects_external_edits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.sh");
        fs::write(&path, "\u{feff}hello\r\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o751)).unwrap();
        let source = Source::read(path.clone(), dir.path()).unwrap();
        assert_eq!(source.text(), "hello\n");
        let saved = source
            .save("界🦀\n".into(), source.endings.clone())
            .unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "\u{feff}界🦀\r\n");
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o751);
        fs::write(&path, "other changes").unwrap();
        assert!(saved.save("stale".into(), saved.endings.clone()).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "other changes");
        assert_eq!(dir.path().read_dir().unwrap().count(), 1);
    }

    #[test]
    fn save_as_preserves_draft_bytes_and_never_replaces_an_existing_destination() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("original.txt");
        fs::write(&path, "\u{feff}initial\r\n").unwrap();
        let source = Source::read(path.clone(), dir.path()).unwrap();
        fs::write(&path, "edited elsewhere").unwrap();
        let destination = dir.path().join("copy.txt");
        let save_as = |text: &str| {
            source.save_as(destination.clone(), dir.path(), text.into(), Endings::Crlf)
        };
        let copied = save_as("draft\n").unwrap();
        assert_eq!(copied.path, destination);
        assert_eq!(
            fs::read_to_string(&destination).unwrap(),
            "\u{feff}draft\r\n"
        );
        assert!(save_as("other draft\n").is_err());
        assert_eq!(
            fs::read_to_string(&destination).unwrap(),
            "\u{feff}draft\r\n"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "edited elsewhere");
    }
}
