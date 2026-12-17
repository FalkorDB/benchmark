//! Comparable RAM measurements, separate from graph size, JVM heap and disk footprint.
use lazy_static::lazy_static;
use prometheus::{register_int_gauge_vec, IntGaugeVec};
use serde::Serialize;
use std::collections::BTreeSet;
use std::net::IpAddr;
use std::time::Duration;
use sysinfo::{Pid, System};
use tokio::process::Command;
use tokio::task::JoinHandle;
use tracing::debug;
use url::Url;

pub const SAMPLE_INTERVAL_MS: u64 = 2000;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);

lazy_static! {
    static ref MEMORY_CURRENT: IntGaugeVec = register_int_gauge_vec!(
        "benchmark_memory_usage_bytes",
        "Last observed RAM bytes, labeled by engine and measurement source",
        &["vendor", "source"]
    )
    .unwrap();
    static ref MEMORY_PEAK: IntGaugeVec = register_int_gauge_vec!(
        "benchmark_memory_peak_bytes",
        "Sampled peak RAM bytes; not an operating-system high-water mark",
        &["vendor", "source"]
    )
    .unwrap();
    static ref MEMORY_SAMPLES: IntGaugeVec = register_int_gauge_vec!(
        "benchmark_memory_samples",
        "Number of successful RAM samples in this run",
        &["vendor", "source"]
    )
    .unwrap();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum MemorySource {
    ContainerWorkingSet,
    ProcessRss,
}

impl MemorySource {
    pub fn label(self) -> &'static str {
        match self {
            Self::ContainerWorkingSet => "container-working-set",
            Self::ProcessRss => "process-rss",
        }
    }
}

#[derive(Debug, Serialize)]
pub struct MemoryMeasurement {
    pub source: MemorySource,
    #[serde(rename = "current-bytes")]
    pub current_bytes: u64,
    #[serde(rename = "peak-bytes")]
    pub peak_bytes: u64,
    pub samples: u64,
    #[serde(rename = "sample-interval-ms")]
    pub sample_interval_ms: u64,
}

#[derive(Debug, Default)]
struct Samples {
    current: u64,
    peak: u64,
    count: u64,
}

impl Samples {
    fn record(
        &mut self,
        bytes: u64,
    ) {
        if bytes == 0 {
            return;
        }
        self.current = bytes;
        self.peak = self.peak.max(bytes);
        self.count += 1;
    }

    fn export(
        &self,
        vendor: &str,
        source: MemorySource,
    ) {
        let labels = &[vendor, source.label()];
        MEMORY_CURRENT
            .with_label_values(labels)
            .set(self.current.min(i64::MAX as u64) as i64);
        MEMORY_PEAK
            .with_label_values(labels)
            .set(self.peak.min(i64::MAX as u64) as i64);
        MEMORY_SAMPLES
            .with_label_values(labels)
            .set(self.count.min(i64::MAX as u64) as i64);
    }
}

#[derive(Clone, Debug)]
enum Target {
    Docker(String),
    Process(u32),
}

impl Target {
    fn source(&self) -> MemorySource {
        match self {
            Self::Docker(_) => MemorySource::ContainerWorkingSet,
            Self::Process(_) => MemorySource::ProcessRss,
        }
    }

    async fn sample(&self) -> Option<u64> {
        match self {
            Self::Docker(name) => {
                let text =
                    docker_output(&["stats", "--no-stream", "--format", "{{.MemUsage}}", name])
                        .await?;
                parse_docker_memory(&text)
            }
            Self::Process(pid) => process_rss(*pid),
        }
    }
}

/// Owns a per-run sampler. Dropping it on an error aborts the background task.
pub struct MemorySampler {
    target: Option<Target>,
    vendor: String,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    task: Option<JoinHandle<Samples>>,
}

impl MemorySampler {
    pub async fn start(
        vendor: &str,
        endpoint: Option<&str>,
    ) -> Self {
        let prefix = match vendor {
            "falkor" => "FALKOR",
            "neo4j" => "NEO4J",
            _ => "",
        };
        let container = std::env::var(format!("{prefix}_DOCKER_CONTAINER")).ok();
        let pid = std::env::var(format!("{prefix}_MEMORY_PID")).ok();
        let target = resolve_target(vendor, endpoint, container.as_deref(), pid.as_deref()).await;
        Self::start_target(vendor, target).await
    }

    async fn start_target(
        vendor: &str,
        target: Option<Target>,
    ) -> Self {
        for source in [MemorySource::ContainerWorkingSet, MemorySource::ProcessRss] {
            let labels = &[vendor, source.label()];
            let _ = MEMORY_CURRENT.remove_label_values(labels);
            let _ = MEMORY_PEAK.remove_label_values(labels);
            let _ = MEMORY_SAMPLES.remove_label_values(labels);
        }
        let mut result = Self {
            target: target.clone(),
            vendor: vendor.to_string(),
            stop: None,
            task: None,
        };
        let Some(target) = target else {
            debug!(
                vendor,
                "RAM unavailable: no unambiguous container or explicit process PID"
            );
            return result;
        };
        let mut samples = Samples::default();
        if let Some(bytes) = target.sample().await {
            samples.record(bytes);
        }
        samples.export(vendor, target.source());
        let (stop, mut receiver) = tokio::sync::oneshot::channel();
        let vendor = vendor.to_string();
        result.stop = Some(stop);
        result.task = Some(tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(SAMPLE_INTERVAL_MS));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            interval.tick().await; // the initial sample was already captured
            loop {
                tokio::select! {
                    _ = &mut receiver => break,
                    _ = interval.tick() => {
                        if let Some(bytes) = target.sample().await {
                            samples.record(bytes);
                            samples.export(&vendor, target.source());
                        }
                    }
                }
            }
            samples
        }));
        result
    }

    /// Stop periodic collection, take the final sample, and export before metrics are saved.
    pub async fn finish(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        let mut samples = match self.task.as_mut() {
            Some(task) => task.await.unwrap_or_default(),
            None => Samples::default(),
        };
        self.task.take();
        if let Some(target) = &self.target {
            if let Some(bytes) = target.sample().await {
                samples.record(bytes);
            }
            samples.export(&self.vendor, target.source());
        }
    }
}

impl Drop for MemorySampler {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

async fn docker_output(args: &[&str]) -> Option<String> {
    let mut command = Command::new("docker");
    command.args(args).kill_on_drop(true);
    let output = tokio::time::timeout(COMMAND_TIMEOUT, command.output())
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

async fn resolve_target(
    vendor: &str,
    endpoint: Option<&str>,
    container: Option<&str>,
    pid: Option<&str>,
) -> Option<Target> {
    // Explicit configuration is authoritative: never silently switch measurement scope.
    if let Some(name) = container.filter(|s| !s.trim().is_empty()) {
        return Some(Target::Docker(name.trim().to_string()));
    }
    if let Some(pid) = pid {
        return pid
            .parse::<u32>()
            .ok()
            .filter(|p| *p > 0)
            .map(Target::Process);
    }
    let port = local_endpoint_port(vendor, endpoint?)?;
    let rows = docker_output(&["ps", "--format", "{{json .}}"]).await?;
    unique_container_for_port(&rows, port).map(Target::Docker)
}

fn local_endpoint_port(
    vendor: &str,
    endpoint: &str,
) -> Option<u16> {
    let url = Url::parse(endpoint).ok()?;
    let host = url.host_str()?.trim_matches(['[', ']']);
    if host != "localhost" && !host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback()) {
        return None;
    }
    let default = match vendor {
        "falkor" => 6379,
        "neo4j" => 7687,
        _ => return None,
    };
    Some(url.port().unwrap_or(default))
}

fn unique_container_for_port(
    rows: &str,
    port: u16,
) -> Option<String> {
    let mut names = BTreeSet::new();
    for line in rows.lines() {
        let Ok(row) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let Some(name) = row["Names"].as_str() else {
            continue;
        };
        let Some(ports) = row["Ports"].as_str() else {
            continue;
        };
        let matches = ports.split(',').any(|mapping| {
            mapping
                .split_once("->")
                .and_then(|(host, _)| host.rsplit_once(':'))
                .and_then(|(_, p)| p.trim().parse::<u16>().ok())
                == Some(port)
        });
        if matches {
            names.insert(name.to_string());
        }
    }
    if names.len() == 1 {
        names.into_iter().next()
    } else {
        None
    }
}

fn parse_docker_memory(text: &str) -> Option<u64> {
    let usage = text.split('/').next()?.trim();
    let end = usage.find(|c: char| !c.is_ascii_digit() && c != '.')?;
    let value = usage[..end].parse::<f64>().ok()?;
    let unit = usage[end..].trim();
    let multiplier = match unit {
        "B" => 1.0,
        "kB" | "KB" => 1000.0,
        "MB" => 1000.0_f64.powi(2),
        "GB" => 1000.0_f64.powi(3),
        "KiB" => 1024.0,
        "MiB" => 1024.0_f64.powi(2),
        "GiB" => 1024.0_f64.powi(3),
        _ => return None,
    };
    let bytes = value * multiplier;
    (bytes.is_finite() && bytes >= 0.0 && bytes < u64::MAX as f64).then(|| bytes.round() as u64)
}

fn process_rss(pid: u32) -> Option<u64> {
    // sysinfo >= 0.26 reports Process::memory in bytes, not KiB.
    let mut system = System::new().ok()?;
    let pid = Pid::from_u32(pid);
    system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
    system.process(pid).map(|p| p.memory())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_constructor_selects_explicit_pid_targets() {
        const PROBE: &str = "BENCHMARK_TEST_MEMORY_PUBLIC_CONSTRUCTOR";
        if std::env::var_os(PROBE).is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "memory_metrics::tests::public_constructor_selects_explicit_pid_targets",
                ])
                .env(PROBE, "1")
                .env("FALKOR_DOCKER_CONTAINER", "")
                .env("NEO4J_DOCKER_CONTAINER", "")
                .env("FALKOR_MEMORY_PID", u32::MAX.to_string())
                .env("NEO4J_MEMORY_PID", u32::MAX.to_string())
                .env_remove("_DOCKER_CONTAINER")
                .env_remove("_MEMORY_PID")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        // Isolate environment overrides in a child, not alongside parallel unit tests.
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            for vendor in ["falkor", "neo4j", "test-unsupported"] {
                let sampler = MemorySampler::start(vendor, None).await;
                if vendor == "test-unsupported" {
                    assert!(sampler.target.is_none());
                } else {
                    assert!(matches!(sampler.target, Some(Target::Process(u32::MAX))));
                }
                sampler.finish().await;
            }
        });
    }

    #[test]
    fn byte_units_and_invalid_docker_readings() {
        for (text, expected) in [
            ("1 MiB / 6 GiB", 1_048_576),
            ("1.5GiB / 6GiB", 1_610_612_736),
            ("512KiB", 524_288),
            ("1.25MB", 1_250_000),
            ("2GB", 2_000_000_000),
            ("3kB", 3000),
            ("4KB", 4000),
            ("42B", 42),
            ("0B / 0B", 0),
        ] {
            assert_eq!(parse_docker_memory(text), Some(expected), "{text}");
        }
        for text in ["", "NaNMiB", "-1MiB", "1TB", "1", "1.2.3MiB", "1e999GiB"] {
            assert_eq!(parse_docker_memory(text), None, "{text}");
        }
    }

    #[test]
    fn samples_preserve_peak_and_ignore_failed_zero_readings() {
        let mut samples = Samples::default();
        for n in [100, 300, 0, 200] {
            samples.record(n);
        }
        assert_eq!(
            (samples.current, samples.peak, samples.count),
            (200, 300, 3)
        );
        let reset = Samples::default();
        assert_eq!((reset.current, reset.peak, reset.count), (0, 0, 0));
    }

    #[test]
    fn remote_or_invalid_endpoints_are_not_assumed_to_be_local() {
        for endpoint in ["neo4j://db.example:7687", "neo4j://192.0.2.1:7687", "bad"] {
            assert_eq!(local_endpoint_port("neo4j", endpoint), None);
        }
        assert_eq!(local_endpoint_port("neo4j", "bolt://localhost"), Some(7687));
        assert_eq!(
            local_endpoint_port("falkor", "falkor://127.0.0.1:16379"),
            Some(16379)
        );
        assert_eq!(
            local_endpoint_port("neo4j", "bolt://[::1]:17688"),
            Some(17688)
        );
        assert_eq!(local_endpoint_port("unknown", "bolt://localhost"), None);
    }

    #[test]
    fn container_mapping_requires_an_exact_unambiguous_published_port() {
        let rows = r#"{"Names":"other","Ports":"127.0.0.1:16379->6379/tcp"}
{"Names":"target","Ports":"0.0.0.0:6379->6379/tcp, [::]:6379->6379/tcp"}
{"Names":"unpublished","Ports":"6379/tcp"}
not json"#;
        assert_eq!(
            unique_container_for_port(rows, 6379).as_deref(),
            Some("target")
        );
        assert_eq!(
            unique_container_for_port(rows, 16379).as_deref(),
            Some("other")
        );
        assert_eq!(unique_container_for_port(rows, 6380), None);
        let ambiguous = format!(
            "{rows}\n{}",
            r#"{"Names":"duplicate","Ports":"127.0.0.2:6379->6379/tcp"}"#
        );
        assert_eq!(unique_container_for_port(&ambiguous, 6379), None);
        assert_eq!(unique_container_for_port(r#"{"Names":"bad"}"#, 6379), None);
    }

    #[tokio::test]
    async fn explicit_targets_and_unavailable_remote() {
        assert!(
            matches!(resolve_target("neo4j", None, Some(" db "), None).await, Some(Target::Docker(n)) if n == "db")
        );
        assert!(matches!(
            resolve_target("neo4j", None, None, Some("123")).await,
            Some(Target::Process(123))
        ));
        assert!(resolve_target("neo4j", None, None, Some("0"))
            .await
            .is_none());
        assert!(resolve_target("neo4j", None, None, Some("oops"))
            .await
            .is_none());
        assert!(
            resolve_target("neo4j", Some("bolt://remote.example"), None, None)
                .await
                .is_none()
        );
        assert!(resolve_target("falkor", None, None, None).await.is_none());
    }

    #[test]
    fn process_sampling_uses_an_exact_pid_and_byte_units() {
        assert!(process_rss(std::process::id()).is_some_and(|bytes| bytes > 0));
        assert!(process_rss(u32::MAX).is_none());
    }

    #[test]
    fn sources_are_explicit_and_measurement_json_uses_bytes() {
        let m = MemoryMeasurement {
            source: MemorySource::ContainerWorkingSet,
            current_bytes: 1048576,
            peak_bytes: 2097152,
            samples: 2,
            sample_interval_ms: SAMPLE_INTERVAL_MS,
        };
        let json = serde_json::to_value(m).unwrap();
        assert_eq!(json["source"], "container-working-set");
        assert_eq!(json["peak-bytes"], 2097152);
        assert_eq!(MemorySource::ProcessRss.label(), "process-rss");
    }

    #[tokio::test]
    async fn process_sampler_exports_initial_periodic_final_samples_and_resets() {
        let vendor = "test-process-lifecycle";
        let target = Some(Target::Process(std::process::id()));
        let sampler = MemorySampler::start_target(vendor, target.clone()).await;
        let labels = &[vendor, "process-rss"];
        tokio::time::timeout(Duration::from_secs(10), async {
            while MEMORY_SAMPLES.with_label_values(labels).get() < 2 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("periodic sample should complete");
        sampler.finish().await;
        assert!(MEMORY_SAMPLES.with_label_values(labels).get() >= 3);
        assert!(
            MEMORY_PEAK.with_label_values(labels).get()
                >= MEMORY_CURRENT.with_label_values(labels).get()
        );
        MemorySampler::start_target(vendor, target)
            .await
            .finish()
            .await;
        assert_eq!(MEMORY_SAMPLES.with_label_values(labels).get(), 2);
    }

    #[tokio::test]
    async fn unavailable_and_failed_targets_do_not_fabricate_measurements() {
        MemorySampler::start_target("test-unavailable", None)
            .await
            .finish()
            .await;
        MemorySampler::start_target("test-missing-process", Some(Target::Process(u32::MAX)))
            .await
            .finish()
            .await;
        assert_eq!(
            MEMORY_SAMPLES
                .with_label_values(&["test-missing-process", "process-rss"])
                .get(),
            0
        );
        assert!(
            Target::Docker("benchmark-memory-test-no-such-container".into())
                .sample()
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn cancelling_finish_aborts_background_collection() {
        let task = tokio::spawn(std::future::pending::<Samples>());
        let abort = task.abort_handle();
        let sampler = MemorySampler {
            target: None,
            vendor: "test-cancel-finish".into(),
            stop: None,
            task: Some(task),
        };
        assert!(
            tokio::time::timeout(Duration::from_millis(10), sampler.finish())
                .await
                .is_err()
        );
        tokio::task::yield_now().await;
        assert!(abort.is_finished());
    }

    #[tokio::test]
    async fn dropping_sampler_aborts_background_collection() {
        let sampler =
            MemorySampler::start_target("test-drop", Some(Target::Process(std::process::id())))
                .await;
        let abort = sampler.task.as_ref().unwrap().abort_handle();
        drop(sampler);
        tokio::task::yield_now().await;
        assert!(abort.is_finished());
    }
}
