#!/usr/bin/env bash
# Mocked tests for algorithm-suite wrapper dispatch.
#
# Proves, without touching real databases or running cargo/benchmark:
#   1. ALGORITHM_SUITE=1 exits before any wipe/load (no redis-cli / cypher-shell /
#      neo4j / docker / cargo side effects beyond the mocked BINARY).
#   2. Exact coordinated CLI argv propagation (defaults + overrides).
#   3. Legacy path remains selected when ALGORITHM_SUITE is unset (suite helper
#      is a no-op; we do not execute full legacy runners).
#   4. Contradictory ENABLE_ALGO_*=1 with ALGORITHM_SUITE=1 fails.
#   5. ALGORITHM_MODE=mixed is forwarded (sequential); write ack / write_ratio=0 notes.
#   6. QUERY_PROFILE env precedence for small/medium (IN_SCRIPT empty).
#   7. A-star ids rejected in ALGORITHMS lists.
#   8. ALGORITHM_REQUESTS/SHARE/WRITE_RATIO/ALLOW_MIXED_WRITES/SKIP_UNSUPPORTED args.
#
# Usage:
#   scripts/test_algorithm_suite_wrappers.sh
set -euo pipefail

SCRIPT_DIR="$( cd "$( dirname "${BASH_SOURCE[0]}" )" &> /dev/null && pwd )"
ROOT="$( cd "${SCRIPT_DIR}/.." &> /dev/null && pwd )"
PASS=0
FAIL=0
TMP_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/algo-suite-wrapper-tests.XXXXXX")"
trap 'rm -rf "$TMP_ROOT"' EXIT

note() { printf '  · %s\n' "$*"; }
pass() { PASS=$((PASS + 1)); printf 'PASS  %s\n' "$*"; }
fail() { FAIL=$((FAIL + 1)); printf 'FAIL  %s\n' "$*" >&2; }

assert_eq() {
  local label="$1" expected="$2" actual="$3"
  if [[ "$expected" == "$actual" ]]; then
    pass "$label"
  else
    fail "$label (expected=$(printf %q "$expected") actual=$(printf %q "$actual"))"
  fi
}

assert_contains() {
  local label="$1" needle="$2" haystack="$3"
  if [[ "$haystack" == *"$needle"* ]]; then
    pass "$label"
  else
    fail "$label (missing $(printf %q "$needle") in $(printf %q "$haystack"))"
  fi
}

assert_file_absent_or_empty() {
  local label="$1" path="$2"
  if [[ ! -s "$path" ]]; then
    pass "$label"
  else
    fail "$label (file not empty: $(cat "$path"))"
  fi
}

# --- mock BINARY that records argv; never talks to a DB ---
MOCK_BIN="$TMP_ROOT/mock-benchmark"
cat > "$MOCK_BIN" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
# Record raw argv (NUL-separated) and a human-readable line.
outdir="${MOCK_BENCHMARK_OUT:?MOCK_BENCHMARK_OUT unset}"
printf '%s\0' "$@" > "$outdir/argv.nul"
{
  printf 'argc=%s\n' "$#"
  i=1
  for a in "$@"; do
    printf 'arg[%s]=%s\n' "$i" "$a"
    i=$((i + 1))
  done
} > "$outdir/argv.txt"
# Detect accidental wipe-ish tokens in our own argv (should never appear).
for a in "$@"; do
  case "$a" in
    GRAPH.DELETE|DETACH|DELETE|wipe|--force)
      echo "mock-benchmark refused wipe-like token: $a" >&2
      exit 99
      ;;
  esac
done
exit 0
EOF
chmod +x "$MOCK_BIN"

# --- trap binaries that must never run on the suite path ---
MOCK_PATH="$TMP_ROOT/mock-path"
mkdir -p "$MOCK_PATH"
WIPE_LOG="$TMP_ROOT/wipe-attempts.log"
: > "$WIPE_LOG"

make_wipe_trap() {
  local name="$1"
  cat > "$MOCK_PATH/$name" <<EOF
#!/usr/bin/env bash
echo "WIPE_TRAP ${name}: \$*" >> "$WIPE_LOG"
echo "unexpected call to ${name} during algorithm suite path: \$*" >&2
exit 97
EOF
  chmod +x "$MOCK_PATH/$name"
}

for cmd in redis-cli cypher-shell neo4j neo4j-admin docker cargo python3 mgconsole; do
  make_wipe_trap "$cmd"
done

# Prefer mocks on PATH; BINARY still points at mock-benchmark so cargo is unused.
export PATH="$MOCK_PATH:/usr/bin:/bin:/usr/sbin:/sbin"

run_wrapper_suite() {
  local wrapper="$1"
  local outdir="$2"
  shift 2
  mkdir -p "$outdir"
  : > "$WIPE_LOG"
  rm -f "$outdir/argv.txt" "$outdir/argv.nul"
  (
    export MOCK_BENCHMARK_OUT="$outdir"
    export BINARY="$MOCK_BIN"
    export ALGORITHM_SUITE=1
    # Ensure legacy multi-engine toggles cannot matter: suite exits first.
    export RUN_FALKOR=1 RUN_NEO4J=1 RUN_MEMGRAPH=1 RUN_POSTGRES=1 RUN_MONGO=1 RUN_TIGERGRAPH=1
    # Remaining args are KEY=value pairs exported into the wrapper environment.
    local pair
    for pair in "$@"; do
      export "$pair"
    done
    bash "$SCRIPT_DIR/$wrapper"
  )
}

# ---------- 1) defaults + no wipes for all three sizes ----------
for size_wrapper in run_small_benchmark.sh run_medium_benchmark.sh run_large_benchmark.sh; do
  out="$TMP_ROOT/defaults-$size_wrapper"
  note "suite defaults via $size_wrapper"
  run_wrapper_suite "$size_wrapper" "$out" \
    "FALKOR_ENDPOINT=falkor://127.0.0.1:6379" \
    "RESULTS_DIR=$out/results" \
    >/dev/null

  assert_file_absent_or_empty "no wipe traps ($size_wrapper)" "$WIPE_LOG"

  got="$(tr '\0' '\n' < "$out/argv.nul" | paste -sd' ' -)"
  assert_eq "argv head ($size_wrapper)" \
    "algorithms --endpoint falkor://127.0.0.1:6379 --algorithms all-supported --mode isolated --graph falkor --repetitions 5 --warmups 1 --seed 42 --timeout-ms 20000 --results-dir $out/results --requests 1000 --algorithm-share 0.01 --write-ratio 0.05" \
    "$got"
done

# ---------- 2) exact override propagation + prepare-weighted + skip ----------
out="$TMP_ROOT/overrides"
run_wrapper_suite run_small_benchmark.sh "$out" \
  "FALKOR_ENDPOINT=falkor://10.0.0.5:6380" \
  "ALGORITHMS=pagerank,bfs,wcc" \
  "ALGORITHM_MODE=correctness" \
  "ALGORITHM_GRAPH=algo-fixture-tiny" \
  "ALGORITHM_REPETITIONS=3" \
  "ALGORITHM_WARMUPS=2" \
  "ALGORITHM_SEED=42" \
  "ALGORITHM_TIMEOUT_MS=12345" \
  "RESULTS_DIR=$out/results-custom" \
  "ALGORITHM_REQUESTS=500" \
  "ALGORITHM_SHARE=0.02" \
  "ALGORITHM_WRITE_RATIO=0" \
  "ALGORITHM_SKIP_UNSUPPORTED=1" \
  "ALGORITHM_PREPARE_WEIGHTED=1" \
  >/dev/null

got="$(tr '\0' '\n' < "$out/argv.nul" | paste -sd' ' -)"
assert_eq "override argv" \
  "algorithms --endpoint falkor://10.0.0.5:6380 --algorithms pagerank,bfs,wcc --mode correctness --graph algo-fixture-tiny --repetitions 3 --warmups 2 --seed 42 --timeout-ms 12345 --results-dir $out/results-custom --requests 500 --algorithm-share 0.02 --write-ratio 0 --skip-unsupported --prepare-weighted" \
  "$got"
assert_file_absent_or_empty "no wipe traps (overrides)" "$WIPE_LOG"

# ---------- 3) contradictory legacy flags fail ----------
out="$TMP_ROOT/contradict"
set +e
err="$(
  run_wrapper_suite run_medium_benchmark.sh "$out" \
    "ENABLE_ALGO_PAGERANK=1" "RESULTS_DIR=$out/results" \
    2>&1
)"
rc=$?
set -e
assert_eq "contradictory ENABLE_ALGO_PAGERANK exit" "1" "$rc"
assert_contains "contradictory message" "cannot be combined" "$err"
if [[ -f "$out/argv.txt" ]]; then
  fail "contradictory path must not invoke BINARY"
else
  pass "contradictory path did not invoke BINARY"
fi

# ---------- 4) mixed mode forwarded (write_ratio=0; no allow needed) ----------
out="$TMP_ROOT/mixed-ro"
run_wrapper_suite run_large_benchmark.sh "$out" \
  "ALGORITHM_MODE=mixed" \
  "ALGORITHM_WRITE_RATIO=0" \
  "ALGORITHM_REQUESTS=200" \
  "ALGORITHM_SHARE=0.1" \
  "RESULTS_DIR=$out/results" \
  >/dev/null
got="$(tr '\0' '\n' < "$out/argv.nul" | paste -sd' ' -)"
assert_eq "mixed write_ratio=0 argv" \
  "algorithms --endpoint falkor://127.0.0.1:6379 --algorithms all-supported --mode mixed --graph falkor --repetitions 5 --warmups 1 --seed 42 --timeout-ms 20000 --results-dir $out/results --requests 200 --algorithm-share 0.1 --write-ratio 0" \
  "$got"
assert_file_absent_or_empty "no wipe traps (mixed-ro)" "$WIPE_LOG"

# ---------- 4b) mixed with writes acknowledged ----------
out="$TMP_ROOT/mixed-writes"
run_wrapper_suite run_small_benchmark.sh "$out" \
  "ALGORITHM_MODE=mixed" \
  "ALGORITHM_ALLOW_MIXED_WRITES=1" \
  "ALGORITHM_WRITE_RATIO=0.05" \
  "RESULTS_DIR=$out/results" \
  >/dev/null
got="$(tr '\0' '\n' < "$out/argv.nul" | paste -sd' ' -)"
assert_eq "mixed allow writes argv" \
  "algorithms --endpoint falkor://127.0.0.1:6379 --algorithms all-supported --mode mixed --graph falkor --repetitions 5 --warmups 1 --seed 42 --timeout-ms 20000 --results-dir $out/results --requests 1000 --algorithm-share 0.01 --write-ratio 0.05 --allow-mixed-writes" \
  "$got"
assert_file_absent_or_empty "no wipe traps (mixed-writes)" "$WIPE_LOG"

# ---------- 4c) mixed with default write_ratio still forwards (runner validates ack) ----------
out="$TMP_ROOT/mixed-no-ack"
set +e
err="$(
  run_wrapper_suite run_medium_benchmark.sh "$out" \
    "ALGORITHM_MODE=mixed" "RESULTS_DIR=$out/results" \
    2>&1
)"
rc=$?
set -e
assert_eq "mixed without ack still invokes BINARY (runner validates)" "0" "$rc"
assert_contains "mixed without ack warns" "without ALGORITHM_ALLOW_MIXED_WRITES" "$err"
got="$(tr '\0' '\n' < "$out/argv.nul" | paste -sd' ' -)"
assert_contains "mixed without ack still has mode mixed" "--mode mixed" "$got"
if [[ "$got" == *"--allow-mixed-writes"* ]]; then
  fail "mixed without ack must not pass --allow-mixed-writes"
else
  pass "mixed without ack omits --allow-mixed-writes"
fi

# ---------- 5) A-star list rejected ----------
out="$TMP_ROOT/astar"
set +e
err="$(
  run_wrapper_suite run_small_benchmark.sh "$out" \
    "ALGORITHMS=pagerank,astar" "RESULTS_DIR=$out/results" \
    2>&1
)"
rc=$?
set -e
assert_eq "astar exit" "1" "$rc"
assert_contains "astar message" "A-star is out of scope" "$err"

# ---------- 6) ALGORITHM_SUITE unset → helper does not dispatch ----------
# Source helper only; ensure maybe_run returns 1 and does not call BINARY.
out="$TMP_ROOT/legacy-helper"
mkdir -p "$out"
: > "$WIPE_LOG"
rm -f "$out/argv.txt"
(
  # shellcheck source=algorithm_suite.sh
  source "$SCRIPT_DIR/algorithm_suite.sh"
  unset ALGORITHM_SUITE || true
  export BINARY="$MOCK_BIN"
  export MOCK_BENCHMARK_OUT="$out"
  set +e
  algorithm_suite_maybe_run_and_exit "small"
  rc=$?
  set -e
  echo "$rc" > "$out/rc"
)
assert_eq "unset ALGORITHM_SUITE helper rc" "1" "$(cat "$out/rc")"
if [[ -f "$out/argv.txt" ]]; then
  fail "unset ALGORITHM_SUITE must not invoke BINARY"
else
  pass "unset ALGORITHM_SUITE did not invoke BINARY"
fi

# ---------- 7) QUERY_PROFILE precedence (small + medium) ----------
# Extract the profile-resolution block without executing wipe/load by running a
# tiny sourced fragment that mirrors the fixed IN_SCRIPT_QUERY_PROFILE=\"\" logic.
profile_check() {
  local script="$1"
  local expected="$2"
  local qp_env="$3"
  # shellcheck disable=SC2034
  local IN_SCRIPT_QUERY_PROFILE=""
  # Pull the actual assignment from the script to ensure it stayed empty.
  local assign
  assign="$(grep -E '^IN_SCRIPT_QUERY_PROFILE=' "$SCRIPT_DIR/$script" | head -1)"
  assert_eq "$script IN_SCRIPT_QUERY_PROFILE assignment" 'IN_SCRIPT_QUERY_PROFILE=""' "$assign"

  if [[ -n "$IN_SCRIPT_QUERY_PROFILE" ]]; then
    QUERY_PROFILE="$IN_SCRIPT_QUERY_PROFILE"
  else
    QUERY_PROFILE=${qp_env:-baseline}
  fi
  assert_eq "$script QUERY_PROFILE with env=$qp_env" "$expected" "$QUERY_PROFILE"
}

profile_check run_small_benchmark.sh extended-core extended-core
profile_check run_medium_benchmark.sh fixture-dependent fixture-dependent
profile_check run_small_benchmark.sh baseline ""
profile_check run_large_benchmark.sh baseline ""

# large already had empty IN_SCRIPT; confirm still empty
assign_large="$(grep -E '^IN_SCRIPT_QUERY_PROFILE=' "$SCRIPT_DIR/run_large_benchmark.sh" | head -1)"
assert_eq "large IN_SCRIPT_QUERY_PROFILE assignment" 'IN_SCRIPT_QUERY_PROFILE=""' "$assign_large"

# ---------- 8) no secret/full-argv logging in helper ----------
if grep -E 'Invoking:|ALGORITHM_SUITE_CMD\[\*|ALGORITHM_SUITE_ARGS\[\*|echo.*--endpoint' "$SCRIPT_DIR/algorithm_suite.sh" >/dev/null; then
  fail "algorithm_suite.sh must not log full invocation/endpoint"
else
  pass "algorithm_suite.sh does not log full invocation/endpoint"
fi
if grep -q 'bench_algorithms_data_' "$SCRIPT_DIR/algorithm_suite.sh"; then
  pass "mutation graph prefix bench_algorithms_data_ documented"
else
  fail "missing bench_algorithms_data_ mutation graph comment"
fi

# ---------- 9) bash -n syntax on owned scripts ----------
for f in algorithm_suite.sh run_small_benchmark.sh run_medium_benchmark.sh run_large_benchmark.sh test_algorithm_suite_wrappers.sh; do
  if bash -n "$SCRIPT_DIR/$f"; then
    pass "bash -n $f"
  else
    fail "bash -n $f"
  fi
done

# ---------- 10) header comments no longer claim ENABLE_ALGO default 1 ----------
for f in run_small_benchmark.sh run_medium_benchmark.sh; do
  if grep -E 'ENABLE_ALGO_.*(default: 1)' "$SCRIPT_DIR/$f" >/dev/null; then
    fail "$f still claims ENABLE_ALGO default: 1"
  else
    pass "$f ENABLE_ALGO header defaults are not 1"
  fi
done

# ---------- summary ----------
echo
echo "algorithm suite wrapper tests: ${PASS} passed, ${FAIL} failed (root=$ROOT)"
if [[ "$FAIL" -ne 0 ]]; then
  exit 1
fi
exit 0
