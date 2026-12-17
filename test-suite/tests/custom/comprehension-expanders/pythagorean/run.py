"""Compare the guarded and unguarded Pythagorean triples from Figure 3 of
"Solver Aided Expansion of Loops to Avoid Generate and Test" (ModRef 2025).
"""

import os
import signal
import subprocess
from itertools import product
from pathlib import Path
from tempfile import TemporaryDirectory

deadline = 3
solver = os.environ.get("CONJURE_OXIDE") or "conjure-oxide"
completed = {"native": 0, "via-solver": 0, "via-solver-ac": 0}

with TemporaryDirectory() as work_dir:
    for expander, model, size in product(completed, ("guarded", "unguarded"), (50, 75, 100)):
        command = [
            solver, "solve", "--comprehension-expander", expander, "--no-run-solver",
            "--save-solver-input-file", Path(work_dir) / "output.minion",
            f"{model}.essence", f"n{size}.param",
        ]
        with subprocess.Popen(
            command, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, start_new_session=True
        ) as process:
            try:
                _, stderr = process.communicate(timeout=deadline)
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGKILL)
                continue
            if process.returncode:
                error = stderr.decode(errors="replace")
                raise SystemExit(f"{expander} failed for {model} at n={size}:\n{error}")
            completed[expander] += 1

if not completed["via-solver-ac"] > completed["via-solver"] >= completed["native"]:
    raise SystemExit(f"unexpected completion counts within {deadline}s: {completed}")

print(f"performance ordering holds: via-solver-ac > via-solver >= native ({deadline}s deadline)")
