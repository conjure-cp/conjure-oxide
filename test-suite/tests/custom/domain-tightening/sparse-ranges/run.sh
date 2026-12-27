#!/bin/sh
set -eu

python3 - <<'PY'
from pathlib import Path
import subprocess
import tempfile

# Intersect two long range lists in opposite orders. Check every resulting
# interval without recording a copy of the generated model in the snapshot.
n = 20000
left = ",".join(f"{10*i}..{10*i+3}" for i in reversed(range(n)))
right = ",".join(f"{10*i+2}..{10*i+7}" for i in range(n))
expected = ", ".join(f"{10*i+2}..{10*i+3}" for i in range(n))
with tempfile.TemporaryDirectory() as directory:
    model = Path(directory) / "input.essence"
    trace = Path(directory) / "trace.txt"
    model.write_text(f"find x : int({left})\nfind y : int({right})\nsuch that x = y\n")
    subprocess.run([
        "conjure-oxide", "--solver=z3", "solve", model,
        "--no-run-solver", "--rule-trace", trace,
    ], check=True, stdout=subprocess.DEVNULL)
    with trace.open() as stream:
        for name in ["x", "y"]:
            line = next(line for line in stream if line.startswith("find "))
            assert line.strip() == f"find {name}: int({expected})", (name, line[:120])
print(f"Both domains contain the expected {n} disjoint ranges.")
PY
