"""Check the shared PR comment as reports arrive in different orders."""

import os
import subprocess
import sys
import tempfile
from itertools import permutations
from pathlib import Path


script = Path(__file__).resolve().with_name("report-comment.py")
head = "a" * 40
book_url = "https://example.github.io/conjure-oxide-reports/pr/42/book/"
sections = {
    "coverage-code": "## Code Coverage",
    "coverage-docs": "## RustDoc Coverage",
    "book": "## Book Preview",
}

for order in permutations(sections):
    with tempfile.TemporaryDirectory() as tmp:
        pr = Path(tmp) / "reports/pr/42"
        for report in sections:
            folder = pr / report
            folder.mkdir(parents=True)
            (folder / "index.html").touch()
            (folder / "source-revision.txt").write_text("b" * 40)
        (pr / "coverage-code/coverage-totals.txt").write_text("LH:3\nLF:4\nBRH:1\nBRF:2\n")
        (pr / "coverage-docs/index.md").write_text("documented -- 2/3\n")

        published = set()
        for report in order:
            (pr / report / "source-revision.txt").write_text(head + "\n")
            published.add(report)
            env = dict(
                os.environ,
                GITHUB_REPOSITORY_OWNER="example",
                HEAD_SHA=head,
                REPORT_FOLDER=f"pr/42/{report}",
                BASELINE_REVISION="",
            )
            body = subprocess.check_output([sys.executable, "-I", script], cwd=tmp, env=env, text=True)
            headings = [line for line in body.splitlines() if line.startswith("## ")]
            assert headings == [title for key, title in sections.items() if key in published], body
            assert body.startswith("<!-- pr-reports -->\n")
            assert (book_url in body) == ("book" in published)
