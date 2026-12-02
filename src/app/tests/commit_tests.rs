use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::app::*;
use crate::handler::handle_command_action;
use crate::input::Action;
use crate::model::FileStatus;
use crate::vcs::GitBackendPreference;

/// Reviews dir isolated per test, so a commit never rewrites a real session.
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

fn git(dir: &Path, args: &[&str]) {
    // A fixed identity and no signing keep a contributor's global config out
    // of these throwaway repos.
    let status = Command::new("git")
        .args([
            "-c",
            "user.name=Commit test",
            "-c",
            "user.email=commit@example.test",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

fn head_subject(dir: &Path) -> String {
    let output = Command::new("git")
        .args(["log", "-1", "--pretty=%s"])
        .current_dir(dir)
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// A repo with `a.txt` committed, and `b.txt` staged when `stage_new_file`.
fn repo(stage_new_file: bool) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q"]);
    fs::write(dir.path().join("a.txt"), "one\n").unwrap();
    git(dir.path(), &["add", "a.txt"]);
    git(dir.path(), &["commit", "-q", "-m", "base"]);
    if stage_new_file {
        fs::write(dir.path().join("b.txt"), "two\n").unwrap();
        git(dir.path(), &["add", "b.txt"]);
    }
    dir
}

fn make_diff_file(path: &str, status: FileStatus) -> DiffFile {
    DiffFile {
        old_path: None,
        new_path: Some(PathBuf::from(path)),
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
        vec![make_diff_file("b.txt", FileStatus::Added)],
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
fn should_commit_what_is_staged_on_both_backends() {
    let _reviews = TestReviewsDir::new();
    for preference in [GitBackendPreference::Libgit2, GitBackendPreference::Cli] {
        let dir = repo(true);
        let mut app = app_in(dir.path(), DiffSource::Staged, preference);

        app.commit_staged("feat: add b.txt");

        let (kind, content) = message_of(&app);
        assert_eq!(kind, MessageType::Info, "{preference:?}: {content}");
        assert!(content.starts_with("Committed "), "{content}");
        assert!(content.contains("1 file(s)"), "{content}");
        assert_eq!(
            head_subject(dir.path()),
            "feat: add b.txt",
            "{preference:?}"
        );
        assert!(
            app.diff_files.is_empty(),
            "{preference:?}: the commit should empty the staged review"
        );
    }
}

#[test]
fn should_warn_instead_of_committing_when_nothing_is_staged() {
    let _reviews = TestReviewsDir::new();
    let dir = repo(false);
    let mut app = app_in(
        dir.path(),
        DiffSource::WorkingTree,
        GitBackendPreference::Libgit2,
    );

    app.commit_staged("nothing staged here");

    let (kind, content) = message_of(&app);
    assert_eq!(kind, MessageType::Warning, "{content}");
    assert!(content.contains("Nothing staged to commit"), "{content}");
    assert_eq!(head_subject(dir.path()), "base", "a commit was created");
}

#[test]
fn should_report_the_usage_for_a_bare_commit() {
    let _reviews = TestReviewsDir::new();
    let dir = repo(true);
    let mut app = app_in(
        dir.path(),
        DiffSource::Staged,
        GitBackendPreference::Libgit2,
    );

    app.commit_staged("   ");

    let (kind, content) = message_of(&app);
    assert_eq!(kind, MessageType::Error, "{content}");
    assert!(content.starts_with("Usage: :commit"), "{content}");
    assert_eq!(head_subject(dir.path()), "base", "a bare :commit committed");
}

#[test]
fn should_refuse_to_commit_a_review_that_has_no_index() {
    let _reviews = TestReviewsDir::new();
    let dir = repo(true);
    let mut app = app_in(
        dir.path(),
        DiffSource::CommitRange(vec![]),
        GitBackendPreference::Libgit2,
    );

    app.commit_staged("not from a commit range review");

    let (kind, content) = message_of(&app);
    assert_eq!(kind, MessageType::Error, "{content}");
    assert!(
        content.contains("Committing only available when reviewing local changes"),
        "{content}"
    );
    assert_eq!(head_subject(dir.path()), "base", "a commit was created");
}

#[test]
fn should_commit_the_message_typed_on_the_command_line() {
    let _reviews = TestReviewsDir::new();
    let dir = repo(true);
    let mut app = app_in(
        dir.path(),
        DiffSource::Staged,
        GitBackendPreference::Libgit2,
    );
    app.command_buffer = "commit feat: typed message".to_string();

    handle_command_action(&mut app, Action::SubmitInput);

    assert_eq!(head_subject(dir.path()), "feat: typed message");
    let (kind, content) = message_of(&app);
    assert_eq!(kind, MessageType::Info, "{content}");
    assert!(content.starts_with("Committed "), "{content}");
}

#[test]
fn should_leave_unstaged_edits_behind_after_committing() {
    let _reviews = TestReviewsDir::new();
    let dir = repo(true);
    // `b.txt` is staged as "two\n"; the worktree then gains a second edit.
    fs::write(dir.path().join("b.txt"), "two\nthree\n").unwrap();
    let mut app = app_in(
        dir.path(),
        DiffSource::Staged,
        GitBackendPreference::Libgit2,
    );

    app.commit_staged("feat: add b.txt");

    assert_eq!(head_subject(dir.path()), "feat: add b.txt");
    assert!(
        !git_output(dir.path(), &["diff", "--name-only"]).is_empty(),
        "the unstaged edit should still be pending"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("b.txt")).unwrap(),
        "two\nthree\n",
        "the worktree was rewritten"
    );
}

fn git_output(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}
