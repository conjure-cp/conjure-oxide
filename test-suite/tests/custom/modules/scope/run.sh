set -eu
conjure-oxide -q solve -n all --output-format=json valid.essence |
    jq -e '. == [{"k":3,"counts":[2,2,2],"r":{"SAT":{"x":3}}}]' >/dev/null
reject() {
    if output=$(conjure-oxide -q solve "$1.essence" 2>&1); then exit 1; fi
    printf '%s\n' "$output" | grep -Fq "$2"
}
reject recursive "Recursive application"
reject direct "Recursive application"
reject private "private module member"
reject private-call "private decision"
reject category "Category error"
reject invalid "invalid instance"
reject no-decisions "invalid instance"
reject unknown-field "Unknown field"
reject dominance "Dominance relations"
reject infinite "upper bound"
echo 'Checked scopes, filters and invalid instances.'
