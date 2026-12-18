"""Exercise the RustDoc diff report with a real crate and a two-commit PR."""

import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path


report = Path(__file__).resolve().with_name("diff-doc-coverage.py")

with tempfile.TemporaryDirectory() as tmp:
    os.chdir(tmp)
    subprocess.run(["git", "init", "-q"], check=True)
    Path("Cargo.toml").write_text('[package]\nname="fixture"\nversion="0.1.0"\nedition="2024"\n')
    Path("src").mkdir()
    src = Path("src/lib.rs")
    src.write_text("""//! Crate docs.
/// Original docs.
pub fn existing() {}
fn private() {}
pub fn untouched() {}
""")

    def commit():
        subprocess.run(["git", "add", "Cargo.toml", "src"], check=True)
        subprocess.run(["git", "-c", "user.name=Test", "-c", "user.email=test@example.org",
                        "commit", "-qm", "fixture"], check=True)

    commit()
    src.write_text(src.read_text().replace("/// Original docs.\n", "")
                   .replace("fn private() {}", "fn private() { let _ = 1; }")
                   + "/// New docs.\npub fn added() {}\n")
    commit()
    for base, expected in [("HEAD^", {"covered": 1, "total": 2}), ("HEAD", {"covered": 0, "total": 0})]:
        counts = json.loads(subprocess.check_output([sys.executable, report, base]))
        assert counts == expected, (counts, expected)
