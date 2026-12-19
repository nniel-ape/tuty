//! Exact index operations and the lifetime of a reviewed commit.
use super::{Change, process::read};
use anyhow::{Context, Result, ensure};
use std::{
    ffi::{OsStr, OsString},
    fs::{self, File, OpenOptions},
    io,
    os::unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    path::{Path, PathBuf},
};

impl Change {
    // update-index operates on single entries and rejects file/directory
    // collisions without --replace. A literal pathspec on add or reset would
    // still include every child when a file has become a directory.
    pub(super) fn stage_args(&self, stage: bool) -> Vec<OsString> {
        let mut args = vec![OsString::from("update-index")];
        if stage && self.kind != 'D' {
            args.extend(["--add", "--remove"].map(OsString::from));
            self.paths(&mut args);
            return args;
        }
        if !stage && let Some((oid, mode)) = &self.base {
            let mut entry = OsString::from(format!("{mode},{oid},"));
            entry.push(self.original.as_ref().unwrap_or(&self.path));
            args.extend(["--add".into(), "--cacheinfo".into(), entry]);
            if self.kind != 'R' {
                return args;
            }
        }
        args.extend([
            "--force-remove".into(),
            "--".into(),
            self.path.clone().into(),
        ]);
        args
    }
}

/// Reserve the worktree's real index.lock before revalidating the staged set.
/// Git receives that copy as GIT_INDEX_FILE (including in hooks), so other
/// writers see a normal busy index while the commit is being prepared.
pub(super) struct CommitIndex {
    index: PathBuf,
    lock: PathBuf,
    published: bool,
}

impl CommitIndex {
    pub async fn acquire(root: &Path) -> Result<Self> {
        let path = read(
            root,
            ["rev-parse", "--path-format=absolute", "--git-path", "index"],
        )
        .await?;
        let index = PathBuf::from(OsStr::from_bytes(path.strip_suffix(b"\n").unwrap_or(&path)));
        ensure!(
            index.is_absolute(),
            "Git did not return an absolute index path"
        );
        let lock = index.with_added_extension("lock");
        let mut output = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&lock)
            .context("Cannot lock the Git index. Check for another Git operation")?;
        // Own cleanup only after exclusive creation succeeds.
        let guard = Self {
            index,
            lock,
            published: false,
        };
        let meta = guard
            .index
            .symlink_metadata()
            .context("Read the staged index")?;
        ensure!(meta.is_file(), "Expected a regular Git index");
        io::copy(&mut File::open(&guard.index)?, &mut output)?;
        output.set_permissions(meta.permissions())?;
        Ok(guard)
    }

    pub fn path(&self) -> &Path {
        &self.lock
    }

    pub fn publish(mut self) -> Result<()> {
        fs::rename(&self.lock, &self.index)
            .context("Git created the commit but could not publish the updated index")?;
        self.published = true;
        Ok(())
    }
}

impl Drop for CommitIndex {
    fn drop(&mut self) {
        if !self.published {
            let _ = fs::remove_file(&self.lock);
        }
    }
}
