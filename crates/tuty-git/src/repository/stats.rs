//! Numeric Git diff summaries, independent of the continuous patch cache.
use super::{Area, Repository, process::read};
use nix::fcntl::OFlag;
use std::{
    ffi::OsStr,
    fs::File,
    io::Read as _,
    os::unix::{ffi::OsStrExt, fs::OpenOptionsExt as _},
    path::PathBuf,
};

#[derive(Clone, Copy, Default)]
pub(crate) struct Counts {
    pub added: usize,
    pub removed: usize,
}

fn parse(output: &[u8], area: Area, stats: &mut Vec<(Area, PathBuf, Counts)>) {
    let mut records = output.split(|&byte| byte == 0);
    while let Some(record) = records.next() {
        let mut fields = record.splitn(3, |&byte| byte == b'\t');
        let (Some(added), Some(removed), Some(path)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let path = if path.is_empty() {
            records.next();
            let Some(new_name) = records.next() else {
                break;
            };
            new_name
        } else {
            path
        };
        let number = |bytes| std::str::from_utf8(bytes).ok()?.parse().ok();
        if let (Some(added), Some(removed)) = (number(added), number(removed)) {
            stats.push((
                area.clone(),
                PathBuf::from(OsStr::from_bytes(path)),
                Counts { added, removed },
            ));
        }
    }
}

impl Repository {
    pub(crate) async fn change_counts(&self) -> Vec<(Area, PathBuf, Counts)> {
        let (worktree, index) = tokio::join!(
            read(
                &self.root,
                ["diff", "--numstat", "-z", "--no-ext-diff", "--no-textconv"]
            ),
            read(
                &self.root,
                [
                    "diff",
                    "--cached",
                    "--numstat",
                    "-z",
                    "--no-ext-diff",
                    "--no-textconv"
                ]
            )
        );
        let mut stats = Vec::new();
        if let Ok(worktree) = worktree {
            parse(&worktree, Area::Worktree, &mut stats);
        }
        if let Ok(index) = index {
            parse(&index, Area::Index, &mut stats);
        }
        let paths: Vec<_> = self
            .changes
            .iter()
            .filter(|change| change.kind == '?')
            .map(|change| change.path.clone())
            .collect();
        let root = self.root.clone();
        let untracked = tokio::task::spawn_blocking(move || {
            const FILE_LIMIT: u64 = 1024 * 1024;
            let mut budget = 8 * FILE_LIMIT;
            let mut counts = Vec::new();
            for path in paths {
                if budget == 0 {
                    break;
                }
                let absolute = root.join(&path);
                let Some(size) = absolute
                    .symlink_metadata()
                    .ok()
                    .filter(|metadata| metadata.is_file())
                    .map(|metadata| metadata.len())
                else {
                    continue;
                };
                if size > FILE_LIMIT.min(budget) {
                    continue;
                }
                let Ok(file) = File::options()
                    .read(true)
                    .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK).bits())
                    .open(absolute)
                else {
                    continue;
                };
                let limit = FILE_LIMIT.min(budget);
                let mut bytes = Vec::new();
                if file.take(limit + 1).read_to_end(&mut bytes).is_err() {
                    continue;
                }
                budget = budget.saturating_sub(bytes.len() as u64);
                if bytes.len() as u64 > limit || bytes.contains(&0) {
                    continue;
                }
                let added = bytes.iter().filter(|byte| **byte == b'\n').count()
                    + usize::from(bytes.last().is_some_and(|byte| *byte != b'\n'));
                counts.push((Area::Worktree, path, Counts { added, removed: 0 }));
            }
            counts
        })
        .await
        .unwrap_or_default();
        stats.extend(untracked);
        stats
    }
}

#[cfg(test)]
mod tests {
    use super::{Area, parse};
    use std::path::Path;

    #[test]
    fn numeric_summary_pairs_renames_and_skips_binary_rows() {
        let mut stats = vec![];
        parse(
            b"3\t8\tplain\x001\t2\t\x00before\x00after\x00-\t-\timage\x00",
            Area::Index,
            &mut stats,
        );
        assert_eq!(stats.len(), 2);
        assert_eq!(stats[0].1, Path::new("plain"));
        assert_eq!(stats[1].1, Path::new("after"));
        assert_eq!((stats[1].2.added, stats[1].2.removed), (1, 2));
    }
}
