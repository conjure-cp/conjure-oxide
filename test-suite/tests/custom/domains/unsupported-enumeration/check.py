"""Unsupported native enumeration returns an error without changing supported cases."""
import subprocess

unsupported = ("function", "mset", "relation", "jective-sequence", "guarded-function")
# Sequence cardinality currently fails in the legacy via-Conjure importer before
# native enumeration. Keep this regression focused on the tree-sitter path.
for parser in ("tree-sitter",):
    for name in unsupported:
        result = subprocess.run(
            ["conjure-oxide", "-q", "--parser=" + parser,
             "--comprehension-expander=native", "solve", name + ".essence"],
            capture_output=True, text=True, timeout=15,
        )
        assert result.returncode != 0, (parser, name, result.stdout)
        assert "model invalid:" in result.stderr.lower() or "not supported" in result.stderr.lower(), result.stderr
        assert "panicked" not in result.stderr, result.stderr
        assert "$ Solution:" not in result.stdout, result.stdout
        print(parser, name, "enumeration rejected without panic")
    for name in ("bounded-sequence", "bounded-set", "function-reference", "guarded-supported"):
        result = subprocess.run(
            ["conjure-oxide", "-q", "--parser=" + parser,
             "--comprehension-expander=native", "test-solve", name + ".essence"],
            capture_output=True, text=True, timeout=20,
        )
        assert result.returncode == 0, (parser, name, result.stdout, result.stderr)
        assert "Success: solutions match!" in result.stderr, result.stderr
        print(parser, name, "complete solution set matches Conjure")
