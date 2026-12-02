use std::path::Path;
use std::process::Command;

use crate::error::{Result, TuicrError};
use crate::vcs::traits::PullOutcome;

/// Brings the current branch up to date with the upstream it already tracks,
/// like a bare `git pull`.
///
/// Branch and upstream are resolved before git is asked, so a detached HEAD or
/// an untracked branch answers with an explanation instead of git's wording.
/// How a divergence is reconciled is left to git and to the user's own
/// `pull.rebase`/`pull.ff` configuration: nothing here merges, rebases or
/// discards anything on its own, and a failing pull is reported with git's own
/// complaint.
pub fn pull_current(workdir: &Path) -> Result<PullOutcome> {
    let Some(branch) = current_branch(workdir)? else {
        return Ok(PullOutcome::DetachedHead);
    };
    let Some(upstream) = tracked_upstream(workdir)? else {
        return Ok(PullOutcome::NoUpstream { branch });
    };
    // An unborn HEAD has no commit to compare against, so whatever the pull
    // leaves behind counts as new.
    let before = query(workdir, &["rev-parse", "HEAD"])?;

    let output = Command::new("git")
        .current_dir(workdir)
        .args(["pull"])
        .output()
        .map_err(|e| TuicrError::VcsCommand(format!("Failed to run git: {e}")))?;
    if !output.status.success() {
        // A refused pull is usually a dirty file the merge would overwrite, and
        // git names those files on stderr, so that is what the user needs.
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if stderr.is_empty() { stdout } else { stderr };
        return Err(TuicrError::VcsCommand(if detail.is_empty() {
            format!("git pull failed ({})", output.status)
        } else {
            detail
        }));
    }

    // Counting commits rather than reading git's output keeps the number right
    // for a git that answers in another language.
    let commits = incoming_commits(workdir, before.as_deref(), &upstream)?;
    if commits == 0 {
        return Ok(PullOutcome::AlreadyUpToDate { branch, upstream });
    }
    Ok(PullOutcome::Pulled {
        branch,
        upstream,
        commits,
    })
}

/// The branch HEAD points at, or `None` for a detached HEAD.
fn current_branch(workdir: &Path) -> Result<Option<String>> {
    query(workdir, &["symbolic-ref", "--quiet", "--short", "HEAD"])
}

/// The remote-tracking branch a bare `git pull` would merge, or `None` when the
/// branch tracks nothing.
fn tracked_upstream(workdir: &Path) -> Result<Option<String>> {
    query(
        workdir,
        &[
            "rev-parse",
            "--abbrev-ref",
            "--symbolic-full-name",
            "@{upstream}",
        ],
    )
}

/// Commits the pull brought in: what is reachable from the upstream now and was
/// not reachable before. Counting against `HEAD` instead would also count the
/// branch's own commits when `pull.rebase` rewrote them.
fn incoming_commits(workdir: &Path, before: Option<&str>, upstream: &str) -> Result<usize> {
    let range = match before {
        Some(before) => format!("{before}..{upstream}"),
        None => upstream.to_string(),
    };
    let count = run(workdir, &["rev-list", "--count", &range])?;
    count
        .trim()
        .parse()
        .map_err(|_| TuicrError::VcsCommand(format!("Unexpected commit count: {count}")))
}

/// Run a read-only query, treating any failure as "no answer": both probes
/// above exit non-zero on purpose for a detached HEAD or an untracked branch.
fn query(workdir: &Path, args: &[&str]) -> Result<Option<String>> {
    let output = Command::new("git")
        .current_dir(workdir)
        .args(args)
        .output()
        .map_err(|e| TuicrError::VcsCommand(format!("Failed to run git: {e}")))?;
    if !output.status.success() {
        return Ok(None);
    }
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    Ok((!stdout.is_empty()).then_some(stdout))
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

    fn git(dir: &Path, args: &[&str]) -> String {
        // A fixed identity, no signing and no rebase-on-pull keep a
        // contributor's global config out of these throwaway repos.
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
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// A repo on `main` with `a.txt` committed, pushed to a bare remote that
    /// holds the same commit, so the branch starts exactly up to date.
    fn repo_with_remote() -> tempfile::TempDir {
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
        )
        .clear();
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
        git(&work, &["push", "-q", "-u", "origin", "main"]);
        dir
    }

    /// A second clone that commits `name` to `file` and pushes it.
    fn push_from_elsewhere(dir: &Path, file: &str, name: &str) {
        let clone = dir.join("clone");
        let _ = fs::remove_dir_all(&clone);
        git(
            dir,
            &[
                "clone",
                "-q",
                dir.join("remote.git").to_str().unwrap(),
                "clone",
            ],
        )
        .clear();
        fs::write(clone.join(file), format!("{name}\n")).unwrap();
        git(&clone, &["add", file]);
        git(&clone, &["commit", "-q", "-m", name]);
        git(&clone, &["push", "-q", "origin", "main"]);
    }

    fn subject(dir: &Path) -> String {
        git(&dir.join("work"), &["log", "-1", "--pretty=%s"])
    }

    #[test]
    fn pulls_what_the_remote_gained() {
        let dir = repo_with_remote();
        push_from_elsewhere(dir.path(), "b.txt", "elsewhere");
        let work = dir.path().join("work");

        assert_eq!(
            pull_current(&work).unwrap(),
            PullOutcome::Pulled {
                branch: "main".into(),
                upstream: "origin/main".into(),
                commits: 1,
            }
        );
        assert_eq!(subject(dir.path()), "elsewhere");
        // The pulled file is on disk, which is what the review reads next.
        assert!(work.join("b.txt").exists());
    }

    #[test]
    fn counts_every_commit_a_pull_brought() {
        let dir = repo_with_remote();
        push_from_elsewhere(dir.path(), "b.txt", "elsewhere");
        push_from_elsewhere(dir.path(), "c.txt", "even further");

        assert_eq!(
            pull_current(&dir.path().join("work")).unwrap(),
            PullOutcome::Pulled {
                branch: "main".into(),
                upstream: "origin/main".into(),
                commits: 2,
            }
        );
        assert_eq!(subject(dir.path()), "even further");
    }

    #[test]
    fn reports_a_pull_that_brought_nothing() {
        let dir = repo_with_remote();

        assert_eq!(
            pull_current(&dir.path().join("work")).unwrap(),
            PullOutcome::AlreadyUpToDate {
                branch: "main".into(),
                upstream: "origin/main".into(),
            }
        );
    }

    #[test]
    fn reports_a_branch_without_upstream() {
        let dir = repo_with_remote();
        let work = dir.path().join("work");
        git(&work, &["branch", "--unset-upstream"]);

        assert_eq!(
            pull_current(&work).unwrap(),
            PullOutcome::NoUpstream {
                branch: "main".into()
            }
        );
    }

    #[test]
    fn reports_a_detached_head() {
        let dir = repo_with_remote();
        let work = dir.path().join("work");
        let head = git(&work, &["rev-parse", "HEAD"]);
        git(&work, &["checkout", "-q", "--detach", &head]);

        assert_eq!(pull_current(&work).unwrap(), PullOutcome::DetachedHead);
    }

    #[test]
    fn reports_a_missing_remote_branch_with_gits_reason() {
        let dir = repo_with_remote();
        // The upstream the branch tracks stops existing on the remote.
        git(
            dir.path(),
            &[
                "--git-dir",
                "remote.git",
                "update-ref",
                "-d",
                "refs/heads/main",
            ],
        )
        .clear();

        let error = pull_current(&dir.path().join("work"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("no such ref was fetched"), "{error}");
        assert!(error.contains("refs/heads/main"), "{error}");
    }

    #[test]
    fn reports_a_pull_blocked_by_local_changes_with_gits_reason() {
        let dir = repo_with_remote();
        let work = dir.path().join("work");
        // The review's own edit, uncommitted, on the file the remote moved.
        fs::write(work.join("a.txt"), "one\nlocal edit\n").unwrap();
        push_from_elsewhere(dir.path(), "a.txt", "elsewhere");

        let error = pull_current(&work).unwrap_err().to_string();
        assert!(error.contains("a.txt"), "{error}");
        assert!(error.contains("overwritten"), "{error}");
        // Nothing was touched: the local edit is still what is on disk.
        assert!(
            fs::read_to_string(work.join("a.txt"))
                .unwrap()
                .contains("local edit")
        );
    }
}
