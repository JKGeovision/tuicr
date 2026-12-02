use std::fs;
use std::path::Path;
use std::process::Command;

use crate::app::*;
use crate::model::FileStatus;
use crate::vcs::GitBackendPreference;

/// Reviews dir isolated per test, so a pull never rewrites a real session.
struct TestReviewsDir {
    _dir: tempfile::TempDir,
}

impl TestReviewsDir {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        crate::persistence::storage::set_test_reviews_dir(Some(dir.path().to_path_buf()));
        Self { _dir: dir }
    }
}

impl Drop for TestReviewsDir {
    fn drop(&mut self) {
        crate::persistence::storage::set_test_reviews_dir(None);
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    run(dir, args).expect("git should succeed")
}

/// Same as [`git`], but `None` when git exits non-zero (an unborn remote ref).
fn try_git(dir: &Path, args: &[&str]) -> Option<String> {
    run(dir, args).ok()
}

fn run(dir: &Path, args: &[&str]) -> std::result::Result<String, String> {
    // A fixed identity, no signing and no rebase-on-pull keep a contributor's
    // global config out of these throwaway repos.
    let output = Command::new("git")
        .args([
            "-c",
            "user.name=Pull test",
            "-c",
            "user.email=pull@example.test",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "pull.rebase=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|e| format!("failed to run git: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// A `work` repo whose `main` tracks `origin/main` in a sibling bare remote,
/// with one commit on the remote that `work` does not have. `track`=false
/// leaves the branch without an upstream.
fn repo_behind_remote(track: bool) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let remote = dir.path().join("remote.git");
    git(
        dir.path(),
        &[
            "init",
            "-q",
            "--bare",
            "--initial-branch=main",
            "remote.git",
        ],
    );
    let work = dir.path().join("work");
    fs::create_dir(&work).unwrap();
    git(&work, &["init", "-q", "-b", "main"]);
    fs::write(work.join("a.txt"), "one\n").unwrap();
    git(&work, &["add", "a.txt"]);
    git(&work, &["commit", "-q", "-m", "base"]);
    git(
        &work,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    if track {
        git(&work, &["push", "-q", "-u", "origin", "main"]);
        // Someone else pushes to the same branch.
        let clone = dir.path().join("clone");
        git(
            dir.path(),
            &["clone", "-q", remote.to_str().unwrap(), "clone"],
        );
        fs::write(clone.join("b.txt"), "elsewhere\n").unwrap();
        git(&clone, &["add", "b.txt"]);
        git(&clone, &["commit", "-q", "-m", "elsewhere"]);
        git(&clone, &["push", "-q", "origin", "main"]);
    }
    dir
}

fn remote_head(dir: &Path) -> String {
    git(
        &dir.join("work"),
        &["--git-dir", "../remote.git", "rev-parse", "main"],
    )
}

fn make_diff_file(path: &str, status: FileStatus) -> DiffFile {
    DiffFile {
        old_path: None,
        new_path: Some(std::path::PathBuf::from(path)),
        status,
        hunks: Vec::new(),
        is_binary: false,
        is_too_large: false,
        is_commit_message: false,
        content_hash: 1,
    }
}

fn app_in(dir: &Path, diff_source: DiffSource, preference: GitBackendPreference) -> App {
    let vcs = crate::vcs::GitBackend::discover_from(
        dir,
        preference,
        crate::vcs::VcsDiffOptions::default(),
    )
    .unwrap();
    let info = vcs.info().clone();
    let session = ReviewSession::new(
        info.root_path.clone(),
        info.head_commit.clone(),
        info.branch_name.clone(),
        SessionDiffSource::Staged,
    );
    App::build(
        Box::new(vcs),
        info,
        Theme::dark(),
        None,
        false,
        vec![make_diff_file("a.txt", FileStatus::Modified)],
        session,
        diff_source,
        InputMode::Normal,
        Vec::new(),
        None,
        None,
    )
    .unwrap()
}

fn message_of(app: &App) -> (MessageType, String) {
    let message = app.message.as_ref().expect("expected a message");
    (message.message_type.clone(), message.content.clone())
}

#[test]
fn should_pull_the_tracked_branch_on_both_backends() {
    let _reviews = TestReviewsDir::new();
    for preference in [GitBackendPreference::Libgit2, GitBackendPreference::Cli] {
        let dir = repo_behind_remote(true);
        let work = dir.path().join("work");
        let mut app = app_in(&work, DiffSource::StagedAndUnstaged, preference);

        app.pull_current();

        let (kind, content) = message_of(&app);
        assert_eq!(kind, MessageType::Info, "{preference:?}: {content}");
        assert_eq!(
            content, "Pulled 1 commit(s) from origin/main",
            "{preference:?}"
        );
        // The commit arrived, which is what the reloaded diff reads next.
        assert!(
            work.join("b.txt").exists(),
            "{preference:?}: the pulled file is missing"
        );
        assert_eq!(
            git(&work, &["rev-parse", "HEAD"]),
            remote_head(dir.path()),
            "{preference:?}: HEAD did not reach the remote"
        );
    }
}

#[test]
fn should_report_a_branch_the_remote_cannot_improve() {
    let _reviews = TestReviewsDir::new();
    let dir = repo_behind_remote(true);
    let work = dir.path().join("work");
    git(&work, &["pull", "-q"]);
    let mut app = app_in(
        &work,
        DiffSource::StagedAndUnstaged,
        GitBackendPreference::Libgit2,
    );

    app.pull_current();

    let (kind, content) = message_of(&app);
    assert_eq!(kind, MessageType::Warning, "{content}");
    assert_eq!(content, "main had nothing new to pull from origin/main");
}

/// A refused merge still leaves work behind: git writes conflict entries into
/// the index, so the review must not stay on the pre-pull state.
#[test]
fn should_reload_the_review_after_a_refused_pull() {
    let _reviews = TestReviewsDir::new();
    let dir = repo_behind_remote(true);
    let work = dir.path().join("work");
    // A merge rather than a rebase, so the outcome does not depend on the
    // contributor's own `pull.rebase`.
    git(&work, &["config", "pull.rebase", "false"]);
    // The same new file on both sides with different content.
    fs::write(work.join("b.txt"), "ours\n").unwrap();
    git(&work, &["add", "b.txt"]);
    git(&work, &["commit", "-q", "-m", "ours"]);

    let mut app = app_in(
        &work,
        DiffSource::StagedAndUnstaged,
        GitBackendPreference::Libgit2,
    );

    app.pull_current();

    let (kind, content) = message_of(&app);
    assert_eq!(kind, MessageType::Error, "{content}");
    assert!(content.starts_with("Failed to pull:"), "{content}");
    let paths: Vec<String> = app
        .diff_files
        .iter()
        .map(|file| file.display_path().display().to_string())
        .collect();
    // The seeded `a.txt` is committed and clean, so only a reload can drop it.
    assert!(
        !paths.contains(&"a.txt".to_string()),
        "review still shows the pre-pull state: {paths:?}"
    );
}

#[test]
fn should_offer_the_upstream_command_for_an_untracked_branch() {
    let _reviews = TestReviewsDir::new();
    let dir = repo_behind_remote(false);
    let work = dir.path().join("work");
    let mut app = app_in(
        &work,
        DiffSource::StagedAndUnstaged,
        GitBackendPreference::Libgit2,
    );

    app.pull_current();

    let (kind, content) = message_of(&app);
    assert_eq!(kind, MessageType::Error, "{content}");
    assert_eq!(
        content,
        "main has no upstream — pull once with: git pull origin main"
    );
    assert!(
        try_git(
            dir.path(),
            &["--git-dir", "remote.git", "rev-parse", "main"]
        )
        .is_none(),
        "an untracked branch reached the remote"
    );
}

#[test]
fn should_refuse_to_pull_from_a_commit_range_review() {
    let _reviews = TestReviewsDir::new();
    let dir = repo_behind_remote(true);
    let work = dir.path().join("work");
    let before = git(&work, &["rev-parse", "HEAD"]);
    let mut app = app_in(
        &work,
        DiffSource::CommitRange(vec![]),
        GitBackendPreference::Libgit2,
    );

    app.pull_current();

    let (kind, content) = message_of(&app);
    assert_eq!(kind, MessageType::Error, "{content}");
    assert_eq!(
        content,
        "Pulling only available when reviewing local changes"
    );
    assert_eq!(
        git(&work, &["rev-parse", "HEAD"]),
        before,
        "HEAD moved although the review is not local"
    );
    assert!(!work.join("b.txt").exists(), "the pull happened anyway");
}
