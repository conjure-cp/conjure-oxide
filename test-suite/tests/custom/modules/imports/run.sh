set -eu
conjure-oxide -q solve -n all --output-format=json application.essence |
    jq -e 'map([.a,.x,.y]) | sort == [[5,"red","red"],[6,"red","red"]]' >/dev/null
conjure-oxide -q solve -n all --output-format=json width.essence |
    jq -e 'map(.answer) == [true]' >/dev/null
for model in cycle distinct; do
    if output=$(conjure-oxide -q pretty "$model.essence" 2>&1); then exit 1; fi
    printf '%s\n' "$output" | grep -Eo 'Circular import|Cannot compare different types'
done
