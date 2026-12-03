"""Format the bot's PR comment from the published report and its main baseline."""

import json
import os
import re
from pathlib import Path
from urllib.error import URLError
from urllib.request import urlopen


def main_baseline(url):
    try:
        with urlopen(url, timeout=15) as response:
            return response.read().decode("utf-8")
    except (URLError, TimeoutError):
        return None


def percent(count, total):
    return 100 * count / total if total else 0.0


def lcov(text):
    hits = found = 0
    for line in text.splitlines():
        if line.startswith("LH:"):
            hits += int(line[3:])
        elif line.startswith("LF:"):
            found += int(line[3:])
    return hits, found, percent(hits, found)


def code_comment(url, baseline_url):
    hits, found, pct = lcov(Path("deploy/lcov.info").read_text())
    lines = ["<!-- coverage-code-report -->", "## Code Coverage", "", f"Report: {url}/index.html"]
    diff = Path("deploy/diff-coverage.json")
    diff_line = "Diff coverage: unavailable"
    diff_report = "Diff report: unavailable (diff-cover not generated)"
    if diff.is_file():
        try:
            data = json.loads(diff.read_text())
            total = int(data["total_num_lines"])
            covered = max(0, total - int(data["total_num_violations"]))
            changed = int(data.get("num_changed_lines", 0))
            diff_pct = float(data["total_percent_covered"])
            diff_line = f"Diff: {diff_pct:.2f}% lines ({covered}/{total} measured; {changed} changed)"
            diff_report = f"Diff report: {url}/diff-coverage.html"
        except (KeyError, ValueError, TypeError):
            pass
    lines.extend([diff_report, "", f"This PR: {pct:.2f}% lines ({hits}/{found})", diff_line])
    baseline = main_baseline(baseline_url + "/lcov.info")
    if baseline is None:
        lines.append("Main baseline: unavailable (run main coverage first)")
    else:
        mh, mf, mp = lcov(baseline)
        lines.extend([f"Main: {mp:.2f}% lines ({mh}/{mf})", f"Delta vs main: {pct - mp:+.2f} pp"])
    return lines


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


def docs_comment(url, baseline_url):
    counts = doc_counts(Path("deploy/index.md").read_text())
    lines = ["<!-- coverage-docs-report -->", "## RustDoc Coverage", "", f"Report: {url}/index.html",
             "", f"This PR: {doc_summary(counts)}"]
    baseline = main_baseline(baseline_url + "/index.md")
    if baseline is None:
        lines.append("Main baseline: unavailable (run main RustDoc coverage first)")
    else:
        main = doc_counts(baseline)
        examples_delta = percent(counts[0], counts[2]) - percent(main[0], main[2])
        docs_delta = percent(counts[1], counts[2]) - percent(main[1], main[2])
        lines.extend([f"Main: {doc_summary(main)}",
                      f"Delta: docs {docs_delta:+.2f} pp, examples {examples_delta:+.2f} pp"])
    return lines


if __name__ == "__main__":
    root = f"https://{os.environ['GITHUB_REPOSITORY_OWNER']}.github.io/conjure-oxide-reports"
    report = os.environ["REPORT"]
    url = f"{root}/{os.environ['REPORT_FOLDER']}"
    baseline_url = f"{root}/main/{report}"
    if report == "book":
        lines = ["<!-- docs-book-report -->", "## Book Preview", "", f"Preview: {url}/"]
    elif report == "coverage-code":
        lines = code_comment(url, baseline_url)
    elif report == "coverage-docs":
        lines = docs_comment(url, baseline_url)
    else:
        raise ValueError(f"Unknown report: {report}")
    print("\n".join(lines))
