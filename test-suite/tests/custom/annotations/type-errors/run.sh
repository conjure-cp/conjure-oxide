set -eu
for model in type domain set alias variant axes constraint record-rank alias-rank; do
    if diagnostic=$(conjure-oxide -q pretty "$model.essence" 2>&1); then
        exit 1
    fi
    printf '%s\n' "$diagnostic" | grep -E 'Type error in|Expected: bool|Cannot test membership'
done
