"""Format the bot's PR comment from the published report and its main baseline."""

import json
import os
import re
from pathlib import Path


TABLE_HEADER = ["| Metric | Main | This PR | Diff |", "| --- | ---: | ---: | ---: |"]


def main_baseline(report, filename):
    revision = os.environ.get("BASELINE_REVISION", "")
    if not re.fullmatch(r"[0-9a-f]{40}", revision):
        return None, None
    repo = f"{os.environ['GITHUB_REPOSITORY_OWNER']}/conjure-oxide-reports"
    path = Path("main") / report / filename
    baseline = Path("reports") / path
    if not baseline.is_file():
        return None, None
    link = f"[baseline at `{revision[:7]}`](https://github.com/{repo}/blob/{revision}/{path})"
    return baseline.read_text(), link


def percent(count, total):
    return 100 * count / total if total else 0.0


def lcov(text, hit_tag="LH:", found_tag="LF:"):
    hits = found = 0
    for line in text.splitlines():
        if line.startswith(hit_tag):
            hits += int(line[len(hit_tag):])
        elif line.startswith(found_tag):
            found += int(line[len(found_tag):])
    return hits, found, percent(hits, found)


def coverage_cell(counts):
    hits, found, pct = counts
    return f"({hits}/{found}) {pct:.2f}%" if found else "—"


def coverage_row(label, main, pr):
    main_cell = coverage_cell(main) if main else "—"
    delta = f"{pr[2] - main[2]:+.2f} pp" if main and main[1] and pr[1] else "—"
    return f"| {label} | {main_cell} | {coverage_cell(pr)} | {delta} |"


def changed_line_summary(folder, url):
    diff = folder / "diff-coverage.json"
    if diff.is_file():
        try:
            data = json.loads(diff.read_text())
            total = int(data["total_num_lines"])
            covered = max(0, total - int(data["total_num_violations"]))
            pct = float(data["total_percent_covered"])
            label = f"[Line coverage]({url}/diff-coverage.html)"
            if total:
                return f"{label}: {pct:.2f}% ({covered}/{total})"
            changed = int(data.get("num_changed_lines", 0))
            return f"{label}: 0 of {changed} changed lines measured"
        except (KeyError, ValueError, TypeError):
            pass
    return "Line coverage: unavailable"


def changed_count_summary(path, label, empty):
    try:
        data = json.loads(path.read_text())
        covered, total = int(data["covered"]), int(data["total"])
    except (FileNotFoundError, KeyError, ValueError, TypeError):
        return f"{label}: unavailable"
    if total == 0:
        return f"{label}: {empty}"
    return f"{label}: {percent(covered, total):.2f}% ({covered}/{total})"


def code_section(folder, url):
    coverage = (folder / "coverage-totals.txt").read_text()
    pr_lines = lcov(coverage)
    pr_branches = lcov(coverage, "BRH:", "BRF:")
    baseline, link = main_baseline("coverage-code", "coverage-totals.txt")
    main_lines = main_branches = None
    if baseline is None:
        baseline_note = "Main baseline unavailable"
    else:
        main_branches = lcov(baseline, "BRH:", "BRF:")
        if bool(pr_branches[1]) == bool(main_branches[1]):
            main_lines = lcov(baseline)
            baseline_note = link
        else:
            main_branches = None
            baseline_note = f"Main baseline uses a different coverage tool · {link}"

    branches = changed_count_summary(folder / "diff-branch-coverage.json", "Branch coverage", "no branches measured")
    return [
        "## Code Coverage",
        "",
        *TABLE_HEADER,
        coverage_row("Line coverage", main_lines, pr_lines),
        coverage_row("Branch coverage", main_branches, pr_branches),
        "",
        "### Focusing only on the changed lines",
        "",
        f"- {changed_line_summary(folder, url)}",
        f"- {branches}",
        "",
        f"[Full report]({url}/index.html) · {baseline_note}",
    ]


def doc_counts(text):
    docs = total = 0
    # Older summaries used examples/documented/total. The last two counts are the same.
    for documented, items in re.findall(r"documented -- (?:\d+/)?(\d+)/(\d+)\s*$", text, re.MULTILINE):
        docs += int(documented)
        total += int(items)
    return docs, total, percent(docs, total)


def docs_section(folder, url):
    docs = doc_counts((folder / "index.md").read_text())
    baseline, link = main_baseline("coverage-docs", "index.md")
    main_docs = doc_counts(baseline) if baseline is not None else None
    changed = changed_count_summary(folder / "diff-doc-coverage.json", "Documented items", "no changed items measured")
    return [
        "## RustDoc Coverage",
        "",
        *TABLE_HEADER,
        coverage_row("Documented items", main_docs, docs),
        "",
        "### Focusing only on the changed items",
        "",
        f"- {changed}",
        "",
        f"[Full report]({url}/index.html) · {link or 'Main baseline unavailable'}",
    ]


def coverage_comment(root, pr_folder, head_sha):
    lines = ["<!-- coverage-report -->"]
    for report, section in [("coverage-code", code_section), ("coverage-docs", docs_section)]:
        path = pr_folder / report
        folder = Path("reports") / path
        revision = folder / "source-revision.txt"
        if revision.is_file() and revision.read_text().strip() == head_sha:
            lines.extend(["", *section(folder, f"{root}/{path}")])
    return lines


if __name__ == "__main__":
    root = f"https://{os.environ['GITHUB_REPOSITORY_OWNER']}.github.io/conjure-oxide-reports"
    report = os.environ["REPORT"]
    url = f"{root}/{os.environ['REPORT_FOLDER']}"
    if report == "book":
        lines = ["<!-- docs-book-report -->", "## Book Preview", "", f"Preview: {url}/"]
    elif report in ("coverage-code", "coverage-docs"):
        lines = coverage_comment(root, Path(os.environ["REPORT_FOLDER"]).parent, os.environ["HEAD_SHA"])
    else:
        raise ValueError(f"Unknown report: {report}")
    print("\n".join(lines))
