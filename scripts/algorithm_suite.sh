#!/usr/bin/env bash
# Shared algorithm-suite helper for run_{small,medium,large}_benchmark.sh.
#
# Opt-in only: set ALGORITHM_SUITE=1 to select the dedicated suite path.
# When unset/0, callers must leave legacy multi-engine behavior unchanged.
#
# This helper never wipes databases, never touches Neo4j/Memgraph/Postgres/Mongo/
# TigerGraph, and never runs GRAPH.DELETE. It only invokes:
#   benchmark algorithms --endpoint ... [flags]
# via BINARY (if set) or `cargo run --release --bin benchmark --`.
#
# Environment (suite mode):
#   ALGORITHM_SUITE=1              required to enter this path
#   FALKOR_ENDPOINT                default: falkor://127.0.0.1:6379
#   ALGORITHMS                     default: all-supported
#                                  (comma-separated ids, or all-supported;
#                                   A-star is out of scope and must not be added here)
#   ALGORITHM_MODE                 correctness | isolated | mixed
#                                  default: isolated
#                                  mixed uses independent algorithm/ordinary workers;
#                                  Runner validates that
#                                  write_ratio>0 requires --allow-mixed-writes.
#   ALGORITHM_GRAPH                default: falkor
#   ALGORITHM_REPETITIONS          default: 5   (aligned with CLI)
#   ALGORITHM_WARMUPS              default: 1   (aligned with CLI)
#   ALGORITHM_SEED                 default: 42  (aligned with CLI)
#   ALGORITHM_TIMEOUT_MS           default: 20000 (aligned with CLI)
#   ALGORITHM_REQUESTS             default: 1000   (--requests; mixed workload size)
#   ALGORITHM_SHARE                default: 0.01   (--algorithm-share)
#   ALGORITHM_WRITE_RATIO          default: 0.05   (--write-ratio)
#   ALGORITHM_ALLOW_MIXED_WRITES   default: 0      (--allow-mixed-writes when truthy)
#                                  Mixed writes only touch User.bench_touch; set to 1
#                                  to acknowledge, or set ALGORITHM_WRITE_RATIO=0.
#   ALGORITHM_SKIP_UNSUPPORTED     default: 0      (--skip-unsupported when truthy)
#   RESULTS_DIR                    default: Results-YYMMDD-HH:MM
#   ALGORITHM_PREPARE_WEIGHTED     set to 1/true to pass --prepare-weighted
#   BINARY                         optional path to a prebuilt `benchmark` binary;
#                                  when unset, uses cargo run --release --bin benchmark
#
# Contradictory controls:
#   ENABLE_ALGO_PAGERANK / ENABLE_ALGO_MAX_FLOW / ENABLE_ALGO_MSF /
#   ENABLE_ALGO_HARMONIC must not be enabled (truthy) together with ALGORITHM_SUITE=1.
#   Suite mode uses ALGORITHMS selection only; legacy four-boolean flags stay on the
#   legacy generate-queries path.
#
# Coordinated CLI (exact flag set):
#   benchmark algorithms \
#     --endpoint <falkor endpoint> \
#     --algorithms <all-supported|id,id,...> \
#     --mode <correctness|isolated|mixed> \
#     --graph <graph> \
#     --repetitions N \
#     --warmups N \
#     --seed N \
#     --timeout-ms N \
#     --results-dir DIR \
#     --requests N \
#     --algorithm-share F \
#     --write-ratio F \
#     [--allow-mixed-writes] \
#     [--skip-unsupported] \
#     [--prepare-weighted]

# Returns 0 if ALGORITHM_SUITE is an opt-in truthy value.
algorithm_suite_is_requested() {
  case "${ALGORITHM_SUITE:-0}" in
    1|true|TRUE|True|yes|YES|Yes|on|ON|On) return 0 ;;
    0|false|FALSE|False|no|NO|No|off|OFF|Off|"") return 1 ;;
    *)
      echo "Invalid ALGORITHM_SUITE value '${ALGORITHM_SUITE}' (expected 1/0 or true/false)" >&2
      return 2
      ;;
  esac
}

# Truthy check for optional boolean env vars (empty = false).
algorithm_suite_env_truthy() {
  case "${1:-}" in
    1|true|TRUE|True|yes|YES|Yes|on|ON|On) return 0 ;;
    *) return 1 ;;
  esac
}

# Fail if legacy ENABLE_ALGO_* is truthy while suite mode is active.
algorithm_suite_reject_contradictory_legacy_flags() {
  local flag
  for flag in \
    ENABLE_ALGO_PAGERANK \
    ENABLE_ALGO_MAX_FLOW \
    ENABLE_ALGO_MSF \
    ENABLE_ALGO_HARMONIC
  do
    # Indirect expansion: read the named env var.
    local value="${!flag:-}"
    if algorithm_suite_env_truthy "$value"; then
      echo "ALGORITHM_SUITE=1 cannot be combined with ${flag}=${value}." >&2
      echo "Use ALGORITHMS (e.g. all-supported or comma-separated ids) for suite selection;" >&2
      echo "legacy ENABLE_ALGO_* flags apply only to the unset ALGORITHM_SUITE path." >&2
      return 1
    fi
  done
  return 0
}

# Resolve how to invoke the benchmark CLI. Prints a bash-evaluable prefix as words
# via the global ALGORITHM_SUITE_CMD array.
algorithm_suite_resolve_cmd() {
  ALGORITHM_SUITE_CMD=()
  if [[ -n "${BINARY:-}" ]]; then
    if [[ ! -e "$BINARY" ]]; then
      echo "BINARY='$BINARY' does not exist" >&2
      return 1
    fi
    if [[ ! -x "$BINARY" ]]; then
      echo "BINARY='$BINARY' is not executable" >&2
      return 1
    fi
    ALGORITHM_SUITE_CMD=("$BINARY")
  else
    ALGORITHM_SUITE_CMD=(cargo run --release --bin benchmark --)
  fi
}

# Build the coordinated `algorithms` argv into ALGORITHM_SUITE_ARGS.
# Optional first argument is an informational size label (small|medium|large); it is
# not passed to the binary (CLI uses --graph only).
algorithm_suite_build_args() {
  local _size_label="${1:-}"
  local endpoint algorithms mode graph repetitions warmups seed timeout_ms results_dir
  local requests share write_ratio

  endpoint="${FALKOR_ENDPOINT:-falkor://127.0.0.1:6379}"
  algorithms="${ALGORITHMS:-all-supported}"
  mode="${ALGORITHM_MODE:-isolated}"
  graph="${ALGORITHM_GRAPH:-falkor}"
  repetitions="${ALGORITHM_REPETITIONS:-5}"
  warmups="${ALGORITHM_WARMUPS:-1}"
  seed="${ALGORITHM_SEED:-42}"
  timeout_ms="${ALGORITHM_TIMEOUT_MS:-20000}"
  results_dir="${RESULTS_DIR:-Results-$(date +%y%m%d-%H:%M)}"
  requests="${ALGORITHM_REQUESTS:-1000}"
  share="${ALGORITHM_SHARE:-0.01}"
  write_ratio="${ALGORITHM_WRITE_RATIO:-0.05}"

  case "$mode" in
    correctness|isolated|mixed) ;;
    *)
      echo "Invalid ALGORITHM_MODE '$mode' (expected correctness, isolated, or mixed)" >&2
      return 1
      ;;
  esac

  # Guard against accidental A-star inclusion in explicit lists (deferred entirely).
  if [[ "$algorithms" != "all-supported" ]]; then
    local part
    local IFS=','
    # shellcheck disable=SC2086
    for part in $algorithms; do
      case "$(printf '%s' "$part" | tr '[:upper:]' '[:lower:]')" in
        astar|a-star|a_star|algo.astar)
          echo "A-star is out of scope for algorithm suite wrappers (no server-side support in this plan)." >&2
          return 1
          ;;
      esac
    done
  fi

  ALGORITHM_SUITE_ARGS=(
    algorithms
    --endpoint "$endpoint"
    --algorithms "$algorithms"
    --mode "$mode"
    --graph "$graph"
    --repetitions "$repetitions"
    --warmups "$warmups"
    --seed "$seed"
    --timeout-ms "$timeout_ms"
    --results-dir "$results_dir"
    --requests "$requests"
    --algorithm-share "$share"
    --write-ratio "$write_ratio"
  )

  if algorithm_suite_env_truthy "${ALGORITHM_ALLOW_MIXED_WRITES:-0}"; then
    ALGORITHM_SUITE_ARGS+=(--allow-mixed-writes)
  fi
  if algorithm_suite_env_truthy "${ALGORITHM_SKIP_UNSUPPORTED:-0}"; then
    ALGORITHM_SUITE_ARGS+=(--skip-unsupported)
  fi
  if algorithm_suite_env_truthy "${ALGORITHM_PREPARE_WEIGHTED:-0}"; then
    ALGORITHM_SUITE_ARGS+=(--prepare-weighted)
  fi

  # Log only non-secret selection metadata (never endpoint or full argv — endpoints may embed credentials).
  if [[ -n "$_size_label" ]]; then
    echo "==> Algorithm suite dispatch (size=${_size_label}, mode=${mode}, algorithms=${algorithms}, graph=${graph})"
  else
    echo "==> Algorithm suite dispatch (mode=${mode}, algorithms=${algorithms}, graph=${graph})"
  fi
  echo "==> Archive (results-dir): ${results_dir}"
  if [[ "$mode" == "mixed" ]]; then
    echo "==> Mixed mode uses one algorithm and one independent ordinary worker."
    echo "==> Mixed requests=${requests} algorithm_share=${share} write_ratio=${write_ratio}"
    if algorithm_suite_env_truthy "${ALGORITHM_ALLOW_MIXED_WRITES:-0}"; then
      echo "==> Mixed writes acknowledged (--allow-mixed-writes); only User.bench_touch is touched by the runner."
    elif [[ "$write_ratio" != "0" && "$write_ratio" != "0.0" && "$write_ratio" != "0.00" ]]; then
      echo "==> Note: write_ratio=${write_ratio} without ALGORITHM_ALLOW_MIXED_WRITES; runner will reject unless write_ratio is 0." >&2
    fi
  fi
  # Mutations (--prepare-weighted or mixed writes) must target a dedicated graph whose
  # name is prefixed with bench_algorithms_data_ (lead/runner validation enforces this).
  # Do not point prepare-weighted or allow-mixed-writes at shared Pokec keys such as falkor.
  if algorithm_suite_env_truthy "${ALGORITHM_PREPARE_WEIGHTED:-0}" || {
       [[ "$mode" == "mixed" ]] && algorithm_suite_env_truthy "${ALGORITHM_ALLOW_MIXED_WRITES:-0}"
     }; then
    echo "==> Mutation path enabled: use ALGORITHM_GRAPH with prefix bench_algorithms_data_ (enforced by runner)."
  fi
}

# Run the suite using env defaults. First optional arg: size label for logging.
# Exits the process with the benchmark command's status on success path;
# returns non-zero on setup failure without exec.
algorithm_suite_dispatch() {
  local size_label="${1:-}"

  algorithm_suite_reject_contradictory_legacy_flags || return 1
  algorithm_suite_resolve_cmd || return 1
  algorithm_suite_build_args "$size_label" || return 1

  # Do not log ALGORITHM_SUITE_CMD/ARGS: --endpoint may contain credentials.
  "${ALGORITHM_SUITE_CMD[@]}" "${ALGORITHM_SUITE_ARGS[@]}"
}

# If suite is requested, dispatch and exit with its status.
# If not requested, return 1 so the caller continues legacy flow.
# On invalid ALGORITHM_SUITE value, exit 2.
# Safe under `set -e` when invoked as:
#   algorithm_suite_maybe_run_and_exit "small" || true
# (the `|| true` only covers the not-requested return 1).
algorithm_suite_maybe_run_and_exit() {
  local size_label="${1:-}"
  local rc=0

  algorithm_suite_is_requested || rc=$?
  if [[ "$rc" -eq 0 ]]; then
    rc=0
    algorithm_suite_dispatch "$size_label" || rc=$?
    exit "$rc"
  fi
  if [[ "$rc" -eq 2 ]]; then
    exit 2
  fi
  return 1
}
