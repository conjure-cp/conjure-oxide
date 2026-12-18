set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    solve application.essence | jq -e 'sort_by(.f.B) == [
        {f:{A:"B",B:"A"}},{f:{A:"B",B:"B"}}
    ]' >/dev/null
    solve outs.essence | jq -e '. == [{
        x:"Zulu", s:["Alpha"], f:{Zulu:"Alpha", Alpha:"Zulu"}, m:{Zulu:"Alpha",Alpha:"Zulu"}
    }]' >/dev/null
    solve enumjson.essence input.json | jq -e '. == [{x:"Zulu",y:"Alpha",z:"Zulu"}]' >/dev/null
    solve enumjson.essence keys.json | jq -e '. == [{x:"Zulu",y:"Alpha",z:"Zulu"}]' >/dev/null
    if error=$(solve enumjson.essence invalid-key.json 2>&1); then exit 1; fi
    echo "$error" | grep -q 'Cat'
    solve mappings.essence mappings.json | jq -e 'sort_by(.x) == [
        {x:"Blue",y:"Square"},{x:"Green",y:"Diamond"},{x:"Red",y:"Circle"}
    ]' >/dev/null
    solve costs.essence costs.json | jq -e '. == [{x:"Red"}]' >/dev/null
    solve restricted-output.essence | jq -e '. == [{m:{Zulu:2,Alpha:1}}]' >/dev/null
    for input in costs.json restricted.json; do
        solve restricted.essence "$input" | jq -e 'sort_by(.x) == [
            {x:"Blue",y:5},{x:"Green",y:0},{x:"Red",y:3}
        ]' >/dev/null
    done
    solve nested.essence nested.json | jq -e '. == [{x:"Zulu"}]' >/dev/null
    solve dynamic.essence dynamic.json | jq -e '. == [{x:"Alpha"}]' >/dev/null
    for bad in foreign.json number.json excluded.json; do
        if error=$(solve invalid.essence "$bad" 2>&1); then exit 1; fi
        echo "$error" | grep -q 'Colour'
    done
    if error=$(solve enumjson.essence short.json 2>&1); then exit 1; fi
    echo "$error" | grep -q 'matrix'
done
echo "All assignments agree."
