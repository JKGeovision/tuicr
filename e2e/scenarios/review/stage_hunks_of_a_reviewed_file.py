#!/usr/bin/env python3
# `:stage hunks` stages only the hunks marked with R (not the rest of the file) and `:stage all` stages every file of
# the review whatever its marks. Unmarked hunks and unmarked files are left where they are.
from e2e import Scenario, repos, scenario


@scenario
def main(s: Scenario) -> None:
    repo = repos.fresh(s.dir / "repo")
    repos.run(repo, "git", "init", "-q", "-b", "main", str(repo))
    # Two edits twelve lines apart, so git keeps them in two hunks.
    repos.write(repo / "a.md", "".join(f"row {i}\n" for i in range(1, 21)))
    repos.write(repo / "b.md", "b one\n")
    repos.git(repo, "add", "-A")
    repos.git(repo, "commit", "-qm", "base")
    text = (repo / "a.md").read_text().replace("row 1\n", "one EDITED\n").replace("row 15\n", "fifteen EDITED\n")
    repos.write(repo / "a.md", text)
    repos.write(repo / "b.md", "b one\nb two\n")

    def staged() -> str:
        return repos.git(repo, "diff", "--cached")

    def unstaged() -> str:
        return repos.git(repo, "diff")

    tui = s.start("-w", cwd=repo)
    tui.wait_for("one EDITED").wait_for("fifteen EDITED")

    # Mark the first hunk only: `:stage hunks` takes that hunk, and nothing else.
    # The cursor starts on the file header, so step into the hunk before `R`.
    tui.keys("Escape").keys("j").keys("R").wait_for("Hunk marked reviewed")
    tui.cmd("stage hunks").wait_for(r"Staged 1 hunk\(s\) in 1 file\(s\)")
    assert "one EDITED" in staged(), f"the marked hunk stayed unstaged:\n{staged()}"
    assert "fifteen EDITED" not in staged(), f"an unmarked hunk was staged:\n{staged()}"
    assert "b two" not in staged(), f"an unmarked file was staged:\n{staged()}"
    assert "fifteen EDITED" in unstaged(), "the unmarked hunk left the work tree"

    # The second hunk joins the index on the next run, once it is marked too.
    tui.keys("]").keys("R").wait_for("Hunk marked reviewed")
    tui.cmd("stage hunks").wait_for(r"Staged 1 hunk\(s\) in 1 file\(s\)")
    assert "fifteen EDITED" in staged(), f"the second hunk stayed unstaged:\n{staged()}"
    assert "b two" not in staged(), f":stage hunks staged an unmarked file:\n{staged()}"

    # `:stage all` ignores marks and stages the whole review.
    tui.cmd("stage all").wait_for(r"Staged all 2 file\(s\)")
    assert "b two" in staged(), f":stage all left a file out:\n{staged()}"
    assert unstaged() == "", f"the work tree still holds changes:\n{unstaged()}"
    tui.quit()
