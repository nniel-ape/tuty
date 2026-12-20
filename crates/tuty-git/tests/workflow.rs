//! Public Git workflows on disposable repositories only. All remotes are local.
use gpui_kit::component::diff::{DiffFileStatus, DiffSide};
use std::{fs, path::Path, process::Command};
use tuty_git::repository::{Area, Change, Repository};

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

fn setup(dir: &Path) {
    git(dir, &["init", "-b", "main"]);
    for (name, value) in [
        ("user.name", "Tuty Test"),
        ("user.email", "test@example.invalid"),
        ("commit.gpgSign", "false"),
        ("core.hooksPath", "/dev/null"),
        ("core.autocrlf", "false"),
    ] {
        git(dir, &["config", name, value]);
    }
}

fn file<'a>(repo: &'a Repository, area: Area, name: &str) -> &'a Change {
    repo.changes
        .iter()
        .find(|f| f.area == area && f.path == Path::new(name))
        .unwrap_or_else(|| panic!("missing {name}: {:?}", repo.changes))
}

fn commit(root: &Path, message: &str) {
    git(root, &["commit", "-qm", message]);
}

#[tokio::test]
async fn separate_index_and_worktree_preserve_literal_paths_and_map_lines() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    assert!(Repository::open(root).await.is_err());
    setup(root);
    let nested = root.join("sub dir");
    fs::create_dir(&nested).unwrap();
    let repo = Repository::open(&nested).await.unwrap();
    assert_eq!(repo.root, root.canonicalize().unwrap());
    assert_eq!(repo.head.name.as_deref(), Some("main"));
    assert!(repo.head.oid.is_none() && repo.history(20).await.unwrap().commits.is_empty());
    let name = "sub dir/notes [ab].txt";
    let path = root.join(name);
    fs::write(&path, "one\ntwo\nthree\n").unwrap();
    fs::write(nested.join("notes a.txt"), "not staged").unwrap();
    let repo = Repository::open(root).await.unwrap();
    let new = file(&repo, Area::Worktree, name);
    let patch = repo.patch(new, false).await.unwrap();
    assert_eq!(patch.len(), 1);
    assert_eq!(patch[0].additions(), 3);
    git(root, &["--literal-pathspecs", "add", "--", name]);
    assert_eq!(git(root, &["diff", "--cached", "--name-only"]), name);
    commit(root, "first line\n\nA longer message.");
    let repo = Repository::open(root).await.unwrap();
    let history = repo.history(20).await.unwrap();
    assert_eq!(history.commits[0].subject, "first line");
    assert!(history.commits[0].parents.is_empty());
    let details = repo.details(&history.commits[0]).await.unwrap();
    assert!(details.message.ends_with("A longer message."));
    assert_eq!(
        repo.patch(&details.changes[0], false).await.unwrap()[0].additions(),
        3
    );

    fs::write(&path, "one\nstaged\nthree\n").unwrap();
    git(root, &["--literal-pathspecs", "add", "--", name]);
    fs::write(&path, "new\none\nstaged\nthree\n").unwrap();
    let repo = Repository::open(root).await.unwrap();
    let staged = file(&repo, Area::Index, name);
    let unstaged = file(&repo, Area::Worktree, name);
    for (change, counts) in [(staged, (1, 1)), (unstaged, (1, 0))] {
        let patch = repo.patch(change, true).await.unwrap();
        assert_eq!((patch[0].additions(), patch[0].deletions()), counts);
    }
    let at = repo.location(staged, DiffSide::Modified, 2).await.unwrap();
    assert_eq!(at.position, Some((3, 1)));
    assert_eq!(at.path, path.canonicalize().unwrap());
    assert_eq!(
        repo.location(unstaged, DiffSide::Modified, 1)
            .await
            .unwrap()
            .position,
        Some((1, 1))
    );
    // Reading both patches and mapping lines must not change the index.
    assert_eq!(
        git(root, &["show", &format!(":{name}")]),
        "one\nstaged\nthree"
    );
    assert!(fs::read_to_string(path).unwrap().starts_with("new"));
}

#[tokio::test]
async fn distinguish_a_staged_rename_from_an_untracked_binary() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    setup(root);
    fs::write(root.join("old.txt"), "original\n").unwrap();
    git(root, &["add", "old.txt"]);
    commit(root, "start");
    git(root, &["mv", "old.txt", "new.txt"]);
    fs::write(root.join("new.txt"), "edited after rename\n").unwrap();
    fs::write(root.join("image.bin"), b"\0\xff\x01").unwrap();
    let repo = Repository::open(root).await.unwrap();
    let renamed = file(&repo, Area::Index, "new.txt");
    assert_eq!(renamed.original.as_deref(), Some(Path::new("old.txt")));
    assert_eq!(
        repo.patch(renamed, false).await.unwrap()[0].status(),
        DiffFileStatus::Renamed
    );
    assert!(file(&repo, Area::Worktree, "new.txt").original.is_none());
    assert!(
        repo.patch(file(&repo, Area::Worktree, "image.bin"), false)
            .await
            .unwrap()[0]
            .is_binary()
    );
    assert_eq!(git(root, &["show", ":new.txt"]), "original");
}

#[tokio::test]
async fn branches_history_and_first_parent_merge_details() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    setup(root);
    fs::write(root.join("readme"), "base").unwrap();
    git(root, &["add", "readme"]);
    commit(root, "base");
    git(root, &["switch", "-c", "review/ui"]);
    fs::write(root.join("feature.txt"), "hello\n").unwrap();
    let repo = Repository::open(root).await.unwrap();
    assert_eq!(repo.head.name.as_deref(), Some("review/ui"));
    git(root, &["add", "feature.txt"]);
    commit(root, "feature");
    git(root, &["switch", "main"]);
    assert!(!root.join("feature.txt").exists());
    fs::write(root.join("readme"), "update").unwrap();
    git(root, &["add", "readme"]);
    commit(root, "main update");
    git(
        root,
        &["merge", "--no-ff", "-m", "merge for review", "review/ui"],
    );
    let repo = Repository::open(root).await.unwrap();
    assert!(repo.history(2).await.unwrap().more);
    let history = repo.history(5).await.unwrap();
    assert!(!history.more);
    assert_eq!(history.commits.len(), 4);
    let merge = &history.commits[0];
    assert_eq!(merge.parents.len(), 2);
    assert!(merge.refs.contains("main"));
    let details = repo.details(merge).await.unwrap();
    assert_eq!(details.changes.len(), 1);
    assert_eq!(details.changes[0].path, Path::new("feature.txt"));
    assert_eq!(
        repo.patch(&details.changes[0], false).await.unwrap()[0].additions(),
        1
    );
    git(root, &["switch", "--detach", "HEAD~1"]);
    let repo = Repository::open(root).await.unwrap();
    assert!(repo.head.name.is_none());
    assert_eq!(
        repo.head.oid.as_deref(),
        Some(git(root, &["rev-parse", "HEAD"]).as_str())
    );
}

#[tokio::test]
async fn show_upstream_counts_and_history_after_external_git_operations() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let remote = root.join("remote.git");
    git(root, &["init", "--bare", "-b", "main", "remote.git"]);
    let local = root.join("local");
    let other = root.join("other");
    for dir in [&local, &other] {
        fs::create_dir(dir).unwrap();
        setup(dir);
        git(dir, &["remote", "add", "origin", remote.to_str().unwrap()]);
    }
    fs::write(local.join("notes"), "one\n").unwrap();
    git(&local, &["add", "notes"]);
    commit(&local, "initial");
    git(&local, &["push", "-u", "origin", "main"]);
    git(&other, &["pull", "--ff-only", "origin", "main"]);
    fs::write(other.join("notes"), "two\n").unwrap();
    git(&other, &["add", "notes"]);
    commit(&other, "from other");
    git(&other, &["push", "origin", "main"]);
    git(&local, &["fetch", "origin"]);
    let repo = Repository::open(&local).await.unwrap();
    assert_eq!(repo.head.upstream.as_deref(), Some("origin/main"));
    assert!(
        repo.history(10)
            .await
            .unwrap()
            .commits
            .iter()
            .any(|c| c.subject == "from other" && c.refs.contains("origin/main"))
    );
    let repo = Repository::open(&local).await.unwrap();
    assert_eq!((repo.head.ahead, repo.head.behind), (0, 1));
    assert_eq!(fs::read_to_string(local.join("notes")).unwrap(), "one\n");
    git(&local, &["pull", "--ff-only"]);
    assert_eq!(fs::read_to_string(local.join("notes")).unwrap(), "two\n");
    fs::write(local.join("notes"), "three\n").unwrap();
    git(&local, &["add", "notes"]);
    commit(&local, "from local");
    let ahead = Repository::open(&local).await.unwrap();
    assert_eq!((ahead.head.ahead, ahead.head.behind), (1, 0));
    assert_eq!(git(&remote, &["show", "main:notes"]), "two");
}

#[tokio::test]
async fn conflict_preview_keeps_resolution_external() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    setup(root);
    for (branch, text) in [("main", "base"), ("topic", "theirs"), ("main", "ours")] {
        if text == "theirs" {
            git(root, &["switch", "-c", branch]);
        } else if text == "ours" {
            git(root, &["switch", branch]);
        }
        fs::write(root.join("conflict.txt"), format!("{text}\n")).unwrap();
        git(root, &["add", "conflict.txt"]);
        commit(root, text);
    }
    let merge = Command::new("git")
        .current_dir(root)
        .args(["merge", "--no-edit", "topic"])
        .output()
        .unwrap();
    assert_eq!(merge.status.code(), Some(1));
    let repo = Repository::open(root).await.unwrap();
    let change = file(&repo, Area::Conflict, "conflict.txt");
    let patch = repo.patch(change, false).await.unwrap();
    assert_eq!(patch[0].conflicts().len(), 1);
    assert!(
        fs::read_to_string(root.join("conflict.txt"))
            .unwrap()
            .contains("<<<<<<<")
    );
}

#[tokio::test]
async fn review_unusual_names_and_empty_files_before_and_after_staging() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    setup(root);
    for name in ["-", ":(glob)*", "a\nb", "empty file"] {
        fs::write(
            root.join(name),
            if name == "empty file" { "" } else { "text\n" },
        )
        .unwrap();
        let repo = Repository::open(root).await.unwrap();
        let change = file(&repo, Area::Worktree, name);
        let patch = repo.patch(change, false).await.unwrap();
        assert_eq!(patch.len(), 1, "{name}");
        assert_eq!(patch[0].additions(), usize::from(name != "empty file"));
        git(root, &["--literal-pathspecs", "add", "--", name]);
        let repo = Repository::open(root).await.unwrap();
        let change = file(&repo, Area::Index, name);
        assert_eq!(repo.patch(change, false).await.unwrap().len(), 1);
    }
    commit(root, "Names");
    let repo = Repository::open(root).await.unwrap();
    assert!(repo.changes.is_empty());
    let history = repo.history(1).await.unwrap();
    assert_eq!(
        repo.details(&history.commits[0])
            .await
            .unwrap()
            .changes
            .len(),
        4
    );
}

#[tokio::test]
async fn original_rename_locations_follow_both_diffs_even_when_similarity_is_lost() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    setup(root);
    let text = (1..=30)
        .map(|i| format!("original line {i}\n"))
        .collect::<String>();
    fs::write(root.join("old.txt"), &text).unwrap();
    git(root, &["add", "old.txt"]);
    commit(root, "original");
    git(root, &["mv", "old.txt", "new.txt"]);
    let staged = text.replace("original line 12", "replacement");
    let new = root.join("new.txt");
    fs::write(&new, &staged).unwrap();
    git(root, &["add", "new.txt"]);
    fs::write(&new, "long local insertion\n".repeat(100) + &staged).unwrap();
    let repo = Repository::open(root).await.unwrap();
    let renamed = file(&repo, Area::Index, "new.txt");
    assert_eq!(renamed.kind, 'R');
    for side in [DiffSide::Original, DiffSide::Modified] {
        assert_eq!(
            repo.location(renamed, side, 12).await.unwrap().position,
            Some((112, 1))
        );
    }
}

#[tokio::test]
async fn commit_uses_the_index_and_rejects_stale_staged_contents() {
    use tuty_git::repository::Operation;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    setup(root);
    fs::write(root.join("note"), "original\n").unwrap();
    git(root, &["add", "note"]);
    commit(root, "Initial");
    fs::write(root.join("note"), "staged once\n").unwrap();
    let repo = Repository::open(root).await.unwrap();
    let stage = repo
        .prepare_stage(file(&repo, Area::Worktree, "note"))
        .await
        .unwrap();
    repo.apply(Operation::Stage(stage)).await.unwrap();
    let repo = Repository::open(root).await.unwrap();
    fs::write(root.join("note"), "staged twice\n").unwrap();
    git(root, &["add", "note"]);
    assert!(
        repo.apply(Operation::Commit("Stale".into()))
            .await
            .unwrap_err()
            .to_string()
            .contains("Staged changes changed")
    );

    let repo = Repository::open(root).await.unwrap();
    fs::write(root.join("note"), "unstaged\n").unwrap();
    fs::write(root.join("other"), "untracked\n").unwrap();
    repo.apply(Operation::Commit("Reviewed index".into()))
        .await
        .unwrap();
    assert_eq!(git(root, &["show", "HEAD:note"]), "staged twice");
    assert_eq!(git(root, &["diff", "--name-only"]), "note");
    assert_eq!(git(root, &["ls-files"]), "note");
}

#[tokio::test]
async fn stage_rejects_changed_contents_with_the_same_path_and_status() {
    use tuty_git::repository::Operation;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    setup(root);
    fs::write(root.join("tracked"), b"original").unwrap();
    git(root, &["add", "tracked"]);
    commit(root, "Initial");

    fs::write(root.join("tracked"), b"reviewed").unwrap();
    fs::write(root.join("binary"), b"\0a").unwrap();
    let repo = Repository::open(root).await.unwrap();

    let tracked = repo
        .prepare_stage(file(&repo, Area::Worktree, "tracked"))
        .await
        .unwrap();
    let binary = repo
        .prepare_stage(file(&repo, Area::Worktree, "binary"))
        .await
        .unwrap();
    fs::write(root.join("tracked"), b"external").unwrap();
    fs::write(root.join("binary"), b"\0b").unwrap();
    for stage in [tracked, binary] {
        let error = repo.apply(Operation::Stage(stage)).await.unwrap_err();
        assert!(error.to_string().contains("changed on disk"), "{error:#}");
    }
    assert_eq!(git(root, &["diff", "--cached", "--name-only"]), "");
    assert_eq!(git(root, &["show", ":tracked"]), "original");

    let repo = Repository::open(root).await.unwrap();
    for path in ["tracked", "binary"] {
        let stage = repo
            .prepare_stage(file(&repo, Area::Worktree, path))
            .await
            .unwrap();
        repo.apply(Operation::Stage(stage)).await.unwrap();
    }
    assert_eq!(git(root, &["show", ":tracked"]), "external");
    assert_eq!(git(root, &["show", ":binary"]), "\0b");
}

#[tokio::test]
async fn unstage_rename_and_stage_file_to_directory_only_touch_selected_entries() {
    use tuty_git::repository::Operation;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    setup(root);
    fs::write(root.join("old"), "original\n").unwrap();
    git(root, &["add", "old"]);
    commit(root, "Initial");
    git(root, &["mv", "old", "new"]);
    let repo = Repository::open(root).await.unwrap();
    repo.apply(Operation::Unstage(file(&repo, Area::Index, "new").clone()))
        .await
        .unwrap();
    assert_eq!(git(root, &["ls-files"]), "old");
    assert_eq!(git(root, &["diff", "--cached", "--name-only"]), "");

    fs::create_dir(root.join("old")).unwrap();
    fs::write(root.join("old/child"), "keep unstaged\n").unwrap();
    let repo = Repository::open(root).await.unwrap();
    let stage = repo
        .prepare_stage(file(&repo, Area::Worktree, "old"))
        .await
        .unwrap();
    repo.apply(Operation::Stage(stage)).await.unwrap();
    assert_eq!(git(root, &["diff", "--cached", "--name-status"]), "D\told");
    assert_eq!(
        git(root, &["ls-files", "--others", "--exclude-standard"]),
        "new\nold/child"
    );
}

#[tokio::test]
async fn pull_protects_ignored_files_and_push_updates_only_the_configured_branch() {
    use tuty_git::repository::Operation;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let local = root.join("local");
    let other = root.join("other");
    let remote = root.join("remote.git");
    git(
        root,
        &["init", "--bare", "-b", "main", remote.to_str().unwrap()],
    );
    git(
        root,
        &["clone", remote.to_str().unwrap(), local.to_str().unwrap()],
    );
    setup(&local);
    fs::write(local.join(".gitignore"), "private\n").unwrap();
    git(&local, &["add", ".gitignore"]);
    commit(&local, "Initial");
    git(&local, &["push", "-u", "origin", "HEAD:main"]);
    git(
        root,
        &["clone", remote.to_str().unwrap(), other.to_str().unwrap()],
    );
    setup(&other);
    fs::write(other.join("private"), "upstream\n").unwrap();
    git(&other, &["add", "-f", "private"]);
    commit(&other, "Remote change");
    git(&other, &["push", "origin", "main"]);
    fs::write(local.join("private"), "local content\n").unwrap();
    let base = git(&local, &["rev-parse", "HEAD"]);
    let repo = Repository::open(&local).await.unwrap();
    assert!(repo.apply(Operation::Pull).await.is_err());
    assert_eq!(git(&local, &["rev-parse", "HEAD"]), base);
    assert_eq!(
        fs::read_to_string(local.join("private")).unwrap(),
        "local content\n"
    );

    fs::remove_file(local.join("private")).unwrap();
    git(&local, &["config", "branch.main.mergeOptions", "--squash"]);
    Repository::open(&local)
        .await
        .unwrap()
        .apply(Operation::Pull)
        .await
        .unwrap();
    assert_eq!(
        git(&local, &["rev-parse", "HEAD"]),
        git(&other, &["rev-parse", "HEAD"])
    );
    git(&local, &["branch", "topic"]);
    fs::write(local.join("local"), "push me\n").unwrap();
    git(&local, &["add", "local"]);
    commit(&local, "Local change");
    git(&local, &["tag", "-a", "local-tag", "-m", "Local tag"]);
    git(&local, &["config", "push.followTags", "true"]);
    Repository::open(&local)
        .await
        .unwrap()
        .apply(Operation::Push)
        .await
        .unwrap();
    assert_eq!(
        git(&remote, &["for-each-ref", "--format=%(refname)"]),
        "refs/heads/main"
    );
    assert_eq!(
        git(&remote, &["rev-parse", "main"]),
        git(&local, &["rev-parse", "HEAD"])
    );

    fs::write(other.join("other"), "diverge\n").unwrap();
    git(&other, &["add", "other"]);
    commit(&other, "Diverge");
    git(&other, &["push", "--force", "origin", "main"]);
    let local_head = git(&local, &["rev-parse", "HEAD"]);
    assert!(
        Repository::open(&local)
            .await
            .unwrap()
            .apply(Operation::Pull)
            .await
            .is_err()
    );
    assert_eq!(git(&local, &["rev-parse", "HEAD"]), local_head);
    assert_eq!(git(&local, &["status", "--porcelain"]), "");
}

#[tokio::test]
async fn staging_an_embedded_repository_reports_its_limitation() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    setup(root);
    let nested = root.join("inner");
    fs::create_dir(&nested).unwrap();
    setup(&nested);
    fs::write(nested.join("note"), "nested\n").unwrap();
    git(&nested, &["add", "note"]);
    commit(&nested, "Nested");
    let repo = Repository::open(root).await.unwrap();
    let change = file(&repo, Area::Worktree, "inner");
    let error = repo.prepare_stage(change).await.unwrap_err();
    assert!(
        error.to_string().contains("embedded repository"),
        "{error:#}"
    );
    assert!(git(root, &["ls-files"]).is_empty());
}

#[tokio::test]
async fn stage_group_checks_every_version_and_preserves_unselected_paths() {
    use tuty_git::repository::Operation;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    setup(root);
    for file in ["modified", "removed", "already-staged"] {
        fs::write(root.join(file), "original").unwrap();
    }
    git(root, &["add", "--", "."]);
    commit(root, "Initial");
    fs::write(root.join("already-staged"), "keep staged").unwrap();
    git(root, &["add", "--", "already-staged"]);
    fs::write(root.join("modified"), "edit").unwrap();
    fs::remove_file(root.join("removed")).unwrap();
    fs::create_dir(root.join("removed")).unwrap();
    fs::write(root.join("removed/unselected"), "keep unstaged").unwrap();
    fs::write(root.join("-binary"), b"\0a").unwrap();
    let repo = Repository::open(root).await.unwrap();
    let changes =
        ["modified", "removed", "-binary"].map(|path| file(&repo, Area::Worktree, path).clone());
    let stages = repo.prepare_stages(&changes).await.unwrap();
    fs::write(root.join("-binary"), b"\0b").unwrap();
    let error = repo.apply(Operation::StageMany(stages)).await.unwrap_err();
    assert!(error.to_string().contains("changed on disk"), "{error:#}");
    assert_eq!(
        git(root, &["diff", "--cached", "--name-only"]),
        "already-staged"
    );

    let stages = repo.prepare_stages(&changes).await.unwrap();
    repo.apply(Operation::StageMany(stages)).await.unwrap();
    assert_eq!(git(root, &["show", ":-binary"]), "\0b");
    assert_eq!(git(root, &["show", ":modified"]), "edit");
    assert_eq!(
        git(root, &["ls-files", "--others", "--exclude-standard"]),
        "removed/unselected"
    );

    let repo = Repository::open(root).await.unwrap();
    let staged =
        ["modified", "removed", "-binary"].map(|path| file(&repo, Area::Index, path).clone());
    repo.apply(Operation::UnstageMany(staged.into()))
        .await
        .unwrap();
    assert_eq!(
        git(root, &["diff", "--cached", "--name-only"]),
        "already-staged"
    );
    assert_eq!(git(root, &["show", ":removed"]), "original");
}

#[tokio::test]
async fn unstage_group_cannot_remove_an_unselected_namespace_entry() {
    use tuty_git::repository::Operation;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    setup(root);
    fs::write(root.join("file"), "original").unwrap();
    git(root, &["add", "--", "file"]);
    commit(root, "Initial");
    fs::remove_file(root.join("file")).unwrap();
    fs::create_dir(root.join("file")).unwrap();
    fs::write(root.join("file/child"), "keep staged").unwrap();
    git(root, &["add", "--", "file"]);
    let repo = Repository::open(root).await.unwrap();
    let removed = file(&repo, Area::Index, "file").clone();
    assert!(
        repo.apply(Operation::Unstage(removed.clone()))
            .await
            .is_err()
    );
    assert_eq!(git(root, &["ls-files"]), "file/child");
    let child = file(&repo, Area::Index, "file/child").clone();
    repo.apply(Operation::UnstageMany(vec![removed, child]))
        .await
        .unwrap();
    assert_eq!(git(root, &["ls-files"]), "file");
    assert_eq!(git(root, &["show", ":file"]), "original");
}

#[tokio::test]
async fn unstage_preserves_an_unselected_intent_to_add_entry() {
    use tuty_git::repository::Operation;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    setup(root);
    fs::write(root.join("file"), "original").unwrap();
    git(root, &["add", "--", "file"]);
    commit(root, "Initial");
    git(root, &["rm", "--", "file"]);
    fs::create_dir(root.join("file")).unwrap();
    fs::write(root.join("file/child"), "keep intent").unwrap();
    git(root, &["add", "-N", "--", "file/child"]);
    let repo = Repository::open(root).await.unwrap();
    let removed = file(&repo, Area::Index, "file").clone();
    assert!(repo.apply(Operation::Unstage(removed)).await.is_err());
    assert_eq!(git(root, &["ls-files"]), "file/child");
    assert_eq!(git(root, &["diff", "--cached", "--name-status"]), "D\tfile");
}

#[tokio::test]
async fn stage_rejects_a_tracked_file_replaced_by_an_embedded_repository() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    setup(root);
    fs::write(root.join("file"), "original").unwrap();
    git(root, &["add", "--", "file"]);
    commit(root, "Initial");
    let nested = root.join("file");
    fs::remove_file(&nested).unwrap();
    fs::create_dir(&nested).unwrap();
    setup(&nested);
    fs::write(nested.join("child"), "nested content").unwrap();
    git(&nested, &["add", "--", "child"]);
    commit(&nested, "Nested");
    let repo = Repository::open(root).await.unwrap();
    let change = file(&repo, Area::Worktree, "file");
    assert_eq!(change.kind, 'T');
    let err = repo
        .prepare_stages(std::slice::from_ref(change))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("embedded repository"), "{err:#}");
    assert_eq!(git(root, &["show", ":file"]), "original");
}

#[tokio::test]
async fn unstage_restores_files_in_an_index_larger_than_the_viewer_output_limit() {
    use std::{
        io::Write as _,
        process::{Command, Stdio},
    };
    use tuty_git::repository::Operation;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    setup(root);
    fs::write(root.join("focus.txt"), "original").unwrap();
    git(root, &["add", "--", "focus.txt"]);
    let oid = git(root, &["hash-object", "focus.txt"]);
    let fixture = "long-name-".repeat(19);
    let mut entries = Vec::new();
    let mut names = Vec::new();
    for index in 0..45_000 {
        let path = format!("{fixture}-{index:05}");
        write!(entries, "100644 {oid}\t{path}\0").unwrap();
        write!(names, "{path}\0").unwrap();
    }
    assert!(names.len() > 8 * 1024 * 1024);
    for (args, input) in [
        (&["update-index", "-z", "--index-info"][..], &entries),
        (
            &["update-index", "-z", "--skip-worktree", "--stdin"][..],
            &names,
        ),
    ] {
        let mut command = Command::new("git");
        command.current_dir(root).args(args);
        let mut child = command.stdin(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        assert!(child.wait().unwrap().success());
    }
    commit(root, "Large index");

    fs::write(root.join("focus.txt"), "modified").unwrap();
    git(root, &["add", "--", "focus.txt"]);
    let repo = Repository::open(root).await.unwrap();
    let modified = file(&repo, Area::Index, "focus.txt").clone();
    assert_eq!(repo.changes.len(), 1);
    repo.apply(Operation::Unstage(modified)).await.unwrap();
    assert_eq!(git(root, &["show", ":focus.txt"]), "original");

    git(root, &["rm", "-f", "--", "focus.txt"]);
    let repo = Repository::open(root).await.unwrap();
    let deleted = file(&repo, Area::Index, "focus.txt").clone();
    repo.apply(Operation::Unstage(deleted)).await.unwrap();
    assert_eq!(git(root, &["show", ":focus.txt"]), "original");
}

#[tokio::test]
async fn searches_commit_bodies_authors_hashes_and_refs_beyond_the_first_history_page() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    setup(root);
    git(
        root,
        &[
            "-c",
            "user.name=Distinct Author",
            "commit",
            "--allow-empty",
            "-qm",
            "Fix broken\nbuild on macOS",
            "-m",
            "A body-only marker",
        ],
    );
    let earlier = git(root, &["rev-parse", "HEAD"]);
    git(root, &["tag", "release-marker"]);
    for subject in ["Later first", "Later second", "Later third"] {
        git(root, &["commit", "--allow-empty", "-qm", subject]);
    }
    let repo = Repository::open(root).await.unwrap();
    let latest = repo.history(1).await.unwrap();
    assert!(!latest.commits.iter().any(|entry| entry.id == earlier));
    for query in [
        "BODY-ONLY MARKER",
        "broken build",
        "distinct author",
        &earlier[..12],
        "release-marker",
    ] {
        let found = repo.search_history(query, 1).await.unwrap();
        assert_eq!(found.commits.len(), 1);
        assert_eq!(found.commits[0].id, earlier);
        assert!(!found.more);
    }
    let found = repo.search_history("later", 1).await.unwrap();
    assert_eq!(found.commits[0].subject, "Later third");
    assert!(found.more);
    assert!(
        repo.search_history("no matching commit", 1)
            .await
            .unwrap()
            .commits
            .is_empty()
    );
}

#[tokio::test]
async fn loads_history_with_more_than_eight_mebibytes_of_commit_bodies() {
    use std::{
        io::Write as _,
        process::{Command, Stdio},
    };
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    setup(root);
    let mut import = Command::new("git")
        .current_dir(root)
        .args(["fast-import", "--quiet"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut input = import.stdin.take().unwrap();
        for index in 0..180 {
            let body = format!(
                "Numbered subject {index}\n\n{}\n",
                "body content ".repeat(3800)
            );
            write!(input, "commit refs/heads/main\ncommitter Fixture <fixture@example.test> 1700000000 +0000\ndata {}\n{body}\n", body.len()).unwrap();
        }
    }
    assert!(import.wait().unwrap().success());
    let repo = Repository::open(root).await.unwrap();
    let history = repo.history(200).await.unwrap();
    assert_eq!(history.commits.len(), 180);
    let details = repo.details(&history.commits[0]).await.unwrap();
    assert!(details.message.starts_with("Numbered subject 179\n\n"));
    assert!(details.message.contains("body content "));
}

#[tokio::test]
async fn fetch_updates_tracking_from_the_only_remote_without_moving_head() {
    use tuty_git::repository::Operation;
    let dir = tempfile::tempdir().unwrap();
    let local = dir.path().join("local");
    let remote = dir.path().join("remote");
    fs::create_dir(&local).unwrap();
    fs::create_dir(&remote).unwrap();
    setup(&local);
    setup(&remote);
    fs::write(local.join("local.txt"), "keep local").unwrap();
    fs::write(remote.join("remote.txt"), "remote content").unwrap();
    git(&local, &["add", "--", "local.txt"]);
    git(&remote, &["add", "--", "remote.txt"]);
    commit(&local, "Local snapshot");
    commit(&remote, "Remote snapshot");
    git(
        &local,
        &["remote", "add", "source", remote.to_str().unwrap()],
    );

    let repo = Repository::open(&local).await.unwrap();
    let head = repo.head.oid.clone().unwrap();
    assert!(repo.push_target.is_none());
    assert_eq!(repo.fetch_remote.as_deref(), Some("source"));
    repo.apply(Operation::Fetch).await.unwrap();
    assert_eq!(git(&local, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        git(&local, &["rev-parse", "refs/remotes/source/main"]),
        git(&remote, &["rev-parse", "HEAD"])
    );
    assert!(!local.join("remote.txt").exists());
    assert_eq!(
        fs::read_to_string(local.join("local.txt")).unwrap(),
        "keep local"
    );
}

#[tokio::test]
async fn fetch_prefers_upstream_with_a_custom_tracking_ref() {
    use tuty_git::repository::Operation;
    let dir = tempfile::tempdir().unwrap();
    let local = dir.path().join("local");
    let remote = dir.path().join("remote");
    fs::create_dir(&local).unwrap();
    fs::create_dir(&remote).unwrap();
    setup(&local);
    setup(&remote);
    git(&local, &["commit", "--allow-empty", "-qm", "Local"]);
    git(
        &remote,
        &["commit", "--allow-empty", "-qm", "Remote initial"],
    );
    for name in ["origin", "team"] {
        git(&local, &["remote", "add", name, remote.to_str().unwrap()]);
    }
    git(&local, &["fetch", "--", "origin"]);
    let old_origin = git(&local, &["rev-parse", "origin/main"]);
    git(
        &local,
        &[
            "config",
            "remote.team.fetch",
            "+refs/heads/*:refs/vendor/team/*",
        ],
    );
    git(&local, &["config", "branch.main.remote", "team"]);
    git(&local, &["config", "branch.main.merge", "refs/heads/main"]);
    git(
        &remote,
        &["commit", "--allow-empty", "-qm", "Remote update"],
    );

    let repo = Repository::open(&local).await.unwrap();
    assert_eq!(repo.fetch_remote.as_deref(), Some("team"));
    repo.apply(Operation::Fetch).await.unwrap();
    assert_eq!(
        git(&local, &["rev-parse", "refs/vendor/team/main"]),
        git(&remote, &["rev-parse", "HEAD"])
    );
    assert_eq!(git(&local, &["rev-parse", "origin/main"]), old_origin);
}

#[tokio::test]
async fn bar_status_counts_nested_projects_without_running_the_worktree_monitor() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    setup(root);
    let nested = root.join("nested");
    fs::create_dir(&nested).unwrap();
    fs::write(nested.join("tracked.txt"), "initial").unwrap();
    git(root, &["add", "."]);
    commit(root, "first");
    fs::write(nested.join("tracked.txt"), "changed").unwrap();
    fs::write(root.join("untracked.txt"), "new").unwrap();

    let monitor = root.join(".git/monitor");
    fs::write(&monitor, "#!/bin/sh\ntouch .git/ran-monitor\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&monitor, fs::Permissions::from_mode(0o700)).unwrap();
    git(
        root,
        &["config", "core.fsmonitor", monitor.to_str().unwrap()],
    );

    let reader = tuty_git::BarReader::start().unwrap();
    let status = reader.read(nested).await.unwrap();
    assert!(status.relevant);
    assert!(status.text.starts_with("main "));
    assert_eq!(status.badge, Some(2));
    assert!(!root.join(".git/ran-monitor").exists());

    git(root, &["config", "core.fsmonitor", "false"]);
    fs::remove_file(root.join("untracked.txt")).unwrap();
    git(root, &["checkout", "--", "nested/tracked.txt"]);
    let file = fs::File::open(root.join("nested/tracked.txt")).unwrap();
    file.set_times(fs::FileTimes::new().set_modified(std::time::SystemTime::UNIX_EPOCH))
        .unwrap();
    assert!(git(root, &["--no-optional-locks", "status", "--porcelain"]).is_empty());
    let summary = reader.read(root.to_path_buf()).await.unwrap();
    assert!(summary.approximate);
    assert!(summary.detail.contains("about 1 changed path"));
}

#[tokio::test]
async fn switch_local_branch_rechecks_the_target_and_protects_worktree_changes() {
    use tuty_git::repository::Operation;
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    setup(root);
    let note = root.join("note.txt");
    fs::write(&note, "base\n").unwrap();
    git(root, &["add", "note.txt"]);
    commit(root, "base");
    git(root, &["switch", "-c", "topic"]);
    fs::write(&note, "topic version\n").unwrap();
    git(root, &["add", "note.txt"]);
    commit(root, "Change note on topic");
    git(root, &["switch", "main"]);
    let repo = Repository::open(root).await.unwrap();
    let topic = repo
        .local_branches()
        .await
        .unwrap()
        .into_iter()
        .find(|branch| branch.name == "topic")
        .unwrap();
    fs::write(&note, "uncommitted\n").unwrap();
    let error = repo
        .apply(Operation::Switch(topic.clone()))
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("would be overwritten"));
    assert_eq!(fs::read_to_string(&note).unwrap(), "uncommitted\n");
    assert_eq!(git(root, &["branch", "--show-current"]), "main");
    git(root, &["restore", "note.txt"]);

    let oid = git(root, &["rev-parse", "topic"]);
    let tree = git(root, &["rev-parse", "topic^{tree}"]);
    let moved = git(
        root,
        &["commit-tree", &tree, "-p", &oid, "-m", "advance topic"],
    );
    git(root, &["branch", "-f", "topic", &moved]);
    let error = repo.apply(Operation::Switch(topic)).await.unwrap_err();
    assert!(error.to_string().contains("target branch changed"));
    assert_eq!(git(root, &["branch", "--show-current"]), "main");

    let topic = repo
        .local_branches()
        .await
        .unwrap()
        .into_iter()
        .find(|branch| branch.name == "topic")
        .unwrap();
    repo.apply(Operation::Switch(topic)).await.unwrap();
    assert_eq!(git(root, &["branch", "--show-current"]), "topic");
    assert_eq!(git(root, &["rev-parse", "HEAD"]), moved);
}

#[tokio::test]
async fn write_rejects_a_workspace_that_now_belongs_to_a_nested_repository() {
    use tuty_git::repository::Operation;
    let directory = tempfile::tempdir().unwrap();
    let outer = directory.path();
    setup(outer);
    git(outer, &["commit", "--allow-empty", "-qm", "outer"]);
    git(outer, &["branch", "topic"]);
    let project = outer.join("Project");
    fs::create_dir(&project).unwrap();
    let repo = Repository::open(&project).await.unwrap();
    let topic = repo
        .local_branches()
        .await
        .unwrap()
        .into_iter()
        .find(|branch| branch.name == "topic")
        .unwrap();

    setup(&project);
    git(
        &project,
        &["commit", "--allow-empty", "-qm", "independent project"],
    );
    git(&project, &["branch", "topic"]);
    let error = repo
        .apply_from(&project, Operation::Switch(topic))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("worktree changed"));
    assert_eq!(git(outer, &["branch", "--show-current"]), "main");
    assert_eq!(git(&project, &["branch", "--show-current"]), "main");
}

#[tokio::test]
async fn push_rejects_changed_effective_urls_for_the_same_remote_and_branch() {
    use tuty_git::repository::Operation;
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let local = root.join("local");
    fs::create_dir(&local).unwrap();
    setup(&local);
    git(&local, &["commit", "--allow-empty", "-qm", "baseline"]);
    let original = git(&local, &["rev-parse", "HEAD"]);
    let primary = root.join("primary.git");
    let other = root.join("other.git");
    for remote in [&primary, &other] {
        git(
            root,
            &["init", "--bare", "-b", "main", remote.to_str().unwrap()],
        );
        git(&local, &["push", remote.to_str().unwrap(), "main"]);
    }
    git(
        &local,
        &["remote", "add", "origin", primary.to_str().unwrap()],
    );
    git(&local, &["fetch", "origin"]);
    git(&local, &["branch", "--set-upstream-to=origin/main"]);
    git(&local, &["commit", "--allow-empty", "-qm", "local advance"]);
    let repo = Repository::open(&local).await.unwrap();
    git(
        &local,
        &[
            "remote",
            "set-url",
            "--push",
            "origin",
            other.to_str().unwrap(),
        ],
    );

    let error = repo.apply(Operation::Push).await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("effective push destination changed")
    );
    for remote in [&primary, &other] {
        assert_eq!(git(remote, &["rev-parse", "refs/heads/main"]), original);
    }
}
