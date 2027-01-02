#!/usr/bin/env bash
#
# ./tools/run.sh
#
# Interactive launcher for common conjure-oxide cargo and make commands.
# Saves the last selections under $XDG_STATE_HOME/conjure-oxide/run-sh.state
# (outside the repository) and prints the exact command before running it.

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$REPO_ROOT" || exit 1

STATE_DIR="${XDG_STATE_HOME:-$HOME/.local/state}/conjure-oxide"
STATE_FILE="$STATE_DIR/run-sh.state"
TRACE_DIR="target/run-traces"

# Option lists (space-separated). Index 0 is the default unless overridden below.
OPTS_action="solve test-solve pretty lsp test test-accept check build test-suite"
OPTS_profile="debug release"
OPTS_build_profile="both debug release"
OPTS_features="default z3-bundled no-default"
OPTS_locked="yes no"
OPTS_suite="auto all exhaustive custom roundtrip"
OPTS_accept="no yes with-max-times"
OPTS_nocapture="no yes"
OPTS_egg="no yes"
OPTS_solver="minion sat:cadical sat:batsat z3"
OPTS_rewriter="optimised baseline baseline+prefilter baseline+worklist"
OPTS_heuristic="compact first random interactive"
OPTS_channelling="no yes uniform"
OPTS_verbosity="warn -v -vv -vvv quiet"
OPTS_run_solver="yes no"
OPTS_solutions="1 all"
OPTS_solve_format="essence json"
OPTS_pretty_format="essence ast-json expression-domains"
OPTS_trace="off rules attempts aggregates stats"
OPTS_max_time="default 0 5 30 60"
OPTS_timeout="off 10 30 60"

# Current selections.
sel_action=0
sel_profile=0
sel_build_profile=0
sel_features=0
sel_locked=0
sel_solver=0
sel_rewriter=0
sel_heuristic=0
sel_channelling=0
sel_verbosity=0
sel_run_solver=0
sel_solutions=0
sel_solve_format=0
sel_pretty_format=0
sel_trace=0
sel_max_time=0
sel_timeout=0
sel_suite=0
sel_accept=0
sel_nocapture=0
sel_egg=0

# Free-text inputs.
val_model=""
val_param=""
val_filter=""
val_extra=""
val_cargo=""

row=0
visible_keys=()
status_msg=""
print_only=0
need_trace_dir=0
run_cmd=()

usage() {
  cat <<'EOF'
Usage: ./tools/run.sh [OPTIONS]

Interactive launcher for common conjure-oxide cargo and make commands.

Options:
  --print    Print the last saved command and exit without opening the menu.
  --help     Show this help text.

Controls inside the menu:
  up/down or j/k       Move between rows (arrows only on text rows)
  left/right or h/l    Change the selected option
  Enter                Save choices, print command, and run it
  p                    Save choices, print command, and exit
  r                    Reset choices to defaults
  Ctrl+U               Clear the current text row
  q or Ctrl+C          Quit without running (use Ctrl+C on text rows)
EOF
}

if [[ $# -gt 0 ]]; then
  case "$1" in
    --help)
      usage
      exit 0
      ;;
    --print)
      print_only=1
      ;;
    *)
      printf 'Unknown option: %s\n' "$1" >&2
      usage >&2
      exit 2
      ;;
  esac
fi

get_opts() {
  local key="$1"
  local var="OPTS_${key}"
  printf '%s' "${!var}"
}

get_sel() {
  local key="$1"
  local var="sel_${key}"
  printf '%s' "${!var}"
}

set_sel() {
  local key="$1"
  local val="$2"
  local opts=()
  read -r -a opts <<< "$(get_opts "$key")"
  if [[ "$val" =~ ^[0-9]+$ ]] && (( val < ${#opts[@]} )); then
    printf -v "sel_${key}" '%s' "$val"
  fi
}

choice() {
  local key="$1"
  local opts=()
  local idx
  read -r -a opts <<< "$(get_opts "$key")"
  idx="$(get_sel "$key")"
  printf '%s' "${opts[$idx]}"
}

is_text_key() {
  case "$1" in
    model|param|filter|extra|cargo) return 0 ;;
    *) return 1 ;;
  esac
}

is_path_key() {
  case "$1" in
    model|param) return 0 ;;
    filter) [[ "$(choice action)" == "test-suite" ]] && return 0 ;;
  esac
  return 1
}

complete_path() {
  local key="$1"
  local raw expanded="" prefix_display="" base_dir="" dir_only=0
  local m common item shown="" count=0 extra=0
  local -a matches=() labels=()

  raw="$(get_text "$key")"
  [[ "$key" == "filter" ]] && dir_only=1

  if [[ "$raw" == "~/"* ]]; then
    expanded="${HOME}/${raw#\~/}"
    prefix_display="~/"
  else
    expanded="$raw"
  fi

  # On test-suite filter, prefer test-suite/tests/ unless the user explicitly
  # started a repo-root, relative, or absolute path (e.g. "test-suite/...").
  if [[ "$key" == "filter" ]] && [[ -d test-suite/tests ]]; then
    case "$expanded" in
      test-suite/*|./*|/*) ;;
      *) base_dir="test-suite/tests/" ;;
    esac
  fi

  local lookup="${base_dir}${expanded}"
  local kind="-f"
  (( dir_only )) && kind="-d"

  while IFS= read -r m; do
    if [[ -n "$base_dir" ]]; then
      m="${m#"$base_dir"}"
    fi
    if [[ -n "$prefix_display" ]]; then
      m="${prefix_display}${m#"$HOME"/}"
    fi
    if [[ -d "${base_dir}${m/#\~\//$HOME/}" ]]; then
      [[ "$m" != */ ]] && m+="/"
    fi
    matches+=("$m")
  done < <(LC_ALL=C compgen "$kind" -- "$lookup" 2>/dev/null | LC_ALL=C sort)

  count="${#matches[@]}"
  if (( count == 0 )); then
    status_msg="No matches."
    return 0
  fi

  if (( count == 1 )); then
    set_text "$key" "${matches[0]}"
    status_msg=""
    return 0
  fi

  # Compute longest common prefix across matches.
  common="${matches[0]}"
  local i
  for item in "${matches[@]:1}"; do
    while [[ -n "$common" ]] && [[ "$item" != "$common"* ]]; do
      common="${common%?}"
    done
    [[ -z "$common" ]] && break
  done

  if (( ${#common} > ${#raw} )); then
    set_text "$key" "$common"
    status_msg=""
    return 0
  fi

  for item in "${matches[@]}"; do
    if (( ${#labels[@]} < 8 )); then
      local trimmed="${item%/}"
      local leaf="${trimmed##*/}"
      [[ "$item" == */ ]] && leaf+="/"
      labels+=("$leaf")
    else
      extra=$(( extra + 1 ))
    fi
  done
  shown="${labels[*]}"
  if (( extra > 0 )); then
    status_msg="Matches: $shown (+$extra)"
  else
    status_msg="Matches: $shown"
  fi
}

get_text() {
  local var="val_${1}"
  printf '%s' "${!var}"
}

set_text() {
  printf -v "val_${1}" '%s' "$2"
}

load_state() {
  local line key value
  [[ -f "$STATE_FILE" ]] || return 0
  while IFS= read -r line || [[ -n "$line" ]]; do
    [[ "$line" == *=* ]] || continue
    key="${line%%=*}"
    value="${line#*=}"
    case "$key" in
      action|profile|build_profile|features|locked|solver|rewriter|heuristic|channelling|verbosity|run_solver|solutions|solve_format|pretty_format|trace|max_time|timeout|suite|accept|nocapture|egg)
        set_sel "$key" "$value"
        ;;
      model|param|filter|extra|cargo)
        set_text "$key" "$value"
        ;;
    esac
  done < "$STATE_FILE"
}

save_state() {
  mkdir -p "$STATE_DIR" || return 0
  cat > "$STATE_FILE" <<EOF
action=$sel_action
profile=$sel_profile
build_profile=$sel_build_profile
features=$sel_features
locked=$sel_locked
solver=$sel_solver
rewriter=$sel_rewriter
heuristic=$sel_heuristic
channelling=$sel_channelling
verbosity=$sel_verbosity
run_solver=$sel_run_solver
solutions=$sel_solutions
solve_format=$sel_solve_format
pretty_format=$sel_pretty_format
trace=$sel_trace
max_time=$sel_max_time
timeout=$sel_timeout
suite=$sel_suite
accept=$sel_accept
nocapture=$sel_nocapture
egg=$sel_egg
model=$val_model
param=$val_param
filter=$val_filter
extra=$val_extra
cargo=$val_cargo
EOF
}

reset_defaults() {
  sel_action=0
  sel_profile=0
  sel_build_profile=0
  sel_features=0
  sel_locked=0
  sel_solver=0
  sel_rewriter=0
  sel_heuristic=0
  sel_channelling=0
  sel_verbosity=0
  sel_run_solver=0
  sel_solutions=0
  sel_solve_format=0
  sel_pretty_format=0
  sel_trace=0
  sel_max_time=0
  sel_timeout=0
  sel_suite=0
  sel_accept=0
  sel_nocapture=0
  sel_egg=0
  val_model=""
  val_param=""
  val_filter=""
  val_extra=""
  val_cargo=""
  row=0
  status_msg="Reset choices to defaults."
}

has_test_suite_egg_feature() {
  [[ -f test-suite/Cargo.toml ]] && grep -q '^egg[[:space:]]*=' test-suite/Cargo.toml
}

normalise_suite_filter() {
  local raw="$1"
  local clean="$raw"
  local detected=""
  local normalised=""

  while [[ "$clean" == ./* ]]; do clean="${clean#./}"; done
  clean="${clean#test-suite/}"
  while [[ "$clean" == */ ]]; do clean="${clean%/}"; done

  case "$clean" in
    tests/exhaustive|tests/exhaustive/*|exhaustive|exhaustive/*|tests_exhaustive*)
      detected="exhaustive_tests"
      ;;
    tests/custom|tests/custom/*|custom|custom/*|tests_custom*)
      detected="custom_tests"
      ;;
    tests/roundtrip|tests/roundtrip/*|roundtrip|roundtrip/*|tests_roundtrip*)
      detected="roundtrip_tests"
      ;;
  esac

  normalised="${clean//\//_}"
  normalised="${normalised//-/_}"
  SUITE_DETECTED_TARGET="$detected"
  SUITE_NORMALISED_FILTER="$normalised"
}

normalise_choices() {
  local action features solver
  action="$(choice action)"
  features="$(choice features)"
  solver="$(choice solver)"

  # no-default builds only sat-batsat, so cadical and z3 are unavailable.
  if [[ "$features" == "no-default" ]] && [[ "$solver" == "sat:cadical" || "$solver" == "z3" ]]; then
    sel_solver=2
    status_msg="Switched solver to sat:batsat (only backend enabled with no-default)."
  fi

  if [[ "$action" == "lsp" && "$features" == "no-default" ]]; then
    sel_features=0
    status_msg="Switched features to default (lsp requires the lsp feature)."
  fi

  if [[ "$action" == "test-suite" && "$features" == "no-default" ]]; then
    sel_features=0
    status_msg="Switched features to default (test-suite does not define sat-batsat)."
  fi
}

compute_visible_keys() {
  local action
  action="$(choice action)"
  case "$action" in
    solve)
      visible_keys=(action profile features locked solver rewriter heuristic channelling verbosity run_solver solutions solve_format trace model param extra cargo)
      ;;
    test-solve)
      visible_keys=(action profile features locked solver rewriter heuristic channelling verbosity trace model param extra cargo)
      ;;
    pretty)
      visible_keys=(action profile features locked verbosity pretty_format model extra cargo)
      ;;
    lsp)
      visible_keys=(action profile features locked extra cargo)
      ;;
    test-suite)
      visible_keys=(action suite profile features locked)
      has_test_suite_egg_feature && visible_keys+=(egg)
      visible_keys+=(accept nocapture filter cargo extra)
      ;;
    test|test-accept)
      visible_keys=(action features locked max_time timeout filter cargo extra)
      ;;
    check)
      visible_keys=(action features locked cargo)
      ;;
    build)
      visible_keys=(action build_profile features locked cargo)
      ;;
  esac
  if (( row >= ${#visible_keys[@]} )); then
    row=$(( ${#visible_keys[@]} - 1 ))
  fi
}

build_command() {
  local action profile build_profile features locked solver rewriter heuristic
  local channelling verbosity trace max_time timeout make_features
  local -a cargo_extra=()
  local -a extra_args=()

  run_cmd=()
  need_trace_dir=0

  action="$(choice action)"
  profile="$(choice profile)"
  build_profile="$(choice build_profile)"
  features="$(choice features)"
  locked="$(choice locked)"
  solver="$(choice solver)"
  rewriter="$(choice rewriter)"
  heuristic="$(choice heuristic)"
  channelling="$(choice channelling)"
  verbosity="$(choice verbosity)"
  trace="$(choice trace)"
  max_time="$(choice max_time)"
  timeout="$(choice timeout)"

  if [[ -n "$val_cargo" ]]; then
    set -f
    read -r -a cargo_extra <<< "$val_cargo"
    set +f
  fi
  if [[ -n "$val_extra" ]]; then
    set -f
    read -r -a extra_args <<< "$val_extra"
    set +f
  fi

  case "$features" in
    default) make_features="" ;;
    z3-bundled) make_features="--features z3-bundled" ;;
    no-default) make_features="--no-default-features --features sat-batsat" ;;
  esac

  local combined_features="$make_features"
  if (( ${#cargo_extra[@]} > 0 )); then
    combined_features="${combined_features}${combined_features:+ }${cargo_extra[*]}"
  fi

  case "$action" in
    test-suite)
      local suite_choice target accept_choice
      suite_choice="$(choice suite)"
      accept_choice="$(choice accept)"
      SUITE_DETECTED_TARGET=""
      SUITE_NORMALISED_FILTER=""
      [[ -n "$val_filter" ]] && normalise_suite_filter "$val_filter"

      case "$suite_choice" in
        auto) target="$SUITE_DETECTED_TARGET" ;;
        all) target="" ;;
        exhaustive|custom|roundtrip) target="${suite_choice}_tests" ;;
      esac

      case "$accept_choice" in
        yes) run_cmd+=(env ACCEPT=true) ;;
        with-max-times) run_cmd+=(env ACCEPT=with-max-times) ;;
      esac

      run_cmd+=(cargo test -p test-suite)
      [[ "$locked" == "yes" ]] && run_cmd+=(--locked)
      [[ "$profile" == "release" ]] && run_cmd+=(--release)
      [[ "$features" == "z3-bundled" ]] && run_cmd+=(--features z3-bundled)
      if has_test_suite_egg_feature && [[ "$(choice egg)" == "yes" ]]; then
        run_cmd+=(--features egg)
      fi
      if (( ${#cargo_extra[@]} > 0 )); then
        run_cmd+=("${cargo_extra[@]}")
      fi
      [[ -n "$target" ]] && run_cmd+=(--test "$target")
      [[ -n "$SUITE_NORMALISED_FILTER" ]] && run_cmd+=("$SUITE_NORMALISED_FILTER")
      if [[ "$(choice nocapture)" == "yes" ]] || (( ${#extra_args[@]} > 0 )); then
        run_cmd+=(--)
        [[ "$(choice nocapture)" == "yes" ]] && run_cmd+=(--nocapture)
        if (( ${#extra_args[@]} > 0 )); then
          run_cmd+=("${extra_args[@]}")
        fi
      fi
      return 0
      ;;
    test|test-accept)
      run_cmd=(make "$action")
      [[ "$locked" == "no" ]] && run_cmd+=(CARGO_LOCKED=)
      [[ -n "$combined_features" ]] && run_cmd+=("CARGO_FEATURES=$combined_features")
      [[ "$max_time" != "default" ]] && run_cmd+=("MAX_EXPECTED_TIME=$max_time")
      [[ "$timeout" != "off" ]] && run_cmd+=("TEST_CASE_TIMEOUT=$timeout")
      [[ -n "$val_filter" ]] && run_cmd+=("TEST_ARGS=$val_filter")
      if (( ${#extra_args[@]} > 0 )); then
        run_cmd+=("${extra_args[@]}")
      fi
      return 0
      ;;
    check)
      run_cmd=(make check)
      [[ "$locked" == "no" ]] && run_cmd+=(CARGO_LOCKED=)
      [[ -n "$combined_features" ]] && run_cmd+=("CARGO_FEATURES=$combined_features")
      return 0
      ;;
    build)
      case "$build_profile" in
        both) run_cmd=(make build) ;;
        debug) run_cmd=(make build-debug) ;;
        release) run_cmd=(make build-release) ;;
      esac
      [[ "$locked" == "no" ]] && run_cmd+=(CARGO_LOCKED=)
      [[ -n "$combined_features" ]] && run_cmd+=("CARGO_FEATURES=$combined_features")
      return 0
      ;;
  esac

  run_cmd=(cargo run)
  [[ "$locked" == "yes" ]] && run_cmd+=(--locked)
  [[ "$profile" == "release" ]] && run_cmd+=(--release)
  case "$features" in
    z3-bundled) run_cmd+=(--features z3-bundled) ;;
    no-default) run_cmd+=(--no-default-features --features sat-batsat) ;;
  esac
  if (( ${#cargo_extra[@]} > 0 )); then
    run_cmd+=("${cargo_extra[@]}")
  fi
  run_cmd+=(--)

  case "$action" in
    lsp)
      run_cmd+=(server-lsp)
      if (( ${#extra_args[@]} > 0 )); then
        run_cmd+=("${extra_args[@]}")
      fi
      return 0
      ;;
    pretty)
      run_cmd+=(pretty)
      case "$verbosity" in
        -v|-vv|-vvv) run_cmd+=("$verbosity") ;;
        quiet) run_cmd+=(-q) ;;
      esac
      [[ "$(choice pretty_format)" != "essence" ]] && run_cmd+=(--output-format "$(choice pretty_format)")
      if (( ${#extra_args[@]} > 0 )); then
        run_cmd+=("${extra_args[@]}")
      fi
      run_cmd+=("${val_model:-<model.essence>}")
      return 0
      ;;
    solve|test-solve)
      run_cmd+=("$action")
      case "$solver" in
        minion) ;;
        sat:cadical) run_cmd+=(--solver sat --sat-backend cadical) ;;
        sat:batsat) run_cmd+=(--solver sat --sat-backend batsat) ;;
        z3) run_cmd+=(--solver z3) ;;
      esac
      [[ "$rewriter" != "optimised" ]] && run_cmd+=(--rewriter "$rewriter")
      case "$heuristic" in
        first) run_cmd+=(-h f) ;;
        random) run_cmd+=(-h r) ;;
        interactive) run_cmd+=(-h i) ;;
      esac
      [[ "$channelling" != "no" ]] && run_cmd+=(--channelling "$channelling")
      case "$verbosity" in
        -v|-vv|-vvv) run_cmd+=("$verbosity") ;;
        quiet) run_cmd+=(-q) ;;
      esac
      case "$trace" in
        rules)
          need_trace_dir=1
          run_cmd+=(--rule-trace "$TRACE_DIR/rule-trace.txt")
          ;;
        attempts)
          need_trace_dir=1
          run_cmd+=(--rule-attempt-trace "$TRACE_DIR/rule-attempt-trace.csv")
          ;;
        aggregates)
          need_trace_dir=1
          run_cmd+=(--rule-trace-aggregates "$TRACE_DIR/rule-trace-aggregates.txt")
          ;;
        stats)
          if [[ "$action" == "solve" ]]; then
            need_trace_dir=1
            run_cmd+=(--stats "$TRACE_DIR/stats.toml")
          fi
          ;;
      esac
      if [[ "$action" == "solve" ]]; then
        [[ "$(choice run_solver)" == "no" ]] && run_cmd+=(--no-run-solver)
        [[ "$(choice solutions)" == "all" ]] && run_cmd+=(-n all)
        [[ "$(choice solve_format)" != "essence" ]] && run_cmd+=(--output-format "$(choice solve_format)")
      fi
      if (( ${#extra_args[@]} > 0 )); then
        run_cmd+=("${extra_args[@]}")
      fi
      run_cmd+=("${val_model:-<model.essence>}")
      [[ -n "$val_param" ]] && run_cmd+=("$val_param")
      ;;
  esac
}

format_command() {
  local out="" part
  for part in "${run_cmd[@]}"; do
    out+="$(printf '%q' "$part") "
  done
  printf '%s' "${out% }"
}

label_for() {
  case "$1" in
    action) echo "Action" ;;
    profile) echo "Profile" ;;
    build_profile) echo "Profile" ;;
    features) echo "Features" ;;
    locked) echo "Locked" ;;
    solver) echo "Solver" ;;
    rewriter) echo "Rewriter" ;;
    heuristic) echo "Heuristic" ;;
    channelling) echo "Channel" ;;
    verbosity) echo "Verbosity" ;;
    run_solver) echo "Run solver" ;;
    solutions) echo "Solutions" ;;
    solve_format) echo "Format" ;;
    pretty_format) echo "Format" ;;
    trace) echo "Trace" ;;
    max_time) echo "Max time" ;;
    timeout) echo "Timeout" ;;
    suite) echo "Suite" ;;
    accept) echo "Accept" ;;
    nocapture) echo "Nocapture" ;;
    egg) echo "Egg" ;;
    model) echo "Model" ;;
    param) echo "Param" ;;
    filter) echo "Filter" ;;
    extra) echo "Extra args" ;;
    cargo) echo "Cargo args" ;;
  esac
}

describe() {
  local key="$1"
  case "$key" in
    action) echo "Command to run. Uses make targets for tests, checks, and builds." ;;
    profile|build_profile) echo "Debug compiles faster; release runs much faster on larger models." ;;
    features) echo "default matches Cargo.toml; z3-bundled builds Z3; no-default keeps only sat-batsat." ;;
    locked) echo "Pass --locked so Cargo uses Cargo.lock without updating dependencies." ;;
    solver) echo "Backend solver (note: Z3 and CaDiCaL require default or z3-bundled features)." ;;
    rewriter) echo "Rewriter variant passed to --rewriter." ;;
    heuristic) echo "Modelling choice heuristic (-h): compact, first, random, or interactive." ;;
    channelling) echo "Whether a declaration may use multiple channelled representations." ;;
    verbosity) echo "stderr log level (-v stages, -vv applications, -vvv attempts, -q off)." ;;
    run_solver) echo "Set to no to pass --no-run-solver and print only the rewritten model." ;;
    solutions) echo "Return 1 solution or all solutions (-n all)." ;;
    solve_format) echo "Output format for solve solutions." ;;
    pretty_format) echo "Output format for pretty printing." ;;
    trace) echo "Write trace/stats output under $TRACE_DIR/ (stats applies to solve only)." ;;
    max_time) echo "MAX_EXPECTED_TIME for test runs (0 disables the filter)." ;;
    timeout) echo "TEST_CASE_TIMEOUT in seconds for exhaustive tests." ;;
    suite) echo "Integration test target (auto infers from Filter prefix; all searches all three)." ;;
    accept) echo "Set ACCEPT=true or ACCEPT=with-max-times to update expected outputs/timings." ;;
    nocapture) echo "Pass -- --nocapture to show stdout/stderr from passing tests." ;;
    egg) echo "Enable --features egg on test-suite (shown when test-suite/Cargo.toml defines it)." ;;
    model) echo "Path to input .essence file (required for solve, test-solve, and pretty)." ;;
    param) echo "Optional parameter file (.param or .json)." ;;
    filter)
      if [[ "$(choice action)" == "test-suite" ]]; then
        echo "Folder path or name (e.g. exhaustive/basic); converts '/' and '-' to '_'."
      else
        echo "Optional TEST_ARGS filter passed to nextest and doc tests."
      fi
      ;;
    extra)
      if [[ "$(choice action)" == "test-suite" ]]; then
        echo "Extra test binary args passed after '--' (e.g. --exact or --list)."
      else
        echo "Extra CLI args (e.g. --sat-encoding-amo ladder) or make overrides."
      fi
      ;;
    cargo) echo "Extra Cargo flags before '--' (e.g. --features my-feature)." ;;
  esac
}

draw() {
  local i j key pointer label opts cur val

  printf '\n  \033[1mCONJURE OXIDE RUNNER\033[0m\n\n'
  for i in "${!visible_keys[@]}"; do
    key="${visible_keys[$i]}"
    label="$(label_for "$key")"
    pointer=" "
    (( i == row )) && pointer=">"
    printf '  %s %-11s' "$pointer" "$label"

    if is_text_key "$key"; then
      val="$(get_text "$key")"
      if [[ -n "$val" ]]; then
        printf ' \033[1;32m[%s]\033[0m\n' "$val"
      elif [[ "$key" == "model" ]]; then
        printf ' \033[2m(required: path/to/model.essence)\033[0m\n'
      else
        printf ' \033[2m(none)\033[0m\n'
      fi
    else
      opts=()
      read -r -a opts <<< "$(get_opts "$key")"
      cur="$(get_sel "$key")"
      for j in "${!opts[@]}"; do
        if (( j == cur )); then
          printf ' \033[1;32m[%s]\033[0m' "${opts[$j]}"
        else
          printf ' \033[2m %s \033[0m' "${opts[$j]}"
        fi
      done
      printf '\n'
    fi
  done

  printf '\n  \033[1mCommand:\033[0m %s\n' "$(format_command)"
  printf '  %s\n' "$(describe "${visible_keys[$row]}")"
  if [[ -n "$status_msg" ]]; then
    printf '  \033[33m%s\033[0m\n' "$status_msg"
  fi
  if is_text_key "${visible_keys[$row]}"; then
    if is_path_key "${visible_keys[$row]}"; then
      printf '\n  \033[2mup/down move   type to edit   tab complete   ctrl+u clear   enter run   ctrl+c quit\033[0m\n'
    else
      printf '\n  \033[2mup/down move   type to edit   ctrl+u clear   enter run   ctrl+c quit\033[0m\n'
    fi
  else
    printf '\n  \033[2mup/down move   left/right change   enter run   p print   r reset   q quit\033[0m\n'
  fi
}

cycle_row() {
  local key="${visible_keys[$row]}"
  local delta="$1"
  local opts=()
  local cur
  is_text_key "$key" && return
  read -r -a opts <<< "$(get_opts "$key")"
  cur="$(get_sel "$key")"
  cur=$(( (cur + delta + ${#opts[@]}) % ${#opts[@]} ))
  set_sel "$key" "$cur"
  status_msg=""
  normalise_choices
}

edit_text() {
  local key="$1"
  local ch="$2"
  local cur
  cur="$(get_text "$key")"
  case "$ch" in
    $'\177'|$'\b')
      set_text "$key" "${cur%?}"
      ;;
    $'\025')
      set_text "$key" ""
      ;;
    *)
      if (( ${#ch} == 1 )) && [[ "$ch" =~ [[:print:]] ]]; then
        set_text "$key" "${cur}${ch}"
      fi
      ;;
  esac
  status_msg=""
}

load_state
normalise_choices
compute_visible_keys
build_command

if (( print_only )); then
  format_command
  printf '\n'
  exit 0
fi

if [[ ! -t 0 || ! -t 1 ]]; then
  echo "tools/run.sh needs an interactive terminal. Use --print, make help, or cargo run -- --help." >&2
  exit 1
fi

stty_orig="$(stty -g)"
cleanup() {
  stty "$stty_orig" 2>/dev/null || true
  printf '\033[?25h\033[0m'
}
trap cleanup EXIT
trap 'exit 130' INT TERM

# Disable canonical buffering so Backspace and Ctrl+U reach read even during redraws.
stty -echo -icanon min 1 time 0
printf '\033[?25l\033[2J'
while true; do
  compute_visible_keys
  build_command
  frame="$(draw)"
  printf '\033[H%s\033[J' "${frame//$'\n'/$'\033[K\n'}"
  IFS= read -rsn1 key || exit 1
  if [[ "$key" == $'\033' ]]; then
    IFS= read -rsn2 -t 0.1 rest || rest=""
    key="$rest"
    case "$key" in
      "[A"|"OA") row=$(( (row + ${#visible_keys[@]} - 1) % ${#visible_keys[@]} )); status_msg="" ;;
      "[B"|"OB") row=$(( (row + 1) % ${#visible_keys[@]} )); status_msg="" ;;
      "[C"|"OC") cycle_row 1 ;;
      "[D"|"OD") cycle_row -1 ;;
    esac
    unset rest
    continue
  fi

  cur_key="${visible_keys[$row]}"
  if [[ -z "$key" ]]; then
    # Enter key: validate required model path before leaving the menu.
    case "$(choice action)" in
      solve|test-solve|pretty)
        if [[ -z "$val_model" ]]; then
          status_msg="Set a Model path before running $(choice action)."
          continue
        fi
        ;;
    esac
    break
  fi

  if [[ "$key" == $'\t' ]] && is_path_key "$cur_key"; then
    complete_path "$cur_key"
    continue
  fi

  if is_text_key "$cur_key"; then
    edit_text "$cur_key" "$key"
    continue
  fi

  case "$key" in
    k) row=$(( (row + ${#visible_keys[@]} - 1) % ${#visible_keys[@]} )); status_msg="" ;;
    j) row=$(( (row + 1) % ${#visible_keys[@]} )); status_msg="" ;;
    l) cycle_row 1 ;;
    h) cycle_row -1 ;;
    p)
      compute_visible_keys
      build_command
      save_state
      printf '\033[?25h\033[0m\n%s\n' "$(format_command)"
      exit 0
      ;;
    r) reset_defaults ;;
    q) exit 0 ;;
  esac
done

compute_visible_keys
build_command
save_state

stty "$stty_orig" 2>/dev/null || true
printf '\033[?25h\033[0m\nRunning: %s\n\n' "$(format_command)"
if (( need_trace_dir )); then
  mkdir -p "$TRACE_DIR"
fi
"${run_cmd[@]}"
