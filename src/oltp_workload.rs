//! Configuration for algorithms sharing the normal OLTP scheduler and worker pool.
use crate::algorithm_catalog;
use crate::error::{BenchmarkError::OtherError, BenchmarkResult};
use clap::Args;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub fn canonical_query_json(
    query: &crate::queries_repository::PreparedQuery
) -> serde_json::Result<String> {
    fn sort(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Object(map) => {
                let entries: BTreeMap<_, _> = std::mem::take(map)
                    .into_iter()
                    .map(|(key, mut value)| {
                        sort(&mut value);
                        (key, value)
                    })
                    .collect();
                *map = entries.into_iter().collect();
            }
            serde_json::Value::Array(values) => values.iter_mut().for_each(sort),
            _ => {}
        }
    }
    let mut value = serde_json::to_value(query)?;
    sort(&mut value);
    serde_json::to_string(&value)
}

#[derive(Debug, Clone, Default, Args)]
pub struct OltpAlgorithmOptions {
    /// Native FalkorDB algorithm families (all, or a comma-separated list).
    #[arg(long)]
    pub algorithms: Option<String>,
    /// Fraction of ALL requests assigned to EACH selected family (default 0.0025).
    #[arg(long, requires = "algorithms")]
    pub algorithm_ratio_per_algorithm: Option<f64>,
    /// Reproduce workload ordering and bindings; used with --algorithms.
    #[arg(long, requires = "algorithms")]
    pub seed: Option<u64>,
}

pub struct GeneratedOltpWorkload {
    pub catalog: Vec<crate::queries_repository::QueryCatalogEntry>,
    pub queries: Vec<crate::queries_repository::PreparedQuery>,
    pub metadata: OltpAlgorithmMetadata,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OltpAlgorithmConfig {
    pub algorithms: Vec<String>,
    pub ratio_per_algorithm: f64,
    pub seed: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OltpAlgorithmMetadata {
    pub config: OltpAlgorithmConfig,
    pub planned_by_query: BTreeMap<String, usize>,
    pub write_requests: usize,
    pub ordinary_read_requests: usize,
    pub excludes_incidental_sppaths: bool,
    pub execution: String,
}

impl OltpAlgorithmOptions {
    pub fn resolve(&self) -> BenchmarkResult<Option<OltpAlgorithmConfig>> {
        let Some(selection) = &self.algorithms else {
            if self.algorithm_ratio_per_algorithm.is_some() || self.seed.is_some() {
                return Err(OtherError(
                    "Algorithm fraction/seed require --algorithms".into(),
                ));
            }
            return Ok(None);
        };
        let available = algorithm_catalog::registry();
        let mut selected = BTreeSet::new();
        let selection = selection.trim().to_ascii_lowercase();
        if matches!(selection.as_str(), "all" | "all-supported") {
            selected.extend(available.iter().map(|a| a.id.to_string()));
        } else {
            for part in selection.split(',') {
                let id = match part.trim() {
                    "max-flow" | "max_flow" => "maxflow",
                    "harmonic-centrality" | "harmonic_centrality" => "harmonic",
                    "label-propagation" | "labelPropagation" | "labelpropagation" => "cdlp",
                    "betweenness-centrality" => "betweenness",
                    id => id,
                };
                if !available.iter().any(|a| a.id == id) {
                    return Err(OtherError(format!("Unknown native algorithm '{id}'")));
                }
                selected.insert(id.to_string());
            }
        }
        let ratio = self.algorithm_ratio_per_algorithm.unwrap_or(0.0025);
        if !ratio.is_finite() || !(0.0..=1.0).contains(&ratio) {
            return Err(OtherError(
                "Per-algorithm fraction must be finite and in 0..1".into(),
            ));
        }
        let seed = self.seed.unwrap_or(42);
        if seed == 0 {
            return Err(OtherError("Use a nonzero workload seed".into()));
        }
        Ok(Some(OltpAlgorithmConfig {
            algorithms: selected.into_iter().collect(),
            ratio_per_algorithm: ratio,
            seed,
        }))
    }
}

impl OltpAlgorithmConfig {
    pub fn quotas(
        &self,
        count: usize,
        write_ratio: f32,
    ) -> BenchmarkResult<(usize, usize, usize)> {
        if !write_ratio.is_finite()
            || !(0.0..=1.0).contains(&write_ratio)
            || !self.ratio_per_algorithm.is_finite()
            || !(0.0..=1.0).contains(&self.ratio_per_algorithm)
            || self.algorithms.is_empty()
        {
            return Err(OtherError(
                "Invalid workload fractions or empty algorithm selection".into(),
            ));
        }
        if f64::from(write_ratio) + self.ratio_per_algorithm * self.algorithms.len() as f64
            > 1.0 + 1e-8
        {
            return Err(OtherError(
                "Writes plus algorithm quotas exceed all requests".into(),
            ));
        }
        let each = (count as f64 * self.ratio_per_algorithm).round() as usize;
        let writes = (count as f64 * f64::from(write_ratio)).round() as usize;
        let algorithm_total = each
            .checked_mul(self.algorithms.len())
            .ok_or_else(|| OtherError("Algorithm quota overflow".into()))?;
        let remaining = count
            .checked_sub(algorithm_total)
            .and_then(|n| n.checked_sub(writes))
            .ok_or_else(|| {
                OtherError("Rounded write and algorithm quotas exceed request count".into())
            })?;
        Ok((each, writes, remaining))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveAlgorithmOutcome {
    Executed,
    Seedless,
    EmptyGraph,
}

impl LiveAlgorithmOutcome {
    pub fn label(self) -> &'static str {
        match self {
            Self::Executed => "executed",
            Self::Seedless => "seedless",
            Self::EmptyGraph => "empty-graph",
        }
    }
}

/// Validate only statement-local shape/invariants: other workers may change graph size.
pub fn validate_live_result(
    name: &str,
    rows: &[Vec<serde_json::Value>],
) -> Result<LiveAlgorithmOutcome, String> {
    use crate::oltp_algorithm_queries as q;
    let width = q::columns(name).ok_or_else(|| format!("Unknown live algorithm query {name}"))?;
    if rows.is_empty() {
        return Ok(if q::seed_status_column(name).is_some() {
            LiveAlgorithmOutcome::Seedless
        } else {
            LiveAlgorithmOutcome::EmptyGraph
        });
    }
    if rows.len() != 1 || rows[0].len() != width {
        return Err(format!("{name}: expected one {width}-column summary"));
    }
    let row = &rows[0];
    for (index, value) in row.iter().enumerate() {
        let empty_anchor = if matches!(name, q::QUERY_SPPATHS | q::QUERY_SSPATHS) {
            1
        } else {
            0
        };
        if value.is_null()
            && q::nullable_columns(name).contains(&index)
            && row[empty_anchor].as_f64() == Some(0.0)
        {
            continue;
        }
        if !value
            .as_f64()
            .map(|v| v.is_finite() && v >= 0.0)
            .unwrap_or(false)
        {
            return Err(format!(
                "{name}: column {index} is not a finite nonnegative scalar"
            ));
        }
    }
    if let Some(meanings) = q::column_meanings(name) {
        for (index, meaning) in meanings.iter().enumerate() {
            if (meaning.ends_with("_count")
                || [
                    "nodes",
                    "components",
                    "communities",
                    "forest_edges",
                    "path_len",
                    "max_len",
                ]
                .contains(meaning))
                && row[index]
                    .as_f64()
                    .map(|n| n.fract() != 0.0)
                    .unwrap_or(false)
            {
                return Err(format!("{name}: non-integer count or path length"));
            }
        }
    }
    if let Some(index) = q::seed_status_column(name) {
        if row[index].as_i64() != Some(1) {
            return Err(format!("{name}: a returned seed must have seed_count=1"));
        }
    }
    if name == q::QUERY_SPPATHS
        && (row[1].as_f64().unwrap_or(0.0) > 1.0 || row[2].as_f64().unwrap_or(0.0) > 8.0)
    {
        return Err("SPpaths exceeded its declared path bounds".into());
    }
    if name == q::QUERY_SSPATHS
        && (row[1].as_f64().unwrap_or(0.0) > 5.0 || row[2].as_f64().unwrap_or(0.0) > 3.0)
    {
        return Err("SSpaths exceeded its declared path bounds".into());
    }
    let nodes = match name {
        q::QUERY_PAGERANK | q::QUERY_BETWEENNESS | q::QUERY_HARMONIC | q::QUERY_CDLP => Some(0),
        q::QUERY_WCC => Some(1),
        _ => None,
    };
    if nodes
        .map(|col| row[col].as_f64() == Some(0.0))
        .unwrap_or(false)
    {
        return Ok(LiveAlgorithmOutcome::EmptyGraph);
    }
    Ok(LiveAlgorithmOutcome::Executed)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn live_results_do_not_assume_pre_run_counts_or_seed_existence() {
        use crate::oltp_algorithm_queries as q;
        use serde_json::json;
        assert_eq!(
            validate_live_result(q::QUERY_BFS, &[]).unwrap(),
            LiveAlgorithmOutcome::Seedless
        );
        assert_eq!(
            validate_live_result(q::QUERY_BFS, &[vec![json!(1), json!(0), json!(0)]]).unwrap(),
            LiveAlgorithmOutcome::Executed
        );
        assert_eq!(
            validate_live_result(q::QUERY_SSPATHS, &[vec![json!(1), json!(0), json!(null)]])
                .unwrap(),
            LiveAlgorithmOutcome::Executed
        );
        for nodes in [1, 42, 100_519] {
            assert_eq!(
                validate_live_result(
                    q::QUERY_PAGERANK,
                    &[vec![json!(nodes), json!(1.0), json!(0.1)]]
                )
                .unwrap(),
                LiveAlgorithmOutcome::Executed
            );
        }
        assert_eq!(
            validate_live_result(
                q::QUERY_HARMONIC,
                &[vec![json!(0), json!(null), json!(null)]]
            )
            .unwrap(),
            LiveAlgorithmOutcome::EmptyGraph
        );
        assert_eq!(
            validate_live_result(q::QUERY_WCC, &[vec![json!(0), json!(0)]]).unwrap(),
            LiveAlgorithmOutcome::EmptyGraph
        );
        assert!(validate_live_result("unknown", &[]).is_err());
        for rows in [
            vec![vec![json!(0), json!(0), json!(0)]],
            vec![vec![json!(1)]],
            vec![vec![json!(1), json!(-1), json!(1)]],
            vec![vec![json!(1), json!("NaN"), json!(1)]],
            vec![vec![json!(1), json!(0.5), json!(1)]],
            vec![vec![json!(1), json!(null), json!(1)]],
        ] {
            assert!(validate_live_result(q::QUERY_BFS, &rows).is_err());
        }
        assert!(
            validate_live_result(q::QUERY_SPPATHS, &[vec![json!(1), json!(2), json!(9)]]).is_err()
        );
        assert!(
            validate_live_result(q::QUERY_SSPATHS, &[vec![json!(1), json!(6), json!(4)]]).is_err()
        );
        assert!(validate_live_result(
            q::QUERY_HARMONIC,
            &[vec![json!(1), json!(null), json!(null)]]
        )
        .is_err());
    }
    #[test]
    fn twenty_thousand_requests_have_exact_requested_split() {
        let config = OltpAlgorithmOptions {
            algorithms: Some("all".into()),
            ..Default::default()
        }
        .resolve()
        .unwrap()
        .unwrap();
        assert_eq!(config.algorithms.len(), 10);
        assert_eq!(config.quotas(20_000, 0.05).unwrap(), (50, 1_000, 18_500));
    }
    #[test]
    fn invalid_options_fail_without_silent_fallback() {
        for selection in ["", "astar", "bfs,unknown"] {
            assert!(OltpAlgorithmOptions {
                algorithms: Some(selection.into()),
                ..Default::default()
            }
            .resolve()
            .is_err());
        }
        for ratio in [f64::NAN, f64::INFINITY, -0.1, 1.1] {
            assert!(OltpAlgorithmOptions {
                algorithms: Some("all".into()),
                algorithm_ratio_per_algorithm: Some(ratio),
                seed: None
            }
            .resolve()
            .is_err());
        }
        assert!(OltpAlgorithmOptions {
            seed: Some(1),
            ..Default::default()
        }
        .resolve()
        .is_err());
        assert!(OltpAlgorithmOptions {
            algorithms: Some("bfs".into()),
            seed: Some(0),
            ..Default::default()
        }
        .resolve()
        .is_err());
        let c = OltpAlgorithmOptions {
            algorithms: Some("all".into()),
            algorithm_ratio_per_algorithm: Some(0.1),
            seed: None,
        }
        .resolve()
        .unwrap()
        .unwrap();
        assert!(c.quotas(100, 0.05).is_err());
        assert!(c.quotas(100, f32::NAN).is_err());
        let rounded = OltpAlgorithmConfig {
            ratio_per_algorithm: 0.05,
            ..c
        };
        assert!(rounded.quotas(10, 0.05).is_err());
        assert!(OltpAlgorithmOptions::default().resolve().unwrap().is_none());
    }
    #[test]
    fn aliases_are_canonical_and_deduplicated() {
        let c = OltpAlgorithmOptions {
            algorithms: Some("BFS,bfs,max-flow,label-propagation".into()),
            ..Default::default()
        }
        .resolve()
        .unwrap()
        .unwrap();
        assert_eq!(c.algorithms, vec!["bfs", "cdlp", "maxflow"]);
    }
}
