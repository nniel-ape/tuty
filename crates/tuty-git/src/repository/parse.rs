//! Parse Git's machine-readable records. Never round-trip paths through UI text.
use super::{Area, Branch, Change, Commit, Head};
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
                    area: Area::Worktree,
                    index: None,
                    base: None,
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
                area: Area::Conflict,
                index: None,
                base: None,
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
                    index: Some((oid(row[7])?, std::str::from_utf8(row[4])?.into())),
                    base: if area == Area::Index && !matches!(code, b'A' | b'C') {
                        Some((oid(row[6])?, std::str::from_utf8(row[3])?.into()))
                    } else {
                        None
                    },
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

pub(super) fn branches(output: &[u8]) -> Result<Vec<Branch>> {
    let mut branches = Vec::new();
    for line in output.split(|&b| b == b'\n').filter(|s| !s.is_empty()) {
        // Git ref names cannot contain LF or NUL.
        let row: Vec<_> = line.split(|&b| b == 0).collect();
        ensure!(row.len() == 6, "Invalid branch record");
        if !row[5].is_empty() {
            continue; // symbolic reference such as origin/HEAD
        }
        let (name, remote) = if let Some(name) = row[0].strip_prefix(b"refs/heads/") {
            (name, false)
        } else if let Some(name) = row[0].strip_prefix(b"refs/remotes/") {
            (name, true)
        } else {
            continue;
        };
        let destination = if row[3].is_empty() || row[4].is_empty() {
            None
        } else {
            Some((
                std::str::from_utf8(row[3])?.into(),
                std::str::from_utf8(row[4])?.into(),
            ))
        };
        branches.push(Branch {
            name: std::str::from_utf8(name)?.into(),
            remote,
            short_id: std::str::from_utf8(row[1])?.into(),
            upstream: (!row[2].is_empty()).then(|| String::from_utf8_lossy(row[2]).into_owned()),
            destination,
        });
    }
    branches.sort_by_key(|b| b.remote);
    Ok(branches)
}

pub(super) fn log(bytes: &[u8]) -> Result<Vec<Commit>> {
    let mut commits = vec![];
    // Keep empty fields (root parents, refs and even an empty subject).
    let mut fields = bytes.split(|&b| b == 0);
    while let Some(id) = fields.next().filter(|s| !s.is_empty()) {
        let mut next = || fields.next().context("Incomplete Git log record");
        let parents = next()?
            .split(|&b| b == b' ')
            .filter(|s| !s.is_empty())
            .map(oid)
            .collect::<Result<_>>()?;
        commits.push(Commit {
            id: oid(id)?,
            parents,
            author: String::from_utf8_lossy(next()?).into_owned(),
            date: String::from_utf8_lossy(next()?).into_owned(),
            refs: String::from_utf8_lossy(next()?).into_owned(),
            subject: String::from_utf8_lossy(next()?).into_owned(),
        });
    }
    Ok(commits)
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
            area: Area::Commit(id.into()),
            index: None,
            base: None,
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
}
