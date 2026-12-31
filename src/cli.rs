use crate::queries_repository::QueryCoverageProfile;
use crate::scenario::Vendor;
use clap::{Parser, Subcommand, ValueEnum};
use clap_complete::Shell;

#[derive(Parser, Debug)]
#[command(name = "benchmark", version, about="falkor benchmark tool", long_about = None, arg_required_else_help(true), propagate_version(true))]
pub struct Cli {
    #[arg(
        long = "client-threads",
        global = true,
        help = "cap the tokio runtime at N worker threads (default: one per CPU core). Always a multi-threaded runtime, even for 1 — the FalkorDB client requires it."
    )]
    pub client_threads: Option<std::num::NonZeroUsize>,
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
#[value(rename_all = "kebab-case")]
pub enum FocusedQuery {
    ShortestPath,
    Pagerank,
}
#[allow(clippy::large_enum_variant)]
#[derive(Subcommand, Debug)]
pub enum Commands {
    #[command(about = "Validate and benchmark native FalkorDB algorithms on explicitly scoped graphs")]
    Algorithms {
        #[command(flatten)]
        options: crate::algorithm_suite::AlgorithmOptions,
    },
    #[command(arg_required_else_help = true)]
    GenerateAutoComplete { shell: Shell },
    #[command(arg_required_else_help = true)]
    #[command(about = "load data into the database")]
    Load {
        #[arg(short, long, value_enum)]
        vendor: Vendor,
        #[arg(short, long, value_enum)]
        size: crate::scenario::Size,
        #[arg(
            short,
            long,
            required = false,
            default_value_t = false,
            default_missing_value = "true",
            help = "execute clear -f before"
        )]
        force: bool,
        #[arg(
            short,
            long,
            required = false,
            default_value_t = false,
            default_missing_value = "true",
            help = "only load the data from the cache and iterate over it, show how much time it takes, do not send it to the server"
        )]
        dry_run: bool,
        #[arg(
            short,
            long,
            required = false,
            default_value_t = 1000,
            help = "number of cypher commands to execute in a single batch"
        )]
        batch_size: usize,
        #[arg(
            short,
            long,
            required = false,
            help = "endpoint for external database connection (e.g., falkor://127.0.0.1:6379)"
        )]
        endpoint: Option<String>,
        #[arg(
            long,
            value_enum,
            required = false,
            default_value_t = QueryCoverageProfile::Baseline,
            help = "query coverage profile used to decide if post-phase fixture/index setup should run"
        )]
        query_profile: QueryCoverageProfile,
    },
    #[command(
        about = "generate a set of queries and store them in a file to be used with the run command"
    )]
    GenerateQueries {
        #[command(flatten)]
        oltp_algorithms: crate::oltp_workload::OltpAlgorithmOptions,
        #[arg(short, long, value_enum)]
        vendor: Vendor,
        #[arg(short, long, value_enum)]
        size: usize,
        #[arg(short, long, value_enum)]
        dataset: crate::scenario::Size,
        #[arg(
            short,
            long,
            required = false,
            default_missing_value = "queries.json",
            help = "name of json file to save the queries"
        )]
        name: String,
        #[arg(
            short,
            long,
            value_parser = parse_write_ratio,
            required = true,
            help = "the write ratio of the queries (0.0 - 1.0)"
        )]
        write_ratio: f32,
        #[arg(
            long,
            default_value_t = true,
            action = clap::ArgAction::Set,
            help = "enable the algo_pagerank_summary query in generated workloads"
        )]
        enable_algo_pagerank: bool,
        #[arg(
            long,
            default_value_t = true,
            action = clap::ArgAction::Set,
            help = "enable the algo_max_flow_single_pair query in generated workloads"
        )]
        enable_algo_max_flow: bool,
        #[arg(
            long,
            default_value_t = true,
            action = clap::ArgAction::Set,
            help = "enable the algo_msf_summary query in generated workloads"
        )]
        enable_algo_msf: bool,
        #[arg(
            long,
            default_value_t = true,
            action = clap::ArgAction::Set,
            help = "enable the algo_harmonic_summary query in generated workloads"
        )]
        enable_algo_harmonic: bool,
        #[arg(
            long,
            value_enum,
            required = false,
            default_value_t = QueryCoverageProfile::Baseline,
            help = "query coverage profile to generate (baseline, extended-core, fixture-dependent)"
        )]
        query_profile: QueryCoverageProfile,
        #[arg(
            long = "focus-query",
            value_enum,
            value_delimiter = ',',
            required = false,
            help = "optionally focus generated workload on specific query families (shortest-path,pagerank)"
        )]
        focus_queries: Vec<FocusedQuery>,
    },

    #[command(
        about = "run the queries generated by the GenerateQueries command against the chosen vendor"
    )]
    Run {
        #[arg(short, long, value_enum)]
        vendor: Vendor,
        #[arg(
            short,
            long,
            required = false,
            default_value_t = 1,
            default_missing_value = "1",
            help = "parallelism level"
        )]
        parallel: usize,
        #[arg(
            short,
            long,
            required = false,
            default_missing_value = "queries.json",
            help = "name of json file to load the queries from"
        )]
        name: String,
        #[arg(
            short,
            long,
            required = true,
            help = "the rate of messages that sent to the server (messages per second)"
        )]
        mps: usize,
        #[arg(
            short,
            long,
            required = false,
            help = "simulate the benchmark without sending the messages to the server, the value the process time in milliseconds"
        )]
        simulate: Option<usize>,
        #[arg(
            short,
            long,
            required = false,
            help = "endpoint for external database connection (e.g., falkor://127.0.0.1:6379)"
        )]
        endpoint: Option<String>,
        #[arg(
            long,
            required = false,
            help = "base directory to write detailed per-vendor run results (will create <results-dir>/<vendor>/...). Defaults to Results-YYMMDD-HH:MM"
        )]
        results_dir: Option<String>,
    },
    #[command(
        about = "run multi-graph benchmark scenario with rolling graph/query windows (graph offloading)"
    )]
    RunMulti {
        #[arg(short, long, value_enum, default_value_t = Vendor::Falkor)]
        vendor: Vendor,
        #[arg(
            short,
            long,
            required = true,
            help = "path to multi scenario config file (json or yaml)"
        )]
        scenario: String,
        #[arg(
            short,
            long,
            required = true,
            default_missing_value = "queries.json",
            help = "name of json file to load the queries from"
        )]
        name: String,
        #[arg(
            short,
            long,
            required = false,
            default_value_t = 1,
            default_missing_value = "1",
            help = "parallelism level"
        )]
        parallel: usize,
        #[arg(
            short,
            long,
            required = true,
            help = "the rate of messages that sent to the server (messages per second)"
        )]
        mps: usize,
        #[arg(
            short,
            long,
            required = false,
            help = "simulate the benchmark without sending the messages to the server, the value the process time in milliseconds"
        )]
        simulate: Option<usize>,
        #[arg(
            short,
            long,
            required = true,
            help = "endpoint for external database connection (e.g., falkor://127.0.0.1:6379)"
        )]
        endpoint: String,
        #[arg(
            long,
            required = false,
            help = "base directory to write detailed per-vendor run results (will create <results-dir>/<vendor>/...). Defaults to Results-YYMMDD-HH:MM"
        )]
        results_dir: Option<String>,
        #[arg(
            long,
            required = false,
            help = "target profile label (for example: falkordb1, falkordb2-offload)"
        )]
        target_label: Option<String>,
        #[arg(
            long,
            required = false,
            help = "declared memory limit metadata for this target (for example: 32GiB)"
        )]
        memory_limit: Option<String>,
        #[arg(
            long,
            required = false,
            default_value_t = false,
            default_missing_value = "true",
            help = "skip loading graphs and use preloaded graphs from the target endpoint"
        )]
        skip_load_existing: bool,
    },
    #[command(about = "aggregate per-vendor run results into UI summary JSON files")]
    Aggregate {
        #[arg(
            long,
            required = true,
            help = "run results directory (contains subfolders: falkor/ neo4j/ memgraph/)"
        )]
        results_dir: String,
        #[arg(
            long,
            required = false,
            default_value = "ui/public/summaries",
            help = "directory to write UI summary JSON files"
        )]
        out_dir: String,
    },

    #[command(
        about = "aggregate aws-tests/ FalkorDB runs (e.g. graviton vs intel) into a UI summary JSON file"
    )]
    AggregateAwsTests {
        #[arg(
            long,
            required = false,
            default_value = "aws-tests",
            help = "directory containing subfolders with {meta.json,metrics.prom} (e.g. aws-tests/falkor-r8g-2xl/)"
        )]
        aws_tests_dir: String,
        #[arg(
            long,
            required = false,
            default_value = "ui/public/summaries/aws_tests_falkor_graviton_vs_intel.json",
            help = "output path for the UI summary JSON file"
        )]
        out_path: String,
    },

    #[command(
        about = "Run each generated Memgraph query type once against a Memgraph endpoint to detect failing queries"
    )]
    DebugMemgraphQueries {
        #[arg(short, long, value_enum)]
        dataset: crate::scenario::Size,
        #[arg(
            short,
            long,
            help = "endpoint for external Memgraph (e.g., bolt://127.0.0.1:7687)",
            required = true
        )]
        endpoint: String,
        #[arg(
            short,
            long,
            default_value = "small-readonly-memgraph",
            help = "name of json file to load the generated Memgraph queries from"
        )]
        name: String,
    },

    #[command(
        about = "Run each generated Mongo query type once against a Mongo endpoint to detect failing queries"
    )]
    DebugMongoQueries {
        #[arg(short, long, value_enum)]
        dataset: crate::scenario::Size,
        #[arg(
            short,
            long,
            help = "endpoint for external Mongo (e.g., mongodb://127.0.0.1:27017)",
            required = true
        )]
        endpoint: String,
        #[arg(
            short,
            long,
            default_value = "small-readonly-mongo",
            help = "name of json file to load the generated Mongo queries from"
        )]
        name: String,
    },
}

fn parse_write_ratio(val: &str) -> Result<f32, String> {
    match val.parse::<f32>() {
        Ok(value) if (0.0..=1.0).contains(&value) => Ok(value),
        Ok(_) => Err(String::from("Value must be between 0.0 and 1.0")),
        Err(_) => Err(String::from("Invalid float value")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_client_threads_is_global_and_rejects_zero() {
        use clap::Parser;
        // Before the subcommand.
        let cli = Cli::try_parse_from([
            "benchmark",
            "--client-threads",
            "3",
            "generate-auto-complete",
            "bash",
        ])
        .unwrap();
        assert_eq!(cli.client_threads.map(std::num::NonZeroUsize::get), Some(3));
        // Global flags also parse after the subcommand.
        let cli = Cli::try_parse_from([
            "benchmark",
            "generate-auto-complete",
            "bash",
            "--client-threads",
            "1",
        ])
        .unwrap();
        assert_eq!(cli.client_threads.map(std::num::NonZeroUsize::get), Some(1));
        // Absent → None (tokio default).
        let cli = Cli::try_parse_from(["benchmark", "generate-auto-complete", "bash"]).unwrap();
        assert_eq!(cli.client_threads, None);
        // Zero worker threads is impossible; clap's NonZeroUsize parser rejects it.
        assert!(Cli::try_parse_from([
            "benchmark",
            "--client-threads",
            "0",
            "generate-auto-complete",
            "bash",
        ])
        .is_err());
    }
}
