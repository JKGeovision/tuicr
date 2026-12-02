#!/usr/bin/env python3
# :push sends the reviewed branch to the upstream it tracks: :stage, :commit, :push moves origin/main, a second :push
# reports the branch already matches without touching the remote, a branch that is behind reports that it has nothing
# to push, and a branch with no upstream gets the `git push -u` hint instead of a push.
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

    tui.keys("Escape", "g", "r").wait_for("Files · 1/1")
    tui.cmd("stage").wait_for(r"Staged 1 reviewed file\(s\)")
    tui.cmd("commit feat: second").wait_for(r"Committed [0-9a-f]{7,} \(1 file\(s\)\)")
    assert remote_sha() != repos.git(repo, "rev-parse", "HEAD"), "the commit reached the remote on its own"

    tui.cmd("push").wait_for(r"Pushed 1 commit\(s\) to origin/main \(main\)")
    assert remote_sha() == repos.git(repo, "rev-parse", "HEAD"), ":push did not move origin/main"

    # Already pushed: the message bar says so, and the remote is not contacted.
    tui.cmd("push").wait_for("main already matches origin/main")

    # Behind rather than equal: there is nothing to send, and the branch needs :pull first
    # instead of being told it matches.
    other = d / "other"
    repos.run(d, "git", "clone", "-q", str(remote), "other")
    repos.write(other / "text.md", "one\ntwo\nthree\n")
    repos.git(other, "commit", "-qam", "third")
    repos.git(other, "push", "-q")
    repos.git(repo, "fetch", "-q", "origin")
    behind_of = remote_sha()
    tui.cmd("push").wait_for(r"main is 1 commit\(s\) behind origin/main and has nothing to push")
    assert remote_sha() == behind_of, ":push touched the remote while behind"

    # Without an upstream there is nowhere to push, so the hint is the answer.
    repos.git(repo, "branch", "--unset-upstream")
    tui.cmd("push").wait_for("main has no upstream")
    tui.expect("git push -u origin main")
    tui.quit()
