use crate::data_prep::bench_capacity;
use crate::error::BenchmarkError::{Neo4rsError, OtherError};
use crate::error::BenchmarkResult;
use crate::queries_repository::PreparedQuery;
use crate::scheduler::Msg;
use crate::{NEO4J_MSG_DEADLINE_OFFSET_GAUGE, OPERATION_COUNTER};
use futures::stream::TryStreamExt;
use futures::{Stream, StreamExt};
use histogram::Histogram;
use neo4rs::{query, BoltList, BoltMap, BoltType, ConfigBuilder, Graph, Row};
use std::future::Future;
use std::hint::black_box;
use std::pin::Pin;
use std::time::Duration;
use tokio::io;
use tokio::time::Instant;
use tracing::{error, info, trace};

#[derive(Clone)]
pub struct Neo4jClient {
    graph: Graph,
    query_timeout: Duration,
}

fn parse_query_timeout(value: Option<&str>) -> BenchmarkResult<Duration> {
    let millis = match value {
        None => 60_000,
        Some(value) => value
            .parse::<u64>()
            .ok()
            .filter(|millis| *millis > 0)
            .ok_or_else(|| {
                OtherError("NEO4J_QUERY_TIMEOUT_MS must be a positive integer".into())
            })?,
    };
    Ok(Duration::from_millis(millis))
}

async fn run_with_timeout<T>(
    timeout: Duration,
    operation: impl Future<Output = BenchmarkResult<T>>,
) -> BenchmarkResult<T> {
    tokio::time::timeout(timeout, operation)
        .await
        .map_err(|_| OtherError("Timeout".into()))?
}

async fn execute_and_drain<S, T>(
    timeout: Duration,
    execute: impl Future<Output = BenchmarkResult<S>>,
) -> BenchmarkResult<()>
where
    S: Stream<Item = BenchmarkResult<T>>,
{
    run_with_timeout(timeout, async {
        let stream = execute.await?;
        futures::pin_mut!(stream);
        while let Some(row) = stream.try_next().await? {
            black_box(row);
        }
        Ok(())
    })
    .await
}

fn record_query_result(
    worker_id: &str,
    query_name: &str,
    result: BenchmarkResult<()>,
) -> BenchmarkResult<()> {
    OPERATION_COUNTER
        .with_label_values(&["neo4j", worker_id, "", query_name, "", ""])
        .inc();
    let status = match &result {
        Ok(()) => None,
        Err(OtherError(message)) if message == "Timeout" => Some("timeout"),
        Err(_) => Some("error"),
    };
    if let Some(status) = status {
        OPERATION_COUNTER
            .with_label_values(&["neo4j", worker_id, status, query_name, "", ""])
            .inc();
    }
    result
}

fn record_store_size(result: BenchmarkResult<u64>) {
    match result {
        Ok(bytes) if bytes > 0 => {
            crate::NEO4J_STORE_SIZE_BYTES.set(bytes.min(i64::MAX as u64) as i64);
        }
        Ok(_) => {}
        Err(e) => {
            crate::NEO4J_STORE_SIZE_COLLECT_FAILURES_TOTAL.inc();
            error!("Failed to collect Neo4j store size via JMX: {:?}", e);
        }
    }
}

fn record_jvm_memory(result: BenchmarkResult<(u64, u64)>) {
    match result {
        Ok((heap_used, nonheap_used)) => {
            crate::NEO4J_JVM_HEAP_USED_BYTES.set(heap_used.min(i64::MAX as u64) as i64);
            crate::NEO4J_JVM_NONHEAP_USED_BYTES.set(nonheap_used.min(i64::MAX as u64) as i64);
        }
        Err(e) => error!("Failed to collect Neo4j JVM memory via JMX: {:?}", e),
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Neo4jAlgorithmCapabilities {
    pub has_graph_project: bool,
    pub has_graph_exists: bool,
    pub has_graph_drop: bool,
    pub has_pagerank_stream: bool,
    pub has_max_flow_stats: bool,
    pub has_spanning_tree_stats: bool,
    pub has_harmonic_stream: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct Neo4jFixtureCapabilities {
    pub has_vector_query_nodes: bool,
    pub has_fulltext_query_nodes: bool,
    pub has_fulltext_query_relationships: bool,
}

impl Neo4jClient {
    pub async fn new(
        uri: String,
        user: String,
        password: String,
        database: Option<String>,
    ) -> BenchmarkResult<Neo4jClient> {
        let query_timeout =
            parse_query_timeout(std::env::var("NEO4J_QUERY_TIMEOUT_MS").ok().as_deref())?;
        let config = ConfigBuilder::default()
            .uri(&uri)
            .user(&user)
            .password(&password);

        let config = if let Some(db) = database {
            config.db(db)
        } else {
            config
        };

        let graph = Graph::connect(config.build().map_err(Neo4rsError)?)
            .await
            .map_err(Neo4rsError)?;
        Ok(Neo4jClient {
            graph,
            query_timeout,
        })
    }
    pub async fn execute_prepared_query<S: AsRef<str>>(
        &mut self,
        worker_id: S,
        msg: &Msg<PreparedQuery>,
        simulate: &Option<usize>,
    ) -> BenchmarkResult<()> {
        let Msg {
            payload: PreparedQuery { bolt, q_name, .. },
            ..
        } = msg;

        let worker_id = worker_id.as_ref();
        let q_name = q_name.as_str();
        let offset = msg.compute_offset_ms();

        NEO4J_MSG_DEADLINE_OFFSET_GAUGE.set(offset);
        if offset > 0 {
            // sleep offset millis
            tokio::time::sleep(Duration::from_millis(offset as u64)).await;
        }

        let bolt_query = bolt.query.as_str();
        let bolt_params = bolt.clone().params;

        if let Some(delay) = simulate {
            if *delay > 0 {
                let delay: u64 = *delay as u64;
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            return Ok(());
        }

        // One deadline includes connection acquisition, RUN and the entire result stream.
        let neo4j_result = execute_and_drain(self.query_timeout, async {
            let stream = self
                .graph
                .execute(neo4rs::query(bolt_query).params(bolt_params))
                .await
                .map_err(Neo4rsError)?;
            Ok(futures::stream::try_unfold(
                stream,
                |mut stream| async move {
                    let row = stream.next().await.map_err(Neo4rsError)?;
                    Ok(row.map(|row| (row, stream)))
                },
            ))
        })
        .await;
        record_query_result(worker_id, q_name, neo4j_result)
    }

    /// Best-effort: estimate Neo4j store size (data + schema/native indexes) via JMX exposed through Cypher.
    ///
    /// This works for external endpoints (where we can't inspect the filesystem), but requires the
    /// `dbms.queryJmx` procedure to be allowed for the authenticated user.
    pub async fn collect_store_size_metrics(&self) {
        // Preserve a previous filesystem/JMX reading if this collection is unavailable.
        record_store_size(
            run_with_timeout(Duration::from_secs(10), self.store_size_bytes_via_jmx()).await,
        );
    }

    /// Best-effort: collect JVM heap/non-heap used bytes via JMX exposed through Cypher.
    ///
    /// These are JVM component gauges only. Heap + non-heap excludes page cache and native RSS,
    /// so they must never be written to `neo4j_memory_usage` as a stand-in for process/container RAM.
    pub async fn collect_jvm_memory_metrics(&self) {
        record_jvm_memory(
            run_with_timeout(
                Duration::from_secs(10),
                self.jvm_memory_used_bytes_via_jmx(),
            )
            .await,
        );
    }

    pub async fn detect_algorithm_capabilities(
        &self
    ) -> BenchmarkResult<Neo4jAlgorithmCapabilities> {
        let q = r#"
SHOW PROCEDURES
YIELD name
RETURN
  count(CASE WHEN toLower(name) = 'gds.graph.project' THEN 1 END) AS graph_project_count,
  count(CASE WHEN toLower(name) = 'gds.graph.exists' THEN 1 END) AS graph_exists_count,
  count(CASE WHEN toLower(name) = 'gds.graph.drop' THEN 1 END) AS graph_drop_count,
  count(CASE WHEN toLower(name) = 'gds.pagerank.stream' THEN 1 END) AS pagerank_count,
  count(CASE WHEN toLower(name) = 'gds.maxflow.stats' THEN 1 END) AS max_flow_count,
  count(CASE WHEN toLower(name) = 'gds.spanningtree.stats' THEN 1 END) AS spanning_tree_count,
  count(CASE WHEN toLower(name) = 'gds.closeness.harmonic.stream' THEN 1 END) AS harmonic_count
"#;

        let mut result = self.graph.execute(query(q)).await.map_err(Neo4rsError)?;
        let Some(row) = result.next().await.map_err(Neo4rsError)? else {
            return Err(OtherError(
                "Neo4j capability probe returned no rows".to_string(),
            ));
        };

        let graph_project_count = Self::read_row_i64(&row, "graph_project_count");
        let graph_exists_count = Self::read_row_i64(&row, "graph_exists_count");
        let graph_drop_count = Self::read_row_i64(&row, "graph_drop_count");
        let pagerank_count = Self::read_row_i64(&row, "pagerank_count");
        let max_flow_count = Self::read_row_i64(&row, "max_flow_count");
        let spanning_tree_count = Self::read_row_i64(&row, "spanning_tree_count");
        let harmonic_count = Self::read_row_i64(&row, "harmonic_count");

        Ok(Neo4jAlgorithmCapabilities {
            has_graph_project: graph_project_count > 0,
            has_graph_exists: graph_exists_count > 0,
            has_graph_drop: graph_drop_count > 0,
            has_pagerank_stream: pagerank_count > 0,
            has_max_flow_stats: max_flow_count > 0,
            has_spanning_tree_stats: spanning_tree_count > 0,
            has_harmonic_stream: harmonic_count > 0,
        })
    }

    pub async fn detect_fixture_capabilities(&self) -> BenchmarkResult<Neo4jFixtureCapabilities> {
        let q = r#"
SHOW PROCEDURES
YIELD name
RETURN
  count(CASE WHEN toLower(name) = 'db.index.vector.querynodes' THEN 1 END) AS vector_query_nodes_count,
  count(CASE WHEN toLower(name) = 'db.index.fulltext.querynodes' THEN 1 END) AS fulltext_query_nodes_count,
  count(CASE WHEN toLower(name) = 'db.index.fulltext.queryrelationships' THEN 1 END) AS fulltext_query_relationships_count
"#;

        let mut result = self.graph.execute(query(q)).await.map_err(Neo4rsError)?;
        let Some(row) = result.next().await.map_err(Neo4rsError)? else {
            return Err(OtherError(
                "Neo4j fixture capability probe returned no rows".to_string(),
            ));
        };

        let vector_query_nodes_count = Self::read_row_i64(&row, "vector_query_nodes_count");
        let fulltext_query_nodes_count = Self::read_row_i64(&row, "fulltext_query_nodes_count");
        let fulltext_query_relationships_count =
            Self::read_row_i64(&row, "fulltext_query_relationships_count");

        Ok(Neo4jFixtureCapabilities {
            has_vector_query_nodes: vector_query_nodes_count > 0,
            has_fulltext_query_nodes: fulltext_query_nodes_count > 0,
            has_fulltext_query_relationships: fulltext_query_relationships_count > 0,
        })
    }

    pub async fn detect_engine_version(&self) -> BenchmarkResult<Option<String>> {
        let q = r#"
CALL dbms.components()
YIELD name, versions
RETURN name, versions[0] AS version
LIMIT 1
"#;
        let mut result = self.graph.execute(query(q)).await.map_err(Neo4rsError)?;
        if let Some(row) = result.next().await.map_err(Neo4rsError)? {
            let name = row
                .get::<String>("name")
                .unwrap_or_else(|_| "Neo4j".to_string());
            let version = row.get::<String>("version").unwrap_or_default();
            if !version.trim().is_empty() {
                return Ok(Some(format!("{} {}", name, version)));
            }
        }
        Ok(None)
    }

    pub async fn ensure_algorithm_projection(
        &self,
        graph_name: &str,
    ) -> BenchmarkResult<()> {
        if self.algorithm_projection_exists(graph_name).await? {
            self.drop_algorithm_projection_if_exists(graph_name).await?;
        }

        let q = r#"
CALL gds.graph.project(
  $graph_name,
  'User',
  {
    Friend: {
      orientation: 'NATURAL',
      properties: ['bench_capacity']
    }
  }
)
YIELD graphName
RETURN graphName
"#;

        self.graph
            .run(query(q).param("graph_name", graph_name.to_string()))
            .await
            .map_err(Neo4rsError)?;

        Ok(())
    }

    pub async fn drop_algorithm_projection_if_exists(
        &self,
        graph_name: &str,
    ) -> BenchmarkResult<()> {
        if !self.algorithm_projection_exists(graph_name).await? {
            return Ok(());
        }

        self.graph
            .run(
                query("CALL gds.graph.drop($graph_name) YIELD graphName RETURN graphName")
                    .param("graph_name", graph_name.to_string()),
            )
            .await
            .map_err(Neo4rsError)?;
        Ok(())
    }

    pub async fn ensure_friend_capacity_ready(&self) -> BenchmarkResult<()> {
        let total_edges = self
            .query_single_u64("MATCH ()-[r:Friend]->() RETURN count(r) AS count")
            .await?;
        let missing_before = self
            .query_single_u64(
                "MATCH ()-[r:Friend]->() WHERE r.bench_capacity IS NULL RETURN count(r) AS count",
            )
            .await?;

        info!(
            "Neo4j bench_capacity readiness: total Friend edges={}, missing before={}",
            total_edges, missing_before
        );

        if missing_before > 0 {
            self.graph
                .run(query(
                    "MATCH (s:User)-[r:Friend]->(d:User) \
                     WHERE r.bench_capacity IS NULL \
                     SET r.bench_capacity = 1 + ((toInteger(s.id) * 31 + toInteger(d.id) * 17) % 20)",
                ))
                .await
                .map_err(Neo4rsError)?;
        }

        let missing_after = self
            .query_single_u64(
                "MATCH ()-[r:Friend]->() WHERE r.bench_capacity IS NULL RETURN count(r) AS count",
            )
            .await?;
        let backfilled = missing_before.saturating_sub(missing_after);

        info!(
            "Neo4j bench_capacity readiness complete: backfilled={}, missing after={}",
            backfilled, missing_after
        );

        if missing_after > 0 {
            return Err(OtherError(format!(
                "Neo4j bench_capacity readiness failed: {} Friend edges still missing bench_capacity",
                missing_after
            )));
        }

        Ok(())
    }

    pub async fn ensure_post_phase1_fixtures_ready(&self) -> BenchmarkResult<()> {
        // Required fixture indexes (idempotent creation).
        self.run_query_no_results(
            "CREATE FULLTEXT INDEX bench_user_ft_idx IF NOT EXISTS \
             FOR (u:User) ON EACH [u.ft_text]",
        )
        .await?;
        self.run_query_no_results(
            "CREATE FULLTEXT INDEX bench_friend_ft_idx IF NOT EXISTS \
             FOR ()-[r:Friend]-() ON EACH [r.ft_text]",
        )
        .await?;
        self.run_query_no_results(
            "CREATE VECTOR INDEX bench_user_embedding_idx IF NOT EXISTS \
             FOR (u:User) ON (u.embedding) \
             OPTIONS {indexConfig: {`vector.dimensions`: 3, `vector.similarity_function`: 'cosine'}}",
        )
        .await?;

        // Deterministic fixture seeding (idempotent SET updates).
        self.run_query_no_results(
            "MATCH (u:User) \
             WHERE toInteger(u.id) % 97 = 0 \
             SET \
                u.ft_text = 'fixture_alice user_' + toString(u.id), \
                u.embedding = [ \
                    toFloat((toInteger(u.id) % 10) + 1) / 10.0, \
                    toFloat(((toInteger(u.id) + 3) % 10) + 1) / 10.0, \
                    toFloat(((toInteger(u.id) + 6) % 10) + 1) / 10.0 \
                ]",
        )
        .await?;
        self.run_query_no_results(
            "MATCH (s:User)-[r:Friend]->(d:User) \
             WHERE toInteger(s.id) % 97 = 0 \
             SET r.ft_text = 'fixture_blue edge_' + toString(s.id) + '_' + toString(d.id)",
        )
        .await?;

        const MAX_ATTEMPTS: u32 = 18;
        const DELAY_SECS: u64 = 5;

        for attempt in 1..=MAX_ATTEMPTS {
            let user_ft_count = match self
                .query_single_u64(
                    "MATCH (u:User) \
                     WHERE u.ft_text CONTAINS 'fixture_alice' \
                     RETURN count(u) AS count",
                )
                .await
            {
                Ok(v) => v,
                Err(e) => {
                    info!(
                        "Error while checking Neo4j user fulltext fixture readiness (attempt {}/{}): {}",
                        attempt, MAX_ATTEMPTS, e
                    );
                    tokio::time::sleep(Duration::from_secs(DELAY_SECS)).await;
                    continue;
                }
            };
            let rel_ft_count = match self
                .query_single_u64(
                    "MATCH ()-[r:Friend]->() \
                     WHERE r.ft_text CONTAINS 'fixture_blue' \
                     RETURN count(r) AS count",
                )
                .await
            {
                Ok(v) => v,
                Err(e) => {
                    info!(
                        "Error while checking Neo4j relationship fulltext fixture readiness (attempt {}/{}): {}",
                        attempt, MAX_ATTEMPTS, e
                    );
                    tokio::time::sleep(Duration::from_secs(DELAY_SECS)).await;
                    continue;
                }
            };
            let embedding_count = match self
                .query_single_u64(
                    "MATCH (u:User) \
                     WHERE u.embedding IS NOT NULL \
                     RETURN count(u) AS count",
                )
                .await
            {
                Ok(v) => v,
                Err(e) => {
                    info!(
                        "Error while checking Neo4j vector fixture readiness (attempt {}/{}): {}",
                        attempt, MAX_ATTEMPTS, e
                    );
                    tokio::time::sleep(Duration::from_secs(DELAY_SECS)).await;
                    continue;
                }
            };

            let vector_hits = match self
                .query_single_u64(
                    "CALL db.index.vector.queryNodes('bench_user_embedding_idx', 1, [0.1, 0.2, 0.3]) \
                     YIELD node, score \
                     RETURN count(node) AS count",
                )
                .await
            {
                Ok(v) => v,
                Err(e) => {
                    info!(
                        "Error while probing Neo4j vector index readiness (attempt {}/{}): {}",
                        attempt, MAX_ATTEMPTS, e
                    );
                    tokio::time::sleep(Duration::from_secs(DELAY_SECS)).await;
                    continue;
                }
            };
            let fulltext_node_hits = match self
                .query_single_u64(
                    "CALL db.index.fulltext.queryNodes('bench_user_ft_idx', 'fixture_alice') \
                     YIELD node, score \
                     RETURN count(node) AS count",
                )
                .await
            {
                Ok(v) => v,
                Err(e) => {
                    info!(
                        "Error while probing Neo4j fulltext node index readiness (attempt {}/{}): {}",
                        attempt, MAX_ATTEMPTS, e
                    );
                    tokio::time::sleep(Duration::from_secs(DELAY_SECS)).await;
                    continue;
                }
            };
            let fulltext_rel_hits = match self
                .query_single_u64(
                    "CALL db.index.fulltext.queryRelationships('bench_friend_ft_idx', 'fixture_blue') \
                     YIELD relationship, score \
                     RETURN count(relationship) AS count",
                )
                .await
            {
                Ok(v) => v,
                Err(e) => {
                    info!(
                        "Error while probing Neo4j fulltext relationship index readiness (attempt {}/{}): {}",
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
                    "Neo4j post-phase fixtures ready after {} attempt(s): users_ft={}, rel_ft={}, embedding={}, vector_hits={}, fulltext_node_hits={}, fulltext_rel_hits={}",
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
                "Neo4j post-phase fixtures not fully ready yet (attempt {}/{}): users_ft={}, rel_ft={}, embedding={}, vector_hits={}, fulltext_node_hits={}, fulltext_rel_hits={}",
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
            "Timed out waiting for Neo4j post-phase fixture indexes/procedures to become ready"
                .to_string(),
        ))
    }

    async fn run_query_no_results(
        &self,
        q: &str,
    ) -> BenchmarkResult<()> {
        self.graph.run(query(q)).await.map_err(Neo4rsError)?;
        Ok(())
    }

    async fn query_single_u64(
        &self,
        q: &str,
    ) -> BenchmarkResult<u64> {
        let mut result = self.graph.execute(query(q)).await?;
        if let Ok(Some(row)) = result.next().await {
            if let Ok(value) = row.get::<u64>("count") {
                return Ok(value);
            }
            if let Ok(value) = row.get::<i64>("count") {
                return Ok(value.max(0) as u64);
            }
        }
        Ok(0)
    }

    fn read_row_i64(
        row: &Row,
        key: &str,
    ) -> i64 {
        if let Ok(value) = row.get::<i64>(key) {
            return value;
        }
        if let Ok(value) = row.get::<u64>(key) {
            return value as i64;
        }
        0
    }

    async fn algorithm_projection_exists(
        &self,
        graph_name: &str,
    ) -> BenchmarkResult<bool> {
        let mut result = self
            .graph
            .execute(
                query("CALL gds.graph.exists($graph_name) YIELD exists RETURN exists")
                    .param("graph_name", graph_name.to_string()),
            )
            .await
            .map_err(Neo4rsError)?;

        let Some(row) = result.next().await.map_err(Neo4rsError)? else {
            return Ok(false);
        };

        if let Ok(exists) = row.get::<bool>("exists") {
            return Ok(exists);
        }
        if let Ok(exists) = row.get::<i64>("exists") {
            return Ok(exists > 0);
        }
        if let Ok(exists) = row.get::<u64>("exists") {
            return Ok(exists > 0);
        }

        Ok(false)
    }

    async fn jvm_memory_used_bytes_via_jmx(&self) -> BenchmarkResult<(u64, u64)> {
        // `attributes` is a map: attributeName -> { description, value }.
        // Return the full MemoryUsage `value` maps and parse `used` in Rust so we can support both:
        // - Neo4j 2026.11+: value.properties.used
        // - older shapes: value.used directly on the composite
        let q = r#"
CALL dbms.queryJmx('java.lang:type=Memory') YIELD attributes
RETURN
  attributes['HeapMemoryUsage']['value'] AS heap_usage,
  attributes['NonHeapMemoryUsage']['value'] AS nonheap_usage
"#;

        let mut result = self.graph.execute(query(q)).await.map_err(Neo4rsError)?;
        let row = match result.next().await {
            Ok(Some(row)) => row,
            Ok(None) => {
                return Err(OtherError(
                    "Neo4j JMX Memory query returned no rows".to_string(),
                ));
            }
            Err(e) => return Err(Neo4rsError(e)),
        };

        let heap_usage = row
            .get::<BoltType>("heap_usage")
            .map_err(|e| OtherError(format!("missing heap_usage from JMX Memory query: {e}")))?;
        let nonheap_usage = row
            .get::<BoltType>("nonheap_usage")
            .map_err(|e| OtherError(format!("missing nonheap_usage from JMX Memory query: {e}")))?;

        let heap_used = jmx_memory_usage_used_bytes(&heap_usage, "HeapMemoryUsage")?;
        let nonheap_used = jmx_memory_usage_used_bytes(&nonheap_usage, "NonHeapMemoryUsage")?;
        Ok((heap_used, nonheap_used))
    }

    async fn store_size_bytes_via_jmx(&self) -> BenchmarkResult<u64> {
        // This query is a Cypher equivalent of the "Store file sizes" section in :sysinfo.
        // It returns multiple rows like (name, value). We sum all numeric values.
        //
        // The "kernel" instance naming can vary by Neo4j version/config, so try a few patterns.
        const MBEANS: [&str; 3] = [
            "org.neo4j:instance=kernel#0,name=Store file sizes",
            "org.neo4j:instance=kernel,name=Store file sizes",
            "org.neo4j:name=Store file sizes",
        ];

        for mbean in MBEANS {
            let q = format!(
                "\
CALL dbms.queryJmx('{mbean}') YIELD attributes\n\
WITH keys(attributes) AS ks, attributes\n\
UNWIND ks AS k\n\
RETURN k AS name, attributes[k]['value'] AS value\n"
            );

            let mut result = self.graph.execute(query(&q)).await?;
            let mut total: u64 = 0;

            while let Ok(Some(row)) = result.next().await {
                // Try multiple types; Neo4j may return ints/strings depending on version.
                if let Ok(v) = row.get::<i64>("value") {
                    if v > 0 {
                        total = total.saturating_add(v as u64);
                        continue;
                    }
                }
                if let Ok(v) = row.get::<u64>("value") {
                    total = total.saturating_add(v);
                    continue;
                }
                if let Ok(v) = row.get::<f64>("value") {
                    if v.is_finite() && v > 0.0 {
                        total = total.saturating_add(v.round() as u64);
                        continue;
                    }
                }
                if let Ok(v) = row.get::<String>("value") {
                    if let Ok(p) = v.parse::<u64>() {
                        total = total.saturating_add(p);
                        continue;
                    }
                }
            }

            if total > 0 {
                return Ok(total);
            }
        }

        Ok(0)
    }

    pub async fn graph_size(&self) -> BenchmarkResult<(u64, u64)> {
        let mut result = self
            .graph
            .execute(query("MATCH (n) RETURN count(n) as count"))
            .await?;
        let mut number_of_nodes: u64 = 0;
        if let Ok(Some(row)) = result.next().await {
            number_of_nodes = row.get("count")?;
        }
        let mut result = self
            .graph
            .execute(query("MATCH ()-[r]->() RETURN count(r) as count"))
            .await?;
        let mut number_of_relationships: u64 = 0;
        if let Ok(Some(row)) = result.next().await {
            number_of_relationships = row.get("count")?;
        }
        Ok((number_of_nodes, number_of_relationships))
    }
    pub async fn execute_query_iterator(
        &mut self,
        iter: Box<dyn Iterator<Item = PreparedQuery> + '_>,
    ) -> BenchmarkResult<()> {
        let mut count = 0u64;
        for PreparedQuery { bolt, .. } in iter {
            let mut result = self
                .graph
                .execute(neo4rs::query(bolt.query.as_str()).params(bolt.params))
                .await?;
            while let Ok(Some(row)) = result.next().await {
                trace!("Row: {:?}", row);
                black_box(row);
            }

            count += 1;
            if count.is_multiple_of(10000) {
                info!("Executed {} queries", count);
            }
        }
        Ok(())
    }

    pub(crate) async fn execute_query(
        &self,
        q: &str,
    ) -> BenchmarkResult<Pin<Box<dyn Stream<Item = BenchmarkResult<Row>> + Send>>> {
        trace!("Executing query: {}", q);
        let result = self.graph.execute(query(q)).await?;
        let stream = result.into_stream().map_err(|e| e.into());
        Ok(Box::pin(stream))
    }

    /// Execute a batch of queries individually (external endpoints don't support explicit transactions)
    pub async fn execute_batch(
        &self,
        batch_queries: &[String],
        histogram: &mut Histogram,
    ) -> BenchmarkResult<()> {
        if batch_queries.is_empty() {
            return Ok(());
        }

        let start = Instant::now();

        // Execute queries individually since explicit BEGIN/COMMIT syntax is not supported
        for query in batch_queries {
            let trimmed = query.trim();
            if !trimmed.is_empty() && trimmed != ";" {
                let mut results = self.execute_query(trimmed).await?;
                while let Some(row_or_error) = results.next().await {
                    match row_or_error {
                        Ok(row) => {
                            trace!("Row: {:?}", row);
                        }
                        Err(e) => error!("Error reading batch result row: {}", e),
                    }
                }
            }
        }

        let duration = start.elapsed();
        histogram.increment(duration.as_micros() as u64)?;

        Ok(())
    }

    pub async fn execute_query_stream<S>(
        &self,
        mut stream: S,
        histogram: &mut Histogram,
    ) -> BenchmarkResult<()>
    where
        S: StreamExt<Item = Result<String, io::Error>> + Unpin,
    {
        let mut count: usize = 0;
        while let Some(line_or_error) = stream.next().await {
            match line_or_error {
                Ok(line) => {
                    let trimmed = line.trim();
                    if trimmed.is_empty() || trimmed == ";" {
                        continue;
                    }
                    let start = Instant::now();
                    let mut results = self.execute_query(line.as_str()).await?;
                    while let Some(row_or_error) = results.next().await {
                        match row_or_error {
                            Ok(row) => {
                                trace!("Row: {:?}", row);
                            }
                            Err(e) => error!("Error reading row: {}", e),
                        }
                    }
                    let duration = start.elapsed();
                    count += 1;
                    if count.is_multiple_of(1000) {
                        info!("{} lines processed", count);
                    }
                    histogram.increment(duration.as_micros() as u64)?;
                }
                Err(e) => eprintln!("Error reading line: {}", e),
            }
        }
        Ok(())
    }
}

/// Extract a non-negative byte count from a Bolt value.
///
/// Zero is valid. Null, missing (caller), negative integers, and non-integer types are rejected.
fn jmx_non_negative_bytes(
    value: &BoltType,
    label: &str,
) -> BenchmarkResult<u64> {
    match value {
        BoltType::Integer(i) if i.value >= 0 => Ok(i.value as u64),
        BoltType::Integer(i) => Err(OtherError(format!("JMX {label} is negative: {}", i.value))),
        BoltType::Null(_) => Err(OtherError(format!("JMX {label} is null"))),
        other => Err(OtherError(format!(
            "JMX {label} has unsupported type: {other:?}"
        ))),
    }
}

/// Parse `used` bytes from a JMX `MemoryUsage` composite value.
///
/// Supported shapes:
/// - Nested (Neo4j 2026.11+ / observed live): `{description, properties:{init,committed,used,max}}`
/// - Legacy direct: `{init,committed,used,max}` or `{description, used, ...}` with `used` on the value map
///
/// Prefers `properties.used` when a `properties` map is present; otherwise falls back to direct `used`.
fn jmx_memory_usage_used_bytes(
    value: &BoltType,
    attr_name: &str,
) -> BenchmarkResult<u64> {
    let BoltType::Map(map) = value else {
        return Err(OtherError(format!(
            "JMX {attr_name} value is not a map: {value:?}"
        )));
    };

    if let Some(props_val) = map.value.get("properties") {
        match props_val {
            BoltType::Map(props) => {
                let used = props.value.get("used").ok_or_else(|| {
                    OtherError(format!("JMX {attr_name} properties map is missing used"))
                })?;
                return jmx_non_negative_bytes(used, &format!("{attr_name}.properties.used"));
            }
            BoltType::Null(_) => {
                return Err(OtherError(format!("JMX {attr_name} properties is null")));
            }
            other => {
                return Err(OtherError(format!(
                    "JMX {attr_name} properties is not a map: {other:?}"
                )));
            }
        }
    }

    let used = map.value.get("used").ok_or_else(|| {
        OtherError(format!(
            "JMX {attr_name} value is missing used (no properties map and no direct used)"
        ))
    })?;
    jmx_non_negative_bytes(used, &format!("{attr_name}.used"))
}

/// Parse a Cypher property map string like "{id: 1, age: 20, gender: \"male\", completion_percentage: 75}"
/// into a BoltMap for parameterized queries.
fn parse_property_map(map_str: &str) -> BenchmarkResult<BoltMap> {
    let mut bolt_map = BoltMap::new();

    // Remove outer braces
    let content = map_str.trim().trim_start_matches('{').trim_end_matches('}');

    // Simple parser for key: value pairs
    let mut current_pos = 0;
    let chars: Vec<char> = content.chars().collect();

    while current_pos < chars.len() {
        // Skip whitespace
        while current_pos < chars.len() && chars[current_pos].is_whitespace() {
            current_pos += 1;
        }
        if current_pos >= chars.len() {
            break;
        }

        // Parse key (identifier before ':')
        let key_start = current_pos;
        while current_pos < chars.len() && chars[current_pos] != ':' {
            current_pos += 1;
        }
        let key = chars[key_start..current_pos]
            .iter()
            .collect::<String>()
            .trim()
            .to_string();

        if current_pos >= chars.len() {
            break;
        }
        current_pos += 1; // skip ':'

        // Skip whitespace after ':'
        while current_pos < chars.len() && chars[current_pos].is_whitespace() {
            current_pos += 1;
        }

        // Parse value
        let value_start = current_pos;
        let value: BoltType = if chars[current_pos] == '"' {
            // String value
            current_pos += 1; // skip opening quote
            let str_start = current_pos;
            while current_pos < chars.len() && chars[current_pos] != '"' {
                current_pos += 1;
            }
            let str_val = chars[str_start..current_pos].iter().collect::<String>();
            current_pos += 1; // skip closing quote
            str_val.into()
        } else {
            // Numeric value
            while current_pos < chars.len()
                && chars[current_pos] != ','
                && chars[current_pos] != '}'
            {
                current_pos += 1;
            }
            let num_str = chars[value_start..current_pos]
                .iter()
                .collect::<String>()
                .trim()
                .to_string();

            // Try to parse as i64 first, then f64
            if let Ok(int_val) = num_str.parse::<i64>() {
                int_val.into()
            } else if let Ok(float_val) = num_str.parse::<f64>() {
                float_val.into()
            } else {
                // Fallback to string if parsing fails
                num_str.into()
            }
        };

        bolt_map.put(key.into(), value);

        // Skip to next comma or end
        while current_pos < chars.len()
            && (chars[current_pos].is_whitespace() || chars[current_pos] == ',')
        {
            current_pos += 1;
        }
    }

    Ok(bolt_map)
}

impl Neo4jClient {
    /// Fast-path loader for the Pokec "Users" dataset.
    ///
    /// The cypher import files are line-based and consist of two phases:
    /// - Node lines: `CREATE (:User { ... });`
    /// - Edge lines: `MATCH (n:User {id: X}), (m:User {id: Y}) CREATE (n)-[e: Friend]->(m);`
    ///
    /// Instead of sending each line as a separate statement (slow), we batch them into:
    /// - Nodes: `UNWIND $batch AS row CREATE (u:User) SET u = row` (parameterized)
    /// - Edges: `UNWIND $batch AS row MATCH ... CREATE (n)-[:Friend]->(m)` (parameterized)
    ///
    /// CRITICAL: Indexes on User(id) MUST be created BEFORE calling this function for acceptable performance.
    pub async fn execute_pokec_users_import_unwind<S>(
        &self,
        mut stream: S,
        batch_size: usize,
        histogram: &mut Histogram,
    ) -> BenchmarkResult<usize>
    where
        S: StreamExt<Item = Result<String, io::Error>> + Unpin,
    {
        info!(
            "Processing Pokec Users import via parameterized UNWIND batches of {}",
            batch_size
        );

        #[derive(Copy, Clone, PartialEq, Eq)]
        enum Phase {
            Nodes,
            Edges,
        }

        let mut phase = Phase::Nodes;
        let mut node_maps: Vec<BoltMap> = Vec::with_capacity(batch_size);
        let mut edge_pairs: Vec<(u64, u64)> = Vec::with_capacity(batch_size);

        let mut total_processed: usize = 0;
        let mut batch_count: usize = 0;

        async fn flush_nodes(
            client: &Neo4jClient,
            node_maps: &mut Vec<BoltMap>,
            histogram: &mut Histogram,
            batch_count: &mut usize,
        ) -> BenchmarkResult<()> {
            if node_maps.is_empty() {
                return Ok(());
            }
            *batch_count += 1;

            // Use parameterized query instead of string concatenation
            let q = "UNWIND $batch AS row CREATE (u:User) SET u = row";

            // Convert Vec<BoltMap> to Vec<BoltType> for BoltList
            let bolt_types: Vec<BoltType> =
                node_maps.iter().map(|m| BoltType::Map(m.clone())).collect();
            let batch_list = BoltList::from(bolt_types);

            let start = Instant::now();
            client
                .graph
                .run(query(q).param("batch", BoltType::List(batch_list)))
                .await
                .map_err(Neo4rsError)?;
            histogram.increment(start.elapsed().as_micros() as u64)?;
            node_maps.clear();
            Ok(())
        }

        async fn flush_edges(
            client: &Neo4jClient,
            edge_pairs: &mut Vec<(u64, u64)>,
            histogram: &mut Histogram,
            batch_count: &mut usize,
        ) -> BenchmarkResult<()> {
            if edge_pairs.is_empty() {
                return Ok(());
            }
            *batch_count += 1;

            // Convert edge pairs to BoltMap list for parameterized query
            let mut batch_maps = Vec::with_capacity(edge_pairs.len());
            for (src, dst) in edge_pairs.iter() {
                let mut map = BoltMap::new();
                map.put("src".into(), (*src as i64).into());
                map.put("dst".into(), (*dst as i64).into());
                map.put("capacity".into(), bench_capacity(*src, *dst).into());
                batch_maps.push(map);
            }

            // CRITICAL: Use explicit :User label in MATCH to enable index usage.
            // Without the label, Neo4j cannot use the User(id) index and will do a full scan.
            // This is the key difference that makes edge loading fast vs. extremely slow.
            // Now using parameterized query for better performance.
            let q = "UNWIND $batch AS row MATCH (n:User {id: row.src}), (m:User {id: row.dst}) CREATE (n)-[:Friend {bench_capacity: row.capacity}]->(m)";

            // Convert Vec<BoltMap> to Vec<BoltType> for BoltList
            let bolt_types: Vec<BoltType> = batch_maps.into_iter().map(BoltType::Map).collect();
            let batch_list = BoltList::from(bolt_types);

            let start = Instant::now();
            client
                .graph
                .run(query(q).param("batch", BoltType::List(batch_list)))
                .await
                .map_err(Neo4rsError)?;
            histogram.increment(start.elapsed().as_micros() as u64)?;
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

            // Switch phase when we encounter the first edge statement.
            if phase == Phase::Nodes && trimmed.starts_with("MATCH") {
                flush_nodes(self, &mut node_maps, histogram, &mut batch_count).await?;
                phase = Phase::Edges;
            }

            match phase {
                Phase::Nodes => {
                    // Parse the property map from the CREATE statement and convert to BoltMap
                    if let (Some(l), Some(r)) = (trimmed.find('{'), trimmed.rfind('}')) {
                        if r > l {
                            // Parse the JSON-like map: {id: 1, age: 20, gender: "male", completion_percentage: 75}
                            let map_str = &trimmed[l..=r];
                            if let Ok(bolt_map) = parse_property_map(map_str) {
                                node_maps.push(bolt_map);
                                total_processed += 1;
                            }
                        }
                    }
                    if node_maps.len() >= batch_size {
                        flush_nodes(self, &mut node_maps, histogram, &mut batch_count).await?;
                    }
                }
                Phase::Edges => {
                    // Extract the two ids: `...{id: X}..., ...{id: Y}...`
                    // Keep it simple/fast: scan for `id:` and parse the following integer.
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
                        flush_edges(self, &mut edge_pairs, histogram, &mut batch_count).await?;
                    }
                }
            }
        }

        // Final flush.
        flush_nodes(self, &mut node_maps, histogram, &mut batch_count).await?;
        flush_edges(self, &mut edge_pairs, histogram, &mut batch_count).await?;

        info!(
            "Pokec Users import completed: {} statements batched into {} UNWIND queries",
            total_processed, batch_count
        );

        Ok(total_processed)
    }

    /// Execute stream with batch processing (line-by-line statements).
    pub async fn execute_query_stream_batched<S>(
        &self,
        mut stream: S,
        batch_size: usize,
        histogram: &mut Histogram,
    ) -> BenchmarkResult<usize>
    where
        S: StreamExt<Item = Result<String, io::Error>> + Unpin,
    {
        info!("Processing Neo4j queries in batches of {}", batch_size);

        let mut current_batch = Vec::with_capacity(batch_size);
        let mut total_processed = 0;
        let mut batch_count = 0;
        let start_time = tokio::time::Instant::now();
        let mut last_progress_report = start_time;
        const PROGRESS_INTERVAL_SECS: u64 = 5;

        while let Some(item_result) = stream.next().await {
            match item_result {
                Ok(item) => {
                    let trimmed = item.trim();
                    if !trimmed.is_empty() && trimmed != ";" && !trimmed.starts_with("//") {
                        current_batch.push(item);
                        total_processed += 1;

                        if current_batch.len() >= batch_size {
                            batch_count += 1;
                            let batch_start = tokio::time::Instant::now();

                            info!(
                                "Processing batch {} with {} items (total processed: {})",
                                batch_count,
                                current_batch.len(),
                                total_processed
                            );

                            self.execute_batch(&current_batch, histogram).await?;
                            current_batch = Vec::with_capacity(batch_size);

                            let batch_duration = batch_start.elapsed();
                            trace!("Batch {} completed in {:?}", batch_count, batch_duration);

                            // Report progress every 5 seconds
                            let now = tokio::time::Instant::now();
                            if now.duration_since(last_progress_report).as_secs()
                                >= PROGRESS_INTERVAL_SECS
                            {
                                let elapsed = now.duration_since(start_time);
                                let rate = total_processed as f64 / elapsed.as_secs_f64();
                                info!("Progress: {} items processed in {:?} ({:.2} items/sec, {} batches completed)", 
                                      crate::utils::format_number(total_processed as u64), elapsed, rate, batch_count);
                                last_progress_report = now;
                            }
                        }
                    }
                }
                Err(e) => {
                    error!("Error processing stream item: {:?}", e);
                }
            }
        }

        // Process remaining items if any
        if !current_batch.is_empty() {
            batch_count += 1;
            info!(
                "Processing final batch {} with {} items",
                batch_count,
                current_batch.len()
            );
            self.execute_batch(&current_batch, histogram).await?;
        }

        let total_duration = start_time.elapsed();
        let final_rate = total_processed as f64 / total_duration.as_secs_f64();
        info!(
            "Completed processing {} items in {} batches over {:?} (avg {:.2} items/sec)",
            crate::utils::format_number(total_processed as u64),
            batch_count,
            total_duration,
            final_rate
        );

        Ok(total_processed)
    }
}

#[cfg(test)]
mod timeout_tests {
    use super::*;

    #[test]
    fn query_outcomes_increment_attempts_and_only_the_correct_failure_counter() {
        for (name, outcome, expected_error, expected_timeout) in [
            ("test-count-success", Ok(()), 0, 0),
            (
                "test-count-stream-error",
                Err(OtherError("stream failed".into())),
                1,
                0,
            ),
            (
                "test-count-timeout",
                Err(OtherError("Timeout".into())),
                0,
                1,
            ),
        ] {
            let counter = |status| {
                OPERATION_COUNTER
                    .with_label_values(&["neo4j", "test-outcomes", status, name, "", ""])
                    .get()
            };
            let attempts_before = counter("");
            let errors_before = counter("error");
            let timeouts_before = counter("timeout");
            let result = record_query_result("test-outcomes", name, outcome);
            assert_eq!(counter("") - attempts_before, 1.0);
            assert_eq!(counter("error") - errors_before, expected_error as f64);
            assert_eq!(
                counter("timeout") - timeouts_before,
                expected_timeout as f64
            );
            assert_eq!(result.is_ok(), expected_error + expected_timeout == 0);
            if expected_timeout == 1 {
                assert!(matches!(result, Err(OtherError(message)) if message == "Timeout"));
            }
        }
    }

    #[test]
    fn query_timeout_configuration_is_positive_and_defaults_to_sixty_seconds() {
        assert_eq!(parse_query_timeout(None).unwrap(), Duration::from_secs(60));
        assert_eq!(
            parse_query_timeout(Some("20000")).unwrap(),
            Duration::from_secs(20)
        );
        for invalid in ["0", "-1", "", "invalid", "1.5", "18446744073709551616"] {
            assert!(parse_query_timeout(Some(invalid)).is_err());
        }
    }

    #[tokio::test]
    async fn successful_stream_is_fully_consumed() {
        let count = std::sync::atomic::AtomicUsize::new(0);
        let stream = futures::stream::iter([Ok(1), Ok(2), Ok(3)]).inspect(|_| {
            count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        });
        execute_and_drain(Duration::from_secs(1), async { Ok(stream) })
            .await
            .unwrap();
        assert_eq!(count.load(std::sync::atomic::Ordering::Relaxed), 3);
    }

    #[tokio::test]
    async fn stream_errors_after_a_row_are_not_swallowed() {
        let stream = futures::stream::iter([Ok(1), Err(OtherError("stream failed".into()))]);
        let error = execute_and_drain(Duration::from_secs(1), async { Ok(stream) })
            .await
            .unwrap_err();
        assert!(matches!(error, OtherError(message) if message == "stream failed"));
    }

    #[tokio::test]
    async fn timeout_covers_pending_result_rows_after_successful_execution() {
        let stream = futures::stream::iter([Ok(1)]).chain(futures::stream::pending());
        let error = execute_and_drain(Duration::from_millis(10), async { Ok(stream) })
            .await
            .unwrap_err();
        assert!(matches!(error, OtherError(message) if message == "Timeout"));
    }

    #[tokio::test]
    async fn timeout_covers_query_execution_before_stream_creation() {
        let error = execute_and_drain(Duration::from_millis(10), async {
            std::future::pending::<()>().await;
            Ok(futures::stream::empty::<BenchmarkResult<u8>>())
        })
        .await
        .unwrap_err();
        assert!(matches!(error, OtherError(message) if message == "Timeout"));
    }

    #[tokio::test]
    async fn execution_errors_are_preserved() {
        let error = execute_and_drain(Duration::from_secs(1), async {
            Err::<futures::stream::Empty<BenchmarkResult<u8>>, _>(OtherError(
                "execute failed".into(),
            ))
        })
        .await
        .unwrap_err();
        assert!(matches!(error, OtherError(message) if message == "execute failed"));
    }

    #[tokio::test]
    async fn unavailable_optional_collection_does_not_block_finalization() {
        let error = run_with_timeout(
            Duration::from_millis(10),
            std::future::pending::<BenchmarkResult<()>>(),
        )
        .await
        .unwrap_err();
        assert!(matches!(error, OtherError(message) if message == "Timeout"));
    }
}

#[cfg(test)]
mod jmx_memory_usage_tests {
    use super::*;
    use neo4rs::BoltNull;

    #[test]
    fn publishes_components_without_substituting_total_ram_and_preserves_failed_readings() {
        let total_ram_before = crate::NEO4J_MEM_USAGE_GAUGE.get();
        record_jvm_memory(Ok((123, 456)));
        assert_eq!(crate::NEO4J_JVM_HEAP_USED_BYTES.get(), 123);
        assert_eq!(crate::NEO4J_JVM_NONHEAP_USED_BYTES.get(), 456);
        record_jvm_memory(Err(OtherError("Timeout".into())));
        assert_eq!(crate::NEO4J_JVM_HEAP_USED_BYTES.get(), 123);
        assert_eq!(crate::NEO4J_JVM_NONHEAP_USED_BYTES.get(), 456);
        record_jvm_memory(Ok((0, u64::MAX)));
        assert_eq!(crate::NEO4J_JVM_HEAP_USED_BYTES.get(), 0);
        assert_eq!(crate::NEO4J_JVM_NONHEAP_USED_BYTES.get(), i64::MAX);
        assert_eq!(crate::NEO4J_MEM_USAGE_GAUGE.get(), total_ram_before);
    }

    #[test]
    fn store_readings_preserve_fallback_and_track_collection_failures() {
        let failures = crate::NEO4J_STORE_SIZE_COLLECT_FAILURES_TOTAL.get();
        record_store_size(Ok(789));
        assert_eq!(crate::NEO4J_STORE_SIZE_BYTES.get(), 789);
        record_store_size(Ok(0));
        assert_eq!(crate::NEO4J_STORE_SIZE_BYTES.get(), 789);
        record_store_size(Err(OtherError("restricted".into())));
        assert_eq!(crate::NEO4J_STORE_SIZE_BYTES.get(), 789);
        assert_eq!(
            crate::NEO4J_STORE_SIZE_COLLECT_FAILURES_TOTAL.get(),
            failures + 1
        );
        record_store_size(Ok(u64::MAX));
        assert_eq!(crate::NEO4J_STORE_SIZE_BYTES.get(), i64::MAX);
    }

    fn map_from(pairs: &[(&str, BoltType)]) -> BoltMap {
        let mut map = BoltMap::new();
        for (k, v) in pairs {
            map.put((*k).into(), v.clone());
        }
        map
    }

    fn int(v: i64) -> BoltType {
        v.into()
    }

    /// Observed Neo4j 2026.11.0 shape:
    /// HeapMemoryUsage={description:'HeapMemoryUsage',
    ///   value:{description:'java.lang.management.MemoryUsage',
    ///          properties:{init,committed,used,max}}}
    fn nested_memory_usage(used: i64) -> BoltType {
        let properties = map_from(&[
            ("init", int(2_147_483_648)),
            ("committed", int(2_147_483_648)),
            ("used", int(used)),
            ("max", int(2_147_483_648)),
        ]);
        BoltType::Map(map_from(&[
            ("description", "java.lang.management.MemoryUsage".into()),
            ("properties", BoltType::Map(properties)),
        ]))
    }

    fn legacy_direct_memory_usage(used: i64) -> BoltType {
        BoltType::Map(map_from(&[
            ("init", int(1_073_741_824)),
            ("committed", int(1_073_741_824)),
            ("used", int(used)),
            ("max", int(1_073_741_824)),
        ]))
    }

    #[test]
    fn parses_nested_properties_used_neo4j_2026_11() {
        let value = nested_memory_usage(180_070_176);
        let used = jmx_memory_usage_used_bytes(&value, "HeapMemoryUsage").unwrap();
        assert_eq!(used, 180_070_176);
    }

    #[test]
    fn parses_legacy_direct_value_used() {
        let value = legacy_direct_memory_usage(42_000_000);
        let used = jmx_memory_usage_used_bytes(&value, "NonHeapMemoryUsage").unwrap();
        assert_eq!(used, 42_000_000);
    }

    #[test]
    fn preserves_zero_as_valid() {
        let nested = nested_memory_usage(0);
        assert_eq!(
            jmx_memory_usage_used_bytes(&nested, "HeapMemoryUsage").unwrap(),
            0
        );
        let legacy = legacy_direct_memory_usage(0);
        assert_eq!(
            jmx_memory_usage_used_bytes(&legacy, "HeapMemoryUsage").unwrap(),
            0
        );
    }

    #[test]
    fn prefers_properties_used_when_both_present() {
        let properties = map_from(&[("used", int(111))]);
        let value = BoltType::Map(map_from(&[
            ("used", int(999)),
            ("properties", BoltType::Map(properties)),
        ]));
        assert_eq!(
            jmx_memory_usage_used_bytes(&value, "HeapMemoryUsage").unwrap(),
            111
        );
    }

    #[test]
    fn rejects_null_used() {
        let properties = map_from(&[("used", BoltType::Null(BoltNull))]);
        let value = BoltType::Map(map_from(&[("properties", BoltType::Map(properties))]));
        let err = jmx_memory_usage_used_bytes(&value, "HeapMemoryUsage").unwrap_err();
        assert!(err.to_string().contains("null"), "{err}");
    }

    #[test]
    fn rejects_missing_used() {
        let properties = map_from(&[("init", int(1))]);
        let nested = BoltType::Map(map_from(&[("properties", BoltType::Map(properties))]));
        assert!(jmx_memory_usage_used_bytes(&nested, "HeapMemoryUsage").is_err());

        let legacy = BoltType::Map(map_from(&[("init", int(1))]));
        assert!(jmx_memory_usage_used_bytes(&legacy, "HeapMemoryUsage").is_err());
    }

    #[test]
    fn rejects_negative_used() {
        let err =
            jmx_memory_usage_used_bytes(&nested_memory_usage(-1), "HeapMemoryUsage").unwrap_err();
        assert!(err.to_string().contains("negative"), "{err}");
    }

    #[test]
    fn rejects_wrong_types() {
        let string_used = BoltType::Map(map_from(&[("used", "not-a-number".into())]));
        assert!(jmx_memory_usage_used_bytes(&string_used, "HeapMemoryUsage").is_err());

        let not_a_map = int(123);
        assert!(jmx_memory_usage_used_bytes(&not_a_map, "HeapMemoryUsage").is_err());

        let null_props = BoltType::Map(map_from(&[("properties", BoltType::Null(BoltNull))]));
        assert!(jmx_memory_usage_used_bytes(&null_props, "HeapMemoryUsage").is_err());
        let non_map_props = BoltType::Map(map_from(&[("properties", int(1))]));
        assert!(jmx_memory_usage_used_bytes(&non_map_props, "HeapMemoryUsage").is_err());
    }

    #[test]
    fn non_negative_bytes_helpers() {
        assert_eq!(jmx_non_negative_bytes(&int(0), "x").unwrap(), 0);
        assert_eq!(jmx_non_negative_bytes(&int(7), "x").unwrap(), 7);
        assert!(jmx_non_negative_bytes(&int(-3), "x").is_err());
        assert!(jmx_non_negative_bytes(&BoltType::Null(BoltNull), "x").is_err());
        assert!(jmx_non_negative_bytes(&"bad".into(), "x").is_err());
    }
}
