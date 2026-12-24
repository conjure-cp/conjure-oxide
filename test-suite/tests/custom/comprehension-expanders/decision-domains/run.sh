set -eu
for strategy in native via-solver via-solver-ac; do
    check() {
        conjure-oxide -q --comprehension-expander="$strategy" solve --output-format=json -n all "$1.essence" |
            jq -se --argjson ks "$2" 'length == 1 and (.[0] | map(.k) | sort) == $ks' >/dev/null
    }
    check length '[3]'
    check sum '[3]'
    check empty '[0]'
    check sets '[2,3,4]'
done
