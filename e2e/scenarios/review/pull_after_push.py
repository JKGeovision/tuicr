#!/usr/bin/env python3
# :pull brings the reviewed branch up to date with the upstream it tracks: after :stage, :commit, :push a commit
# someone else pushed arrives, a second :pull reports that nothing new came, and a branch with no upstream gets
# the `git pull` hint instead of a pull.
from e2e import Scenario, repos, scenario


@scenario
def main(s: Scenario) -> None:
    d = s.dir
    d.mkdir(parents=True, exist_ok=True)
    remote = d / "remote.git"
    repos.run(d, "git", "init", "-q", "--bare", "--initial-branch=main", "remote.git")
    repo = repos.fresh(d / "repo")
    repos.run(repo, "git", "init", "-q", "-b", "main", str(repo))
    text = repo / "text.md"
    repos.write(text, "one\n")
    repos.git(repo, "add", "-A")
    repos.git(repo, "commit", "-qm", "base")
    repos.git(repo, "remote", "add", "origin", str(remote))
    repos.git(repo, "push", "-q", "-u", "origin", "main")
    repos.write(text, "one\ntwo\n")

    def remote_sha() -> str:
        return repos.git(repo, "--git-dir", str(remote), "rev-parse", "main")

    tui = s.start("-w", cwd=repo)
    tui.wait_for("text.md").wait_for("two")

    # The reviewed slice becomes a commit and reaches the remote, so the branch
    # can only fall behind by what someone else pushes next.
    tui.keys("Escape", "g", "r").wait_for("Files · 1/1")
    tui.cmd("stage").wait_for(r"Staged 1 reviewed file\(s\)")
    tui.cmd("commit feat: second").wait_for(r"Committed [0-9a-f]{7,} \(1 file\(s\)\)")
    tui.cmd("push").wait_for(r"Pushed 1 commit\(s\) to origin/main \(main\)")

    # A second clone commits to the same branch while the review is open.
    other = repos.fresh(d / "other")
    repos.run(d, "git", "clone", "-q", str(remote), "other")
    repos.write(other / "elsewhere.md", "from elsewhere\n")
    repos.git(other, "add", "-A")
    repos.git(other, "commit", "-qm", "from elsewhere")
    repos.git(other, "push", "-q", "origin", "main")
    assert not (repo / "elsewhere.md").exists(), "the commit arrived on its own"

    tui.cmd("pull").wait_for(r"Pulled 1 commit\(s\) from origin/main")
    assert (repo / "elsewhere.md").exists(), ":pull did not land the commit"
    assert repos.git(repo, "rev-parse", "HEAD") == remote_sha(), ":pull left HEAD behind"

    # Nothing new on the remote: the pull says so, without claiming the branch matches.
    tui.cmd("pull").wait_for("main had nothing new to pull from origin/main")

    # Without an upstream there is nothing to pull from, so the hint is the answer.
    repos.git(repo, "branch", "--unset-upstream")
    tui.cmd("pull").wait_for("main has no upstream")
    tui.expect("git pull origin main")
    tui.quit()
