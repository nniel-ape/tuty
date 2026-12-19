//! Immutable, repository-relative snapshots. Run all methods on the Git worker.
//! The caller refreshes after each attempted mutation, including failures.
mod index;
mod parse;
mod process;
use anyhow::{Context, Result, bail, ensure};
use gpui_kit::component::diff::{DiffFile, DiffSide};
use index::CommitIndex;
use process::{Mode, read, run, run_with_index};
use std::{
    ffi::{OsStr, OsString},
    io::Read,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};
use tuty_extension::FileLocation;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Head {
    pub name: Option<String>,
    pub oid: Option<String>,
    pub upstream: Option<String>,
    pub ahead: usize,
    pub behind: usize,
}

#[derive(Clone, Debug)]
pub struct Branch {
    pub name: String,
    pub remote: bool,
    pub short_id: String,
    pub upstream: Option<String>,
    destination: Option<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Area {
    Conflict,
    Worktree,
    Index,
    Commit(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub area: Area,
    pub path: PathBuf,
    pub original: Option<PathBuf>,
    pub kind: char,
    // Snapshot the index blob and mode, so a commit cannot silently include
    // intervening edits staged from a terminal or another Tuty window.
    index: Option<(String, String)>,
    // Exact HEAD entry for restoring this path without traversing a directory.
    base: Option<(String, String)>,
}

impl Change {
    fn paths(&self, args: &mut Vec<OsString>) {
        args.push("--".into());
        if let Some(old) = &self.original
            && self.kind == 'R'
        {
            args.push(old.into());
        }
        args.push(self.path.clone().into());
    }
}

#[derive(Clone, Debug)]
pub struct Commit {
    pub id: String,
    pub parents: Vec<String>,
    pub author: String,
    pub date: String,
    pub refs: String,
    pub subject: String,
}

pub struct Details {
    pub message: String,
    pub changes: Vec<Change>,
}

pub struct History {
    pub commits: Vec<Commit>,
    pub more: bool,
}

#[derive(Clone, Debug)]
pub enum Operation {
    Stage(Change),
    Unstage(Change),
    Commit(String),
    Switch(String),
    Create(String),
    Fetch,
    Pull,
    Push,
}

pub struct Repository {
    pub root: PathBuf,
    pub head: Head,
    pub changes: Vec<Change>,
    pub branches: Vec<Branch>,
}

async fn status(root: &Path, index: Option<&Path>) -> Result<(Head, Vec<Change>)> {
    let output = run_with_index(
        root,
        [
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=all",
            "--renames",
            "--ahead-behind",
        ],
        Mode::Read,
        index,
    )
    .await?;
    parse::status(&output)
}

impl Repository {
    /// Resolve the enclosing worktree, including a linked worktree or a
    /// project opened below the repository root.
    pub async fn open(project: &Path) -> Result<Self> {
        let bytes = read(project, ["rev-parse", "--show-toplevel"]).await?;
        let root = PathBuf::from(OsStr::from_bytes(
            bytes.strip_suffix(b"\n").unwrap_or(&bytes),
        ));
        ensure!(root.is_absolute(), "Git did not return a worktree");
        let ((head, changes), refs) = tokio::try_join!(
            status(&root, None),
            read(
                &root,
                [
                    "for-each-ref",
                    "--sort=-committerdate",
                    "--format=%(refname)%00%(objectname:short)%00%(upstream:short)%00%(upstream:remotename)%00%(upstream:remoteref)%00%(symref)",
                    "refs/heads",
                    "refs/remotes"
                ]
            ),
        )?;
        let branches = parse::branches(&refs)?;
        Ok(Self {
            root,
            head,
            changes,
            branches,
        })
    }

    /// Keep a topological prefix intact as the user requests older history.
    pub async fn history(&self, limit: usize) -> Result<History> {
        ensure!((1..=10_000).contains(&limit), "Invalid history limit");
        let count = format!("--max-count={}", limit + 1);
        let mut args = vec![
            "log",
            "--topo-order",
            "--decorate=short",
            "--no-show-signature",
            "--no-notes",
            "--no-color",
            "--date=short",
            "-z",
            &count,
            "--format=%H%x00%P%x00%an%x00%ad%x00%D%x00%s",
            "--branches",
            "--tags",
            "--remotes",
        ];
        if let Some(head) = &self.head.oid {
            args.push(head);
        }
        args.push("--");
        let mut commits = parse::log(&read(&self.root, args).await?)?;
        let more = commits.len() > limit;
        commits.truncate(limit);
        Ok(History { commits, more })
    }

    /// Show a merge relative to its first parent, like the comparison opened
    /// when clicking its main lineage in the graph.
    pub async fn details(&self, commit: &Commit) -> Result<Details> {
        let id = &commit.id;
        let (message, names) = tokio::try_join!(
            read(
                &self.root,
                [
                    "show",
                    "-s",
                    "--no-color",
                    "--no-show-signature",
                    "--format=%B",
                    id,
                    "--"
                ]
            ),
            read(
                &self.root,
                [
                    "show",
                    "--format=",
                    "--first-parent",
                    "--root",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-show-signature",
                    "--find-renames",
                    "--name-status",
                    "-z",
                    id,
                    "--"
                ]
            ),
        )?;
        Ok(Details {
            message: String::from_utf8_lossy(&message).trim_end().to_owned(),
            changes: parse::committed(id, &names)?,
        })
    }

    /// Prepare a single native diff off the foreground thread. Isolating
    /// patches keeps large repositories and binary changes navigable.
    pub async fn patch(&self, file: &Change, full: bool) -> Result<Vec<DiffFile>> {
        let mut args: Vec<OsString> = vec![];
        let mut mode = Mode::Read;
        match &file.area {
            Area::Commit(_) => args.extend(
                [
                    "show",
                    "--first-parent",
                    "--root",
                    "--format=",
                    "--no-show-signature",
                ]
                .map(Into::into),
            ),
            Area::Index => args.extend(["diff", "--cached"].map(Into::into)),
            Area::Worktree if file.kind == '?' => {
                let meta = self.root.join(&file.path).symlink_metadata()?;
                ensure!(
                    meta.is_file() || meta.is_symlink(),
                    "Select a regular file for a preview"
                );
                args.extend(["diff", "--no-index"].map(Into::into));
                mode = Mode::Untracked;
            }
            Area::Worktree => args.push("diff".into()),
            Area::Conflict => return self.conflict(file),
        }
        args.extend(
            [
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--src-prefix=a/",
                "--dst-prefix=b/",
                if full {
                    "--unified=1000000"
                } else {
                    "--unified=6"
                },
            ]
            .map(OsString::from),
        );
        if mode == Mode::Untracked {
            args.extend(["--", "/dev/null"].map(OsString::from));
            args.push(if file.path == Path::new("-") {
                "./-".into()
            } else {
                file.path.clone().into()
            });
        } else {
            args.push("--find-renames".into());
            if let Area::Commit(id) = &file.area {
                args.push(id.into());
            }
            file.paths(&mut args);
        }
        let bytes = run(&self.root, args, mode).await?;
        if bytes.is_empty() {
            return Ok(vec![]);
        }
        ensure!(
            bytes.iter().filter(|&&b| b == b'\n').take(50_001).count() <= 50_000,
            "This diff exceeds 50,000 lines. Select a smaller change."
        );
        let text = String::from_utf8_lossy(&bytes);
        DiffFile::parse(&text).context("Read Git patch")
    }

    fn conflict(&self, file: &Change) -> Result<Vec<DiffFile>> {
        let path = self.root.join(&file.path);
        ensure!(
            path.symlink_metadata()?.is_file(),
            "No working file for this conflict"
        );
        let mut text = String::new();
        std::fs::File::open(path)?
            .take(2_000_001)
            .read_to_string(&mut text)?;
        ensure!(
            text.len() <= 2_000_000 && !text.contains('\0'),
            "Conflict is binary or too large"
        );
        Ok(vec![DiffFile::parse_conflicts(
            file.path.to_string_lossy().into_owned(),
            &text,
        )?])
    }

    /// Map an index or original-side line into the file on disk. A removed
    /// line lands on the closest surviving line in the same hunk.
    pub async fn location(
        &self,
        file: &Change,
        side: DiffSide,
        line: usize,
    ) -> Result<FileLocation> {
        ensure!(
            matches!(file.area, Area::Worktree | Area::Index | Area::Conflict) && file.kind != 'D',
            "There is no working file for this change"
        );
        let path = self.root.join(&file.path);
        ensure!(
            path.is_file(),
            "The file is no longer present in the working tree"
        );
        // Follow the same two comparisons the viewer shows. A direct
        // HEAD-to-worktree diff can lose a staged rename after further edits.
        let mut line = line;
        if file.area == Area::Index && side == DiffSide::Original {
            line = self.map_line(file, true, line).await?;
        }
        // A conflict preview already uses line numbers including its markers.
        if file.area == Area::Index || file.area == Area::Worktree && side == DiffSide::Original {
            line = self.map_line(file, false, line).await?;
        }
        Ok(FileLocation {
            path,
            directory: None,
            position: Some((line.max(1), 1)),
        })
    }

    async fn map_line(&self, file: &Change, staged: bool, line: usize) -> Result<usize> {
        let mut args = Vec::from(
            [
                "diff",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--find-renames",
                "--unified=0",
                "--inter-hunk-context=0",
            ]
            .map(OsString::from),
        );
        if staged {
            args.push("--cached".into());
            args.push(self.head.oid.as_ref().context("No previous commit")?.into());
            file.paths(&mut args);
        } else if file.area == Area::Worktree {
            file.paths(&mut args);
        } else {
            args.push("--".into());
            args.push(file.path.clone().into());
        }
        parse::worktree_line(&read(&self.root, args).await?, line)
    }

    /// Explicit push destination for this branch. Publishing an untracked
    /// branch never implicitly pushes the other branches in the repository.
    pub fn push_target(&self) -> Option<(String, String)> {
        let local = self.head.name.as_ref()?;
        if self.head.upstream.is_some() {
            let branch = self
                .branches
                .iter()
                .find(|b| !b.remote && &b.name == local)?;
            let (remote, reference) = branch.destination.as_ref()?;
            if remote == "." || remote.starts_with('-') {
                return None;
            }
            Some((
                remote.clone(),
                reference.strip_prefix("refs/heads/")?.to_owned(),
            ))
        } else {
            Some(("origin".into(), local.clone()))
        }
    }

    /// Apply one explicit user command to the state shown in this snapshot.
    /// No force, destructive checkout, automatic stash, merge or rebase.
    pub async fn apply(&self, action: &Operation) -> Result<()> {
        let locked = if matches!(action, Operation::Commit(_)) {
            ensure!(
                self.changes.iter().any(|c| c.area == Area::Index),
                "Stage changes before committing"
            );
            Some(CommitIndex::acquire(&self.root).await?)
        } else {
            None
        };
        let index = locked.as_ref().map(CommitIndex::path);
        let (head, changes) = status(&self.root, index).await?;
        ensure!(
            head.name == self.head.name && head.oid == self.head.oid,
            "The active branch changed. Review the refreshed state and try again."
        );
        let mut args = Vec::<OsString>::new();
        match action {
            Operation::Stage(file) | Operation::Unstage(file) => {
                let stage = matches!(action, Operation::Stage(_));
                ensure!(
                    file.area == if stage { Area::Worktree } else { Area::Index }
                        && changes.contains(file),
                    "The selected change is no longer available"
                );
                args = file.stage_args(stage);
            }
            Operation::Commit(message) => {
                let message = message.trim();
                ensure!(!message.is_empty(), "Enter a commit message");
                ensure!(
                    !changes.iter().any(|c| c.area == Area::Conflict),
                    "Resolve the conflicts before committing"
                );
                let staged = |c: &&Change| c.area == Area::Index;
                ensure!(
                    self.changes
                        .iter()
                        .filter(staged)
                        .eq(changes.iter().filter(staged)),
                    "Staged changes changed. Review the index before committing."
                );
                args.extend(["commit", "-m", message].map(OsString::from));
            }
            Operation::Switch(name) | Operation::Create(name) => {
                ensure!(
                    !name.is_empty() && !name.starts_with('-'),
                    "Invalid branch name"
                );
                read(
                    &self.root,
                    ["check-ref-format", &format!("refs/heads/{name}")],
                )
                .await
                .context("Invalid branch name")?;
                if matches!(action, Operation::Create(_)) {
                    args.extend(["switch", "-c", name].map(OsString::from));
                } else {
                    ensure!(
                        self.branches.iter().any(|b| !b.remote && &b.name == name),
                        "Select a local branch"
                    );
                    args.extend(
                        ["switch", "--no-overwrite-ignore", "--no-guess", "--", name]
                            .map(OsString::from),
                    );
                }
            }
            Operation::Fetch => args.push("fetch".into()),
            Operation::Pull => {
                ensure!(
                    head.upstream.is_some() && self.head.upstream == head.upstream,
                    "Select a branch with a configured upstream"
                );
                // pull does not forward --no-overwrite-ignore. Fetch the
                // configured upstream, then let merge protect ignored files.
                let (remote, reference) = self
                    .branches
                    .iter()
                    .find(|b| !b.remote && Some(&b.name) == head.name.as_ref())
                    .and_then(|b| b.destination.as_ref())
                    .context("Missing upstream destination")?;
                if remote != "." {
                    run(
                        &self.root,
                        ["fetch", "--no-recurse-submodules", "--", remote, reference],
                        Mode::Write,
                    )
                    .await?;
                    let (current, _) = status(&self.root, None).await?;
                    ensure!(
                        current.name == head.name
                            && current.oid == head.oid
                            && current.upstream == head.upstream,
                        "The branch changed during fetch. Review the refreshed state."
                    );
                }
                args.extend(
                    [
                        "merge",
                        "--ff-only",
                        "--no-autostash",
                        "--no-overwrite-ignore",
                        "--no-edit",
                        "@{upstream}",
                    ]
                    .map(OsString::from),
                );
            }
            Operation::Push => {
                ensure!(
                    head.upstream == self.head.upstream,
                    "The upstream changed. Review the new destination."
                );
                let Some((remote, name)) = self.push_target() else {
                    bail!("Select a branch with a remote push destination");
                };
                // The user confirms exactly one branch. Do not send other
                // refs or submodule commits through push.followTags or
                // push.recurseSubmodules in their Git configuration.
                args.extend(
                    ["push", "--no-follow-tags", "--recurse-submodules=no"].map(OsString::from),
                );
                if head.upstream.is_none() {
                    args.push("--set-upstream".into());
                }
                args.push(remote.into());
                let local = head.name.context("Select a local branch to push")?;
                args.push(format!("refs/heads/{local}:refs/heads/{name}").into());
            }
        }
        run_with_index(&self.root, args, Mode::Write, index).await?;
        if let Some(locked) = locked {
            locked.publish()?;
        }
        Ok(())
    }
}
