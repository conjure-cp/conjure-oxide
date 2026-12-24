set -eu
for model in direct left right let ann dom annr quant empty guard matrix matrixalias matrixexpr mindices matrixlist findaux; do
    if diagnostic=$(conjure-oxide -q pretty "$model.essence" 2>&1); then
        exit 1
    fi
    case "$model" in
        matrix*|mindices) printf '%s\n' "$diagnostic" | grep -F 'Category error in matrix index domain' ;;
        *) printf '%s\n' "$diagnostic" | grep -F 'Category error in `where`' ;;
    esac
    case "$model" in
        findaux) printf '%s\n' "$diagnostic" | grep -Fq '`aux` has category decision' ;;
        *) printf '%s\n' "$diagnostic" | grep -Fq '`k` has category decision' ;;
    esac
done
