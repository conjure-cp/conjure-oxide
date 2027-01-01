set -eu
for model in positive negative empty nary; do
    for rewriter in baseline optimised; do
        conjure-oxide -q --rewriter="$rewriter" test-solve "$model.essence"
    done
done

for rewriter in baseline optimised; do
    conjure-oxide -q --rewriter="$rewriter" solve compound.essence
done
