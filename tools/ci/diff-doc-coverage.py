"""Measure documentation on source-defined public items touched by the PR diff."""

import json
import os
import subprocess
import sys
from bisect import bisect_left
from difflib import SequenceMatcher
from pathlib import Path

from tree_sitter import Language, Parser
import tree_sitter_rust


def changed_items(source, lines, parser):
    """Return declaration positions, plus out-of-line module names relative to their parent."""
    source_lines = source.split(b"\n")
    positions = set()
    external_modules = {}

    def position(node):
        row, byte = node.start_point
        return (row + 1, len(source_lines[row][:byte].decode()) + 1)

    def touched(node, end=None):
        row, col = node.end_point
        last = end if end is not None else row + bool(col)
        i = bisect_left(lines, node.start_point.row + 1)
        return i < len(lines) and lines[i] <= last

    def members(container, owner):
        changed_attribute = False
        for node in container.named_children:
            if node.type in ("line_comment", "block_comment"):
                markers = {c.type for c in node.named_children}
                if "outer_doc_comment_marker" in markers:
                    changed_attribute |= touched(node)
                elif "inner_doc_comment_marker" in markers and touched(node):
                    positions.add(owner)
                continue
            if node.type == "inner_attribute_item":
                if touched(node):
                    positions.add(owner)
                continue
            if node.type == "attribute_item":
                changed_attribute |= touched(node)
                continue

            start = position(node)
            body = node.child_by_field_name("body")
            # Containers own their header. Changes to members belong to the members.
            container_body = body and body.type in (
                "declaration_list", "enum_variant_list", "field_declaration_list",
                "ordered_field_declaration_list",
            )
            if changed_attribute or touched(node, body.start_point.row + 1 if container_body else None):
                positions.add(start)
            if node.type == "mod_item" and body is None:
                external_modules[start] = (owner, node.child_by_field_name("name").text.decode())
            if container_body:
                members(body, start)
            changed_attribute = False

    # None identifies the module backed by the whole file (including the crate root).
    members(parser.parse(source).root_node, None)
    return positions, external_modules


def file_changes(before, after, parser):
    # A deletion can change a surviving item, e.g. removing its only doc comment.
    # Map its old declaration to HEAD only if the declaration line survives.
    old_lines, new_lines, surviving = [], [], {}
    diff = SequenceMatcher(None, before.splitlines(), after.splitlines(), autojunk=False)
    for op, old_start, old_end, new_start, new_end in diff.get_opcodes():
        old_rows = range(old_start + 1, old_end + 1)
        new_rows = range(new_start + 1, new_end + 1)
        if op == "equal":
            surviving.update(zip(old_rows, new_rows))
        else:
            old_lines.extend(old_rows)
            new_lines.extend(new_rows)
    positions, modules = changed_items(after, new_lines, parser)
    if old_lines:
        previous, _ = changed_items(before, old_lines, parser)
        if None in previous:
            positions.add(None)
        positions.update((surviving[row], col) for row, col in previous - {None} if row in surviving)
    return positions, {name for start, name in modules.items() if start in positions}


def changed_sources(base_ref):
    base = subprocess.check_output(["git", "merge-base", base_ref, "HEAD"], text=True).strip()
    listing = subprocess.check_output(["git", "diff", "--name-status", "-z", "--find-renames",
                                       "--diff-filter=AMRT", base, "HEAD", "--", "*.rs"])
    fields = iter(os.fsdecode(listing).split("\0")[:-1])
    parser = Parser(Language(tree_sitter_rust.language()))
    changes = {}
    for status in fields:
        old_path = next(fields)
        path = next(fields) if status.startswith("R") else old_path
        before = b"" if status == "A" else subprocess.check_output(["git", "show", f"{base}:{old_path}"])
        after = subprocess.check_output(["git", "show", f"HEAD:{path}"])
        if before == after:
            continue

        positions, declarations = file_changes(before, after, parser)
        if positions:
            changes[Path(path)] = positions, declarations
    return changes


def documented_counts(index, changes):
    covered = total = 0
    # Methods implementing a trait inherit the trait's documentation.
    inherited = {child for item in index.values() if (impl := item["inner"].get("impl"))
                 and impl["trait"] for child in impl["items"]}
    modules = {}
    for item in index.values():
        if item["crate_id"] == 0 and (module := item["inner"].get("module")) and item["span"]:
            for child in module["items"]:
                modules[child] = item

    def location(item):
        span = item["span"]
        parent = modules.get(item["id"])
        # RustDoc points out-of-line modules at their file rather than their mod declaration.
        module = item["inner"].get("module")
        if module and (module["is_crate"] or (parent and parent["span"]["filename"] != span["filename"])):
            return Path(span["filename"]), None
        return Path(span["filename"]), tuple(span["begin"])

    for item in index.values():
        span = item["span"]
        kind = next(iter(item["inner"]))
        if not span or item["crate_id"] != 0 or item["id"] in inherited:
            continue
        if kind in ("impl", "use", "extern_crate"):
            continue
        # RustDoc does not require documentation for positional tuple fields.
        if kind == "struct_field" and item["name"].isdigit() and item["docs"] is None:
            continue
        filename, start = location(item)
        positions, _ = changes.get(filename, ((), ()))
        changed = start in positions
        if start is None and item["id"] in modules:
            parent_file, owner = location(modules[item["id"]])
            _, declarations = changes.get(parent_file, ((), ()))
            changed |= (owner, item["name"]) in declarations
        if changed:
            total += 1
            covered += item["docs"] is not None
    return covered, total


def public_indexes():
    targets = Path(__file__).with_name("list-doc-coverage-targets.bash")
    packages = subprocess.check_output([targets], text=True).splitlines()
    args = [arg for package in packages for arg in ("-p", package.split("\t")[0])]
    command = ["cargo", "+nightly", "-Z", "unstable-options", "doc", "--lib", "--bins",
               "--no-deps", "--output-format=json", "--message-format=json", *args]
    output = subprocess.check_output(command, text=True)
    paths = set()
    for line in output.splitlines():
        message = json.loads(line)
        if message["reason"] == "compiler-artifact":
            for path in message["filenames"]:
                if path.endswith(".json"):
                    paths.add(Path(path))
    if not paths:
        raise RuntimeError("Cargo produced no RustDoc item indexes")
    for path in sorted(paths):
        yield json.loads(path.read_bytes())["index"]


def main(base_ref):
    changes = changed_sources(base_ref)
    covered = total = 0
    if changes:
        for index in public_indexes():
            hits, items = documented_counts(index, changes)
            covered += hits
            total += items
    print(json.dumps({"covered": covered, "total": total}))


if __name__ == "__main__":
    main(sys.argv[1])
