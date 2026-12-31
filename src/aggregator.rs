use benchmark::error::BenchmarkError::OtherError;
use benchmark::error::BenchmarkResult;
use benchmark::memory_metrics::{MemoryMeasurement, MemorySource, SAMPLE_INTERVAL_MS};
use benchmark::scenario::{Name, Size, Spec, Vendor};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Deserialize, Clone)]
#[allow(dead_code)]
struct RunResultsMeta {
    vendor: String,
    dataset: String,
    queries_file: String,
    queries_count: usize,
    parallel: usize,
    mps: usize,
    simulate_ms: Option<usize>,
    endpoint: Option<String>,
    started_at_epoch_secs: u64,
    finished_at_epoch_secs: u64,
    elapsed_ms: u128,
    engine_version: Option<String>,
}

type MetricLabels = BTreeMap<String, String>;
type MetricSample = (MetricLabels, f64);
type MetricSamplesByName = BTreeMap<String, Vec<MetricSample>>;

#[derive(Debug, Serialize)]
struct UiLatency {
    p50: String,
    p95: String,
    p99: String,
}

#[derive(Debug, Serialize)]
struct UiLatencyHistogram {
    // Bucket upper bounds (in milliseconds) and cumulative counts.
    #[serde(rename = "buckets-ms")]
    buckets_ms: Vec<u64>,
    #[serde(rename = "cumulative-counts")]
    cumulative_counts: Vec<u64>,
    count: u64,
}

#[derive(Debug, Serialize)]
struct UiOpsBreakdown {
    #[serde(rename = "by-query")]
    by_query: BTreeMap<String, u64>,
    #[serde(rename = "by-spawn")]
    by_spawn: BTreeMap<String, u64>,
}

#[derive(Debug, Serialize)]
struct UiSpawnStats {
    min: u64,
    max: u64,
    #[serde(rename = "p50")]
    p50: u64,
    #[serde(rename = "p95")]
    p95: u64,
    #[serde(rename = "max-min-ratio")]
    max_min_ratio: f64,
    // Coefficient of variation (stddev / mean) for per-spawn totals.
    cv: f64,
}

#[derive(Debug, Serialize)]
struct UiTelemetryBreakdown {
    #[serde(rename = "wait-ms")]
    wait_ms: f64,
    #[serde(rename = "exec-ms")]
    exec_ms: f64,
    #[serde(rename = "report-ms")]
    report_ms: f64,
}

#[derive(Debug, Serialize)]
struct UiResult {
    #[serde(rename = "deadline-offset")]
    deadline_offset: String,
    #[serde(rename = "actual-messages-per-second")]
    actual_messages_per_second: f64,
    latency: UiLatency,
    #[serde(rename = "avg-latency-ms")]
    avg_latency_ms: f64,
    #[serde(rename = "latency-histogram")]
    latency_histogram: UiLatencyHistogram,
    #[serde(rename = "elapsed-ms")]
    elapsed_ms: u64,
    #[serde(rename = "cpu-usage")]
    cpu_usage: f64,
    #[serde(rename = "ram-usage")]
    ram_usage: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    memory: Option<MemoryMeasurement>,
    // Memgraph-only today: base dataset memory estimate from formula
    // StorageRAMUsage = NumberOfVertices×212B + NumberOfEdges×162B
    #[serde(rename = "base-dataset-bytes", skip_serializing_if = "Option::is_none")]
    base_dataset_bytes: Option<u64>,
    errors: u64,
    #[serde(rename = "successful-requests")]
    successful_requests: u64,
    #[serde(rename = "operations")]
    operations: UiOpsBreakdown,
    #[serde(rename = "spawn-stats")]
    spawn_stats: UiSpawnStats,
    // "single"-workload style latency percentiles (P10..P99) per query type.
    #[serde(
        rename = "histogram_for_type",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    histogram_for_type: BTreeMap<String, Vec<f64>>,
    #[serde(
        rename = "histogram_for_type_by_size",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    histogram_for_type_by_size: BTreeMap<String, BTreeMap<String, Vec<f64>>>,
    #[serde(
        rename = "telemetry_for_type",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    telemetry_for_type: BTreeMap<String, UiTelemetryBreakdown>,
    #[serde(
        rename = "timeout_rate_for_type",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    timeout_rate_for_type: BTreeMap<String, f64>,
    #[serde(
        rename = "failure_rate_for_type",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    failure_rate_for_type: BTreeMap<String, f64>,
    #[serde(
        rename = "global-timeout-rate-pct",
        skip_serializing_if = "Option::is_none"
    )]
    global_timeout_rate_pct: Option<f64>,
    #[serde(
        rename = "global-failure-rate-pct",
        skip_serializing_if = "Option::is_none"
    )]
    global_failure_rate_pct: Option<f64>,
}

#[derive(Debug, Serialize)]
struct UiRun {
    vendor: String,
    #[serde(rename = "engine-version", skip_serializing_if = "Option::is_none")]
    engine_version: Option<String>,
    #[serde(rename = "read-write-ratio")]
    read_write_ratio: f64,
    clients: u64,
    platform: String,
    #[serde(rename = "target-messages-per-second")]
    target_messages_per_second: u64,
    edges: u64,
    relationships: u64,
    #[serde(rename = "started-at-epoch-secs")]
    started_at_epoch_secs: u64,
    result: UiResult,
}

#[derive(Debug, Serialize)]
struct UiSummary {
    runs: Vec<UiRun>,
    // NOTE: The UI code currently uses a misspelled key: "unrealstic".
    #[serde(skip_serializing_if = "Vec::is_empty")]
    unrealstic: Vec<serde_json::Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    platforms: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, Copy)]
enum HistogramKind {
    Success,
    Error,
}

#[derive(Debug)]
struct HistogramData {
    // cumulative counts per le bucket
    buckets: Vec<(f64, f64)>,
    count: f64,
    sum: f64,
}

pub fn aggregate_results(
    results_dir: &str,
    out_dir: &str,
) -> BenchmarkResult<()> {
    let results_dir = PathBuf::from(results_dir);
    if !results_dir.exists() {
        return Err(OtherError(format!(
            "results-dir does not exist: {}",
            results_dir.display()
        )));
    }

    let out_dir = PathBuf::from(out_dir);
    fs::create_dir_all(&out_dir).map_err(|e| {
        OtherError(format!(
            "Failed creating out-dir {}: {}",
            out_dir.display(),
            e
        ))
    })?;

    // Load every known vendor that has artifacts under results-dir.
    // Pairwise vs Falkor is preserved for existing UI pages; multi-engine
    // comparison (up to 5) is written for the all-engines dashboard.
    let mut present: Vec<VendorArtifacts> = Vec::new();
    for vendor in [
        Vendor::Falkor,
        Vendor::Neo4j,
        Vendor::Memgraph,
        Vendor::Postgres,
        Vendor::Mongo,
        Vendor::TigerGraph,
    ] {
        if let Ok(v) = load_vendor(&results_dir, vendor) {
            present.push(v);
        }
    }

    if present.is_empty() {
        return Err(OtherError(format!(
            "No vendor result folders found under {}",
            results_dir.display()
        )));
    }

    let falkor = present.iter().find(|v| matches!(v.vendor, Vendor::Falkor)).cloned();

    // Pairwise pages (legacy UI routes)
    if let Some(ref falkor) = falkor {
        for other in present.iter().filter(|v| !matches!(v.vendor, Vendor::Falkor)) {
            let summary = make_summary(&[falkor.clone(), other.clone()])?;
            let out_name = match other.vendor {
                Vendor::Neo4j => "neo4j_vs_falkordb.json",
                Vendor::Memgraph => "memgraph_vs_falkordb.json",
                Vendor::Postgres => "postgres_vs_falkordb.json",
                Vendor::Mongo => "mongo_vs_falkordb.json",
                Vendor::TigerGraph => "tigergraph_vs_falkordb.json",
                Vendor::Falkor => continue,
            };
            write_summary(&out_dir.join(out_name), &summary)?;
        }
    }

    // Multi-engine comparison (all present vendors, capped at 5).
    let multi: Vec<VendorArtifacts> = present.into_iter().take(MAX_MULTI_ENGINE_RUNS).collect();
    if multi.len() >= 2 {
        let summary = make_summary(&multi)?;
        write_summary(&out_dir.join("multi_engine_compare.json"), &summary)?;
    }

    Ok(())
}

/// Maximum number of engine/run series shown side-by-side in multi-engine dashboards.
const MAX_MULTI_ENGINE_RUNS: usize = 5;

#[derive(Debug, Clone)]
struct VendorArtifacts {
    vendor: Vendor,
    meta: RunResultsMeta,
    metrics_text: String,
}

fn load_vendor(
    results_dir: &Path,
    vendor: Vendor,
) -> BenchmarkResult<VendorArtifacts> {
    let vendor_dir = results_dir.join(vendor.to_string());
    let meta_path = vendor_dir.join("meta.json");
    let metrics_path = vendor_dir.join("metrics.prom");

    if !meta_path.exists() {
        return Err(OtherError(format!(
            "Missing meta.json for vendor {} at {}",
            vendor,
            meta_path.display()
        )));
    }
    if !metrics_path.exists() {
        return Err(OtherError(format!(
            "Missing metrics.prom for vendor {} at {}",
            vendor,
            metrics_path.display()
        )));
    }

    let meta_raw = fs::read_to_string(&meta_path)
        .map_err(|e| OtherError(format!("Failed reading {}: {}", meta_path.display(), e)))?;
    let meta: RunResultsMeta = serde_json::from_str(&meta_raw)
        .map_err(|e| OtherError(format!("Failed parsing {}: {}", meta_path.display(), e)))?;

    let metrics_text = fs::read_to_string(&metrics_path)
        .map_err(|e| OtherError(format!("Failed reading {}: {}", metrics_path.display(), e)))?;

    Ok(VendorArtifacts {
        vendor,
        meta,
        metrics_text,
    })
}

fn write_summary(
    path: &Path,
    summary: &UiSummary,
) -> BenchmarkResult<()> {
    let json = serde_json::to_string_pretty(summary)
        .map_err(|e| OtherError(format!("Failed serializing summary: {}", e)))?;
    fs::write(path, &json)
        .map_err(|e| OtherError(format!("Failed writing {}: {}", path.display(), e)))?;

    // Create timestamped copy of this run and record it in summaries/manifest.json
    if let (Some(parent), Some(file_name_os)) = (path.parent(), path.file_name()) {
        if let Some(file_name_str) = file_name_os.to_str() {
            if file_name_str.ends_with(".json") && file_name_str != "manifest.json" {
                let base_name = file_name_str.trim_end_matches(".json");
                let timestamp = summary
                    .runs
                    .first()
                    .map(|r| r.started_at_epoch_secs)
                    .unwrap_or_else(|| {
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs())
                            .unwrap_or(0)
                    });

                if timestamp > 0 {
                    let hist_file_name = format!("{}_{}.json", base_name, timestamp);
                    let hist_path = parent.join(&hist_file_name);
                    fs::write(&hist_path, &json).map_err(|e| {
                        OtherError(format!(
                            "Failed writing historical copy {}: {}",
                            hist_path.display(),
                            e
                        ))
                    })?;

                    let manifest_path = parent.join("manifest.json");
                    let mut manifest_val = if manifest_path.exists() {
                        let manifest_raw =
                            fs::read_to_string(&manifest_path).unwrap_or_else(|_| "{}".to_string());
                        serde_json::from_str::<serde_json::Value>(&manifest_raw)
                            .unwrap_or_else(|_| serde_json::json!({}))
                    } else {
                        serde_json::json!({})
                    };

                    if !manifest_val.is_object() {
                        manifest_val = serde_json::json!({});
                    }

                    let manifest_obj = manifest_val.as_object_mut().unwrap();
                    let page_runs_arr = manifest_obj
                        .entry(file_name_str.to_string())
                        .or_insert_with(|| serde_json::Value::Array(vec![]));

                    if let Some(arr) = page_runs_arr.as_array_mut() {
                        let already_exists = arr.iter().any(|item| {
                            item.get("timestamp")
                                .and_then(|t| t.as_u64())
                                .map(|t| t == timestamp)
                                .unwrap_or(false)
                        });

                        if !already_exists {
                            let new_entry = serde_json::json!({
                                "filename": hist_file_name,
                                "timestamp": timestamp
                            });
                            arr.push(new_entry);
                        }

                        arr.sort_by(|a, b| {
                            let t_a = a.get("timestamp").and_then(|t| t.as_u64()).unwrap_or(0);
                            let t_b = b.get("timestamp").and_then(|t| t.as_u64()).unwrap_or(0);
                            t_b.cmp(&t_a)
                        });
                    }

                    let manifest_json = serde_json::to_string_pretty(&manifest_val)
                        .map_err(|e| OtherError(format!("Failed serializing manifest: {}", e)))?;
                    fs::write(&manifest_path, manifest_json).map_err(|e| {
                        OtherError(format!(
                            "Failed writing manifest {}: {}",
                            manifest_path.display(),
                            e
                        ))
                    })?;
                }
            }
        }
    }

    Ok(())
}

fn make_summary(vendors: &[VendorArtifacts]) -> BenchmarkResult<UiSummary> {
    let mut runs = Vec::new();

    for v in vendors {
        runs.push(build_ui_run(v)?);
    }

    Ok(UiSummary {
        runs,
        unrealstic: vec![],
        platforms: vec![],
    })
}

#[derive(Debug, Clone)]
struct CustomRunArtifacts {
    vendor: Vendor,
    ui_vendor: String,
    ui_platform: String,
    meta: RunResultsMeta,
    metrics_text: String,
}

/// Aggregate labeled result folders into a single multi-engine UI summary JSON.
///
/// Expected layout:
///   <aws_tests_dir>/<run_name>/{meta.json,metrics.prom}
///
/// Supports up to [`MAX_MULTI_ENGINE_RUNS`] engines/runs side-by-side, including:
/// - multiple FalkorDB variants / AWS instance families
/// - heterogeneous engines (FalkorDB, Neo4j, Memgraph, Postgres)
pub fn aggregate_aws_tests(
    aws_tests_dir: &str,
    out_path: &str,
) -> BenchmarkResult<()> {
    let aws_tests_dir = PathBuf::from(aws_tests_dir);
    if !aws_tests_dir.exists() {
        return Err(OtherError(format!(
            "aws-tests-dir does not exist: {}",
            aws_tests_dir.display()
        )));
    }

    let mut candidates: Vec<CustomRunArtifacts> = Vec::new();

    let entries = fs::read_dir(&aws_tests_dir).map_err(|e| {
        OtherError(format!(
            "Failed listing aws-tests dir {}: {}",
            aws_tests_dir.display(),
            e
        ))
    })?;

    for entry in entries {
        let entry = entry.map_err(|e| OtherError(format!("Failed reading dir entry: {}", e)))?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }

        let meta_path = path.join("meta.json");
        let metrics_path = path.join("metrics.prom");
        if !meta_path.exists() || !metrics_path.exists() {
            continue;
        }

        let meta_raw = fs::read_to_string(&meta_path)
            .map_err(|e| OtherError(format!("Failed reading {}: {}", meta_path.display(), e)))?;
        let meta: RunResultsMeta = serde_json::from_str(&meta_raw)
            .map_err(|e| OtherError(format!("Failed parsing {}: {}", meta_path.display(), e)))?;

        let dir_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("run")
            .to_string();

        // Infer engine from folder name / meta so multi-engine runs can live side-by-side.
        let vendor = infer_vendor_from_name(&dir_name, &meta.vendor);

        let metrics_text = fs::read_to_string(&metrics_path)
            .map_err(|e| OtherError(format!("Failed reading {}: {}", metrics_path.display(), e)))?;

        fn normalize_instance_type(name: &str) -> Option<String> {
            // Accept already-normalized forms like "r7i.2xlarge".
            let n = name.trim();
            if n.contains('.') && n.contains("xlarge") {
                return Some(n.to_string());
            }

            // Common shorthand seen in this repo: r7i-2xl, r8g-2xl, etc.
            // Convert to AWS-like instance type: r7i.2xlarge
            let lower = n.to_lowercase();
            let parts: Vec<&str> = lower
                .split(|c| ['-', '_', ' '].contains(&c))
                .filter(|p| !p.is_empty())
                .collect();
            if parts.is_empty() {
                return None;
            }

            // Find AWS instance family token (e.g. r7i, r8g). Some folders prefix it with "falkor-".
            let mut family: Option<&str> = None;
            for p in &parts {
                let has_digit = p.chars().any(|c| c.is_ascii_digit());
                if has_digit && p.len() >= 3 {
                    family = Some(p);
                    break;
                }
            }
            let family = family?;

            // Find size token
            let mut size: Option<&str> = None;
            for p in &parts {
                if p.contains("xlarge") || p.ends_with("xl") {
                    size = Some(p);
                    break;
                }
            }

            let size = size?;
            let size_norm = match size {
                "xl" | "1xl" | "xlarge" => "xlarge".to_string(),
                "2xl" => "2xlarge".to_string(),
                "3xl" => "3xlarge".to_string(),
                "4xl" => "4xlarge".to_string(),
                "6xl" => "6xlarge".to_string(),
                "8xl" => "8xlarge".to_string(),
                "9xl" => "9xlarge".to_string(),
                "10xl" => "10xlarge".to_string(),
                "12xl" => "12xlarge".to_string(),
                "16xl" => "16xlarge".to_string(),
                "18xl" => "18xlarge".to_string(),
                "24xl" => "24xlarge".to_string(),
                other if other.ends_with("xlarge") => other.to_string(),
                _ => return None,
            };

            Some(format!("{}.{}", family, size_norm))
        }

        // Label with the exact instance type (best-effort), and tag platform for the Hardware filter.
        let lower = dir_name.to_lowercase();
        let instance = normalize_instance_type(&dir_name).unwrap_or_else(|| dir_name.clone());

        let ui_platform = if lower.contains("falkordb1") {
            "falkordb1".to_string()
        } else if lower.contains("falkordb2") {
            "falkordb2".to_string()
        } else if lower.contains("r8g")
            || lower.contains("r7g")
            || lower.contains("r6g")
            || lower.contains("graviton")
            || lower.contains("arm")
        {
            "arm".to_string()
        } else if lower.contains("r7i")
            || lower.contains("r6i")
            || lower.contains("intel")
            || lower.contains("x86")
        {
            "intel".to_string()
        } else if lower.contains("falkordb-c")
            || lower.contains("falkordb-rs")
            || lower.contains("neo4j")
            || lower.contains("memgraph")
            || lower.contains("postgres")
            || lower.contains("mongo")
        {
            detected_platform()
        } else {
            // Fallback: use the raw directory name as the platform/hardware identifier
            dir_name.clone()
        };

        // For multi-engine compare folders (neo4j/, postgres/, ...), prefer stable UI ids.
        // For instance-family folders keep the AWS-like instance label.
        let ui_vendor = match vendor {
            Vendor::Neo4j => "neo4j".to_string(),
            Vendor::Memgraph => "memgraph".to_string(),
            Vendor::Postgres => "postgres".to_string(),
            Vendor::Mongo => "mongo".to_string(),
            Vendor::TigerGraph => "tigergraph".to_string(),
            Vendor::Falkor => {
                if lower.contains("falkordb-c") {
                    "falkordb-c".to_string()
                } else if lower.contains("falkordb-rs") || lower.contains("falkordb2") {
                    "falkordb-rs".to_string()
                } else if lower == "falkor" || lower == "falkordb" {
                    "falkordb".to_string()
                } else {
                    instance
                }
            }
        };

        candidates.push(CustomRunArtifacts {
            vendor,
            ui_vendor,
            ui_platform,
            meta,
            metrics_text,
        });
    }

    if candidates.len() < 2 {
        return Err(OtherError(format!(
            "Expected at least 2 run folders under {}, found {}",
            aws_tests_dir.display(),
            candidates.len()
        )));
    }

    // Prefer known labels when present; otherwise take remaining candidates in sorted order.
    // Cap at MAX_MULTI_ENGINE_RUNS so dashboards can compare up to 5 engines/runs.
    candidates.sort_by(|a, b| a.ui_vendor.cmp(&b.ui_vendor));

    let mut picked: Vec<CustomRunArtifacts> = Vec::new();
    for want_prefix in [
        "falkordb1",
        "falkordb2",
        "falkordb-c",
        "falkordb-rs",
        "falkordb",
        "neo4j",
        "memgraph",
        "postgres",
        "mongo",
        "r7i",
        "r8g",
        "r7g",
        "r6g",
        "r6i",
    ] {
        if picked.len() >= MAX_MULTI_ENGINE_RUNS {
            break;
        }
        if let Some(idx) = candidates.iter().position(|c| {
            let v = c.ui_vendor.to_lowercase();
            v == want_prefix || v.starts_with(want_prefix)
        }) {
            picked.push(candidates.remove(idx));
        }
    }

    // Fill remaining slots from leftover candidates.
    while picked.len() < MAX_MULTI_ENGINE_RUNS && !candidates.is_empty() {
        picked.push(candidates.remove(0));
    }

    picked.truncate(MAX_MULTI_ENGINE_RUNS);

    let mut runs = Vec::new();
    for v in &picked {
        runs.push(build_ui_run_custom(v)?);
    }

    let summary = UiSummary {
        runs,
        unrealstic: vec![],
        platforms: vec![],
    };

    let out_path = PathBuf::from(out_path);
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            OtherError(format!(
                "Failed creating output dir {}: {}",
                parent.display(),
                e
            ))
        })?;
    }

    write_summary(&out_path, &summary)?;
    Ok(())
}

fn parse_size(s: &str) -> BenchmarkResult<Size> {
    match s.to_lowercase().as_str() {
        "small" => Ok(Size::Small),
        "medium" => Ok(Size::Medium),
        "large" => Ok(Size::Large),
        other => Err(OtherError(format!("Unknown dataset size: {}", other))),
    }
}

fn detected_platform() -> String {
    match std::env::consts::ARCH {
        "aarch64" | "arm64" => "arm".to_string(),
        "x86_64" => "intel".to_string(),
        _ => std::env::consts::ARCH.to_string(),
    }
}

fn build_ui_run(v: &VendorArtifacts) -> BenchmarkResult<UiRun> {
    let custom = CustomRunArtifacts {
        vendor: v.vendor,
        ui_vendor: vendor_id(v.vendor),
        ui_platform: detected_platform(),
        meta: v.meta.clone(),
        metrics_text: v.metrics_text.clone(),
    };

    build_ui_run_custom(&custom)
}

fn build_ui_run_custom(v: &CustomRunArtifacts) -> BenchmarkResult<UiRun> {
    let dataset = parse_size(&v.meta.dataset)?;
    let spec = Spec::new(Name::Users, dataset, v.vendor);

    let metrics = MetricsIndex::from_prometheus_text(&v.metrics_text)?;

    let success_hist = metrics.histogram(v.vendor, HistogramKind::Success)?;
    let error_hist = metrics.histogram(v.vendor, HistogramKind::Error)?;

    // Prefer in-process computed percentiles (microseconds gauges) when present.
    let (p50_s, p95_s, p99_s) =
        if let Some((p50_us, p95_us, p99_us)) = metrics.latency_percentiles_us(v.vendor) {
            (
                (p50_us / 1_000_000.0),
                (p95_us / 1_000_000.0),
                (p99_us / 1_000_000.0),
            )
        } else {
            (
                histogram_quantile_seconds(&success_hist, 0.50),
                histogram_quantile_seconds(&success_hist, 0.95),
                histogram_quantile_seconds(&success_hist, 0.99),
            )
        };

    let avg_latency_ms = if success_hist.count > 0.0 {
        (success_hist.sum / success_hist.count) * 1000.0
    } else {
        0.0
    };

    let elapsed_secs = (v.meta.elapsed_ms as f64) / 1000.0;
    let actual_mps = if elapsed_secs > 0.0 {
        (success_hist.count / elapsed_secs).max(0.0)
    } else {
        0.0
    };

    let latency_histogram = UiLatencyHistogram {
        buckets_ms: success_hist
            .buckets
            .iter()
            .map(|(le_s, _)| (*le_s * 1000.0).round().max(0.0) as u64)
            .collect(),
        cumulative_counts: success_hist
            .buckets
            .iter()
            .map(|(_, c)| c.round().max(0.0) as u64)
            .collect(),
        count: success_hist.count.round().max(0.0) as u64,
    };

    let (cpu_usage, ram_usage) = metrics.vendor_cpu_mem(v.vendor);
    let memory = metrics.memory_measurement(v.vendor);

    let base_dataset_bytes = match v.vendor {
        Vendor::Memgraph => {
            let from_metric = metrics
                .get_single_value("memgraph_storage_base_dataset_bytes")
                .map(|v| v.round().max(0.0) as u64)
                .filter(|v| *v > 0);

            // Back-compat for older runs: compute from dataset constants.
            // StorageRAMUsage = NumberOfVertices×212B + NumberOfEdges×162B
            let computed = {
                let bytes: i128 = (spec.vertices as i128) * 212 + (spec.edges as i128) * 162;
                if bytes > 0 {
                    Some(bytes.min(u64::MAX as i128) as u64)
                } else {
                    None
                }
            };

            from_metric.or(computed)
        }
        Vendor::Neo4j => {
            let store = metrics
                .get_single_value("neo4j_store_size_bytes")
                .map(|v| v.round().max(0.0) as u64)
                .filter(|v| *v > 0);

            let estimate = metrics
                .get_single_value("neo4j_base_dataset_estimate_bytes")
                .map(|v| v.round().max(0.0) as u64)
                .filter(|v| *v > 0);

            store.or(estimate)
        }
        Vendor::Postgres => metrics
            .get_single_value("postgres_store_size_bytes")
            .map(|v| v.round().max(0.0) as u64)
            .filter(|v| *v > 0),
        Vendor::Mongo => metrics
            .get_single_value("mongo_store_size_bytes")
            .map(|v| v.round().max(0.0) as u64)
            .filter(|v| *v > 0),
        Vendor::TigerGraph => metrics
            .get_single_value("tigergraph_store_size_bytes")
            .map(|v| v.round().max(0.0) as u64)
            .filter(|v| *v > 0),
        _ => None,
    };

    let operations = metrics.operations_breakdown(v.vendor);
    let spawn_stats = compute_spawn_stats(&operations.by_spawn);

    let histogram_for_type = metrics.query_latency_histogram_ms(v.vendor);
    let histogram_for_type_by_size = metrics.query_latency_histogram_ms_by_size(v.vendor);
    let telemetry_for_type = metrics.telemetry_for_type(v.vendor);
    let timeout_rate_for_type =
        metrics.query_rate_for_type("benchmark_query_timeout_rate_pct", v.vendor);
    let failure_rate_for_type =
        metrics.query_rate_for_type("benchmark_query_failure_rate_pct", v.vendor);
    let global_timeout_rate_pct =
        metrics.global_rate("benchmark_global_timeout_rate_pct", v.vendor);
    let global_failure_rate_pct =
        metrics.global_rate("benchmark_global_failure_rate_pct", v.vendor);
    Ok(UiRun {
        vendor: v.ui_vendor.clone(),
        engine_version: v.meta.engine_version.clone(),
        read_write_ratio: 0.0,
        clients: v.meta.parallel as u64,
        platform: v.ui_platform.clone(),
        target_messages_per_second: v.meta.mps as u64,
        edges: spec.vertices,
        relationships: spec.edges,
        started_at_epoch_secs: v.meta.started_at_epoch_secs,
        result: UiResult {
            deadline_offset: "0ms".to_string(),
            actual_messages_per_second: actual_mps,
            latency: UiLatency {
                p50: format_ms(p50_s * 1000.0),
                p95: format_ms(p95_s * 1000.0),
                p99: format_ms(p99_s * 1000.0),
            },
            avg_latency_ms,
            latency_histogram,
            elapsed_ms: v.meta.elapsed_ms as u64,
            cpu_usage,
            ram_usage,
            memory,
            base_dataset_bytes,
            errors: error_hist.count.round().max(0.0) as u64,
            successful_requests: success_hist.count.round().max(0.0) as u64,
            operations,
            spawn_stats,
            histogram_for_type,
            histogram_for_type_by_size,
            telemetry_for_type,
            timeout_rate_for_type,
            failure_rate_for_type,
            global_timeout_rate_pct,
            global_failure_rate_pct,
        },
    })
}

fn vendor_id(vendor: Vendor) -> String {
    match vendor {
        Vendor::Falkor => "falkordb".to_string(),
        Vendor::Neo4j => "neo4j".to_string(),
        Vendor::Memgraph => "memgraph".to_string(),
        Vendor::Postgres => "postgres".to_string(),
        Vendor::Mongo => "mongo".to_string(),
        Vendor::TigerGraph => "tigergraph".to_string(),
    }
}

fn infer_vendor_from_name(dir_name: &str, meta_vendor: &str) -> Vendor {
    let lower = dir_name.to_lowercase();
    let meta = meta_vendor.to_lowercase();
    if lower.contains("postgres") || lower.contains("postgresql") || meta.contains("postgres") {
        Vendor::Postgres
    } else if lower.contains("mongo") || meta.contains("mongo") {
        Vendor::Mongo
    } else if lower.contains("tigergraph") || meta.contains("tigergraph") {
        Vendor::TigerGraph
    } else if lower.contains("neo4j") || meta.contains("neo4j") {
        Vendor::Neo4j
    } else if lower.contains("memgraph") || meta.contains("memgraph") {
        Vendor::Memgraph
    } else {
        Vendor::Falkor
    }
}

fn format_ms(ms: f64) -> String {
    if !ms.is_finite() || ms <= 0.0 {
        return "0ms".to_string();
    }

    if ms >= 1000.0 {
        let s = ms / 1000.0;
        // Keep it readable; UI can parse both "ms" and "s".
        return format!("{:.3}s", s);
    }

    if ms >= 10.0 {
        return format!("{:.2}ms", ms);
    }

    format!("{:.3}ms", ms)
}

fn histogram_quantile_seconds(
    hist: &HistogramData,
    q: f64,
) -> f64 {
    if hist.count <= 0.0 {
        return 0.0;
    }

    let target = hist.count * q;
    for (le, c) in &hist.buckets {
        if *c >= target {
            return *le;
        }
    }

    // Fallback to last bucket boundary
    hist.buckets.last().map(|(le, _)| *le).unwrap_or(0.0)
}

#[derive(Debug, Default)]
struct MetricsIndex {
    // name -> (labels_key -> value)
    samples: MetricSamplesByName,
}

impl MetricsIndex {
    fn from_prometheus_text(text: &str) -> BenchmarkResult<Self> {
        let mut idx = MetricsIndex::default();

        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }

            // Format is either:
            //   name value
            //   name{a="b",c="d"} value
            let (lhs, rhs) = match line.rsplit_once(' ') {
                Some(v) => v,
                None => continue,
            };

            let value: f64 = match rhs.parse() {
                Ok(v) => v,
                Err(_) => continue,
            };

            let (name, labels) = parse_metric_lhs(lhs);
            idx.samples.entry(name).or_default().push((labels, value));
        }

        Ok(idx)
    }

    fn latency_percentiles_us(
        &self,
        vendor: Vendor,
    ) -> Option<(f64, f64, f64)> {
        let (p50, p95, p99) = match vendor {
            Vendor::Falkor => (
                "falkordb_latency_p50_us",
                "falkordb_latency_p95_us",
                "falkordb_latency_p99_us",
            ),
            Vendor::Neo4j => (
                "neo4j_latency_p50_us",
                "neo4j_latency_p95_us",
                "neo4j_latency_p99_us",
            ),
            Vendor::Memgraph => (
                "memgraph_latency_p50_us",
                "memgraph_latency_p95_us",
                "memgraph_latency_p99_us",
            ),
            Vendor::Postgres => (
                "postgres_latency_p50_us",
                "postgres_latency_p95_us",
                "postgres_latency_p99_us",
            ),
            Vendor::Mongo => (
                "mongo_latency_p50_us",
                "mongo_latency_p95_us",
                "mongo_latency_p99_us",
            ),
            Vendor::TigerGraph => (
                "tigergraph_latency_p50_us",
                "tigergraph_latency_p95_us",
                "tigergraph_latency_p99_us",
            ),
        };

        let p50v = self.get_single_value(p50)?;
        let p95v = self.get_single_value(p95)?;
        let p99v = self.get_single_value(p99)?;

        // If any is zero, treat as missing.
        if p50v <= 0.0 || p95v <= 0.0 || p99v <= 0.0 {
            return None;
        }

        Some((p50v, p95v, p99v))
    }

    fn query_latency_histogram_ms(
        &self,
        vendor: Vendor,
    ) -> BTreeMap<String, Vec<f64>> {
        let metric = match vendor {
            Vendor::Falkor => "falkordb_query_latency_pct_us",
            Vendor::Neo4j => "neo4j_query_latency_pct_us",
            Vendor::Memgraph => "memgraph_query_latency_pct_us",
            Vendor::Postgres => "postgres_query_latency_pct_us",
            Vendor::Mongo => "mongo_query_latency_pct_us",
            Vendor::TigerGraph => "tigergraph_query_latency_pct_us",
        };
        let timeout_metric_legacy = match vendor {
            Vendor::Memgraph => Some("memgraph_query_timeout_rate_pct"),
            _ => None,
        };

        let samples = self.samples.get(metric).cloned().unwrap_or_default();

        // The UI expects this exact order.
        let wanted_pcts: [(&str, f64); 11] = [
            ("10", 10.0),
            ("20", 20.0),
            ("30", 30.0),
            ("40", 40.0),
            ("50", 50.0),
            ("60", 60.0),
            ("70", 70.0),
            ("80", 80.0),
            ("90", 90.0),
            ("95", 95.0),
            ("99", 99.0),
        ];

        // query -> pct -> us
        let mut tmp: BTreeMap<String, BTreeMap<String, f64>> = BTreeMap::new();
        for (labels, value) in &samples {
            let Some(query) = labels.get("query").cloned() else {
                continue;
            };
            let Some(pct) = labels.get("pct").cloned() else {
                continue;
            };
            tmp.entry(query).or_default().insert(pct, *value);
        }

        // query -> timeout rate percentage
        let mut timeout_rates: BTreeMap<String, f64> = BTreeMap::new();
        if let Some(timeout_metric_name) = timeout_metric_legacy {
            if let Some(timeout_samples) = self.samples.get(timeout_metric_name) {
                for (labels, value) in timeout_samples {
                    let Some(query) = labels.get("query").cloned() else {
                        continue;
                    };
                    timeout_rates.insert(query, *value);
                }
            }
        }
        if let Some(samples) = self.samples.get("benchmark_query_timeout_rate_pct") {
            for (labels, value) in samples {
                let Some(query) = labels.get("query").cloned() else {
                    continue;
                };
                let Some(vendor_label) = labels.get("vendor") else {
                    continue;
                };
                if vendor_label == &vendor.to_string() {
                    timeout_rates.insert(query, *value);
                }
            }
        }

        let mut out = BTreeMap::new();
        let mut all_queries: BTreeSet<String> = BTreeSet::new();
        all_queries.extend(tmp.keys().cloned());
        all_queries.extend(timeout_rates.keys().cloned());

        for query in all_queries {
            let by_pct = tmp.get(&query);
            let mut arr = Vec::with_capacity(wanted_pcts.len() + 1);
            for (label, _p) in wanted_pcts {
                let us = by_pct.and_then(|v| v.get(label)).copied().unwrap_or(0.0);
                arr.push(us / 1000.0); // ms
            }
            // Final slot is timeout-rate percentage (to the right of P99 in the UI).
            arr.push(timeout_rates.get(&query).copied().unwrap_or(0.0));
            // Only keep queries with at least one non-zero percentile.
            if arr.iter().any(|v| *v > 0.0) {
                out.insert(query, arr);
            }
        }

        out
    }

    fn query_latency_histogram_ms_by_size(
        &self,
        vendor: Vendor,
    ) -> BTreeMap<String, BTreeMap<String, Vec<f64>>> {
        let metric = match vendor {
            Vendor::Falkor => "falkordb_query_latency_pct_us_by_size",
            Vendor::Neo4j => "neo4j_query_latency_pct_us_by_size",
            Vendor::Memgraph => "memgraph_query_latency_pct_us_by_size",
            Vendor::Postgres => "postgres_query_latency_pct_us_by_size",
            Vendor::Mongo => "mongo_query_latency_pct_us_by_size",
            Vendor::TigerGraph => "tigergraph_query_latency_pct_us_by_size",
        };

        let samples = self.samples.get(metric).cloned().unwrap_or_default();

        let wanted_pcts: [(&str, f64); 11] = [
            ("10", 10.0),
            ("20", 20.0),
            ("30", 30.0),
            ("40", 40.0),
            ("50", 50.0),
            ("60", 60.0),
            ("70", 70.0),
            ("80", 80.0),
            ("90", 90.0),
            ("95", 95.0),
            ("99", 99.0),
        ];

        let mut by_size_query_pct: BTreeMap<String, BTreeMap<String, BTreeMap<String, f64>>> =
            BTreeMap::new();
        for (labels, value) in &samples {
            let Some(size) = labels.get("size").cloned() else {
                continue;
            };
            let Some(query) = labels.get("query").cloned() else {
                continue;
            };
            let Some(pct) = labels.get("pct").cloned() else {
                continue;
            };
            by_size_query_pct
                .entry(size)
                .or_default()
                .entry(query)
                .or_default()
                .insert(pct, *value);
        }

        let timeout_rates_by_size =
            self.query_rate_for_type_by_size("benchmark_query_timeout_rate_pct_by_size", vendor);

        let mut out: BTreeMap<String, BTreeMap<String, Vec<f64>>> = BTreeMap::new();
        for (size, by_query_pct) in &by_size_query_pct {
            let mut queries: BTreeSet<String> = BTreeSet::new();
            queries.extend(by_query_pct.keys().cloned());
            if let Some(by_query_timeout) = timeout_rates_by_size.get(size) {
                queries.extend(by_query_timeout.keys().cloned());
            }

            let mut by_query_hist: BTreeMap<String, Vec<f64>> = BTreeMap::new();
            for query in queries {
                let mut arr = Vec::with_capacity(wanted_pcts.len() + 1);
                let by_pct = by_query_pct.get(&query);
                for (label, _p) in wanted_pcts {
                    let us = by_pct.and_then(|v| v.get(label)).copied().unwrap_or(0.0);
                    arr.push(us / 1000.0);
                }
                let timeout_pct = timeout_rates_by_size
                    .get(size)
                    .and_then(|m| m.get(&query))
                    .copied()
                    .unwrap_or(0.0);
                arr.push(timeout_pct);
                if arr.iter().any(|v| *v > 0.0) {
                    by_query_hist.insert(query, arr);
                }
            }

            if !by_query_hist.is_empty() {
                out.insert(size.clone(), by_query_hist);
            }
        }

        out
    }

    /// Telemetry-based per-query breakdown (wait / exec / report) when available.
    ///
    /// For FalkorDB, this reads the gauges:
    ///   - falkordb_telemetry_wait_us{query="..."}
    ///   - falkordb_telemetry_exec_us{query="..."}
    ///   - falkordb_telemetry_report_us{query="..."}
    ///
    ///   and converts them to milliseconds.
    fn telemetry_for_type(
        &self,
        vendor: Vendor,
    ) -> BTreeMap<String, UiTelemetryBreakdown> {
        let (wait_metric, exec_metric, report_metric) = match vendor {
            Vendor::Falkor => (
                "falkordb_telemetry_wait_us",
                "falkordb_telemetry_exec_us",
                "falkordb_telemetry_report_us",
            ),
            _ => return BTreeMap::new(),
        };

        let waits = self.samples.get(wait_metric).cloned().unwrap_or_default();
        let execs = self.samples.get(exec_metric).cloned().unwrap_or_default();
        let reports = self.samples.get(report_metric).cloned().unwrap_or_default();

        type MetricSamples = Vec<MetricSample>;

        fn by_query(samples: MetricSamples) -> BTreeMap<String, f64> {
            let mut out = BTreeMap::new();
            for (labels, v) in samples {
                if let Some(q) = labels.get("query").cloned() {
                    out.insert(q, v);
                }
            }
            out
        }

        let waits = by_query(waits);
        let execs = by_query(execs);
        let reports = by_query(reports);

        let mut out = BTreeMap::new();
        for (q, wait_us) in &waits {
            let exec_us = execs.get(q).copied().unwrap_or(0.0);
            let report_us = reports.get(q).copied().unwrap_or(0.0);

            let to_ms = |us: f64| (us / 1000.0).max(0.0);
            out.insert(
                q.clone(),
                UiTelemetryBreakdown {
                    wait_ms: to_ms(*wait_us),
                    exec_ms: to_ms(exec_us),
                    report_ms: to_ms(report_us),
                },
            );
        }

        out
    }

    fn query_rate_for_type(
        &self,
        metric: &str,
        vendor: Vendor,
    ) -> BTreeMap<String, f64> {
        let mut out = BTreeMap::new();
        if let Some(samples) = self.samples.get(metric) {
            for (labels, value) in samples {
                let Some(vendor_label) = labels.get("vendor") else {
                    continue;
                };
                if vendor_label != &vendor.to_string() {
                    continue;
                }
                let Some(query) = labels.get("query").cloned() else {
                    continue;
                };
                out.insert(query, *value);
            }
        }
        out
    }

    fn query_rate_for_type_by_size(
        &self,
        metric: &str,
        vendor: Vendor,
    ) -> BTreeMap<String, BTreeMap<String, f64>> {
        let mut out: BTreeMap<String, BTreeMap<String, f64>> = BTreeMap::new();
        if let Some(samples) = self.samples.get(metric) {
            for (labels, value) in samples {
                let Some(vendor_label) = labels.get("vendor") else {
                    continue;
                };
                if vendor_label != &vendor.to_string() {
                    continue;
                }
                let Some(size) = labels.get("size").cloned() else {
                    continue;
                };
                let Some(query) = labels.get("query").cloned() else {
                    continue;
                };
                out.entry(size).or_default().insert(query, *value);
            }
        }
        out
    }

    fn global_rate(
        &self,
        metric: &str,
        vendor: Vendor,
    ) -> Option<f64> {
        let samples = self.samples.get(metric)?;
        for (labels, value) in samples {
            let Some(vendor_label) = labels.get("vendor") else {
                continue;
            };
            if vendor_label == &vendor.to_string() {
                return Some(*value);
            }
        }
        None
    }

    fn histogram(
        &self,
        vendor: Vendor,
        kind: HistogramKind,
    ) -> BenchmarkResult<HistogramData> {
        let prefix = match vendor {
            Vendor::Falkor => "falkordb",
            Vendor::Neo4j => "neo4j",
            Vendor::Memgraph => "memgraph",
            Vendor::Postgres => "postgres",
            Vendor::Mongo => "mongo",
            Vendor::TigerGraph => "tigergraph",
        };

        let base = match kind {
            HistogramKind::Success => format!("{}_response_time_success_histogram", prefix),
            HistogramKind::Error => format!("{}_response_time_error_histogram", prefix),
        };

        let count_name = format!("{}_count", base);
        let bucket_name = format!("{}_bucket", base);
        let sum_name = format!("{}_sum", base);

        let count = self.get_single_value(&count_name).unwrap_or(0.0);
        let sum = self.get_single_value(&sum_name).unwrap_or(0.0);

        let mut buckets = Vec::new();
        if let Some(samples) = self.samples.get(&bucket_name) {
            for (labels, value) in samples {
                if let Some(le) = labels.get("le") {
                    if le == "+Inf" {
                        // Skip; quantile fallback will use last finite bucket
                        continue;
                    }
                    if let Ok(boundary) = le.parse::<f64>() {
                        buckets.push((boundary, *value));
                    }
                }
            }
        }

        buckets.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

        Ok(HistogramData {
            buckets,
            count,
            sum,
        })
    }

    fn operations_breakdown(
        &self,
        vendor: Vendor,
    ) -> UiOpsBreakdown {
        let mut by_query: BTreeMap<String, u64> = BTreeMap::new();
        let mut by_spawn: BTreeMap<String, u64> = BTreeMap::new();

        let want_vendor = vendor.to_string();
        if let Some(samples) = self.samples.get("operations_total") {
            for (labels, value) in samples {
                if labels
                    .get("vendor")
                    .map(|v| v != &want_vendor)
                    .unwrap_or(false)
                {
                    continue;
                }

                let name = labels
                    .get("name")
                    .cloned()
                    .unwrap_or_else(|| "unknown".to_string());
                let spawn_id = labels
                    .get("spawn_id")
                    .cloned()
                    .unwrap_or_else(|| "unknown".to_string());

                let v = value.round().max(0.0) as u64;
                *by_query.entry(name).or_insert(0) += v;
                *by_spawn.entry(spawn_id).or_insert(0) += v;
            }
        }

        UiOpsBreakdown { by_query, by_spawn }
    }

    fn memory_measurement(&self, vendor: Vendor) -> Option<MemoryMeasurement> {
        let vendor = vendor.to_string();
        for source in [MemorySource::ContainerWorkingSet, MemorySource::ProcessRss] {
            let value = |name: &str| {
                self.samples.get(name)?.iter().find_map(|(labels, value)| {
                    (labels.get("vendor") == Some(&vendor)
                        && labels.get("source").map(String::as_str) == Some(source.label())
                        && value.is_finite()
                        && *value > 0.0
                        && *value < u64::MAX as f64)
                        .then_some(*value as u64)
                })
            };
            let measurement = (
                value("benchmark_memory_usage_bytes"),
                value("benchmark_memory_peak_bytes"),
                value("benchmark_memory_samples"),
            );
            if let (Some(current_bytes), Some(peak_bytes), Some(samples)) = measurement {
                if peak_bytes >= current_bytes {
                    return Some(MemoryMeasurement {
                        source,
                        current_bytes,
                        peak_bytes,
                        samples,
                        sample_interval_ms: SAMPLE_INTERVAL_MS,
                    });
                }
            }
        }
        None
    }

    fn vendor_cpu_mem(
        &self,
        vendor: Vendor,
    ) -> (f64, String) {
        let cpu = match vendor {
            Vendor::Falkor => self.get_single_value("falkor_cpu_usage").unwrap_or(0.0),
            Vendor::Neo4j => self.get_single_value("neo4j_cpu_usage").unwrap_or(0.0),
            Vendor::Memgraph => self.get_single_value("memgraph_cpu_usage").unwrap_or(0.0),
            // No local process management for Postgres/Mongo/TigerGraph (always an external endpoint).
            Vendor::Postgres => 0.0,
            Vendor::Mongo => 0.0,
            Vendor::TigerGraph => 0.0,
        };

        // Prefer query-interface memory metrics when present.
        let mem_str = match vendor {
            Vendor::Falkor | Vendor::Neo4j => self
                .memory_measurement(vendor)
                .map(|memory| {
                    let mib = memory.peak_bytes as f64 / (1024.0 * 1024.0);
                    if mib >= 1024.0 {
                        format!("{:.2}GiB", mib / 1024.0)
                    } else {
                        format!("{mib:.1}MiB")
                    }
                })
                .unwrap_or_else(|| "N/A".to_string()),
            Vendor::Memgraph => {
                // `SHOW STORAGE INFO` reports bytes.
                let bytes = self
                    .get_single_value("memgraph_storage_memory_tracked_bytes")
                    .or_else(|| self.get_single_value("memgraph_storage_memory_res_bytes"))
                    .or_else(|| self.get_single_value("memgraph_storage_peak_memory_res_bytes"))
                    .unwrap_or(0.0);

                if bytes > 0.0 {
                    format_mem_from_bytes(bytes)
                } else {
                    // Fallback: process RSS (sysinfo, KiB)
                    let mem_kib = self
                        .get_single_value("memgraph_memory_usage")
                        .unwrap_or(0.0);
                    format_mem_from_kib(mem_kib)
                }
            }
            // No local process management for Postgres/Mongo/TigerGraph (always an external endpoint).
            Vendor::Postgres => "0MB".to_string(),
            Vendor::Mongo => "0MB".to_string(),
            Vendor::TigerGraph => "0MB".to_string(),
        };

        (cpu, mem_str)
    }

    fn get_single_value(
        &self,
        name: &str,
    ) -> Option<f64> {
        let samples = self.samples.get(name)?;
        // prefer no-label sample if present
        for (labels, value) in samples {
            if labels.is_empty() {
                return Some(*value);
            }
        }
        samples.first().map(|(_, v)| *v)
    }
}

fn parse_metric_lhs(lhs: &str) -> (String, BTreeMap<String, String>) {
    if let Some((name, labels_str)) = lhs.split_once('{') {
        let labels_str = labels_str.strip_suffix('}').unwrap_or(labels_str);
        let labels = parse_labels(labels_str);
        return (name.to_string(), labels);
    }

    (lhs.to_string(), BTreeMap::new())
}

fn parse_labels(s: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    // naive split on ,
    for part in s.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if let Some((k, v)) = part.split_once('=') {
            let v = v.trim().trim_matches('"');
            out.insert(k.trim().to_string(), v.to_string());
        }
    }
    out
}

fn format_mem_from_kib(kib: f64) -> String {
    if !kib.is_finite() || kib <= 0.0 {
        return "0MB".to_string();
    }

    let mib = kib / 1024.0;
    format_mem_from_mib(mib)
}

fn format_mem_from_bytes(bytes: f64) -> String {
    if !bytes.is_finite() || bytes <= 0.0 {
        return "0MB".to_string();
    }

    let mib = bytes / (1024.0 * 1024.0);
    format_mem_from_mib(mib)
}

fn format_mem_from_mib(mib: f64) -> String {
    if !mib.is_finite() || mib <= 0.0 {
        return "0MB".to_string();
    }

    if mib >= 1024.0 {
        let gib = mib / 1024.0;
        return format!("{:.2}GB", gib);
    }

    format!("{:.1}MB", mib)
}

fn compute_spawn_stats(by_spawn: &BTreeMap<String, u64>) -> UiSpawnStats {
    if by_spawn.is_empty() {
        return UiSpawnStats {
            min: 0,
            max: 0,
            p50: 0,
            p95: 0,
            max_min_ratio: 0.0,
            cv: 0.0,
        };
    }

    let mut values: Vec<u64> = by_spawn.values().copied().collect();
    values.sort_unstable();

    let min = *values.first().unwrap_or(&0);
    let max = *values.last().unwrap_or(&0);

    let p50 = quantile_u64(&values, 0.50);
    let p95 = quantile_u64(&values, 0.95);

    let max_min_ratio = if min > 0 {
        (max as f64) / (min as f64)
    } else {
        0.0
    };

    let mean = (values.iter().sum::<u64>() as f64) / (values.len() as f64);
    let var = if values.len() > 1 {
        values
            .iter()
            .map(|v| {
                let d = (*v as f64) - mean;
                d * d
            })
            .sum::<f64>()
            / (values.len() as f64)
    } else {
        0.0
    };
    let stddev = var.sqrt();
    let cv = if mean > 0.0 { stddev / mean } else { 0.0 };

    UiSpawnStats {
        min,
        max,
        p50,
        p95,
        max_min_ratio,
        cv,
    }
}

fn quantile_u64(
    sorted: &[u64],
    q: f64,
) -> u64 {
    if sorted.is_empty() {
        return 0;
    }

    if q <= 0.0 {
        return sorted[0];
    }
    if q >= 1.0 {
        return *sorted.last().unwrap();
    }

    let idx = ((sorted.len() as f64 - 1.0) * q).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

#[cfg(test)]
mod telemetry_tests {
    use super::*;

    #[test]
    fn telemetry_microsecond_metrics_become_millisecond_summary_fields() {
        let metrics = MetricsIndex::from_prometheus_text(
            "falkordb_telemetry_wait_us{query=\"example\"} 1250\n\
falkordb_telemetry_exec_us{query=\"example\"} 340715\n\
falkordb_telemetry_report_us{query=\"example\"} 108\n",
        )
        .unwrap();
        let telemetry = metrics.telemetry_for_type(Vendor::Falkor);
        let json = serde_json::to_value(&telemetry["example"]).unwrap();
        assert_eq!(json["wait-ms"], 1.25);
        assert_eq!(json["exec-ms"], 340.715);
        assert_eq!(json["report-ms"], 0.108);
        assert!(metrics.telemetry_for_type(Vendor::Neo4j).is_empty());
    }
}

#[cfg(test)]
mod memory_format_tests {
    use super::*;

    #[test]
    fn format_mem_helpers() {
        assert_eq!(format_mem_from_kib(0.0), "0MB");
        assert_eq!(format_mem_from_kib(1024.0), "1.0MB");
        assert_eq!(format_mem_from_bytes(1024.0 * 1024.0 * 2.0), "2.0MB");
        assert_eq!(format_mem_from_bytes(1024.0 * 1024.0 * 1024.0 * 2.0), "2.00GB");
        assert_eq!(format_mem_from_mib(f64::NAN), "0MB");
    }

    #[test]
    fn both_engines_use_the_same_byte_valued_sampled_peak() {
        for vendor in [Vendor::Falkor, Vendor::Neo4j] {
            let text = format!(
                "{vendor}_cpu_usage 12.5\n\
benchmark_memory_usage_bytes{{vendor=\"{vendor}\",source=\"container-working-set\"}} 1048576\n\
benchmark_memory_peak_bytes{{vendor=\"{vendor}\",source=\"container-working-set\"}} 2097152\n\
benchmark_memory_samples{{vendor=\"{vendor}\",source=\"container-working-set\"}} 3\n"
            );
            let idx = MetricsIndex::from_prometheus_text(&text).unwrap();
            let (cpu, mem) = idx.vendor_cpu_mem(vendor);
            assert_eq!(cpu, 12.5);
            assert_eq!(mem, "2.0MiB");
            let m = idx.memory_measurement(vendor).unwrap();
            assert_eq!(m.source, MemorySource::ContainerWorkingSet);
            assert_eq!((m.current_bytes, m.peak_bytes, m.samples), (1048576, 2097152, 3));
            let json = serde_json::to_value(m).unwrap();
            assert_eq!(json["sample-interval-ms"], 2000);
        }
    }

    #[test]
    fn legacy_or_component_memory_cannot_be_mistaken_for_canonical_ram() {
        let legacy = "\
falkordb_redis_used_memory_rss_peak_bytes 1048576
falkor_memory_usage 4096
falkordb_graph_memory_usage_mb 3.5
falkordb_container_memory_usage_peak_bytes 2097152
neo4j_memory_usage 1073741824
neo4j_jvm_heap_used_bytes 1073741824
neo4j_jvm_nonheap_used_bytes 1048576
neo4j_base_dataset_estimate_bytes 88715412
";
        let idx = MetricsIndex::from_prometheus_text(legacy).unwrap();
        for vendor in [Vendor::Falkor, Vendor::Neo4j] {
            assert!(idx.memory_measurement(vendor).is_none());
            assert_eq!(idx.vendor_cpu_mem(vendor).1, "N/A");
        }
    }

    #[test]
    fn native_process_source_is_preserved_without_kib_conversion() {
        let text = "\
benchmark_memory_usage_bytes{vendor=\"neo4j\",source=\"process-rss\"} 1073741824
benchmark_memory_peak_bytes{vendor=\"neo4j\",source=\"process-rss\"} 2147483648
benchmark_memory_samples{vendor=\"neo4j\",source=\"process-rss\"} 2
";
        let idx = MetricsIndex::from_prometheus_text(text).unwrap();
        assert_eq!(idx.vendor_cpu_mem(Vendor::Neo4j).1, "2.00GiB");
        assert_eq!(idx.memory_measurement(Vendor::Neo4j).unwrap().source, MemorySource::ProcessRss);
        assert!(idx.memory_measurement(Vendor::Falkor).is_none());
    }

    #[test]
    fn incomplete_or_invalid_measurements_are_unavailable() {
        for (current, peak, samples) in [
            ("0", "100", "1"), ("100", "0", "1"), ("100", "100", "0"),
            ("200", "100", "1"), ("NaN", "100", "1"), ("100", "+Inf", "1"),
            ("-1", "100", "1"),
        ] {
            let text = format!(
                "benchmark_memory_usage_bytes{{vendor=\"neo4j\",source=\"container-working-set\"}} {current}\n\
benchmark_memory_peak_bytes{{vendor=\"neo4j\",source=\"container-working-set\"}} {peak}\n\
benchmark_memory_samples{{vendor=\"neo4j\",source=\"container-working-set\"}} {samples}\n"
            );
            let idx = MetricsIndex::from_prometheus_text(&text).unwrap();
            assert!(idx.memory_measurement(Vendor::Neo4j).is_none());
        }
        let missing = MetricsIndex::from_prometheus_text(
            "benchmark_memory_peak_bytes{vendor=\"neo4j\",source=\"container-working-set\"} 100\n"
        ).unwrap();
        assert!(missing.memory_measurement(Vendor::Neo4j).is_none());
    }
}
