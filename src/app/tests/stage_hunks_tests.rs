//! `:stage all` and `:stage hunks` against a real Git index.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::app::*;
use crate::persistence::storage;
use crate::vcs::GitBackendPreference;
use crate::vcs::git::GitBackend;
use crate::vcs::traits::VcsDiffOptions;

struct TestReviewsDir {
    _dir: tempfile::TempDir,
}

impl TestReviewsDir {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        storage::set_test_reviews_dir(Some(dir.path().to_path_buf()));
        Self { _dir: dir }
    }
}

impl Drop for TestReviewsDir {
    fn drop(&mut self) {
        storage::set_test_reviews_dir(None);
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args([
            "-c",
            "user.name=Hunk test",
            "-c",
            "user.email=hunk@example.test",
            "-c",
            "core.autocrlf=false",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn numbered(count: u32) -> String {
    (1..=count).map(|n| format!("line {n}\n")).collect()
}

/// `f.txt` has two edits far enough apart to be separate hunks; `g.txt` one.
fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]);
    fs::write(root.join("f.txt"), numbered(40)).unwrap();
    fs::write(root.join("g.txt"), "g\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", "base"]);
    fs::write(
        root.join("f.txt"),
        numbered(40)
            .replace("line 3\n", "line 3 top\n")
            .replace("line 35\n", "line 35 bottom\n"),
    )
    .unwrap();
    fs::write(root.join("g.txt"), "G\n").unwrap();
    dir
}

fn app_for(root: &Path, source: DiffSource, preference: GitBackendPreference) -> App {
    let vcs = GitBackend::discover_from(root, preference, VcsDiffOptions::default()).unwrap();
    let highlighter = crate::syntax::SyntaxHighlighter::default();
    let (files, session_source) = match source {
        DiffSource::Unstaged => (
            vcs.get_unstaged_diff(&highlighter).unwrap(),
            SessionDiffSource::Unstaged,
        ),
        DiffSource::Staged => (
            vcs.get_staged_diff(&highlighter).unwrap(),
            SessionDiffSource::Staged,
        ),
        _ => (
            vcs.get_working_tree_diff(&highlighter).unwrap(),
            SessionDiffSource::WorkingTree,
        ),
    };
    let info = vcs.info().clone();
    let session = ReviewSession::new(
        info.root_path.clone(),
        info.head_commit.clone(),
        info.branch_name.clone(),
        session_source,
    );
    App::build(
        Box::new(vcs),
        info,
        Theme::dark(),
        None,
        false,
        files,
        session,
        source,
        InputMode::Normal,
        Vec::new(),
        None,
        None,
    )
    .unwrap()
}

/// Marks hunk `hunk_idx` of `path` reviewed, as `R` does.
fn mark_hunk(app: &mut App, path: &str, hunk_idx: usize) {
    let file = app
        .diff_files
        .iter()
        .find(|file| file.display_path() == Path::new(path))
        .unwrap();
    let key = file.hunk_review_key(hunk_idx).unwrap();
    app.session
        .get_file_mut(&PathBuf::from(path))
        .unwrap()
        .toggle_hunk_reviewed(key);
}

fn index_blob(root: &Path, path: &str) -> String {
    git(root, &["show", &format!(":{path}")])
}

#[test]
fn should_stage_only_reviewed_hunks_on_both_backends() {
    for preference in [GitBackendPreference::Libgit2, GitBackendPreference::Cli] {
        let _reviews = TestReviewsDir::new();
        let dir = fixture();
        let mut app = app_for(dir.path(), DiffSource::Unstaged, preference);
        assert_eq!(app.diff_files.len(), 2);
        mark_hunk(&mut app, "f.txt", 1);

        app.stage_reviewed_hunks();

        let index = index_blob(dir.path(), "f.txt");
        assert!(index.contains("line 35 bottom"), "{preference:?}");
        assert!(!index.contains("line 3 top"), "{preference:?}");
        assert_eq!(index_blob(dir.path(), "g.txt"), "g\n");
        // The reload leaves only the unreviewed hunk of f.txt.
        let f = app
            .diff_files
            .iter()
            .find(|file| file.display_path() == Path::new("f.txt"))
            .unwrap();
        assert_eq!(f.hunks.len(), 1, "{preference:?}");
    }
}

#[test]
fn should_stage_and_unstage_hunks_from_a_working_tree_review() {
    let _reviews = TestReviewsDir::new();
    let dir = fixture();
    let mut app = app_for(
        dir.path(),
        DiffSource::WorkingTree,
        GitBackendPreference::Libgit2,
    );
    mark_hunk(&mut app, "f.txt", 0);

    app.stage_reviewed_hunks();
    let index = index_blob(dir.path(), "f.txt");
    assert!(index.contains("line 3 top"));
    assert!(!index.contains("line 35 bottom"));

    // The HEAD→worktree hunk keeps its mark, so it unstages again.
    app.unstage_reviewed_hunks();
    assert_eq!(index_blob(dir.path(), "f.txt"), numbered(40));
}

#[test]
fn should_stage_all_files() {
    let _reviews = TestReviewsDir::new();
    let dir = fixture();
    let mut app = app_for(
        dir.path(),
        DiffSource::Unstaged,
        GitBackendPreference::Libgit2,
    );

    app.stage_all_files();

    assert!(index_blob(dir.path(), "f.txt").contains("line 3 top"));
    assert!(index_blob(dir.path(), "f.txt").contains("line 35 bottom"));
    assert_eq!(index_blob(dir.path(), "g.txt"), "G\n");
    assert!(app.diff_files.is_empty());
}

#[test]
fn should_warn_without_reviewed_hunks() {
    let _reviews = TestReviewsDir::new();
    let dir = fixture();
    let mut app = app_for(
        dir.path(),
        DiffSource::Unstaged,
        GitBackendPreference::Libgit2,
    );

    app.stage_reviewed_hunks();

    assert_eq!(index_blob(dir.path(), "f.txt"), numbered(40));
    let message = app
        .message
        .as_ref()
        .map(|m| m.content.clone())
        .unwrap_or_default();
    assert!(message.contains("No reviewed hunks"), "got {message:?}");
}
