"""Check the line exemptions against the HTML and LCOV emitted by nightly LLVM."""

import os
from pathlib import Path
import subprocess
import sys
import tempfile

from lxml import html

filter_script = Path(__file__).resolve().with_name("bug-coverage.py")
source = '''#[macro_export]
macro_rules! bug { ($msg:expr) => { panic!("{}", $msg) } }
macro_rules! bug_assert { ($cond:expr) => { assert!($cond) } }
macro_rules! debug { ($msg:expr) => { println!("{}", $msg) } }
macro_rules! bug_assert_eq { ($a:expr, $b:expr) => { assert_eq!($a, $b) } }
macro_rules! register_representation { ($item:item) => { $item } }
register_representation!(
    fn up(n: usize) {
        match n {
            0 => bug!("nested"),
            _ => (),
        }
    }
);
fn check(n: usize) -> Result<(), ()> {
    up(n);
    Some(n)
        .unwrap_or_else(|| bug!("fallback"));
    bug_assert!(n > 0);
    if n == 2 {
        crate::bug!(
            n
        );
    }
    match n {
        3 => bug!("arm"),
        7 if n > 0 => bug!("guarded"),
        _ => (),
    }
    if n == 4 {
        debug!("ordinary logging");
        debug_assert!(n == 4);
        bug_assert_eq!(n, 4);
        panic!("bug!"); // bug_assert!(false)
    }
    if n == 5 { bug!("shared line") }
    if n == 6 {
        return Err(());
    }
    Ok(())
}
fn main() { check(1).unwrap() }
'''


def run(*args):
    return subprocess.check_output(args, text=True)


with tempfile.TemporaryDirectory() as tmp:
    os.chdir(tmp)
    Path("sample.rs").write_text(source)
    tools = Path(run("rustc", "+nightly", "--print", "target-libdir").strip()).parent / "bin"
    run("rustc", "+nightly", "-Cinstrument-coverage", "-Zcoverage-options=branch", "sample.rs")
    subprocess.run(["./sample"], env={**os.environ, "LLVM_PROFILE_FILE": "sample.profraw"}, check=True)
    run(tools / "llvm-profdata", "merge", "-sparse", "sample.profraw", "-o", "sample.profdata")
    flags = ["sample", "-instr-profile=sample.profdata"]
    run(tools / "llvm-cov", "show", *flags, "-format=html", "-output-dir=html", "-show-branches=count")
    raw = run(tools / "llvm-cov", "export", *flags, "-format=lcov")
    Path("lcov.info").write_text(raw)
    run(sys.executable, filter_script, "lcov.info", "html")
    filtered = Path("lcov.info").read_text().splitlines()

    exempt_code = {
        'bug_assert!(n > 0);', 'crate::bug!(', 'n', ');', '3 => bug!("arm"),',
        '0 => bug!("nested"),', '.unwrap_or_else(|| bug!("fallback"));',
    }
    excluded = {i for i, line in enumerate(source.splitlines(), 1) if line.strip() in exempt_code}
    counts = {}
    for record in raw.splitlines():
        if record.startswith("DA:"):
            line, count = map(int, record[3:].split(","))
            counts[line] = count
            assert (record in filtered) == (line not in excluded), record

    removed = counts.keys() & excluded
    assert len(removed) >= 5
    assert [r for r in raw.splitlines() if r.startswith("BR")] == [
        r for r in filtered if r.startswith("BR")
    ]
    totals = {r[:2]: int(r[3:]) for r in raw.splitlines() if r.startswith(("LH:", "LF:"))}
    total = totals["LF"] - len(removed)
    hit = totals["LH"] - sum(counts[i] > 0 for i in removed)
    assert f"LF:{total}" in filtered and f"LH:{hit}" in filtered

    index = html.parse("html/index.html")
    cells = index.xpath("//tr[td/pre/a or td/pre='Totals']/td[3]/pre")
    assert len(cells) == 2
    assert all(cell.text.endswith(f"({hit}/{total})") for cell in cells)
    page = html.parse(str(next(Path("html").rglob("sample.rs.html"))))
    exempt = page.xpath("//tr[td[2]/pre='exempt']/td[1]/a/pre/text()")
    assert set(map(int, exempt)) == removed
