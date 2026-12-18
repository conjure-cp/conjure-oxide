#!/usr/bin/env bash
#
# Calculates RustDoc coverage, pretty printing the resulting tables as GitHub
# Flavoured Markdown for consumption by GitHub Actions.
#
# Author: niklasdewally
# Date: 2024/12/04

set -euo pipefail

SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
report_tmp=$(mktemp -d)
trap 'rm -rf "$report_tmp"' EXIT

while IFS=$'\t' read -r crate flag1 flag2; do
  flags=()
  if [[ -n "${flag1:-}" ]]; then
    flags+=("${flag1}")
  fi
  if [[ -n "${flag2:-}" ]]; then
    flags+=("${flag2}")
  fi

  # Cargo supplies an output directory to rustdoc, so current nightlies write
  # coverage JSON to files instead of stdout. Discover those files through
  # Cargo's machine-readable artifact messages.
  RUSTDOCFLAGS='-Z unstable-options --coverage' \
    cargo +nightly -Z unstable-options doc \
      --output-format=json \
      --message-format=json \
      -p "${crate}" "${flags[@]}" --no-deps | \
    jq -Rr '
      fromjson?
      | select(.reason == "compiler-artifact")
      | .filenames[]?
      | select(endswith(".json"))
    ' > "$report_tmp/paths"

  coverage_files=()
  while IFS= read -r coverage_file; do
    coverage_files+=("${coverage_file}")
  done < "$report_tmp/paths"

  if [[ ${#coverage_files[@]} -eq 0 ]]; then
    echo "No RustDoc coverage files generated for ${crate}" >&2
    exit 1
  fi

  jq -s '
    [.[] | to_entries[]] | group_by(.key) | map({
      file: .[0].key,
      docs: (map(.value.with_docs) | add),
      total: (map(.value.total) | add)
    })
  ' "${coverage_files[@]}" > "$report_tmp/counts"

  jq -r --arg crate "$crate" '
    (map(.docs) | add // 0) as $docs | (map(.total) | add // 0) as $total
    | (if $total > 0 then (100 * $docs / $total | round) else 0 end) as $pct
    | "**\($crate):** \($pct)% documented -- \($docs)/\($total)"
  ' "$report_tmp/counts"
  if [[ ${1:-} == --summary-only ]]; then continue; fi

  {
    echo ""
    echo "## RustDoc coverage for \`$crate\`"
    echo ""
    jq -r '
      map(.pct = (if .total > 0 then (100 * .docs / .total | round) else 0 end))
      | sort_by(.pct, .file)
      | ["File", "Percentage Documented"], (.[] | [
          .file,
          "\(if .pct < 90 then "❌" else "✅" end) \(.pct)% *(\(.docs)/\(.total))*"
        ]) | @csv
    ' "$report_tmp/counts" | pandoc -f csv -t gfm | sed 's/\\`/`/g; s/\\\*/\*/g'
  } >> "$report_tmp/details"
done < <(bash "${SCRIPT_DIR}/list-doc-coverage-targets.bash")

if [[ -f "$report_tmp/details" ]]; then cat "$report_tmp/details"; fi
