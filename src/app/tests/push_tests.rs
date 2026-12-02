use std::fs;
use std::path::Path;
use std::process::Command;

use crate::app::*;
use crate::model::FileStatus;
use crate::vcs::GitBackendPreference;

/// Reviews dir isolated per test, so a push never rewrites a real session.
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
    // A fixed identity and no signing keep a contributor's global config out
    // of these throwaway repos.
    let output = Command::new("git")
        .args([
            "-c",
            "user.name=Push test",
            "-c",
            "user.email=push@example.test",
            "-c",
            "commit.gpgsign=false",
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
/// with one commit the remote does not have yet. `track`=false leaves the
/// branch without an upstream.
fn repo_with_remote(track: bool) -> tempfile::TempDir {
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
    }
    fs::write(work.join("a.txt"), "one\ntwo\n").unwrap();
    git(&work, &["commit", "-q", "-am", "second"]);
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
fn should_push_the_tracked_branch_on_both_backends() {
    let _reviews = TestReviewsDir::new();
    for preference in [GitBackendPreference::Libgit2, GitBackendPreference::Cli] {
        let dir = repo_with_remote(true);
        let work = dir.path().join("work");
        let mut app = app_in(&work, DiffSource::StagedAndUnstaged, preference);

        app.push_current();

        let (kind, content) = message_of(&app);
        assert_eq!(kind, MessageType::Info, "{preference:?}: {content}");
        assert_eq!(
            content, "Pushed 1 commit(s) to origin/main (main)",
            "{preference:?}"
        );
        assert_eq!(
            remote_head(dir.path()),
            git(&work, &["rev-parse", "HEAD"]),
            "{preference:?}: the remote did not move"
        );
    }
}

#[test]
fn should_not_push_a_branch_that_already_matches_its_upstream() {
    let _reviews = TestReviewsDir::new();
    let dir = repo_with_remote(true);
    let work = dir.path().join("work");
    git(&work, &["push", "-q"]);
    let mut app = app_in(
        &work,
        DiffSource::StagedAndUnstaged,
        GitBackendPreference::Libgit2,
    );

    app.push_current();

    let (kind, content) = message_of(&app);
    assert_eq!(kind, MessageType::Warning, "{content}");
    assert_eq!(content, "main already matches origin/main");
}

/// A branch that is only behind has nothing to push. Reporting that as a match
/// would hide the pull that has to come first, and a branch that is behind is
/// exactly the case a user must not be sent away from with "nothing to do".
#[test]
fn should_report_a_branch_that_is_behind_its_upstream() {
    let _reviews = TestReviewsDir::new();
    let dir = repo_with_remote(true);
    let work = dir.path().join("work");
    git(&work, &["push", "-q"]);
    // Someone else pushes to the same branch.
    let clone = dir.path().join("clone");
    git(dir.path(), &["clone", "-q", "remote.git", "clone"]);
    fs::write(clone.join("a.txt"), "one\ntwo\nthree\n").unwrap();
    git(&clone, &["commit", "-q", "-am", "third"]);
    git(&clone, &["push", "-q"]);
    git(&work, &["fetch", "-q", "origin"]);

    let mut app = app_in(
        &work,
        DiffSource::StagedAndUnstaged,
        GitBackendPreference::Libgit2,
    );
    let remote_before = remote_head(dir.path());

    app.push_current();

    let (kind, content) = message_of(&app);
    assert_eq!(kind, MessageType::Warning, "{content}");
    assert_eq!(
        content,
        "main is 1 commit(s) behind origin/main and has nothing to push (:pull first)"
    );
    assert_eq!(
        remote_head(dir.path()),
        remote_before,
        "a branch that is behind must not touch the remote"
    );
}

#[test]
fn should_offer_the_upstream_command_for_an_untracked_branch() {
    let _reviews = TestReviewsDir::new();
    let dir = repo_with_remote(false);
    let work = dir.path().join("work");
    let mut app = app_in(
        &work,
        DiffSource::StagedAndUnstaged,
        GitBackendPreference::Libgit2,
    );

    app.push_current();

    let (kind, content) = message_of(&app);
    assert_eq!(kind, MessageType::Error, "{content}");
    assert_eq!(
        content,
        "main has no upstream — push it once with: git push -u origin main"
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
fn should_refuse_to_push_from_a_commit_range_review() {
    let _reviews = TestReviewsDir::new();
    let dir = repo_with_remote(true);
    let work = dir.path().join("work");
    let mut app = app_in(
        &work,
        DiffSource::CommitRange(vec![]),
        GitBackendPreference::Libgit2,
    );

    app.push_current();

    let (kind, content) = message_of(&app);
    assert_eq!(kind, MessageType::Error, "{content}");
    assert_eq!(
        content,
        "Pushing only available when reviewing local changes"
    );
    assert_eq!(
        remote_head(dir.path()),
        git(&work, &["rev-parse", "HEAD~1"]),
        "the remote moved although the review is not local"
    );
}
