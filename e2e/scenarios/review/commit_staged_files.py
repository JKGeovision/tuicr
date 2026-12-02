#!/usr/bin/env python3
# :commit commits exactly what the index holds, so a reviewed file staged with :stage becomes a commit while the
# unreviewed file's edit stays in the worktree. A bare :commit prints the usage and a clean index is refused —
# neither creates a commit.
from e2e import Scenario, repos, scenario


@scenario
def main(s: Scenario) -> None:
    repo = repos.fresh(s.dir / "repo")
    repos.run(repo, "git", "init", "-q", "-b", "main", str(repo))
    repos.write(repo / "a_reviewed.txt", "one\n")
    repos.write(repo / "b_other.txt", "keep\n")
    repos.git(repo, "add", "-A")
    repos.git(repo, "commit", "-qm", "base")
    repos.write(repo / "a_reviewed.txt", "one\ntwo\n")
    repos.write(repo / "b_other.txt", "keep\nedited\n")

    def staged() -> list[str]:
        return repos.git(repo, "diff", "--cached", "--name-only").splitlines()

    def subject() -> str:
        return repos.git(repo, "log", "-1", "--pretty=%s")

    def head_patch() -> str:
        return repos.git(repo, "show", "--pretty=")

    tui = s.start("-w", cwd=repo)
    tui.wait_for("a_reviewed.txt").wait_for("b_other.txt")

    tui.keys("Escape", "g", "r").wait_for("Files · 1/2")
    tui.cmd("stage").wait_for(r"Staged 1 reviewed file\(s\)")
    assert staged() == ["a_reviewed.txt"], f":stage should stage the reviewed file only: {staged()}"

    tui.cmd("commit feat: reviewed only").wait_for(r"Committed [0-9a-f]{7,} \(1 file\(s\)\)")
    assert subject() == "feat: reviewed only", f"commit subject: {subject()}"
    committed = head_patch()
    assert "two" in committed, f"the staged change is missing from the commit:\n{committed}"
    assert "edited" not in committed, f"the unreviewed edit was committed:\n{committed}"
    assert "edited" in repos.git(repo, "diff"), "the unreviewed edit should still be unstaged"

    tui.cmd("commit").wait_for("Usage: :commit")
    assert subject() == "feat: reviewed only", "a bare :commit created a commit"

    tui.cmd("commit nothing staged").wait_for("Nothing staged to commit")
    assert subject() == "feat: reviewed only", "a clean index should not create a commit"
    assert (repo / "b_other.txt").read_text() == "keep\nedited\n", "the worktree was rewritten"
    tui.quit()
