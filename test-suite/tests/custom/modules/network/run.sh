set -eu
conjure-oxide -q solve -n all --output-format=json network.essence |
    jq -e 'map(.edges | length) == [5,5,5]' >/dev/null
echo 'Three optimal networks with five edges.'
