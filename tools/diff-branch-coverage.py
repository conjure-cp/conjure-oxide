"""Count LLVM branch outcomes on the same changed lines used by diff-cover."""

import json
import os
import sys

from diff_cover.diff_reporter import GitDiffReporter
from diff_cover.git_diff import GitDiffTool


def branch_counts(lcov, diff):
    covered = total = 0
    changed = set()
    for record in lcov:
        if record.startswith("SF:"):
            path = os.path.normpath(record[3:].rstrip("\n"))
            changed = set(diff.lines_changed(path))
        elif changed and record.startswith("BRDA:"):
            line, _, _, taken = record[5:].split(",")
            if int(line) in changed:
                total += 1
                covered += taken.strip() != "-" and int(taken) > 0
    return {"covered": covered, "total": total}


if __name__ == "__main__":
    base_ref, lcov_path = sys.argv[1:]
    diff = GitDiffReporter(base_ref, GitDiffTool("...", ignore_whitespace=False))
    with open(lcov_path, encoding="utf-8") as lcov:
        print(json.dumps(branch_counts(lcov, diff)))
