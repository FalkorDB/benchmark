export interface Latency {
  p50: string;
  p95: string;
  p99: string;
}

export interface LatencyHistogram {
  "buckets-ms": number[];
  "cumulative-counts": number[];
  count: number;
}

export interface OpsBreakdown {
  "by-query": Record<string, number>;
  "by-spawn": Record<string, number>;
}

export interface SpawnStats {
  min: number;
  max: number;
  p50: number;
  p95: number;
  "max-min-ratio": number;
  cv: number;
}

export interface TelemetryBreakdown {
  "wait-ms": number;
  "exec-ms": number;
  "report-ms": number;
}

/**
 * Optional canonical RAM sample from the benchmark aggregator.
 * peak-bytes is the only value suitable for RAM bar charts / efficiency claims.
 * source is typically "container-working-set" or "process-rss".
 */
export interface MeasuredMemory {
  source: string;
  "current-bytes": number;
  "peak-bytes": number;
  samples: number;
  /** Usually 2000 (periodic sampler interval). */
  "sample-interval-ms": number;
}

export interface Result {
  "deadline-offset": string;
  "actual-messages-per-second": number;
  latency: Latency;
  "avg-latency-ms"?: number;
  "latency-histogram"?: LatencyHistogram;
  "elapsed-ms"?: number;
  "cpu-usage": number;
  /**
   * Legacy / display string. "N/A" when canonical memory is unavailable.
   * Must not be used for comparable RAM efficiency ratios when untyped/historical.
   */
  "ram-usage": string;
  /**
   * Measured process/container RAM (preferred). When present, dashboard RAM charts
   * use peak-bytes + source; never substitute base-dataset-bytes for this.
   */
  memory?: MeasuredMemory;
  /** Store/dataset footprint estimate — not process/container RAM. */
  "base-dataset-bytes"?: number;
  errors: number;
  "successful-requests": number;
  operations?: OpsBreakdown;
  "spawn-stats"?: SpawnStats;
  // Present in aggregated summaries / newer result formats
  histogram_for_type?: Record<string, number[]>;
  histogram_for_type_by_size?: Record<string, Record<string, number[]>>;
  telemetry_for_type?: Record<string, TelemetryBreakdown>;
}

export interface Run {
  vendor: string;
  "engine-version"?: string;
  "read-write-ratio": number;
  clients: number;
  platform: string;
  "target-messages-per-second": number;
  edges: number;
  relationships: number;
  "started-at-epoch-secs"?: number;
  result: Result;
}

export interface UnrealisticData {
  vendor: string;
  histogram_for_type: Record<string, number[]>;
  memory: string;
}

export interface PlatformDetails {
  cpu: string;
  ram: string;
  storage: string;
}

export interface Platforms {
  [key: string]: PlatformDetails;
}

export interface BenchmarkData {
  runs: Run[];
  unrealstic?: UnrealisticData[];
  // Historical files used different shapes here (array vs map), and summaries omit it.
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  platforms?: any;
}

export interface ApiResponse {
  result: {
    data: BenchmarkData;
  };
}
