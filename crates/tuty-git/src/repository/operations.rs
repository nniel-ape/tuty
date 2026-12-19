//! Apply explicit operations to the standard Git index and worktree.
use super::process::{Mode, read, run};
use super::{Area, Change, Head, Repository, status};
use anyhow::{Context, Result, bail, ensure};
use nix::{
    errno::Errno,
    fcntl::{Flock, FlockArg, OFlag},
};
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    time::SystemTime,
};

const WRITE_LOCK: &str = "tuty-write.lock";

pub(crate) fn write_stamp(common_dir: &Path) -> Option<SystemTime> {
    fs::symlink_metadata(common_dir.join(WRITE_LOCK))
        .ok()?
        .modified()
        .ok()
}

struct WriteLease(Flock<File>);

impl WriteLease {
    fn acquire(common_dir: &Path) -> Result<Self> {
        // Keep the inode in place so every process locks the same file.
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK).bits())
            .open(common_dir.join(WRITE_LOCK))
            .context("Open the Tuty Git write lock")?;
        ensure!(
            file.metadata()?.is_file(),
            "Expected a regular Tuty Git write lock"
        );
        match Flock::lock(file, FlockArg::LockExclusiveNonblock) {
            Ok(lock) => Ok(Self(lock)),
            Err((_, Errno::EWOULDBLOCK)) => bail!(
                "Another Tuty window is writing to this repository. Try again when it finishes."
            ),
            Err((_, error)) => Err(error).context("Acquire the Tuty Git write lock"),
        }
    }
}

impl Drop for WriteLease {
    fn drop(&mut self) {
        // A completion notification carries no repository data or credentials.
        let _ = self.0.set_modified(SystemTime::now());
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PushTarget {
    pub remote: String,
    pub branch: String,
    tracking: String,
}

#[derive(Debug)]
pub enum Operation {
    Stage(Change),
    Unstage(Change),
    Commit(String),
    Pull,
    Push,
}

pub(super) async fn target(root: &Path, head: &Head) -> Result<Option<PushTarget>> {
    let Some(branch) = &head.name else {
        return Ok(None);
    };
    let reference = format!("refs/heads/{branch}");
    let out = read(
        root,
        [
            "for-each-ref",
            "--format=%(refname)%00%(upstream:remotename)%00%(upstream:remoteref)%00%(upstream)",
            &reference,
        ],
    )
    .await?;
    for line in std::str::from_utf8(&out)?.lines() {
        let fields: Vec<_> = line.split('\0').collect();
        if let [name, remote, destination, tracking] = fields.as_slice()
            && *name == reference
            && !remote.is_empty()
            && *remote != "."
            && let Some(branch) = destination.strip_prefix("refs/heads/")
            && tracking.starts_with("refs/remotes/")
        {
            return Ok(Some(PushTarget {
                remote: (*remote).into(),
                branch: branch.into(),
                tracking: (*tracking).into(),
            }));
        }
    }
    Ok(None)
}

fn same_head(expected: &Head, current: &Head) -> Result<()> {
    ensure!(
        expected.name == current.name
            && expected.oid == current.oid
            && expected.upstream == current.upstream,
        "The active branch changed. Review the refreshed repository and try again."
    );
    Ok(())
}

impl Repository {
    /// Apply one action from this snapshot. The application serializes its own
    /// writes. External Git processes can still change state after validation.
    pub async fn apply(&self, operation: Operation) -> Result<()> {
        // This advisory lease covers Git subprocesses across app processes.
        let _lease = WriteLease::acquire(&self.common_dir)?;
        let (head, changes) = status(&self.root).await?;
        same_head(&self.head, &head)?;
        match operation {
            Operation::Stage(change) => {
                ensure!(
                    change.area == Area::Worktree && changes.contains(&change),
                    "The selected unstaged change is no longer available."
                );
                // Status lists an untracked embedded repository with a trailing slash.
                ensure!(
                    !change.path.as_os_str().as_encoded_bytes().ends_with(b"/"),
                    "Stage this embedded repository from Lazygit or Git."
                );
                let mut args = vec!["update-index".into(), "--add".into(), "--remove".into()];
                if change.kind == 'D' {
                    args.push("--force-remove".into());
                }
                change.paths(&mut args);
                run(&self.root, args, Mode::Write).await?;
            }
            Operation::Unstage(change) => {
                ensure!(
                    change.area == Area::Index && changes.contains(&change),
                    "The selected staged change is no longer available."
                );
                let entry = change.index.as_ref().context("Missing index entry")?;
                let mut args = vec![OsString::from("update-index")];
                if entry.head_mode != "000000" {
                    let mut cache =
                        OsString::from(format!("{},{},", entry.head_mode, entry.head_oid));
                    cache.push(
                        change
                            .original
                            .as_ref()
                            .filter(|_| change.kind == 'R')
                            .unwrap_or(&change.path),
                    );
                    args.extend(["--add".into(), "--cacheinfo".into(), cache]);
                }
                if entry.head_mode == "000000" || change.kind == 'R' {
                    args.extend(["--force-remove".into(), "--".into(), change.path.into()]);
                }
                run(&self.root, args, Mode::Write).await?;
            }
            Operation::Commit(message) => {
                ensure!(!message.trim().is_empty(), "Enter a commit message.");
                ensure!(
                    !changes.iter().any(|change| change.area == Area::Conflict),
                    "Resolve conflicts before committing."
                );
                let staged = |change: &&Change| change.area == Area::Index;
                ensure!(
                    changes.iter().any(|change| change.area == Area::Index),
                    "Stage changes before committing."
                );
                ensure!(
                    self.changes
                        .iter()
                        .filter(staged)
                        .eq(changes.iter().filter(staged)),
                    "Staged changes changed. Review the refreshed index and try again."
                );
                run(&self.root, ["commit", "-m", &message], Mode::Write).await?;
            }
            network @ (Operation::Pull | Operation::Push) => {
                let destination = self.push_target.as_ref().context(
                    "This branch needs a configured remote upstream. Use Lazygit to publish it.",
                )?;
                ensure!(
                    target(&self.root, &head).await?.as_ref() == Some(destination),
                    "The upstream changed. Review the refreshed destination and try again."
                );
                let remote = &destination.remote;
                let branch = format!("refs/heads/{}", destination.branch);
                if matches!(network, Operation::Pull) {
                    let fetch = format!("+{branch}:{}", destination.tracking);
                    run(
                        &self.root,
                        [
                            "fetch",
                            "--no-tags",
                            "--refmap=",
                            "--no-recurse-submodules",
                            "--",
                            remote,
                            &fetch,
                        ],
                        Mode::Write,
                    )
                    .await?;
                    let (current, _) = status(&self.root).await?;
                    same_head(&head, &current)?;
                    ensure!(
                        target(&self.root, &current).await?.as_ref() == Some(destination),
                        "The upstream changed during fetch. Review the refreshed destination."
                    );
                    let oid =
                        read(&self.root, ["rev-parse", "--verify", &destination.tracking]).await?;
                    let oid = std::str::from_utf8(&oid)?.trim();
                    run(
                        &self.root,
                        [
                            "merge",
                            "--ff-only",
                            "--no-squash",
                            "--no-autostash",
                            "--no-overwrite-ignore",
                            "--no-edit",
                            oid,
                        ],
                        Mode::Write,
                    )
                    .await?;
                } else {
                    let local = head
                        .name
                        .as_ref()
                        .context("Select a local branch to push")?;
                    let refs = format!("refs/heads/{local}:{branch}");
                    run(
                        &self.root,
                        [
                            "push",
                            "--no-mirror",
                            "--no-force",
                            "--no-follow-tags",
                            "--recurse-submodules=no",
                            "--",
                            remote,
                            &refs,
                        ],
                        Mode::Write,
                    )
                    .await?;
                }
            }
        }
        Ok(())
    }
}
