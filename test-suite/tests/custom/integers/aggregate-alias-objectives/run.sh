set -eu
for solver in minion sat; do
    for model in sum product comprehension direct parameter constant-min constant-max; do
        echo "$solver $model"
        set -- "$model.essence"
        if [ "$model" = parameter ]; then
            set -- "$@" weight.param
        fi
        conjure-oxide --parser=tree-sitter --solver="$solver" --solver-timeout=5s solve "$@"
    done
done
