set -eu
for rewriter in baseline optimised; do
    actual=$(conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all input.essence |
        awk '/^letting a / {a=$4} /^letting b / {b=$4} /^letting x / {print $4,a,b}' |
        sort)
    test "$actual" = "A true false
B false false
C false true"
done
echo "All assignments agree."
