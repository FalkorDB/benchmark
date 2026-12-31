[![Cargo Build & Test](https://github.com/FalkorDB/benchmark/actions/workflows/ci.yml/badge.svg)](https://github.com/FalkorDB/benchmark/actions/workflows/ci.yml)
[![Code Coverage](https://github.com/FalkorDB/benchmark/actions/workflows/coverage.yml/badge.svg)](https://github.com/FalkorDB/benchmark/actions/workflows/coverage.yml)
[![codecov](https://codecov.io/gh/FalkorDB/benchmark/graph/badge.svg)](https://codecov.io/gh/FalkorDB/benchmark)
[![License](https://img.shields.io/github/license/falkordb/benchmark.svg)](https://github.com/falkordb/benchmark/blob/master/LICENSE)
[![Discord](https://img.shields.io/discord/1146782921294884966.svg?style=social&logo=discord)](https://discord.com/invite/99y2Ubh6tg)
[![Twitter](https://img.shields.io/twitter/follow/falkordb?style=social)](https://twitter.com/falkordb)

## See the benchmarks ([Click here](https://benchmark.falkordb.com/))
# Key Benchmark Takeaways
## Navigation
- [About the benchmarks](#about-the-benchmarks)
- [System Requirements](#system-requirements)
  - [Prerequisites](#prerequisites)
  - [Installation Steps](#installation-steps)
- [Development](#development)
- [Run the benchmark](#run-the-benchmark)
  - [Run via helper scripts](#run-via-helper-scripts)
  - [CLI workflow](#cli-workflow)
  - [Multi-vendor reports](#multi-vendor-runs-and-per-vendor-comparison-reports-ui)
  - [Per-query latency tracking](#per-query-latency-tracking-for-the-single-view)
  - [Query explanations and samples](#query-explanations-and-samples)
  - [Simulation mode](#run-simulation-to-see-that-the-benchmark-itself-can-sustain-specific-mps-given-a-fixed-latency-on-that-hardware)
- [Data](#data)
- [FAQ](#faq)
- [Grafana and Prometheus](#grafana-and-prometheus)

Get mission-critical performance even under extreme workloads, with response times staying under 140ms at p99, while
competitors struggle with multi-second latencies. Reduce infrastructure costs and improve user experience with
FalkorDB's superior performance profile, requiring fewer resources to handle peak workloads.

| Percentile       | FalkorDB (ms) | Neo4j (ms) | Performance Difference |
|------------------|---------------|------------|------------------------|
| **p50 (median)** | 55.0          | 577.5      | 10.5x faster           |
| **p90**          | 108.0         | 4784.1     | 44.3x faster           |
| **p99**          | 136.2         | 46923.8    | 344.5x faster          |

## About the benchmarks

This benchmark provides comprehensive performance comparisons between FalkorDB and Neo4j graph databases. This benchmark
specifically focuses on aggregate expansion operations, a common workload in graph database applications. The results
indicate FalkorDB's particular strength in maintaining consistent performance under varying workload conditions,
especially crucial for production environments where predictable response times are essential.

## System Requirements

### Prerequisites

- Ubuntu
- Redis server
- build-essential, cmake, m4, automake
- libtool, autoconf, python3
- libomp-dev, libssl-dev
- pkg-config
- Rust toolchain
- SDKman
- unzip, zip

Installation Steps
==================

#### install redis server

```bash
sudo apt-get install lsb-release curl gpg
curl -fsSL https://packages.redis.io/gpg | sudo gpg --dearmor -o /usr/share/keyrings/redis-archive-keyring.gpg
sudo chmod 644 /usr/share/keyrings/redis-archive-keyring.gpg
echo "deb [signed-by=/usr/share/keyrings/redis-archive-keyring.gpg] https://packages.redis.io/deb $(lsb_release -cs) main" | sudo tee /etc/apt/sources.list.d/redis.list
sudo apt-get update
sudo apt-get install redis
```

- stop the redis server `sudo systemctl stop redis-server`
- disable the redis server `sudo systemctl disable redis-server`
- check the redis server status `sudo systemctl status redis-server`

#### install sdkman

- install unzip `sudo apt install unzip zip -y`
- `curl -s "https://get.sdkman.io" | bash`
- load sdkman in the current shell `source "$HOME/.sdkman/bin/sdkman-init.sh"`

#### build falkordb from source

- `git clone --recurse-submodules -j8 https://github.com/FalkorDB/FalkorDB.git`
- `sudo apt install build-essential cmake m4 automake libtool autoconf python3 libomp-dev libssl-dev`
- install rust `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh`
- from FalkorDB root dir run `make`

#### build the benchmark from source

from `~/`

- install pkg-config `sudo apt install pkg-config -y`
- `git clone git@github.com:FalkorDB/benchmark.git`
- `cd benchmark`
- `sdk env install`
- download and unpack neo4j `./scripts/download-neo4j.sh`
- build the benchmark `cargo build --release`
- enable autocomplete `source <(./target/release/benchmark generate-auto-complete bash)`
- copy the falkor shared lib to `cp ~/FalkorDB/bin/linux-x64-release/src/falkordb.so .`

## Development

Automation for this repo is driven by [`just`](https://github.com/casey/just) — run `just --list`
to see every recipe. CI installs `just` and runs these same recipes, so whatever CI checks you can
reproduce locally with the identical command.

Install `just` (`cargo install just` or `brew install just`) and, for coverage,
[`cargo-llvm-cov`](https://github.com/taiki-e/cargo-llvm-cov) (`cargo install cargo-llvm-cov`).
Building the Rust crate also needs `protoc` (`sudo apt-get install -y protobuf-compiler` or
`brew install protobuf`).

### Build, lint and test

```bash
just build            # build all targets/features
just clippy           # strict clippy (warnings denied)
just test             # run the unit + integration test suite
just test-one query_builder  # run a single test by name filter
just ci               # Rust CI: build + clippy + test + wrapper safety tests
```

### Documentation checks

Markdown docs are validated in CI (the `Docs validation` workflow) and locally with the same recipe:

```bash
just doc-check        # all doc checks: links + shell examples
just doc-links        # offline broken-link + anchor check (lychee) over tracked *.md
just doc-shell        # bash -n syntax-check the shell (bash/sh) examples in the docs
```

`just doc-links` runs [`lychee`](https://github.com/lycheeverse/lychee) in `--offline` mode, so it
verifies relative and same-file anchor links without network access (external URLs are skipped to
keep CI stable). It needs the `lychee` binary on your `PATH` — install it locally with
`cargo install lychee` or `brew install lychee` (CI installs it automatically via
`taiki-e/install-action`). Rust code blocks in the docs are compiled as doctests by `just test`
(via `src/doc_examples.rs`). Because doctests are run as well as compiled, fence an example that
should type-check but not execute with `rust,no_run`, and one that should not compile at all with
`rust,ignore` (or a non-Rust language) so it is skipped.

### Code coverage

```bash
just coverage         # generate codecov.json via cargo-llvm-cov
just coverage-html    # open a browsable HTML coverage report
```

Coverage is uploaded to [Codecov](https://codecov.io/gh/FalkorDB/benchmark) by the `coverage`
workflow. Please cover new code with tests and keep coverage high — **patch coverage must stay
≥ 90%** (enforced by `codecov.yml`).

### UI dashboard (`ui/`)

```bash
just ui-install       # npm ci
just ui-lint          # lint
just ui-build         # production build
just ui-dev           # start the dev server
just ui-smoke         # Playwright smoke test (starts its own dev server)
```

### Algorithms in the main multi-worker OLTP workload

Use `ALGORITHMS=all` on the **normal dataset wrappers** to run all ten native
FalkorDB algorithm families alongside the usual OLTP reads and writes, through the
same scheduler, `PARALLEL` workers, `MPS`, metrics, and comparison reports.
**Do not enable `ALGORITHM_SUITE` for this workflow.** A-star remains excluded.

Medium dataset, 20K measured requests, 5% writes, 0.25% per algorithm, comparing
the existing 6.4.0 / 6.4.2 endpoints:

```bash
ALGORITHM_SUITE=0 \
ALGORITHMS=all ALGORITHM_RATIO_PER_ALGORITHM=0.0025 WORKLOAD_SEED=42 \
QUERIES_COUNT=20000 WRITE_RATIO=0.05 QUERY_PROFILE=baseline \
PARALLEL=8 MPS=2000 FALKOR_QUERY_TIMEOUT_MS=20000 \
RUN_FALKOR=1 RUN_FALKOR_2=1 \
FALKOR_ENDPOINT=falkor://127.0.0.1:16420 \
FALKOR_ENDPOINT_2=falkor://127.0.0.1:16422 \
FALKOR_NAME=falkordb-6.4.0 FALKOR_2_NAME=falkordb-6.4.2 \
RUN_NEO4J=0 RUN_MEMGRAPH=0 RUN_POSTGRES=0 RUN_MONGO=0 RUN_TIGERGRAPH=0 \
RESULTS_DIR=Results-medium-640-vs-642-all-algorithms \
./scripts/run_medium_benchmark.sh
```

**This is the normal destructive setup path:** the wrapper resets and loads the
enabled target graphs, then runs and aggregates the comparison using its usual
reporting/publication behavior. Point it only at dedicated benchmark instances.
It generates one serialized FalkorDB query file reused by both versions.
The primary and secondary images/resources must otherwise be configured comparably.

The exact measured mix is **1,000 writes + 18,500 ordinary reads + 50 requests
for each of ten algorithms**. Fractions are relative to all requests, not reads.
Quotas are rounded per family and for writes; oversubscribed totals fail.
The three ordinary shortest-path query families are excluded only in this exact
quota mode because they also invoke SPpaths and would otherwise exceed its budget.
The dedicated `algo_sppaths_summary` accounts for that family instead.

All three wrappers support `ALGORITHMS`, `ALGORITHM_RATIO_PER_ALGORITHM` and
`WORKLOAD_SEED`. Select a subset with e.g. `ALGORITHMS=bfs,wcc,pagerank`.
Unset `ALGORITHMS` to retain legacy four-flag behavior and sampling defaults.
Explicit native selection rejects incompatible enabled vendors and conflicting
legacy enable flags **before** any wipe/load; it does not silently substitute
cross-engine approximations.

Equivalent direct generation (use the ordinary `run` command afterward):

```bash
just run -- generate-queries --vendor falkor --dataset medium --size 20000 \
  --write-ratio 0.05 --algorithms all --algorithm-ratio-per-algorithm 0.0025 \
  --seed 42 --query-profile baseline --name medium-algorithms.jsonl
just run -- run --vendor falkor --name medium-algorithms.jsonl \
  --parallel 8 --mps 2000 --endpoint falkor://127.0.0.1:16420 \
  --results-dir Results-medium-native-640
```

Mixed-write safety:
- Seed-based algorithms select **live** nodes or adjacent node pairs inside each
  read statement, limit seed bindings to one despite duplicate user IDs, and
  tolerate seeds/edges removed by preceding writes. BFS/path expansion is bounded.
- Global algorithms operate on the current `User`/`Friend` graph, without a static
  projection, preselected IDs, or equality checks against pre-run node counts.
- MSF and max-flow use `bench_capacity`, which normal edge creation/update/merge
  statements maintain atomically. Preflight backfills missing capacities, rejects
  nonpositive values, and rejects parallel Friend edges for max-flow. Existing
  edge writes use `MERGE`, preserving the simple-edge invariant; arbitrary external
  parallel-edge writes are outside this supported mutation contract.
- An exhausted seed range or empty graph is recorded as a distinct no-op, not an
  algorithm error or a fast successful algorithm latency sample.
  `benchmark_algorithm_outcomes_total{vendor,query,outcome}` distinguishes
  `executed`, `seedless`, `empty-graph`, `error` and `timeout`. Requested quotas
  count attempts; inspect actual executed/no-op/error counts in the results.
- New workloads carry a `live_algorithm` result-contract marker; historical files
  deserialize with it unset and retain their original queries and result handling.

Normal run archives include the exact `queries.jsonl`, quota/seed metadata in
`meta.json`, and outcomes in `metrics.prom`. `--focus-query` cannot be combined
with exact native algorithm selection. Betweenness sampling seeds are nonzero;
CDLP remains nondeterministic and global algorithms can materially delay writes.
There is **no separate algorithm lane, concurrency cap, or semaphore** in this
workflow: all requests contend through the normal worker pool. At 50 samples per
algorithm, tail percentiles are diagnostic, not statistically stable estimates.
Live validation uses eight workers, a 1,000-request mixed workload with 25% writes,
and adversarial duplicate/deleted seeds on disposable graphs on both 6.4.x versions.

### Standalone native algorithm correctness and isolated checks

For independent correctness/isolated diagnostics, `benchmark algorithms` covers
ten native FalkorDB families: `bfs`, `sppaths`,
`sspaths`, `msf`, `pagerank`, `betweenness`, `harmonic`, `wcc`, `cdlp`, and
`maxflow`. A-star is deferred until server-side support is available. This lane
does not change legacy workload files, engine comparisons, or dashboard defaults.

Run correctness checks without loading Pokec or clearing any existing graph:

```bash
just algorithms --endpoint falkor://127.0.0.1:16422 \
  --mode correctness --results-dir Results-algorithm-correctness
```

The runner discovers procedures, creates uniquely named `bench_algorithms_*`
graphs, checks independent small-graph oracles, then deletes only those owned graphs.
Fixtures include disconnected components, an isolate, filter-excluded labels/types,
weighted paths, and single-/multiple-source flow networks. Missing explicitly
selected procedures fail unless `--skip-unsupported` is used; `all-supported`
records unavailable families as skipped. An empty selection still fails.

Isolated performance runs correctness preflight first, then reads an existing,
indexed `User`/`Friend` graph with positive `bench_capacity` values. It does not
load data or backfill properties implicitly. Start with small datasets and narrow
selections before expensive full-graph algorithms:

```bash
just algorithms --endpoint falkor://127.0.0.1:16422 \
  --mode isolated --graph falkor --algorithms bfs,wcc,pagerank \
  --repetitions 5 --warmups 1 --seed 42 --timeout-ms 20000 \
  --results-dir Results-algorithm-pilot
```

All three size wrappers expose the same early suite path, bypassing their legacy
wipe/load/multi-engine pipeline. The wrapper size is only informational: the graph's
actual counts are recorded, not assumed from its name.

```bash
ALGORITHM_SUITE=1 ALGORITHM_MODE=correctness \
FALKOR_ENDPOINT=falkor://127.0.0.1:16422 \
RESULTS_DIR=Results-algorithm-wrapper ./scripts/run_small_benchmark.sh
```

Suite environment controls are `ALGORITHMS`, `ALGORITHM_MODE`, `ALGORITHM_GRAPH`,
`ALGORITHM_REPETITIONS` (5), `ALGORITHM_WARMUPS` (1), `ALGORITHM_SEED` (42),
`ALGORITHM_TIMEOUT_MS` (20000), `ALGORITHM_PREPARE_WEIGHTED` (0),
`ALGORITHM_SKIP_UNSUPPORTED` (0), and `BINARY` (optional executable; otherwise uses
Cargo release mode). Default mode is `isolated`, graph is `falkor`, selection is
`all-supported`, and concurrency is one in isolated mode. Do not combine suite
selection with enabled legacy `ENABLE_ALGO_*` flags. Without `ALGORITHM_SUITE`,
the wrappers retain their legacy defaults; small/medium now honor `QUERY_PROFILE`.

**Weighted and mixed runs must target a dedicated graph whose name starts with
`bench_algorithms_data_`.** Import a separate copy of the dataset under that key;
the runner does not clone or reset the caller's data. `--prepare-weighted` explicitly
adds version-1 positive synthetic `Friend.bench_weight` (1..97) and `bench_cost`
(1..11), preserving existing capacity values and filling missing capacities (1..20).
Weighted paths and MSF use `bench_weight`; max-flow continues to use capacity.
The original cached inputs and baseline graph remain untouched. These added
properties and mixed writes persist, including after a failed run.

Mixed mode uses **one algorithm worker plus one independent ordinary worker**:
heavy admission never occupies the ordinary worker. It is a synthetic contention
lane, not replay of the legacy OLTP query distribution. Ordinary requests look up
the known-existing seed; writes increment only `User.bench_touch`.

```bash
just algorithms --endpoint falkor://127.0.0.1:16422 \
  --mode mixed --graph bench_algorithms_data_small \
  --algorithms bfs,wcc --requests 1000 --algorithm-share 0.01 \
  --write-ratio 0.05 --allow-mixed-writes --seed 42 \
  --results-dir Results-algorithm-contention
```

Algorithm and write quotas are rounded once against **all requests**, not reads.
The example schedules exactly 10 algorithm requests, 50 writes, and 940 ordinary
reads. Algorithm allocation is by family, rotating variants within each family.
Seeded per-lane ordering is reproducible; concurrent completion order is not.
Wrapper equivalents are `ALGORITHM_REQUESTS`, `ALGORITHM_SHARE`,
`ALGORITHM_WRITE_RATIO`, and `ALGORITHM_ALLOW_MIXED_WRITES`.
Seeds must be nonzero signed-64-bit values; betweenness seed zero is time-based
on the server and is rejected.

Each new results directory receives `algorithms.json`: native module versions and
capabilities, registry/approximation metadata, fixture source snapshots, actual graph
counts/indexes, all case definitions and raw scalar results, separate correctness,
warmup and measurement samples, failures/timeouts, and latency summaries. Small
runs are marked `pilot-only`; p95/p99 require at least 100 successful samples.
Queue admission time and service time are separate. Server wait/execute/report
durations are best-effort graph-scoped diagnostics converted from milliseconds to
microseconds; missing telemetry is not reported as zero.

Any execution or validation failure stops further dispatch. A timeout quarantines
the run and retains owned fixture graph names in its report; client cancellation
is **not** treated as server cancellation. Check server activity/quiescence before
starting another run, and reset only disposable instances you own. Existing results
are never overwritten. Suite archives are not automatically published to the UI.

Algorithm-specific caveats:
- Harmonic centrality is HLL-approximate and directed; tests use score tolerances.
- Betweenness is seeded/sampled; PageRank is iterative; CDLP is nondeterministic.
- WCC/CDLP validate partitions without comparing arbitrary component/community IDs.
- MSF aggregates all trees, including disconnected-component fixtures.
- Max-flow exposes a total, not per-edge flows: known values and independent
  max-flow/min-cut oracles are checked, not unavailable per-edge flow balances.
- Other vendors' similarly named algorithms are not assumed equivalent.

Use `just test-algorithm-wrappers` for non-destructive argument/safety checks.
Unit tests include a local protocol stub; live tests are opt-in:

```bash
ALGORITHM_TEST_ENDPOINTS=falkor://127.0.0.1:16420,falkor://127.0.0.1:16422 \
  just test-one live_native_suite_and_dataset_lifecycle
```

#### run the benchmark
##### run via helper scripts

Use the wrapper scripts in `scripts/` for the fastest end-to-end benchmark activation:

- `scripts/run_small_benchmark.sh`
- `scripts/run_medium_benchmark.sh`
- `scripts/run_large_benchmark.sh`

Each script handles the full pipeline for its dataset size:
1. clears and loads enabled vendors
2. generates vendor-specific query files
3. runs benchmark workloads
4. writes results into a shared `RESULTS_DIR`
5. aggregates UI-ready summaries

Quick start:

```bash
./scripts/run_small_benchmark.sh
./scripts/run_medium_benchmark.sh
./scripts/run_large_benchmark.sh
```

Run only Falkor primary + secondary comparison:

```bash
RUN_FALKOR=1 RUN_FALKOR_2=1 RUN_NEO4J=0 RUN_MEMGRAPH=0 ./scripts/run_medium_benchmark.sh
```

Override workload shape:

```bash
QUERIES_COUNT=25000 WRITE_RATIO=0.05 PARALLEL=10 MPS=3000 ./scripts/run_medium_benchmark.sh
```

Point wrappers to external endpoints:

```bash
FALKOR_ENDPOINT=falkor://127.0.0.1:6379 \
FALKOR_ENDPOINT_2=falkor://127.0.0.1:6800 \
NEO4J_ENDPOINT=neo4j://127.0.0.1:7687 \
MEMGRAPH_ENDPOINT=bolt://127.0.0.1:17687 \
./scripts/run_small_benchmark.sh
```

Common environment knobs:
- vendor toggles: `RUN_FALKOR`, `RUN_FALKOR_2`, `RUN_NEO4J`, `RUN_MEMGRAPH`
- workload controls: `BATCH_SIZE`, `PARALLEL`, `MPS`, `QUERIES_COUNT`, `WRITE_RATIO`, `QUERIES_FILE`
- algorithm toggles: `ENABLE_ALGO_PAGERANK`, `ENABLE_ALGO_MAX_FLOW`, `ENABLE_ALGO_MSF`, `ENABLE_ALGO_HARMONIC`
- output folder: `RESULTS_DIR`
- Falkor timeout tuning (medium/large wrappers): `FALKOR_QUERY_TIMEOUT_MS`

##### CLI workflow

##### Generate the docker compose for prometheus and grafana

```bash
./generate_docker_compose.sh
```

##### Run the docker compose

```bash
docker-compose up
```

The benchmark is a cli tool that can be used to run the benchmarks

```text
➜  cargo run  --bin benchmark -- --help                                                                  git:(prometheus|✚7…3
    
Usage: benchmark <COMMAND>

Commands:
  generate-auto-complete
  load                    load data into the database
  generate-queries        generate a set of queries and store them in a file to be used with the run command
  run                     run the queries generated by the GenerateQueries command against the chosen vendor
  help                    Print this message or the help of the given subcommand(s)

Options:
  -h, --help     Print help
  -V, --version  Print version
```

##### load the data

- `cargo run --release --bin benchmark -- load --vendor falkor -s small`
- `cargo run --release --bin benchmark -- load --vendor neo4j -s small`
- `cargo run --release --bin benchmark -- load --vendor memgraph -s small`
- `cargo run --release --bin benchmark -- load --vendor postgres -s small`
- `cargo run --release --bin benchmark -- load --vendor mongo -s small`
- `cargo run --release --bin benchmark -- load --vendor tigergraph -s small`

NOTE: It is possible to use the load command with externally run vendor endpoint:
- `cargo run --release --bin benchmark -- load --vendor falkor -s small --endpoint falkor://127.0.0.1:6379`
- `cargo run --release --bin benchmark -- load --vendor neo4j -s small --endpoint neo4j://neo4j:benchmark123@127.0.0.1:7687`
- `cargo run --release --bin benchmark -- load --vendor memgraph -s small --endpoint bolt://127.0.0.1:7687`
- `cargo run --release --bin benchmark -- load --vendor postgres -s small --endpoint postgres://postgres:benchmark123@127.0.0.1:5432/postgres`
- `cargo run --release --bin benchmark -- load --vendor mongo -s small --endpoint mongodb://127.0.0.1:27017/benchmark`
- `cargo run --release --bin benchmark -- load --vendor tigergraph -s small --endpoint http://127.0.0.1:9000`

Profile-aware loading (runs additional fixture/index setup when required):
- `cargo run --release --bin benchmark -- load --vendor neo4j -s small --query-profile fixture-dependent`
- `cargo run --release --bin benchmark -- load --vendor memgraph -s small --query-profile fixture-dependent`
- `cargo run --release --bin benchmark -- load --vendor falkor -s small --query-profile fixture-dependent`

NOTE: Postgres, Mongo, and TigerGraph do not support the `fixture-dependent` profile (no
vector/fulltext index equivalent); use `baseline` (default) or `extended-core` instead.

##### create a set of queries to be used with the run command

-

`cargo run --release --bin benchmark -- generate-queries  -s10000000 --dataset small --name=small-readonly --write-ratio 0.0`

NOTE: preparing a smaller run of 1,000,000 queries:

`cargo run --release --bin benchmark -- generate-queries  -s1000000 --dataset small --name=small-readonly --write-ratio 0.0`

Generate with a broader coverage profile:

- `cargo run --release --bin benchmark -- generate-queries -s1000000 --dataset small --name=small-extended --write-ratio 0.0 --vendor neo4j --query-profile extended-core`
- `cargo run --release --bin benchmark -- generate-queries -s1000000 --dataset small --name=small-fixtures --write-ratio 0.0 --vendor memgraph --query-profile fixture-dependent`
- `cargo run --release --bin benchmark -- generate-queries -s1000000 --dataset small --name=small-readonly-postgres --write-ratio 0.0 --vendor postgres --query-profile baseline`
- `cargo run --release --bin benchmark -- generate-queries -s1000000 --dataset small --name=small-readonly-mongo --write-ratio 0.0 --vendor mongo --query-profile baseline`
- `cargo run --release --bin benchmark -- generate-queries -s1000000 --dataset small --name=small-readonly-tigergraph --write-ratio 0.0 --vendor tigergraph --query-profile baseline`

##### run the benchmarks

- `cargo run --release --bin benchmark run --vendor falkor --name small-readonly -p40 --mps 4000`
- `cargo run --release --bin benchmark run --vendor neo4j --name small-readonly -p40 --mps 4000`
- `cargo run --release --bin benchmark run --vendor memgraph --name small-readonly -p40 --mps 4000`
- `cargo run --release --bin benchmark run --vendor postgres --name small-readonly-postgres -p40 --mps 4000`
- `cargo run --release --bin benchmark run --vendor mongo --name small-readonly-mongo -p40 --mps 4000`
- `cargo run --release --bin benchmark run --vendor tigergraph --name small-readonly-tigergraph -p40 --mps 4000`

NOTE: It is possible to use the run command externally run vendor endpoint:
- `cargo run --release --bin benchmark run --vendor falkor --name small-readonly -p40 --mps 4000 --endpoint falkor://127.0.0.1:6379`
- `cargo run --release --bin benchmark run --vendor neo4j --name small-readonly -p40 --mps 4000 --endpoint neo4j://neo4j:benchmark123@127.0.0.1:7687`
- `cargo run --release --bin benchmark run --vendor memgraph --name small-readonly -p40 --mps 4000 --endpoint bolt://127.0.0.1:7687`
- `cargo run --release --bin benchmark run --vendor postgres --name small-readonly-postgres -p40 --mps 4000 --endpoint postgres://postgres:benchmark123@127.0.0.1:5432/postgres`
- `cargo run --release --bin benchmark run --vendor mongo --name small-readonly-mongo -p40 --mps 4000 --endpoint mongodb://127.0.0.1:27017/benchmark`
- `cargo run --release --bin benchmark run --vendor tigergraph --name small-readonly-tigergraph -p40 --mps 4000 --endpoint http://127.0.0.1:9000`

Postgres connection parameters can also be supplied via environment variables
(`POSTGRES_HOST`, `POSTGRES_PORT`, `POSTGRES_USER`, `POSTGRES_PASSWORD`, `POSTGRES_DB`) when no
`--endpoint` is given, defaulting to `127.0.0.1:5432` with database/user `postgres`. A minimal
local Postgres for testing can be started with:

```bash
docker run --rm -d --name benchmark-postgres -e POSTGRES_PASSWORD=benchmark123 -p 5432:5432 postgres:16
```

Postgres is modeled as a plain relational schema (`users`, `friend_edges` tables) rather than
Apache AGE; most Cypher query families have a direct SQL translation, a handful
(`shortest_path`, `shortest_path_with_filter`, `all_shortest_paths_len`, `pattern_cycle`) are
Postgres-only (via recursive CTEs) since MongoDB's `$graphLookup` can't express them, and
algorithm procedures (pageRank/maxFlow/MSF/harmonic) plus vector/fulltext smoke queries have no
SQL equivalent and are always excluded from the Postgres catalog. See
[QUERY_EXPLANATIONS_AND_SAMPLES.md](./QUERY_EXPLANATIONS_AND_SAMPLES.md) for the full capability
matrix and SQL templates.

Mongo connection parameters can also be supplied via environment variables (`MONGO_URI` for a
full connection string, or `MONGO_HOST`/`MONGO_PORT`/`MONGO_USER`/`MONGO_PASSWORD`/`MONGO_DB`)
when no `--endpoint` is given, defaulting to `127.0.0.1:27017` with database `benchmark`. A
minimal local MongoDB for testing can be started with:

```bash
docker run --rm -d --name benchmark-mongo -p 27017:27017 mongo:7
```

Mongo is modeled as two collections, `users` and `friend_edges`, traversed with `$graphLookup`;
most Cypher query families have a direct aggregation-pipeline translation, but `shortest_path`,
`shortest_path_with_filter`, `all_shortest_paths_len`, and `pattern_cycle` are Postgres-only
(`$graphLookup` returns an unordered reachable set and cannot enumerate distinct paths or verify
cyclic patterns), and algorithm procedures plus vector/fulltext smoke queries have no aggregation
equivalent and are always excluded from the Mongo catalog. `temporal_spatial_roundtrip` requires
MongoDB 6.0+ (uses the `$documents` aggregation stage). See
[QUERY_EXPLANATIONS_AND_SAMPLES.md](./QUERY_EXPLANATIONS_AND_SAMPLES.md) for the full capability
matrix and aggregation-pipeline templates.

TigerGraph connection parameters can also be supplied via environment variables
(`TIGERGRAPH_GSQL_PORT`, `TIGERGRAPH_USERNAME`, `TIGERGRAPH_PASSWORD`) when no `--endpoint` is
given; the `--endpoint` value is the REST++ endpoint (default `http://127.0.0.1:9000`), and the
GSQL server port defaults to `14240` (override via `TIGERGRAPH_GSQL_PORT`), with default
user/password `tigergraph`/`tigergraph`. A minimal local TigerGraph Community Edition for testing
can be started with:

```bash
docker run -d -p 14022:22 -p 9000:9000 -p 14240:14240 --name benchmark-tigergraph --ulimit nofile=1000000:1000000 -t tigergraph/community:latest
```

TigerGraph is modeled as a native property graph (`User` vertex type, `Friend` edge type) with
pre-installed GSQL queries invoked over the REST++ API, rather than per-request query text. Most
baseline/phase-1 families have a direct GSQL translation, and unlike Postgres/Mongo it natively
supports the shortest-path/cycle family (`shortest_path`, `shortest_path_with_filter`,
`all_shortest_paths_len`, `pattern_cycle`) as well as all four algorithm procedures
(`algo_pagerank_summary`, `algo_max_flow_single_pair`, `algo_msf_summary`,
`algo_harmonic_summary`) directly in GSQL. Vector/fulltext smoke queries and
`entity_path_introspection` have no equivalent and are always excluded from the TigerGraph
catalog. See [QUERY_EXPLANATIONS_AND_SAMPLES.md](./QUERY_EXPLANATIONS_AND_SAMPLES.md) for the full
capability matrix and GSQL templates.

##### multi-vendor runs and per-vendor comparison reports (UI)

The benchmark is designed to run the same workload against multiple vendors and then generate a **pairwise comparison report**.

1) Run each vendor into the same results directory (so it contains `Results-.../<vendor>/{meta.json,metrics.prom}`):

- `cargo run --release --bin benchmark -- run --vendor falkor --name small-readonly -p40 --mps 4000 --results-dir Results-YYMMDD-HH:MM`
- `cargo run --release --bin benchmark -- run --vendor neo4j --name small-readonly -p40 --mps 4000 --results-dir Results-YYMMDD-HH:MM`
- `cargo run --release --bin benchmark -- run --vendor memgraph --name small-readonly -p40 --mps 4000 --results-dir Results-YYMMDD-HH:MM`
- `cargo run --release --bin benchmark -- run --vendor postgres --name small-readonly-postgres -p40 --mps 4000 --results-dir Results-YYMMDD-HH:MM`
- `cargo run --release --bin benchmark -- run --vendor mongo --name small-readonly-mongo -p40 --mps 4000 --results-dir Results-YYMMDD-HH:MM`
- `cargo run --release --bin benchmark -- run --vendor tigergraph --name small-readonly-tigergraph -p40 --mps 4000 --results-dir Results-YYMMDD-HH:MM`

2) Aggregate into UI-ready JSON summaries:

- `cargo run --release --bin benchmark -- aggregate --results-dir Results-YYMMDD-HH:MM --out-dir ui/public/summaries`

This produces:

- `ui/public/summaries/neo4j_vs_falkordb.json`
- `ui/public/summaries/memgraph_vs_falkordb.json`
- `ui/public/summaries/postgres_vs_falkordb.json`
- `ui/public/summaries/mongo_vs_falkordb.json`
- `ui/public/summaries/tigergraph_vs_falkordb.json`

AWS instance comparisons (e.g. Graviton vs Intel for FalkorDB runs stored under `aws-tests/`):

- `cargo run --release --bin benchmark -- aggregate-aws-tests --aws-tests-dir aws-tests --out-path ui/public/summaries/aws_tests_falkor_graviton_vs_intel.json`

3) Open the UI:

- `cd ui && npm install && npm run dev`

The comparison pages load only the relevant vendor pair:

- `/neo4j` compares Neo4j vs FalkorDB
- `/memgraph` compares Memgraph vs FalkorDB
- `/postgres` compares Postgres vs FalkorDB
- `/mongo` compares Mongo vs FalkorDB
- `/tigergraph` compares TigerGraph vs FalkorDB

##### memory measurements

FalkorDB and Neo4j use the same RAM sampler during `run` (and FalkorDB
`run-multi`). It captures an initial reading, periodic readings at a nominal
two-second interval, and a final reading before saving results. Collection is
best-effort and bounded by command timeouts. The peak is the largest **observed
sample**, not an operating-system high-water mark; short-lived spikes can be missed.

- For an explicit loopback endpoint, a unique Docker container is resolved by its
  exact published host port. Both engines then use Docker-reported container
  working-set memory, labeled `container-working-set`. This includes all processes
  inside the container, not only the database: use equivalent engine-only images
  when comparing database overhead.
- `FALKOR_DOCKER_CONTAINER` and `NEO4J_DOCKER_CONTAINER` explicitly select a container
  on the active Docker daemon. These overrides take precedence over PID settings.
- For native processes, set `FALKOR_MEMORY_PID` and `NEO4J_MEMORY_PID` to the exact
  database PIDs. Their RSS is recorded in bytes, labeled `process-rss`. No unrelated
  host process is selected by name for the canonical RAM measurement.
- Remote endpoints without an explicit matching local measurement target, ambiguous
  ports, failed collection and missing metrics produce **N/A**, never a fabricated
  zero or a substitute dataset-size estimate.

`metrics.prom` exports `benchmark_memory_usage_bytes`, `benchmark_memory_peak_bytes`
and `benchmark_memory_samples`, labeled by `vendor` (`falkor` or `neo4j`) and
`source`. Summaries expose `result.memory` with `source`, `current-bytes`,
`peak-bytes`, `samples` and `sample-interval-ms`. The compatibility `ram-usage`
string uses MiB/GiB for canonical readings and `N/A` when unavailable.

The dashboard and PDF compare measured RAM peaks only when every selected run has
the same source and sampling interval. Legacy `ram-usage` strings have unknown
scope and are shown separately as unverified; historical missing measurements
cannot be reconstructed by re-aggregating them. `base-dataset-bytes` remains
separate store-footprint information (measured where available, otherwise an
estimate), never a RAM bar or memory-efficiency ratio.

Neo4j's `neo4j_jvm_heap_used_bytes` and `neo4j_jvm_nonheap_used_bytes` are separate
JMX component readings. They support both direct `value.used` and nested
`value.properties.used` responses. Their sum excludes page cache and other native
allocations and is **not** total Neo4j RAM. FalkorDB graph/allocator/RSS component
metrics likewise remain diagnostics, separate from the comparable sampled peak.

Neo4j workload queries use a single client deadline for connection acquisition,
query execution and complete result streaming. Set `NEO4J_QUERY_TIMEOUT_MS` to a
positive integer in milliseconds (default: `60000`). Stream errors count as
failures, and expired deadlines count as timeouts; workers continue so final RAM
and query metrics can be saved even if the server runs out of heap. Optional JMX
collections have a separate ten-second deadline so an unavailable JMX endpoint
cannot indefinitely block final results. A client timeout is not proof that the
server has stopped the query or rolled back its writes.

##### FalkorDB server telemetry

The collector reads `Wait duration`, `Execution duration`, and `Report duration`
from `telemetry{falkor}` in **milliseconds**. It exports per-query-type averages
as `falkordb_telemetry_wait_us`, `falkordb_telemetry_exec_us`, and
`falkordb_telemetry_report_us` in **microseconds** (milliseconds × 1,000), rounded
after averaging. The aggregator converts these to the dashboard summary's
`telemetry_for_type` fields `wait-ms`, `exec-ms`, and `report-ms` by dividing by
1,000.

These are best-effort averages over captured server telemetry records, not
cumulative time or CPU usage. Server execution-phase elapsed time can include
lock waits; it must not be interpreted as CPU time.

Collectors before this units correction multiplied the server values by
1,000,000 instead of 1,000, inflating these three metrics and their summary
fields by 1,000×. Historical artifacts are not rewritten, and re-aggregation
alone does not fix their already-scaled metrics. Use a rebuilt runner for new
measurements. Client latency percentiles, throughput, and error counts are
unaffected by this correction.

##### per-query latency tracking (for the "single" view)

Workloads generated by `generate-queries` embed a stable `q_id` and a query catalog (mapping id -> query name). During `run`, the benchmark exports per-query latency percentiles (P10..P99) into `metrics.prom` and the aggregator emits them under `result.histogram_for_type`.

Important: if you change the query set/metrics, regenerate the workload file before running:

- `cargo run --release --bin benchmark -- generate-queries --dataset small -s1000000 --name small-readonly --write-ratio 0.0`

##### helper script

For convenience wrappers that load data, regenerate queries, run workloads, and aggregate UI summaries, see:

- `scripts/run_small_benchmark.sh`
- `scripts/run_medium_benchmark.sh`
- `scripts/run_large_benchmark.sh`

##### query explanations and samples

For the maintained query catalog guide (including phase-1 additions and sample Cypher), see:

- `QUERY_EXPLANATIONS_AND_SAMPLES.md`

##### run simulation to see that the benchmark itself can sustain specific mps given a fixed latency on that hardware

For example, simulate 40 clients that send at 5000 messages per seconds with latency of one millisecond per call.

- `cargo run --release --bin benchmark run --vendor falkor --name small -p40 --mps 5000 --simulate 1`

### Data

The data is based on https://www.kaggle.com/datasets/wolfram77/graphs-snap-soc-pokec
licensed: https://creativecommons.org/licenses/by/4.0/

## FAQ

### System Requirements

**Q: What are the minimum system requirements?**  
A: FalkorDB requires a Linux/Unix system with 4GB RAM minimum. For production environments, 16GB RAM is recommended.

### Installation & Setup

**Q: Can I run FalkorDB without Redis?**  
A: No, FalkorDB requires Redis 6.2 or higher as it operates as a Redis module.

### Development

**Q: Which query language does FalkorDB use?**  
A: FalkorDB uses the Cypher query language, similar to Neo4j, making migration straightforward.

### Data Management

**Q: Does FalkorDB support data persistence?**  
A: Yes, through Redis persistence mechanisms (RDB/AOF). Additional persistence options are in development.

### Integration

**Q: Does FalkorDB support common programming languages?**  
A: Yes, through FalkorDB has set of clients in all these programming langauges and more
see [official clients](https://docs.falkordb.com/clients.html)

### Production Use

**Q: Is FalkorDB production-ready?**  
A: Yes, FalkorDB is stable for production use, being a continuation of the battle-tested RedisGraph codebase.

### Troubleshooting

**Q: What should I do if I get "libgomp.so.1: cannot open shared object file"?**  
A: Install OpenMP:

- Ubuntu: `apt-get install libgomp1`
- RHEL/CentOS: `yum install libgomp`
- OSX: `brew install libomp`

### Migration

**Q: Can I migrate from Neo4j to FalkorDB?**  
A: Yes, FalkorDB supports the Cypher query language, making migration from Neo4j straightforward. Migration tools are in
development.

### Grafana and Prometheus

- Accessing grafana http://localhost:3000
- Accessing prometheus http://localhost:9090
- sum by (vendor, spawn_id)  (rate(operations_total{vendor="falkor"}[1m]))
  redis
- rate(redis_commands_processed_total{instance=~"redis-exporter:9121"}[1m])
- redis_connected_clients{instance=~"redis-exporter:9121"}
- topk(5, irate(redis_commands_total{instance=~"redis-exporter:9121"} [1m]))
- redis_blocked_clients
- redis_commands_total
- redis_commands_failed_calls_total
- redis_commands_latencies_usec_count
- redis_commands_rejected_calls_total
- redis_io_threaded_reads_processed
- redis_io_threaded_writes_processed
- redis_io_threads_active
- redis_memory_max_bytes
- redis_memory_used_bytes
- redis_memory_used_peak_bytes
- redis_memory_used_vm_total
- redis_process_id
  =======


