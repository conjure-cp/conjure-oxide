"""Format the bot's PR comment from the published report and its main baseline."""

import json
import os
import re
from pathlib import Path
from urllib.error import URLError
from urllib.request import urlopen


def main_baseline(report, filename):
    revision = os.environ.get("BASELINE_REVISION", "")
    if not re.fullmatch(r"[0-9a-f]{40}", revision):
        return None, None
    repo = f"{os.environ['GITHUB_REPOSITORY_OWNER']}/conjure-oxide-reports"
    path = f"{revision}/main/{report}/{filename}"
    url = f"https://raw.githubusercontent.com/{repo}/{path}"
    link = f"[baseline at `{revision[:7]}`](https://github.com/{repo}/blob/{path})"
    try:
        with urlopen(url, timeout=15) as response:
            return response.read().decode("utf-8"), link
    except (URLError, TimeoutError):
        return None, None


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
    return f"{pct:.2f}% ({hits}/{found})" if found else "—"


def coverage_row(label, main, pr):
    main_cell = coverage_cell(main) if main else "—"
    delta = f"{pr[2] - main[2]:+.2f} pp" if main and main[1] and pr[1] else "—"
    return f"| {label} | {main_cell} | {coverage_cell(pr)} | {delta} |"


def changed_line_summary(url):
    diff = Path("deploy/diff-coverage.json")
    if diff.is_file():
        try:
            data = json.loads(diff.read_text())
            total = int(data["total_num_lines"])
            covered = max(0, total - int(data["total_num_violations"]))
            changed = int(data.get("num_changed_lines", 0))
            pct = float(data["total_percent_covered"])
            label = f"[Line coverage]({url}/diff-coverage.html)"
            if total:
                return f"{label}: {pct:.2f}% ({covered}/{total} measured, {changed} changed)"
            return f"{label}: 0 of {changed} changed lines measured"
        except (KeyError, ValueError, TypeError):
            pass
    return "Line coverage: unavailable"


def changed_branch_summary():
    label = "Branch coverage"
    try:
        data = json.loads(Path("deploy/diff-branch-coverage.json").read_text())
        covered, total = int(data["covered"]), int(data["total"])
    except (FileNotFoundError, KeyError, ValueError, TypeError):
        return f"{label}: unavailable"
    if total == 0:
        return f"{label}: no branch outcomes measured"
    return f"{label}: {percent(covered, total):.2f}% ({covered}/{total} outcomes)"


def code_comment(url):
    coverage = Path("deploy/lcov.info").read_text()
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

    return [
        "<!-- coverage-code-report -->",
        "## Code Coverage",
        "",
        "| Metric | Main | This PR | Diff |",
        "| --- | ---: | ---: | ---: |",
        coverage_row("Line coverage", main_lines, pr_lines),
        coverage_row("Branch coverage", main_branches, pr_branches),
        "",
        "### Focusing only on the changed lines",
        "",
        f"- {changed_line_summary(url)}",
        f"- {changed_branch_summary()}",
        "",
        f"[Full report]({url}/index.html) · {baseline_note}",
    ]


def doc_counts(text):
    examples = docs = total = 0
    for line in text.splitlines():
        match = re.search(r"--\s*(\d+)/(\d+)/(\d+)", line)
        if match:
            e, d, t = map(int, match.groups())
            examples += e
            docs += d
            total += t
    return examples, docs, total


def doc_summary(counts):
    examples, docs, total = counts
    return (f"{percent(docs, total):.2f}% documented, {percent(examples, total):.2f}% with examples "
            f"({examples}/{docs}/{total})")


def docs_comment(url):
    counts = doc_counts(Path("deploy/index.md").read_text())
    lines = ["<!-- coverage-docs-report -->", "## RustDoc Coverage", "", f"Report: {url}/index.html",
             "", f"This PR: {doc_summary(counts)}"]
    baseline, link = main_baseline("coverage-docs", "index.md")
    if baseline is None:
        lines.append("Main baseline: unavailable")
    else:
        main = doc_counts(baseline)
        examples_delta = percent(counts[0], counts[2]) - percent(main[0], main[2])
        docs_delta = percent(counts[1], counts[2]) - percent(main[1], main[2])
        lines.extend([f"Main: {doc_summary(main)} · {link}",
                      f"Delta: docs {docs_delta:+.2f} pp, examples {examples_delta:+.2f} pp"])
    return lines


if __name__ == "__main__":
    root = f"https://{os.environ['GITHUB_REPOSITORY_OWNER']}.github.io/conjure-oxide-reports"
    report = os.environ["REPORT"]
    url = f"{root}/{os.environ['REPORT_FOLDER']}"
    if report == "book":
        lines = ["<!-- docs-book-report -->", "## Book Preview", "", f"Preview: {url}/"]
    elif report == "coverage-code":
        lines = code_comment(url)
    elif report == "coverage-docs":
        lines = docs_comment(url)
    else:
        raise ValueError(f"Unknown report: {report}")
    print("\n".join(lines))
