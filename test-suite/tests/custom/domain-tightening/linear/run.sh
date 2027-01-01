#!/bin/sh
set -eu

python3 - <<'PY'
from itertools import product
import json
from pathlib import Path
import subprocess
import tempfile

with tempfile.TemporaryDirectory() as directory:
    param = Path(directory) / "input.param"
    for factor, offset in product([-3, -2, -1, 1, 2, 3], [-2, 0, 1]):
        param.write_text(f"letting factor be {factor}\nletting offset be {offset}\n")
        # Each possible x has at most one integer preimage.
        expected = [(x, (x - offset) // factor) for x in range(-5, 8)
                    if x != 2 and (x - offset) % factor == 0]
        output = subprocess.check_output([
            "conjure-oxide", "solve", "input.essence", param,
            "--number-of-solutions=all", "--output-format=json",
        ])
        actual = sorted((row["x"], row["y"]) for row in json.loads(output))
        assert actual == expected, (factor, offset, actual, expected)
print("All 18 linear models preserve exactly the expected solutions.")
PY
