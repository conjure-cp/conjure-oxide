#!/usr/bin/env bash
# Export Minion input for one or more of the slow cases. No solver runs.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
cli=${CONJURE_OXIDE_BIN:-"$here/../../target/release/conjure-oxide"}
cases=(rws30 rws80 rws90 rws100 easy_01 medium_05 hard_01 hard_02 hard_03 i24 l35_1 l42_3 l42_6)
dry=false
if [[ ${1:-} == --dry-run ]]; then
    dry=true
    shift
fi
if [[ $# == 0 || ${1:-} == --help ]]; then
    echo "Usage: $0 [--dry-run] CASE [CASE ...] | all"
    echo "Cases: ${cases[*]}"
    exit 0
fi
if [[ $# == 1 && $1 == all ]]; then
    set -- "${cases[@]}"
fi
export RAYON_NUM_THREADS=${RAYON_NUM_THREADS:-4}
out=${TMPDIR:-/tmp}/slow-translations.XXXXXXXX
if [[ $dry == false ]]; then
    out=$(mktemp -d "$out")
    echo "Writing Minion files and statistics to $out"
fi
for name in "$@"; do
    case "$name" in
        rws30|rws80|rws90|rws100)
            model="$here/rotating-workforce-scheduling/rotating-workforce-scheduling.essence"
            case "$name" in
                rws30) file=rws-instance-e-30-s-9.param ;;
                rws80) file=rws-instance-e-80-s-1.param ;;
                rws90) file=rws-instance-e-90-s-2.param ;;
                rws100) file=rws-instance-e-100-s-2.param ;;
            esac
            param="$here/rotating-workforce-scheduling/$file" ;;
        easy_01|medium_05|hard_01|hard_02|hard_03)
            model="$here/nonogram/non.essence"
            param="$here/nonogram/$name.param" ;;
        i24|l35_1|l42_3|l42_6)
            model="$here/gcc-benchmark/roomsgcc.essence"
            param="$here/gcc-benchmark/instance-$name.param" ;;
        *) echo "Unknown case: $name" >&2; exit 2 ;;
    esac
    [[ -r "$model" && -r "$param" ]] || { echo "Missing input for $name" >&2; exit 1; }
    cmd=("$cli" --solver minion --save-solver-input-file "$out/$name.minion"
         solve --no-run-solver --stats "$out/$name.json" "$model" "$param")
    if [[ $dry == true ]]; then
        printf '%q ' "${cmd[@]}"
        printf '\n'
    else
        echo "$name"
        /usr/bin/time -p "${cmd[@]}" > /dev/null
    fi
done
