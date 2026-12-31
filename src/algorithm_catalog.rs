//! FalkorDB algorithm catalog: 10 in-scope families (no A*), tiny fixtures,
//! correctness case templates/oracles, and Pokec-oriented performance cases.
//!
//! Public API (lead wires `pub mod algorithm_catalog` in `lib.rs`):
//! - [`registry`], [`correctness_cases`], [`performance_cases`],
//!   [`fixture_query`], [`validate`]
//!
//! Execution is out of scope here: the runner issues raw non-compact
//! `GRAPH.QUERY` and converts scalar rows to `Vec<Vec<serde_json::Value>>`.
//!
//! # Feasibility limitations (6.4.x, verified)
//! - **No `algo.AStar`** on inspected images; excluded from registry/cases.
//! - **`algo.maxFlow`** yields only `maxFlow` (no per-edge `flow` list) — conservation
//!   is validated via capacity cut bounds / independent Edmonds–Karp reference, not edge flows.
//! - **`algo.HarmonicCentrality`** is HLL-approximate; oracles use wide score bands + reachable.
//! - **`algo.labelPropagation` (CDLP)** community IDs are unstable; oracles use partition
//!   membership / size multisets, not raw IDs.
//! - **`algo.betweenness`** is sampled; seeded tiny fixtures can be exact, large graphs are approximate.
//! - **`algo.pageRank`** is iterative numerical (damping); treat as `"iterative"` not exact math.
//! - **BFS** visited `nodes` list excludes the start node on 6.4.x.
//! - **SPpaths/SSpaths** weight key is `weightProp` (not `weightAttribute`); MSF uses
//!   `weightAttribute` + `objective: minimize|maximize`.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

// ─────────────────────────────────────────────────────────────────────────────
// Public types
// ─────────────────────────────────────────────────────────────────────────────

/// Canonical algorithm family descriptor for capability/selection plumbing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct AlgorithmDescriptor {
    pub id: &'static str,
    pub procedure: &'static str,
    /// `"exact"`, `"approximate"`, or `"nondeterministic"`.
    pub approximation: &'static str,
}

/// One executable algorithm case (correctness or performance).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Case {
    pub id: String,
    pub algorithm: String,
    /// Fixture id for correctness graphs; empty string for Pokec performance cases.
    pub fixture: String,
    pub query: String,
    pub expected: Expected,
    /// When set (typically by the lead for performance runs), node-coverage
    /// checks can require `count(node) == eligible_node_count`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eligible_node_count: Option<u64>,
}

/// Independent oracle / shape contract for [`validate`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Expected {
    /// Exact scalar row matrix (order-sensitive as returned by the case query).
    Exact { rows: Vec<Vec<Value>> },
    /// Empty result set (e.g. unreachable pair).
    Empty,
    /// Row-count bounds plus optional per-cell checks (approx / performance).
    Summary {
        min_rows: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_rows: Option<usize>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        cells: Vec<CellCheck>,
    },
    /// Partition equality ignoring unstable component/community IDs.
    /// Query must return `(entity_id, part_id)` rows (see `id_col` / `part_col`).
    /// `groups` lists expected member-id sets (order-insensitive within/across groups).
    Partitions {
        id_col: usize,
        part_col: usize,
        groups: Vec<Vec<i64>>,
    },
}

/// A single cell constraint evaluated against converted scalar rows.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum CellCheck {
    Eq {
        row: usize,
        col: usize,
        value: Value,
    },
    Approx {
        row: usize,
        col: usize,
        value: f64,
        abs_tol: f64,
    },
    Range {
        row: usize,
        col: usize,
        min: f64,
        max: f64,
    },
    Finite {
        row: usize,
        col: usize,
    },
    Gte {
        row: usize,
        col: usize,
        value: f64,
    },
    /// Compare cell to `case.eligible_node_count` (lead-injected coverage).
    EqEligible {
        row: usize,
        col: usize,
    },
}

/// Disposable named-graph fixture definition (creation Cypher + counts).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct FixtureSpec {
    pub id: &'static str,
    /// Embedded `CREATE ...` fixture source, including its descriptive comments.
    pub create_cypher: &'static str,
    pub expected_node_count: u64,
    pub expected_edge_count: u64,
}

// ─────────────────────────────────────────────────────────────────────────────
// Registry (10 families; A* excluded)
// ─────────────────────────────────────────────────────────────────────────────

/// All in-scope algorithm families available on inspected FalkorDB 6.4.x images.
pub fn registry() -> Vec<AlgorithmDescriptor> {
    vec![
        AlgorithmDescriptor {
            id: "bfs",
            procedure: "algo.BFS",
            approximation: "exact",
        },
        AlgorithmDescriptor {
            id: "sppaths",
            procedure: "algo.SPpaths",
            approximation: "exact",
        },
        AlgorithmDescriptor {
            id: "sspaths",
            procedure: "algo.SSpaths",
            approximation: "exact",
        },
        AlgorithmDescriptor {
            id: "msf",
            procedure: "algo.MSF",
            approximation: "exact",
        },
        AlgorithmDescriptor {
            id: "pagerank",
            procedure: "algo.pageRank",
            approximation: "iterative",
        },
        AlgorithmDescriptor {
            id: "betweenness",
            procedure: "algo.betweenness",
            approximation: "approximate",
        },
        AlgorithmDescriptor {
            id: "harmonic",
            procedure: "algo.HarmonicCentrality",
            approximation: "approximate",
        },
        AlgorithmDescriptor {
            id: "wcc",
            procedure: "algo.WCC",
            approximation: "exact",
        },
        AlgorithmDescriptor {
            id: "cdlp",
            procedure: "algo.labelPropagation",
            approximation: "nondeterministic",
        },
        AlgorithmDescriptor {
            id: "maxflow",
            procedure: "algo.maxFlow",
            approximation: "exact",
        },
    ]
}

// ─────────────────────────────────────────────────────────────────────────────
// Fixtures
// ─────────────────────────────────────────────────────────────────────────────

const FIXTURE_CORE_CYPHER: &str = include_str!("../fixtures/algorithms/core.cypher");

const FIXTURE_FLOW_MULTI_CYPHER: &str = include_str!("../fixtures/algorithms/flow_multi.cypher");

const FIXTURE_FILTER_CYPHER: &str = include_str!("../fixtures/algorithms/filter.cypher");

const FIXTURE_CHAIN_CYPHER: &str = include_str!("../fixtures/algorithms/chain.cypher");

const FIXTURE_WEIGHTED_PATHS_CYPHER: &str =
    include_str!("../fixtures/algorithms/weighted_paths.cypher");

const FIXTURE_COMMUNITIES_CYPHER: &str = include_str!("../fixtures/algorithms/communities.cypher");

/// All deterministic tiny fixtures owned by this catalog.
pub fn fixtures() -> Vec<FixtureSpec> {
    vec![
        FixtureSpec {
            id: "core",
            create_cypher: FIXTURE_CORE_CYPHER,
            expected_node_count: 6,
            expected_edge_count: 4,
        },
        FixtureSpec {
            id: "flow_multi",
            create_cypher: FIXTURE_FLOW_MULTI_CYPHER,
            expected_node_count: 5,
            expected_edge_count: 4,
        },
        FixtureSpec {
            id: "filter",
            create_cypher: FIXTURE_FILTER_CYPHER,
            expected_node_count: 5,
            expected_edge_count: 5,
        },
        FixtureSpec {
            id: "chain",
            create_cypher: FIXTURE_CHAIN_CYPHER,
            expected_node_count: 5,
            expected_edge_count: 4,
        },
        FixtureSpec {
            id: "weighted_paths",
            create_cypher: FIXTURE_WEIGHTED_PATHS_CYPHER,
            expected_node_count: 3,
            expected_edge_count: 3,
        },
        FixtureSpec {
            id: "communities",
            create_cypher: FIXTURE_COMMUNITIES_CYPHER,
            expected_node_count: 6,
            expected_edge_count: 6,
        },
    ]
}

/// Look up fixture creation SQL and expected node/edge counts by id.
pub fn fixture_query(fixture_id: &str) -> Option<FixtureSpec> {
    fixtures().into_iter().find(|f| f.id == fixture_id)
}

// ─────────────────────────────────────────────────────────────────────────────
// Case builders
// ─────────────────────────────────────────────────────────────────────────────

fn case(
    id: &str,
    algorithm: &str,
    fixture: &str,
    query: &str,
    expected: Expected,
) -> Case {
    Case {
        id: id.to_string(),
        algorithm: algorithm.to_string(),
        fixture: fixture.to_string(),
        query: query.to_string(),
        expected,
        eligible_node_count: None,
    }
}

fn case_with_eligible(
    id: &str,
    algorithm: &str,
    fixture: &str,
    query: &str,
    expected: Expected,
    eligible_node_count: Option<u64>,
) -> Case {
    let mut c = case(id, algorithm, fixture, query, expected);
    c.eligible_node_count = eligible_node_count;
    c
}

fn exact_row(values: Vec<Value>) -> Expected {
    Expected::Exact { rows: vec![values] }
}

fn exact_rows(rows: Vec<Vec<Value>>) -> Expected {
    Expected::Exact { rows }
}

fn num_i(v: i64) -> Value {
    json!(v)
}

fn num_f(v: f64) -> Value {
    // Prefer integers when exact so JSON matches redis integer scalars.
    if v.fract() == 0.0 && v.abs() < (i64::MAX as f64) {
        json!(v as i64)
    } else {
        json!(v)
    }
}

/// Tiny-graph correctness cases covering all 10 families (no A*).
pub fn correctness_cases() -> Vec<Case> {
    let mut cases = Vec::with_capacity(40);

    // ── BFS ───────────────────────────────────────────────────────────────
    // BFS node list excludes the start node (verified on 6.4.x).
    cases.push(case(
        "bfs_core_depth2",
        "bfs",
        "core",
        "MATCH (s:AlgoNode {algo_id: 1}) \
         CALL algo.BFS(s, 2, 'ALGO_LINK') \
         YIELD nodes, edges \
         RETURN size(nodes) AS node_count, size(edges) AS edge_count",
        exact_row(vec![num_i(2), num_i(2)]),
    ));
    cases.push(case(
        "bfs_chain_depth4",
        "bfs",
        "chain",
        "MATCH (s:AlgoNode {algo_id: 1}) \
         CALL algo.BFS(s, 4, 'ALGO_LINK') \
         YIELD nodes, edges \
         RETURN size(nodes) AS node_count, size(edges) AS edge_count",
        exact_row(vec![num_i(4), num_i(4)]),
    ));
    cases.push(case(
        "bfs_filter_rel_type",
        "bfs",
        "filter",
        "MATCH (s:AlgoNode {algo_id: 1}) \
         CALL algo.BFS(s, 3, 'ALGO_LINK') \
         YIELD nodes \
         RETURN size(nodes) AS node_count",
        // visits AlgoNode 2,3 and Noise 10 via ALGO_LINK → 3 nodes
        exact_row(vec![num_i(3)]),
    ));

    // ── SPpaths ───────────────────────────────────────────────────────────
    cases.push(case(
        "sppaths_core_unweighted",
        "sppaths",
        "core",
        "MATCH (s:AlgoNode {algo_id: 1}), (t:AlgoNode {algo_id: 3}) \
         CALL algo.SPpaths({ \
           sourceNode: s, targetNode: t, \
           relTypes: ['ALGO_LINK'], relDirection: 'outgoing', pathCount: 1 \
         }) \
         YIELD path \
         RETURN length(path) AS path_len",
        exact_row(vec![num_i(1)]),
    ));
    cases.push(case(
        "sppaths_core_unreachable",
        "sppaths",
        "core",
        "MATCH (s:AlgoNode {algo_id: 1}), (t:AlgoNode {algo_id: 6}) \
         CALL algo.SPpaths({ \
           sourceNode: s, targetNode: t, \
           relTypes: ['ALGO_LINK'], relDirection: 'outgoing', pathCount: 1 \
         }) \
         YIELD path \
         RETURN length(path) AS path_len",
        Expected::Empty,
    ));
    cases.push(case(
        "sppaths_weighted_min_weight",
        "sppaths",
        "weighted_paths",
        "MATCH (s:AlgoNode {algo_id: 1}), (t:AlgoNode {algo_id: 3}) \
         CALL algo.SPpaths({ \
           sourceNode: s, targetNode: t, \
           relTypes: ['ALGO_LINK'], relDirection: 'outgoing', \
           pathCount: 1, weightProp: 'bench_weight' \
         }) \
         YIELD path, pathWeight \
         RETURN length(path) AS path_len, pathWeight AS path_weight",
        exact_row(vec![num_i(2), num_i(4)]),
    ));
    cases.push(case(
        "sppaths_cost_constraint",
        "sppaths",
        "weighted_paths",
        "MATCH (s:AlgoNode {algo_id: 1}), (t:AlgoNode {algo_id: 3}) \
         CALL algo.SPpaths({ \
           sourceNode: s, targetNode: t, \
           relTypes: ['ALGO_LINK'], relDirection: 'outgoing', \
           pathCount: 1, weightProp: 'bench_weight', \
           costProp: 'bench_cost', maxCost: 5 \
         }) \
         YIELD path, pathWeight, pathCost \
         RETURN length(path) AS path_len, pathWeight AS path_weight, pathCost AS path_cost",
        // only direct edge satisfies maxCost 5 (cost 1); weight 10
        exact_row(vec![num_i(1), num_i(10), num_i(1)]),
    ));
    cases.push(case(
        "sppaths_filter_unweighted",
        "sppaths",
        "filter",
        "MATCH (s:AlgoNode {algo_id: 1}), (t:AlgoNode {algo_id: 3}) \
         CALL algo.SPpaths({ \
           sourceNode: s, targetNode: t, \
           relTypes: ['ALGO_LINK'], relDirection: 'outgoing', pathCount: 1 \
         }) \
         YIELD path \
         RETURN length(path) AS path_len",
        exact_row(vec![num_i(2)]),
    ));
    cases.push(case(
        "sppaths_chain_length",
        "sppaths",
        "chain",
        "MATCH (s:AlgoNode {algo_id: 1}), (t:AlgoNode {algo_id: 5}) \
         CALL algo.SPpaths({ \
           sourceNode: s, targetNode: t, \
           relTypes: ['ALGO_LINK'], relDirection: 'outgoing', pathCount: 1 \
         }) \
         YIELD path \
         RETURN length(path) AS path_len",
        exact_row(vec![num_i(4)]),
    ));

    // ── SSpaths ───────────────────────────────────────────────────────────
    cases.push(case(
        "sspaths_core_bounded",
        "sspaths",
        "core",
        "MATCH (s:AlgoNode {algo_id: 1}) \
         CALL algo.SSpaths({ \
           sourceNode: s, relTypes: ['ALGO_LINK'], relDirection: 'outgoing', \
           pathCount: 10, maxLen: 3 \
         }) \
         YIELD path \
         RETURN count(path) AS path_count, min(length(path)) AS min_len, max(length(path)) AS max_len",
        exact_row(vec![num_i(3), num_i(1), num_i(2)]),
    ));
    cases.push(case(
        "sspaths_weighted",
        "sspaths",
        "weighted_paths",
        "MATCH (s:AlgoNode {algo_id: 1}) \
         CALL algo.SSpaths({ \
           sourceNode: s, relTypes: ['ALGO_LINK'], relDirection: 'outgoing', \
           pathCount: 5, maxLen: 3, weightProp: 'bench_weight' \
         }) \
         YIELD path, pathWeight \
         RETURN count(path) AS path_count, min(pathWeight) AS min_w, max(pathWeight) AS max_w",
        // SSpaths enumerates up to pathCount paths (not only global shortest): weights 2,10,4
        exact_row(vec![num_i(3), num_i(2), num_i(10)]),
    ));
    cases.push(case(
        "sspaths_chain_to_end",
        "sspaths",
        "chain",
        "MATCH (s:AlgoNode {algo_id: 1}) \
         CALL algo.SSpaths({ \
           sourceNode: s, relTypes: ['ALGO_LINK'], relDirection: 'outgoing', \
           pathCount: 10, maxLen: 4 \
         }) \
         YIELD path \
         RETURN count(path) AS path_count, max(length(path)) AS max_len",
        exact_row(vec![num_i(4), num_i(4)]),
    ));

    // ── MSF ───────────────────────────────────────────────────────────────
    // MSF yields one row per tree; aggregate forest edges and weight.
    cases.push(case(
        "msf_core_minimize",
        "msf",
        "core",
        "CALL algo.MSF({ \
           nodeLabels: ['AlgoNode'], relationshipTypes: ['ALGO_LINK'], \
           weightAttribute: 'bench_weight', objective: 'minimize' \
         }) \
         YIELD edges \
         RETURN sum(size(edges)) AS forest_edges, \
                sum(reduce(t = 0.0, e IN edges | t + toFloat(e.bench_weight))) AS total_weight",
        exact_row(vec![num_i(3), num_i(7)]),
    ));
    cases.push(case(
        "msf_core_maximize",
        "msf",
        "core",
        "CALL algo.MSF({ \
           nodeLabels: ['AlgoNode'], relationshipTypes: ['ALGO_LINK'], \
           weightAttribute: 'bench_weight', objective: 'maximize' \
         }) \
         YIELD edges \
         RETURN sum(size(edges)) AS forest_edges, \
                sum(reduce(t = 0.0, e IN edges | t + toFloat(e.bench_weight))) AS total_weight",
        exact_row(vec![num_i(3), num_i(11)]),
    ));

    // ── PageRank ──────────────────────────────────────────────────────────
    cases.push(case(
        "pagerank_core_coverage",
        "pagerank",
        "core",
        "CALL algo.pageRank('AlgoNode', 'ALGO_LINK') \
         YIELD node, score \
         RETURN count(node) AS node_count, sum(score) AS score_sum, max(score) AS max_score",
        Expected::Summary {
            min_rows: 1,
            max_rows: Some(1),
            cells: vec![
                CellCheck::Eq {
                    row: 0,
                    col: 0,
                    value: num_i(6),
                },
                CellCheck::Approx {
                    row: 0,
                    col: 1,
                    value: 1.0,
                    abs_tol: 1e-5,
                },
                CellCheck::Range {
                    row: 0,
                    col: 2,
                    min: 0.0,
                    max: 1.0,
                },
                CellCheck::Finite { row: 0, col: 2 },
            ],
        },
    ));
    // Per-node scores ordered by algo_id — unit tests compare to independent power-iteration.
    cases.push(case(
        "pagerank_core_scores_ordered",
        "pagerank",
        "core",
        "CALL algo.pageRank('AlgoNode', 'ALGO_LINK') \
         YIELD node, score \
         RETURN node.algo_id AS algo_id, score \
         ORDER BY algo_id",
        Expected::Summary {
            min_rows: 6,
            max_rows: Some(6),
            cells: vec![
                CellCheck::Eq {
                    row: 0,
                    col: 0,
                    value: num_i(1),
                },
                CellCheck::Eq {
                    row: 5,
                    col: 0,
                    value: num_i(6),
                },
                CellCheck::Finite { row: 0, col: 1 },
                CellCheck::Finite { row: 1, col: 1 },
                CellCheck::Finite { row: 2, col: 1 },
                CellCheck::Finite { row: 3, col: 1 },
                CellCheck::Finite { row: 4, col: 1 },
                CellCheck::Finite { row: 5, col: 1 },
                CellCheck::Range {
                    row: 0,
                    col: 1,
                    min: 0.0,
                    max: 1.0,
                },
                CellCheck::Range {
                    row: 1,
                    col: 1,
                    min: 0.0,
                    max: 1.0,
                },
                CellCheck::Range {
                    row: 2,
                    col: 1,
                    min: 0.0,
                    max: 1.0,
                },
                CellCheck::Range {
                    row: 3,
                    col: 1,
                    min: 0.0,
                    max: 1.0,
                },
                CellCheck::Range {
                    row: 4,
                    col: 1,
                    min: 0.0,
                    max: 1.0,
                },
                CellCheck::Range {
                    row: 5,
                    col: 1,
                    min: 0.0,
                    max: 1.0,
                },
            ],
        },
    ));
    cases.push(case(
        "pagerank_filter_scope",
        "pagerank",
        "filter",
        "CALL algo.pageRank('AlgoNode', 'ALGO_LINK') \
         YIELD node, score \
         RETURN count(node) AS node_count, sum(score) AS score_sum",
        Expected::Summary {
            min_rows: 1,
            max_rows: Some(1),
            cells: vec![
                CellCheck::Eq {
                    row: 0,
                    col: 0,
                    value: num_i(3),
                },
                CellCheck::Approx {
                    row: 0,
                    col: 1,
                    value: 1.0,
                    abs_tol: 1e-5,
                },
            ],
        },
    ));

    // ── Betweenness ───────────────────────────────────────────────────────
    cases.push(case(
        "betweenness_chain_seeded",
        "betweenness",
        "chain",
        "CALL algo.betweenness({ \
           nodeLabels: ['AlgoNode'], relationshipTypes: ['ALGO_LINK'], \
           samplingSize: 5, samplingSeed: 7 \
         }) \
         YIELD node, score \
         RETURN node.algo_id AS algo_id, score \
         ORDER BY algo_id",
        // Verified on 6.4.x with samplingSize=5, samplingSeed=7
        exact_rows(vec![
            vec![num_i(1), num_i(0)],
            vec![num_i(2), num_i(3)],
            vec![num_i(3), num_i(4)],
            vec![num_i(4), num_i(3)],
            vec![num_i(5), num_i(0)],
        ]),
    ));
    cases.push(case(
        "betweenness_core_coverage",
        "betweenness",
        "core",
        "CALL algo.betweenness({ \
           nodeLabels: ['AlgoNode'], relationshipTypes: ['ALGO_LINK'], \
           samplingSize: 6, samplingSeed: 1 \
         }) \
         YIELD node, score \
         RETURN count(node) AS node_count, max(score) AS max_score, sum(score) AS sum_score",
        Expected::Summary {
            min_rows: 1,
            max_rows: Some(1),
            cells: vec![
                CellCheck::Eq {
                    row: 0,
                    col: 0,
                    value: num_i(6),
                },
                CellCheck::Finite { row: 0, col: 1 },
                CellCheck::Gte {
                    row: 0,
                    col: 1,
                    value: 0.0,
                },
                CellCheck::Finite { row: 0, col: 2 },
            ],
        },
    ));

    // ── Harmonic (approximate HLL) ────────────────────────────────────────
    cases.push(case(
        "harmonic_chain_summary",
        "harmonic",
        "chain",
        "CALL algo.HarmonicCentrality({ \
           nodeLabels: ['AlgoNode'], relationshipTypes: ['ALGO_LINK'] \
         }) \
         YIELD node, score, reachable \
         RETURN count(node) AS node_count, max(score) AS max_score, max(reachable) AS max_reachable",
        Expected::Summary {
            min_rows: 1,
            max_rows: Some(1),
            cells: vec![
                CellCheck::Eq {
                    row: 0,
                    col: 0,
                    value: num_i(5),
                },
                // Alice-like source ~2.08 on chain; allow HLL tolerance
                // HLL-based approx: tolerate wider band than exact harmonic
                CellCheck::Range {
                    row: 0,
                    col: 1,
                    min: 1.0,
                    max: 4.0,
                },
                CellCheck::Gte {
                    row: 0,
                    col: 2,
                    value: 3.0,
                },
            ],
        },
    ));
    cases.push(case(
        "harmonic_core_coverage",
        "harmonic",
        "core",
        "CALL algo.HarmonicCentrality({ \
           nodeLabels: ['AlgoNode'], relationshipTypes: ['ALGO_LINK'] \
         }) \
         YIELD node, score \
         RETURN count(node) AS node_count, max(score) AS max_score",
        Expected::Summary {
            min_rows: 1,
            max_rows: Some(1),
            cells: vec![
                CellCheck::Eq {
                    row: 0,
                    col: 0,
                    value: num_i(6),
                },
                CellCheck::Range {
                    row: 0,
                    col: 1,
                    min: 0.5,
                    max: 4.5,
                },
                CellCheck::Finite { row: 0, col: 1 },
            ],
        },
    ));

    // ── WCC ───────────────────────────────────────────────────────────────
    cases.push(case(
        "wcc_core_components",
        "wcc",
        "core",
        "CALL algo.WCC({ \
           nodeLabels: ['AlgoNode'], relationshipTypes: ['ALGO_LINK'] \
         }) \
         YIELD node, componentId \
         RETURN count(DISTINCT componentId) AS components, count(node) AS nodes",
        exact_row(vec![num_i(3), num_i(6)]),
    ));
    // Full partitions by algo_id (component IDs ignored by Partitions validator).
    cases.push(case(
        "wcc_core_partitions",
        "wcc",
        "core",
        "CALL algo.WCC({ \
           nodeLabels: ['AlgoNode'], relationshipTypes: ['ALGO_LINK'] \
         }) \
         YIELD node, componentId \
         RETURN node.algo_id AS algo_id, componentId AS part \
         ORDER BY algo_id",
        Expected::Partitions {
            id_col: 0,
            part_col: 1,
            groups: vec![vec![1, 2, 3], vec![4, 5], vec![6]],
        },
    ));
    cases.push(case(
        "wcc_filter_scope",
        "wcc",
        "filter",
        "CALL algo.WCC({ \
           nodeLabels: ['AlgoNode'], relationshipTypes: ['ALGO_LINK'] \
         }) \
         YIELD node, componentId \
         RETURN count(node) AS nodes, count(DISTINCT componentId) AS components",
        exact_row(vec![num_i(3), num_i(1)]),
    ));
    cases.push(case(
        "wcc_chain_single",
        "wcc",
        "chain",
        "CALL algo.WCC({ \
           nodeLabels: ['AlgoNode'], relationshipTypes: ['ALGO_LINK'] \
         }) \
         YIELD node, componentId \
         RETURN count(DISTINCT componentId) AS components, count(node) AS nodes",
        exact_row(vec![num_i(1), num_i(5)]),
    ));

    // ── CDLP / labelPropagation ───────────────────────────────────────────
    cases.push(case(
        "cdlp_core_coverage",
        "cdlp",
        "core",
        "CALL algo.labelPropagation({ \
           nodeLabels: ['AlgoNode'], relationshipTypes: ['ALGO_LINK'], \
           maxIterations: 20 \
         }) \
         YIELD node, communityId \
         RETURN count(node) AS nodes, count(DISTINCT communityId) AS communities",
        Expected::Summary {
            min_rows: 1,
            max_rows: Some(1),
            cells: vec![
                CellCheck::Eq {
                    row: 0,
                    col: 0,
                    value: num_i(6),
                },
                CellCheck::Range {
                    row: 0,
                    col: 1,
                    min: 1.0,
                    max: 6.0,
                },
            ],
        },
    ));
    cases.push(case(
        "cdlp_chain_coverage",
        "cdlp",
        "chain",
        "CALL algo.labelPropagation({ \
           nodeLabels: ['AlgoNode'], relationshipTypes: ['ALGO_LINK'], \
           maxIterations: 20 \
         }) \
         YIELD node, communityId \
         RETURN count(node) AS nodes, count(DISTINCT communityId) AS communities",
        Expected::Summary {
            min_rows: 1,
            max_rows: Some(1),
            cells: vec![
                CellCheck::Eq {
                    row: 0,
                    col: 0,
                    value: num_i(5),
                },
                CellCheck::Range {
                    row: 0,
                    col: 1,
                    min: 1.0,
                    max: 5.0,
                },
            ],
        },
    ));
    // Controlled two-triangle fixture: stable community count (not raw IDs).
    cases.push(case(
        "cdlp_communities_two_clusters",
        "cdlp",
        "communities",
        "CALL algo.labelPropagation({ \
           nodeLabels: ['AlgoNode'], relationshipTypes: ['ALGO_LINK'], \
           maxIterations: 20 \
         }) \
         YIELD node, communityId \
         WITH communityId, count(node) AS sz \
         RETURN count(communityId) AS communities, min(sz) AS min_sz, max(sz) AS max_sz, sum(sz) AS nodes",
        exact_row(vec![num_i(2), num_i(3), num_i(3), num_i(6)]),
    ));
    // Membership without relying on raw community IDs: triangles {1,2,3} and {4,5,6}.
    cases.push(case(
        "cdlp_communities_membership",
        "cdlp",
        "communities",
        "CALL algo.labelPropagation({ \
           nodeLabels: ['AlgoNode'], relationshipTypes: ['ALGO_LINK'], \
           maxIterations: 20 \
         }) \
         YIELD node, communityId \
         WITH collect({id: node.algo_id, c: communityId}) AS rows \
         WITH rows, \
              head([x IN rows WHERE x.id = 1 | x.c]) AS c1, \
              head([x IN rows WHERE x.id = 2 | x.c]) AS c2, \
              head([x IN rows WHERE x.id = 3 | x.c]) AS c3, \
              head([x IN rows WHERE x.id = 4 | x.c]) AS c4, \
              head([x IN rows WHERE x.id = 5 | x.c]) AS c5, \
              head([x IN rows WHERE x.id = 6 | x.c]) AS c6 \
         RETURN \
           CASE WHEN c1 = c2 AND c2 = c3 THEN 1 ELSE 0 END AS triangle_a_together, \
           CASE WHEN c4 = c5 AND c5 = c6 THEN 1 ELSE 0 END AS triangle_b_together, \
           CASE WHEN c1 <> c4 THEN 1 ELSE 0 END AS triangles_separated",
        exact_row(vec![num_i(1), num_i(1), num_i(1)]),
    ));
    cases.push(case(
        "cdlp_communities_partitions",
        "cdlp",
        "communities",
        "CALL algo.labelPropagation({ \
           nodeLabels: ['AlgoNode'], relationshipTypes: ['ALGO_LINK'], \
           maxIterations: 20 \
         }) \
         YIELD node, communityId \
         RETURN node.algo_id AS algo_id, communityId AS part \
         ORDER BY algo_id",
        Expected::Partitions {
            id_col: 0,
            part_col: 1,
            groups: vec![vec![1, 2, 3], vec![4, 5, 6]],
        },
    ));

    // ── Max-flow ──────────────────────────────────────────────────────────
    cases.push(case(
        "maxflow_core_single_pair_13",
        "maxflow",
        "core",
        "MATCH (s:AlgoNode {algo_id: 1}), (t:AlgoNode {algo_id: 3}) \
         CALL algo.maxFlow({ \
           sourceNodes: [s], targetNodes: [t], \
           relationshipTypes: ['ALGO_LINK'], capacityProperty: 'bench_capacity' \
         }) \
         YIELD maxFlow \
         RETURN toFloat(maxFlow) AS max_flow",
        exact_row(vec![num_f(13.0)]),
    ));
    // Capacity cut bounds: src out=18, sink in=13; max-flow equals min-cut 13.
    cases.push(case(
        "maxflow_core_mincut_bounds",
        "maxflow",
        "core",
        "MATCH (s:AlgoNode {algo_id: 1})-[out:ALGO_LINK]->() \
         WITH s, sum(toFloat(out.bench_capacity)) AS src_out \
         MATCH (t:AlgoNode {algo_id: 3})<-[inc:ALGO_LINK]-() \
         WITH s, t, src_out, sum(toFloat(inc.bench_capacity)) AS sink_in \
         CALL algo.maxFlow({ \
           sourceNodes: [s], targetNodes: [t], \
           relationshipTypes: ['ALGO_LINK'], capacityProperty: 'bench_capacity' \
         }) \
         YIELD maxFlow \
         RETURN toFloat(maxFlow) AS max_flow, src_out, sink_in, \
                CASE WHEN toFloat(maxFlow) <= src_out AND toFloat(maxFlow) <= sink_in THEN 1 ELSE 0 END AS respects_cuts",
        exact_row(vec![num_f(13.0), num_f(18.0), num_f(13.0), num_i(1)]),
    ));
    cases.push(case(
        "maxflow_multi_sources_sinks",
        "maxflow",
        "flow_multi",
        "MATCH (s1:AlgoNode {algo_id: 1}), (s2:AlgoNode {algo_id: 2}), \
                (t1:AlgoNode {algo_id: 4}), (t2:AlgoNode {algo_id: 5}) \
         CALL algo.maxFlow({ \
           sourceNodes: [s1, s2], targetNodes: [t1, t2], \
           relationshipTypes: ['ALGO_LINK'], capacityProperty: 'bench_capacity' \
         }) \
         YIELD maxFlow \
         RETURN toFloat(maxFlow) AS max_flow",
        exact_row(vec![num_f(10.0)]),
    ));
    cases.push(case(
        "maxflow_multi_single_pair",
        "maxflow",
        "flow_multi",
        "MATCH (s1:AlgoNode {algo_id: 1}), (t1:AlgoNode {algo_id: 4}) \
         CALL algo.maxFlow({ \
           sourceNodes: [s1], targetNodes: [t1], \
           relationshipTypes: ['ALGO_LINK'], capacityProperty: 'bench_capacity' \
         }) \
         YIELD maxFlow \
         RETURN toFloat(maxFlow) AS max_flow",
        exact_row(vec![num_f(5.0)]),
    ));

    cases
}

/// Pokec-oriented performance/smoke cases (`:User` / `:Friend`).
///
/// `expected` is shape/range only — not an exact structural oracle unless
/// `eligible_node_count` is provided (lead injects live graph eligible size).
/// `fixture` is empty; the runner targets the live Pokec graph key.
/// Every case is written to return **at least one** compact scalar row.
pub fn performance_cases(
    source: i64,
    target: i64,
    weighted: bool,
    seed: u64,
) -> Vec<Case> {
    performance_cases_with_eligible(source, target, weighted, seed, None)
}

/// Convenience wrapper: inject eligible node count for global coverage checks.
/// Prefer this when the lead knows live `:User` cardinality up front.
pub fn performance_cases_with_counts(
    source: i64,
    target: i64,
    weighted: bool,
    seed: u64,
    eligible_node_count: u64,
) -> Vec<Case> {
    performance_cases_with_eligible(source, target, weighted, seed, Some(eligible_node_count))
}

/// Like [`performance_cases`], with optional eligible node coverage for validators.
pub fn performance_cases_with_eligible(
    source: i64,
    target: i64,
    weighted: bool,
    seed: u64,
    eligible_node_count: Option<u64>,
) -> Vec<Case> {
    let mut cases = Vec::with_capacity(12);
    let fixture = "";

    // Weighted Pokec prep (`--prepare-weighted`) sets Friend.bench_weight / bench_cost.
    // Use bench_weight for path/MSF weight; capacity remains for max-flow only.
    let weight_clause = if weighted {
        ", weightProp: 'bench_weight'"
    } else {
        ""
    };
    let cost_clause = if weighted {
        ", costProp: 'bench_cost'"
    } else {
        ""
    };
    let msf_weight = if weighted {
        "weightAttribute: 'bench_weight', "
    } else {
        ""
    };

    cases.push(case(
        "perf_bfs",
        "bfs",
        fixture,
        &format!(
            "MATCH (s:User {{id: {source}}}) \
             CALL algo.BFS(s, 2, 'Friend') \
             YIELD nodes, edges \
             RETURN size(nodes) AS node_count, size(edges) AS edge_count"
        ),
        Expected::Summary {
            min_rows: 1,
            max_rows: Some(1),
            cells: vec![
                CellCheck::Gte {
                    row: 0,
                    col: 0,
                    value: 0.0,
                },
                CellCheck::Gte {
                    row: 0,
                    col: 1,
                    value: 0.0,
                },
            ],
        },
    ));

    // Runner supplies a known-reachable (source,target) pair. Direction matches
    // Cypher binding: sourceNode=s, targetNode=t (not the legacy reversed binding).
    cases.push(case_with_eligible(
        "perf_sppaths",
        "sppaths",
        fixture,
        &format!(
            "MATCH (s:User {{id: {source}}}) WITH s LIMIT 1 \
             MATCH (t:User {{id: {target}}}) WITH s, t LIMIT 1 \
             CALL algo.SPpaths({{ \
               sourceNode: s, targetNode: t, \
               relTypes: ['Friend'], relDirection: 'outgoing', \
               pathCount: 1, maxLen: 8{weight_clause} \
             }}) \
             YIELD path \
             RETURN count(path) AS path_count, min(length(path)) AS path_len"
        ),
        Expected::Summary {
            min_rows: 1,
            max_rows: Some(1),
            cells: vec![
                CellCheck::Eq {
                    row: 0,
                    col: 0,
                    value: num_i(1),
                },
                CellCheck::Gte {
                    row: 0,
                    col: 1,
                    value: 1.0,
                },
                CellCheck::Range {
                    row: 0,
                    col: 1,
                    min: 1.0,
                    max: 8.0,
                },
            ],
        },
        eligible_node_count,
    ));

    if weighted {
        cases.push(case_with_eligible(
            "perf_sppaths_cost_constrained",
            "sppaths",
            fixture,
            &format!(
                "MATCH (s:User {{id: {source}}}) WITH s LIMIT 1 \
                 MATCH (t:User {{id: {target}}}) WITH s, t LIMIT 1 \
                 CALL algo.SPpaths({{ \
                   sourceNode: s, targetNode: t, \
                   relTypes: ['Friend'], relDirection: 'outgoing', \
                   pathCount: 1, maxLen: 8, weightProp: 'bench_weight'{cost_clause}, maxCost: 50 \
                 }}) \
                 YIELD path, pathCost \
                 RETURN count(path) AS path_count, min(pathCost) AS path_cost"
            ),
            Expected::Summary {
                min_rows: 1,
                max_rows: Some(1),
                cells: vec![CellCheck::Gte {
                    row: 0,
                    col: 0,
                    value: 0.0,
                }],
            },
            eligible_node_count,
        ));
    }

    cases.push(case(
        "perf_sspaths",
        "sspaths",
        fixture,
        &format!(
            "MATCH (s:User {{id: {source}}}) WITH s LIMIT 1 \
             CALL algo.SSpaths({{ \
               sourceNode: s, relTypes: ['Friend'], relDirection: 'outgoing', \
               pathCount: 5, maxLen: 3{weight_clause} \
             }}) \
             YIELD path \
             RETURN count(path) AS path_count"
        ),
        Expected::Summary {
            min_rows: 1,
            max_rows: Some(1),
            cells: vec![CellCheck::Gte {
                row: 0,
                col: 0,
                value: 0.0,
            }],
        },
    ));

    cases.push(case_with_eligible(
        "perf_msf",
        "msf",
        fixture,
        &format!(
            "CALL algo.MSF({{ \
               nodeLabels: ['User'], relationshipTypes: ['Friend'], \
               {msf_weight}objective: 'minimize' \
             }}) \
             YIELD edges \
             RETURN sum(size(edges)) AS forest_edges"
        ),
        Expected::Summary {
            min_rows: 1,
            max_rows: Some(1),
            cells: vec![CellCheck::Gte {
                row: 0,
                col: 0,
                value: 0.0,
            }],
        },
        eligible_node_count,
    ));

    let node_coverage_cells = |count_col: usize| -> Vec<CellCheck> {
        let mut cells = vec![CellCheck::Gte {
            row: 0,
            col: count_col,
            value: 1.0,
        }];
        if eligible_node_count.is_some() {
            cells.push(CellCheck::EqEligible {
                row: 0,
                col: count_col,
            });
        }
        cells
    };

    cases.push(case_with_eligible(
        "perf_pagerank",
        "pagerank",
        fixture,
        "CALL algo.pageRank('User', 'Friend') \
         YIELD node, score \
         RETURN count(node) AS node_count, sum(score) AS score_sum, max(score) AS max_score",
        Expected::Summary {
            min_rows: 1,
            max_rows: Some(1),
            cells: {
                let mut cells = node_coverage_cells(0);
                cells.push(CellCheck::Approx {
                    row: 0,
                    col: 1,
                    value: 1.0,
                    abs_tol: 1e-3,
                });
                cells.push(CellCheck::Finite { row: 0, col: 2 });
                cells
            },
        },
        eligible_node_count,
    ));

    cases.push(case_with_eligible(
        "perf_betweenness",
        "betweenness",
        fixture,
        &format!(
            "CALL algo.betweenness({{ \
               nodeLabels: ['User'], relationshipTypes: ['Friend'], \
               samplingSize: 32, samplingSeed: {seed} \
             }}) \
             YIELD node, score \
             RETURN count(node) AS node_count, max(score) AS max_score"
        ),
        Expected::Summary {
            min_rows: 1,
            max_rows: Some(1),
            cells: {
                let mut cells = node_coverage_cells(0);
                cells.push(CellCheck::Finite { row: 0, col: 1 });
                cells.push(CellCheck::Gte {
                    row: 0,
                    col: 1,
                    value: 0.0,
                });
                cells
            },
        },
        eligible_node_count,
    ));

    cases.push(case_with_eligible(
        "perf_harmonic",
        "harmonic",
        fixture,
        "CALL algo.HarmonicCentrality({ \
           nodeLabels: ['User'], relationshipTypes: ['Friend'] \
         }) \
         YIELD node, score \
         RETURN count(node) AS node_count, avg(score) AS avg_score, max(score) AS max_score",
        Expected::Summary {
            min_rows: 1,
            max_rows: Some(1),
            cells: {
                let mut cells = node_coverage_cells(0);
                cells.push(CellCheck::Finite { row: 0, col: 1 });
                cells.push(CellCheck::Finite { row: 0, col: 2 });
                cells
            },
        },
        eligible_node_count,
    ));

    cases.push(case_with_eligible(
        "perf_wcc",
        "wcc",
        fixture,
        "CALL algo.WCC({ \
           nodeLabels: ['User'], relationshipTypes: ['Friend'] \
         }) \
         YIELD node, componentId \
         RETURN count(DISTINCT componentId) AS components, count(node) AS nodes",
        Expected::Summary {
            min_rows: 1,
            max_rows: Some(1),
            cells: {
                let mut cells = vec![
                    CellCheck::Gte {
                        row: 0,
                        col: 0,
                        value: 1.0,
                    },
                    CellCheck::Gte {
                        row: 0,
                        col: 1,
                        value: 1.0,
                    },
                ];
                if eligible_node_count.is_some() {
                    cells.push(CellCheck::EqEligible { row: 0, col: 1 });
                }
                cells
            },
        },
        eligible_node_count,
    ));

    cases.push(case_with_eligible(
        "perf_cdlp",
        "cdlp",
        fixture,
        "CALL algo.labelPropagation({ \
           nodeLabels: ['User'], relationshipTypes: ['Friend'], \
           maxIterations: 10 \
         }) \
         YIELD node, communityId \
         RETURN count(node) AS nodes, count(DISTINCT communityId) AS communities",
        Expected::Summary {
            min_rows: 1,
            max_rows: Some(1),
            cells: {
                let mut cells = node_coverage_cells(0);
                cells.push(CellCheck::Gte {
                    row: 0,
                    col: 1,
                    value: 1.0,
                });
                cells
            },
        },
        eligible_node_count,
    ));

    cases.push(case_with_eligible(
        "perf_maxflow",
        "maxflow",
        fixture,
        &format!(
            "MATCH (s:User {{id: {source}}}) WITH s LIMIT 1 \
             MATCH (t:User {{id: {target}}}) WITH s, t LIMIT 1 \
             CALL algo.maxFlow({{ \
               sourceNodes: [s], targetNodes: [t], \
               relationshipTypes: ['Friend'], capacityProperty: 'bench_capacity' \
             }}) \
             YIELD maxFlow \
             RETURN coalesce(toFloat(maxFlow), 0.0) AS max_flow"
        ),
        Expected::Summary {
            min_rows: 1,
            max_rows: Some(1),
            cells: vec![
                CellCheck::Finite { row: 0, col: 0 },
                CellCheck::Gte {
                    row: 0,
                    col: 0,
                    value: 0.0,
                },
            ],
        },
        eligible_node_count,
    ));

    // Ensure every performance case requires at least one result row.
    for c in &mut cases {
        if let Expected::Summary { min_rows, .. } = &mut c.expected {
            if *min_rows < 1 {
                *min_rows = 1;
            }
        }
        if c.eligible_node_count.is_none() {
            c.eligible_node_count = eligible_node_count;
        }
    }

    cases
}

// ─────────────────────────────────────────────────────────────────────────────
// Validation
// ─────────────────────────────────────────────────────────────────────────────

fn as_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.parse::<f64>().ok(),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::Null => None,
        _ => None,
    }
    .filter(|n| n.is_finite())
}

#[test]
fn nonfinite_encodings_never_pass_numeric_oracles() {
    for value in ["NaN", "inf", "-inf"] {
        let rows = vec![vec![json!(value)]];
        for check in [
            CellCheck::Approx {
                row: 0,
                col: 0,
                value: 1.0,
                abs_tol: 1.0,
            },
            CellCheck::Range {
                row: 0,
                col: 0,
                min: 0.0,
                max: 2.0,
            },
            CellCheck::Gte {
                row: 0,
                col: 0,
                value: 0.0,
            },
            CellCheck::Finite { row: 0, col: 0 },
        ] {
            assert!(check_cell(&rows, &check, None).is_err());
        }
    }
}

fn values_equal(
    expected: &Value,
    actual: &Value,
) -> bool {
    if expected == actual {
        return true;
    }
    // Numeric tolerance for int/float/stringified number cross-encoding.
    match (as_f64(expected), as_f64(actual)) {
        (Some(e), Some(a)) => (e - a).abs() <= 1e-9 * (1.0 + e.abs()),
        _ => false,
    }
}

fn cell_at(
    rows: &[Vec<Value>],
    row: usize,
    col: usize,
) -> Result<&Value, String> {
    let r = rows
        .get(row)
        .ok_or_else(|| format!("missing row {row} (have {} rows)", rows.len()))?;
    r.get(col)
        .ok_or_else(|| format!("missing col {col} on row {row} (have {} cols)", r.len()))
}

fn check_cell(
    rows: &[Vec<Value>],
    check: &CellCheck,
    eligible_node_count: Option<u64>,
) -> Result<(), String> {
    match check {
        CellCheck::Eq { row, col, value } => {
            let actual = cell_at(rows, *row, *col)?;
            if !values_equal(value, actual) {
                return Err(format!("cell[{row},{col}] expected {value}, got {actual}"));
            }
        }
        CellCheck::Approx {
            row,
            col,
            value,
            abs_tol,
        } => {
            let actual = cell_at(rows, *row, *col)?;
            let a = as_f64(actual).ok_or_else(|| {
                format!("cell[{row},{col}] not numeric for approx check: {actual}")
            })?;
            if (a - *value).abs() > *abs_tol {
                return Err(format!(
                    "cell[{row},{col}] approx: |{a} - {value}| > {abs_tol}"
                ));
            }
        }
        CellCheck::Range { row, col, min, max } => {
            let actual = cell_at(rows, *row, *col)?;
            let a = as_f64(actual)
                .ok_or_else(|| format!("cell[{row},{col}] not numeric for range: {actual}"))?;
            if a < *min || a > *max {
                return Err(format!("cell[{row},{col}] {a} outside [{min}, {max}]"));
            }
        }
        CellCheck::Finite { row, col } => {
            let actual = cell_at(rows, *row, *col)?;
            let a = as_f64(actual)
                .ok_or_else(|| format!("cell[{row},{col}] not numeric for finite: {actual}"))?;
            if !a.is_finite() {
                return Err(format!("cell[{row},{col}] not finite: {a}"));
            }
        }
        CellCheck::Gte { row, col, value } => {
            let actual = cell_at(rows, *row, *col)?;
            let a = as_f64(actual)
                .ok_or_else(|| format!("cell[{row},{col}] not numeric for gte: {actual}"))?;
            if a < *value {
                return Err(format!("cell[{row},{col}] {a} < {value}"));
            }
        }
        CellCheck::EqEligible { row, col } => {
            let expected = eligible_node_count.ok_or_else(|| {
                format!("cell[{row},{col}] EqEligible but case.eligible_node_count is None")
            })?;
            let actual = cell_at(rows, *row, *col)?;
            let exp = Value::from(expected);
            if !values_equal(&exp, actual) {
                return Err(format!(
                    "cell[{row},{col}] eligible_node_count expected {expected}, got {actual}"
                ));
            }
        }
    }
    Ok(())
}

/// Validate converted scalar rows against the case oracle / shape contract.
pub fn validate(
    case: &Case,
    rows: &[Vec<Value>],
) -> Result<(), String> {
    match &case.expected {
        Expected::Empty => {
            if rows.is_empty() {
                Ok(())
            } else {
                Err(format!(
                    "case {}: expected empty result, got {} row(s)",
                    case.id,
                    rows.len()
                ))
            }
        }
        Expected::Exact { rows: expected } => {
            if rows.len() != expected.len() {
                return Err(format!(
                    "case {}: row count {} != expected {}",
                    case.id,
                    rows.len(),
                    expected.len()
                ));
            }
            for (i, (exp_row, act_row)) in expected.iter().zip(rows.iter()).enumerate() {
                if exp_row.len() != act_row.len() {
                    return Err(format!(
                        "case {}: row {i} width {} != expected {}",
                        case.id,
                        act_row.len(),
                        exp_row.len()
                    ));
                }
                for (j, (e, a)) in exp_row.iter().zip(act_row.iter()).enumerate() {
                    if !values_equal(e, a) {
                        return Err(format!(
                            "case {}: cell[{i},{j}] expected {e}, got {a}",
                            case.id
                        ));
                    }
                }
            }
            Ok(())
        }
        Expected::Summary {
            min_rows,
            max_rows,
            cells,
        } => {
            if rows.len() < *min_rows {
                return Err(format!(
                    "case {}: row count {} < min_rows {min_rows}",
                    case.id,
                    rows.len()
                ));
            }
            if let Some(max) = max_rows {
                if rows.len() > *max {
                    return Err(format!(
                        "case {}: row count {} > max_rows {max}",
                        case.id,
                        rows.len()
                    ));
                }
            }
            for c in cells {
                check_cell(rows, c, case.eligible_node_count)
                    .map_err(|e| format!("case {}: {e}", case.id))?;
            }
            Ok(())
        }
        Expected::Partitions {
            id_col,
            part_col,
            groups,
        } => validate_partitions(&case.id, rows, *id_col, *part_col, groups),
    }
}

fn id_as_i64(v: &Value) -> Result<i64, String> {
    if let Some(n) = v.as_i64() {
        return Ok(n);
    }
    if let Some(n) = v.as_u64() {
        return Ok(n as i64);
    }
    if let Some(f) = as_f64(v) {
        if f.fract() == 0.0 {
            return Ok(f as i64);
        }
    }
    Err(format!("entity id not integer-like: {v}"))
}

fn validate_partitions(
    case_id: &str,
    rows: &[Vec<Value>],
    id_col: usize,
    part_col: usize,
    expected_groups: &[Vec<i64>],
) -> Result<(), String> {
    use std::collections::{BTreeMap, BTreeSet};
    let mut by_part: BTreeMap<String, BTreeSet<i64>> = BTreeMap::new();
    for (i, _row) in rows.iter().enumerate() {
        let id =
            id_as_i64(cell_at(rows, i, id_col)?).map_err(|e| format!("case {case_id}: {e}"))?;
        let part = cell_at(rows, i, part_col)
            .map_err(|e| format!("case {case_id}: {e}"))?
            .to_string();
        by_part.entry(part).or_default().insert(id);
    }
    let mut got: Vec<Vec<i64>> = by_part
        .into_values()
        .map(|s| s.into_iter().collect())
        .collect();
    let mut exp: Vec<Vec<i64>> = expected_groups
        .iter()
        .map(|g| {
            let mut v = g.clone();
            v.sort_unstable();
            v
        })
        .collect();
    got.sort();
    exp.sort();
    if got != exp {
        return Err(format!(
            "case {case_id}: partitions got {got:?} expected {exp:?}"
        ));
    }
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────────
// Tests
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn registry_has_ten_families_no_astar() {
        let regs = registry();
        assert_eq!(regs.len(), 10);
        let ids: BTreeSet<_> = regs.iter().map(|r| r.id).collect();
        assert_eq!(
            ids,
            BTreeSet::from([
                "bfs",
                "sppaths",
                "sspaths",
                "msf",
                "pagerank",
                "betweenness",
                "harmonic",
                "wcc",
                "cdlp",
                "maxflow",
            ])
        );
        assert!(regs
            .iter()
            .all(|r| !r.procedure.to_ascii_lowercase().contains("astar")));
        assert!(regs.iter().all(|r| r.id != "astar"));
        for r in &regs {
            assert!(r.procedure.starts_with("algo."));
            assert!(matches!(
                r.approximation,
                "exact" | "approximate" | "nondeterministic" | "iterative"
            ));
        }
    }

    #[test]
    fn fixtures_have_counts_and_unique_ids() {
        let fx = fixtures();
        assert_eq!(fx.len(), 6);
        let mut ids = BTreeSet::new();
        for f in &fx {
            assert!(ids.insert(f.id), "duplicate fixture id {}", f.id);
            assert!(f.expected_node_count > 0);
            assert!(f.expected_edge_count > 0);
            assert!(f.create_cypher.contains("CREATE"));
            assert!(f.create_cypher.contains("AlgoNode") || f.create_cypher.contains("Noise"));
            assert_eq!(fixture_query(f.id).map(|x| x.id), Some(f.id));
        }
        assert!(fixture_query("missing").is_none());
    }

    #[test]
    fn correctness_cases_cover_all_families_and_fixtures() {
        let regs: BTreeSet<_> = registry().iter().map(|r| r.id).collect();
        let cases = correctness_cases();
        assert!(cases.len() >= 20, "expected broad case coverage");
        let mut algs = BTreeSet::new();
        let mut fixtures_used = BTreeSet::new();
        for c in &cases {
            assert!(!c.id.is_empty());
            assert!(!c.query.is_empty());
            assert!(
                !c.fixture.is_empty(),
                "correctness case {} needs fixture",
                c.id
            );
            assert!(
                fixture_query(&c.fixture).is_some(),
                "unknown fixture {} on {}",
                c.fixture,
                c.id
            );
            assert!(
                regs.contains(c.algorithm.as_str()),
                "unknown algorithm {} on {}",
                c.algorithm,
                c.id
            );
            algs.insert(c.algorithm.clone());
            fixtures_used.insert(c.fixture.clone());
            assert!(
                !c.query.to_ascii_lowercase().contains("astar"),
                "A* leaked into {}",
                c.id
            );
        }
        assert_eq!(
            algs.len(),
            10,
            "not all families have correctness cases: {algs:?}"
        );
        assert!(fixtures_used.contains("core"));
        assert!(fixtures_used.contains("flow_multi"));
        assert!(fixtures_used.contains("filter"));
        assert!(fixtures_used.contains("chain"));
        assert!(fixtures_used.contains("weighted_paths"));
        assert!(fixtures_used.contains("communities"));
    }

    #[test]
    fn performance_cases_cover_ten_families_pokec_labels() {
        let cases = performance_cases(1, 2, true, 42);
        // weighted adds optional cost-constrained SPpaths variant
        assert!(cases.len() >= 10, "len={}", cases.len());
        let algs: BTreeSet<_> = cases.iter().map(|c| c.algorithm.as_str()).collect();
        assert_eq!(algs.len(), 10);
        for c in &cases {
            assert!(c.fixture.is_empty());
            assert!(
                c.query.contains(":User")
                    || c.query.contains("User")
                    || c.query.contains("Friend")
                    || c.algorithm == "msf"
                    || c.algorithm == "pagerank"
                    || c.algorithm == "betweenness"
                    || c.algorithm == "harmonic"
                    || c.algorithm == "wcc"
                    || c.algorithm == "cdlp"
            );
            // compact scalar returns — no bare YIELD of path/node objects as final RETURN
            assert!(
                c.query.contains("RETURN"),
                "perf case {} missing RETURN",
                c.id
            );
            match &c.expected {
                Expected::Summary { .. } => {}
                other => panic!("perf case {} should be Summary, got {other:?}", c.id),
            }
        }
        let unweighted = performance_cases(9, 8, false, 1);
        assert_eq!(unweighted.len(), 10);
        let sp = unweighted.iter().find(|c| c.id == "perf_sppaths").unwrap();
        assert!(sp.query.contains("pathCount: 1"));
        assert!(!sp.query.contains("weightProp"));
        let spw = cases.iter().find(|c| c.id == "perf_sppaths").unwrap();
        assert!(spw.query.contains("weightProp: 'bench_weight'"));
    }

    #[test]
    fn validate_exact_empty_and_summary() {
        let c_exact = case(
            "t_exact",
            "msf",
            "core",
            "RETURN 1",
            exact_row(vec![num_i(3), num_i(7)]),
        );
        assert!(validate(&c_exact, &[vec![json!(3), json!(7)]]).is_ok());
        assert!(validate(&c_exact, &[vec![json!(3), json!(8)]]).is_err());
        assert!(validate(&c_exact, &[]).is_err());

        // stringified numbers from non-compact redis conversion
        assert!(validate(&c_exact, &[vec![json!("3"), json!("7")]]).is_ok());

        let c_empty = case("t_empty", "sppaths", "core", "RETURN 1", Expected::Empty);
        assert!(validate(&c_empty, &[]).is_ok());
        assert!(validate(&c_empty, &[vec![json!(1)]]).is_err());

        let c_sum = case(
            "t_sum",
            "pagerank",
            "core",
            "RETURN 1",
            Expected::Summary {
                min_rows: 1,
                max_rows: Some(1),
                cells: vec![
                    CellCheck::Eq {
                        row: 0,
                        col: 0,
                        value: num_i(6),
                    },
                    CellCheck::Approx {
                        row: 0,
                        col: 1,
                        value: 1.0,
                        abs_tol: 0.01,
                    },
                    CellCheck::Range {
                        row: 0,
                        col: 2,
                        min: 0.0,
                        max: 1.0,
                    },
                    CellCheck::Finite { row: 0, col: 2 },
                    CellCheck::Gte {
                        row: 0,
                        col: 0,
                        value: 1.0,
                    },
                ],
            },
        );
        assert!(validate(&c_sum, &[vec![json!(6), json!(1.0000001), json!(0.3)]]).is_ok());
        assert!(validate(&c_sum, &[vec![json!(5), json!(1.0), json!(0.3)]]).is_err());
        assert!(validate(&c_sum, &[]).is_err());
    }

    #[test]
    fn validate_all_correctness_oracles_self_consistent() {
        // Feed exact expected rows back into validate for Exact/Empty cases.
        for c in correctness_cases() {
            match &c.expected {
                Expected::Exact { rows } => {
                    validate(&c, rows).unwrap_or_else(|e| panic!("{}", e));
                }
                Expected::Empty => {
                    validate(&c, &[]).unwrap_or_else(|e| panic!("{}", e));
                }
                Expected::Partitions {
                    id_col,
                    part_col,
                    groups,
                } => {
                    // synthesize id/part rows from expected groups
                    let mut rows = Vec::new();
                    for (p, g) in groups.iter().enumerate() {
                        for id in g {
                            let width = (*id_col).max(*part_col) + 1;
                            let mut row = vec![json!(0); width];
                            row[*id_col] = json!(id);
                            row[*part_col] = json!(p as i64);
                            rows.push(row);
                        }
                    }
                    validate(&c, &rows).unwrap_or_else(|e| panic!("{}: {}", c.id, e));
                }
                Expected::Summary {
                    min_rows,
                    max_rows: _,
                    cells,
                } => {
                    if *min_rows == 0 && cells.is_empty() {
                        validate(&c, &[]).unwrap();
                        continue;
                    }
                    // synthesize rows that satisfy cell checks where possible
                    let mut width = 0usize;
                    let mut max_row_idx = 0usize;
                    for cell in cells {
                        let (row_i, col) = match cell {
                            CellCheck::Eq { row, col, .. }
                            | CellCheck::Approx { row, col, .. }
                            | CellCheck::Range { row, col, .. }
                            | CellCheck::Finite { row, col, .. }
                            | CellCheck::Gte { row, col, .. }
                            | CellCheck::EqEligible { row, col, .. } => (*row, *col),
                        };
                        width = width.max(col + 1);
                        max_row_idx = max_row_idx.max(row_i);
                    }
                    if width == 0 {
                        width = 1;
                    }
                    let n_rows = (*min_rows).max(max_row_idx + 1);
                    let mut rows = vec![vec![json!(0.5); width]; n_rows];
                    // default id-like first column sequential when present
                    for (i, row) in rows.iter_mut().enumerate() {
                        row[0] = json!(i as i64 + 1);
                    }
                    for cell in cells {
                        match cell {
                            CellCheck::Eq {
                                row, col, value, ..
                            } => rows[*row][*col] = value.clone(),
                            CellCheck::Approx {
                                row, col, value, ..
                            } => rows[*row][*col] = json!(value),
                            CellCheck::Range {
                                row, col, min, max, ..
                            } => {
                                rows[*row][*col] = json!((min + max) / 2.0);
                            }
                            CellCheck::Finite { row, col, .. } => rows[*row][*col] = json!(1.0),
                            CellCheck::Gte {
                                row, col, value, ..
                            } => rows[*row][*col] = json!(value + 1.0),
                            CellCheck::EqEligible { row, col, .. } => {
                                rows[*row][*col] = json!(c.eligible_node_count.unwrap_or(1));
                            }
                        }
                    }
                    validate(&c, &rows).unwrap_or_else(|e| panic!("{}: {}", c.id, e));
                }
            }
        }
    }

    #[test]
    fn case_metadata_roundtrips_serde() {
        for c in correctness_cases()
            .into_iter()
            .chain(performance_cases(1, 2, false, 0))
        {
            let s = serde_json::to_string(&c).expect("serialize");
            let back: Case = serde_json::from_str(&s).expect("deserialize");
            assert_eq!(back.id, c.id);
            assert_eq!(back.algorithm, c.algorithm);
            assert_eq!(back.fixture, c.fixture);
            assert_eq!(back.query, c.query);
        }
    }

    #[test]
    fn maxflow_oracle_is_thirteen_on_core() {
        let c = correctness_cases()
            .into_iter()
            .find(|c| c.id == "maxflow_core_single_pair_13")
            .unwrap();
        assert!(matches!(
            c.expected,
            Expected::Exact { ref rows } if rows == &vec![vec![json!(13)]]
                || rows == &vec![vec![json!(13.0)]]
        ));
    }

    #[test]
    fn validate_accepts_int_float_string_numeric_equality() {
        let c = case(
            "t_num",
            "msf",
            "core",
            "RETURN 1",
            exact_row(vec![num_i(3), num_i(7)]),
        );
        assert!(validate(&c, &[vec![json!(3.0), json!(7.0)]]).is_ok());
        assert!(validate(&c, &[vec![json!("3"), json!("7.0")]]).is_ok());
    }

    #[test]
    fn performance_eligible_node_count_check() {
        let cases = performance_cases_with_eligible(1, 2, false, 1, Some(100));
        let pr = cases.iter().find(|c| c.id == "perf_pagerank").unwrap();
        assert_eq!(pr.eligible_node_count, Some(100));
        assert!(validate(pr, &[vec![json!(100), json!(1.0), json!(0.2)]]).is_ok());
        assert!(validate(pr, &[vec![json!(99), json!(1.0), json!(0.2)]]).is_err());
        for c in &cases {
            match &c.expected {
                Expected::Summary { min_rows, .. } => assert!(*min_rows >= 1, "{}", c.id),
                _ => panic!("perf expected Summary"),
            }
        }
    }

    #[test]
    fn pagerank_marked_iterative() {
        let pr = registry().into_iter().find(|r| r.id == "pagerank").unwrap();
        assert_eq!(pr.approximation, "iterative");
    }

    #[test]
    fn msf_oracles_match_plan_weights() {
        let cases = correctness_cases();
        let min_c = cases.iter().find(|c| c.id == "msf_core_minimize").unwrap();
        let max_c = cases.iter().find(|c| c.id == "msf_core_maximize").unwrap();
        if let Expected::Exact { rows } = &min_c.expected {
            assert_eq!(rows[0], vec![json!(3), json!(7)]);
        } else {
            panic!("expected exact");
        }
        if let Expected::Exact { rows } = &max_c.expected {
            assert_eq!(rows[0], vec![json!(3), json!(11)]);
        } else {
            panic!("expected exact");
        }
    }

    /// Independent max-flow (Edmonds–Karp) on the core 1→3 network; capacity min-cut 13.
    fn reference_max_flow_core() -> i64 {
        // nodes 1,2,3 edges 1->2:10, 2->3:5, 1->3:8
        let mut cap = std::collections::HashMap::<(i64, i64), i64>::new();
        cap.insert((1, 2), 10);
        cap.insert((2, 3), 5);
        cap.insert((1, 3), 8);
        let nodes = [1, 2, 3];
        let mut flow = 0_i64;
        loop {
            // BFS residual
            let mut parent = std::collections::HashMap::new();
            let mut q = std::collections::VecDeque::new();
            q.push_back(1);
            parent.insert(1, None);
            while let Some(u) = q.pop_front() {
                for &v in &nodes {
                    let resid = *cap.get(&(u, v)).unwrap_or(&0);
                    if resid > 0 && !parent.contains_key(&v) {
                        parent.insert(v, Some(u));
                        q.push_back(v);
                    }
                }
            }
            if !parent.contains_key(&3) {
                break;
            }
            let mut add = i64::MAX;
            let mut v = 3;
            while let Some(Some(u)) = parent.get(&v).cloned() {
                add = add.min(*cap.get(&(u, v)).unwrap_or(&0));
                v = u;
            }
            v = 3;
            while let Some(Some(u)) = parent.get(&v).cloned() {
                *cap.get_mut(&(u, v)).unwrap() -= add;
                *cap.entry((v, u)).or_insert(0) += add;
                v = u;
            }
            flow += add;
        }
        flow
    }

    #[test]
    fn reference_max_flow_matches_oracle_13() {
        assert_eq!(reference_max_flow_core(), 13);
        let c = correctness_cases()
            .into_iter()
            .find(|c| c.id == "maxflow_core_single_pair_13")
            .unwrap();
        validate(&c, &[vec![json!(reference_max_flow_core())]]).unwrap();
    }

    /// Independent PageRank power iteration on the core directed graph (AlgoNode/ALGO_LINK).
    /// Returns scores ordered by algo_id 1..6.
    fn reference_pagerank_core(
        damping: f64,
        iters: usize,
    ) -> Vec<f64> {
        // adjacency list of out-neighbors (by 0-based index for ids 1..6)
        let outs: [Vec<usize>; 6] = [
            vec![1, 2], // 1 -> 2,3
            vec![2],    // 2 -> 3
            vec![],     // 3
            vec![4],    // 4 -> 5
            vec![],     // 5
            vec![],     // 6 isolate
        ];
        let n = 6usize;
        let mut rank = vec![1.0 / n as f64; n];
        for _ in 0..iters {
            let mut next = vec![(1.0 - damping) / n as f64; n];
            // dangling mass
            let mut dangling = 0.0;
            for (u, outs_u) in outs.iter().enumerate() {
                if outs_u.is_empty() {
                    dangling += rank[u];
                }
            }
            let share = damping * dangling / n as f64;
            for x in next.iter_mut() {
                *x += share;
            }
            for (u, outs_u) in outs.iter().enumerate() {
                if outs_u.is_empty() {
                    continue;
                }
                let contrib = damping * rank[u] / outs_u.len() as f64;
                for &v in outs_u {
                    next[v] += contrib;
                }
            }
            rank = next;
        }
        rank
    }

    #[test]
    fn reference_pagerank_sums_to_one_and_case_shape() {
        let pr = reference_pagerank_core(0.85, 50);
        let sum: f64 = pr.iter().sum();
        assert!((sum - 1.0).abs() < 1e-9, "sum={sum}");
        // highest score should be among nodes with in-links (2 or 3)
        let max_i = pr
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
            .unwrap()
            .0;
        assert!(max_i == 1 || max_i == 2, "max at {max_i}");
        // feed synthetic server-like rows into catalog validator shape
        let c = correctness_cases()
            .into_iter()
            .find(|c| c.id == "pagerank_core_scores_ordered")
            .unwrap();
        let rows: Vec<Vec<Value>> = pr
            .iter()
            .enumerate()
            .map(|(i, s)| vec![json!(i as i64 + 1), json!(s)])
            .collect();
        validate(&c, &rows).unwrap();
        // Compare independent reference against itself with catalog Approx helper
        for (i, s) in pr.iter().enumerate() {
            let check = CellCheck::Approx {
                row: i,
                col: 1,
                value: *s,
                abs_tol: 1e-6,
            };
            check_cell(&rows, &check, None).unwrap();
        }
    }

    #[test]
    fn wcc_and_cdlp_partition_oracles_self_check() {
        let cases = correctness_cases();
        let wcc = cases
            .iter()
            .find(|c| c.id == "wcc_core_partitions")
            .unwrap();
        if let Expected::Partitions { groups, .. } = &wcc.expected {
            assert_eq!(groups.len(), 3);
        } else {
            panic!("expected partitions");
        }
        let cdlp = cases
            .iter()
            .find(|c| c.id == "cdlp_communities_partitions")
            .unwrap();
        if let Expected::Partitions { groups, .. } = &cdlp.expected {
            assert_eq!(groups, &vec![vec![1, 2, 3], vec![4, 5, 6]]);
        } else {
            panic!("expected partitions");
        }
        // membership exact flags
        let m = cases
            .iter()
            .find(|c| c.id == "cdlp_communities_membership")
            .unwrap();
        validate(m, &[vec![json!(1), json!(1), json!(1)]]).unwrap();
    }

    #[test]
    fn performance_cases_with_counts_sets_eligible() {
        let cases = performance_cases_with_counts(1, 2, true, 9, 10_000);
        assert!(cases.len() >= 10);
        for c in &cases {
            assert_eq!(c.eligible_node_count, Some(10_000));
            match &c.expected {
                Expected::Summary { min_rows, .. } => assert!(*min_rows >= 1),
                _ => panic!("summary"),
            }
        }
        // global coverage algs include EqEligible when counts provided
        let pr = cases.iter().find(|c| c.id == "perf_pagerank").unwrap();
        let has_eq = match &pr.expected {
            Expected::Summary { cells, .. } => cells
                .iter()
                .any(|c| matches!(c, CellCheck::EqEligible { .. })),
            _ => false,
        };
        assert!(has_eq);
    }

    /// Documented API limitations encoded as executable notes (no A*, no flow detail yield).
    #[test]
    fn feasibility_limitations_documented_in_catalog() {
        let regs = registry();
        assert!(regs.iter().all(|r| r.id != "astar"));
        assert_eq!(
            regs.iter()
                .find(|r| r.id == "pagerank")
                .unwrap()
                .approximation,
            "iterative"
        );
        assert_eq!(
            regs.iter()
                .find(|r| r.id == "harmonic")
                .unwrap()
                .approximation,
            "approximate"
        );
        // maxFlow: only maxFlow scalar is yielded on 6.4.x (no per-edge flow list).
        // Conservation is checked via capacity cut bounds (src_out/sink_in) not edge flows.
        let mf = correctness_cases()
            .into_iter()
            .filter(|c| c.algorithm == "maxflow")
            .collect::<Vec<_>>();
        assert!(mf.iter().any(|c| c.id.contains("mincut")));
        assert!(mf.iter().all(|c| !c.query.contains("YIELD maxFlow, flow")));
        // No A* queries
        for c in correctness_cases() {
            assert!(!c.query.to_ascii_lowercase().contains("astar"));
        }
    }
}
