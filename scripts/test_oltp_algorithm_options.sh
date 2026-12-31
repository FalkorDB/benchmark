#!/usr/bin/env bash
# Mocked tests for ALGORITHMS OLTP wiring in run_* wrappers.
# No live DB wipes/benchmarks: cargo/redis-cli/cypher-shell are trapped.
set -euo pipefail

SCRIPT_DIR="$( cd "$( dirname "${BASH_SOURCE[0]}" )" &> /dev/null && pwd )"
PASS=0
FAIL=0
TMP="$(mktemp -d "${TMPDIR:-/tmp}/oltp-algo-tests.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT

pass() { PASS=$((PASS+1)); printf 'PASS  %s\n' "$*"; }
fail() { FAIL=$((FAIL+1)); printf 'FAIL  %s\n' "$*" >&2; }
assert_eq() {
  local l="$1" e="$2" a="$3"
  if [[ "$e" == "$a" ]]; then pass "$l"; else fail "$l (expected=$(printf %q "$e") actual=$(printf %q "$a"))"; fi
}
assert_contains() {
  local l="$1" n="$2" h="$3"
  if [[ "$h" == *"$n"* ]]; then pass "$l"; else fail "$l (missing $(printf %q "$n"))"; fi
}

MOCK_PATH="$TMP/bin"
mkdir -p "$MOCK_PATH"
WIPE_LOG="$TMP/wipes.log"
CMD_LOG="$TMP/cmds.log"
: >"$WIPE_LOG"
: >"$CMD_LOG"

# Mock cargo: record argv; exit 0 without doing work. Stop wrapper after first generate-queries
# by exiting 0 always; wrappers may continue to run — trap redis wipe and abort on wipe.
cat >"$MOCK_PATH/cargo" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
printf 'CARGO' >>"${CMD_LOG}"
printf '\0%s' "$@" >>"${CMD_LOG}"
printf '\n' >>"${CMD_LOG}"
# If this is generate-queries for falkor, also write a marker line for easy asserts.
args=("$@")
joined="${args[*]}"
if [[ "$joined" == *"generate-queries"* && "$joined" == *"--vendor falkor"* ]]; then
  echo "$joined" >>"${CMD_LOG}.falkor-gen"
fi
if [[ "$joined" == *"generate-queries"* && "$joined" == *"--vendor neo4j"* ]]; then
  echo "$joined" >>"${CMD_LOG}.neo4j-gen"
fi
# Exit 42 on the first `run` subcommand so set -e stops the wrapper.
if [[ "$joined" == *" -- run "* || "$joined" == *" run --vendor"* ]]; then
  exit 42
fi
# load would wipe-adjacent; should not be reached when ALGORITHMS rejects vendors early,
# but for happy path we allow load and skip real work.
exit 0
EOF
chmod +x "$MOCK_PATH/cargo"

for name in redis-cli cypher-shell neo4j neo4j-admin docker python3 mgconsole; do
  cat >"$MOCK_PATH/$name" <<EOF
#!/usr/bin/env bash
echo "WIPE $name \$*" >>"$WIPE_LOG"
echo "unexpected $name during test: \$*" >&2
exit 97
EOF
  chmod +x "$MOCK_PATH/$name"
done

export PATH="$MOCK_PATH:/usr/bin:/bin:/usr/sbin:/sbin"
export CMD_LOG WIPE_LOG
# cargo mock reads CMD_LOG from environment

# Stop wrapper after generate by making `run` exit 42 — still need load not to call redis.
# For ALGORITHMS happy path, disable wipe by short-circuiting: run only through apply+generate
# by using a thin harness that sources options + invokes generate line.

# ---------- helper unit tests ----------
# shellcheck source=oltp_algorithm_options.sh
source "$SCRIPT_DIR/oltp_algorithm_options.sh"

ALGO_QUERY_ARGS=(--enable-algo-pagerank false --enable-algo-max-flow false --enable-algo-msf false --enable-algo-harmonic false)
unset ALGORITHMS ALGORITHM_RATIO_PER_ALGORITHM WORKLOAD_SEED || true
RUN_NEO4J=0 RUN_MEMGRAPH=0 RUN_POSTGRES=0 RUN_MONGO=0 RUN_TIGERGRAPH=0
oltp_algorithm_options_apply
assert_eq "legacy mirrors ALGO_QUERY_ARGS len" "8" "${#FALKOR_ALGO_QUERY_ARGS[@]}"
assert_eq "legacy first flag" "--enable-algo-pagerank" "${FALKOR_ALGO_QUERY_ARGS[0]}"

# ratio without ALGORITHMS fails
set +e
ALGORITHM_RATIO_PER_ALGORITHM=0.01
unset ALGORITHMS || true
oltp_algorithm_options_apply >/dev/null 2>"$TMP/err"
rc=$?
set -e
assert_eq "ratio without ALGORITHMS rc" "1" "$rc"
assert_contains "ratio without ALGORITHMS msg" "requires ALGORITHMS" "$(cat "$TMP/err")"
unset ALGORITHM_RATIO_PER_ALGORITHM

# ALGORITHMS with postgres fails before wipe
set +e
ALGORITHMS=all RUN_POSTGRES=1 RUN_MONGO=0 RUN_NEO4J=0 RUN_MEMGRAPH=0 RUN_TIGERGRAPH=0
oltp_algorithm_options_apply >/dev/null 2>"$TMP/err"
rc=$?
set -e
assert_eq "ALGORITHMS+postgres rc" "1" "$rc"
assert_contains "ALGORITHMS+postgres msg" "RUN_POSTGRES" "$(cat "$TMP/err")"
assert_file_empty_wipes() {
  if [[ ! -s "$WIPE_LOG" ]]; then pass "no wipe traps yet"; else fail "wipe log not empty: $(cat "$WIPE_LOG")"; fi
}
assert_file_empty_wipes

# happy defaults
unset ALGORITHM_RATIO_PER_ALGORITHM WORKLOAD_SEED WRITE_RATIO || true
WRITE_RATIO=0
ALGORITHMS=all RUN_POSTGRES=0 RUN_MONGO=0 RUN_NEO4J=0 RUN_MEMGRAPH=0 RUN_TIGERGRAPH=0 RUN_FALKOR=1
oltp_algorithm_options_apply >/dev/null
got="${FALKOR_ALGO_QUERY_ARGS[*]}"
assert_eq "default falkor args" \
  "--algorithms all --algorithm-ratio-per-algorithm 0.0025 --seed 42" \
  "$got"
assert_eq "all family count" "10" "$OLTP_ALGO_FAMILY_COUNT"

# all-supported case-insensitive + alias list
WRITE_RATIO=0 ALGORITHM_RATIO_PER_ALGORITHM=0.0025 ALGORITHMS='All-Supported'
oltp_algorithm_options_apply >/dev/null
assert_eq "all-supported normalizes to all" "all" "$OLTP_ALGO_NORMALIZED"

WRITE_RATIO=0 ALGORITHM_RATIO_PER_ALGORITHM=0.01 WORKLOAD_SEED=7 ALGORITHMS='BFS,PageRank,bfs'
oltp_algorithm_options_apply >/dev/null
assert_eq "dedup+alias normalized args" \
  "--algorithms bfs,pagerank --algorithm-ratio-per-algorithm 0.01 --seed 7" \
  "${FALKOR_ALGO_QUERY_ARGS[*]}"
assert_eq "dedup family count" "2" "$OLTP_ALGO_FAMILY_COUNT"

# bad ratio whole>1 before arith
set +e
WRITE_RATIO=0 ALGORITHM_RATIO_PER_ALGORITHM=2 ALGORITHMS=all
oltp_algorithm_options_apply >/dev/null 2>"$TMP/err"
rc=$?
set -e
assert_eq "bad ratio rc" "1" "$rc"
assert_contains "bad ratio whole msg" "integer part" "$(cat "$TMP/err")"

# ratio with >6 dp rejected (no silent truncation)
set +e
WRITE_RATIO=0 ALGORITHM_RATIO_PER_ALGORITHM=0.0025001 ALGORITHMS=bfs
oltp_algorithm_options_apply >/dev/null 2>"$TMP/err"
rc=$?
set -e
assert_eq "ratio >6dp rc" "1" "$rc"

# invalid selection / astar / bogus / empty token
for bad_sel in 'astar' 'bfs,astar' 'bogus' 'bfs,,pagerank' ',bfs' 'all,bfs' 'bfs,' 'bfs,  ' 'pagerank, '; do
  set +e
  WRITE_RATIO=0 ALGORITHM_RATIO_PER_ALGORITHM=0.0025 ALGORITHMS="$bad_sel"
  oltp_algorithm_options_apply >/dev/null 2>"$TMP/err"
  rc=$?
  set -e
  assert_eq "reject ALGORITHMS=$bad_sel rc" "1" "$rc"
done
set +e
WRITE_RATIO=0 ALGORITHM_RATIO_PER_ALGORITHM=0.0025 ALGORITHMS='bfs,'
oltp_algorithm_options_apply >/dev/null 2>"$TMP/err"
set -e
assert_contains "trailing comma msg" "trailing comma" "$(cat "$TMP/err")"

# Rust resolver aliases
WRITE_RATIO=0 ALGORITHM_RATIO_PER_ALGORITHM=0.01 ALGORITHMS='harmonic-centrality,betweenness-centrality,harmonic_centrality'
oltp_algorithm_options_apply >/dev/null
assert_eq "rust aliases normalize" "harmonic,betweenness" "$OLTP_ALGO_NORMALIZED"
assert_eq "rust aliases family count" "2" "$OLTP_ALGO_FAMILY_COUNT"
set +e
astar_err="$(WRITE_RATIO=0 ALGORITHM_RATIO_PER_ALGORITHM=0.0025 ALGORITHMS=astar oltp_algorithm_options_apply 2>&1)"
set -e
assert_contains "astar message" "A-star" "$astar_err"

# budget: 10 * 0.2 + 0.05 > 1
set +e
WRITE_RATIO=0.05 ALGORITHM_RATIO_PER_ALGORITHM=0.2 ALGORITHMS=all
oltp_algorithm_options_apply >/dev/null 2>"$TMP/err"
rc=$?
set -e
assert_eq "all*0.2+0.05 oversub rc" "1" "$rc"
assert_contains "oversub msg" "exceeds 1.0" "$(cat "$TMP/err")"

# budget: 2 families * 0.6 + 0 = 1.2 > 1 (duplicate family still 1? use two families)
set +e
WRITE_RATIO=0 ALGORITHM_RATIO_PER_ALGORITHM=0.6 ALGORITHMS=bfs,pagerank
oltp_algorithm_options_apply >/dev/null 2>"$TMP/err"
rc=$?
set -e
assert_eq "2*0.6 budget rc" "1" "$rc"

# valid: all * 0.0025 + 0.05 = 0.075
WRITE_RATIO=0.05 ALGORITHM_RATIO_PER_ALGORITHM=0.0025 ALGORITHMS=all WORKLOAD_SEED=42
if oltp_algorithm_options_apply >/dev/null; then pass "all*0.0025+0.05 ok"; else fail "all*0.0025+0.05 should pass"; fi
assert_eq "valid args keep ratio" "--algorithms all --algorithm-ratio-per-algorithm 0.0025 --seed 42" "${FALKOR_ALGO_QUERY_ARGS[*]}"

# zero write valid
WRITE_RATIO=0 ALGORITHM_RATIO_PER_ALGORITHM=0.0025 ALGORITHMS=bfs
unset QUERIES_COUNT || true
oltp_algorithm_options_apply >/dev/null
assert_eq "zero write ok families" "1" "$OLTP_ALGO_FAMILY_COUNT"

# Rounded oversubscription: 10 families × round(10×0.05)=1 each + round(10×0.05)=1 write = 11 > 10
set +e
QUERIES_COUNT=10 WRITE_RATIO=0.05 ALGORITHM_RATIO_PER_ALGORITHM=0.05 ALGORITHMS=all
oltp_algorithm_options_apply >/dev/null 2>"$TMP/err"
rc=$?
set -e
assert_eq "rounded oversub rc" "1" "$rc"
assert_contains "rounded oversub msg" "Rounded quotas exceed" "$(cat "$TMP/err")"

# Larger counts avoid rounded oversubscription; verify the normal 0.0025 / 0.05 mix.
QUERIES_COUNT=10000 WRITE_RATIO=0.05 ALGORITHM_RATIO_PER_ALGORITHM=0.0025 ALGORITHMS=all WORKLOAD_SEED=42
if oltp_algorithm_options_apply >/dev/null; then pass "rounded quotas valid at 10k"; else fail "rounded quotas should pass at 10k"; fi

# Max supported count accepted; one past max rejected without overflowing shell arithmetic.
QUERIES_COUNT=1000000000000 WRITE_RATIO=0 ALGORITHM_RATIO_PER_ALGORITHM=0.0025 ALGORITHMS=bfs WORKLOAD_SEED=42
if oltp_algorithm_options_apply >/dev/null; then pass "queries_count max 1e12 ok"; else fail "queries_count max 1e12 should pass"; fi
set +e
QUERIES_COUNT=1000000000001 WRITE_RATIO=0 ALGORITHM_RATIO_PER_ALGORITHM=0.0025 ALGORITHMS=bfs
oltp_algorithm_options_apply >/dev/null 2>"$TMP/err"
rc=$?
set -e
assert_eq "queries_count >1e12 rc" "1" "$rc"
assert_contains "queries_count >1e12 msg" "max supported" "$(cat "$TMP/err")"
# Pathological all-digit string must not crash/overflow multiply
set +e
QUERIES_COUNT=999999999999999999999999 WRITE_RATIO=0 ALGORITHM_RATIO_PER_ALGORITHM=0.0025 ALGORITHMS=all
oltp_algorithm_options_apply >/dev/null 2>"$TMP/err"
rc=$?
set -e
assert_eq "huge digit QUERIES_COUNT rc" "1" "$rc"
assert_contains "huge digit QUERIES_COUNT msg" "max supported" "$(cat "$TMP/err")"
unset QUERIES_COUNT || true

# seed overflow / bounds
set +e
WRITE_RATIO=0 ALGORITHMS=bfs WORKLOAD_SEED=18446744073709551616
oltp_algorithm_options_apply >/dev/null 2>"$TMP/err"
rc=$?
set -e
assert_eq "seed >u64 rc" "1" "$rc"
assert_contains "seed >u64 msg" "u64" "$(cat "$TMP/err")"

set +e
WRITE_RATIO=0 ALGORITHMS=bfs WORKLOAD_SEED=0
oltp_algorithm_options_apply >/dev/null 2>"$TMP/err"
rc=$?
set -e
assert_eq "seed 0 rc" "1" "$rc"

set +e
WRITE_RATIO=0 ALGORITHMS=bfs WORKLOAD_SEED=01
oltp_algorithm_options_apply >/dev/null 2>"$TMP/err"
rc=$?
set -e
assert_eq "seed leading zero rc" "1" "$rc"

# max u64 accepted
WRITE_RATIO=0 ALGORITHMS=bfs WORKLOAD_SEED=18446744073709551615 ALGORITHM_RATIO_PER_ALGORITHM=0.0025
oltp_algorithm_options_apply >/dev/null
assert_eq "max u64 seed ok" "--algorithms bfs --algorithm-ratio-per-algorithm 0.0025 --seed 18446744073709551615" "${FALKOR_ALGO_QUERY_ARGS[*]}"

# ENABLE_ALGO with ALGORITHMS
set +e
WRITE_RATIO=0 ALGORITHMS=all ENABLE_ALGO_PAGERANK=1 ALGORITHM_RATIO_PER_ALGORITHM=0.0025
oltp_algorithm_options_apply >/dev/null 2>"$TMP/err"
rc=$?
set -e
assert_eq "ENABLE_ALGO conflict rc" "1" "$rc"
assert_contains "ENABLE_ALGO conflict msg" "cannot be combined" "$(cat "$TMP/err")"
unset ALGORITHMS ENABLE_ALGO_PAGERANK ALGORITHM_RATIO_PER_ALGORITHM WORKLOAD_SEED WRITE_RATIO || true
ENABLE_ALGO_PAGERANK=0 ENABLE_ALGO_MAX_FLOW=0 ENABLE_ALGO_MSF=0 ENABLE_ALGO_HARMONIC=0
export ENABLE_ALGO_PAGERANK ENABLE_ALGO_MAX_FLOW ENABLE_ALGO_MSF ENABLE_ALGO_HARMONIC
WRITE_RATIO=0
export WRITE_RATIO

# Exercise each real runner's configuration prefix, stopping before database setup.
# Keep its sourced helpers beside the temporary script so SCRIPT_DIR still resolves.
cp "$SCRIPT_DIR/algorithm_suite.sh" "$SCRIPT_DIR/oltp_algorithm_options.sh" "$TMP/"
all_ids='bfs,sppaths,sspaths,msf,pagerank,betweenness,harmonic,wcc,cdlp,maxflow'
for size in small medium large; do
  prefix="$TMP/config-${size}.sh"
  awk '{ print } /^oltp_algorithm_options_apply$/ { exit }' \
    "$SCRIPT_DIR/run_${size}_benchmark.sh" >"$prefix"
  cat >>"$prefix" <<'EOF'
printf 'ARGS=%s\n' "${FALKOR_ALGO_QUERY_ARGS[*]}"
printf 'FAMILIES=%s\n' "${OLTP_ALGO_FAMILY_COUNT:-0}"
EOF
  for selection in all "$all_ids"; do
    config_out="$(
      unset ALGORITHM_RATIO_PER_ALGORITHM WORKLOAD_SEED
      export ALGORITHM_SUITE=0 ALGORITHMS="$selection"
      export RUN_NEO4J=0 RUN_MEMGRAPH=0 RUN_POSTGRES=0 RUN_MONGO=0 RUN_TIGERGRAPH=0
      export QUERIES_COUNT=20000 WRITE_RATIO=0.05
      bash "$prefix"
    )"
    assert_contains "$size selection=$selection config" \
      "--algorithms $selection --algorithm-ratio-per-algorithm 0.0025 --seed 42" "$config_out"
    assert_contains "$size selection=$selection has ten families" "FAMILIES=10" "$config_out"
  done
  config_out="$(
    export ALGORITHM_SUITE=0 ALGORITHMS=bfs,wcc
    export ALGORITHM_RATIO_PER_ALGORITHM=0.01 WORKLOAD_SEED=7
    export RUN_NEO4J=0 RUN_MEMGRAPH=0 RUN_POSTGRES=0 RUN_MONGO=0 RUN_TIGERGRAPH=0
    bash "$prefix"
  )"
  assert_contains "$size honors ratio and seed overrides" \
    "--algorithms bfs,wcc --algorithm-ratio-per-algorithm 0.01 --seed 7" "$config_out"
  config_out="$(
    unset ALGORITHMS ALGORITHM_RATIO_PER_ALGORITHM WORKLOAD_SEED
    export ALGORITHM_SUITE=0
    bash "$prefix"
  )"
  assert_contains "$size default remains legacy" "ARGS=--enable-algo-pagerank false" "$config_out"
done

# ---------- wrapper integration (medium): ALGORITHMS rejects postgres default before wipe ----------
: >"$WIPE_LOG"
: >"$CMD_LOG"
: >"${CMD_LOG}.falkor-gen"
set +e
err="$(
  env \
    ALGORITHM_SUITE=0 \
    ALGORITHMS=all \
    RUN_FALKOR=1 RUN_FALKOR_2=0 \
    RUN_POSTGRES=1 RUN_MONGO=0 RUN_NEO4J=0 RUN_MEMGRAPH=0 RUN_TIGERGRAPH=0 \
    RESULTS_DIR="$TMP/res-reject" \
    bash "$SCRIPT_DIR/run_medium_benchmark.sh" 2>&1
)"
rc=$?
set -e
assert_eq "medium ALGORITHMS+default-ish postgres fails" "1" "$rc"
assert_contains "medium reject mentions POSTGRES" "RUN_POSTGRES" "$err"
if [[ ! -s "$WIPE_LOG" ]]; then pass "medium reject: no wipe traps"; else fail "medium reject wiped: $(cat "$WIPE_LOG")"; fi
if [[ ! -s "$CMD_LOG" ]]; then pass "medium reject: no cargo yet"; else fail "medium reject ran cargo: $(cat "$CMD_LOG")"; fi

# ---------- wrapper integration: full falkor dual path args + shared query file ----------
# Intercept after generate: cargo run exits 42 on `run`, so load+generate happen.
# But load would call redis-cli wipe earlier — need wipe traps that allow GRAPH.DELETE
# no-op for happy path? Parent said no premature wipe on reject; for happy path wipes are OK
# but we must not touch real redis. Allow redis-cli as no-op success for happy path only.

cat >"$MOCK_PATH/redis-cli" <<'EOF'
#!/usr/bin/env bash
# Allow GRAPH.DELETE / DEL / CONFIG as no-ops (no real data).
exit 0
EOF
chmod +x "$MOCK_PATH/redis-cli"

: >"$WIPE_LOG"
: >"$CMD_LOG"
: >"${CMD_LOG}.falkor-gen"
set +e
# Use small runner (cargo load path; no bulk CSV dependency) to prove dual-endpoint
# generate-queries args. Medium example command is documented for operators separately.
out="$(
  env \
    ALGORITHM_SUITE=0 \
    ALGORITHMS=all \
    ALGORITHM_RATIO_PER_ALGORITHM=0.0025 \
    WORKLOAD_SEED=42 \
    QUERIES_COUNT=20000 \
    WRITE_RATIO=0.05 \
    PARALLEL=8 \
    MPS=2000 \
    RUN_FALKOR=1 RUN_FALKOR_2=1 \
    RUN_POSTGRES=0 RUN_MONGO=0 RUN_NEO4J=0 RUN_MEMGRAPH=0 RUN_TIGERGRAPH=0 \
    RESULTS_DIR="$TMP/res-ok" \
    QUERIES_FILE=medium-algo \
    bash "$SCRIPT_DIR/run_small_benchmark.sh" 2>&1
)"
rc=$?
set -e
# Wrapper stops on cargo run exit 42 after generate
if [[ "$rc" -eq 42 || "$rc" -eq 0 ]]; then pass "dual-falkor completed generate (rc=$rc)"; else fail "dual-falkor rc=$rc out=$out"; fi

gen_lines="$(cat "${CMD_LOG}.falkor-gen" 2>/dev/null || true)"
# Exactly one falkor generate-queries (shared file for both endpoints)
count="$(printf '%s\n' "$gen_lines" | grep -c 'generate-queries' || true)"
assert_eq "one shared falkor generate-queries" "1" "$count"
assert_contains "gen has --algorithms all" "--algorithms all" "$gen_lines"
assert_contains "gen has ratio" "--algorithm-ratio-per-algorithm 0.0025" "$gen_lines"
assert_contains "gen has seed" "--seed 42" "$gen_lines"
assert_contains "gen has write-ratio 0.05" "--write-ratio 0.05" "$gen_lines"
assert_contains "gen has size 20000" "--size 20000" "$gen_lines"
assert_contains "gen shared name medium-algo-falkor" "--name medium-algo-falkor" "$gen_lines"
# Must not pass legacy enable flags on ALGORITHMS path
if [[ "$gen_lines" == *"--enable-algo-pagerank"* ]]; then
  fail "ALGORITHMS path must not pass --enable-algo-*"
else
  pass "ALGORITHMS path omits enable-algo flags"
fi
if grep -aZ 'load' "$CMD_LOG" 2>/dev/null | tr '\0' ' ' | grep -q 'load'; then
  pass "cargo load invoked for falkor path"
elif grep -a 'load' "$CMD_LOG" >/dev/null 2>&1; then
  pass "cargo load present"
else
  # NUL-separated log: search with strings
  if tr '\0' ' ' <"$CMD_LOG" | grep -q ' load '; then pass "cargo load present (nul)"; else fail "missing falkor load"; fi
fi
# Primary + secondary loads should both appear when RUN_FALKOR_2=1
load_count="$(tr '\0' '\n' <"$CMD_LOG" | grep -c 'load' || true)"
if [[ "$load_count" -ge 2 ]]; then pass "both falkor endpoints loaded (load_count=$load_count)"; else fail "expected 2 loads, got $load_count"; fi

# legacy unset ALGORITHMS still uses enable-algo on falkor
: >"${CMD_LOG}.falkor-gen"
: >"$CMD_LOG"
set +e
env \
  ALGORITHM_SUITE=0 \
  RUN_FALKOR=1 RUN_FALKOR_2=0 \
  RUN_POSTGRES=0 RUN_MONGO=0 RUN_NEO4J=0 RUN_MEMGRAPH=0 RUN_TIGERGRAPH=0 \
  ENABLE_ALGO_PAGERANK=0 \
  RESULTS_DIR="$TMP/res-legacy" \
  bash "$SCRIPT_DIR/run_small_benchmark.sh" >/dev/null 2>&1
set -e
leg="$(cat "${CMD_LOG}.falkor-gen" 2>/dev/null || true)"
assert_contains "legacy falkor still enable-algo" "--enable-algo-pagerank false" "$leg"

for f in oltp_algorithm_options.sh test_oltp_algorithm_options.sh run_small_benchmark.sh run_medium_benchmark.sh run_large_benchmark.sh; do
  if bash -n "$SCRIPT_DIR/$f"; then pass "bash -n $f"; else fail "bash -n $f"; fi
done

echo
echo "oltp algorithm option tests: ${PASS} passed, ${FAIL} failed"
[[ "$FAIL" -eq 0 ]]
