#!/usr/bin/env bash
# OLTP native-algorithm options for run_{small,medium,large}_benchmark.sh.
#
# Opt-in via ALGORITHMS (comma ids or all/all-supported). When unset, legacy
# ENABLE_ALGO_* / ALGO_QUERY_ARGS behavior is unchanged and FALKOR_ALGO_QUERY_ARGS
# mirrors it.
#
# When ALGORITHMS is set (normal multi-worker OLTP path, not ALGORITHM_SUITE):
#   - Validates known 10 family ids (+ aliases), all/all-supported (case-insensitive)
#   - Rejects empty tokens, unknown ids, and A-star
#   - Deduplicates families for budget counting
#   - Enforces family_count * ALGORITHM_RATIO_PER_ALGORITHM + WRITE_RATIO <= 1
#     before any wipe/load (WRITE_RATIO defaults to 0 if unset)
#   - Falkor generate-queries gets:
#       --algorithms <normalized list or all>
#       --algorithm-ratio-per-algorithm <ratio>
#       --seed <seed>
#   - ALGORITHM_RATIO_PER_ALGORITHM defaults to 0.0025 (only when ALGORITHMS set)
#   - WORKLOAD_SEED defaults to 42 (only when ALGORITHMS set); must fit u64
#   - Non-Falkor engines keep ALGO_QUERY_ARGS (legacy four-boolean flags)
#   - RUN_NEO4J / RUN_MEMGRAPH / RUN_POSTGRES / RUN_MONGO / RUN_TIGERGRAPH must be 0
#   - ENABLE_ALGO_*=1 is rejected as contradictory
#
# ALGORITHM_RATIO_PER_ALGORITHM set without ALGORITHMS is rejected.
# WORKLOAD_SEED alone is allowed (may be used elsewhere); only forwarded when ALGORITHMS set.
#
# Call oltp_algorithm_options_apply after RUN_* / WRITE_RATIO / ALGO_QUERY_ARGS are
# built, and before any database wipe/load.

# u64 max as decimal string (for seed bounds without overflow).
OLTP_ALGO_U64_MAX="18446744073709551615"

# Canonical 10 in-scope families (A-star excluded).
OLTP_ALGO_CANONICAL_IDS=(
  bfs sppaths sspaths msf pagerank betweenness harmonic wcc cdlp maxflow
)

oltp_algo_env_is_set() {
  local name="$1"
  [[ -n "${!name+x}" ]]
}

oltp_algo_env_truthy() {
  case "${1:-}" in
    1|true|TRUE|True|yes|YES|Yes|on|ON|On) return 0 ;;
    *) return 1 ;;
  esac
}

# Map token -> canonical id (lowercase). Empty string means unknown/rejected.
oltp_algo_canonicalize_id() {
  local raw="$1"
  local t
  t="$(printf '%s' "$raw" | tr '[:upper:]' '[:lower:]' | tr -d '[:space:]')"
  case "$t" in
    "" ) printf '' ;;
    all|all-supported) printf 'all' ;;
    bfs|algo.bfs) printf 'bfs' ;;
    sppaths|sp-paths|sp_paths|algo.sppaths|shortestpath|shortest-path) printf 'sppaths' ;;
    sspaths|ss-paths|ss_paths|algo.sspaths) printf 'sspaths' ;;
    msf|algo.msf|minimumspanningforest) printf 'msf' ;;
    pagerank|page-rank|page_rank|algo.pagerank) printf 'pagerank' ;;
    betweenness|betweennesscentrality|betweenness-centrality|betweenness_centrality|algo.betweenness) printf 'betweenness' ;;
    harmonic|harmoniccentrality|harmonic-centrality|harmonic_centrality|algo.harmoniccentrality|algo.harmonic) printf 'harmonic' ;;
    wcc|algo.wcc|weaklyconnectedcomponents) printf 'wcc' ;;
    cdlp|labelpropagation|label-propagation|algo.labelpropagation) printf 'cdlp' ;;
    maxflow|max-flow|max_flow|algo.maxflow) printf 'maxflow' ;;
    astar|a-star|a_star|algo.astar)
      printf 'astar'
      ;;
    *) printf '' ;;
  esac
}

# Parse ratio to integer millionths in [0, 1000000].
# allow_zero=1 permits 0; otherwise requires (0,1].
# Rejects whole parts other than 0/1 before arithmetic; frac at most 6 digits
# (extra digits beyond 6 are rejected, not silently truncated).
oltp_algo_ratio_to_millionths() {
  local r="$1"
  local allow_zero="${2:-0}"
  local label="${3:-ratio}"
  local whole frac

  if [[ ! "$r" =~ ^([0-9]+(\.[0-9]*)?|\.[0-9]+)$ ]]; then
    echo "Invalid ${label}='$r' (expected a decimal with at most 6 fractional digits)" >&2
    return 1
  fi

  if [[ "$r" == .* ]]; then
    whole=0
    frac="${r:1}"
  else
    whole="${r%%.*}"
    if [[ "$r" == *.* ]]; then
      frac="${r#*.}"
    else
      frac=""
    fi
  fi

  # Strip leading zeros from whole for classification (keep "0").
  whole="${whole#"${whole%%[!0]*}"}"
  [[ -z "$whole" ]] && whole=0

  if [[ "$whole" != "0" && "$whole" != "1" ]]; then
    echo "Invalid ${label}='$r' (integer part must be 0 or 1; value must be in [0,1])" >&2
    return 1
  fi

  if [[ -n "$frac" && ! "$frac" =~ ^[0-9]{1,6}$ ]]; then
    echo "Invalid ${label}='$r' (at most 6 decimal places)" >&2
    return 1
  fi

  if [[ "$whole" == "1" ]]; then
    if [[ -n "$frac" && ! "$frac" =~ ^0+$ ]]; then
      echo "Invalid ${label}='$r' (must be <= 1)" >&2
      return 1
    fi
    OLTP_ALGO_RATIO_MILLIONTHS=1000000
    return 0
  fi

  # whole == 0
  frac="${frac}000000"
  frac="${frac:0:6}"
  OLTP_ALGO_RATIO_MILLIONTHS=$((10#$frac))
  if [[ "$OLTP_ALGO_RATIO_MILLIONTHS" -eq 0 && "$allow_zero" != "1" ]]; then
    echo "Invalid ${label}='$r' (must be in (0,1])" >&2
    return 1
  fi
  return 0
}

oltp_algo_validate_seed() {
  local s="$1"
  # Positive integer only (no leading zeros, no sign).
  if [[ ! "$s" =~ ^[1-9][0-9]*$ ]]; then
    echo "Invalid WORKLOAD_SEED='$s' (expected positive integer without leading zeros)" >&2
    return 1
  fi
  local len=${#s}
  if [[ "$len" -gt 20 ]]; then
    echo "Invalid WORKLOAD_SEED='$s' (exceeds u64 maximum ${OLTP_ALGO_U64_MAX})" >&2
    return 1
  fi
  if [[ "$len" -eq 20 && "$s" > "$OLTP_ALGO_U64_MAX" ]]; then
    echo "Invalid WORKLOAD_SEED='$s' (exceeds u64 maximum ${OLTP_ALGO_U64_MAX})" >&2
    return 1
  fi
  return 0
}

# Parse ALGORITHMS into unique canonical families.
# Sets: OLTP_ALGO_FAMILY_COUNT, OLTP_ALGO_NORMALIZED (all | id,id,...)
oltp_algo_parse_selection() {
  local raw="$1"
  local token canon
  local -a parts unique ordered
  local IFS=','

  OLTP_ALGO_FAMILY_COUNT=0
  OLTP_ALGO_NORMALIZED=""

  # Bash `for x in $raw` with IFS=, drops a trailing empty field. Reject explicitly
  # (including comma + trailing whitespace) before splitting.
  if [[ "$raw" =~ ,[[:space:]]*$ ]]; then
    echo "Invalid ALGORITHMS='$raw' (trailing comma; empty token not allowed)" >&2
    return 1
  fi

  parts=()
  # shellcheck disable=SC2086
  for token in $raw; do
    parts+=("$token")
  done

  if [[ ${#parts[@]} -eq 0 ]]; then
    echo "Invalid ALGORITHMS='$raw' (empty selection)" >&2
    return 1
  fi

  unique=()
  ordered=()
  for token in "${parts[@]}"; do
    # Reject empty tokens (e.g. "bfs,,pagerank" or trailing comma).
    if [[ -z "${token// /}" ]]; then
      echo "Invalid ALGORITHMS='$raw' (empty token; use comma-separated ids without blanks)" >&2
      return 1
    fi
    canon="$(oltp_algo_canonicalize_id "$token")"
    if [[ "$canon" == "astar" ]]; then
      echo "A-star is out of scope for OLTP algorithm selection (no server-side support)." >&2
      return 1
    fi
    if [[ -z "$canon" ]]; then
      echo "Unknown algorithm id '${token}' in ALGORITHMS (known: ${OLTP_ALGO_CANONICAL_IDS[*]}, or all/all-supported)." >&2
      return 1
    fi
    if [[ "$canon" == "all" ]]; then
      if [[ ${#parts[@]} -ne 1 ]]; then
        echo "ALGORITHMS 'all'/'all-supported' cannot be combined with other ids." >&2
        return 1
      fi
      OLTP_ALGO_FAMILY_COUNT=${#OLTP_ALGO_CANONICAL_IDS[@]}
      OLTP_ALGO_NORMALIZED="all"
      return 0
    fi
    # Dedup while preserving first-seen order.
    local seen=0 u
    if [[ ${#unique[@]} -gt 0 ]]; then
      for u in "${unique[@]}"; do
        if [[ "$u" == "$canon" ]]; then seen=1; break; fi
      done
    fi
    if [[ "$seen" -eq 0 ]]; then
      unique+=("$canon")
      ordered+=("$canon")
    fi
  done

  if [[ ${#ordered[@]} -eq 0 ]]; then
    echo "Invalid ALGORITHMS='$raw' (no families selected after dedup)" >&2
    return 1
  fi
  OLTP_ALGO_FAMILY_COUNT=${#ordered[@]}
  local IFS=','
  OLTP_ALGO_NORMALIZED="${ordered[*]}"
  return 0
}

# Max QUERIES_COUNT supported by shell fixed-point quota math (well above practical memory).
# count * 1_000_000 must fit comfortably in signed 64-bit before half-up division.
OLTP_ALGO_QUERIES_COUNT_MAX="1000000000000"

# When QUERIES_COUNT is set, mirror Rust half-up rounding of per-family and write quotas.
oltp_algo_check_rounded_quotas() {
  local count="$1"
  local families="$2"
  local ratio_m="$3"
  local write_m="$4"
  local ratio_s="$5"
  local write_s="$6"

  if [[ ! "$count" =~ ^[1-9][0-9]*$ ]]; then
    echo "Invalid QUERIES_COUNT='$count' (expected positive integer)" >&2
    return 1
  fi
  # Bound before any multiply: length/lex compare avoids arithmetic overflow on huge digit strings.
  local clen=${#count} mlen=${#OLTP_ALGO_QUERIES_COUNT_MAX}
  if [[ "$clen" -gt "$mlen" || ( "$clen" -eq "$mlen" && "$count" > "$OLTP_ALGO_QUERIES_COUNT_MAX" ) ]]; then
    echo "Invalid QUERIES_COUNT='$count' (max supported for pre-wipe quota check is ${OLTP_ALGO_QUERIES_COUNT_MAX})" >&2
    return 1
  fi
  # Half-up: round(count * millionths / 1e6) == (count * millionths + 500000) / 1000000
  # With count <= 1e12 and millionths <= 1e6, product <= 1e18 fits signed 64-bit.
  local each writes algo_total
  each=$(( (count * ratio_m + 500000) / 1000000 ))
  writes=$(( (count * write_m + 500000) / 1000000 ))
  algo_total=$((each * families))
  if [[ $((algo_total + writes)) -gt $count ]]; then
    echo "Rounded quotas exceed QUERIES_COUNT=${count}: ${families}×round(${count}×${ratio_s})=${algo_total} + round(${count}×${write_s})=${writes} > ${count}." >&2
    echo "Increase QUERIES_COUNT or lower ALGORITHM_RATIO_PER_ALGORITHM / WRITE_RATIO / family count." >&2
    return 1
  fi
  return 0
}

# Populate FALKOR_ALGO_QUERY_ARGS and enforce ALGORITHMS constraints.
# Requires ALGO_QUERY_ARGS already defined for the legacy mirror path.
# Uses WRITE_RATIO from the caller environment (default 0).
oltp_algorithm_options_apply() {
  FALKOR_ALGO_QUERY_ARGS=()

  if oltp_algo_env_is_set ALGORITHM_RATIO_PER_ALGORITHM && [[ -z "${ALGORITHMS:-}" ]]; then
    echo "ALGORITHM_RATIO_PER_ALGORITHM requires ALGORITHMS (comma ids or 'all')." >&2
    echo "Unset ALGORITHM_RATIO_PER_ALGORITHM for legacy ENABLE_ALGO_* workloads." >&2
    return 1
  fi

  if [[ -z "${ALGORITHMS:-}" ]]; then
    FALKOR_ALGO_QUERY_ARGS=("${ALGO_QUERY_ARGS[@]}")
    return 0
  fi

  local bad=0
  local flag
  for flag in RUN_NEO4J RUN_MEMGRAPH RUN_POSTGRES RUN_MONGO RUN_TIGERGRAPH; do
    if [[ "${!flag:-0}" == "1" ]]; then
      echo "ALGORITHMS is Falkor-native multi-worker OLTP only; set ${flag}=0 (currently 1)." >&2
      bad=1
    fi
  done
  if [[ "$bad" -ne 0 ]]; then
    echo "Example: ALGORITHMS=all RUN_FALKOR=1 RUN_FALKOR_2=1 RUN_POSTGRES=0 RUN_MONGO=0 RUN_TIGERGRAPH=0 ..." >&2
    return 1
  fi

  for flag in ENABLE_ALGO_PAGERANK ENABLE_ALGO_MAX_FLOW ENABLE_ALGO_MSF ENABLE_ALGO_HARMONIC; do
    if oltp_algo_env_truthy "${!flag:-0}"; then
      echo "ALGORITHMS cannot be combined with ${flag}=${!flag}." >&2
      echo "Use ALGORITHMS selection only; leave ENABLE_ALGO_*=0/unset." >&2
      return 1
    fi
  done

  oltp_algo_parse_selection "$ALGORITHMS" || return 1

  local ratio seed write_ratio
  ratio="${ALGORITHM_RATIO_PER_ALGORITHM:-0.0025}"
  seed="${WORKLOAD_SEED:-42}"
  write_ratio="${WRITE_RATIO:-0}"

  oltp_algo_ratio_to_millionths "$ratio" 0 "ALGORITHM_RATIO_PER_ALGORITHM" || return 1
  local ratio_m="$OLTP_ALGO_RATIO_MILLIONTHS"
  oltp_algo_ratio_to_millionths "$write_ratio" 1 "WRITE_RATIO" || return 1
  local write_m="$OLTP_ALGO_RATIO_MILLIONTHS"
  oltp_algo_validate_seed "$seed" || return 1

  # Combined budget: distinct_families * per-algorithm ratio + write_ratio <= 1.
  local algo_budget=$((OLTP_ALGO_FAMILY_COUNT * ratio_m))
  local combined=$((algo_budget + write_m))
  if [[ "$combined" -gt 1000000 ]]; then
    echo "Algorithm budget exceeds 1.0: ${OLTP_ALGO_FAMILY_COUNT} families × ${ratio} + WRITE_RATIO=${write_ratio} > 1." >&2
    echo "Lower ALGORITHM_RATIO_PER_ALGORITHM, WRITE_RATIO, or select fewer ALGORITHMS." >&2
    return 1
  fi

  # Optional rounded request quotas (matches Rust OltpAlgorithmConfig::quotas half-up).
  # When QUERIES_COUNT is a positive integer, reject if round(count*ratio)*families + round(count*write) > count.
  if [[ -n "${QUERIES_COUNT:-}" ]]; then
    oltp_algo_check_rounded_quotas "$QUERIES_COUNT" "$OLTP_ALGO_FAMILY_COUNT" "$ratio_m" "$write_m" "$ratio" "$write_ratio" \
      || return 1
  fi

  FALKOR_ALGO_QUERY_ARGS=(
    --algorithms "$OLTP_ALGO_NORMALIZED"
    --algorithm-ratio-per-algorithm "$ratio"
    --seed "$seed"
  )

  echo "==> OLTP native algorithms: ALGORITHMS=${OLTP_ALGO_NORMALIZED} families=${OLTP_ALGO_FAMILY_COUNT} ratio_per_algorithm=${ratio} write_ratio=${write_ratio} seed=${seed}"
  echo "==> Falkor generate-queries will use FALKOR_ALGO_QUERY_ARGS only (other vendors keep legacy ALGO_QUERY_ARGS)."
  return 0
}
