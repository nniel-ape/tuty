//! Apply explicit operations to the standard Git index and worktree.
use super::process::{Mode, read, run, visit_records, write_input};
use super::{Area, Change, Head, Repository, Stage, status, worktree};
use anyhow::{Context, Result, bail, ensure};
use nix::{
    errno::Errno,
    fcntl::{Flock, FlockArg, OFlag},
};
use std::{
    collections::{BTreeSet, HashSet},
    fs::{File, OpenOptions},
    ops::Bound::{Excluded, Unbounded},
    os::unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    path::Path,
    time::SystemTime,
};

const WRITE_LOCK: &str = "tuty-write.lock";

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

#[derive(Clone, Debug)]
pub struct LocalBranch {
    pub name: String,
    oid: String,
}

#[derive(Debug)]
pub enum Operation {
    Stage(Stage),
    StageMany(Vec<Stage>),
    Unstage(Change),
    UnstageMany(Vec<Change>),
    Commit(String),
    Fetch,
    Pull,
    Push,
    Switch(LocalBranch),
}

pub(super) struct Upstream {
    pub remote: String,
    destination: String,
    tracking: String,
}

impl Upstream {
    pub(super) fn push_target(&self) -> Option<PushTarget> {
        let branch = self.destination.strip_prefix("refs/heads/")?;
        self.tracking
            .starts_with("refs/remotes/")
            .then(|| PushTarget {
                remote: self.remote.clone(),
                branch: branch.to_owned(),
                tracking: self.tracking.clone(),
            })
    }
}

async fn target(root: &Path, head: &Head) -> Result<Option<PushTarget>> {
    Ok(upstream(root, head)
        .await?
        .and_then(|upstream| upstream.push_target()))
}

pub(super) async fn upstream(root: &Path, head: &Head) -> Result<Option<Upstream>> {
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
        {
            return Ok(Some(Upstream {
                remote: (*remote).into(),
                destination: (*destination).into(),
                tracking: (*tracking).into(),
            }));
        }
    }
    Ok(None)
}

pub(super) async fn fetch_target(
    root: &Path,
    upstream: Option<&Upstream>,
) -> Result<(Option<String>, bool)> {
    let output = read(root, ["remote"]).await?;
    let remotes: Vec<_> = std::str::from_utf8(&output)?
        .lines()
        .filter(|name| !name.is_empty())
        .collect();
    let selected = if let Some(upstream) = upstream {
        remotes
            .iter()
            .copied()
            .find(|remote| *remote == upstream.remote)
    } else {
        remotes
            .iter()
            .copied()
            .find(|name| *name == "origin")
            .or_else(|| (remotes.len() == 1).then(|| remotes[0]))
    };
    Ok((selected.map(ToOwned::to_owned), !remotes.is_empty()))
}

pub(super) async fn push_urls(root: &Path, remote: &str) -> Result<Vec<u8>> {
    // Includes pushurl and Git's pushInsteadOf expansion. Keep URLs out of
    // feedback and process arguments: they may contain credentials.
    read(root, ["remote", "get-url", "--push", "--all", "--", remote]).await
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
    pub async fn local_branches(&self) -> Result<Vec<LocalBranch>> {
        let output = read(
            &self.root,
            [
                "for-each-ref",
                "--format=%(refname)%00%(objectname)",
                "refs/heads/",
            ],
        )
        .await?;
        Ok(std::str::from_utf8(&output)?
            .lines()
            .filter_map(|line| {
                let (reference, oid) = line.split_once('\0')?;
                let name = reference.strip_prefix("refs/heads/")?;
                Some(LocalBranch {
                    name: name.into(),
                    oid: oid.into(),
                })
            })
            .collect())
    }

    /// Apply one action from this snapshot. The application serializes its own
    /// writes. External Git processes can still change state after validation.
    pub async fn apply(&self, operation: Operation) -> Result<()> {
        self.apply_from(&self.root, operation).await
    }

    /// Revalidate the initiating directory after taking the repository lease.
    pub async fn apply_from(&self, project: &Path, operation: Operation) -> Result<()> {
        // This advisory lease covers Git subprocesses across app processes.
        let _lease = WriteLease::acquire(&self.common_dir)?;
        let current = Self::discover(project)
            .await
            .context("Resolve the current Git worktree")?;
        ensure!(
            current.root == self.root
                && current.git_dir == self.git_dir
                && current.common_dir == self.common_dir,
            "The workspace's Git worktree changed. Review the refreshed repository and try again."
        );
        let (head, changes) = status(&self.root).await?;
        same_head(&self.head, &head)?;
        match operation {
            Operation::Stage(stage) => {
                self.stage_changes(&changes, std::slice::from_ref(&stage))
                    .await?;
            }
            Operation::StageMany(stages) => self.stage_changes(&changes, &stages).await?,
            Operation::Unstage(change) => {
                self.unstage_changes(&changes, std::slice::from_ref(&change))
                    .await?;
            }
            Operation::UnstageMany(staged) => self.unstage_changes(&changes, &staged).await?,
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
            Operation::Switch(branch) => {
                ensure!(
                    !changes.iter().any(|change| change.area == Area::Conflict),
                    "Resolve conflicts before switching branches."
                );
                for marker in [
                    "MERGE_HEAD",
                    "CHERRY_PICK_HEAD",
                    "REVERT_HEAD",
                    "rebase-apply",
                    "rebase-merge",
                    "sequencer",
                    "BISECT_START",
                ] {
                    ensure!(
                        !self.git_dir.join(marker).try_exists()?,
                        "Finish the current Git operation before switching branches."
                    );
                }
                let reference = format!("refs/heads/{}", branch.name);
                let current = read(&self.root, ["rev-parse", "--verify", &reference]).await?;
                ensure!(
                    std::str::from_utf8(&current)?.trim() == branch.oid,
                    "The target branch changed. Reopen the branch list and try again."
                );
                run(
                    &self.root,
                    [
                        "switch",
                        "--no-guess",
                        "--no-overwrite-ignore",
                        "--",
                        &branch.name,
                    ],
                    Mode::Write,
                )
                .await?;
            }
            Operation::Fetch => {
                let remote = self
                    .fetch_remote
                    .as_deref()
                    .context("Select a Git remote before fetching.")?;
                let upstream = upstream(&self.root, &head).await?;
                let (current, _) = fetch_target(&self.root, upstream.as_ref()).await?;
                ensure!(
                    current.as_deref() == Some(remote),
                    "The fetch remote changed. Review the refreshed destination."
                );
                run(
                    &self.root,
                    ["fetch", "--no-recurse-submodules", "--", remote],
                    Mode::Write,
                )
                .await?;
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
                    let expected = self.push_urls.as_deref().context(
                        "No verified push destination. Refresh the remote before pushing.",
                    )?;
                    let urls = push_urls(&self.root, remote).await?;
                    ensure!(
                        expected == urls,
                        "The effective push destination changed. Review the refreshed remote and try again."
                    );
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

    async fn stage_changes(&self, current: &[Change], stages: &[Stage]) -> Result<()> {
        let changes: Vec<_> = stages.iter().map(|stage| stage.change.clone()).collect();
        ensure!(
            !changes.is_empty()
                && changes
                    .iter()
                    .all(|change| { change.area == Area::Worktree && current.contains(change) }),
            "A selected unstaged change is no longer available."
        );
        let versions = worktree::versions(&self.root, &changes).await?;
        for stage in stages {
            ensure!(
                stage
                    .versions
                    .iter()
                    .all(|(path, version)| versions.get(path) == Some(version)),
                "{} changed on disk. Review the refreshed changes and try again.",
                stage.change.path.display()
            );
        }
        let mut paths = Vec::new();
        // Clear obsolete entries before adding paths that may reuse the same namespace.
        for change in &changes {
            if change.kind == 'D' {
                index_path(&mut paths, &change.path);
            } else if change.kind == 'R'
                && let Some(original) = &change.original
            {
                index_path(&mut paths, original);
            }
        }
        for change in changes.iter().filter(|change| change.kind != 'D') {
            index_path(&mut paths, &change.path);
        }
        write_input(
            &self.root,
            ["update-index", "--add", "--remove", "-z", "--stdin"],
            &paths,
        )
        .await
    }

    async fn unstage_changes(&self, current: &[Change], staged: &[Change]) -> Result<()> {
        ensure!(
            !staged.is_empty()
                && staged
                    .iter()
                    .all(|change| { change.area == Area::Index && current.contains(change) }),
            "A selected staged change is no longer available."
        );
        let removing: HashSet<_> = staged
            .iter()
            .filter(|change| {
                change.kind == 'R'
                    || change
                        .index
                        .as_ref()
                        .is_some_and(|entry| entry.head_mode == "000000")
            })
            .map(|change| change.path.as_path())
            .collect();
        let mut missing = BTreeSet::new();
        let mut removals = Vec::new();
        let mut restores = Vec::new();
        for change in staged {
            let entry = change.index.as_ref().context("Missing index entry")?;
            if removing.contains(change.path.as_path()) {
                removals.extend_from_slice(b"0 ");
                removals.extend(std::iter::repeat_n(b'0', entry.index_oid.len()));
                removals.push(b'\t');
                index_path(&mut removals, &change.path);
            }
            if entry.head_mode != "000000" {
                let path = change
                    .original
                    .as_deref()
                    .filter(|_| change.kind == 'R')
                    .unwrap_or(&change.path);
                if matches!(change.kind, 'D' | 'R') {
                    missing.insert(path);
                }
                restores.extend_from_slice(entry.head_mode.as_bytes());
                restores.push(b' ');
                restores.extend_from_slice(entry.head_oid.as_bytes());
                restores.push(b'\t');
                index_path(&mut restores, path);
            }
        }
        if !missing.is_empty() {
            // --index-info replaces colliding index entries. Stream names to
            // include intent-to-add and keep the viewer's output limit out of writes.
            let mut collision = None;
            visit_records(&self.root, ["ls-files", "-z", "--cached"], |name| {
                let path = Path::new(std::ffi::OsStr::from_bytes(name));
                if collision.is_some() || path.as_os_str().is_empty() || removing.contains(path) {
                    return;
                }
                collision = path
                    .ancestors()
                    .find(|ancestor| missing.contains(*ancestor))
                    .map(Path::to_path_buf)
                    .or_else(|| {
                        missing
                            .range::<Path, _>((Excluded(path), Unbounded))
                            .next()
                            .filter(|child| child.starts_with(path))
                            .map(|child| child.to_path_buf())
                    });
            })
            .await?;
            if let Some(path) = collision {
                bail!(
                    "Unstaging {} also requires selecting its conflicting index paths.",
                    path.display()
                );
            }
        }
        removals.extend(restores);
        write_input(
            &self.root,
            ["update-index", "-z", "--index-info"],
            &removals,
        )
        .await
    }
}

fn index_path(input: &mut Vec<u8>, path: &Path) {
    input.extend_from_slice(path.as_os_str().as_bytes());
    input.push(0);
}
