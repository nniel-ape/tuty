//! Parse Git's machine-readable records. Never round-trip paths through UI text.
use super::{Area, Change, Commit, Head, IndexEntry};
use anyhow::{Context, Result, bail, ensure};
use std::{
    ffi::OsStr,
    os::unix::ffi::OsStrExt,
    path::{Component, PathBuf},
};

fn records(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    bytes.split(|&b| b == 0).filter(|s| !s.is_empty())
}

fn path(bytes: &[u8]) -> Result<PathBuf> {
    let path = PathBuf::from(OsStr::from_bytes(bytes));
    ensure!(
        !path.as_os_str().is_empty()
            && path.components().all(|c| matches!(c, Component::Normal(_))),
        "Invalid repository path"
    );
    Ok(path)
}

fn oid(bytes: &[u8]) -> Result<String> {
    ensure!(
        matches!(bytes.len(), 40 | 64) && bytes.iter().all(u8::is_ascii_hexdigit),
        "Invalid Git object ID"
    );
    Ok(std::str::from_utf8(bytes)?.into())
}

/// Give each preview section its own component path. The UI displays the real
/// Change path, which can occur twice when it has staged and unstaged edits.
pub(super) fn preview_paths(patch: &str, change: &Change, key: usize) -> String {
    use std::fmt::Write as _;
    let mut output = String::with_capacity(patch.len());
    let mut part = 0;
    let mut headers = false;
    let mut name = String::new();
    for line in patch.split_inclusive('\n') {
        if line.starts_with("diff --git ") {
            name = change.preview_path(key, part);
            part += 1;
            headers = true;
            let _ = writeln!(output, "diff --git a/{name} b/{name}");
            continue;
        }
        if line.starts_with("@@") {
            headers = false;
        }
        if headers {
            let replacement = if line.starts_with("--- ") && !line.starts_with("--- /dev/null") {
                Some("--- a/")
            } else if line.starts_with("+++ ") && !line.starts_with("+++ /dev/null") {
                Some("+++ b/")
            } else if line.starts_with("rename from ") {
                Some("rename from ")
            } else if line.starts_with("rename to ") {
                Some("rename to ")
            } else if line.starts_with("copy from ") {
                Some("copy from ")
            } else if line.starts_with("copy to ") {
                Some("copy to ")
            } else {
                None
            };
            if let Some(prefix) = replacement {
                let _ = writeln!(output, "{prefix}{name}");
                continue;
            }
            if line.starts_with("Binary files ") {
                let _ = writeln!(output, "Binary files a/{name} and b/{name} differ");
                continue;
            }
        }
        output.push_str(line);
    }
    output
}

pub(super) fn status(output: &[u8]) -> Result<(Head, Vec<Change>)> {
    let mut head = Head::default();
    let mut changes = vec![];
    let mut lines = records(output);
    while let Some(line) = lines.next() {
        let fields = match line.first() {
            Some(b'#') => {
                if let Some(value) = line.strip_prefix(b"# branch.head ") {
                    if value != b"(detached)" {
                        head.name = Some(std::str::from_utf8(value)?.into());
                    }
                } else if let Some(value) = line.strip_prefix(b"# branch.oid ") {
                    if value != b"(initial)" {
                        head.oid = Some(oid(value)?);
                    }
                } else if let Some(value) = line.strip_prefix(b"# branch.upstream ") {
                    head.upstream = Some(std::str::from_utf8(value)?.into());
                } else if let Some(value) = line.strip_prefix(b"# branch.ab +") {
                    let (ahead, behind) = std::str::from_utf8(value)?
                        .split_once(" -")
                        .context("Invalid tracking counts")?;
                    head.ahead = ahead.parse()?;
                    head.behind = behind.parse()?;
                }
                continue;
            }
            Some(b'?') => {
                changes.push(Change {
                    path: path(line.strip_prefix(b"? ").context("Invalid untracked path")?)?,
                    original: None,
                    kind: '?',
                    index: None,
                    area: Area::Worktree,
                });
                continue;
            }
            Some(b'1') => 9,
            Some(b'2') => 10,
            Some(b'u') => 11,
            _ => bail!("Unknown Git status record"),
        };
        let row: Vec<_> = line.splitn(fields, |&b| b == b' ').collect();
        ensure!(
            row.len() == fields && row[1].len() == 2,
            "Incomplete Git status record"
        );
        let file = path(row[fields - 1])?;
        if fields == 11 {
            changes.push(Change {
                path: file,
                original: None,
                kind: 'U',
                index: None,
                area: Area::Conflict,
            });
            continue;
        }
        let original = if fields == 10 {
            Some(path(lines.next().context("Missing rename source")?)?)
        } else {
            None
        };
        for (&code, area) in row[1].iter().zip([Area::Index, Area::Worktree]) {
            if code != b'.' {
                changes.push(Change {
                    path: file.clone(),
                    original: if matches!(code, b'R' | b'C') {
                        original.clone()
                    } else {
                        None
                    },
                    kind: char::from(code),
                    index: Some(IndexEntry {
                        head_mode: std::str::from_utf8(row[3])?.into(),
                        index_mode: std::str::from_utf8(row[4])?.into(),
                        head_oid: oid(row[6])?,
                        index_oid: oid(row[7])?,
                        worktree_mode: if area == Area::Worktree {
                            Some(std::str::from_utf8(row[5])?.into())
                        } else {
                            None
                        },
                    }),
                    area,
                });
            }
        }
    }
    ensure!(
        head.name.is_some() || head.oid.is_some(),
        "Missing Git branch headers"
    );
    changes.sort_by(|a, b| a.area.cmp(&b.area).then_with(|| a.path.cmp(&b.path)));
    Ok((head, changes))
}

pub(super) const LOG_FIELDS: usize = 6;

pub(super) fn log(bytes: &[u8]) -> Result<Vec<Commit>> {
    let mut fields = bytes.split(|&byte| byte == 0);
    let mut commits = vec![];
    while let Some(id) = fields.next().filter(|id| !id.is_empty()) {
        let mut record = [id; LOG_FIELDS];
        for field in &mut record[1..] {
            *field = fields.next().context("Incomplete Git log record")?;
        }
        commits.push(commit(record)?);
    }
    Ok(commits)
}

pub(super) fn commit(
    [id, parents, author, date, refs, subject]: [&[u8]; LOG_FIELDS],
) -> Result<Commit> {
    let parents = parents
        .split(|&byte| byte == b' ')
        .filter(|parent| !parent.is_empty())
        .map(oid)
        .collect::<Result<_>>()?;
    Ok(Commit {
        id: oid(id)?,
        parents,
        author: String::from_utf8_lossy(author).into_owned(),
        date: String::from_utf8_lossy(date).into_owned(),
        refs: String::from_utf8_lossy(refs).into_owned(),
        subject: String::from_utf8_lossy(subject).into_owned(),
    })
}

pub(super) fn committed(id: &str, bytes: &[u8]) -> Result<Vec<Change>> {
    let mut entries = records(bytes);
    let mut changes = vec![];
    while let Some(status) = entries.next() {
        let kind = char::from(status[0]);
        let mut next = || path(entries.next().context("Missing path in commit")?);
        let original = if matches!(kind, 'R' | 'C') {
            Some(next()?)
        } else {
            None
        };
        changes.push(Change {
            path: next()?,
            original,
            kind,
            index: None,
            area: Area::Commit(id.into()),
        });
    }
    Ok(changes)
}

/// Git expresses an empty hunk range as the line *before* the insertion.
pub(super) fn worktree_line(diff: &[u8], line: usize) -> Result<usize> {
    fn span(s: &str) -> Result<(usize, usize)> {
        let (start, count) = s.split_once(',').unwrap_or((s, "1"));
        let count = count.parse::<usize>()?;
        Ok((start.parse::<usize>()? + usize::from(count == 0), count))
    }

    ensure!(
        diff.split(|&b| b == b'\n')
            .filter(|s| s.starts_with(b"diff --git "))
            .nth(1)
            .is_none(),
        "The comparison now includes multiple files. Refresh Git and try again."
    );
    let mut mapped = line;
    for header in diff
        .split(|&b| b == b'\n')
        .filter_map(|s| s.strip_prefix(b"@@ -"))
    {
        let header = String::from_utf8_lossy(header);
        let (range, _) = header.split_once(" @@").context("Missing hunk range")?;
        let (old, new) = range.split_once(" +").context("Missing modified range")?;
        let (from, removed) = span(old)?;
        let (to, added) = span(new)?;
        if line < from {
            break;
        }
        let offset = line - from;
        if offset < removed {
            return Ok(to + offset.min(added.saturating_sub(1)));
        }
        mapped = to + added + offset - removed;
    }
    Ok(mapped)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inserted_removed_and_replaced_lines_map_to_the_worktree() {
        let patch = b"@@ -0,0 +1,2 @@\n@@ -3,2 +4,0 @@\n@@ -6,2 +6 @@ body\n";
        let lines = (1..=8)
            .map(|n| worktree_line(patch, n).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(lines, [3, 4, 5, 5, 5, 6, 6, 7]);
    }

    #[test]
    fn unusual_paths_are_data_and_headers_are_extensible() {
        let raw = b"# branch.head main\0# branch.extra example\0# branch.ab +2 -4\0?  :*\n\xff \0";
        let (head, files) = status(raw).unwrap();
        assert_eq!((head.ahead, head.behind), (2, 4));
        assert_eq!(files[0].path.as_os_str().as_bytes(), b" :*\n\xff ");
        assert!(status(b"# branch.head main\0? ../outside\0").is_err());
        assert!(status(b"# branch.head main\x002 R.\0").is_err());
    }

    #[test]
    fn preview_keys_keep_patch_lines_and_rename_status() {
        use gpui_kit::component::diff::{DiffFile, DiffFileStatus};
        let change = Change {
            path: "renamed.rs".into(),
            original: Some("old.rs".into()),
            kind: 'R',
            index: None,
            area: Area::Index,
        };
        let patch = "diff --git a/old.rs b/renamed.rs\nsimilarity index 50%\nrename from old.rs\nrename to renamed.rs\n--- a/old.rs\n+++ b/renamed.rs\n@@ -1 +1 @@\n--- text\n+++ text\n";
        let first = DiffFile::parse(&preview_paths(patch, &change, 2)).unwrap();
        let second = DiffFile::parse(&preview_paths(patch, &change, 3)).unwrap();
        assert_eq!(first[0].status(), DiffFileStatus::Renamed);
        assert_ne!(first[0].path(), second[0].path());
        assert_eq!(first[0].path().as_str(), "file-2-0.rs");
        assert_eq!(
            first[0]
                .source_lines()
                .map(|(_, line)| line.as_str())
                .collect::<Vec<_>>(),
            ["-- text", "++ text"]
        );
    }
}
