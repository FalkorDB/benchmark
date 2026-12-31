//! OLTP-lane native algorithm queries for the main multi-worker workload.
//!
//! Ten FalkorDB families as ordinary `PreparedQuery` reads on live `:User`/`:Friend`
//! graphs. Templates tolerate concurrent OLTP writes (duplicate ids, deleted seeds,
//! new capacity-positive Friend edges). Flow/MSF use `bench_capacity` only (no
//! `bench_weight` / projections required).
//!
//! # Seed / no-op contract
//! Seeded templates (BFS, SPpaths, SSpaths, max-flow) put **`seed_count` in column 0**:
//! - **0 result rows** → no eligible seed (lead: seedless no-op, not an algorithm failure)
//! - **1 row, `seed_count = 1`** → seed bound; remaining columns are algorithm scalars
//!   (may be 0 / null when the seed exists but the procedure finds no paths)
//! - Never treat a collapsed aggregate-only `0` row without `seed_count` as “ran”
//!
//! Globals (PageRank, MSF, betweenness, harmonic, WCC, CDLP) have no seed column;
//! empty/label-missing graphs may yield 0 rows (seedless/no-op) or zeroed aggregates.
//!
//! Lead wires `pub mod oltp_algorithm_queries` and registers the ten query names.

use crate::query::{Query, QueryBuilder};

/// Canonical PreparedQuery names (legacy four keep historical ids).
pub const QUERY_BFS: &str = "algo_bfs_summary";
pub const QUERY_SPPATHS: &str = "algo_sppaths_summary";
pub const QUERY_SSPATHS: &str = "algo_sspaths_summary";
pub const QUERY_MSF: &str = "algo_msf_summary";
pub const QUERY_PAGERANK: &str = "algo_pagerank_summary";
pub const QUERY_BETWEENNESS: &str = "algo_betweenness_summary";
pub const QUERY_HARMONIC: &str = "algo_harmonic_summary";
pub const QUERY_WCC: &str = "algo_wcc_summary";
pub const QUERY_CDLP: &str = "algo_cdlp_summary";
pub const QUERY_MAXFLOW: &str = "algo_max_flow_single_pair";

const ALL_QUERY_NAMES: [&str; 10] = [
    QUERY_BFS,
    QUERY_SPPATHS,
    QUERY_SSPATHS,
    QUERY_MSF,
    QUERY_PAGERANK,
    QUERY_BETWEENNESS,
    QUERY_HARMONIC,
    QUERY_WCC,
    QUERY_CDLP,
    QUERY_MAXFLOW,
];

/// Map algorithm family id (or already-canonical query name) → PreparedQuery name.
pub fn query_name(id: &str) -> Option<&'static str> {
    let lower = id.trim().to_ascii_lowercase();
    match lower.as_str() {
        "bfs" | "algo_bfs_summary" => Some(QUERY_BFS),
        "sppaths" | "sppath" | "algo_sppaths_summary" => Some(QUERY_SPPATHS),
        "sspaths" | "sspath" | "algo_sspaths_summary" => Some(QUERY_SSPATHS),
        "msf" | "algo_msf_summary" => Some(QUERY_MSF),
        "pagerank" | "algo_pagerank_summary" => Some(QUERY_PAGERANK),
        "betweenness" | "algo_betweenness_summary" => Some(QUERY_BETWEENNESS),
        "harmonic" | "algo_harmonic_summary" => Some(QUERY_HARMONIC),
        "wcc" | "algo_wcc_summary" => Some(QUERY_WCC),
        "cdlp" | "labelpropagation" | "label_propagation" | "algo_cdlp_summary" => Some(QUERY_CDLP),
        "maxflow" | "max_flow" | "algo_max_flow_single_pair" => Some(QUERY_MAXFLOW),
        _ => None,
    }
}

/// True iff `name` is one of the ten OLTP algorithm query names (exact match).
pub fn is_oltp_algorithm_query(name: &str) -> bool {
    ALL_QUERY_NAMES.contains(&name)
}

/// All ten canonical query names in stable order.
pub fn all_query_names() -> &'static [&'static str] {
    &ALL_QUERY_NAMES
}

/// Expected compact scalar column count (schema contract).
///
/// Seeded queries always lead with `seed_count` (see [`seed_status_column`]).
pub fn columns(name: &str) -> Option<usize> {
    match query_name(name)? {
        QUERY_BFS => Some(3),      // seed_count, visited_node_count, edge_count
        QUERY_SPPATHS => Some(3),  // seed_count, path_count, path_len
        QUERY_SSPATHS => Some(3),  // seed_count, path_count, max_len
        QUERY_MAXFLOW => Some(2),  // seed_count, max_flow
        QUERY_MSF => Some(2),      // forest_edges, total_weight
        QUERY_PAGERANK => Some(3), // node_count, score_sum, max_score
        QUERY_BETWEENNESS => Some(3),
        QUERY_HARMONIC => Some(3), // node_count, avg_score, max_score
        QUERY_WCC => Some(2),
        QUERY_CDLP => Some(2),
        _ => None,
    }
}

/// Column meanings aligned with [`columns`].
pub fn column_meanings(name: &str) -> Option<&'static [&'static str]> {
    match query_name(name)? {
        QUERY_BFS => Some(&["seed_count", "visited_node_count", "edge_count"]),
        QUERY_SPPATHS => Some(&["seed_count", "path_count", "path_len"]),
        QUERY_SSPATHS => Some(&["seed_count", "path_count", "max_len"]),
        QUERY_MAXFLOW => Some(&["seed_count", "max_flow"]),
        QUERY_MSF => Some(&["forest_edges", "total_weight"]),
        QUERY_PAGERANK => Some(&["node_count", "score_sum", "max_score"]),
        QUERY_BETWEENNESS => Some(&["node_count", "max_score", "sum_score"]),
        QUERY_HARMONIC => Some(&["node_count", "avg_score", "max_score"]),
        QUERY_WCC => Some(&["components", "nodes"]),
        QUERY_CDLP => Some(&["nodes", "communities"]),
        _ => None,
    }
}

/// Index of the seed-status column, if this is a seeded template.
///
/// Lead uses this to count seedless executions separately from algorithm empties:
/// - `None` → global algorithm (no seed)
/// - `Some(0)` → column 0 is `seed_count` (`1` when a seed/pair was bound)
pub fn seed_status_column(name: &str) -> Option<usize> {
    match query_name(name)? {
        QUERY_BFS | QUERY_SPPATHS | QUERY_SSPATHS | QUERY_MAXFLOW => Some(0),
        _ => None,
    }
}

/// Column indices that may be JSON `null` on a successful row (empty path metrics /
/// empty avg). `seed_count` is never nullable when a row is present.
pub fn nullable_columns(name: &str) -> &'static [usize] {
    match query_name(name) {
        Some(QUERY_SPPATHS) => &[2],     // path_len when path_count = 0
        Some(QUERY_SSPATHS) => &[2],     // max_len when path_count = 0
        Some(QUERY_HARMONIC) => &[1, 2], // avg/max if node_count = 0
        Some(QUERY_PAGERANK) => &[1, 2], // sum/max if node_count = 0
        Some(QUERY_BETWEENNESS) => &[1, 2],
        Some(QUERY_MSF) => &[1], // total_weight if forest_edges = 0
        Some(QUERY_MAXFLOW) => &[1],
        _ => &[],
    }
}

/// Build a param-bound [`Query`] for a family id or canonical query name.
///
/// * `seed_id` — lower bound for live `User.id` selection (seeded templates only).
/// * `sampling_seed` — betweenness seed; **0 is replaced with 42** (Falkor time-seed avoid).
///
/// No internal RNG. **0 result rows** ⇒ seedless/no eligible pair (not a panic path).
pub fn query(
    id: &str,
    seed_id: i32,
    sampling_seed: i32,
) -> Result<Query, String> {
    let name = query_name(id).ok_or_else(|| format!("unknown algorithm query id '{id}'"))?;
    let sampling_seed = if sampling_seed == 0 {
        42
    } else {
        sampling_seed
    };

    let q = match name {
        // BFS yields zero procedure rows on isolated seeds; subquery collect keeps seed_count=1.
        QUERY_BFS => QueryBuilder::new()
            .text(
                "MATCH (s:User) \
                 WHERE s.id >= $seed_id \
                 WITH s LIMIT 1 \
                 CALL { \
                   WITH s \
                   CALL algo.BFS(s, 2, 'Friend') \
                   YIELD nodes, edges \
                   RETURN collect(nodes) AS ns, collect(edges) AS es \
                 } \
                 RETURN 1 AS seed_count, \
                        CASE WHEN size(ns) = 0 THEN 0 ELSE size(ns[0]) END AS visited_node_count, \
                        CASE WHEN size(es) = 0 THEN 0 ELSE size(es[0]) END AS edge_count",
            )
            .param("seed_id", seed_id)
            .build(),

        // Subquery collect keeps one row when SPpaths yields no path; no eligible
        // Friend edge ⇒ 0 rows (seedless).
        QUERY_SPPATHS => QueryBuilder::new()
            .text(
                "MATCH (s:User)-[:Friend]->(t:User) \
                 WHERE s.id >= $seed_id AND s <> t \
                 WITH s, t LIMIT 1 \
                 CALL { \
                   WITH s, t \
                   CALL algo.SPpaths({ \
                     sourceNode: s, \
                     targetNode: t, \
                     relTypes: ['Friend'], \
                     relDirection: 'outgoing', \
                     pathCount: 1, \
                     maxLen: 8 \
                   }) \
                   YIELD path \
                   RETURN collect(path) AS paths, collect(length(path)) AS lens \
                 } \
                 RETURN 1 AS seed_count, \
                        size(paths) AS path_count, \
                        CASE WHEN size(lens) = 0 THEN null ELSE lens[0] END AS path_len",
            )
            .param("seed_id", seed_id)
            .build(),

        QUERY_SSPATHS => QueryBuilder::new()
            .text(
                "MATCH (s:User) \
                 WHERE s.id >= $seed_id \
                 WITH s LIMIT 1 \
                 CALL { \
                   WITH s \
                   CALL algo.SSpaths({ \
                     sourceNode: s, \
                     relTypes: ['Friend'], \
                     relDirection: 'outgoing', \
                     pathCount: 5, \
                     maxLen: 3 \
                   }) \
                   YIELD path \
                   RETURN collect(path) AS paths, collect(length(path)) AS lens \
                 } \
                 RETURN 1 AS seed_count, \
                        size(paths) AS path_count, \
                        CASE WHEN size(lens) = 0 THEN null ELSE reduce(m = head(lens), x IN lens | CASE WHEN x > m THEN x ELSE m END) END AS max_len",
            )
            .param("seed_id", seed_id)
            .build(),

        QUERY_MSF => QueryBuilder::new()
            .text(
                "CALL algo.MSF({ \
                   nodeLabels: ['User'], \
                   relationshipTypes: ['Friend'], \
                   weightAttribute: 'bench_capacity', \
                   objective: 'minimize' \
                 }) \
                 YIELD edges \
                 RETURN sum(size(edges)) AS forest_edges, \
                        sum(reduce(t = 0.0, e IN edges | t + coalesce(toFloat(e.bench_capacity), 0.0))) AS total_weight",
            )
            .build(),

        QUERY_PAGERANK => QueryBuilder::new()
            .text(
                "CALL algo.pageRank('User', 'Friend') \
                 YIELD node, score \
                 RETURN count(node) AS node_count, sum(score) AS score_sum, max(score) AS max_score",
            )
            .build(),

        QUERY_BETWEENNESS => QueryBuilder::new()
            .text(
                "CALL algo.betweenness({ \
                   nodeLabels: ['User'], \
                   relationshipTypes: ['Friend'], \
                   samplingSize: 32, \
                   samplingSeed: $sampling_seed \
                 }) \
                 YIELD node, score \
                 RETURN count(node) AS node_count, max(score) AS max_score, sum(score) AS sum_score",
            )
            .param("sampling_seed", sampling_seed)
            .build(),

        QUERY_HARMONIC => QueryBuilder::new()
            .text(
                "CALL algo.HarmonicCentrality({ \
                   nodeLabels: ['User'], \
                   relationshipTypes: ['Friend'] \
                 }) \
                 YIELD node, score \
                 RETURN count(node) AS node_count, avg(score) AS avg_score, max(score) AS max_score",
            )
            .build(),

        QUERY_WCC => QueryBuilder::new()
            .text(
                "CALL algo.WCC({ \
                   nodeLabels: ['User'], \
                   relationshipTypes: ['Friend'] \
                 }) \
                 YIELD node, componentId \
                 RETURN count(DISTINCT componentId) AS components, count(node) AS nodes",
            )
            .build(),

        QUERY_CDLP => QueryBuilder::new()
            .text(
                "CALL algo.labelPropagation({ \
                   nodeLabels: ['User'], \
                   relationshipTypes: ['Friend'], \
                   maxIterations: 10 \
                 }) \
                 YIELD node, communityId \
                 RETURN count(node) AS nodes, count(DISTINCT communityId) AS communities",
            )
            .build(),

        // Requires simple (non-multi) Friend adjacency. MERGE-style writes stay simple;
        // parallel CREATE multi-edges make maxFlow error (lead: query error ≠ seedless).
        QUERY_MAXFLOW => QueryBuilder::new()
            .text(
                "MATCH (s:User)-[:Friend]->(t:User) \
                 WHERE s.id >= $seed_id AND s <> t \
                 WITH s, t LIMIT 1 \
                 CALL algo.maxFlow({ \
                   sourceNodes: [s], \
                   targetNodes: [t], \
                   relationshipTypes: ['Friend'], \
                   capacityProperty: 'bench_capacity' \
                 }) \
                 YIELD maxFlow \
                 RETURN 1 AS seed_count, toFloat(maxFlow) AS max_flow",
            )
            .param("seed_id", seed_id)
            .build(),

        other => return Err(format!("unhandled algorithm query '{other}'")),
    };

    Ok(q)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::QueryParam;
    use std::collections::BTreeSet;

    #[test]
    fn ten_exact_names_and_contracts() {
        assert_eq!(all_query_names().len(), 10);
        let set: BTreeSet<_> = all_query_names().iter().copied().collect();
        assert_eq!(set.len(), 10);
        for n in all_query_names() {
            assert!(is_oltp_algorithm_query(n));
            assert_eq!(query_name(n), Some(*n));
            let cols = columns(n).unwrap();
            assert_eq!(column_meanings(n).unwrap().len(), cols);
            if let Some(idx) = seed_status_column(n) {
                assert_eq!(idx, 0);
                assert_eq!(column_meanings(n).unwrap()[0], "seed_count");
            }
            for &i in nullable_columns(n) {
                assert!(i < cols, "{n} nullable {i} out of range");
            }
        }
        assert!(!is_oltp_algorithm_query("algo_astar_summary"));
    }

    #[test]
    fn legacy_four_and_new_six_names() {
        assert_eq!(QUERY_PAGERANK, "algo_pagerank_summary");
        assert_eq!(QUERY_MAXFLOW, "algo_max_flow_single_pair");
        assert_eq!(QUERY_MSF, "algo_msf_summary");
        assert_eq!(QUERY_HARMONIC, "algo_harmonic_summary");
        assert_eq!(query_name("bfs"), Some(QUERY_BFS));
        assert_eq!(query_name("sppaths"), Some(QUERY_SPPATHS));
        assert_eq!(query_name("sspaths"), Some(QUERY_SSPATHS));
        assert_eq!(query_name("betweenness"), Some(QUERY_BETWEENNESS));
        assert_eq!(query_name("wcc"), Some(QUERY_WCC));
        assert_eq!(query_name("cdlp"), Some(QUERY_CDLP));
    }

    #[test]
    fn seed_status_only_on_seeded_four() {
        assert_eq!(seed_status_column(QUERY_BFS), Some(0));
        assert_eq!(seed_status_column(QUERY_SPPATHS), Some(0));
        assert_eq!(seed_status_column(QUERY_SSPATHS), Some(0));
        assert_eq!(seed_status_column(QUERY_MAXFLOW), Some(0));
        assert_eq!(seed_status_column(QUERY_PAGERANK), None);
        assert_eq!(seed_status_column(QUERY_MSF), None);
        assert_eq!(seed_status_column(QUERY_WCC), None);
        assert_eq!(seed_status_column(QUERY_CDLP), None);
        assert_eq!(seed_status_column(QUERY_HARMONIC), None);
        assert_eq!(seed_status_column(QUERY_BETWEENNESS), None);
    }

    #[test]
    fn builds_all_ten_params_and_bounds() {
        for id in all_query_names() {
            let q = query(id, 2, 0).expect(id);
            assert!(!q.text.is_empty());
            assert!(!q.text.to_ascii_lowercase().contains("astar"));
            assert!(!q.text.contains("bench_weight"));
            assert!(!q.text.contains("$from") && !q.text.contains("$to"));
        }
        let bfs = query("bfs", 5, 0).unwrap();
        assert!(bfs.text.contains("seed_count"));
        assert!(bfs.text.contains("algo.BFS(s, 2, 'Friend')"));
        assert!(matches!(
            bfs.params.get("seed_id"),
            Some(QueryParam::Integer(5))
        ));

        let sp = query("sppaths", 1, 1).unwrap();
        assert!(sp.text.contains("maxLen: 8") && sp.text.contains("pathCount: 1"));
        assert!(sp.text.contains("sourceNode: s") && sp.text.contains("targetNode: t"));
        assert!(sp.text.contains("seed_count"));

        let ss = query("sspaths", 1, 1).unwrap();
        assert!(ss.text.contains("pathCount: 5") && ss.text.contains("maxLen: 3"));

        let bt = query("betweenness", 1, 0).unwrap();
        assert!(matches!(
            bt.params.get("sampling_seed"),
            Some(QueryParam::Integer(42))
        ));
        assert!(query("betweenness", 1, 9)
            .unwrap()
            .params
            .get("sampling_seed")
            .is_some_and(|p| matches!(p, QueryParam::Integer(9))));

        let mf = query("maxflow", 1, 1).unwrap();
        assert!(mf.text.contains("bench_capacity"));
        assert!(mf.text.contains("seed_count"));
    }

    #[test]
    fn column_counts_match_meanings() {
        for name in all_query_names() {
            let q = query(name, 1, 5).unwrap();
            assert!(q.text.contains("RETURN"));
            assert_eq!(column_meanings(name).unwrap().len(), columns(name).unwrap());
            if seed_status_column(name).is_some() {
                assert!(q.text.contains("seed_count"));
            }
        }
    }

    #[test]
    fn unknown_rejected() {
        assert!(query("astar", 1, 1).is_err());
        assert!(query_name("nope").is_none());
        assert!(columns("nope").is_none());
        assert!(seed_status_column("nope").is_none());
        assert!(nullable_columns("nope").is_empty());
    }
}
