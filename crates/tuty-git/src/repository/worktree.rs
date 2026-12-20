//! Capture the disk contents behind the porcelain status rows.
use super::{Area, Change, read};
use anyhow::{Context, Result, ensure};
use nix::fcntl::OFlag;
use std::{
    collections::{HashMap, hash_map::DefaultHasher},
    fs::{self, Metadata, OpenOptions},
    hash::Hasher,
    io::{self, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

/// The disk version authorized by a preview or change row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stage {
    pub(super) change: Change,
    pub(super) versions: HashMap<PathBuf, WorktreeVersion>,
}

impl Stage {
    pub(crate) fn path(&self) -> &Path {
        &self.change.path
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum WorktreeVersion {
    Missing,
    Directory,
    Submodule(Vec<u8>),
    Symlink(PathBuf),
    File { digest: u64, executable: bool },
}

fn same_file(a: &Metadata, b: &Metadata) -> bool {
    a.dev() == b.dev()
        && a.ino() == b.ino()
        && a.len() == b.len()
        && a.mtime() == b.mtime()
        && a.mtime_nsec() == b.mtime_nsec()
        && a.ctime() == b.ctime()
        && a.ctime_nsec() == b.ctime_nsec()
}

fn read_version(path: &Path) -> Result<WorktreeVersion> {
    let before = match path.symlink_metadata() {
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(WorktreeVersion::Missing);
        }
        result => result?,
    };
    let version = if before.is_dir() {
        WorktreeVersion::Directory
    } else if before.is_symlink() {
        WorktreeVersion::Symlink(fs::read_link(path)?)
    } else {
        ensure!(before.is_file(), "Expected a regular worktree file");
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK).bits())
            .open(path)?;
        ensure!(
            same_file(&before, &file.metadata()?),
            "File changed during read"
        );
        let mut digest = DefaultHasher::new();
        let mut buffer = [0; 32 * 1024];
        let mut remaining = before.len();
        while remaining != 0 {
            let len = remaining.min(buffer.len() as u64) as usize;
            file.read_exact(&mut buffer[..len])?;
            digest.write(&buffer[..len]);
            remaining -= len as u64;
        }
        digest.write_u64(before.len());
        WorktreeVersion::File {
            digest: digest.finish(),
            executable: before.mode() & 0o100 != 0,
        }
    };
    ensure!(
        same_file(&before, &path.symlink_metadata()?),
        "File changed during read"
    );
    Ok(version)
}

pub(super) async fn versions(
    root: &Path,
    changes: &[Change],
) -> Result<HashMap<PathBuf, WorktreeVersion>> {
    let paths = changes
        .iter()
        .filter(|change| change.area == Area::Worktree)
        .flat_map(|change| {
            let submodule = change
                .index
                .as_ref()
                .is_some_and(|entry| entry.index_mode == "160000");
            std::iter::once((change.path.clone(), submodule))
                .chain(change.original.clone().map(|path| (path, false)))
        })
        .collect::<HashMap<_, _>>();
    let directory = root.to_path_buf();
    let observed = tokio::task::spawn_blocking(move || {
        paths
            .into_iter()
            .filter_map(|(path, submodule)| {
                let version = read_version(&directory.join(&path)).ok()?;
                Some((path, submodule, version))
            })
            .collect::<Vec<_>>()
    })
    .await
    .context("Read worktree versions")?;
    let mut versions = HashMap::with_capacity(observed.len());
    for (path, submodule, mut version) in observed {
        if submodule && version == WorktreeVersion::Directory {
            let Ok(oid) = read(&root.join(&path), ["rev-parse", "--verify", "HEAD"]).await else {
                continue;
            };
            version = WorktreeVersion::Submodule(oid);
        }
        versions.insert(path, version);
    }
    Ok(versions)
}
