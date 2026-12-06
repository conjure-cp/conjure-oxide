set -eu
for model in function mset relation sequence; do
    if conjure-oxide -q --comprehension-expander=native solve "$model.essence"; then
        echo "Unexpectedly solved $model.essence" >&2
        exit 1
    fi
done

if diagnostic=$(conjure-oxide -q --comprehension-expander=native solve relation-arity.essence 2>&1); then
    echo "Unexpectedly solved relation-arity.essence" >&2
    exit 1
fi
case "$diagnostic" in
    'model invalid:'*) echo 'Rejected the ternary relation with a binary attribute.' ;;
    *) echo "$diagnostic" >&2; exit 1 ;;
esac
