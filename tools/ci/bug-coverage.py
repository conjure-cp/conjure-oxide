"""Exclude lines devoted to bug! and bug_assert! from LLVM's LCOV and HTML reports."""

import re
import sys
from pathlib import Path

from lxml import html
from tree_sitter import Language, Parser, Query, QueryCursor
import tree_sitter_rust


RUST = Language(tree_sitter_rust.language())
MACROS = Query(RUST, "(macro_invocation) @call")


def bug_lines(source):
    """Return one-based line numbers, retaining lines shared with other code."""
    if b"bug" not in source:
        return set()
    lines = source.split(b"\n")
    root = Parser(RUST).parse(source).root_node
    excluded = set()
    for call in QueryCursor(MACROS).captures(root).get("call", []):
        name = call.child_by_field_name("macro").text.split(b"::")[-1]
        # Tree-sitter treats macro arguments as opaque token trees. The bodies
        # of the functions in register_representation! are ordinary Rust blocks.
        if name == b"register_representation":
            for block in call.named_children[-1].named_children:
                if block.type == "token_tree" and block.text.startswith(b"{"):
                    excluded.update(block.start_point.row + n for n in bug_lines(block.text))
            continue
        if name not in (b"bug", b"bug_assert"):
            continue

        start, left = call.start_point
        end, right = call.end_point
        # A pattern such as '_ => bug!(...)' adds no executable code. A guard does.
        if call.parent.type == "match_arm":
            pattern = call.parent.child_by_field_name("pattern")
            if not pattern.child_by_field_name("condition") and pattern.start_point.row == start:
                left = pattern.start_point.column
        # On a separate .unwrap_or_else(|| bug!(...)) line LLVM measures
        # just the fallback closure. Keep the receiver and any other calls.
        if call.parent.type == "closure_expression" and call.parent.parent.type == "arguments":
            row, column = call.parent.start_point
            if row == start and lines[row][:column].strip() == b".unwrap_or_else(":
                left = 0
                end, right = call.parent.parent.end_point
        if lines[start][:left].strip():
            start += 1
        if lines[end][right:].split(b"//", 1)[0].strip(b" \t\r;,"):
            end -= 1
        excluded.update(range(start + 1, end + 2))
    return excluded


def filter_lcov(records, changes):
    for record in records:
        if record.startswith("SF:"):
            path = Path(record[3:].rstrip("\n"))
            excluded = set()
            if path.suffix == ".rs" and path.is_file():
                excluded = bug_lines(path.read_bytes())
            removed = set()
            hits = 0
        elif record.startswith("DA:"):
            line, count, *_ = record[3:].split(",")
            if int(line) in excluded:
                removed.add(int(line))
                hits += int(count) > 0
                continue
        elif record.startswith("LF:") and removed:
            record = f"LF:{int(record[3:]) - len(removed)}\n"
        elif record.startswith("LH:") and removed:
            record = f"LH:{int(record[3:]) - hits}\n"
        elif record.startswith("end_of_record") and removed:
            changes[path.resolve()] = (removed, hits)
        yield record


def adjust_total(cell, removed, hits):
    # Keep LLVM's totals as the baseline. LLVM can count several functions on
    # the same line, so recounting DA records would also change unrelated lines.
    pre = cell.find("pre")
    covered, total = map(int, re.search(r"\((\d+)/(\d+)\)", pre.text).groups())
    covered -= hits
    total -= removed
    percent = 100 * covered / total if total else 0
    if total:
        colour = "green" if covered == total else "yellow" if percent >= 80 else "red"
        pre.text = f"{percent:7.2f}% ({covered}/{total})"
    else:
        colour = "gray"
        pre.text = "- (0/0)"
    cell.set("class", f"column-entry-{colour}")


def filter_html(directory, changes):
    index = html.parse(str(directory / "index.html"))
    total = hit = 0
    for row in index.xpath("//tr[td/pre/a]"):
        link = row.find("td/pre/a")
        # LLVM shortens the displayed filename but keeps the full path in the link.
        path = Path(link.get("href").removeprefix("coverage").removesuffix(".html"))
        if path not in changes:
            continue
        removed, hits = changes.pop(path)
        page = directory / link.get("href")
        source = html.parse(str(page))
        rows = {int(link.get("name")[1:]): link.getparent().getparent()
                for link in source.xpath("//td[@class='line-number']/a")}
        for line in removed:
            _, count, code = rows[line][:3]
            count.set("class", "skipped-line")
            count.find("pre").text = "exempt"
            for region in code.xpath(".//span[@class='region red']"):
                region.drop_tag()
        source.write(str(page), method="html", encoding="utf-8")
        adjust_total(row[2], len(removed), hits)
        total += len(removed)
        hit += hits
    if changes:
        raise ValueError(f"Files missing from the LLVM coverage index: {list(changes)}")
    totals, = index.xpath("//tr[td/pre='Totals']")
    adjust_total(totals[2], total, hit)
    index.write(str(directory / "index.html"), method="html", encoding="utf-8")


def main(lcov, directory):
    changes = {}
    with lcov.open(encoding="utf-8") as records:
        filtered = "".join(filter_lcov(records, changes))
    if changes:
        filter_html(directory, changes)
        lcov.write_text(filtered, encoding="utf-8")


if __name__ == "__main__":
    main(*map(Path, sys.argv[1:]))
