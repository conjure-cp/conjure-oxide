#!/bin/sh
set -eu

python3 - <<'PY'
from itertools import product
import json
import subprocess


def predicates(values):
    images = set(values)
    i = len(images) == len(values)
    s = images == {0, 1}
    return dict(i=i, s=s, b=i and s)


functions = []
for row in product([None, 0, 1], repeat=3):
    f = {str(k): v for k, v in enumerate(row) if v is not None}
    functions.append(dict(f=f, t=len(f) == 3, **predicates(f.values())))

sequences = [dict(x=list(x), a=list(x), **predicates(x))
             for n in range(3) for x in product([0, 1], repeat=n)]


def ordered(rows):
    return sorted(json.dumps(row, sort_keys=True) for row in rows)


for rw in ["baseline", "optimised"]:
    for model, expected in [("function", functions), ("sequence", sequences)]:
        result = subprocess.check_output([
            "conjure-oxide", "-q", "--solver=minion", "--rewriter=" + rw,
            "solve", "-n", "all", "--output-format=json", model + ".essence",
        ])
        assert ordered(json.loads(result)) == ordered(expected), (model, rw)
PY
echo "All mapping predicates agree."
