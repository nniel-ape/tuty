//! Worktree snapshots and operations backed by the system Git.
mod operations;
mod parse;
pub use operations::{LocalBranch, Operation, PushTarget};
mod process;
mod stats;
pub(crate) use stats::Counts;
mod worktree;
use anyhow::{Context, Result, ensure};
use gpui_kit::component::diff::{DiffFile, DiffSide};
use process::{Mode, read, run, visit_records_while};
use std::{
    ffi::{OsStr, OsString},
    io::Read,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};
use tuty_extension::FileLocation;
pub use worktree::Stage;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Head {
    pub name: Option<String>,
    pub oid: Option<String>,
    pub upstream: Option<String>,
    pub ahead: usize,
    pub behind: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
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
    index: Option<IndexEntry>,
}

impl Change {
    pub(crate) fn preview_path(&self, key: usize, part: usize) -> String {
        let extension = self
            .path
            .extension()
            .and_then(OsStr::to_str)
            .filter(|ext| ext.bytes().all(|byte| byte.is_ascii_alphanumeric()))
            .unwrap_or("txt");
        format!("file-{key}-{part}.{extension}")
    }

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

#[derive(Clone, Debug, PartialEq, Eq)]
struct IndexEntry {
    head_mode: String,
    index_mode: String,
    head_oid: String,
    index_oid: String,
    worktree_mode: Option<String>,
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

#[derive(PartialEq, Eq)]
pub(super) struct WorktreeIdentity {
    pub root: PathBuf,
    pub common_dir: PathBuf,
    pub git_dir: PathBuf,
}

pub struct Repository {
    pub root: PathBuf,
    pub head: Head,
    pub changes: Vec<Change>,
    pub common_dir: PathBuf,
    pub(crate) git_dir: PathBuf,
    pub push_target: Option<PushTarget>,
    pub(super) push_urls: Option<Vec<u8>>,
    pub fetch_remote: Option<String>,
    pub has_remotes: bool,
}

async fn status(root: &Path) -> Result<(Head, Vec<Change>)> {
    let output = read(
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
    )
    .await?;
    parse::status(&output)
}

pub(super) async fn bar_status(project: &Path) -> Result<tuty_extension::BarStatus> {
    use std::collections::BTreeSet;

    // Background status avoids reading worktree blob contents or invoking configured
    // diff drivers. The Git view still performs a full status when the user opens it.
    let top = run(project, ["rev-parse", "--show-toplevel"], Mode::Passive).await?;
    let root = PathBuf::from(OsStr::from_bytes(top.strip_suffix(b"\n").unwrap_or(&top)));
    ensure!(root.is_absolute(), "Git did not return a worktree");
    let (branch, upstream, worktree, staged, untracked, conflicts) = tokio::join!(
        run(
            &root,
            ["symbolic-ref", "--quiet", "--short", "HEAD"],
            Mode::Passive
        ),
        run(
            &root,
            ["rev-list", "--left-right", "--count", "HEAD...@{upstream}"],
            Mode::Passive
        ),
        run(
            &root,
            [
                "diff-files",
                "--name-only",
                "-z",
                "--no-ext-diff",
                "--no-textconv",
                "--ignore-submodules=all"
            ],
            Mode::Passive
        ),
        run(
            &root,
            [
                "diff-index",
                "--cached",
                "--name-only",
                "-z",
                "--no-ext-diff",
                "--no-textconv",
                "--ignore-submodules=all",
                "HEAD",
                "--"
            ],
            Mode::Passive
        ),
        run(
            &root,
            ["ls-files", "--others", "--exclude-standard", "-z"],
            Mode::Passive
        ),
        run(&root, ["ls-files", "--unmerged", "-z"], Mode::Passive),
    );
    let staged = match staged {
        Ok(staged) => staged,
        Err(_) => run(&root, ["ls-files", "--cached", "-z"], Mode::Passive).await?,
    };
    let worktree = worktree?;
    let untracked = untracked?;
    let count = [&worktree, &staged, &untracked]
        .into_iter()
        .flat_map(|paths| paths.split(|&byte| byte == 0))
        .filter(|path| !path.is_empty())
        .collect::<BTreeSet<_>>()
        .len();
    let branch = branch
        .as_deref()
        .map_or_else(|_| "Detached HEAD".into(), String::from_utf8_lossy);
    let branch = branch.trim_end_matches('\n');
    let upstream = upstream.unwrap_or_default();
    let mut counts = upstream
        .split(|byte| byte.is_ascii_whitespace())
        .filter_map(|s| std::str::from_utf8(s).ok()?.parse::<usize>().ok());
    let ahead = counts.next().unwrap_or(0);
    let behind = counts.next().unwrap_or(0);
    let paths = if count == 1 { "path" } else { "paths" };
    Ok(tuty_extension::BarStatus {
        text: format!("{branch}  ↑{ahead} ↓{behind}  ~{count}"),
        detail: format!(
            "{branch} · {ahead} ahead · {behind} behind · about {count} changed {paths}"
        ),
        badge: (count > 0).then_some(count),
        badge_text: None,
        approximate: true,
        active: false,
        relevant: true,
        attention: !conflicts?.is_empty(),
        progress: None,
    })
}

impl Repository {
    /// Capture the exact worktree version before showing a preview or offering Stage.
    pub async fn prepare_stage(&self, change: &Change) -> Result<Stage> {
        let mut prepared = self.prepare_stages(std::slice::from_ref(change)).await?;
        prepared.pop().context("Missing selected unstaged change")
    }

    /// Capture all requested rows in one pass over the selected worktree paths.
    pub async fn prepare_stages(&self, changes: &[Change]) -> Result<Vec<Stage>> {
        ensure!(
            !changes.is_empty()
                && changes.iter().all(|change| {
                    change.area == Area::Worktree && self.changes.contains(change)
                }),
            "Expected unstaged changes"
        );
        ensure!(
            changes.iter().all(|change| !change
                .path
                .as_os_str()
                .as_encoded_bytes()
                .ends_with(b"/")),
            "Stage this embedded repository from Lazygit or Git."
        );
        ensure!(
            changes
                .iter()
                .all(|change| !change.index.as_ref().is_some_and(|entry| {
                    entry.worktree_mode.as_deref() == Some("160000") && entry.index_mode != "160000"
                })),
            "Stage a conversion to an embedded repository from Lazygit or Git."
        );
        let observed = worktree::versions(&self.root, changes).await?;
        changes
            .iter()
            .map(|change| {
                let versions = std::iter::once(&change.path)
                    .chain(change.original.as_ref())
                    .map(|path| {
                        let version = observed.get(path).context(
                            "Could not read the worktree file. Refresh Git and try again.",
                        )?;
                        Ok((path.clone(), version.clone()))
                    })
                    .collect::<Result<_>>()?;
                Ok(Stage {
                    change: change.clone(),
                    versions,
                })
            })
            .collect()
    }

    pub(crate) async fn verify_stage(&self, stage: &Stage) -> Result<()> {
        let current = worktree::versions(&self.root, std::slice::from_ref(&stage.change)).await?;
        ensure!(
            current == stage.versions,
            "The worktree file changed on disk. Review the refreshed changes and try again."
        );
        Ok(())
    }

    /// Resolve the enclosing worktree, including a linked worktree or a
    /// project opened below the repository root.
    pub(super) async fn discover(project: &Path) -> Result<WorktreeIdentity> {
        let bytes = read(project, ["rev-parse", "--show-toplevel"]).await?;
        let root = PathBuf::from(OsStr::from_bytes(
            bytes.strip_suffix(b"\n").unwrap_or(&bytes),
        ));
        ensure!(root.is_absolute(), "Git did not return a worktree");
        let common = read(
            &root,
            ["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )
        .await?;
        let common_dir = PathBuf::from(OsStr::from_bytes(
            common.strip_suffix(b"\n").unwrap_or(&common),
        ))
        .canonicalize()
        .context("Resolve Git common directory")?;
        let git_dir = read(&root, ["rev-parse", "--absolute-git-dir"]).await?;
        let git_dir = PathBuf::from(OsStr::from_bytes(
            git_dir.strip_suffix(b"\n").unwrap_or(&git_dir),
        ));
        Ok(WorktreeIdentity {
            root,
            common_dir,
            git_dir,
        })
    }

    pub async fn open(project: &Path) -> Result<Self> {
        let WorktreeIdentity {
            root,
            common_dir,
            git_dir,
        } = Self::discover(project).await?;
        let (head, changes) = status(&root).await?;
        let upstream = operations::upstream(&root, &head).await?;
        let (fetch_remote, has_remotes) =
            operations::fetch_target(&root, upstream.as_ref()).await?;
        let target = upstream.and_then(|upstream| upstream.push_target());
        let push_urls = if let Some(target) = &target {
            operations::push_urls(&root, &target.remote).await.ok()
        } else {
            None
        };
        Ok(Self {
            root,
            common_dir,
            git_dir,
            push_target: target,
            push_urls,
            fetch_remote,
            has_remotes,
            head,
            changes,
        })
    }

    /// Keep a topological prefix intact as the user requests older history.
    fn history_args<'a>(&'a self, limit: Option<&'a str>, include_body: bool) -> Vec<&'a str> {
        let mut args = vec![
            "log",
            "--topo-order",
            "--decorate=short",
            "--no-show-signature",
            "--no-notes",
            "--no-color",
            "--date=short",
            "-z",
            if include_body {
                "--format=%H%x00%P%x00%an%x00%ad%x00%D%x00%s%x00%B"
            } else {
                "--format=%H%x00%P%x00%an%x00%ad%x00%D%x00%s"
            },
            "--branches",
            "--tags",
            "--remotes",
        ];
        args.extend(limit);
        args.extend(self.head.oid.as_deref());
        args.push("--");
        args
    }

    pub async fn history(&self, limit: usize) -> Result<History> {
        ensure!((1..=10_000).contains(&limit), "Invalid history limit");
        let count = format!("--max-count={}", limit + 1);
        let mut commits =
            parse::log(&read(&self.root, self.history_args(Some(&count), false)).await?)?;
        let more = commits.len() > limit;
        commits.truncate(limit);
        Ok(History { commits, more })
    }

    pub async fn search_history(&self, query: &str, limit: usize) -> Result<History> {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return self.history(limit).await;
        }
        ensure!((1..=10_000).contains(&limit), "Invalid history limit");
        let mut commits = Vec::new();
        let mut fields = Vec::with_capacity(parse::LOG_FIELDS);
        let mut parse_error = None;
        visit_records_while(&self.root, self.history_args(None, true), |field| {
            if fields.len() < parse::LOG_FIELDS {
                fields.push(field.to_vec());
                return true;
            }
            let record = std::array::from_fn(|index| fields[index].as_slice());
            // The body is the final field, and %s folds a multiline subject
            // the same way it appears in the list.
            if [record[0], record[2], record[4], record[5], field]
                .into_iter()
                .any(|field| {
                    String::from_utf8_lossy(field)
                        .to_lowercase()
                        .contains(&query)
                })
            {
                match parse::commit(record) {
                    Ok(commit) => commits.push(commit),
                    Err(error) => {
                        parse_error = Some(error);
                        return false;
                    }
                }
            }
            fields.clear();
            commits.len() <= limit
        })
        .await?;
        if let Some(error) = parse_error {
            return Err(error);
        }
        ensure!(fields.is_empty(), "Incomplete Git log record");
        let more = commits.len() > limit;
        commits.truncate(limit);
        Ok(History { commits, more })
    }

    /// Show a merge relative to its first parent, like the comparison opened
    /// when clicking its main lineage in the graph.
    pub async fn details(&self, commit: &Commit) -> Result<Details> {
        let id = &commit.id;
        let (message, names) = tokio::try_join!(
            self.commit_message(id),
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
                    "--",
                ],
            ),
        )?;
        Ok(Details {
            message,
            changes: parse::committed(id, &names)?,
        })
    }

    pub(crate) async fn commit_message(&self, id: &str) -> Result<String> {
        let bytes = read(
            &self.root,
            [
                "show",
                "-s",
                "--no-color",
                "--no-show-signature",
                "--format=%B",
                id,
                "--",
            ],
        )
        .await?;
        Ok(String::from_utf8_lossy(&bytes).trim_end().to_owned())
    }

    /// Prepare a single native diff off the foreground thread. Isolating
    /// patches keeps large repositories and binary changes navigable.
    pub async fn patch(&self, file: &Change, full: bool) -> Result<Vec<DiffFile>> {
        self.patch_with_key(file, full, None).await
    }

    pub(crate) async fn patch_with_key(
        &self,
        file: &Change,
        full: bool,
        key: Option<usize>,
    ) -> Result<Vec<DiffFile>> {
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
            Area::Conflict => return self.conflict(file, key),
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
        if let Some(key) = key {
            DiffFile::parse(&parse::preview_paths(&text, file, key)).context("Read Git patch")
        } else {
            DiffFile::parse(&text).context("Read Git patch")
        }
    }

    fn conflict(&self, file: &Change, key: Option<usize>) -> Result<Vec<DiffFile>> {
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
            key.map(|key| file.preview_path(key, 0))
                .unwrap_or_else(|| file.path.to_string_lossy().into_owned()),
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
}
