set -eu
for model in definitions arguments types category; do
    if diagnostic=$(conjure-oxide -q pretty "$model.essence" 2>&1); then
        echo "Unexpectedly accepted $model.essence" >&2
        exit 1
    fi
    printf '%s\n' "$diagnostic"
done
