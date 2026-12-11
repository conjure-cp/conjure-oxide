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


def code_comment(url):
    coverage = Path("deploy/lcov.info").read_text()
    hits, found, pct = lcov(coverage)
    branch_hits, branch_found, branch_pct = lcov(coverage, "BRH:", "BRF:")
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
    lines.extend([diff_report, "", f"This PR: {pct:.2f}% lines ({hits}/{found})"])
    if branch_found:
        lines.append(f"Branch coverage: {branch_pct:.2f}% ({branch_hits}/{branch_found})")
    lines.append(diff_line)
    baseline, link = main_baseline("coverage-code", "coverage-totals.txt")
    if baseline is None:
        lines.append("Main baseline: unavailable")
    else:
        mh, mf, mp = lcov(baseline)
        mbh, mbf, mbp = lcov(baseline, "BRH:", "BRF:")
        if bool(branch_found) != bool(mbf):
            lines.append(f"Main baseline uses a different coverage tool · {link}")
        else:
            lines.extend([f"Main: {mp:.2f}% lines ({mh}/{mf}) · {link}", f"Delta vs main: {pct - mp:+.2f} pp"])
            if branch_found:
                lines.append(f"Main branch coverage: {mbp:.2f}% ({mbh}/{mbf})")
                lines.append(f"Branch coverage delta: {branch_pct - mbp:+.2f} pp")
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
