use std::path::Path;
use std::process::Command;

use crate::error::{Result, TuicrError};
use crate::vcs::traits::PushOutcome;

/// Pushes the current branch to the upstream it already tracks, like a bare
/// `git push`.
///
/// Branch, upstream and how far the branch has drifted from it are resolved
/// before git is asked, so the cases that need no network answer with an
/// explanation instead of git's wording. Nothing here forces: a rejected push is
/// reported with git's own complaint and left for the user to resolve.
pub fn push_current(workdir: &Path) -> Result<PushOutcome> {
    let Some(branch) = current_branch(workdir)? else {
        return Ok(PushOutcome::DetachedHead);
    };
    let Some(upstream) = tracked_upstream(workdir)? else {
        return Ok(PushOutcome::NoUpstream { branch });
    };
    let (ahead, behind) = divergence(workdir, &upstream)?;
    if ahead == 0 {
        return Ok(if behind == 0 {
            PushOutcome::UpToDate { branch, upstream }
        } else {
            PushOutcome::BehindUpstream {
                branch,
                upstream,
                behind,
            }
        });
    }

    let output = Command::new("git")
        .current_dir(workdir)
        .args(["push"])
        .output()
        .map_err(|e| TuicrError::VcsCommand(format!("Failed to run git: {e}")))?;
    if !output.status.success() {
        // A rejected push is almost always a non-fast-forward, and git writes
        // what to pull or rebase to stderr, so that is what the user needs.
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if stderr.is_empty() { stdout } else { stderr };
        return Err(TuicrError::VcsCommand(if detail.is_empty() {
            format!("git push failed ({})", output.status)
        } else {
            detail
        }));
    }

    Ok(PushOutcome::Pushed {
        branch,
        upstream,
        commits: ahead,
    })
}

/// The branch HEAD points at, or `None` for a detached HEAD.
fn current_branch(workdir: &Path) -> Result<Option<String>> {
    query(workdir, &["symbolic-ref", "--quiet", "--short", "HEAD"])
}

/// The remote-tracking branch a bare `git push` would update, or `None` when
/// the branch tracks nothing.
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

/// Commits on HEAD that `upstream` does not have yet.
/// How far HEAD and its upstream have drifted apart, as `(ahead, behind)`.
///
/// Both sides are needed: a branch that is only behind has nothing to push, and
/// reporting that as a match would send the user looking for a remote that is
/// waiting for their work.
fn divergence(workdir: &Path, upstream: &str) -> Result<(usize, usize)> {
    let range = format!("{upstream}...HEAD");
    let counts = run(workdir, &["rev-list", "--left-right", "--count", &range])?;
    let (behind, ahead) = counts
        .trim()
        .split_once('\t')
        .ok_or_else(|| TuicrError::VcsCommand(format!("Unexpected rev-list output: {counts}")))?;
    Ok((count(ahead)?, count(behind)?))
}

fn count(value: &str) -> Result<usize> {
    value
        .trim()
        .parse()
        .map_err(|_| TuicrError::VcsCommand(format!("Unexpected commit count: {value}")))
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
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// A repo with `a.txt` committed, a bare remote holding that commit, and
    /// `a.txt` edited again in the working tree.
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
        fs::write(work.join("a.txt"), "one\ntwo\n").unwrap();
        git(&work, &["commit", "-q", "-am", "second"]);
        dir
    }

    fn remote_subject(dir: &Path) -> String {
        git(
            &dir.join("work"),
            &["--git-dir", "../remote.git", "log", "-1", "--pretty=%s"],
        )
    }

    #[test]
    fn pushes_the_tracked_branch_and_moves_the_remote() {
        let dir = repo_with_remote();
        let work = dir.path().join("work");

        assert_eq!(
            push_current(&work).unwrap(),
            PushOutcome::Pushed {
                branch: "main".into(),
                upstream: "origin/main".into(),
                commits: 1,
            }
        );
        assert_eq!(remote_subject(dir.path()), "second");
    }

    #[test]
    fn reports_uptodate_without_reaching_the_remote() {
        let dir = repo_with_remote();
        let work = dir.path().join("work");
        git(&work, &["push", "-q"]);

        assert_eq!(
            push_current(&work).unwrap(),
            PushOutcome::UpToDate {
                branch: "main".into(),
                upstream: "origin/main".into(),
            }
        );
        // A remote that is deleted afterwards cannot be the reason nothing moved.
        fs::remove_dir_all(dir.path().join("remote.git")).unwrap();
        assert!(matches!(
            push_current(&work).unwrap(),
            PushOutcome::UpToDate { .. }
        ));
    }

    #[test]
    fn reports_a_branch_without_upstream() {
        let dir = repo_with_remote();
        let work = dir.path().join("work");
        git(&work, &["branch", "--unset-upstream"]);

        assert_eq!(
            push_current(&work).unwrap(),
            PushOutcome::NoUpstream {
                branch: "main".into()
            }
        );
    }

    #[test]
    fn reports_a_detached_head() {
        let dir = repo_with_remote();
        let work = dir.path().join("work");
        let parent = git(&work, &["rev-parse", "HEAD~1"]);
        git(&work, &["checkout", "-q", "--detach", &parent]);

        assert_eq!(push_current(&work).unwrap(), PushOutcome::DetachedHead);
    }

    #[test]
    fn reports_a_rejected_push_with_gits_reason() {
        let dir = repo_with_remote();
        let work = dir.path().join("work");
        // Make the remote refuse a fast-forward: its main moves elsewhere.
        let other = dir.path().join("other");
        fs::create_dir(&other).unwrap();
        git(
            &other,
            &[
                "clone",
                "-q",
                dir.path().join("remote.git").to_str().unwrap(),
                "clone",
            ],
        );
        let clone = other.join("clone");
        fs::write(clone.join("b.txt"), "conflict\n").unwrap();
        git(&clone, &["add", "b.txt"]);
        git(&clone, &["commit", "-q", "-m", "elsewhere"]);
        git(&clone, &["push", "-q", "origin", "main"]);

        let error = push_current(&work).unwrap_err().to_string();
        // git's own complaint is forwarded, so the user sees why it was refused.
        assert!(error.contains("[rejected]"), "{error}");
        assert!(error.contains("main -> main"), "{error}");
    }
}
