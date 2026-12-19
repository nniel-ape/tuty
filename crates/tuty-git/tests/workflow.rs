//! Public Git workflows on disposable repositories only. All remotes are local.
use gpui_kit::component::diff::{DiffFileStatus, DiffSide};
use std::{fs, path::Path, process::Command};
use tuty_git::repository::{Area, Change, Operation, Repository};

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

async fn stage(repo: &Repository, name: &str) {
    repo.apply(&Operation::Stage(file(repo, Area::Worktree, name).clone()))
        .await
        .unwrap();
}

async fn commit(root: &Path, message: &str) {
    Repository::open(root)
        .await
        .unwrap()
        .apply(&Operation::Commit(message.into()))
        .await
        .unwrap();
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
    stage(&repo, name).await;
    assert_eq!(git(root, &["diff", "--cached", "--name-only"]), name);
    let repo = Repository::open(root).await.unwrap();
    repo.apply(&Operation::Unstage(file(&repo, Area::Index, name).clone()))
        .await
        .unwrap();
    assert_eq!(git(root, &["ls-files"]), "");
    stage(&Repository::open(root).await.unwrap(), name).await;
    commit(root, "first line\n\nA longer message.").await;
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
    stage(&Repository::open(root).await.unwrap(), name).await;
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
    repo.apply(&Operation::Commit("only staged".into()))
        .await
        .unwrap();
    assert_eq!(
        git(root, &["show", &format!("HEAD:{name}")]),
        "one\nstaged\nthree"
    );
    assert!(fs::read_to_string(path).unwrap().starts_with("new"));
    assert!(
        repo.apply(&Operation::Unstage(staged.clone()))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn rename_binary_unstage_and_stale_commit() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    setup(root);
    fs::write(root.join("old.txt"), "original\n").unwrap();
    git(root, &["add", "old.txt"]);
    commit(root, "start").await;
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
    stage(&repo, "image.bin").await;
    assert!(
        repo.apply(&Operation::Commit("wrong index".into()))
            .await
            .is_err()
    );
    repo.apply(&Operation::Unstage(renamed.clone()))
        .await
        .unwrap();
    assert_eq!(git(root, &["diff", "--cached", "--name-only"]), "image.bin");
    assert!(root.join("new.txt").exists());
    assert!(!root.join("old.txt").exists());
}

#[tokio::test]
async fn branches_history_and_first_parent_merge_details() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    setup(root);
    fs::write(root.join("readme"), "base").unwrap();
    git(root, &["add", "readme"]);
    commit(root, "base").await;
    let base = Repository::open(root).await.unwrap();
    for invalid in ["-bad", "@{-1}", "bad name"] {
        assert!(
            base.apply(&Operation::Create(invalid.into()))
                .await
                .is_err()
        );
    }
    base.apply(&Operation::Create("review/ui".into()))
        .await
        .unwrap();
    fs::write(root.join("feature.txt"), "hello\n").unwrap();
    let repo = Repository::open(root).await.unwrap();
    assert_eq!(repo.head.name.as_deref(), Some("review/ui"));
    stage(&repo, "feature.txt").await;
    commit(root, "feature").await;
    let repo = Repository::open(root).await.unwrap();
    repo.apply(&Operation::Switch("main".into())).await.unwrap();
    assert!(!root.join("feature.txt").exists());
    fs::write(root.join("readme"), "update").unwrap();
    git(root, &["add", "readme"]);
    commit(root, "main update").await;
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
    assert!(repo.head.name.is_none() && repo.push_target().is_none());
    assert!(repo.apply(&Operation::Push).await.is_err());
}

#[tokio::test]
async fn fetch_pull_and_push_only_to_a_disposable_local_remote() {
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
    commit(&local, "initial").await;
    let repo = Repository::open(&local).await.unwrap();
    repo.apply(&Operation::Push).await.unwrap();
    let repo = Repository::open(&local).await.unwrap();
    assert_eq!(repo.head.upstream.as_deref(), Some("origin/main"));
    assert!(
        repo.branches
            .iter()
            .any(|b| b.remote && b.name == "origin/main")
    );
    git(&other, &["pull", "--ff-only", "origin", "main"]);
    fs::write(other.join("notes"), "two\n").unwrap();
    git(&other, &["add", "notes"]);
    commit(&other, "from other").await;
    git(&other, &["push", "origin", "main"]);
    repo.apply(&Operation::Fetch).await.unwrap();
    let repo = Repository::open(&local).await.unwrap();
    assert_eq!((repo.head.ahead, repo.head.behind), (0, 1));
    assert_eq!(fs::read_to_string(local.join("notes")).unwrap(), "one\n");
    repo.apply(&Operation::Pull).await.unwrap();
    assert_eq!(fs::read_to_string(local.join("notes")).unwrap(), "two\n");
    fs::write(local.join("notes"), "three\n").unwrap();
    git(&local, &["add", "notes"]);
    commit(&local, "from local").await;
    git(&local, &["config", "push.followTags", "true"]);
    git(
        &local,
        &["tag", "--no-sign", "-a", "private", "-m", "private"],
    );
    let ahead = Repository::open(&local).await.unwrap();
    assert_eq!((ahead.head.ahead, ahead.head.behind), (1, 0));
    ahead.apply(&Operation::Push).await.unwrap();
    assert_eq!(git(&remote, &["show", "main:notes"]), "three");
    assert_eq!(git(&remote, &["tag", "--list"]), "");
    // A diverged upstream must never produce a merge, rebase or force push.
    fs::write(other.join("notes"), "diverged\n").unwrap();
    git(&other, &["add", "notes"]);
    commit(&other, "diverged").await;
    git(&other, &["branch", "--set-upstream-to", "origin/main"]);
    let repo = Repository::open(&other).await.unwrap();
    assert!(repo.apply(&Operation::Push).await.is_err());
    assert!(repo.apply(&Operation::Pull).await.is_err());
    assert_eq!(git(&other, &["show", "HEAD:notes"]), "diverged");
    assert_eq!(git(&remote, &["show", "main:notes"]), "three");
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
        commit(root, text).await;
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
    assert!(repo.apply(&Operation::Stage(change.clone())).await.is_err());
    assert!(
        repo.apply(&Operation::Commit("unresolved".into()))
            .await
            .is_err()
    );
    assert!(
        fs::read_to_string(root.join("conflict.txt"))
            .unwrap()
            .contains("<<<<<<<")
    );
}

#[tokio::test]
async fn unusual_names_and_empty_files_can_be_reviewed_and_staged() {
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
        stage(&repo, name).await;
        let repo = Repository::open(root).await.unwrap();
        let change = file(&repo, Area::Index, name);
        assert_eq!(repo.patch(change, false).await.unwrap().len(), 1);
    }
    commit(root, "Names").await;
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
async fn switch_and_pull_protect_ignored_local_settings() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    setup(root);
    fs::write(root.join(".gitignore"), "settings.local\n").unwrap();
    git(root, &["add", ".gitignore"]);
    commit(root, "ignore local settings").await;
    git(root, &["switch", "-c", "topic"]);
    let settings = root.join("settings.local");
    fs::write(&settings, "topic default").unwrap();
    git(root, &["add", "-f", "settings.local"]);
    commit(root, "track defaults").await;
    git(root, &["switch", "main"]);
    git(root, &["branch", "--set-upstream-to", "topic"]);
    fs::write(&settings, "my local settings").unwrap();
    let repo = Repository::open(root).await.unwrap();
    for op in [Operation::Switch("topic".into()), Operation::Pull] {
        let result = repo.apply(&op).await;
        assert_eq!(
            fs::read_to_string(&settings).unwrap(),
            "my local settings",
            "{op:?} {result:?}"
        );
        assert!(result.is_err());
        assert_eq!(git(root, &["branch", "--show-current"]), "main");
    }
    fs::remove_file(&settings).unwrap();
    repo.apply(&Operation::Pull).await.unwrap();
    assert_eq!(fs::read_to_string(&settings).unwrap(), "topic default");
}

#[tokio::test]
async fn replacing_a_file_with_a_directory_never_stages_or_unstages_its_children() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    setup(root);
    let path = root.join("item");
    fs::write(&path, "original").unwrap();
    git(root, &["add", "item"]);
    commit(root, "base file").await;
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    for child in ["one", "two"] {
        fs::write(path.join(child), child).unwrap();
    }
    let repo = Repository::open(root).await.unwrap();
    assert!(
        repo.apply(&Operation::Stage(
            file(&repo, Area::Worktree, "item/one").clone()
        ))
        .await
        .is_err()
    );
    assert_eq!(git(root, &["ls-files"]), "item");
    stage(&repo, "item").await;
    assert_eq!(git(root, &["ls-files"]), "");
    let repo = Repository::open(root).await.unwrap();
    stage(&repo, "item/one").await;
    stage(&repo, "item/two").await;
    let repo = Repository::open(root).await.unwrap();
    let deleted = file(&repo, Area::Index, "item");
    assert!(
        repo.apply(&Operation::Unstage(deleted.clone()))
            .await
            .is_err()
    );
    assert_eq!(git(root, &["ls-files"]), "item/one\nitem/two");
    for name in ["item/one", "item/two", "item"] {
        repo.apply(&Operation::Unstage(file(&repo, Area::Index, name).clone()))
            .await
            .unwrap();
    }
    assert_eq!(git(root, &["ls-files"]), "item");
    assert_eq!(fs::read_to_string(path.join("one")).unwrap(), "one");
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
    commit(root, "original").await;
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
async fn a_concurrent_writer_cannot_join_a_reviewed_commit() {
    use std::os::unix::fs::PermissionsExt;
    // Run in a child test process so only this test sees a Git shim on PATH.
    const TEST: &str = "a_concurrent_writer_cannot_join_a_reviewed_commit";
    if let Some(path) = std::env::var_os("TUTY_TEST_COMMIT_REPOSITORY") {
        commit(Path::new(&path), "reviewed").await;
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    fs::create_dir(&root).unwrap();
    setup(&root);
    for name in ["shown", "concurrent"] {
        fs::write(root.join(name), name).unwrap();
    }
    git(&root, &["add", "shown"]);
    let shim = tmp.path().join("git");
    fs::write(
        &shim,
        r#"#!/bin/sh
PATH="$TUTY_TEST_ORIGINAL_PATH"
for argument in "$@"; do
    if [ "$argument" = commit ]; then
        (unset GIT_INDEX_FILE; git add concurrent) 2>.git/other-writer
        echo $? >.git/other-status
        break
    fi
done
exec git "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(shim, fs::Permissions::from_mode(0o755)).unwrap();
    let original = std::env::var_os("PATH").unwrap();
    let path = std::env::join_paths(
        std::iter::once(tmp.path().to_owned()).chain(std::env::split_paths(&original)),
    )
    .unwrap();
    let result = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", TEST])
        .env("TUTY_TEST_COMMIT_REPOSITORY", &root)
        .env("TUTY_TEST_ORIGINAL_PATH", original)
        .env("PATH", path)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stdout)
    );
    let other = fs::read_to_string(root.join(".git/other-status")).unwrap();
    assert_eq!(
        git(&root, &["ls-tree", "-r", "--name-only", "HEAD"]),
        "shown"
    );
    assert_eq!(
        git(&root, &["diff", "--cached", "--name-only"]),
        if other.trim() == "0" {
            "concurrent"
        } else {
            ""
        }
    );
    assert_eq!(
        fs::read_to_string(root.join("concurrent")).unwrap(),
        "concurrent"
    );
    assert!(!root.join(".git/index.lock").exists());
}

#[tokio::test]
async fn commit_respects_an_existing_lock_and_rolls_back_a_rejected_hook() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    setup(root);
    fs::write(root.join("shown"), "content").unwrap();
    fs::write(root.join("hook-edit"), "hook").unwrap();
    git(root, &["add", "shown"]);
    let repo = Repository::open(root).await.unwrap();
    let lock = root.join(".git/index.lock");
    let action = Operation::Commit("checked".into());
    fs::write(&lock, "another process").unwrap();
    assert!(repo.apply(&action).await.is_err());
    assert_eq!(fs::read_to_string(&lock).unwrap(), "another process");
    fs::remove_file(&lock).unwrap();
    let hooks = root.join(".git/test-hooks");
    fs::create_dir(&hooks).unwrap();
    git(root, &["config", "core.hooksPath", hooks.to_str().unwrap()]);
    let hook = hooks.join("pre-commit");
    fs::write(
        &hook,
        "#!/bin/sh\ngit add hook-edit || exit 2\necho 'test refusal' >&2\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let error = repo.apply(&action).await.unwrap_err();
    assert!(error.to_string().contains("test refusal"), "{error:#}");
    assert!(!lock.exists());
    assert_eq!(git(root, &["ls-files"]), "shown");
    fs::write(&hook, "#!/bin/sh\ngit add hook-edit\n").unwrap();
    repo.apply(&action).await.unwrap();
    assert_eq!(
        git(root, &["ls-tree", "-r", "--name-only", "HEAD"]),
        "hook-edit\nshown"
    );
    assert_eq!(git(root, &["status", "--porcelain"]), "");
    assert!(!lock.exists());
}

#[tokio::test]
async fn commit_uses_the_linked_worktrees_own_split_index() {
    let tmp = tempfile::tempdir().unwrap();
    let main = tmp.path().join("main");
    let linked = tmp.path().join("review worktree");
    fs::create_dir(&main).unwrap();
    setup(&main);
    fs::write(main.join("notes"), "base").unwrap();
    git(&main, &["add", "notes"]);
    commit(&main, "base").await;
    git(
        &main,
        &["worktree", "add", "-b", "review", linked.to_str().unwrap()],
    );
    fs::write(main.join("notes"), "in main").unwrap();
    git(&main, &["add", "notes"]);
    git(&linked, &["update-index", "--split-index"]);
    fs::write(linked.join("notes"), "in review").unwrap();
    let repo = Repository::open(&linked).await.unwrap();
    stage(&repo, "notes").await;
    commit(&linked, "review only").await;
    assert_eq!(git(&linked, &["status", "--porcelain"]), "");
    assert_eq!(git(&linked, &["show", "HEAD:notes"]), "in review");
    assert_eq!(git(&main, &["show", "HEAD:notes"]), "base");
    assert_eq!(git(&main, &["show", ":notes"]), "in main");
}
