use crate::{FALKOR_TELEMETRY_EXEC_US, FALKOR_TELEMETRY_REPORT_US, FALKOR_TELEMETRY_WAIT_US};
use redis::aio::MultiplexedConnection;
use redis::Value;
use std::collections::HashMap;
use std::time::Duration;
use tokio::task::JoinHandle;
use tracing::info;

/// Telemetry fields we care about (FalkorDB stream durations are milliseconds).
#[derive(Debug)]
struct TelemetryEntry {
    query: String,
    wait_ms: f64,
    exec_ms: f64,
    report_ms: f64,
}

/// Running sums in microseconds, per query name.
#[derive(Default)]
struct TelemetryAggregate {
    count: u64,
    wait_us: f64,
    exec_us: f64,
    report_us: f64,
}

impl TelemetryAggregate {
    fn record(
        &mut self,
        entry: &TelemetryEntry,
    ) {
        self.count += 1;
        // Convert server milliseconds to the existing *_us metric contract.
        self.wait_us += entry.wait_ms * 1_000.0;
        self.exec_us += entry.exec_ms * 1_000.0;
        self.report_us += entry.report_ms * 1_000.0;
    }

    fn export(
        &self,
        query: &str,
    ) {
        if self.count == 0 {
            return;
        }
        let count = self.count as f64;
        let avg_wait = (self.wait_us / count).round().max(0.0) as i64;
        let avg_exec = (self.exec_us / count).round().max(0.0) as i64;
        let avg_report = (self.report_us / count).round().max(0.0) as i64;

        FALKOR_TELEMETRY_WAIT_US
            .with_label_values(&[query])
            .set(avg_wait);
        FALKOR_TELEMETRY_EXEC_US
            .with_label_values(&[query])
            .set(avg_exec);
        FALKOR_TELEMETRY_REPORT_US
            .with_label_values(&[query])
            .set(avg_report);
    }
}

/// Normalise a Cypher query so it can be matched across minor formatting
/// differences. This keeps the actual text (including parameters), but
/// collapses whitespace.
fn normalize_query(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn value_to_string(v: &Value) -> Option<String> {
    match v {
        Value::BulkString(bytes) => String::from_utf8(bytes.clone()).ok(),
        Value::SimpleString(s) => Some(s.clone()),
        Value::Int(i) => Some(i.to_string()),
        Value::Double(f) => Some(f.to_string()),
        _ => None,
    }
}

/// Parse a single Redis stream record (array of key/value bulk strings).
fn parse_telemetry_entry(fields_val: &Value) -> Option<TelemetryEntry> {
    let Value::Array(flat) = fields_val else {
        return None;
    };
    if flat.len() % 2 != 0 {
        return None;
    }

    let mut m: HashMap<String, String> = HashMap::new();
    let mut iter = flat.iter();
    while let (Some(kv), Some(vv)) = (iter.next(), iter.next()) {
        if let (Some(k), Some(v)) = (value_to_string(kv), value_to_string(vv)) {
            m.insert(k, v);
        }
    }

    let query = m.get("Query")?.clone();
    let wait_ms = m
        .get("Wait duration")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.0);
    let exec_ms = m
        .get("Execution duration")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.0);
    let report_ms = m
        .get("Report duration")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.0);

    Some(TelemetryEntry {
        query,
        wait_ms,
        exec_ms,
        report_ms,
    })
}

async fn xread_block(
    conn: &mut MultiplexedConnection,
    stream_key: &str,
    last_id: &str,
) -> redis::RedisResult<Value> {
    redis::cmd("XREAD")
        .arg("BLOCK")
        .arg(1000_i64)
        .arg("STREAMS")
        .arg(stream_key)
        .arg(last_id)
        .query_async(conn)
        .await
}

fn is_expected_block_timeout(e: &redis::RedisError) -> bool {
    // With XREAD BLOCK, some Redis client stacks may surface a transport-level
    // timeout instead of returning an empty stream result when no new entries
    // arrive within the block window. Treat this as an expected idle poll.
    e.is_timeout()
        || (matches!(e.kind(), redis::ErrorKind::Io)
            && e.to_string().to_ascii_lowercase().contains("timed out"))
}

/// Start a background task that reads FalkorDB telemetry and exports
/// per-query-type average wait/exec/report durations in microseconds to Prometheus.
///
/// `redis_url` is e.g. "redis://127.0.0.1:6379".
/// `query_map` maps a normalised Cypher query string to the benchmark
/// query name (q_name). This should be built from all PreparedQuery
/// instances used in the run so that both read and write queries are
/// covered.
pub fn spawn_falkor_telemetry_collector(
    redis_url: String,
    query_map: HashMap<String, String>,
) -> JoinHandle<()> {
    spawn_graph_telemetry_collector(redis_url, "falkor".into(), query_map)
}

/// Graph-aware collector; the legacy entry point retains its original default graph.
pub fn spawn_graph_telemetry_collector(
    redis_url: String,
    graph_name: String,
    query_map: HashMap<String, String>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let client = match redis::Client::open(redis_url.as_str()) {
            Ok(c) => c,
            Err(e) => {
                info!("Failed to create redis client for telemetry: {:?}", e);
                return;
            }
        };

        let mut conn = match client.get_multiplexed_async_connection().await {
            Ok(c) => c,
            Err(e) => {
                info!("Failed to connect to redis for telemetry: {:?}", e);
                return;
            }
        };

        let mut agg: HashMap<String, TelemetryAggregate> = HashMap::new();
        let mut last_id = String::from("$");
        let stream_key = format!("telemetry{{{graph_name}}}");
        let flush_interval = Duration::from_secs(5);
        let mut last_flush = tokio::time::Instant::now();

        loop {
            let res = xread_block(&mut conn, &stream_key, &last_id).await;
            match res {
                Ok(Value::Array(streams)) if !streams.is_empty() => {
                    for stream in streams {
                        // Each stream is: [ key, [ [id, [field, value, ...]], ... ] ]
                        let Value::Array(stream_parts) = stream else {
                            continue;
                        };
                        if stream_parts.len() != 2 {
                            continue;
                        }
                        let entries_val = &stream_parts[1];
                        let Value::Array(entries) = entries_val else {
                            continue;
                        };

                        for entry in entries {
                            let Value::Array(entry_parts) = entry else {
                                continue;
                            };
                            if entry_parts.len() != 2 {
                                continue;
                            }
                            let id_val = &entry_parts[0];
                            let fields_val = &entry_parts[1];

                            if let Some(id_str) = value_to_string(id_val) {
                                last_id = id_str;
                            }

                            if let Some(entry) = parse_telemetry_entry(fields_val) {
                                let norm = normalize_query(&entry.query);
                                let q_name = query_map
                                    .get(&norm)
                                    .cloned()
                                    .unwrap_or_else(|| norm.clone());

                                agg.entry(q_name).or_default().record(&entry);
                            }
                        }
                    }
                }
                Ok(_) => {
                    // No entries; fall through to flush check.
                }
                Err(e) if is_expected_block_timeout(&e) => {
                    // Expected idle timeout for BLOCK reads; do not log as an error.
                }
                Err(e) => {
                    info!("Error reading Falkor telemetry stream: {:?}", e);
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }

            // Periodically flush averages into Prometheus.
            if last_flush.elapsed() >= flush_interval {
                for (q_name, a) in &agg {
                    a.export(q_name);
                }
                last_flush = tokio::time::Instant::now();
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(pairs: &[(&str, &str)]) -> Value {
        Value::Array(
            pairs
                .iter()
                .flat_map(|(key, value)| {
                    [
                        Value::BulkString(key.as_bytes().to_vec()),
                        Value::BulkString(value.as_bytes().to_vec()),
                    ]
                })
                .collect(),
        )
    }

    fn exported_us(query: &str) -> [i64; 3] {
        [
            FALKOR_TELEMETRY_WAIT_US.with_label_values(&[query]).get(),
            FALKOR_TELEMETRY_EXEC_US.with_label_values(&[query]).get(),
            FALKOR_TELEMETRY_REPORT_US.with_label_values(&[query]).get(),
        ]
    }

    #[test]
    fn telemetry_stream_milliseconds_export_as_microseconds() {
        // Values captured from a real server telemetry record.
        let entry = parse_telemetry_entry(&fields(&[
            ("Query", "RETURN 1"),
            ("Wait duration", "0.003833"),
            ("Execution duration", "340.715208"),
            ("Report duration", "0.108417"),
        ]))
        .unwrap();
        assert_eq!(entry.query, "RETURN 1");
        assert_eq!(entry.exec_ms, 340.715208);

        let mut aggregate = TelemetryAggregate::default();
        aggregate.record(&entry);
        aggregate.export("telemetry_units_real_record");
        assert_eq!(
            exported_us("telemetry_units_real_record"),
            [4, 340_715, 108]
        );
    }

    #[test]
    fn telemetry_averages_samples_and_rounds_only_at_export() {
        let mut aggregate = TelemetryAggregate::default();
        for (wait_ms, exec_ms, report_ms) in
            [(0.0004, 2.0, 0.1), (0.0004, 4.0, 0.2), (0.0008, 6.0, 0.3)]
        {
            aggregate.record(&TelemetryEntry {
                query: "RETURN 1".to_string(),
                wait_ms,
                exec_ms,
                report_ms,
            });
        }
        aggregate.export("telemetry_units_average");
        assert_eq!(exported_us("telemetry_units_average"), [1, 4_000, 200]);
    }

    #[test]
    fn telemetry_missing_or_malformed_durations_keep_zero_fallback() {
        let entry = parse_telemetry_entry(&fields(&[
            ("Query", "RETURN 1"),
            ("Execution duration", "not a duration"),
        ]))
        .unwrap();
        let mut aggregate = TelemetryAggregate::default();
        aggregate.record(&entry);
        aggregate.export("telemetry_units_missing");
        assert_eq!(exported_us("telemetry_units_missing"), [0, 0, 0]);
    }

    #[test]
    fn telemetry_empty_aggregate_does_not_overwrite_metrics() {
        let query = "telemetry_units_empty";
        FALKOR_TELEMETRY_WAIT_US.with_label_values(&[query]).set(1);
        FALKOR_TELEMETRY_EXEC_US.with_label_values(&[query]).set(2);
        FALKOR_TELEMETRY_REPORT_US
            .with_label_values(&[query])
            .set(3);
        TelemetryAggregate::default().export(query);
        assert_eq!(exported_us(query), [1, 2, 3]);
    }

    #[test]
    fn telemetry_negative_durations_remain_clamped_to_zero() {
        let mut aggregate = TelemetryAggregate::default();
        aggregate.record(&TelemetryEntry {
            query: "RETURN 1".to_string(),
            wait_ms: -1.0,
            exec_ms: -2.0,
            report_ms: -3.0,
        });
        aggregate.export("telemetry_units_negative");
        assert_eq!(exported_us("telemetry_units_negative"), [0, 0, 0]);
    }

    #[test]
    fn telemetry_rejects_invalid_records_without_a_query() {
        for value in [
            Value::Nil,
            Value::Array(vec![Value::Int(1)]),
            fields(&[("Execution duration", "1.0")]),
        ] {
            assert!(parse_telemetry_entry(&value).is_none());
        }
    }

    #[test]
    fn telemetry_accepts_supported_redis_scalar_encodings() {
        let entry = parse_telemetry_entry(&Value::Array(vec![
            Value::SimpleString("Query".to_string()),
            Value::SimpleString("RETURN 1".to_string()),
            Value::SimpleString("Wait duration".to_string()),
            Value::Int(2),
            Value::SimpleString("Execution duration".to_string()),
            Value::Double(3.5),
            Value::SimpleString("Report duration".to_string()),
            Value::BulkString(b"0.25".to_vec()),
        ]))
        .unwrap();
        let mut aggregate = TelemetryAggregate::default();
        aggregate.record(&entry);
        aggregate.export("telemetry_units_redis_scalars");
        assert_eq!(
            exported_us("telemetry_units_redis_scalars"),
            [2_000, 3_500, 250]
        );
    }
}
