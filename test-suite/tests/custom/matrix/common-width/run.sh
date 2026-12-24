set -eu
reject() {
    if error=$(conjure-oxide -q solve "$@" 2>&1); then
        echo "Accepted $1"
        exit 1
    fi
    echo "$error" | grep -q 'matrix rows'
    echo "$error" | grep -q 'nested sequences'
}
for model in bounds guards columns filter tied tied-filter outer distinct; do
    reject "$model.essence"
done
for model in parameter parameter-filter; do
    reject "$model.essence" ragged.param
    conjure-oxide -q solve "$model.essence" uniform.param -n all --output-format=json |
        jq -se '. == [[{t:36}]]' >/dev/null
done
