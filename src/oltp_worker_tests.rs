//! Live integration tests for the OLTP algorithm worker path.
//!
//! Lead wires this from `main.rs` as:
//! ```ignore
//! #[cfg(test)]
//! #[path = "oltp_worker_tests.rs"]
//! mod oltp_worker_tests;
//! ```
//! so `use super::*` can reach private helpers (`run_falkor_graph_queries`,
//! `PerQueryLatency`, …).
//!
//! Enable with `ALGORITHM_TEST_ENDPOINTS=falkor://127.0.0.1:16420,falkor://127.0.0.1:16422`
//! (comma-separated). Uses only uniquely prefixed disposable graphs — never `falkor`.

use super::*;
use benchmark::error::BenchmarkError;
use benchmark::falkor::{falkor_endpoint_to_redis_url, Falkor};
use benchmark::oltp_algorithm_queries::{self as oltp_q, is_oltp_algorithm_query};
use benchmark::oltp_workload::OltpAlgorithmOptions;
use benchmark::queries_repository::{
    AlgorithmQuerySelection, Flavour, PreparedQuery, QueryCoverageProfile, QueryType,
    UsersQueriesRepository,
};
use benchmark::scheduler::Msg;
use redis::aio::MultiplexedConnection;
use redis::AsyncCommands;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::Mutex as TokioMutex;
use tokio::time::Instant;

const N_USERS: i32 = 64;
const REQUESTS: usize = 1_000;
const WRITE_RATIO: f32 = 0.25;
const ALGO_RATIO: f64 = 0.02;
const PARALLEL: usize = 8;
const MPS: usize = 10_000;
const SEED: u64 = 42;

#[test]
fn sparse_query_ids_and_noops_are_accounted_without_latency_samples() {
    let tracker = PerQueryLatency::new(vec![QueryCatalogEntry {
        id: 200,
        name: "algo_bfs_summary".into(),
        q_type: QueryType::Read,
    }])
    .unwrap();
    tracker.record_success_us(200, 100);
    tracker.record_noop(200);
    assert_eq!(tracker.totals_summary(), (2, 0, 0));
    assert_eq!(
        tracker.successes[200].load(std::sync::atomic::Ordering::Relaxed),
        1
    );
}

#[tokio::test]
async fn generated_oltp_files_and_normal_result_archives_preserve_replay_metadata() {
    let root = std::env::temp_dir().join(unique_graph("archive"));
    tokio::fs::create_dir_all(&root).await.unwrap();
    let source = root.join("workload.jsonl");
    let config = OltpAlgorithmOptions {
        algorithms: Some("all".into()),
        ..Default::default()
    }
    .resolve()
    .unwrap()
    .unwrap();
    prepare_queries(
        Vendor::Falkor,
        Size::Medium,
        1000,
        source.to_string_lossy().into_owned(),
        0.05,
        AlgorithmQuerySelection::default(),
        QueryCoverageProfile::Baseline,
        vec![],
        Some(config),
    )
    .await
    .unwrap();
    let (header, queries) = read_queries(source.to_string_lossy().into_owned())
        .await
        .unwrap();
    assert_eq!(header.oltp_algorithms.as_ref().unwrap().write_requests, 50);
    assert_eq!(queries.len(), 1000);
    let result_root = root.join("results");
    write_run_results(
        Some(result_root.to_string_lossy().into_owned()),
        Vendor::Falkor,
        Size::Medium,
        &source.to_string_lossy(),
        8,
        2000,
        Some(0),
        &None,
        1000,
        SystemTime::now(),
        SystemTime::now(),
        Duration::from_millis(1),
        Some("test-version".into()),
    )
    .await
    .unwrap();
    let vendor_dir = result_root.join("falkor");
    assert_eq!(
        tokio::fs::read(&source).await.unwrap(),
        tokio::fs::read(vendor_dir.join("queries.jsonl"))
            .await
            .unwrap()
    );
    let metadata: serde_json::Value =
        serde_json::from_slice(&tokio::fs::read(vendor_dir.join("meta.json")).await.unwrap())
            .unwrap();
    assert_eq!(
        metadata["oltp_algorithms"]["config"]["algorithms"]
            .as_array()
            .unwrap()
            .len(),
        10
    );
    assert!(archive_oltp_queries(
        &vendor_dir,
        &vendor_dir.join("queries.jsonl").to_string_lossy()
    )
    .await
    .unwrap()
    .is_some());
    let legacy = root.join("legacy.jsonl");
    tokio::fs::write(
        &legacy,
        serde_json::to_string(&PrepareQueriesMetadata {
            size: 0,
            dataset: Size::Small,
            query_profile: QueryCoverageProfile::Baseline,
            catalog: vec![],
            oltp_algorithms: None,
        })
        .unwrap()
            + "\n",
    )
    .await
    .unwrap();
    assert!(archive_oltp_queries(&vendor_dir, &legacy.to_string_lossy())
        .await
        .unwrap()
        .is_none());
}

fn unique_graph(prefix: &str) -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("bench_oltp_worker_{prefix}_{}_{}", std::process::id(), ms)
}

fn endpoints() -> Option<Vec<String>> {
    let raw = std::env::var("ALGORITHM_TEST_ENDPOINTS").ok()?;
    let list: Vec<String> = raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    if list.is_empty() {
        None
    } else {
        Some(list)
    }
}

async fn redis_con(endpoint: &str) -> MultiplexedConnection {
    let url = falkor_endpoint_to_redis_url(Some(&endpoint.to_string()));
    redis::Client::open(url)
        .expect("redis client")
        .get_multiplexed_async_connection()
        .await
        .expect("redis connect")
}

async fn graph_query(
    con: &mut MultiplexedConnection,
    graph: &str,
    cypher: &str,
) -> redis::Value {
    redis::cmd("GRAPH.QUERY")
        .arg(graph)
        .arg(cypher)
        .query_async(con)
        .await
        .unwrap_or_else(|e| panic!("GRAPH.QUERY failed on {graph}: {e}\n{cypher}"))
}

async fn graph_delete(
    con: &mut MultiplexedConnection,
    graph: &str,
) {
    let _: redis::RedisResult<redis::Value> =
        redis::cmd("GRAPH.DELETE").arg(graph).query_async(con).await;
    let _: redis::RedisResult<i32> = con.del(graph).await;
}

/// 64 users in a directed cycle plus chord shortcuts; positive bench_capacity; no multi-edges.
async fn load_disposable_graph(
    con: &mut MultiplexedConnection,
    graph: &str,
) {
    graph_delete(con, graph).await;

    // Nodes (batch)
    graph_query(
        con,
        graph,
        "UNWIND range(1, 64) AS i CREATE (:User {id: i, age: 20 + (i % 40)})",
    )
    .await;

    // Cycle edges i -> i+1 (and 64 -> 1), capacity formula matching production.
    graph_query(
        con,
        graph,
        "UNWIND range(1, 64) AS i \
         MATCH (s:User {id: i}), (t:User {id: CASE WHEN i = 64 THEN 1 ELSE i + 1 END}) \
         CREATE (s)-[:Friend {bench_capacity: 1 + ((s.id * 31 + t.id * 17) % 20)}]->(t)",
    )
    .await;

    // Chord shortcuts every 8 steps (still simple adjacency).
    graph_query(
        con,
        graph,
        "UNWIND range(1, 64) AS i \
         WITH i WHERE i % 8 = 1 \
         MATCH (s:User {id: i}), (t:User {id: CASE WHEN i + 7 > 64 THEN i + 7 - 64 ELSE i + 7 END}) \
         WHERE s <> t AND NOT (s)-[:Friend]->(t) \
         CREATE (s)-[:Friend {bench_capacity: 1 + ((s.id * 31 + t.id * 17) % 20)}]->(t)",
    )
    .await;

    graph_query(con, graph, "CREATE INDEX FOR (u:User) ON (u.id)").await;
    graph_query(con, graph, "CREATE INDEX FOR (u:User) ON (u.age)").await;

    // Tight readiness loop without sleeps: poll index status a few times.
    for _ in 0..50 {
        let reply = graph_query(
            con,
            graph,
            "CALL db.indexes() YIELD label, properties, status \
             RETURN label, properties, status",
        )
        .await;
        let s = format!("{:?}", reply);
        if s.contains("User") && s.contains("id") && s.contains("OPERATIONAL") {
            break;
        }
    }
}

async fn assert_graph_invariants(
    con: &mut MultiplexedConnection,
    graph: &str,
) {
    let nodes = graph_query(con, graph, "MATCH (n:User) RETURN count(n)").await;
    let edges = graph_query(con, graph, "MATCH ()-[r:Friend]->() RETURN count(r)").await;
    let missing = graph_query(
        con,
        graph,
        "MATCH ()-[r:Friend]->() WHERE r.bench_capacity IS NULL OR r.bench_capacity <= 0 RETURN count(r)",
    )
    .await;
    let multi = graph_query(
        con,
        graph,
        "MATCH (s:User)-[:Friend]->(t:User) \
         WITH s, t, count(*) AS c \
         WITH sum(CASE WHEN c > 1 THEN 1 ELSE 0 END) AS multi_pairs \
         RETURN multi_pairs",
    )
    .await;
    let s = format!("nodes={nodes:?} edges={edges:?} missing={missing:?} multi={multi:?}");
    fn scalar(v: &redis::Value) -> Option<f64> {
        let redis::Value::Array(parts) = v else {
            return None;
        };
        let redis::Value::Array(rows) = parts.get(1)? else {
            return None;
        };
        let redis::Value::Array(row) = rows.first()? else {
            return None;
        };
        match row.first()? {
            redis::Value::Int(n) => Some(*n as f64),
            redis::Value::Double(n) => Some(*n),
            redis::Value::BulkString(bytes) => std::str::from_utf8(bytes).ok()?.parse().ok(),
            _ => None,
        }
    }
    assert_eq!(
        scalar(&missing),
        Some(0.0),
        "capacities must be non-null positive: {s}"
    );
    assert_eq!(
        scalar(&multi),
        Some(0.0),
        "Friend multi-edges must not exist: {s}"
    );
    assert!(scalar(&nodes).unwrap() > 0.0, "expected users present: {s}");
}

fn build_workload() -> benchmark::oltp_workload::GeneratedOltpWorkload {
    let opts = OltpAlgorithmOptions {
        algorithms: Some("all".into()),
        algorithm_ratio_per_algorithm: Some(ALGO_RATIO),
        seed: Some(SEED),
    };
    let config = opts.resolve().unwrap().expect("algorithms configured");
    assert_eq!(config.algorithms.len(), 10);
    assert_eq!(
        config.quotas(REQUESTS, WRITE_RATIO).unwrap(),
        (20, 250, 550),
        "20 each family, 250 writes, 550 ordinary reads"
    );

    let repo = UsersQueriesRepository::new(
        N_USERS,
        128,
        Flavour::FalkorDB,
        AlgorithmQuerySelection::default(),
        QueryCoverageProfile::Baseline,
    );
    let workload = repo
        .oltp_queries(REQUESTS, WRITE_RATIO, config)
        .expect("oltp_queries");
    assert_eq!(workload.queries.len(), REQUESTS);
    assert_eq!(workload.metadata.write_requests, 250);
    assert_eq!(workload.metadata.ordinary_read_requests, 550);

    // 10 families × 20 + planned map
    let mut algo_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut live = 0usize;
    let mut writes = 0usize;
    for q in &workload.queries {
        if q.live_algorithm {
            live += 1;
            *algo_counts.entry(q.q_name.clone()).or_default() += 1;
            assert!(is_oltp_algorithm_query(&q.q_name), "{}", q.q_name);
        } else if q.q_type == QueryType::Write {
            writes += 1;
        }
    }
    assert_eq!(live, 200, "10 families × 20");
    assert_eq!(writes, 250);
    for name in oltp_q::all_query_names() {
        assert_eq!(
            algo_counts.get(*name).copied().unwrap_or(0),
            20,
            "expected 20 of {name}"
        );
    }
    // Ordinary mutation pool should expose many distinct write templates.
    let write_names: BTreeSet<_> = workload
        .catalog
        .iter()
        .filter(|e| e.q_type == QueryType::Write)
        .map(|e| e.name.as_str())
        .collect();
    assert!(
        write_names.len() >= 10,
        "expected a broad ordinary mutation pool, got {:?}",
        write_names
    );
    workload
}

fn wrap_msg(payload: PreparedQuery) -> Msg<PreparedQuery> {
    Msg {
        start_time: Instant::now(),
        offset: 0,
        payload,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn oltp_worker_path_parallel_load_and_adversarial_seeds() {
    let Some(endpoints) = endpoints() else {
        eprintln!("ALGORITHM_TEST_ENDPOINTS unset — skipping oltp_worker_tests");
        return;
    };

    for endpoint in endpoints {
        let graph = unique_graph("main");
        let mut con = redis_con(&endpoint).await;
        load_disposable_graph(&mut con, &graph).await;
        assert_graph_invariants(&mut con, &graph).await;

        let workload = build_workload();
        let falkor = Falkor::new_with_endpoint(Some(endpoint.clone()))
            .start()
            .await
            .expect("falkor start");
        falkor
            .client_for_graph(&graph)
            .await
            .unwrap()
            .ensure_live_algorithm_inputs_ready(true)
            .await
            .unwrap();

        let hist = Arc::new(TokioMutex::new(
            histogram::Histogram::new(7, 64).expect("hist"),
        ));
        let tracker =
            Arc::new(PerQueryLatency::new(workload.catalog.clone()).expect("per-query tracker"));

        run_falkor_graph_queries(
            &falkor,
            &graph,
            PARALLEL,
            MPS,
            None,
            workload.queries.clone(),
            hist,
            tracker.clone(),
            None,
        )
        .await
        .expect("run_falkor_graph_queries");

        let (total, failures, timeouts) = tracker.totals_summary();
        assert_eq!(
            (total, failures, timeouts),
            (REQUESTS as u64, 0, 0),
            "endpoint={endpoint} graph={graph} totals"
        );

        // Per-family algorithm outcomes: attempted (success + noop) without procedure errors.
        for name in oltp_q::all_query_names() {
            let entry = workload
                .catalog
                .iter()
                .find(|e| e.name == *name)
                .unwrap_or_else(|| panic!("catalog missing {name}"));
            let idx = entry.id as usize;
            let attempted = tracker.totals[idx].load(std::sync::atomic::Ordering::Relaxed);
            let fail = tracker.failures[idx].load(std::sync::atomic::Ordering::Relaxed);
            let to = tracker.timeouts[idx].load(std::sync::atomic::Ordering::Relaxed);
            let ok = tracker.successes[idx].load(std::sync::atomic::Ordering::Relaxed);
            // successes + noops = attempted - fail - timeout; noops are counted only in totals.
            let noops = attempted.saturating_sub(ok + fail + to);
            assert_eq!(attempted, 20, "{name} attempted on {endpoint}");
            assert_eq!(fail, 0, "{name} procedure failures on {endpoint}");
            assert_eq!(to, 0, "{name} timeouts on {endpoint}");
            assert!(
                ok + noops == 20,
                "{name}: ok={ok} noops={noops} (seedless allowed)"
            );
        }

        assert_graph_invariants(&mut con, &graph).await;
        // --- Adversarial seed path via execute_prepared_query ---
        let mut client = falkor
            .client_for_graph(&graph)
            .await
            .expect("client_for_graph");

        // Duplicate User ids (write noise) — queries must still complete.
        graph_query(&mut con, &graph, "CREATE (:User {id: 1, age: 99})").await;
        graph_query(&mut con, &graph, "CREATE (:User {id: 2, age: 99})").await;

        for fam in ["bfs", "sppaths", "sspaths", "maxflow", "pagerank", "wcc"] {
            let mut pq = PreparedQuery::new(
                0,
                oltp_q::query_name(fam).unwrap().into(),
                QueryType::Read,
                oltp_q::query(fam, 1, 7).unwrap(),
            );
            pq.live_algorithm = true;
            let r = client
                .execute_prepared_query("adv", &wrap_msg(pq), &None)
                .await;
            match r {
                Ok(()) | Err(BenchmarkError::AlgorithmNoOp(_)) => {}
                Err(e) => panic!("duplicate-id {fam} unexpected error: {e}"),
            }
        }

        // Deleted high seed → seedless no-op for seeded templates.
        for fam in ["bfs", "sppaths", "sspaths", "maxflow"] {
            let mut pq = PreparedQuery::new(
                0,
                oltp_q::query_name(fam).unwrap().into(),
                QueryType::Read,
                oltp_q::query(fam, 10_000, 7).unwrap(),
            );
            pq.live_algorithm = true;
            let r = client
                .execute_prepared_query("seedless", &wrap_msg(pq), &None)
                .await;
            match r {
                Err(BenchmarkError::AlgorithmNoOp(msg)) => {
                    assert!(
                        msg.contains("seedless") || msg.contains("empty-graph"),
                        "{fam}: {msg}"
                    );
                }
                other => panic!("{fam} expected AlgorithmNoOp seedless, got {other:?}"),
            }
        }

        // Empty graph: delete all nodes, run all 10 families.
        graph_query(&mut con, &graph, "MATCH (n) DETACH DELETE n").await;
        for name in oltp_q::all_query_names() {
            let mut pq = PreparedQuery::new(
                0,
                (*name).into(),
                QueryType::Read,
                oltp_q::query(name, 1, 7).unwrap(),
            );
            pq.live_algorithm = true;
            let r = client
                .execute_prepared_query("empty", &wrap_msg(pq), &None)
                .await;
            match r {
                Ok(()) => {
                    // Global algos may still return a zeroed aggregate row (Executed path
                    // only if validate accepts zeros as empty-graph → NoOp). Prefer NoOp.
                }
                Err(BenchmarkError::AlgorithmNoOp(_)) => {}
                Err(e) => panic!("empty-graph {name} must not hard-fail: {e}"),
            }
        }

        graph_query(&mut con,&graph,
            "CREATE (a:User {id:1}), (b:User {id:2}), (a)-[:Friend {bench_capacity:1}]->(b), (a)-[:Friend {bench_capacity:2}]->(b)"
        ).await;
        assert!(client
            .ensure_live_algorithm_inputs_ready(true)
            .await
            .unwrap_err()
            .to_string()
            .contains("parallel"));
        graph_query(
            &mut con,
            &graph,
            "MATCH ()-[r:Friend]->() SET r.bench_capacity=0",
        )
        .await;
        assert!(client
            .ensure_live_algorithm_inputs_ready(false)
            .await
            .unwrap_err()
            .to_string()
            .contains("positive"));
        graph_delete(&mut con, &graph).await;
    }
}

#[test]
fn oltp_workload_quotas_and_names_are_stable_offline() {
    let _ = build_workload();
    assert!(oltp_q::is_oltp_algorithm_query("algo_pagerank_summary"));
    assert!(!oltp_q::is_oltp_algorithm_query("shortest_path"));
    assert_eq!(oltp_q::all_query_names().len(), 10);
}
