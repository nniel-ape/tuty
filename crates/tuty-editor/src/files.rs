//! File system work runs on the background executor.
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

const MAX_TEXT: u64 = 32 * 1024 * 1024;

#[derive(Clone)]
pub(super) struct Source {
    pub path: PathBuf,
    pub project: Option<super::lsp::Project>,
    /// Exact bytes last observed on disk, including the BOM and line endings.
    original: Arc<str>,
}

impl Source {
    pub fn read(path: PathBuf, workspace: &Path) -> Result<Self> {
        let original = read_text(&path)?;
        Ok(Self {
            project: super::lsp::Project::discover(&path, workspace),
            path,
            original: original.into(),
        })
    }

    pub fn text(&self) -> String {
        self.original
            .strip_prefix('\u{feff}')
            .unwrap_or(&self.original)
            .replace("\r\n", "\n")
    }

    fn restore_endings(&self, text: &str) -> String {
        if !self
            .original
            .split_inclusive('\n')
            .any(|s| s.ends_with('\n') && !s.ends_with("\r\n"))
        {
            return text.replace('\n', "\r\n");
        }
        let endings: Vec<_> = self
            .original
            .split_inclusive('\n')
            .map(|s| s.ends_with("\r\n"))
            .collect();
        // Only mixed files need alignment. Preserve the old ending on replacements
        // and use the surrounding convention for newly inserted lines.
        let old = self.text();
        let before: Vec<_> = old.split_inclusive('\n').collect();
        let after: Vec<_> = text.split_inclusive('\n').collect();
        let changes = similar::capture_diff_slices_deadline(
            similar::Algorithm::Myers,
            &before,
            &after,
            Some(std::time::Instant::now() + std::time::Duration::from_millis(300)),
        );
        let mut result = String::with_capacity(text.len());
        for change in changes {
            let replaced = change.old_range();
            for (offset, line) in after[change.new_range()].iter().enumerate() {
                let original = if offset < replaced.len() {
                    replaced.start + offset
                } else {
                    replaced.end.saturating_sub(1)
                };
                if let Some(content) = line.strip_suffix('\n')
                    && endings.get(original) == Some(&true)
                {
                    result.push_str(content);
                    result.push_str("\r\n");
                } else {
                    result.push_str(line);
                }
            }
        }
        result
    }

    /// Keep the previous snapshot on failure so a retry still checks for conflicts.
    pub fn save(&self, mut text: String) -> Result<Self> {
        if self.original.contains("\r\n") {
            text = self.restore_endings(&text);
        }
        if self.original.starts_with('\u{feff}') {
            text.insert(0, '\u{feff}');
        }
        ensure!(
            text.len() as u64 <= MAX_TEXT,
            "File exceeds the 32 MiB editing limit"
        );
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
    fn mixed_line_endings_survive_edits_and_insertions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes");
        std::fs::write(&path, "a\r\nb\nc\n").unwrap();
        let source = Source::read(path.clone(), dir.path()).unwrap();
        let saved = source.save("a\nb\nchanged\n".into()).unwrap();
        assert_eq!(saved.original.as_ref(), "a\r\nb\nchanged\n");
        let saved = saved.save("new\na\nb\nchanged\n".into()).unwrap();
        assert!(saved.original.ends_with("a\r\nb\nchanged\n"));
        let saved = saved.save("b\nchanged\n".into()).unwrap();
        assert_eq!(saved.original.as_ref(), "b\nchanged\n");
    }

    #[test]
    fn save_preserves_executable_bit_bom_and_crlf_and_rejects_external_edits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.sh");
        fs::write(&path, "\u{feff}hello\r\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o751)).unwrap();
        let source = Source::read(path.clone(), dir.path()).unwrap();
        assert_eq!(source.text(), "hello\n");
        let saved = source.save("界🦀\n".into()).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "\u{feff}界🦀\r\n");
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o751);
        fs::write(&path, "other changes").unwrap();
        assert!(saved.save("stale".into()).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "other changes");
        assert_eq!(dir.path().read_dir().unwrap().count(), 1);
    }
}
