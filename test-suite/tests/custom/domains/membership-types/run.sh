set -eu
for model in bad wrong element; do
    if diagnostic=$(conjure-oxide -q pretty "$model.essence" 2>&1); then
        exit 1
    fi
    printf '%s\n' "$diagnostic" | grep -F "Cannot test membership"
done
