use crate::data_prep::bench_capacity;
use crate::error::BenchmarkError::OtherError;
use crate::error::BenchmarkResult;
use crate::falkor::falkor_process::FalkorProcess;
use crate::queries_repository::{PreparedQuery, QueryType};
use crate::scenario::Size;
use crate::scheduler::Msg;
use crate::utils::{
    delete_file, falkor_shared_lib_path, file_exists, get_command_pid, redis_save, redis_shutdown,
    wait_for_redis_ready,
};
use crate::{
    FALKOR_CONTAINER_MEMORY_USAGE_BYTES, FALKOR_CONTAINER_MEMORY_USAGE_PEAK_BYTES,
    FALKOR_GRAPH_MEMORY_COMPONENT_MB, FALKOR_GRAPH_MEMORY_USAGE_MB, FALKOR_MEM_USAGE_GAUGE,
    FALKOR_MSG_DEADLINE_OFFSET_GAUGE, FALKOR_REDIS_USED_MEMORY_BYTES,
    FALKOR_REDIS_USED_MEMORY_RSS_BYTES, FALKOR_REDIS_USED_MEMORY_RSS_PEAK_BYTES, OPERATION_COUNTER,
    OPERATION_ERROR_COUNTER, REDIS_DATA_DIR,
};
use falkordb::{
    AsyncGraph, ConnectionStrategy, FalkorClientBuilder, FalkorResult, QueryResult, RowStream,
};
use std::env;
use std::hint::black_box;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use tokio::fs;
use tokio::time::error::Elapsed;
use tracing::{error, info};

const REDIS_DUMP_FILE: &str = "./redis-data/dump.rdb";
const DEFAULT_FALKOR_BENCHMARK_QUERY_TIMEOUT_MS: i64 = 180_000;
const FALKOR_BENCHMARK_QUERY_TIMEOUT_ENV: &str = "FALKOR_QUERY_TIMEOUT_MS";
const FALKOR_BENCHMARK_QUERY_TIMEOUT_GUARD_EXTRA_MS: u64 = 5_000;

fn resolve_falkor_benchmark_query_timeout_ms() -> i64 {
    match env::var(FALKOR_BENCHMARK_QUERY_TIMEOUT_ENV) {
        Ok(value) => match value.parse::<i64>() {
            Ok(parsed) if parsed > 0 => parsed,
            _ => {
                info!(
                    "Invalid {}='{}'; using default {}ms",
                    FALKOR_BENCHMARK_QUERY_TIMEOUT_ENV,
                    value,
                    DEFAULT_FALKOR_BENCHMARK_QUERY_TIMEOUT_MS
                );
                DEFAULT_FALKOR_BENCHMARK_QUERY_TIMEOUT_MS
            }
        },
        Err(_) => DEFAULT_FALKOR_BENCHMARK_QUERY_TIMEOUT_MS,
    }
}

fn resolve_falkor_benchmark_query_timeout_guard(timeout_ms: i64) -> Duration {
    let timeout_ms = timeout_ms.max(1) as u64;
    Duration::from_millis(timeout_ms.saturating_add(FALKOR_BENCHMARK_QUERY_TIMEOUT_GUARD_EXTRA_MS))
}

#[allow(dead_code)]
pub struct Started(FalkorProcess);
pub struct Stopped;

pub struct Falkor<U> {
    path: String,
    endpoint: Option<String>,
    #[allow(dead_code)]
    state: U,
}

#[derive(Debug, Clone, Copy)]
pub struct FalkorAlgorithmCapabilities {
    pub has_pagerank: bool,
    pub has_max_flow: bool,
    pub has_msf: bool,
    pub has_harmonic: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct FalkorFixtureCapabilities {
    pub has_vector_query_nodes: bool,
    pub has_fulltext_query_nodes: bool,
    pub has_fulltext_query_relationships: bool,
}

impl Default for Falkor<Stopped> {
    fn default() -> Self {
        Self::new()
    }
}

impl Falkor<Stopped> {
    fn new() -> Falkor<Stopped> {
        Self::with_endpoint(None)
    }

    pub fn new_with_endpoint(endpoint: Option<String>) -> Self {
        Self::with_endpoint(endpoint)
    }

    fn with_endpoint(endpoint: Option<String>) -> Falkor<Stopped> {
        let default = falkor_shared_lib_path().unwrap();
        let path = env::var("FALKOR_PATH").unwrap_or(default);
        if let Some(ref ep) = endpoint {
            info!("using external falkor endpoint: {}", ep);
        } else {
            info!("falkor shared lib path: {}", path);
        }
        Falkor {
            path,
            endpoint,
            state: Stopped,
        }
    }
    pub async fn start(self) -> BenchmarkResult<Falkor<Started>> {
        if self.endpoint.is_some() {
            // For external endpoints, we don't manage a process
            // Just verify the connection is available
            info!("using external falkor endpoint, skipping process management");
            Ok(Falkor {
                path: self.path.clone(),
                endpoint: self.endpoint.clone(),
                state: Started(FalkorProcess::external()),
            })
        } else {
            let falkor_process: FalkorProcess = FalkorProcess::new().await?;
            Self::wait_for_ready().await?;
            Ok(Falkor {
                path: self.path.clone(),
                endpoint: self.endpoint.clone(),
                state: Started(falkor_process),
            })
        }
    }
    pub async fn clean_db(&self) -> BenchmarkResult<()> {
        info!("deleting: {}", REDIS_DUMP_FILE);
        delete_file(REDIS_DUMP_FILE).await?;
        Ok(())
    }

    pub async fn save_db(
        &self,
        size: Size,
    ) -> BenchmarkResult<()> {
        if self.get_redis_pid().await.is_ok() {
            redis_shutdown().await?;
        }

        let target = format!(
            "{}/{}_dump.rdb",
            REDIS_DATA_DIR,
            size.to_string().to_lowercase()
        );
        info!(
            "saving redis dump file {} to {}",
            REDIS_DUMP_FILE,
            target.as_str()
        );
        fs::copy(REDIS_DUMP_FILE, target.as_str()).await?;
        Ok(())
    }
}
impl Falkor<Started> {
    pub async fn stop(self) -> BenchmarkResult<Falkor<Stopped>> {
        if self.endpoint.is_none() {
            redis_save().await?;
            Self::wait_for_ready().await?;
        }
        Ok(Falkor {
            path: self.path.clone(),
            endpoint: self.endpoint.clone(),
            state: Stopped,
        })
    }

    /// Best-effort multi-layer memory snapshot for Falkor/Redis (and Docker when resolvable).
    ///
    /// Layers:
    /// 1. `GRAPH.MEMORY USAGE` logical graph size (+ component breakdown)
    /// 2. Redis `INFO memory` (`used_memory`, `used_memory_rss`)
    /// 3. Docker cgroup RSS via `docker stats` when `FALKOR_DOCKER_CONTAINER` is set or the
    ///    host port in the endpoint can be matched to a running container publish
    /// 4. Host process RSS for a local `redis-server` when present (`falkor_memory_usage`)
    ///
    /// Peak gauges are monotonically increased across samples within a process.
    pub async fn collect_graph_memory_usage_metrics(&self) {
        self.collect_memory_layers("falkor").await;
    }

    pub async fn collect_memory_layers(
        &self,
        graph_name: &str,
    ) {
        let redis_url = falkor_endpoint_to_redis_url(self.endpoint.as_ref());

        // --- Layer 1: GRAPH.MEMORY USAGE ---
        match self.graph_memory_snapshot(&redis_url, graph_name).await {
            Ok(Some(snap)) => {
                FALKOR_GRAPH_MEMORY_USAGE_MB.set(snap.total_mb.round().max(0.0) as i64);
                FALKOR_GRAPH_MEMORY_COMPONENT_MB.reset();
                info!(
                    "memory layer graph: total_graph_sz_mb={} components={:?}",
                    snap.total_mb, snap.components
                );
                for (component, mb) in &snap.components {
                    FALKOR_GRAPH_MEMORY_COMPONENT_MB
                        .with_label_values(&[component.as_str()])
                        .set(mb.round().max(0.0) as i64);
                }
            }
            Ok(None) => {
                FALKOR_GRAPH_MEMORY_USAGE_MB.set(0);
            }
            Err(e) => {
                tracing::debug!("Failed collecting falkor graph memory: {}", e);
            }
        }

        // --- Layer 2: Redis INFO memory ---
        match self.redis_info_memory_bytes(&redis_url).await {
            Ok(info) => {
                if let Some(used) = info.used_memory_bytes {
                    FALKOR_REDIS_USED_MEMORY_BYTES.set(used);
                }
                if let Some(rss) = info.used_memory_rss_bytes {
                    FALKOR_REDIS_USED_MEMORY_RSS_BYTES.set(rss);
                    let peak = FALKOR_REDIS_USED_MEMORY_RSS_PEAK_BYTES.get().max(rss);
                    FALKOR_REDIS_USED_MEMORY_RSS_PEAK_BYTES.set(peak);
                }
                info!(
                    "memory layer redis: used_memory={:?} used_memory_rss={:?} frag={:?}",
                    info.used_memory_bytes, info.used_memory_rss_bytes, info.mem_fragmentation_ratio
                );
            }
            Err(e) => {
                tracing::debug!("Failed collecting redis INFO memory: {}", e);
            }
        }

        // --- Layer 3: Docker cgroup (optional) ---
        match resolve_and_sample_docker_memory_bytes(self.endpoint.as_ref()).await {
            Ok(Some((name, bytes))) => {
                FALKOR_CONTAINER_MEMORY_USAGE_BYTES.set(bytes);
                let peak = FALKOR_CONTAINER_MEMORY_USAGE_PEAK_BYTES.get().max(bytes);
                FALKOR_CONTAINER_MEMORY_USAGE_PEAK_BYTES.set(peak);
                info!(
                    "memory layer container: name={} usage_bytes={} ({:.1} MiB)",
                    name,
                    bytes,
                    bytes as f64 / (1024.0 * 1024.0)
                );
            }
            Ok(None) => {
                tracing::debug!("No docker container resolved for Falkor memory sampling");
            }
            Err(e) => {
                tracing::debug!("Failed collecting docker memory: {}", e);
            }
        }

        // An external endpoint must never inherit an unrelated host redis-server's RSS.
        // Canonical RAM uses memory_metrics' explicit PID/container targeting instead.
        if self.endpoint.is_none() {
            if let Some(bytes) = sample_local_redis_server_rss_bytes() {
                FALKOR_MEM_USAGE_GAUGE.set(bytes);
                info!(
                    "memory layer process: redis-server rss_bytes={} ({:.1} MiB)",
                    bytes,
                    bytes as f64 / (1024.0 * 1024.0)
                );
            }
        }
    }

    async fn graph_memory_snapshot(
        &self,
        redis_url: &str,
        graph_name: &str,
    ) -> BenchmarkResult<Option<GraphMemorySnapshot>> {
        let client = redis::Client::open(redis_url)?;
        let mut con = client.get_multiplexed_async_connection().await?;

        let mut command = redis::cmd("GRAPH.MEMORY");
        command.arg("USAGE").arg(graph_name);
        let redis_value = con.send_packed_command(&command).await?;

        Ok(parse_graph_memory_snapshot(redis_value))
    }

    async fn redis_info_memory_bytes(
        &self,
        redis_url: &str,
    ) -> BenchmarkResult<RedisMemoryInfo> {
        let client = redis::Client::open(redis_url)?;
        let mut con = client.get_multiplexed_async_connection().await?;
        let raw: String = redis::cmd("INFO")
            .arg("memory")
            .query_async(&mut con)
            .await?;
        Ok(parse_redis_info_memory(&raw))
    }

    /// Spawn a background sampler that updates peak Redis RSS / container memory until cancelled.
    pub fn spawn_memory_peak_sampler(
        &self,
        interval: Duration,
    ) -> (tokio::task::JoinHandle<()>, tokio::sync::oneshot::Sender<()>) {
        let endpoint = self.endpoint.clone();
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        let handle = tokio::spawn(async move {
            let falkor = Falkor {
                path: String::new(),
                endpoint,
                state: Started(FalkorProcess::external()),
            };
            loop {
                tokio::select! {
                    _ = &mut rx => break,
                    _ = tokio::time::sleep(interval) => {
                        // Peak-only sample: INFO + docker (skip full GRAPH.MEMORY each tick).
                        let redis_url = falkor_endpoint_to_redis_url(falkor.endpoint.as_ref());
                        if let Ok(info) = falkor.redis_info_memory_bytes(&redis_url).await {
                            if let Some(rss) = info.used_memory_rss_bytes {
                                FALKOR_REDIS_USED_MEMORY_RSS_BYTES.set(rss);
                                let peak = FALKOR_REDIS_USED_MEMORY_RSS_PEAK_BYTES.get().max(rss);
                                FALKOR_REDIS_USED_MEMORY_RSS_PEAK_BYTES.set(peak);
                            }
                            if let Some(used) = info.used_memory_bytes {
                                FALKOR_REDIS_USED_MEMORY_BYTES.set(used);
                            }
                        }
                        if let Ok(Some((_name, bytes))) =
                            resolve_and_sample_docker_memory_bytes(falkor.endpoint.as_ref()).await
                        {
                            FALKOR_CONTAINER_MEMORY_USAGE_BYTES.set(bytes);
                            let peak = FALKOR_CONTAINER_MEMORY_USAGE_PEAK_BYTES.get().max(bytes);
                            FALKOR_CONTAINER_MEMORY_USAGE_PEAK_BYTES.set(peak);
                        }
                    }
                }
            }
        });
        (handle, tx)
    }

    pub async fn graph_size(&self) -> BenchmarkResult<(u64, u64)> {
        // Use FalkorDB's metadata procedure instead of full graph scans.
        // This is dramatically faster on large graphs and avoids query
        // timeouts that can occur with `MATCH (n) RETURN count(n)` on
        // multi-million-node datasets.
        let mut graph = self.client().await?.graph;
        let mut falkor_result = graph
            .query("CALL db.meta.stats()")
            // Allow up to 30 seconds for metadata retrieval on busy servers.
            .with_timeout(30_000)
            .execute()
            .await?;

        // According to FalkorDB docs, db.meta.stats() yields the columns:
        //   labels, relTypes, relCount, nodeCount, labelCount, relTypeCount, propertyKeyCount
        // in that order.
        match falkor_result.data.next().await {
            Some(Ok(row)) => {
                let rel_count: i64 = row.try_get_at(2)?;
                let node_count: i64 = row.try_get_at(3)?;
                Ok((node_count as u64, rel_count as u64))
            }
            Some(Err(e)) => Err(OtherError(format!(
                "Failed to parse response from CALL db.meta.stats(): {:?}",
                e
            ))),
            other => Err(OtherError(format!(
                "Unexpected response from CALL db.meta.stats(): {:?}",
                other
            ))),
        }
    }

    #[allow(dead_code)]
    async fn extract_u64_value(
        &self,
        falkor_result: &mut QueryResult<RowStream>,
    ) -> BenchmarkResult<u64> {
        match falkor_result.data.next().await {
            Some(Ok(row)) => Ok(row.try_get_at::<i64>(0)? as u64),
            Some(Err(e)) => Err(OtherError(format!(
                "Failed to parse scalar response row: {:?}",
                e
            ))),
            _ => Err(OtherError(
                "Value not found or not of expected type".to_string(),
            )),
        }
    }

    /// Best-effort check that the Pokec benchmark indexes exist before
    /// running workload queries.
    ///
    /// This looks for indexes on :User(id) and :User(age) via `CALL db.indexes()`.
    /// If they are not visible after several attempts, we fail fast so the user
    /// gets a clear error instead of timeouts during the run.
    pub async fn wait_for_pokec_indexes_ready(&self) -> BenchmarkResult<()> {
        const MAX_ATTEMPTS: u32 = 12;
        const DELAY_SECS: u64 = 5;

        let mut client = self.client().await?;

        for attempt in 1..=MAX_ATTEMPTS {
            match Self::check_pokec_indexes(&mut client).await {
                Ok(true) => {
                    info!(
                        "FalkorDB Pokec indexes (:User.id, :User.age) are ready after {} attempt(s)",
                        attempt
                    );
                    return Ok(());
                }
                Ok(false) => {
                    info!(
                        "FalkorDB Pokec indexes not ready yet (attempt {}/{})",
                        attempt, MAX_ATTEMPTS
                    );
                }
                Err(e) => {
                    // Log and keep retrying; transient errors are expected while
                    // FalkorDB is still coming up.
                    info!(
                        "Error while checking FalkorDB indexes (attempt {}/{}): {}",
                        attempt, MAX_ATTEMPTS, e
                    );
                }
            }

            tokio::time::sleep(Duration::from_secs(DELAY_SECS)).await;
        }

        Err(OtherError(
            "Timed out waiting for FalkorDB Pokec indexes (:User.id, :User.age) to become ready"
                .to_string(),
        ))
    }

    pub async fn ensure_friend_capacity_ready(&self) -> BenchmarkResult<()> {
        let mut client = self.client().await?;
        client.ensure_friend_capacity_ready().await
    }

    pub async fn detect_algorithm_capabilities(
        &self
    ) -> BenchmarkResult<FalkorAlgorithmCapabilities> {
        let mut client = self.client().await?;
        client.detect_algorithm_capabilities().await
    }

    async fn check_pokec_indexes(client: &mut FalkorBenchmarkClient) -> BenchmarkResult<bool> {
        // `CALL db.indexes()` returns metadata about all indexes.
        // We do a best-effort scan of the rows looking for :User(id) and :User(age).
        let mut result = client
            .graph
            .query("CALL db.indexes()")
            .with_timeout(30_000)
            .execute()
            .await?;

        let mut have_user_id = false;
        let mut have_user_age = false;

        while let Some(row_result) = result.data.next().await {
            let row = match row_result {
                Ok(row) => row,
                Err(e) => {
                    info!("Error while reading FalkorDB index row: {}", e);
                    continue;
                }
            };
            let row_str = format!("{:?}", row);
            if !have_user_id && row_str.contains("User") && row_str.contains("id") {
                have_user_id = true;
            }
            if !have_user_age && row_str.contains("User") && row_str.contains("age") {
                have_user_age = true;
            }

            if have_user_id && have_user_age {
                break;
            }
        }

        Ok(have_user_id && have_user_age)
    }
}

impl<U> Falkor<U> {
    pub async fn client(&self) -> BenchmarkResult<FalkorBenchmarkClient> {
        self.client_for_graph("falkor").await
    }

    pub async fn client_for_graph(
        &self,
        graph_name: &str,
    ) -> BenchmarkResult<FalkorBenchmarkClient> {
        let connection_string = self
            .endpoint
            .as_deref()
            .unwrap_or("falkor://127.0.0.1:6379");
        let connection_info = connection_string.try_into()?;
        let client = FalkorClientBuilder::new_async()
            .with_connection_info(connection_info)
            .with_connection_strategy(ConnectionStrategy::Pooled {
                size: nonzero::nonzero!(8u8),
            })
            .build()
            .await?;
        info!("Initialized Falkor async client with pooled strategy (size=8)");
        let query_timeout_ms = resolve_falkor_benchmark_query_timeout_ms();
        Ok(FalkorBenchmarkClient {
            graph: client.select_graph(graph_name),
            query_timeout_ms,
            query_timeout_guard: resolve_falkor_benchmark_query_timeout_guard(query_timeout_ms),
        })
    }

    async fn wait_for_ready() -> BenchmarkResult<()> {
        wait_for_redis_ready(10, Duration::from_millis(500)).await
    }

    pub async fn get_redis_pid(&self) -> BenchmarkResult<u32> {
        get_command_pid("redis-server").await
    }

    pub async fn restore_db(
        &self,
        size: Size,
    ) -> BenchmarkResult<()> {
        let source = format!(
            "{}/{}_dump.rdb",
            REDIS_DATA_DIR,
            size.to_string().to_lowercase()
        );
        if self.get_redis_pid().await.is_ok() {
            redis_shutdown().await?;
        }
        info!("copy {} to {}", source, REDIS_DUMP_FILE);
        if file_exists(source.as_str()).await {
            fs::copy(source.as_str(), REDIS_DUMP_FILE).await?;
        }
        Ok(())
    }

    pub async fn dump_exists_or_error(
        &self,
        size: Size,
    ) -> BenchmarkResult<()> {
        let path = format!(
            "{}/{}_dump.rdb",
            REDIS_DATA_DIR,
            size.to_string().to_lowercase()
        );
        if !file_exists(path.as_str()).await {
            Err(OtherError(format!(
                "Dump file not found: {}",
                path.as_str()
            )))
        } else {
            Ok(())
        }
    }
}

pub fn falkor_endpoint_to_redis_url(endpoint: Option<&String>) -> String {
    let ep = endpoint
        .map(|s| s.as_str())
        .unwrap_or("falkor://127.0.0.1:6379");

    if let Some(rest) = ep.strip_prefix("falkor://") {
        format!("redis://{}", rest)
    } else {
        ep.to_string()
    }
}

#[derive(Debug, Clone)]
struct GraphMemorySnapshot {
    total_mb: f64,
    components: Vec<(String, f64)>,
}

#[derive(Debug, Clone, Default)]
struct RedisMemoryInfo {
    used_memory_bytes: Option<i64>,
    used_memory_rss_bytes: Option<i64>,
    mem_fragmentation_ratio: Option<f64>,
}

fn parse_graph_memory_snapshot(value: redis::Value) -> Option<GraphMemorySnapshot> {
    let redis::Value::Array(items) = value else {
        return None;
    };

    let mut total_mb: Option<f64> = None;
    let mut components: Vec<(String, f64)> = Vec::new();
    let mut i = 0;
    while i + 1 < items.len() {
        let key = redis_value_to_string(&items[i]);
        let val = &items[i + 1];
        if let Some(k) = key {
            // Nested arrays (e.g. label attribute maps) — flatten first numeric leaf.
            if let Some(mb) = redis_value_to_f64(val).or_else(|| redis_nested_first_f64(val)) {
                if k == "total_graph_sz_mb" || k == "total_graph_size_mb" || k == "total_graph_mb" {
                    total_mb = Some(mb);
                } else {
                    components.push((k, mb));
                }
            }
        }
        i += 2;
    }

    total_mb.map(|total_mb| GraphMemorySnapshot {
        total_mb,
        components,
    })
}

fn redis_nested_first_f64(v: &redis::Value) -> Option<f64> {
    match v {
        redis::Value::Array(items) => {
            for item in items {
                if let Some(n) = redis_value_to_f64(item).or_else(|| redis_nested_first_f64(item)) {
                    return Some(n);
                }
            }
            None
        }
        _ => None,
    }
}

fn parse_redis_info_memory(info: &str) -> RedisMemoryInfo {
    let mut out = RedisMemoryInfo::default();
    for line in info.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        match k {
            "used_memory" => out.used_memory_bytes = v.parse().ok(),
            "used_memory_rss" => out.used_memory_rss_bytes = v.parse().ok(),
            "mem_fragmentation_ratio" => out.mem_fragmentation_ratio = v.parse().ok(),
            _ => {}
        }
    }
    out
}

fn endpoint_host_port(endpoint: Option<&String>) -> Option<(String, u16)> {
    let ep = endpoint.map(|s| s.as_str()).unwrap_or("falkor://127.0.0.1:6379");
    let rest = ep
        .strip_prefix("falkor://")
        .or_else(|| ep.strip_prefix("redis://"))
        .unwrap_or(ep);
    let rest = rest.split('/').next().unwrap_or(rest);
    let (host, port_s) = rest.rsplit_once(':')?;
    let port: u16 = port_s.parse().ok()?;
    Some((host.to_string(), port))
}

async fn resolve_and_sample_docker_memory_bytes(
    endpoint: Option<&String>,
) -> BenchmarkResult<Option<(String, i64)>> {
    let container = if let Ok(name) = env::var("FALKOR_DOCKER_CONTAINER") {
        if name.trim().is_empty() {
            None
        } else {
            Some(name)
        }
    } else if let Some((_host, port)) = endpoint_host_port(endpoint) {
        resolve_docker_container_by_host_port(port).await?
    } else {
        None
    };

    let Some(name) = container else {
        return Ok(None);
    };
    let bytes = sample_docker_stats_mem_bytes(&name).await?;
    Ok(bytes.map(|b| (name, b)))
}

async fn resolve_docker_container_by_host_port(port: u16) -> BenchmarkResult<Option<String>> {
    let output = tokio::process::Command::new("docker")
        .args(["ps", "--format", "{{.Names}}\t{{.Ports}}"])
        .output()
        .await
        .map_err(|e| OtherError(format!("docker ps failed: {e}")))?;
    if !output.status.success() {
        return Ok(None);
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let needle_a = format!("{port}->");
    let needle_b = format!(":{port}->");
    for line in stdout.lines() {
        let mut parts = line.split('\t');
        let Some(name) = parts.next() else { continue };
        let ports = parts.next().unwrap_or("");
        if ports.contains(&needle_a) || ports.contains(&needle_b) {
            return Ok(Some(name.trim().to_string()));
        }
    }
    Ok(None)
}

async fn sample_docker_stats_mem_bytes(container: &str) -> BenchmarkResult<Option<i64>> {
    let output = tokio::process::Command::new("docker")
        .args([
            "stats",
            "--no-stream",
            "--format",
            "{{.MemUsage}}",
            container,
        ])
        .output()
        .await
        .map_err(|e| OtherError(format!("docker stats failed: {e}")))?;
    if !output.status.success() {
        return Ok(None);
    }
    let raw = String::from_utf8_lossy(&output.stdout);
    let usage = raw.split('/').next().unwrap_or("").trim();
    Ok(parse_docker_mem_usage_to_bytes(usage))
}

fn parse_docker_mem_usage_to_bytes(s: &str) -> Option<i64> {
    // e.g. "408.5MiB", "1.2GiB", "512KiB", "123MB"
    let s = s.trim().replace(' ', "");
    if s.is_empty() {
        return None;
    }
    let (num_s, mult) = if let Some(rest) = s.strip_suffix("GiB").or_else(|| s.strip_suffix("GB")) {
        (rest, 1024.0_f64.powi(3))
    } else if let Some(rest) = s.strip_suffix("MiB").or_else(|| s.strip_suffix("MB")) {
        (rest, 1024.0_f64.powi(2))
    } else if let Some(rest) = s.strip_suffix("KiB").or_else(|| s.strip_suffix("KB")) {
        (rest, 1024.0)
    } else {
        let rest = s.strip_suffix('B')?;
        (rest, 1.0)
    };
    let n: f64 = num_s.parse().ok()?;
    Some((n * mult).round() as i64)
}

fn sample_local_redis_server_rss_bytes() -> Option<i64> {
    use sysinfo::{Pid, System};
    let mut system = System::new_all().ok()?;
    system.refresh_all();
    let pid = system.processes().iter().find_map(|(pid, process)| {
        let name = process.name().to_str().unwrap_or("");
        if name == "redis-server" {
            Some(pid.as_u32())
        } else {
            None
        }
    })?;
    let process = system.process(Pid::from(pid as usize))?;
    // sysinfo::Process::memory returns bytes.
    Some(process.memory().min(i64::MAX as u64) as i64)
}

fn redis_value_to_string(v: &redis::Value) -> Option<String> {
    match v {
        redis::Value::BulkString(bytes) => Some(String::from_utf8_lossy(bytes).to_string()),
        redis::Value::SimpleString(s) => Some(s.clone()),
        redis::Value::Int(i) => Some(i.to_string()),
        _ => None,
    }
}

fn redis_value_to_f64(v: &redis::Value) -> Option<f64> {
    match v {
        redis::Value::Int(i) => Some(*i as f64),
        redis::Value::Double(d) => Some(*d),
        redis::Value::BulkString(bytes) => String::from_utf8_lossy(bytes).parse::<f64>().ok(),
        redis::Value::SimpleString(s) => s.parse::<f64>().ok(),
        _ => None,
    }
}

#[derive(Clone)]
pub struct FalkorBenchmarkClient {
    graph: AsyncGraph,
    query_timeout_ms: i64,
    query_timeout_guard: Duration,
}

impl FalkorBenchmarkClient {
    /// Check inputs before timing; existing OLTP MERGE/update statements preserve them.
    pub async fn ensure_live_algorithm_inputs_ready(&mut self,needs_flow:bool)->BenchmarkResult<()> {
        self.ensure_friend_capacity_ready().await?;
        let invalid=self.query_single_i64(
            "MATCH ()-[r:Friend]->() WHERE r.bench_capacity IS NULL OR r.bench_capacity <= 0 RETURN count(r)"
        ).await?;
        if invalid>0 {
            return Err(OtherError(format!("Live algorithms require positive Friend.bench_capacity; {invalid} invalid edges")));
        }
        if needs_flow {
            let parallel=self.query_single_i64(
                "MATCH (s:User)-[r:Friend]->(t:User) WITH s,t,count(r) AS edge_count WHERE edge_count > 1 RETURN count(*)"
            ).await?;
            if parallel>0 {
                return Err(OtherError("algo.maxFlow requires a simple Friend graph (no parallel directed edges); normal OLTP MERGE writes preserve this invariant".into()));
            }
        }
        Ok(())
    }

    async fn run_query_no_results(
        &mut self,
        q: &str,
    ) -> BenchmarkResult<()> {
        // Use a longer timeout for import statements.
        let res = self.graph.query(q).with_timeout(60_000).execute().await?;
        // Consume results (for completeness; most CREATE queries return no rows)
        let mut data = res.data;
        while let Some(row) = data.next().await {
            let _ = black_box(row?);
        }
        Ok(())
    }

    async fn query_single_i64(
        &mut self,
        q: &str,
    ) -> BenchmarkResult<i64> {
        let mut result = self.graph.query(q).with_timeout(60_000).execute().await?;
        match result.data.next().await {
            Some(Ok(row)) => Ok(row.try_get_at::<i64>(0)?),
            Some(Err(e)) => Err(OtherError(format!(
                "Failed to parse scalar query response for '{}': {:?}",
                q, e
            ))),
            other => Err(OtherError(format!(
                "Unexpected response for scalar query '{}': {:?}",
                q, other
            ))),
        }
    }

    pub async fn detect_algorithm_capabilities(
        &mut self
    ) -> BenchmarkResult<FalkorAlgorithmCapabilities> {
        let probe = r#"
CALL dbms.procedures()
YIELD name
WITH collect(toLower(name)) AS names
RETURN
  size([n IN names WHERE n = 'algo.pagerank']) AS pagerank_count,
  size([n IN names WHERE n = 'algo.maxflow']) AS max_flow_count,
  size([n IN names WHERE n = 'algo.msf']) AS msf_count,
  size([n IN names WHERE n = 'algo.harmoniccentrality']) AS harmonic_count
"#;

        let mut result = self
            .graph
            .query(probe)
            .with_timeout(30_000)
            .execute()
            .await?;
        match result.data.next().await {
            Some(Ok(row)) => {
                let pagerank_count: i64 = row.try_get_at(0)?;
                let max_flow_count: i64 = row.try_get_at(1)?;
                let msf_count: i64 = row.try_get_at(2)?;
                let harmonic_count: i64 = row.try_get_at(3)?;
                Ok(FalkorAlgorithmCapabilities {
                    has_pagerank: pagerank_count > 0,
                    has_max_flow: max_flow_count > 0,
                    has_msf: msf_count > 0,
                    has_harmonic: harmonic_count > 0,
                })
            }
            Some(Err(e)) => Err(OtherError(format!(
                "Failed to parse Falkor capability probe response: {:?}",
                e
            ))),
            other => Err(OtherError(format!(
                "Unexpected Falkor capability probe response: {:?}",
                other
            ))),
        }
    }

    pub async fn detect_fixture_capabilities(
        &mut self
    ) -> BenchmarkResult<FalkorFixtureCapabilities> {
        let probe = r#"
CALL dbms.procedures()
YIELD name
WITH collect(toLower(name)) AS names
RETURN
  size([n IN names WHERE n = 'db.idx.vector.querynodes']) AS vector_query_nodes_count,
  size([n IN names WHERE n = 'db.idx.fulltext.querynodes']) AS fulltext_query_nodes_count,
  size([n IN names WHERE n = 'db.idx.fulltext.queryrelationships']) AS fulltext_query_relationships_count
"#;

        let mut result = self
            .graph
            .query(probe)
            .with_timeout(30_000)
            .execute()
            .await?;
        match result.data.next().await {
            Some(Ok(row)) => {
                let vector_query_nodes_count: i64 = row.try_get_at(0)?;
                let fulltext_query_nodes_count: i64 = row.try_get_at(1)?;
                let fulltext_query_relationships_count: i64 = row.try_get_at(2)?;
                Ok(FalkorFixtureCapabilities {
                    has_vector_query_nodes: vector_query_nodes_count > 0,
                    has_fulltext_query_nodes: fulltext_query_nodes_count > 0,
                    has_fulltext_query_relationships: fulltext_query_relationships_count > 0,
                })
            }
            Some(Err(e)) => Err(OtherError(format!(
                "Failed to parse Falkor fixture capability probe response: {:?}",
                e
            ))),
            other => Err(OtherError(format!(
                "Unexpected Falkor fixture capability probe response: {:?}",
                other
            ))),
        }
    }

    pub async fn ensure_friend_capacity_ready(&mut self) -> BenchmarkResult<()> {
        let total_edges = self
            .query_single_i64("MATCH ()-[r:Friend]->() RETURN count(r)")
            .await?;
        let missing_before = self
            .query_single_i64(
                "MATCH ()-[r:Friend]->() WHERE r.bench_capacity IS NULL RETURN count(r)",
            )
            .await?;

        info!(
            "Falkor bench_capacity readiness: total Friend edges={}, missing before={}",
            total_edges, missing_before
        );

        if missing_before > 0 {
            self.run_query_no_results(
                "MATCH (s:User)-[r:Friend]->(d:User) \
                 WHERE r.bench_capacity IS NULL \
                 SET r.bench_capacity = 1 + ((s.id * 31 + d.id * 17) % 20)",
            )
            .await?;
        }

        let missing_after = self
            .query_single_i64(
                "MATCH ()-[r:Friend]->() WHERE r.bench_capacity IS NULL RETURN count(r)",
            )
            .await?;
        let backfilled = missing_before.saturating_sub(missing_after);

        info!(
            "Falkor bench_capacity readiness complete: backfilled={}, missing after={}",
            backfilled, missing_after
        );

        if missing_after > 0 {
            return Err(OtherError(format!(
                "Falkor bench_capacity readiness failed: {} Friend edges still missing bench_capacity",
                missing_after
            )));
        }

        Ok(())
    }

    pub async fn ensure_post_phase1_fixtures_ready(&mut self) -> BenchmarkResult<()> {
        // Required fixture indexes (idempotent creation).
        self.create_index_if_not_exists(
            "main",
            "create_fulltext_index_user_ft_text",
            "CREATE FULLTEXT INDEX FOR (l:User) ON (l.ft_text)",
        )
        .await?;
        self.create_index_if_not_exists(
            "main",
            "create_fulltext_index_friend_ft_text",
            "CREATE FULLTEXT INDEX FOR ()-[l:Friend]->() ON (l.ft_text)",
        )
        .await?;
        self.create_index_if_not_exists(
            "main",
            "create_vector_index_user_embedding",
            "CREATE VECTOR INDEX FOR (l:User) ON (l.embedding) OPTIONS { dimension: 3, similarityFunction: 'cosine' }",
        )
        .await?;

        // Deterministic fixture seeding (idempotent `SET` updates).
        self.run_query_no_results(
            "MATCH (u:User) \
             WHERE u.id % 97 = 0 \
             SET \
                u.ft_text = 'fixture_alice user_' + toString(u.id), \
                u.embedding = vecf32([ \
                    toFloat((u.id % 10) + 1) / 10.0, \
                    toFloat(((u.id + 3) % 10) + 1) / 10.0, \
                    toFloat(((u.id + 6) % 10) + 1) / 10.0 \
                ])",
        )
        .await?;
        self.run_query_no_results(
            "MATCH (s:User)-[r:Friend]->(d:User) \
             WHERE s.id % 97 = 0 \
             SET r.ft_text = 'fixture_blue edge_' + toString(s.id) + '_' + toString(d.id)",
        )
        .await?;

        const MAX_ATTEMPTS: u32 = 18;
        const DELAY_SECS: u64 = 5;

        for attempt in 1..=MAX_ATTEMPTS {
            let user_ft_count = match self
                .query_single_i64(
                    "MATCH (u:User) \
                     WHERE u.ft_text CONTAINS 'fixture_alice' \
                     RETURN count(u)",
                )
                .await
            {
                Ok(v) => v,
                Err(e) => {
                    info!(
                        "Error while checking Falkor user fulltext fixture readiness (attempt {}/{}): {}",
                        attempt, MAX_ATTEMPTS, e
                    );
                    tokio::time::sleep(Duration::from_secs(DELAY_SECS)).await;
                    continue;
                }
            };
            let rel_ft_count = match self
                .query_single_i64(
                    "MATCH ()-[r:Friend]->() \
                     WHERE r.ft_text CONTAINS 'fixture_blue' \
                     RETURN count(r)",
                )
                .await
            {
                Ok(v) => v,
                Err(e) => {
                    info!(
                        "Error while checking Falkor relationship fulltext fixture readiness (attempt {}/{}): {}",
                        attempt, MAX_ATTEMPTS, e
                    );
                    tokio::time::sleep(Duration::from_secs(DELAY_SECS)).await;
                    continue;
                }
            };
            let embedding_count = match self
                .query_single_i64(
                    "MATCH (u:User) \
                     WHERE u.embedding IS NOT NULL \
                     RETURN count(u)",
                )
                .await
            {
                Ok(v) => v,
                Err(e) => {
                    info!(
                        "Error while checking Falkor vector fixture readiness (attempt {}/{}): {}",
                        attempt, MAX_ATTEMPTS, e
                    );
                    tokio::time::sleep(Duration::from_secs(DELAY_SECS)).await;
                    continue;
                }
            };

            let vector_hits = match self
                .query_single_i64(
                    "CALL db.idx.vector.queryNodes('User', 'embedding', 1, vecf32([0.1, 0.2, 0.3])) \
                     YIELD node, score \
                     RETURN count(node)",
                )
                .await
            {
                Ok(v) => v,
                Err(e) => {
                    info!(
                        "Error while probing Falkor vector index readiness (attempt {}/{}): {}",
                        attempt, MAX_ATTEMPTS, e
                    );
                    tokio::time::sleep(Duration::from_secs(DELAY_SECS)).await;
                    continue;
                }
            };
            let fulltext_node_hits = match self
                .query_single_i64(
                    "CALL db.idx.fulltext.queryNodes('User', 'fixture_alice') \
                     YIELD node, score \
                     RETURN count(node)",
                )
                .await
            {
                Ok(v) => v,
                Err(e) => {
                    info!(
                        "Error while probing Falkor fulltext node index readiness (attempt {}/{}): {}",
                        attempt, MAX_ATTEMPTS, e
                    );
                    tokio::time::sleep(Duration::from_secs(DELAY_SECS)).await;
                    continue;
                }
            };
            let fulltext_rel_hits = match self
                .query_single_i64(
                    "CALL db.idx.fulltext.queryRelationships('Friend', 'fixture_blue') \
                     YIELD relationship, score \
                     RETURN count(relationship)",
                )
                .await
            {
                Ok(v) => v,
                Err(e) => {
                    info!(
                        "Error while probing Falkor fulltext relationship index readiness (attempt {}/{}): {}",
                        attempt, MAX_ATTEMPTS, e
                    );
                    tokio::time::sleep(Duration::from_secs(DELAY_SECS)).await;
                    continue;
                }
            };

            if user_ft_count > 0
                && rel_ft_count > 0
                && embedding_count > 0
                && vector_hits > 0
                && fulltext_node_hits > 0
                && fulltext_rel_hits > 0
            {
                info!(
                    "Falkor post-phase fixtures ready after {} attempt(s): users_ft={}, rel_ft={}, embedding={}, vector_hits={}, fulltext_node_hits={}, fulltext_rel_hits={}",
                    attempt,
                    user_ft_count,
                    rel_ft_count,
                    embedding_count,
                    vector_hits,
                    fulltext_node_hits,
                    fulltext_rel_hits
                );
                return Ok(());
            }

            info!(
                "Falkor post-phase fixtures not fully ready yet (attempt {}/{}): users_ft={}, rel_ft={}, embedding={}, vector_hits={}, fulltext_node_hits={}, fulltext_rel_hits={}",
                attempt,
                MAX_ATTEMPTS,
                user_ft_count,
                rel_ft_count,
                embedding_count,
                vector_hits,
                fulltext_node_hits,
                fulltext_rel_hits
            );
            tokio::time::sleep(Duration::from_secs(DELAY_SECS)).await;
        }

        Err(OtherError(
            "Timed out waiting for Falkor post-phase fixture indexes/procedures to become ready"
                .to_string(),
        ))
    }

    /// Fast-path loader for the Pokec "Users" dataset using UNWIND batches.
    ///
    /// Input is a stream of cypher statements in two phases:
    /// - Node lines: `CREATE (:User { ... });`
    /// - Edge lines: `MATCH (n:User {id: X}), (m:User {id: Y}) CREATE (n)-[e: Friend]->(m);`
    ///
    /// We batch into:
    /// - Nodes: `UNWIND [ {...}, ... ] AS row CREATE (u:User) SET u = row`
    /// - Edges: `UNWIND [ {src:X,dst:Y}, ... ] AS row MATCH ... CREATE (n)-[:Friend]->(m)`
    pub async fn execute_pokec_users_import_unwind<S>(
        &mut self,
        mut stream: S,
        batch_size: usize,
    ) -> BenchmarkResult<usize>
    where
        S: StreamExt<Item = Result<String, io::Error>> + Unpin,
    {
        info!(
            "Processing Pokec Users import via UNWIND batches of {}",
            batch_size
        );

        #[derive(Copy, Clone, PartialEq, Eq)]
        enum Phase {
            Nodes,
            Edges,
        }

        let mut phase = Phase::Nodes;
        let mut node_maps: Vec<String> = Vec::with_capacity(batch_size);
        let mut edge_pairs: Vec<(u64, u64)> = Vec::with_capacity(batch_size);

        let mut total_processed: usize = 0;
        let mut batch_count: usize = 0;
        let start_time = tokio::time::Instant::now();
        let mut last_progress_report = start_time;
        const PROGRESS_INTERVAL_SECS: u64 = 5;

        async fn flush_nodes(
            client: &mut FalkorBenchmarkClient,
            node_maps: &mut Vec<String>,
            batch_count: &mut usize,
        ) -> BenchmarkResult<()> {
            if node_maps.is_empty() {
                return Ok(());
            }
            *batch_count += 1;
            let q = format!(
                "UNWIND [{}] AS row CREATE (u:User) SET u = row",
                node_maps.join(",")
            );
            client.run_query_no_results(&q).await?;
            node_maps.clear();
            Ok(())
        }

        async fn flush_edges(
            client: &mut FalkorBenchmarkClient,
            edge_pairs: &mut Vec<(u64, u64)>,
            batch_count: &mut usize,
        ) -> BenchmarkResult<()> {
            if edge_pairs.is_empty() {
                return Ok(());
            }
            *batch_count += 1;
            let mut maps = String::new();
            for (i, (src, dst)) in edge_pairs.iter().enumerate() {
                if i > 0 {
                    maps.push(',');
                }
                maps.push_str(&format!(
                    "{{src:{},dst:{},capacity:{}}}",
                    src,
                    dst,
                    bench_capacity(*src, *dst)
                ));
            }
            let q = format!(
                "UNWIND [{}] AS row MATCH (n:User {{id: row.src}}), (m:User {{id: row.dst}}) CREATE (n)-[:Friend {{bench_capacity: row.capacity}}]->(m)",
                maps
            );
            client.run_query_no_results(&q).await?;
            edge_pairs.clear();
            Ok(())
        }

        while let Some(item_result) = stream.next().await {
            let line = match item_result {
                Ok(v) => v,
                Err(e) => {
                    error!("Error reading import line: {:?}", e);
                    continue;
                }
            };

            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed == ";" || trimmed.starts_with("//") {
                continue;
            }

            if phase == Phase::Nodes && trimmed.starts_with("MATCH") {
                flush_nodes(self, &mut node_maps, &mut batch_count).await?;
                phase = Phase::Edges;
            }

            match phase {
                Phase::Nodes => {
                    if let (Some(l), Some(r)) = (trimmed.find('{'), trimmed.rfind('}')) {
                        if r > l {
                            node_maps.push(trimmed[l..=r].to_string());
                            total_processed += 1;
                        }
                    }
                    if node_maps.len() >= batch_size {
                        flush_nodes(self, &mut node_maps, &mut batch_count).await?;
                    }
                }
                Phase::Edges => {
                    let mut ids: [u64; 2] = [0, 0];
                    let mut found = 0usize;
                    let mut rest = trimmed;
                    while found < 2 {
                        let Some(pos) = rest.find("id:") else { break };
                        rest = &rest[pos + 3..];
                        let s = rest.trim_start();
                        let mut end = 0usize;
                        for (i, ch) in s.char_indices() {
                            if !ch.is_ascii_digit() {
                                end = i;
                                break;
                            }
                        }
                        let end = if end == 0 { s.len() } else { end };
                        if let Ok(v) = s[..end].parse::<u64>() {
                            ids[found] = v;
                            found += 1;
                        }
                        rest = &s[end..];
                    }

                    if found == 2 {
                        edge_pairs.push((ids[0], ids[1]));
                        total_processed += 1;
                    }

                    if edge_pairs.len() >= batch_size {
                        flush_edges(self, &mut edge_pairs, &mut batch_count).await?;
                    }
                }
            }

            // Report progress every 5 seconds
            let now = tokio::time::Instant::now();
            if now.duration_since(last_progress_report).as_secs() >= PROGRESS_INTERVAL_SECS {
                let elapsed = now.duration_since(start_time);
                let rate = total_processed as f64 / elapsed.as_secs_f64();
                info!(
                    "Progress: {} items processed in {:?} ({:.2} items/sec, {} batches completed)",
                    crate::utils::format_number(total_processed as u64),
                    elapsed,
                    rate,
                    batch_count
                );
                last_progress_report = now;
            }
        }

        flush_nodes(self, &mut node_maps, &mut batch_count).await?;
        flush_edges(self, &mut edge_pairs, &mut batch_count).await?;

        info!(
            "Pokec Users import completed: {} statements batched into {} UNWIND queries",
            total_processed, batch_count
        );

        Ok(total_processed)
    }

    pub async fn execute_queries(
        &mut self,
        spawn_id: usize,
        queries: Arc<Box<dyn Iterator<Item = PreparedQuery> + Send + Sync>>,
    ) {
        let spawn_id = spawn_id.to_string();
        match Arc::try_unwrap(queries) {
            Ok(queries) => {
                for PreparedQuery { q_name, cypher, .. } in queries {
                    let res = self
                        ._execute_query(spawn_id.as_str(), q_name.as_str(), cypher.as_str())
                        .await;
                    if let Err(e) = res {
                        error!("Error executing query: {}, the error is: {:?}", cypher, e);
                    }
                }
            }
            Err(arc) => {
                error!(
                    "Failed to unwrap queries iterator, Remaining references count: {}",
                    Arc::strong_count(&arc)
                );
            }
        }
    }

    pub async fn execute_prepared_query<S: AsRef<str>>(
        &mut self,
        worker_id: S,
        msg: &Msg<PreparedQuery>,
        simulate: &Option<usize>,
    ) -> BenchmarkResult<()> {
        let Msg {
            payload:
                PreparedQuery {
                    q_name,
                    cypher,
                    q_type,
                    ..
                },
            ..
        } = msg;

        let worker_id = worker_id.as_ref();
        let query = cypher.as_str();

        // Use longer FalkorDB per-query timeouts for large datasets.
        // This mirrors the extended timeouts used in other Falkor paths
        // (e.g. index creation, batch execution, graph_size).
        let falkor_result = match q_type {
            QueryType::Read => self
                .graph
                .ro_query(query)
                .with_timeout(self.query_timeout_ms)
                .execute(),
            QueryType::Write => self
                .graph
                .query(query)
                .with_timeout(self.query_timeout_ms)
                .execute(),
        };

        // Tokio-level guard: slightly above the FalkorDB per-query timeout.
        let timeout = self.query_timeout_guard;
        let offset = msg.compute_offset_ms();

        FALKOR_MSG_DEADLINE_OFFSET_GAUGE.set(offset);
        if offset > 0 {
            // sleep offset millis
            tokio::time::sleep(Duration::from_millis(offset as u64)).await;
        }

        if let Some(delay) = simulate {
            if *delay > 0 {
                let delay: u64 = *delay as u64;
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            return Ok(());
        }

        let falkor_result = tokio::time::timeout(timeout, falkor_result).await;
        OPERATION_COUNTER
            .with_label_values(&["falkor", worker_id, "", q_name, "", ""])
            .inc();
        if msg.payload.live_algorithm {
            return Self::read_live_algorithm_reply(worker_id,q_name,falkor_result,timeout).await;
        }
        Self::read_reply(worker_id, q_name, query, falkor_result).await
    }

    async fn read_live_algorithm_reply(
        worker_id:&str,
        name:&str,
        reply:Result<FalkorResult<QueryResult<RowStream>>,Elapsed>,
        timeout:Duration,
    )->BenchmarkResult<()> {
        use crate::oltp_workload::LiveAlgorithmOutcome;
        let result:BenchmarkResult<LiveAlgorithmOutcome>=async {
            let result=reply.map_err(|e|OtherError(format!("Client deadline elapsed: {e}")))??;
            tokio::time::timeout(timeout,consume_live_algorithm_rows(name,result.data)).await
                .map_err(|e|OtherError(format!("Client deadline elapsed consuming algorithm rows: {e}")))?
        }.await;
        let label=match &result {
            Ok(outcome)=>outcome.label(),
            Err(e) if crate::algorithm_suite::is_timeout_message(&e.to_string())=>"timeout",
            Err(_)=>"error",
        };
        crate::BENCHMARK_ALGORITHM_OUTCOMES_TOTAL.with_label_values(&["falkor",name,label]).inc();
        if result.is_err() {
            OPERATION_ERROR_COUNTER.with_label_values(&["falkor",worker_id,"",name,"",""]).inc();
        }
        match result? {
            LiveAlgorithmOutcome::Executed=>Ok(()),
            outcome=>Err(crate::error::BenchmarkError::AlgorithmNoOp(format!("{name}: {}",outcome.label()))),
        }
    }

    // #[instrument(skip(self), fields(query = %query, query_name = %query_name))]
    pub async fn _execute_query<'a>(
        &'a mut self,
        spawn_id: &'a str,
        query_name: &'a str,
        query: &'a str,
    ) -> BenchmarkResult<()> {
        // "vendor", "type", "name", "dataset", "dataset_size"
        OPERATION_COUNTER
            .with_label_values(&["falkor", spawn_id, "", query_name, "", ""])
            .inc();

        let falkor_result = self
            .graph
            .query(query)
            .with_timeout(self.query_timeout_ms)
            .execute();
        let timeout = self.query_timeout_guard;
        let falkor_result = tokio::time::timeout(timeout, falkor_result).await;
        Self::read_reply(spawn_id, query_name, query, falkor_result).await
    }

    /// Execute a batch of cypher commands individually (FalkorDB doesn't support multi-statement queries)
    pub async fn execute_batch<'a>(
        &'a mut self,
        spawn_id: &'a str,
        batch_queries: &[String],
    ) -> BenchmarkResult<()> {
        if batch_queries.is_empty() {
            return Ok(());
        }

        // Execute each query individually since FalkorDB doesn't support multi-statement queries
        for (i, query) in batch_queries.iter().enumerate() {
            OPERATION_COUNTER
                .with_label_values(&["falkor", spawn_id, "", &format!("batch_{}", i), "", ""])
                .inc();

            let falkor_result = self
                .graph
                .query(query)
                .with_timeout(self.query_timeout_ms)
                .execute();
            let timeout = self.query_timeout_guard;
            let falkor_result = tokio::time::timeout(timeout, falkor_result).await;

            Self::read_reply(spawn_id, &format!("batch_{}", i), query, falkor_result).await?;
        }

        Ok(())
    }

    /// Create an index with graceful handling of "already indexed" errors
    pub async fn create_index_if_not_exists<'a>(
        &'a mut self,
        spawn_id: &'a str,
        query_name: &'a str,
        query: &'a str,
    ) -> BenchmarkResult<()> {
        OPERATION_COUNTER
            .with_label_values(&["falkor", spawn_id, "", query_name, "", ""])
            .inc();

        let falkor_result = self
            .graph
            .query(query)
            .with_timeout(self.query_timeout_ms)
            .execute();
        let timeout = self.query_timeout_guard;
        let falkor_result = tokio::time::timeout(timeout, falkor_result).await;

        if let Ok(Err(e)) = &falkor_result {
            if e.to_string().contains("already indexed") {
                info!("Index already exists for query '{}', continuing", query);
                return Ok(());
            }
        }
        Self::read_reply(spawn_id, query_name, query, falkor_result).await
    }

    async fn read_reply(
        spawn_id: &str,
        query_name: &str,
        query: &str,
        reply: Result<FalkorResult<QueryResult<RowStream>>, Elapsed>,
    ) -> BenchmarkResult<()> {
        let result = match reply {
            Ok(falkor_result) => match falkor_result {
                Ok(query_result) => {
                    let timeout = resolve_falkor_benchmark_query_timeout_guard(
                        resolve_falkor_benchmark_query_timeout_ms(),
                    );
                    match tokio::time::timeout(timeout, consume_rows(query_result.data)).await {
                        Ok(result) => result,
                        Err(e) => Err(OtherError(format!("Client deadline elapsed consuming rows: {e}"))),
                    }
                }
                Err(e) => {
                    let error_type = std::any::type_name_of_val(&e);
                    error!("Error executing query: {}, the error is: {:?}", query, e);
                    Err(OtherError(format!(
                        "Error (type {}) executing query: {}, the error is: {:?}",
                        error_type, query, e
                    )))
                }
            },

            Err(e) => Err(OtherError(format!("Client deadline elapsed: {e}"))),
        };
        if result.is_err() {
            OPERATION_ERROR_COUNTER
                .with_label_values(&["falkor", spawn_id, "", query_name, "", ""])
                .inc();
        }
        result
    }
}

async fn consume_rows<T, E: std::fmt::Display>(
    mut rows: impl futures::Stream<Item = Result<T, E>> + Unpin,
) -> BenchmarkResult<()> {
    while let Some(row) = rows.next().await {
        let value = row.map_err(|e| OtherError(format!("Failed to decode result row: {e}")))?;
        let _ = black_box(value);
    }
    Ok(())
}

async fn consume_live_algorithm_rows(
    name:&str,
    mut rows:impl futures::Stream<Item=FalkorResult<falkordb::Row>>+Unpin,
)->BenchmarkResult<crate::oltp_workload::LiveAlgorithmOutcome> {
    let mut values=Vec::new();
    while let Some(row)=rows.next().await {
        let row=row?;
        let mut cells=Vec::with_capacity(row.len());
        for value in row.into_values() {
            cells.push(match value {
                falkordb::FalkorValue::I64(n)=>serde_json::json!(n),
                falkordb::FalkorValue::F64(n) if n.is_finite()=>serde_json::json!(n),
                falkordb::FalkorValue::None=>serde_json::Value::Null,
                _=>return Err(OtherError(format!("{name}: invalid scalar algorithm result"))),
            });
        }
        values.push(cells);
        if values.len()>1 {return Err(OtherError(format!("{name}: multiple compact summaries")));}
    }
    crate::oltp_workload::validate_live_result(name,&values).map_err(OtherError)
}

#[cfg(test)]
mod memory_layer_tests {
    use super::*;
    use redis::Value;

    #[tokio::test]
    async fn live_algorithm_scalar_rows_are_validated_and_noops_are_distinct() {
        use falkordb::{FalkorValue as V,Row};
        use crate::oltp_workload::LiveAlgorithmOutcome as O;
        let row=|values:Vec<V>|Row::from_iter(values.into_iter().enumerate().map(|(i,v)|(format!("c{i}"),v)));
        let valid=row(vec![V::I64(1),V::I64(0),V::I64(0)]);
        assert_eq!(consume_live_algorithm_rows("algo_bfs_summary",futures::stream::iter(vec![Ok(valid.clone())])).await.unwrap(),O::Executed);
        assert_eq!(consume_live_algorithm_rows("algo_bfs_summary",futures::stream::empty()).await.unwrap(),O::Seedless);
        for invalid in [row(vec![V::I64(1)]),row(vec![V::I64(1),V::F64(f64::NAN),V::I64(1)]),row(vec![V::I64(1),V::String("wrong".into()),V::I64(1)])] {
            assert!(consume_live_algorithm_rows("algo_bfs_summary",futures::stream::iter(vec![Ok(invalid)])).await.is_err());
        }
        assert!(consume_live_algorithm_rows("algo_bfs_summary",futures::stream::iter(vec![Ok(valid.clone()),Ok(valid)])).await.is_err());
        assert!(consume_live_algorithm_rows("algo_bfs_summary",futures::stream::iter(vec![Err(falkordb::FalkorDBError::ParsingError("bad row".into()))])).await.is_err());
        let nullable=row(vec![V::I64(1),V::I64(0),V::None]);
        assert_eq!(consume_live_algorithm_rows("algo_sspaths_summary",futures::stream::iter(vec![Ok(nullable)])).await.unwrap(),O::Executed);
    }

    #[tokio::test]
    async fn live_algorithm_errors_and_timeouts_count_as_failures() {
        let counter=OPERATION_ERROR_COUNTER.with_label_values(&["falkor","live-counter-test","","algo_bfs_summary","",""]);
        let before=counter.get();
        let error=Ok(Err(falkordb::FalkorDBError::RedisError("bad query".into())));
        assert!(FalkorBenchmarkClient::read_live_algorithm_reply("live-counter-test","algo_bfs_summary",error,Duration::from_secs(1)).await.is_err());
        let elapsed=tokio::time::timeout(Duration::ZERO,std::future::pending::<()>()).await.unwrap_err();
        assert!(FalkorBenchmarkClient::read_live_algorithm_reply("live-counter-test","algo_bfs_summary",Err(elapsed),Duration::from_secs(1)).await.is_err());
        assert_eq!(counter.get(),before+2.0);
    }

    #[tokio::test]
    async fn engine_errors_and_deadlines_increment_failure_counter_once() {
        let name="row-reply-counter-regression";
        let counter=OPERATION_ERROR_COUNTER.with_label_values(&["falkor","test","",name,"",""]);
        let before=counter.get();
        let reply=Ok(Err(falkordb::FalkorDBError::RedisError("rejected".into())));
        assert!(FalkorBenchmarkClient::read_reply("test",name,"RETURN 1",reply).await.is_err());
        assert_eq!(counter.get(),before+1.0);
        let elapsed=tokio::time::timeout(Duration::ZERO,std::future::pending::<()>()).await.unwrap_err();
        assert!(FalkorBenchmarkClient::read_reply("test",name,"RETURN 1",Err(elapsed)).await.is_err());
        assert_eq!(counter.get(),before+2.0);
    }

    #[tokio::test]
    async fn streamed_errors_are_not_successes() {
        let rows = futures::stream::iter(vec![Ok(1), Err("invalid row")]);
        assert!(consume_rows(rows).await.unwrap_err().to_string().contains("invalid row"));
        assert!(consume_rows(futures::stream::iter(vec![Ok::<_, &str>(1)])).await.is_ok());
        // Empty responses remain legitimate for writes; suite read validators enforce cardinality.
        assert!(consume_rows(futures::stream::empty::<Result<i64, &str>>()).await.is_ok());
    }
    #[test]
    fn parse_docker_mem_usage_units() {
        assert_eq!(
            parse_docker_mem_usage_to_bytes("408.5MiB"),
            Some((408.5_f64 * 1024.0 * 1024.0).round() as i64)
        );
        assert_eq!(
            parse_docker_mem_usage_to_bytes("1.5GiB"),
            Some((1.5 * 1024.0_f64.powi(3)).round() as i64)
        );
        assert_eq!(
            parse_docker_mem_usage_to_bytes("512KiB"),
            Some(512_i64 * 1024)
        );
        assert_eq!(
            parse_docker_mem_usage_to_bytes("123MB"),
            Some(123_i64 * 1024 * 1024)
        );
        assert_eq!(parse_docker_mem_usage_to_bytes("100B"), Some(100));
        assert_eq!(parse_docker_mem_usage_to_bytes("  2 GiB "), Some((2.0 * 1024.0_f64.powi(3)).round() as i64));
        assert_eq!(parse_docker_mem_usage_to_bytes(""), None);
        assert_eq!(parse_docker_mem_usage_to_bytes("nope"), None);
        assert_eq!(parse_docker_mem_usage_to_bytes("MiB"), None);
    }

    #[test]
    fn parse_redis_info_memory_fields() {
        let info = "\
# Memory
used_memory:1048576
used_memory_rss:2097152
mem_fragmentation_ratio:1.50
used_memory_peak:999
";
        let parsed = parse_redis_info_memory(info);
        assert_eq!(parsed.used_memory_bytes, Some(1_048_576));
        assert_eq!(parsed.used_memory_rss_bytes, Some(2_097_152));
        assert!((parsed.mem_fragmentation_ratio.unwrap() - 1.5).abs() < f64::EPSILON);
    }

    #[test]
    fn endpoint_host_port_parses_schemes() {
        assert_eq!(
            endpoint_host_port(Some(&"falkor://10.0.0.1:6380".to_string())),
            Some(("10.0.0.1".to_string(), 6380))
        );
        assert_eq!(
            endpoint_host_port(Some(&"redis://localhost:6379/0".to_string())),
            Some(("localhost".to_string(), 6379))
        );
        assert_eq!(
            endpoint_host_port(None),
            Some(("127.0.0.1".to_string(), 6379))
        );
        assert_eq!(endpoint_host_port(Some(&"not-an-endpoint".to_string())), None);
    }

    #[test]
    fn redis_value_helpers() {
        assert_eq!(
            redis_value_to_string(&Value::SimpleString("abc".into())),
            Some("abc".into())
        );
        assert_eq!(redis_value_to_string(&Value::Int(42)), Some("42".into()));
        assert_eq!(
            redis_value_to_string(&Value::BulkString(b"hi".to_vec())),
            Some("hi".into())
        );
        assert_eq!(redis_value_to_f64(&Value::Int(7)), Some(7.0));
        assert_eq!(
            redis_value_to_f64(&Value::BulkString(b"3.25".to_vec())),
            Some(3.25)
        );
        assert_eq!(redis_value_to_f64(&Value::SimpleString("x".into())), None);
    }

    #[test]
    fn parse_graph_memory_snapshot_total_and_components() {
        let value = Value::Array(vec![
            Value::SimpleString("node_count".into()),
            Value::Double(1.5),
            Value::SimpleString("total_graph_sz_mb".into()),
            Value::BulkString(b"12.5".to_vec()),
            Value::SimpleString("labels".into()),
            Value::Array(vec![
                Value::SimpleString("User".into()),
                Value::Int(3),
            ]),
            Value::SimpleString("ignored".into()),
            Value::SimpleString("nope".into()),
        ]);
        let snap = parse_graph_memory_snapshot(value).expect("snapshot");
        assert!((snap.total_mb - 12.5).abs() < f64::EPSILON);
        assert!(snap
            .components
            .iter()
            .any(|(k, v)| k == "node_count" && (*v - 1.5).abs() < f64::EPSILON));
        assert!(snap
            .components
            .iter()
            .any(|(k, v)| k == "labels" && (*v - 3.0).abs() < f64::EPSILON));
    }

    #[test]
    fn parse_graph_memory_snapshot_requires_total() {
        let value = Value::Array(vec![
            Value::SimpleString("only_component".into()),
            Value::Int(1),
        ]);
        assert!(parse_graph_memory_snapshot(value).is_none());
        assert!(parse_graph_memory_snapshot(Value::Nil).is_none());
    }

    #[test]
    fn sample_local_redis_server_rss_bytes_handles_sysinfo_result() {
        // Exercises System::new_all() -> Result path; missing redis-server yields None.
        let _ = sample_local_redis_server_rss_bytes();
    }
}
