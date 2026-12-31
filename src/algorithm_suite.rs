//! Native FalkorDB algorithm lane. Legacy workload files and defaults are intentionally unchanged.
use crate::algorithm_catalog::{self as catalog, Case};
use crate::error::{BenchmarkError::OtherError, BenchmarkResult};
use clap::{Args, ValueEnum};
use rand::{rngs::StdRng, seq::SliceRandom, SeedableRng};
use redis::{aio::MultiplexedConnection, Value as RedisValue};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum AlgorithmMode {
    Correctness,
    Isolated,
    Mixed,
}

async fn mixed_lane(
    mut con: MultiplexedConnection,
    graph: &str,
    work: Vec<Case>,
    timeout_ms: u32,
    cancelled: &std::sync::atomic::AtomicBool,
    admitted_at: Instant,
) -> Vec<Sample> {
    use std::sync::atomic::Ordering;
    let mut samples = Vec::new();
    for case in work {
        if cancelled.load(Ordering::SeqCst) {
            break;
        }
        let wait_us = admitted_at.elapsed().as_micros().min(u64::MAX as u128) as u64;
        // No auxiliary Redis commands in contention mode: another lane may time out.
        let mut result =
            sample_inner(&mut con, graph, &case, "measurement", timeout_ms, false).await;
        result.admission_wait_us = wait_us;
        if result.status != "success" {
            cancelled.store(true, Ordering::SeqCst);
        }
        samples.push(result);
    }

    samples
}

fn ordinary_case(
    source: i64,
    write: bool,
) -> Case {
    Case {
        id: if write {
            "ordinary-write"
        } else {
            "ordinary-read"
        }
        .into(),
        algorithm: "ordinary".into(),
        fixture: String::new(),
        eligible_node_count: None,
        query: if write {
            format!("MATCH (n:User {{id:{source}}}) SET n.bench_touch=coalesce(n.bench_touch,0)+1 RETURN count(n)")
        } else {
            format!("MATCH (n:User {{id:{source}}}) RETURN count(n)")
        },
        expected: catalog::Expected::Exact {
            rows: vec![vec![json!(1)]],
        },
    }
}

async fn complete_telemetry(
    con: &mut MultiplexedConnection,
    samples: &mut [Sample],
    cases: &[Case],
) {
    // CMD_INFO records can be published after the query response has been delivered.
    // Read them after the lane is finished, before deleting owned graph streams.
    let graphs: BTreeSet<_> = samples
        .iter()
        .filter(|s| s.status == "success" && s.telemetry_after_id.is_some())
        .map(|s| s.graph.clone())
        .collect();
    if graphs.is_empty() {
        return;
    }
    tokio::time::sleep(Duration::from_millis(20)).await;
    for graph in graphs {
        let lower = samples
            .iter()
            .filter(|s| s.graph == graph)
            .filter_map(|s| s.telemetry_after_id.as_deref())
            .min_by_key(|id| stream_position(id).unwrap_or_default())
            .unwrap_or("0-0");
        let response = tokio::time::timeout(
            Duration::from_secs(1),
            redis::cmd("XRANGE")
                .arg(format!("telemetry{{{graph}}}"))
                .arg(format!("({lower}"))
                .arg("+")
                .arg("COUNT")
                .arg(10_000)
                .query_async::<RedisValue>(con),
        )
        .await;
        let Some(RedisValue::Array(entries)) = response.ok().and_then(Result::ok) else {
            continue;
        };
        let mut used: BTreeSet<_> = samples
            .iter()
            .filter(|s| s.graph == graph)
            .filter_map(|s| {
                s.server_phases_us
                    .as_ref()?
                    .get("stream_id")?
                    .as_str()
                    .map(str::to_owned)
            })
            .collect();
        for s in samples
            .iter_mut()
            .filter(|s| s.graph == graph && s.status == "success" && s.server_phases_us.is_none())
        {
            let Some(marker) = s.telemetry_after_id.as_deref() else {
                continue;
            };
            let Some(case) = cases.iter().find(|c| c.id == s.case) else {
                continue;
            };
            let unused: Vec<_> = entries
                .iter()
                .filter(|entry| {
                    if let RedisValue::Array(parts) = entry {
                        return parts
                            .first()
                            .and_then(|v| scalar(v).ok())
                            .and_then(|v| v.as_str().map(str::to_owned))
                            .map(|id| !used.contains(&id))
                            .unwrap_or(false);
                    }
                    false
                })
                .cloned()
                .collect();
            if let Some(phases) =
                telemetry_phases(&RedisValue::Array(unused), &case.query, Some(marker))
            {
                if let Some(id) = phases.get("stream_id").and_then(Value::as_str) {
                    used.insert(id.to_string());
                }
                s.server_phases_us = Some(phases);
            }
        }
    }
}

#[derive(Debug, Clone, Args)]
pub struct AlgorithmOptions {
    #[arg(long)]
    pub endpoint: String,
    #[arg(long, default_value = "all-supported")]
    pub algorithms: String,
    #[arg(long, value_enum, default_value = "isolated")]
    pub mode: AlgorithmMode,
    /// Existing Pokec graph for isolated/mixed runs; never deleted by this command.
    #[arg(long, default_value = "falkor")]
    pub graph: String,
    #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u32).range(1..))]
    pub repetitions: u32,
    #[arg(long, default_value_t = 1)]
    pub warmups: u32,
    #[arg(long, default_value_t = 42)]
    pub seed: u64,
    #[arg(long, default_value_t = 20_000, value_parser = clap::value_parser!(u32).range(1..))]
    pub timeout_ms: u32,
    #[arg(long)]
    pub results_dir: PathBuf,
    /// Explicitly permit synthetic weight/cost backfill on the selected graph.
    #[arg(long)]
    pub prepare_weighted: bool,
    #[arg(long)]
    pub skip_unsupported: bool,
    #[arg(long, default_value_t = 1000, value_parser = clap::value_parser!(u32).range(1..))]
    pub requests: u32,
    /// Combined algorithm quota as a fraction of ALL mixed requests.
    #[arg(long, default_value_t = 0.01)]
    pub algorithm_share: f64,
    #[arg(long, default_value_t = 0.05)]
    pub write_ratio: f64,
    /// Mixed mode writes only User.bench_touch; acknowledge explicitly.
    #[arg(long)]
    pub allow_mixed_writes: bool,
}

pub fn is_timeout_message(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    ["timeout", "timed out", "deadline", "elapsed"]
        .iter()
        .any(|part| m.contains(part))
}

fn scalar(value: &RedisValue) -> BenchmarkResult<Value> {
    Ok(match value {
        RedisValue::Nil => Value::Null,
        RedisValue::Int(n) => json!(n),
        RedisValue::Double(n) if n.is_finite() => json!(n),
        RedisValue::Boolean(b) => json!(b),
        RedisValue::BulkString(bytes) => parse_scalar_string(
            std::str::from_utf8(bytes).map_err(|_| OtherError("Non-UTF8 scalar".into()))?,
        ),
        RedisValue::SimpleString(s) => parse_scalar_string(s),
        RedisValue::Array(a) => Value::Array(a.iter().map(scalar).collect::<BenchmarkResult<_>>()?),
        _ => return Err(OtherError("Unexpected or non-finite result value".into())),
    })
}

fn parse_scalar_string(s: &str) -> Value {
    serde_json::from_str(s).unwrap_or_else(|_| json!(s))
}

fn decode_rows(reply: RedisValue) -> BenchmarkResult<Vec<Vec<Value>>> {
    let RedisValue::Array(parts) = reply else {
        return Err(OtherError("Malformed GRAPH.QUERY response".into()));
    };
    // Write-only queries legitimately contain only statistics.
    if parts.len() == 1 {
        return Ok(Vec::new());
    }
    if parts.len() != 3 {
        return Err(OtherError(
            "Missing GRAPH.QUERY header, rows or statistics".into(),
        ));
    }
    let RedisValue::Array(rows) = &parts[1] else {
        return Err(OtherError("Malformed result rows".into()));
    };
    rows.iter()
        .map(|row| match row {
            RedisValue::Array(values) => values.iter().map(scalar).collect(),
            _ => Err(OtherError("Malformed result row".into())),
        })
        .collect()
}

async fn query(
    con: &mut MultiplexedConnection,
    graph: &str,
    text: &str,
    timeout_ms: u32,
    write: bool,
) -> BenchmarkResult<Vec<Vec<Value>>> {
    let mut cmd = redis::cmd(if write {
        "GRAPH.QUERY"
    } else {
        "GRAPH.RO_QUERY"
    });
    cmd.arg(graph).arg(text).arg("TIMEOUT").arg(timeout_ms);
    // This guards the ENTIRE reply including decoding/transport, not just query submission.
    let reply = tokio::time::timeout(
        Duration::from_millis(u64::from(timeout_ms) + 5_000),
        cmd.query_async::<RedisValue>(con),
    )
    .await
    .map_err(|_| {
        OtherError(
            "Client deadline elapsed; suite quarantined, server cancellation not assumed".into(),
        )
    })??;
    decode_rows(reply)
}

fn selected_algorithms(
    requested: &str,
    procedures: &BTreeSet<String>,
    skip: bool,
) -> BenchmarkResult<(Vec<String>, BTreeMap<String, String>)> {
    let registry = catalog::registry();
    let all = requested.trim().eq_ignore_ascii_case("all-supported");
    let ids: Vec<_> = if all {
        registry.iter().map(|a| a.id.to_string()).collect()
    } else {
        requested
            .split(',')
            .map(|s| s.trim().to_ascii_lowercase())
            .collect()
    };
    let mut selected = BTreeSet::new();
    let mut skipped = BTreeMap::new();
    for id in ids {
        let descriptor = registry
            .iter()
            .find(|a| a.id == id)
            .ok_or_else(|| OtherError(format!("Unknown algorithm '{id}'")))?;
        if procedures.contains(&descriptor.procedure.to_ascii_lowercase()) {
            selected.insert(id);
        } else if all || skip {
            skipped.insert(id, format!("Missing {}", descriptor.procedure));
        } else {
            return Err(OtherError(format!(
                "Required procedure {} is unavailable",
                descriptor.procedure
            )));
        }
    }
    if selected.is_empty() {
        return Err(OtherError("No supported algorithms selected".into()));
    }
    Ok((selected.into_iter().collect(), skipped))
}

#[derive(Debug, Serialize)]
struct Sample {
    case: String,
    algorithm: String,
    graph: String,
    phase: &'static str,
    status: &'static str,
    service_us: u64,
    admission_wait_us: u64,
    rows: Vec<Vec<Value>>,
    error: Option<String>,
    server_phases_us: Option<Value>,
    timeout_origin: Option<&'static str>,
    telemetry_after_id: Option<String>,
}

#[cfg(test)]
fn epoch_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

/// Non-cryptographic FNV-1a content identifier for reproducible fixture snapshots.
fn fixture_fingerprint(source: &str) -> String {
    let hash = source.bytes().fold(0xcbf29ce484222325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    });
    format!("fnv1a64:{hash:016x}")
}

fn id_index_ready(rows: &[Vec<Value>]) -> bool {
    rows.iter().any(|r| {
        r.len() == 3
            && r[0] == json!("User")
            && r[2] == json!("OPERATIONAL")
            && match &r[1] {
                Value::Array(properties) => properties.iter().any(|p| p == &json!("id")),
                Value::String(properties) => properties
                    .trim_matches(['[', ']'])
                    .split(',')
                    .any(|p| p.trim() == "id"),
                _ => false,
            }
    })
}

fn stream_position(id: &str) -> Option<(u128, u64)> {
    let (millis, sequence) = id.split_once('-')?;
    Some((millis.parse().ok()?, sequence.parse().ok()?))
}

fn telemetry_phases(
    reply: &RedisValue,
    text: &str,
    after_id: Option<&str>,
) -> Option<Value> {
    let RedisValue::Array(entries) = reply else {
        return None;
    };
    for entry in entries {
        let RedisValue::Array(parts) = entry else {
            continue;
        };
        if parts.len() != 2 {
            continue;
        }
        let id = scalar(&parts[0]).ok()?.as_str()?.to_string();
        if let Some(after) = after_id {
            if stream_position(&id)? <= stream_position(after)? {
                continue;
            }
        }
        let RedisValue::Array(flat) = &parts[1] else {
            continue;
        };
        let fields: BTreeMap<_, _> = flat
            .as_chunks::<2>()
            .0
            .iter()
            .filter_map(|pair| {
                let key = scalar(&pair[0]).ok()?.as_str()?.to_string();
                Some((key, scalar(&pair[1]).ok()?))
            })
            .collect();
        let normalize = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        if fields.get("Query").and_then(Value::as_str).map(normalize) != Some(normalize(text)) {
            continue;
        }
        let duration = |key: &str| {
            fields
                .get(key)
                .and_then(Value::as_f64)
                .filter(|n| n.is_finite() && *n >= 0.0)
                .map(|n| n * 1_000.0)
        };
        return Some(json!({"stream_id":id,"wait_us":duration("Wait duration"),
            "execution_us":duration("Execution duration"),"report_us":duration("Report duration")}));
    }
    None
}

async fn sample(
    con: &mut MultiplexedConnection,
    graph: &str,
    case: &Case,
    phase: &'static str,
    timeout_ms: u32,
) -> Sample {
    sample_inner(con, graph, case, phase, timeout_ms, true).await
}

async fn sample_inner(
    con: &mut MultiplexedConnection,
    graph: &str,
    case: &Case,
    phase: &'static str,
    timeout_ms: u32,
    diagnostics: bool,
) -> Sample {
    let before = if diagnostics {
        tokio::time::timeout(
            Duration::from_secs(1),
            redis::cmd("XREVRANGE")
                .arg(format!("telemetry{{{graph}}}"))
                .arg("+")
                .arg("-")
                .arg("COUNT")
                .arg(1)
                .query_async::<RedisValue>(con),
        )
        .await
        .ok()
        .and_then(Result::ok)
    } else {
        None
    };
    let marker = before
        .as_ref()
        .and_then(|value| match value {
            RedisValue::Array(entries) => entries.first(),
            _ => None,
        })
        .and_then(|entry| match entry {
            RedisValue::Array(parts) => parts.first(),
            _ => None,
        })
        .and_then(|id| scalar(id).ok())
        .and_then(|v| v.as_str().map(str::to_owned));
    let started = Instant::now();
    let reply = query(
        con,
        graph,
        &case.query,
        timeout_ms,
        case.id == "ordinary-write",
    )
    .await;
    let service_us = started.elapsed().as_micros().min(u64::MAX as u128) as u64;
    let (rows, error, status) = match reply {
        Ok(rows) => match catalog::validate(case, &rows) {
            Ok(()) => (rows, None, "success"),
            Err(e) => (rows, Some(e), "correctness-failure"),
        },
        Err(e) => {
            let message = e.to_string();
            let status = if is_timeout_message(&message) {
                "timeout"
            } else {
                "error"
            };
            (vec![], Some(message), status)
        }
    };
    let timeout_origin = if status == "timeout" {
        Some(
            if error
                .as_deref()
                .unwrap_or_default()
                .to_ascii_lowercase()
                .contains("client deadline")
            {
                "client-deadline"
            } else {
                "server-or-transport"
            },
        )
    } else {
        None
    };
    Sample {
        case: case.id.clone(),
        algorithm: case.algorithm.clone(),
        graph: graph.into(),
        phase,
        status,
        service_us,
        admission_wait_us: 0,
        rows,
        error,
        server_phases_us: None,
        timeout_origin,
        telemetry_after_id: before
            .as_ref()
            .map(|_| marker.unwrap_or_else(|| "0-0".into())),
    }
}

fn percentile(
    samples: &[u64],
    pct: usize,
) -> Option<u64> {
    if samples.is_empty() {
        return None;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    Some(sorted[(sorted.len() * pct).div_ceil(100).saturating_sub(1)])
}

fn summaries(samples: &[Sample]) -> Value {
    let mut groups: BTreeMap<&str, Vec<&Sample>> = BTreeMap::new();
    for s in samples.iter().filter(|s| s.phase == "measurement") {
        groups.entry(&s.case).or_default().push(s);
    }
    Value::Array(groups.into_iter().map(|(name, group)| {
        let successes: Vec<_> = group.iter().filter(|s| s.status == "success").map(|s| s.service_us).collect();
        json!({
            "case": name, "algorithm":group[0].algorithm,
            "approximation":catalog::registry().iter().find(|a|a.id==group[0].algorithm).map(|a|a.approximation),
            "attempted": group.len(), "successful": successes.len(),
            "empty":group.iter().filter(|s|s.status=="success" && s.rows.is_empty()).count(),
            "failed": group.iter().filter(|s| s.status != "success" && s.status!="timeout").count(),
            "timed_out": group.iter().filter(|s| s.status == "timeout").count(),
            "percentile_quality": if successes.len() >= 100 { "sampled" } else { "pilot-only" },
            "p50_us": percentile(&successes, 50),
            "p95_us": if successes.len() >= 100 { percentile(&successes,95) } else { None },
            "p99_us": if successes.len() >= 100 { percentile(&successes,99) } else { None },
            "service_total_us": successes.iter().sum::<u64>(),
        })
    }).collect())
}

fn validate_options(options: &AlgorithmOptions) -> BenchmarkResult<()> {
    if options.seed == 0 || options.seed > i64::MAX as u64 {
        return Err(OtherError(
            "Seed must be in 1..=i64::MAX; zero makes server sampling time-based".into(),
        ));
    }
    if options.graph.is_empty() || options.graph.contains(['{', '}']) {
        return Err(OtherError(
            "Graph name must be nonempty and contain no braces".into(),
        ));
    }
    for ratio in [options.algorithm_share, options.write_ratio] {
        if !ratio.is_finite() || !(0.0..=1.0).contains(&ratio) {
            return Err(OtherError("Ratios must be finite values in 0..1".into()));
        }
    }
    if options.algorithm_share + options.write_ratio > 1.0 {
        return Err(OtherError(
            "Algorithm share plus write ratio exceeds one".into(),
        ));
    }
    if options.mode == AlgorithmMode::Correctness && options.prepare_weighted {
        return Err(OtherError(
            "--prepare-weighted applies only to an existing performance graph".into(),
        ));
    }
    if options.mode == AlgorithmMode::Mixed
        && options.write_ratio > 0.0
        && !options.allow_mixed_writes
    {
        return Err(OtherError(
            "Mixed writes require --allow-mixed-writes (sets User.bench_touch)".into(),
        ));
    }
    if (options.prepare_weighted
        || (options.mode == AlgorithmMode::Mixed && options.write_ratio > 0.0))
        && !options.graph.starts_with("bench_algorithms_data_")
    {
        return Err(OtherError("Dataset mutations require a dedicated graph named bench_algorithms_data_*; baseline graphs are read-only".into()));
    }
    Ok(())
}

/// Exact overall quotas, deterministic case assignment and seeded order.
pub fn mixed_schedule(
    total: usize,
    algorithms: usize,
    share: f64,
    writes: f64,
    seed: u64,
) -> Vec<(char, usize)> {
    let algo_count = ((total as f64 * share).round() as usize).min(total);
    let write_count = ((total as f64 * writes).round() as usize).min(total - algo_count);
    let mut work = Vec::with_capacity(total);
    for i in 0..algo_count {
        work.push(('a', i % algorithms.max(1)));
    }
    work.extend((0..write_count).map(|_| ('w', 0)));
    work.extend((work.len()..total).map(|_| ('r', 0)));
    work.shuffle(&mut StdRng::seed_from_u64(seed));
    work
}

async fn graph_counts(
    con: &mut MultiplexedConnection,
    graph: &str,
    timeout: u32,
) -> BenchmarkResult<(u64, u64)> {
    let nodes = query(con, graph, "MATCH (n) RETURN count(n)", timeout, false).await?;
    let edges = query(
        con,
        graph,
        "MATCH ()-[r]->() RETURN count(r)",
        timeout,
        false,
    )
    .await?;
    Ok((one_u64(&nodes)?, one_u64(&edges)?))
}

fn one_u64(rows: &[Vec<Value>]) -> BenchmarkResult<u64> {
    if rows.len() == 1 && rows[0].len() == 1 {
        if let Some(n) = rows[0][0].as_u64() {
            return Ok(n);
        }
    }
    Err(OtherError(
        "Expected exactly one nonnegative integer scalar".into(),
    ))
}

/// Discover native procedure names without relying on fixed-four booleans.
pub async fn discover(
    con: &mut MultiplexedConnection,
    graph: &str,
    timeout: u32,
) -> BenchmarkResult<BTreeSet<String>> {
    let rows = query(
        con,
        graph,
        "CALL dbms.procedures() YIELD name RETURN name",
        timeout,
        false,
    )
    .await?;
    rows.iter()
        .map(|r| {
            r.first()
                .and_then(Value::as_str)
                .map(str::to_ascii_lowercase)
                .ok_or_else(|| OtherError("Invalid procedure catalog row".into()))
        })
        .collect()
}

/// Shared native preflight for legacy normal and multi-graph workloads.
pub async fn preflight_queries(
    endpoint: &str,
    graph: &str,
    queries: &[crate::queries_repository::PreparedQuery],
) -> BenchmarkResult<()> {
    let endpoint = Some(endpoint.to_string());
    let url = crate::falkor::falkor_endpoint_to_redis_url(endpoint.as_ref());
    let mut con = redis::Client::open(url)?
        .get_multiplexed_async_connection()
        .await?;
    let procedures = discover(&mut con, graph, 30_000).await?;
    for algorithm in catalog::registry() {
        let needle = format!("{}(", algorithm.procedure.to_ascii_lowercase());
        if queries
            .iter()
            .any(|q| q.cypher.to_ascii_lowercase().contains(&needle))
            && !procedures.contains(&algorithm.procedure.to_ascii_lowercase())
        {
            return Err(OtherError(format!(
                "Graph {graph}: required {} is unavailable",
                algorithm.procedure
            )));
        }
    }
    Ok(())
}

pub async fn run(options: AlgorithmOptions) -> BenchmarkResult<()> {
    validate_options(&options)?;
    // Reserve a new archive directory; never truncate existing experiment results.
    tokio::fs::create_dir_all(&options.results_dir).await?;
    let report_path = options.results_dir.join("algorithms.json");
    let mut report_file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&report_path)
        .await?;
    let endpoint = Some(options.endpoint.clone());
    let url = crate::falkor::falkor_endpoint_to_redis_url(endpoint.as_ref());
    let connection: BenchmarkResult<MultiplexedConnection> = async {
        Ok(redis::Client::open(url)?
            .get_multiplexed_async_connection()
            .await?)
    }
    .await;
    let mut con = match connection {
        Ok(con) => con,
        Err(e) => {
            use tokio::io::AsyncWriteExt;
            report_file.write_all(&serde_json::to_vec_pretty(&json!({
                "schema_version":1,"status":"failed","phase":"connect","requested":options.algorithms,
                "error":"Could not connect to the requested endpoint","samples":[]
            }))?).await?;
            report_file.flush().await?;
            return Err(e);
        }
    };
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| OtherError(e.to_string()))?
        .as_nanos();
    let prefix = format!("bench_algorithms_{}_{}", std::process::id(), stamp);
    let discovery_graph = format!("{prefix}_catalog");
    // Discovery and all correctness work use only fresh, uniquely named owned graphs.
    let mut samples = Vec::new();
    let mut graphs = BTreeMap::<String, Value>::new();
    let mut owned = vec![discovery_graph.clone()];
    let mut selected = Vec::new();
    let mut skipped = BTreeMap::new();
    let mut cases = Vec::new();
    let mut quarantine = false;
    let mut capabilities = BTreeSet::new();
    let mut engine = Value::Null;
    let mut planned = BTreeMap::<String, u32>::new();
    let mut measured_at = None;
    let result: BenchmarkResult<()> = async {
        query(&mut con, &discovery_graph, "CREATE (:AlgorithmCatalogProbe)", options.timeout_ms, true).await?;
        let procedures = discover(&mut con, &discovery_graph, options.timeout_ms).await?;
        capabilities = procedures.clone();
        let modules: Vec<BTreeMap<String,RedisValue>> = redis::cmd("MODULE").arg("LIST").query_async(&mut con).await?;
        engine = json!(modules.iter().map(|m|json!({
            "name":m.get("name").and_then(|v|scalar(v).ok()),
            "version":m.get("ver").and_then(|v|scalar(v).ok())
        })).collect::<Vec<_>>());
        (selected, skipped) = selected_algorithms(&options.algorithms, &procedures, options.skip_unsupported)?;
        let checks: Vec<_> = catalog::correctness_cases().into_iter()
            .filter(|c| selected.contains(&c.algorithm)).collect();
        cases.extend(checks.clone());
        let fixtures: BTreeSet<_> = checks.iter().map(|c| c.fixture.clone()).collect();
        for fixture_id in fixtures {
            let spec = catalog::fixture_query(&fixture_id).ok_or_else(|| OtherError(format!("Unknown fixture {fixture_id}")))?;
            let graph = format!("{prefix}_{fixture_id}");
            owned.push(graph.clone());
            query(&mut con, &graph, spec.create_cypher, options.timeout_ms, true).await?;
            let counts = graph_counts(&mut con, &graph, options.timeout_ms).await?;
            if counts != (spec.expected_node_count, spec.expected_edge_count) {
                return Err(OtherError(format!("Fixture {fixture_id}: unexpected counts {counts:?}")));
            }
            graphs.insert(graph, json!({"kind":"correctness", "version":1,"fingerprint":fixture_fingerprint(spec.create_cypher),
                "nodes":counts.0,"edges":counts.1,"fixture":fixture_id,"source":spec.create_cypher}));
        }
        for case in &checks {
            let graph = format!("{prefix}_{}", case.fixture);
            let s = sample(&mut con, &graph, case, "correctness", options.timeout_ms).await;
            let failed = s.status != "success";
            quarantine |= s.status == "timeout";
            samples.push(s);
            if failed { return Err(OtherError(format!("Correctness/preflight failed: {}", case.id))); }
        }
        if options.mode == AlgorithmMode::Correctness { return Ok(()); }
        let exists: bool = redis::cmd("EXISTS").arg(&options.graph).query_async(&mut con).await?;
        if !exists { return Err(OtherError("Performance graph does not exist; refusing to create it".into())); }
        if options.prepare_weighted {
            query(&mut con, &options.graph,
                "MATCH (s:User)-[r:Friend]->(d:User) SET r.bench_weight=1+((s.id*13+d.id*7)%97), r.bench_cost=1+((s.id+d.id)%11), r.bench_capacity=coalesce(r.bench_capacity,1+((s.id*31+d.id*17)%20))",
                options.timeout_ms, true).await?;
        }
        let counts = graph_counts(&mut con, &options.graph, options.timeout_ms).await?;
        let indexes = query(&mut con,&options.graph,
            "CALL db.indexes() YIELD label,properties,status RETURN label,properties,status", options.timeout_ms,false).await?;
        if !id_index_ready(&indexes)
        {
            return Err(OtherError("An OPERATIONAL :User(id) index is required before performance timing".into()));
        }
        let invalid = query(&mut con, &options.graph,
            "MATCH (s:User)-[r:Friend]->(d:User) WHERE s.id IS NULL OR d.id IS NULL OR r.bench_capacity IS NULL OR r.bench_capacity<=0 RETURN count(r)",
            options.timeout_ms, false).await?;
        if one_u64(&invalid)? != 0 { return Err(OtherError("Invalid seed IDs or missing/nonpositive Friend capacities; prepare the dataset first".into())); }
        let seeds = query(&mut con, &options.graph,
            "MATCH (s:User)-[:Friend]->(d:User) WHERE s<>d RETURN s.id,d.id ORDER BY s.id,d.id LIMIT 1",
            options.timeout_ms, false).await?;
        let (source,target) = match seeds.as_slice() {
            [row] if row.len()==2 => (row[0].as_i64(),row[1].as_i64()),
            _ => (None,None),
        };
        let (source,target) = source.zip(target).ok_or_else(|| OtherError("No existing reachable integer seed pair".into()))?;
        let unique = query(&mut con, &options.graph,
            "MATCH (n:User) RETURN count(n)-count(DISTINCT n.id)", options.timeout_ms, false).await?;
        if one_u64(&unique)? != 0 { return Err(OtherError("User IDs must be unique and non-null".into())); }
        let memory: redis::RedisResult<RedisValue> = redis::cmd("GRAPH.MEMORY").arg("USAGE").arg(&options.graph).query_async(&mut con).await;
        graphs.insert(options.graph.clone(), json!({"kind":"pokec-compatible","version":1,"nodes":counts.0,
            "edges":counts.1,"weighted":options.prepare_weighted,"source":source,"target":target,
            "indexes":indexes, "memory_before":memory.ok().and_then(|v|scalar(&v).ok())}));
        let eligible=one_u64(&query(&mut con,&options.graph,"MATCH (n:User) RETURN count(n)",options.timeout_ms,false).await?)?;
        let performance: Vec<_> = catalog::performance_cases_with_counts(source,target,options.prepare_weighted,options.seed,eligible)
            .into_iter().filter(|c| selected.contains(&c.algorithm)).collect();
        if performance.is_empty() { return Err(OtherError("No performance cases selected".into())); }
        cases.extend(performance.clone());
        for case in &performance {
            for _ in 0..options.warmups {
                let s = sample(&mut con,&options.graph,case,"warmup",options.timeout_ms).await;
                let failed = s.status != "success";
                quarantine |= s.status == "timeout";
                samples.push(s);
                if failed { return Err(OtherError(format!("Warmup failed: {}",case.id))); }
            }
        }
        measured_at=Some(Instant::now());
        if options.mode == AlgorithmMode::Isolated {
            planned.extend(performance.iter().map(|c|(c.id.clone(),options.repetitions)));
            for case in &performance {
                for _ in 0..options.repetitions {
                    let s = sample(&mut con,&options.graph,case,"measurement",options.timeout_ms).await;
                    let failed = s.status != "success";
                    quarantine |= s.status == "timeout";
                    samples.push(s);
                    if failed { return Err(OtherError(format!("Measurement failed: {}",case.id))); }
                }
            }
        } else {
            let mut algorithm_work = Vec::new();
            let mut ordinary_work = Vec::new();
            let mut variant_cursors = BTreeMap::<String,usize>::new();
            for (kind,index) in mixed_schedule(options.requests as usize,selected.len(),options.algorithm_share,options.write_ratio,options.seed) {
                if kind == 'a' {
                    let family=&selected[index];
                    let variants:Vec<_>=performance.iter().filter(|c|c.algorithm==*family).collect();
                    let cursor=variant_cursors.entry(family.clone()).or_default();
                    algorithm_work.push(variants[*cursor % variants.len()].clone());
                    *planned.entry(variants[*cursor % variants.len()].id.clone()).or_default()+=1;
                    *cursor+=1;
                } else {
                    let case=ordinary_case(source,kind=='w');
                    *planned.entry(case.id.clone()).or_default()+=1;
                    ordinary_work.push(case);
                }
            }
            let cancelled=std::sync::atomic::AtomicBool::new(false);
            // A cloned MultiplexedConnection shares the same physical Redis client.
            // Use a separate client connection so module blocking cannot serialize both lanes.
            let ordinary_con=redis::Client::open(
                crate::falkor::falkor_endpoint_to_redis_url(Some(&options.endpoint)))?
                .get_multiplexed_async_connection().await?;
            let admitted=Instant::now();
            measured_at=Some(admitted);
            let (algorithm_samples,ordinary_samples)=tokio::join!(
                mixed_lane(con.clone(),&options.graph,algorithm_work,options.timeout_ms,&cancelled,admitted),
                mixed_lane(ordinary_con,&options.graph,ordinary_work,options.timeout_ms,&cancelled,admitted));
            samples.extend(algorithm_samples);
            samples.extend(ordinary_samples);
            quarantine |= samples.iter().any(|s|s.status=="timeout");
            if samples.iter().any(|s|s.status!="success") {
                return Err(OtherError("Mixed execution failed; both lanes stopped dispatching".into()));
            }
        }
        Ok(())
    }.await;
    let elapsed_us = measured_at.map(|start: Instant| start.elapsed().as_micros() as u64);
    if result.is_ok() {
        complete_telemetry(&mut con, &mut samples, &cases).await;
    }
    if let Err(e) = &result {
        quarantine |= is_timeout_message(&e.to_string());
    }
    // No further commands after timeout: never pretend a client deadline cancelled the server.
    if !quarantine {
        for graph in &owned {
            let cleanup: redis::RedisResult<RedisValue> = redis::cmd("GRAPH.DELETE")
                .arg(graph)
                .query_async(&mut con)
                .await;
            if cleanup.is_err() {
                graphs.entry(graph.clone()).or_default()["cleanup"] = json!("failed");
            }
        }
    }
    let not_run: Vec<_> = cases
        .iter()
        .filter(|c| !samples.iter().any(|s| s.case == c.id))
        .map(|c| c.id.clone())
        .collect();
    let attempted = samples.iter().filter(|s| s.phase == "measurement").count();
    let successful = samples
        .iter()
        .filter(|s| s.phase == "measurement" && s.status == "success")
        .count();
    let report = json!({
        "schema_version":1,"mode":options.mode,"requested":options.algorithms,
        "selected":selected,"skipped":skipped,"seed":options.seed,
        "native_procedures":capabilities,"engine_modules":engine,"registry":catalog::registry(),
        "concurrency":if options.mode==AlgorithmMode::Mixed {2} else {1},
        "mixed_execution":"one algorithm worker plus one independent ordinary worker; exact combined quota",
        "timeout_ms":options.timeout_ms,"warmups":options.warmups,"repetitions":options.repetitions,
        "requests":options.requests,"algorithm_share":options.algorithm_share,"write_ratio":options.write_ratio,
        "quota_denominator":"all mixed requests","graphs":graphs,"cases":cases,
        "summary":summaries(&samples),"samples":samples,
        "not_run":not_run,
        "planned_measurements":planned,"measurement_attempted":attempted,
        "measurement_successful":successful,"measurement_elapsed_us":elapsed_us,
        "successful_requests_per_second":elapsed_us.filter(|t|*t>0).map(|t|successful as f64*1_000_000.0/t as f64),
        "quarantined":quarantine,"owned_graphs_retained":if quarantine {owned} else {vec![]},
        "status":if result.is_ok() {"passed"} else {"failed"},
        "error":result.as_ref().err().map(ToString::to_string),
    });
    use tokio::io::AsyncWriteExt;
    report_file
        .write_all(&serde_json::to_vec_pretty(&report)?)
        .await?;
    report_file.flush().await?;
    tracing::info!("Algorithm suite archive: {}", report_path.display());
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixture_identifiers_and_index_readiness_are_stable() {
        assert_eq!(fixture_fingerprint("hello"), "fnv1a64:a430d84680aabd0b");
        assert_ne!(fixture_fingerprint("hello"), fixture_fingerprint("world"));
        assert!(id_index_ready(&[vec![
            json!("User"),
            json!("[id, age]"),
            json!("OPERATIONAL")
        ]]));
        assert!(id_index_ready(&[vec![
            json!("User"),
            json!(["id", "age"]),
            json!("OPERATIONAL")
        ]]));
        assert!(!id_index_ready(&[vec![
            json!("User"),
            json!(["id"]),
            json!("BUILDING")
        ]]));
        assert!(!id_index_ready(&[vec![
            json!("User"),
            Value::Null,
            json!("OPERATIONAL")
        ]]));
        assert!(!id_index_ready(&[]));
    }

    fn options() -> AlgorithmOptions {
        AlgorithmOptions {
            endpoint: "falkor://127.0.0.1:16422".into(),
            algorithms: "all-supported".into(),
            mode: AlgorithmMode::Correctness,
            graph: "falkor".into(),
            repetitions: 2,
            warmups: 1,
            seed: 42,
            timeout_ms: 20_000,
            results_dir: PathBuf::new(),
            prepare_weighted: false,
            skip_unsupported: false,
            requests: 100,
            algorithm_share: 0.1,
            write_ratio: 0.05,
            allow_mixed_writes: false,
        }
    }
    #[test]
    fn option_safety_and_cli_validation() {
        use clap::Parser;
        let mut o = options();
        assert!(validate_options(&o).is_ok());
        o.seed = 0;
        assert!(validate_options(&o).is_err());
        o.seed = u64::MAX;
        assert!(validate_options(&o).is_err());
        o = options();
        for bad in ["", "graph{injection}"] {
            o.graph = bad.into();
            assert!(validate_options(&o).is_err());
        }
        o = options();
        o.algorithm_share = f64::NAN;
        assert!(validate_options(&o).is_err());
        o = options();
        o.algorithm_share = 0.99;
        assert!(validate_options(&o).is_err());
        o = options();
        o.prepare_weighted = true;
        assert!(validate_options(&o).is_err());
        o.mode = AlgorithmMode::Isolated;
        assert!(validate_options(&o).is_err());
        o.graph = "bench_algorithms_data_test".into();
        assert!(validate_options(&o).is_ok());
        o = options();
        o.mode = AlgorithmMode::Mixed;
        assert!(validate_options(&o).is_err());
        o.allow_mixed_writes = true;
        assert!(validate_options(&o).is_err());
        o.graph = "bench_algorithms_data_test".into();
        assert!(validate_options(&o).is_ok());
        o.write_ratio = 0.0;
        o.allow_mixed_writes = false;
        o.graph = "falkor".into();
        assert!(validate_options(&o).is_ok());
        assert!(crate::cli::Cli::try_parse_from([
            "benchmark",
            "algorithms",
            "--endpoint",
            "redis://localhost",
            "--results-dir",
            "out",
            "--repetitions",
            "0"
        ])
        .is_err());
        let cli = crate::cli::Cli::try_parse_from([
            "benchmark",
            "algorithms",
            "--endpoint",
            "redis://localhost",
            "--results-dir",
            "out",
        ])
        .unwrap();
        if let crate::cli::Commands::Algorithms { options } = cli.command {
            assert_eq!(options.mode, AlgorithmMode::Isolated);
            assert_eq!(options.timeout_ms, 20_000);
        } else {
            panic!("Wrong subcommand");
        }
    }

    #[test]
    fn telemetry_units_and_query_matching() {
        let s = |text: &str| RedisValue::BulkString(text.as_bytes().to_vec());
        let fields = RedisValue::Array(vec![
            s("Query"),
            s("RETURN  1"),
            s("Wait duration"),
            s("0.25"),
            s("Execution duration"),
            s("1.5"),
            s("Report duration"),
            s("0.01"),
        ]);
        let reply = RedisValue::Array(vec![RedisValue::Array(vec![s("1000-0"), fields])]);
        let phases = telemetry_phases(&reply, "RETURN 1", Some("999-0")).unwrap();
        assert_eq!(phases["wait_us"], json!(250.0));
        assert_eq!(phases["execution_us"], json!(1500.0));
        assert!(telemetry_phases(&reply, "RETURN 2", Some("999-0")).is_none());
        assert!(telemetry_phases(&reply, "RETURN 1", Some("1000-0")).is_none());
        assert!(telemetry_phases(&reply, "RETURN 1", Some("1001-0")).is_none());
        assert!(telemetry_phases(&RedisValue::Nil, "RETURN 1", None).is_none());
    }

    #[test]
    fn reports_do_not_turn_failures_or_small_pilots_into_tail_percentiles() {
        let mut samples = Vec::new();
        for i in 0..100 {
            samples.push(Sample {
                case: "pilot".into(),
                algorithm: "bfs".into(),
                graph: "g".into(),
                phase: "measurement",
                status: if i == 99 { "timeout" } else { "success" },
                service_us: i,
                admission_wait_us: 0,
                rows: vec![],
                error: None,
                server_phases_us: None,
                timeout_origin: None,
                telemetry_after_id: None,
            });
        }
        let result = summaries(&samples);
        assert_eq!(result[0]["successful"], json!(99));
        assert_eq!(result[0]["timed_out"], json!(1));
        assert_eq!(result[0]["p99_us"], Value::Null);
        samples[99].status = "success";
        assert_eq!(summaries(&samples)[0]["p99_us"], json!(98));
    }

    /// Set ALGORITHM_TEST_ENDPOINTS to comma-separated disposable server endpoints.
    /// No shared graph is modified: all integration data uses unique owned graph keys.
    #[tokio::test]
    async fn live_native_suite_and_dataset_lifecycle() {
        let Ok(endpoints) = std::env::var("ALGORITHM_TEST_ENDPOINTS") else {
            return;
        };
        for endpoint in endpoints.split(',') {
            let mut o = options();
            o.endpoint = endpoint.into();
            let root = std::env::temp_dir().join(format!(
                "algorithm-suite-tests-{}-{}",
                std::process::id(),
                epoch_ms()
            ));
            o.results_dir = root.join("correctness");
            run(o.clone()).await.unwrap();
            let report: Value = serde_json::from_slice(
                &tokio::fs::read(o.results_dir.join("algorithms.json"))
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(report["selected"].as_array().unwrap().len(), 10);
            assert_eq!(report["status"], json!("passed"));
            assert!(report["not_run"].as_array().unwrap().is_empty());
            assert!(run(o.clone()).await.is_err()); // never overwrite the archive
            let ep = Some(endpoint.into());
            let mut con =
                redis::Client::open(crate::falkor::falkor_endpoint_to_redis_url(ep.as_ref()))
                    .unwrap()
                    .get_multiplexed_async_connection()
                    .await
                    .unwrap();
            let graph = format!(
                "bench_algorithms_data_live_{}_{}",
                std::process::id(),
                epoch_ms()
            );
            let fixture = catalog::fixture_query("core").unwrap();
            let create = fixture
                .create_cypher
                .replace(":AlgoNode", ":User")
                .replace("algo_id:", "id:")
                .replace(":ALGO_LINK", ":Friend");
            query(&mut con, &graph, &create, 20_000, true)
                .await
                .unwrap();
            // Readiness failure is explicit and still archives the correctness phase.
            o.mode = AlgorithmMode::Isolated;
            o.graph = graph.clone();
            o.results_dir = root.join("missing-index");
            assert!(run(o.clone())
                .await
                .unwrap_err()
                .to_string()
                .contains("index"));
            query(
                &mut con,
                &graph,
                "CREATE INDEX FOR (n:User) ON (n.id)",
                20_000,
                true,
            )
            .await
            .unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
            let before = graph_counts(&mut con, &graph, 20_000).await.unwrap();
            o.results_dir = root.join("isolated");
            run(o.clone()).await.unwrap();
            assert_eq!(
                graph_counts(&mut con, &graph, 20_000).await.unwrap(),
                before
            );
            let missing = one_u64(
                &query(
                    &mut con,
                    &graph,
                    "MATCH (n:User) WHERE n.bench_touch IS NOT NULL RETURN count(n)",
                    20_000,
                    false,
                )
                .await
                .unwrap(),
            )
            .unwrap();
            assert_eq!(missing, 0); // isolated mode is read-only on caller data
            o.prepare_weighted = true;
            o.results_dir = root.join("weighted");
            run(o.clone()).await.unwrap();
            let weights=one_u64(&query(&mut con,&graph,"MATCH (s:User)-[r:Friend]->(d:User) WHERE r.bench_weight<>1+((s.id*13+d.id*7)%97) OR r.bench_cost<>1+((s.id+d.id)%11) RETURN count(r)",20_000,false).await.unwrap()).unwrap();
            assert_eq!(weights, 0);
            o.mode = AlgorithmMode::Mixed;
            o.prepare_weighted = false;
            o.allow_mixed_writes = true;
            o.results_dir = root.join("mixed");
            run(o.clone()).await.unwrap();
            let report: Value = serde_json::from_slice(
                &tokio::fs::read(o.results_dir.join("algorithms.json"))
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(
                report["samples"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|s| s["phase"] == "measurement")
                    .count(),
                100
            );
            o.algorithms = "unknown".into();
            o.results_dir = root.join("unknown");
            assert!(run(o.clone()).await.is_err());
            o.algorithms = "bfs".into();
            o.graph = "nonexistent-owned-performance-graph".into();
            o.results_dir = root.join("missing");
            assert!(run(o.clone()).await.is_err());
            let bad = Case {
                id: "invalid".into(),
                algorithm: "bfs".into(),
                fixture: String::new(),
                query: "not valid cypher".into(),
                expected: catalog::Expected::Empty,
                eligible_node_count: None,
            };
            assert_eq!(
                sample(&mut con, &graph, &bad, "correctness", 20_000)
                    .await
                    .status,
                "error"
            );
            let wrong = Case {
                query: "RETURN 1".into(),
                expected: catalog::Expected::Exact {
                    rows: vec![vec![json!(2)]],
                },
                ..bad
            };
            assert_eq!(
                sample(&mut con, &graph, &wrong, "correctness", 20_000)
                    .await
                    .status,
                "correctness-failure"
            );
            let _: RedisValue = redis::cmd("GRAPH.DELETE")
                .arg(&graph)
                .query_async(&mut con)
                .await
                .unwrap();
        }
    }
    #[test]
    fn timeout_classification_covers_all_layers() {
        for m in [
            "Timeout",
            "query timed out",
            "Tokio elapsed error",
            "Client deadline elapsed",
        ] {
            assert!(is_timeout_message(m));
        }
        assert!(!is_timeout_message("unknown procedure"));
    }
    #[test]
    fn exact_quota_is_combined_and_seeded() {
        let work = mixed_schedule(1000, 10, 0.01, 0.05, 42);
        assert_eq!(work.len(), 1000);
        assert_eq!(work.iter().filter(|(k, _)| *k == 'a').count(), 10);
        assert_eq!(work.iter().filter(|(k, _)| *k == 'w').count(), 50);
        assert_eq!(work, mixed_schedule(1000, 10, 0.01, 0.05, 42));
        assert_ne!(work, mixed_schedule(1000, 10, 0.01, 0.05, 43));
        assert_eq!(mixed_schedule(0, 0, 0.0, 0.0, 1), vec![]);
    }
    #[test]
    fn row_decoder_rejects_malformed_and_nonfinite() {
        assert!(decode_rows(RedisValue::Nil).is_err());
        assert!(scalar(&RedisValue::Double(f64::NAN)).is_err());
        assert!(scalar(&RedisValue::BulkString(vec![255])).is_err());
        assert!(decode_rows(RedisValue::Array(vec![])).is_err());
        assert!(decode_rows(RedisValue::Array(vec![RedisValue::Nil; 3])).is_err());
        assert_eq!(
            decode_rows(RedisValue::Array(vec![
                RedisValue::Array(vec![]),
                RedisValue::Array(vec![RedisValue::Array(vec![RedisValue::Int(13)])]),
                RedisValue::Array(vec![])
            ]))
            .unwrap(),
            vec![vec![json!(13)]]
        );
    }
    #[test]
    fn scalar_and_percentile_contracts() {
        assert_eq!(scalar(&RedisValue::Nil).unwrap(), Value::Null);
        assert_eq!(
            scalar(&RedisValue::SimpleString("1.5".into())).unwrap(),
            json!(1.5)
        );
        assert_eq!(
            scalar(&RedisValue::SimpleString("name".into())).unwrap(),
            json!("name")
        );
        assert_eq!(percentile(&[], 99), None);
        assert_eq!(percentile(&[5, 1, 3], 50), Some(3));
        assert_eq!(percentile(&[5], 99), Some(5));
        assert_eq!(one_u64(&[vec![json!(0)]]).unwrap(), 0);
        assert!(one_u64(&[vec![json!(-1)]]).is_err());
        assert!(one_u64(&[]).is_err());
    }
    #[test]
    fn explicit_unsupported_fails_and_all_supported_records_skips() {
        let procedures = BTreeSet::from([catalog::registry()[0].procedure.to_ascii_lowercase()]);
        let (selected, skipped) = selected_algorithms("all-supported", &procedures, false).unwrap();
        assert_eq!(selected.len(), 1);
        assert_eq!(skipped.len(), 9);
        assert!(selected_algorithms("bogus", &procedures, false).is_err());
        let absent = catalog::registry()
            .into_iter()
            .find(|a| !procedures.contains(&a.procedure.to_ascii_lowercase()))
            .unwrap()
            .id;
        assert!(selected_algorithms(absent, &procedures, false).is_err());
        assert!(selected_algorithms(absent, &procedures, true).is_err());
    }
}

#[cfg(test)]
mod mock_redis;
