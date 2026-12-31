//! In-process RESP Redis stub for `algorithm_suite::run` CI (no Docker).
//!
//! Lead wiring: `#[cfg(test)] mod mock_redis;` in `algorithm_suite.rs` with this file at
//! `src/algorithm_suite/mock_redis.rs`. Uses `super::*` for private runner helpers.
//!
//! Canned GRAPH rows come from catalog `Expected` so `catalog::validate` runs for real.
//! State is a `Mutex` map — safe under mixed dual-lane concurrent connections.

#![cfg(test)]

use super::*;
use crate::algorithm_catalog::{self as catalog, Expected};
use redis::Value as Rv;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Clone, Debug, Default)]
struct FailureMode {
    timeout_contains: Option<String>,
    malformed_rows: bool,
    invalid_capacity: bool,
    missing_index: bool,
    duplicate_ids: bool,
    missing_graph: bool,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mock_mixed_timeout_stops_both_lanes() {
    let perf = format!("bench_algorithms_data_mixed_timeout_{}", std::process::id());
    let (endpoint, state, _) = spawn_mock(
        &perf,
        FailureMode {
            timeout_contains: Some("CALL algo.BFS(s, 2, 'Friend')".into()),
            ..Default::default()
        },
    )
    .await;
    let mut options = opts(endpoint, tmp("mixed-timeout"), &perf);
    options.mode = AlgorithmMode::Mixed;
    options.algorithms = "bfs".into();
    options.warmups = 0;
    options.write_ratio = 0.0;
    options.algorithm_share = 0.5;
    run(options.clone()).await.unwrap_err();
    let value = report(&options.results_dir).await;
    assert_eq!(value["quarantined"], json!(true));
    assert!(value["measurement_attempted"].as_u64().unwrap() < 100);
    assert!(state.lock().unwrap().deleted.is_empty());
}

#[derive(Debug)]
struct MockState {
    graphs: HashMap<String, (u64, u64)>,
    deleted: Vec<String>,
    perf_graph: String,
    fail: FailureMode,
    timed_out: bool,
    connections: usize,
    telemetry: HashMap<String, Vec<Rv>>,
}

impl MockState {
    fn new(
        perf: &str,
        fail: FailureMode,
    ) -> Self {
        let mut graphs = HashMap::new();
        graphs.insert(perf.to_string(), (10, 12));
        Self {
            graphs,
            deleted: Vec::new(),
            perf_graph: perf.into(),
            fail,
            timed_out: false,
            connections: 0,
            telemetry: HashMap::new(),
        }
    }
}

fn enc(v: &Rv) -> Vec<u8> {
    match v {
        Rv::Nil => b"$-1\r\n".to_vec(),
        Rv::Int(n) => format!(":{n}\r\n").into_bytes(),
        Rv::SimpleString(s) => format!("+{s}\r\n").into_bytes(),
        Rv::BulkString(b) => {
            let mut o = format!("${}\r\n", b.len()).into_bytes();
            o.extend_from_slice(b);
            o.extend_from_slice(b"\r\n");
            o
        }
        Rv::Array(a) => {
            let mut o = format!("*{}\r\n", a.len()).into_bytes();
            for x in a {
                o.extend(enc(x));
            }
            o
        }
        Rv::Boolean(b) => enc(&Rv::Int(i64::from(*b))),
        Rv::Double(n) => enc(&Rv::BulkString(n.to_string().into_bytes())),
        _ => b"+OK\r\n".to_vec(),
    }
}
fn err(m: &str) -> Vec<u8> {
    format!("-ERR {m}\r\n").into_bytes()
}
fn ok() -> Vec<u8> {
    b"+OK\r\n".to_vec()
}
fn bulk(s: &str) -> Rv {
    Rv::BulkString(s.as_bytes().to_vec())
}
fn graph_rows(rows: Vec<Vec<Rv>>) -> Rv {
    Rv::Array(vec![
        Rv::Array(vec![]),
        Rv::Array(rows.into_iter().map(Rv::Array).collect()),
        Rv::Array(vec![]),
    ])
}
fn graph_stats() -> Rv {
    Rv::Array(vec![Rv::Array(vec![bulk("Nodes created: 1")])])
}
fn cell(v: &serde_json::Value) -> Rv {
    match v {
        serde_json::Value::Null => Rv::Nil,
        serde_json::Value::Bool(b) => Rv::Boolean(*b),
        serde_json::Value::Number(n) => n
            .as_i64()
            .map(Rv::Int)
            .or_else(|| n.as_u64().map(|u| Rv::Int(u as i64)))
            .unwrap_or_else(|| bulk(&n.to_string())),
        serde_json::Value::String(s) => bulk(s),
        o => bulk(&o.to_string()),
    }
}
fn rows_from_expected(
    exp: &Expected,
    eligible: u64,
) -> Vec<Vec<Rv>> {
    match exp {
        Expected::Exact { rows } => rows.iter().map(|r| r.iter().map(cell).collect()).collect(),
        Expected::Empty => vec![],
        Expected::Partitions {
            id_col,
            part_col,
            groups,
        } => {
            let mut out = Vec::new();
            for (pi, g) in groups.iter().enumerate() {
                for id in g {
                    let w = (*id_col).max(*part_col) + 1;
                    let mut row = vec![Rv::Nil; w];
                    row[*id_col] = Rv::Int(*id);
                    row[*part_col] = Rv::Int(pi as i64);
                    out.push(row);
                }
            }
            out
        }
        Expected::Summary {
            min_rows, cells, ..
        } => {
            let mut table = vec![vec![Rv::Int(1); 8]; (*min_rows).max(1)];
            for c in cells {
                use catalog::CellCheck::*;
                let (r, col, val) = match c {
                    Eq { row, col, value } => (*row, *col, cell(value)),
                    Approx {
                        row, col, value, ..
                    } => (*row, *col, bulk(&value.to_string())),
                    Range { row, col, min, max } => {
                        (*row, *col, bulk(&((min + max) / 2.0).to_string()))
                    }
                    Finite { row, col } => (*row, *col, bulk("1.0")),
                    Gte { row, col, value } => (*row, *col, bulk(&(value + 1.0).to_string())),
                    EqEligible { row, col } => (*row, *col, Rv::Int(eligible as i64)),
                };
                if r < table.len() {
                    if col >= table[r].len() {
                        table[r].resize(col + 1, Rv::Int(0));
                    }
                    table[r][col] = val;
                }
            }
            table
        }
    }
}
fn norm(s: &str) -> String {
    s.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Graphs are `{prefix}_{fixture_id}`; fixture ids may contain underscores (`flow_multi`).
fn fixture_id_of(graph: &str) -> Option<&'static str> {
    let mut best: Option<&'static str> = None;
    for fx in catalog::fixtures() {
        let suffix = format!("_{}", fx.id);
        if graph.ends_with(&suffix) && best.map(|b| fx.id.len() > b.len()).unwrap_or(true) {
            best = Some(fx.id);
        }
    }
    best
}

fn try_parse(buf: &mut Vec<u8>) -> Option<Vec<String>> {
    if buf.is_empty() {
        return None;
    }
    if buf[0] != b'*' {
        let i = buf.windows(2).position(|w| w == b"\r\n")?;
        let line = String::from_utf8_lossy(&buf[..i]).to_string();
        *buf = buf[i + 2..].to_vec();
        return Some(line.split_whitespace().map(str::to_string).collect());
    }
    // Byte-accurate RESP array of bulk strings.
    let mut i = 0usize;
    let read_line = |b: &[u8], i: &mut usize| -> Option<String> {
        let start = *i;
        while *i + 1 < b.len() {
            if b[*i] == b'\r' && b[*i + 1] == b'\n' {
                let s = String::from_utf8_lossy(&b[start..*i]).into_owned();
                *i += 2;
                return Some(s);
            }
            *i += 1;
        }
        None
    };
    let head = read_line(buf, &mut i)?;
    let n: usize = head.get(1..)?.parse().ok()?;
    let mut args = Vec::with_capacity(n);
    for _ in 0..n {
        let al = read_line(buf, &mut i)?;
        let len: usize = al.get(1..)?.parse().ok()?;
        if i + len + 2 > buf.len() {
            return None;
        }
        args.push(String::from_utf8_lossy(&buf[i..i + len]).into_owned());
        i += len + 2;
    }
    *buf = buf[i..].to_vec();
    Some(args)
}

async fn read_cmd(
    r: &mut (impl AsyncReadExt + Unpin),
    buf: &mut Vec<u8>,
) -> Option<Vec<String>> {
    loop {
        if let Some(c) = try_parse(buf) {
            return Some(c);
        }
        let mut t = [0u8; 8192];
        let n = r.read(&mut t).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&t[..n]);
        if buf.len() > 16_000_000 {
            return None;
        }
    }
}

fn handle(
    args: &[String],
    st: &mut MockState,
) -> Vec<u8> {
    let cmd = args
        .first()
        .map(|s| s.to_ascii_uppercase())
        .unwrap_or_default();
    match cmd.as_str() {
        "PING" => b"+PONG\r\n".to_vec(),
        "AUTH" | "SELECT" | "CLIENT" | "COMMAND" | "INFO" | "HELLO" | "READONLY" => ok(),
        "MODULE" => enc(&Rv::Array(vec![Rv::Array(vec![
            bulk("name"),
            bulk("graphdata"),
            bulk("ver"),
            Rv::Int(60402),
        ])])),
        "EXISTS" => {
            let g = args.get(1).map(String::as_str).unwrap_or("");
            let hit = !(st.fail.missing_graph && g == st.perf_graph)
                && (st.graphs.contains_key(g) || g == st.perf_graph);
            enc(&Rv::Int(i64::from(hit)))
        }
        "GRAPH.DELETE" => {
            let g = args.get(1).cloned().unwrap_or_default();
            st.deleted.push(g.clone());
            st.graphs.remove(&g);
            ok()
        }
        "GRAPH.MEMORY" => enc(&Rv::Array(vec![bulk("total_graph_sz_mb"), bulk("1.5")])),
        "XREVRANGE" => {
            let graph = args
                .get(1)
                .map(|s| s.trim_start_matches("telemetry{").trim_end_matches('}'))
                .unwrap_or("");
            enc(&Rv::Array(
                st.telemetry
                    .get(graph)
                    .and_then(|entries| entries.last())
                    .cloned()
                    .into_iter()
                    .collect(),
            ))
        }
        "XRANGE" => {
            let graph = args
                .get(1)
                .map(|s| s.trim_start_matches("telemetry{").trim_end_matches('}'))
                .unwrap_or("");
            let after = args
                .get(2)
                .and_then(|id| stream_position(id.trim_start_matches('(')))
                .unwrap_or_default();
            let entries = st
                .telemetry
                .get(graph)
                .into_iter()
                .flatten()
                .filter(|entry| {
                    if let Rv::Array(parts) = entry {
                        return parts
                            .first()
                            .and_then(|v| scalar(v).ok())
                            .and_then(|v| v.as_str().and_then(stream_position))
                            .map(|id| id > after)
                            .unwrap_or(false);
                    }
                    false
                })
                .cloned()
                .collect();
            enc(&Rv::Array(entries))
        }
        "GRAPH.QUERY" | "GRAPH.RO_QUERY" => {
            let reply = handle_graph(args, st);
            if !reply.starts_with(b"-") {
                let graph = args.get(1).cloned().unwrap_or_default();
                let entries = st.telemetry.entry(graph).or_default();
                let id = format!("1000-{}", entries.len() + 1);
                entries.push(Rv::Array(vec![
                    bulk(&id),
                    Rv::Array(vec![
                        bulk("Query"),
                        bulk(args.get(2).map(String::as_str).unwrap_or("")),
                        bulk("Wait duration"),
                        bulk("0.25"),
                        bulk("Execution duration"),
                        bulk("1.5"),
                        bulk("Report duration"),
                        bulk("0.01"),
                    ]),
                ]));
            }
            reply
        }
        _ => ok(),
    }
}

fn handle_graph(
    args: &[String],
    st: &mut MockState,
) -> Vec<u8> {
    if st.timed_out {
        return err("Query timed out");
    }
    let graph = args.get(1).map(String::as_str).unwrap_or("");
    let q = args.get(2).map(String::as_str).unwrap_or("");
    let nq = norm(q);

    if let Some(pat) = &st.fail.timeout_contains {
        if q.contains(pat.as_str()) {
            st.timed_out = true;
            return err("Query timed out");
        }
    }
    if st.fail.malformed_rows && (nq.contains("algo.") || nq.contains("RETURN")) {
        return enc(&Rv::Array(vec![Rv::Array(vec![]), Rv::Array(vec![])]));
    }

    // Ordinary mixed writes: SET … RETURN count(n) must yield a data row, not stats-only.
    if nq.contains(" SET ") && nq.contains("RETURN") {
        return enc(&graph_rows(vec![vec![Rv::Int(1)]]));
    }
    if nq.starts_with("CREATE") || nq.contains(" SET ") {
        if nq.contains("AlgorithmCatalogProbe") {
            st.graphs.insert(graph.into(), (1, 0));
        } else if let Some(fid) = fixture_id_of(graph) {
            if let Some(fx) = catalog::fixture_query(fid) {
                st.graphs.insert(
                    graph.into(),
                    (fx.expected_node_count, fx.expected_edge_count),
                );
            }
        }
        return enc(&graph_stats());
    }
    if nq.contains("dbms.procedures()") {
        let rows = catalog::registry()
            .into_iter()
            .map(|a| vec![bulk(a.procedure)])
            .collect();
        return enc(&graph_rows(rows));
    }
    if nq.contains("db.indexes()") {
        return if st.fail.missing_index {
            enc(&graph_rows(vec![]))
        } else {
            enc(&graph_rows(vec![vec![
                bulk("User"),
                bulk("[id]"),
                bulk("OPERATIONAL"),
            ]]))
        };
    }
    if nq.contains("bench_capacity") && nq.contains("RETURN count(r)") {
        return enc(&graph_rows(vec![vec![Rv::Int(i64::from(
            st.fail.invalid_capacity,
        ))]]));
    }
    if nq.contains("count(n)-count(DISTINCT n.id)") {
        return enc(&graph_rows(vec![vec![Rv::Int(i64::from(
            st.fail.duplicate_ids,
        ))]]));
    }
    if nq.contains("RETURN s.id,d.id") || nq.contains("RETURN s.id, d.id") {
        return enc(&graph_rows(vec![vec![Rv::Int(1), Rv::Int(2)]]));
    }
    if nq.starts_with("MATCH (n) RETURN count(n)") || nq.contains("MATCH (n:User) RETURN count(n)")
    {
        let (n, _) = st.graphs.get(graph).copied().unwrap_or((10, 12));
        return enc(&graph_rows(vec![vec![Rv::Int(n as i64)]]));
    }
    if nq.contains("MATCH ()-[r]->() RETURN count(r)") {
        let (_, e) = st.graphs.get(graph).copied().unwrap_or((10, 12));
        return enc(&graph_rows(vec![vec![Rv::Int(e as i64)]]));
    }
    if nq.contains("RETURN count(n)") {
        return enc(&graph_rows(vec![vec![Rv::Int(1)]]));
    }

    // Fixture-scoped case match: identical Cypher can appear on multiple fixtures.
    let eligible = st.graphs.get(graph).map(|(n, _)| *n).unwrap_or(10);
    let fixture_id = fixture_id_of(graph).unwrap_or("");
    let mut pool = catalog::correctness_cases();
    pool.extend(catalog::performance_cases_with_counts(
        1, 2, true, 42, eligible,
    ));
    pool.extend(catalog::performance_cases_with_counts(
        1, 2, false, 42, eligible,
    ));
    if let Some(c) = pool
        .iter()
        .find(|c| c.fixture == fixture_id && norm(&c.query) == nq)
        .or_else(|| {
            pool.iter()
                .find(|c| c.fixture.is_empty() && norm(&c.query) == nq)
        })
    {
        return enc(&graph_rows(rows_from_expected(&c.expected, eligible)));
    }
    enc(&graph_rows(vec![vec![Rv::Int(1), Rv::Int(1), bulk("1.0")]]))
}

async fn serve(
    listener: TcpListener,
    st: Arc<Mutex<MockState>>,
) {
    loop {
        let Ok((mut sock, _)) = listener.accept().await else {
            break;
        };
        st.lock().unwrap().connections += 1;
        let st = Arc::clone(&st);
        tokio::spawn(async move {
            let mut buf = Vec::new();
            while let Some(cmd) = read_cmd(&mut sock, &mut buf).await {
                let reply = {
                    let mut g = st.lock().expect("mock state");
                    handle(&cmd, &mut g)
                };
                if sock.write_all(&reply).await.is_err() {
                    break;
                }
            }
        });
    }
}

async fn spawn_mock(
    perf: &str,
    fail: FailureMode,
) -> (String, Arc<Mutex<MockState>>, tokio::task::JoinHandle<()>) {
    let st = Arc::new(Mutex::new(MockState::new(perf, fail)));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let h = tokio::spawn(serve(listener, Arc::clone(&st)));
    (format!("falkor://127.0.0.1:{port}"), st, h)
}

fn opts(
    endpoint: String,
    dir: std::path::PathBuf,
    graph: &str,
) -> AlgorithmOptions {
    AlgorithmOptions {
        endpoint,
        algorithms: "all-supported".into(),
        mode: AlgorithmMode::Correctness,
        graph: graph.into(),
        repetitions: 1,
        warmups: 1,
        seed: 42,
        timeout_ms: 5_000,
        results_dir: dir,
        prepare_weighted: false,
        skip_unsupported: false,
        requests: 100,
        algorithm_share: 0.1,
        write_ratio: 0.05,
        allow_mixed_writes: false,
    }
}

fn tmp(tag: &str) -> std::path::PathBuf {
    let p = std::env::temp_dir().join(format!(
        "algo-mock-{tag}-{}-{}",
        std::process::id(),
        epoch_ms()
    ));
    std::fs::create_dir_all(&p).unwrap();
    p
}

async fn report(dir: &std::path::Path) -> Value {
    serde_json::from_slice(&tokio::fs::read(dir.join("algorithms.json")).await.unwrap()).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mock_correctness_isolated_weighted_mixed_and_cleanup() {
    let perf = format!("bench_algorithms_data_mock_{}", std::process::id());
    let (ep, st, _h) = spawn_mock(&perf, FailureMode::default()).await;
    let root = tmp("happy");

    let mut o = opts(ep.clone(), root.join("correctness"), &perf);
    run(o.clone()).await.expect("correctness");
    let rep = report(&o.results_dir).await;
    assert_eq!(rep["status"], json!("passed"));
    assert_eq!(rep["selected"].as_array().unwrap().len(), 10);
    assert_eq!(rep["quarantined"], json!(false));
    assert!(rep["samples"]
        .as_array()
        .unwrap()
        .iter()
        .all(|s| s["server_phases_us"]["execution_us"] == json!(1500.0)));
    {
        let g = st.lock().unwrap();
        assert!(g.deleted.iter().all(|d| d != &perf));
        assert!(!g.deleted.is_empty(), "owned graphs cleaned");
    }

    o.mode = AlgorithmMode::Isolated;
    o.results_dir = root.join("isolated");
    run(o.clone()).await.expect("isolated");
    assert_eq!(report(&o.results_dir).await["status"], json!("passed"));

    o.prepare_weighted = true;
    o.results_dir = root.join("weighted");
    run(o.clone()).await.expect("weighted");
    assert_eq!(report(&o.results_dir).await["status"], json!("passed"));

    // Dual-lane mixed: 100 total measurements (exact combined quota).
    o.prepare_weighted = false;
    o.mode = AlgorithmMode::Mixed;
    o.allow_mixed_writes = true;
    o.results_dir = root.join("mixed");
    let before_connections = st.lock().unwrap().connections;
    run(o.clone()).await.expect("mixed");
    let rep = report(&o.results_dir).await;
    assert_eq!(rep["status"], json!("passed"));
    assert_eq!(rep["concurrency"], json!(2));
    assert_eq!(st.lock().unwrap().connections, before_connections + 2);
    assert_eq!(
        rep["samples"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s["phase"] == "measurement")
            .count(),
        100
    );
    assert!(!st.lock().unwrap().deleted.iter().any(|d| d == &perf));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mock_timeout_quarantines_skips_delete() {
    let perf = format!("bench_algorithms_data_to_{}", std::process::id());
    let (ep, st, _) = spawn_mock(
        &perf,
        FailureMode {
            timeout_contains: Some("algo.BFS".into()),
            ..Default::default()
        },
    )
    .await;
    let mut o = opts(ep, tmp("timeout"), &perf);
    o.algorithms = "bfs".into();
    let _ = run(o.clone()).await.expect_err("timeout path");
    let rep = report(&o.results_dir).await;
    assert_eq!(rep["quarantined"], json!(true));
    assert!(rep["samples"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["status"] == "timeout"));
    assert!(!rep["owned_graphs_retained"].as_array().unwrap().is_empty());
    // After quarantine the runner must not issue GRAPH.DELETE (no further cleanup traffic).
    assert!(
        st.lock().unwrap().deleted.is_empty(),
        "GRAPH.DELETE must not run after quarantine"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mock_failure_injection_paths() {
    let root = tmp("fail");
    for (tag, fail, needle) in [
        (
            "idx",
            FailureMode {
                missing_index: true,
                ..Default::default()
            },
            "index",
        ),
        (
            "cap",
            FailureMode {
                invalid_capacity: true,
                ..Default::default()
            },
            "invalid",
        ),
        (
            "dup",
            FailureMode {
                duplicate_ids: true,
                ..Default::default()
            },
            "unique",
        ),
        (
            "miss",
            FailureMode {
                missing_graph: true,
                ..Default::default()
            },
            "does not exist",
        ),
    ] {
        let perf = format!("bench_algorithms_data_{tag}_{}", std::process::id());
        let (ep, _, _) = spawn_mock(&perf, fail).await;
        let mut o = opts(ep, root.join(tag), &perf);
        o.mode = AlgorithmMode::Isolated;
        o.algorithms = "bfs".into();
        let e = run(o).await.unwrap_err().to_string().to_ascii_lowercase();
        assert!(e.contains(needle), "{tag}: {e}");
    }
    let perf = format!("bench_algorithms_data_mal_{}", std::process::id());
    let (ep, _, _) = spawn_mock(
        &perf,
        FailureMode {
            malformed_rows: true,
            ..Default::default()
        },
    )
    .await;
    let mut o = opts(ep, root.join("mal"), &perf);
    o.algorithms = "bfs".into();
    assert!(run(o).await.is_err());
}
