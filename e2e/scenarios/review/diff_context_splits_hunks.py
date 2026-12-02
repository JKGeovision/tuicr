#!/usr/bin/env python3
# `diff_context` decides where hunks split: two edits three unchanged lines apart are one git hunk, so the default `R`
# marks (and hides) both. With `diff_context = 0` each edit is its own hunk, and `R` collapses only the marked one.
from pathlib import Path

from e2e import Scenario, repos, scenario


@scenario
def main(s: Scenario) -> None:
    def repo_for(name: str) -> Path:
        d = s.path_of(name)
        repo = repos.fresh(d / "repo")
        repos.run(repo, "git", "init", "-q", "-b", "main", str(repo))
        text = repo / "text.md"
        repos.write(text, "".join(f"row {i}\n" for i in range(1, 21)))
        repos.git(repo, "add", "-A")
        repos.git(repo, "commit", "-qm", "base")
        lines = text.read_bytes().decode().split("\n")
        lines[2] = "row three EDITED"
        lines[6] = "row seven EDITED"
        repos.write(text, "\n".join(lines))
        return repo

    # The default keeps git's three context lines, so both edits fall into one hunk.
    name = f"{s.name}_default"
    tui = s.start("-w", cwd=repo_for(name), name=name, keep=True)
    tui.wait_for("text.md").wait_for("row three EDITED")
    tui.keys("Escape", "]").wait_for(r"▶ +@@ -1,10 \+1,10 @@")
    tui.keys("R").wait_for("✓ @@").wait_gone("row three EDITED").wait_gone("row seven EDITED")
    tui.cmd("q!").wait_exit()

    # One hunk per change: the mark covers the edit under the cursor and nothing else.
    name = f"{s.name}_zero"
    repo = repo_for(name)
    repos.write(s.path_of(name) / "config" / "tuicr" / "config.toml", "diff_context = 0\n")
    tui = s.start("-w", cwd=repo, name=name, keep=True)
    tui.wait_for("text.md").wait_for("row three EDITED").wait_for("row seven EDITED")
    tui.keys("Escape", "]").wait_for(r"▶ +@@ -3 \+3 @@")
    tui.keys("R").wait_for("✓ @@").wait_gone("row three EDITED").expect("row seven EDITED")
    tui.quit()
