use std::path::Path;
use std::process::Command;

use crate::error::{Result, TuicrError};
use crate::vcs::traits::CommitOutcome;

/// Commits what the index already holds, like `git commit -m <message>`.
///
/// Returns what was committed, or `None` when the index matches `HEAD`, so the
/// caller can say "nothing staged" instead of forwarding git's complaint.
///
/// Both Git backends shell out instead of using libgit2's `commit`, so hooks,
/// `commit.gpgsign`, `commit.template` and the user's identity behave exactly
/// as they do on the command line. The working tree is never touched: unstaged
/// edits stay unstaged.
pub fn commit_staged(workdir: &Path, message: &str) -> Result<Option<CommitOutcome>> {
    if index_matches_head(workdir)? {
        return Ok(None);
    }

    let output = Command::new("git")
        .current_dir(workdir)
        .args(["commit", "-m", message])
        .output()
        .map_err(|e| TuicrError::VcsCommand(format!("Failed to run git: {e}")))?;
    if !output.status.success() {
        // A rejected commit is almost always a hook, and the hook writes the
        // reason to stderr, so that is what the user needs to see.
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if stderr.is_empty() { stdout } else { stderr };
        return Err(TuicrError::VcsCommand(if detail.is_empty() {
            format!("git commit failed ({})", output.status)
        } else {
            detail
        }));
    }

    Ok(Some(CommitOutcome {
        short_sha: run(workdir, &["rev-parse", "--short", "HEAD"])?
            .trim()
            .to_string(),
        files: run(
            workdir,
            &[
                "diff-tree",
                "--root",
                "--no-commit-id",
                "--name-only",
                "-r",
                "HEAD",
            ],
        )?
        .lines()
        .filter(|line| !line.is_empty())
        .count(),
    }))
}

/// Whether the index is identical to `HEAD`, i.e. there is nothing to commit.
fn index_matches_head(workdir: &Path) -> Result<bool> {
    let output = Command::new("git")
        .current_dir(workdir)
        // `--quiet` exits 1 as soon as a difference shows up, without
        // producing a diff, and 0 when the index matches HEAD.
        .args(["diff", "--cached", "--quiet"])
        .output()
        .map_err(|e| TuicrError::VcsCommand(format!("Failed to run git: {e}")))?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(TuicrError::VcsCommand(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        )),
    }
}

fn run(workdir: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .current_dir(workdir)
        .args(args)
        .output()
        .map_err(|e| TuicrError::VcsCommand(format!("Failed to run git: {e}")))?;
    if !output.status.success() {
        return Err(TuicrError::VcsCommand(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A repo with one committed file and a hermetic identity, so a
    /// contributor's global signing or identity config cannot leak in.
    fn repo_with_initial_commit() -> (tempfile::TempDir, git2::Repository) {
        let dir = tempfile::tempdir().expect("temp dir");
        let repo = git2::Repository::init(dir.path()).expect("init repo");
        {
            let mut config = repo.config().expect("config");
            config.set_str("user.name", "Test").expect("user name");
            config
                .set_str("user.email", "test@example.com")
                .expect("user email");
            config
                .set_bool("commit.gpgsign", false)
                .expect("gpgsign off");
        }
        fs::write(dir.path().join("a.txt"), "one\n").expect("write a.txt");
        let mut index = repo.index().expect("index");
        index.add_path(Path::new("a.txt")).expect("add a.txt");
        index.write().expect("write index");
        let sig = git2::Signature::now("Test", "test@example.com").expect("signature");
        {
            let tree = repo
                .find_tree(index.write_tree().expect("write tree"))
                .expect("find tree");
            repo.commit(Some("HEAD"), &sig, &sig, "initial", &tree, &[])
                .expect("initial commit");
        }
        (dir, repo)
    }

    fn stage(path: &str, content: &str, repo: &git2::Repository, dir: &Path) {
        fs::write(dir.join(path), content).expect("write file");
        let mut index = repo.index().expect("index");
        index.add_path(Path::new(path)).expect("stage file");
        index.write().expect("write index");
    }

    #[test]
    fn reports_nothing_to_commit_when_the_index_matches_head() {
        let (dir, _repo) = repo_with_initial_commit();

        assert_eq!(
            commit_staged(dir.path(), "nothing here").expect("nothing to commit"),
            None
        );
    }

    #[test]
    fn commits_the_index_and_reports_the_new_commit() {
        let (dir, repo) = repo_with_initial_commit();
        stage("b.txt", "two\n", &repo, dir.path());

        let outcome = commit_staged(dir.path(), "feat: add b.txt")
            .expect("commit")
            .expect("index had changes");

        let head = repo
            .head()
            .expect("head")
            .peel_to_commit()
            .expect("head commit");
        assert_eq!(head.summary().expect("summary"), "feat: add b.txt");
        assert_eq!(outcome.files, 1);
        assert_eq!(
            outcome.short_sha,
            repo.head()
                .expect("head")
                .peel_to_commit()
                .expect("head commit")
                .id()
                .to_string()
                .get(..7)
                .expect("short sha")
                .to_string()
        );
    }

    #[test]
    fn leaves_unstaged_edits_out_of_the_commit() {
        let (dir, repo) = repo_with_initial_commit();
        stage("a.txt", "one\nstaged\n", &repo, dir.path());
        // The same file also has an edit that was never staged.
        fs::write(dir.path().join("a.txt"), "one\nstaged\nunstaged\n").expect("write worktree");

        commit_staged(dir.path(), "staged only")
            .expect("commit")
            .expect("index had changes");

        assert!(
            fs::read_to_string(dir.path().join("a.txt"))
                .expect("read a.txt")
                .contains("unstaged"),
            "the worktree edit was committed or lost"
        );
        assert!(
            run(dir.path(), &["diff", "HEAD", "--name-only"])
                .expect("worktree diff")
                .contains("a.txt"),
            "the unstaged edit should still be pending"
        );
    }

    #[cfg(unix)]
    #[test]
    fn surfaces_the_reason_a_rejected_commit_was_rejected() {
        use std::os::unix::fs::PermissionsExt;

        let (dir, repo) = repo_with_initial_commit();
        let hooks = repo.path().join("hooks");
        fs::create_dir_all(&hooks).expect("hooks dir");
        let hook = hooks.join("pre-commit");
        fs::write(
            &hook,
            "#!/bin/sh\necho 'no commits on a Friday' >&2\nexit 1\n",
        )
        .expect("hook");
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("chmod hook");
        stage("b.txt", "two\n", &repo, dir.path());

        let error = commit_staged(dir.path(), "will be rejected")
            .expect_err("the hook should reject the commit");

        assert!(
            error.to_string().contains("no commits on a Friday"),
            "hook output missing from: {error}"
        );
        assert!(
            !repo
                .head()
                .expect("head")
                .peel_to_commit()
                .expect("commit")
                .summary()
                .expect("summary")
                .contains("will be rejected"),
            "the rejected commit still landed"
        );
    }
}
