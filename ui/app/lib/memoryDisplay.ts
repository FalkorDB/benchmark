/**
 * Dashboard helpers for the optional `result.memory` measured-RAM contract.
 *
 * Canonical RAM is preferred when every contract field is present and valid:
 * source ∈ {container-working-set, process-rss}, positive peak/current bytes with
 * current ≤ peak, positive integer samples, positive finite sample-interval-ms.
 * Incomplete objects are never completed with defaults.
 *
 * Legacy `ram-usage` strings are still charted as bars when parseable so the
 * dashboard always shows visual bars, but they remain legacy/unverified and are
 * never used for efficiency ratio claims. `base-dataset-bytes` is footprint only.
 */

export type CanonicalMemorySource = "container-working-set" | "process-rss";

export type MemorySource = CanonicalMemorySource;

export const CANONICAL_MEMORY_SOURCES: readonly CanonicalMemorySource[] = [
  "container-working-set",
  "process-rss",
] as const;

export interface MeasuredMemory {
  source: CanonicalMemorySource;
  "current-bytes": number;
  "peak-bytes": number;
  samples: number;
  "sample-interval-ms": number;
}

export type MemoryKind = "measured" | "legacy-unverified" | "unavailable";

export interface ResolvedMemory {
  vendor: string;
  kind: MemoryKind;
  /** Measurement source when kind === "measured". */
  source?: CanonicalMemorySource;
  peakBytes?: number;
  currentBytes?: number;
  samples?: number;
  sampleIntervalMs?: number;
  /**
   * Chart Y value in MiB when a bar can be drawn (measured peak or parseable
   * legacy ram-usage). null => truly unavailable (N/A / unparseable).
   */
  chartValueMiB: number | null;
  /** Human label for the measured, legacy, or unavailable value. */
  displayLabel: string;
  /** Raw legacy ram-usage string when present and not a canonical N/A placeholder. */
  legacyRamUsage?: string;
  /** Separate non-RAM footprint estimate (store/dataset size). */
  baseDatasetBytes?: number;
  /** Multi-line tooltip detail for the memory bar. */
  tooltipLines?: string[];
}

export interface MemoryBarDatum {
  vendor: string;
  /** null means unavailable — chart must not invent a fake RAM value. */
  memoryMiB: number | null;
  kind: MemoryKind;
  source?: string;
  displayLabel: string;
  /** Extra hover detail (source, samples, legacy caveat, etc.). */
  tooltipLines?: string[];
}

export interface MemoryComparisonRatio {
  vendor: string;
  /** other_peak / falkor_peak; only emitted when > 1 (Falkor uses strictly less RAM). */
  ratio: number;
}

const FALKORDB_VENDOR_KEYS = new Set([
  "falkordb",
  "falkor",
  "falkordb1",
  "falkordb-c",
  "falkordb2",
  "falkordb-rs",
]);

const isFalkorDbVendor = (vendor: string): boolean =>
  FALKORDB_VENDOR_KEYS.has((vendor ?? "").toString().trim().toLowerCase());

const isPositiveFinite = (n: unknown): n is number =>
  typeof n === "number" && Number.isFinite(n) && n > 0;

/** Positive integer (samples count). Rejects floats and non-numbers. */
const isPositiveInteger = (n: unknown): n is number =>
  typeof n === "number" && Number.isInteger(n) && n > 0;

export function isCanonicalMemorySource(
  source: unknown
): source is CanonicalMemorySource {
  return (
    typeof source === "string" &&
    (CANONICAL_MEMORY_SOURCES as readonly string[]).includes(source.trim())
  );
}

/** True when ram-usage is missing, blank, or the explicit unavailable sentinel. */
export function isRamUsageUnavailable(ramUsage: unknown): boolean {
  if (ramUsage === undefined || ramUsage === null) return true;
  const s = String(ramUsage).trim();
  if (!s) return true;
  return s.toUpperCase() === "N/A";
}

/**
 * Parse optional `result.memory`. All contract fields are mandatory; invalid,
 * incomplete, or non-canonical-source objects are absent (never zero RAM, never
 * filled in with defaults).
 */
export function parseMeasuredMemory(raw: unknown): MeasuredMemory | null {
  if (!raw || typeof raw !== "object") return null;
  const obj = raw as Record<string, unknown>;

  const sourceRaw = obj.source;
  if (!isCanonicalMemorySource(sourceRaw)) return null;
  const source = sourceRaw.trim() as CanonicalMemorySource;

  const peak = obj["peak-bytes"];
  const current = obj["current-bytes"];
  const samples = obj.samples;
  const interval = obj["sample-interval-ms"];

  if (!isPositiveFinite(peak)) return null;
  if (!isPositiveFinite(current)) return null;
  if (current > peak) return null;
  if (!isPositiveInteger(samples)) return null;
  if (!isPositiveFinite(interval)) return null;

  return {
    source,
    "peak-bytes": peak,
    "current-bytes": current,
    samples,
    "sample-interval-ms": interval,
  };
}

/** Format byte counts with binary MiB/GiB labels (never market GB for RAM bars). */
export function formatBinaryBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "N/A";
  const mib = bytes / (1024 * 1024);
  return formatMiB(mib);
}

/** Format an already-converted MiB quantity with MiB/GiB labels. */
export function formatMiB(mib: number): string {
  if (!Number.isFinite(mib) || mib < 0) return "N/A";
  if (mib >= 1024) {
    const gib = mib / 1024;
    const text = gib >= 10 ? gib.toFixed(1) : gib.toFixed(2);
    return `${text} GiB`;
  }
  if (mib >= 10) return `${mib.toFixed(1)} MiB`;
  if (mib >= 1) return `${mib.toFixed(2)} MiB`;
  if (mib === 0) return "0 MiB";
  // Sub-MiB positive values: still show fractional MiB rather than claiming 0.
  return `${mib.toFixed(3)} MiB`;
}

export function bytesToMiB(bytes: number): number {
  return bytes / (1024 * 1024);
}

/**
 * Parse legacy ram-usage display strings into MiB for bar charts.
 * Accepts MB/MiB/GB/GiB/KB/KiB/B (decimal MB/GB treated as 10^n for historical
 * strings; binary MiB/GiB when the unit is explicit). Returns null when blank,
 * N/A, or unparseable — never invents a value.
 */
export function parseLegacyRamUsageToMiB(ramUsage: unknown): number | null {
  if (ramUsage === undefined || ramUsage === null) return null;
  if (isRamUsageUnavailable(ramUsage)) return null;
  const raw = String(ramUsage).trim();
  const match = raw.match(
    /^([+-]?(?:\d+(?:[.,]\d+)?|\.[\d]+))\s*([a-zA-Z]+)?$/
  );
  if (!match) return null;

  const amount = parseFloat(match[1].replace(",", "."));
  if (!Number.isFinite(amount) || amount < 0) return null;

  const unit = (match[2] ?? "MiB").toLowerCase();
  switch (unit) {
    case "b":
    case "byte":
    case "bytes":
      return amount / (1024 * 1024);
    case "k":
    case "kb":
    case "kib":
      return amount / 1024;
    case "m":
    case "mb":
    case "mib":
      return amount;
    case "g":
    case "gb":
    case "gib":
      return amount * 1024;
    case "t":
    case "tb":
    case "tib":
      return amount * 1024 * 1024;
    default:
      return null;
  }
}

export type RunMemoryInput = {
  memory?: unknown;
  "ram-usage"?: unknown;
  "base-dataset-bytes"?: unknown;
  /** Legacy unrealistic-entry memory string (same treatment as ram-usage). */
  legacyMemory?: unknown;
};

/**
 * Resolve how a run should present RAM for the dashboard.
 * Measured peak-bytes always wins. Parseable legacy ram-usage still yields a
 * chart bar (unverified). base-dataset-bytes is attached only as footprint.
 * Unknown/non-canonical memory.source never becomes measured (falls through).
 */
export function resolveRunMemory(
  vendor: string,
  input: RunMemoryInput | null | undefined
): ResolvedMemory {
  const baseRaw = input?.["base-dataset-bytes"];
  const baseDatasetBytes = isPositiveFinite(baseRaw) ? baseRaw : undefined;

  const measured = parseMeasuredMemory(input?.memory);
  if (measured) {
    const peakBytes = measured["peak-bytes"];
    const chartValueMiB = bytesToMiB(peakBytes);
    const displayLabel = formatBinaryBytes(peakBytes);
    const tooltipLines = [
      `Sampled peak: ${displayLabel}`,
      `Source: ${measured.source}`,
      `Current: ${formatBinaryBytes(measured["current-bytes"])}`,
      `Samples: ${measured.samples} @ ${measured["sample-interval-ms"]} ms`,
    ];
    return {
      vendor,
      kind: "measured",
      source: measured.source,
      peakBytes,
      currentBytes: measured["current-bytes"],
      samples: measured.samples,
      sampleIntervalMs: measured["sample-interval-ms"],
      chartValueMiB,
      displayLabel,
      baseDatasetBytes,
      tooltipLines,
    };
  }

  const legacyCandidate =
    input?.["ram-usage"] ?? input?.legacyMemory ?? undefined;
  const legacy =
    typeof legacyCandidate === "string" ? legacyCandidate.trim() : "";

  if (legacy && !isRamUsageUnavailable(legacy)) {
    const parsedMiB = parseLegacyRamUsageToMiB(legacy);
    const displayLabel =
      parsedMiB === null ? legacy : formatMiB(parsedMiB);
    const tooltipLines = [
      `Reported value: ${legacy}`,
      parsedMiB === null
        ? "Could not parse legacy ram-usage into a bar value"
        : `Charted as: ${displayLabel}`,
      "Legacy / unverified ram-usage (not a sampled peak)",
      "Not used for RAM efficiency ratio claims",
    ];
    return {
      vendor,
      kind: "legacy-unverified",
      // Still draw a bar whenever the legacy string is parseable.
      chartValueMiB: parsedMiB,
      displayLabel: parsedMiB === null ? "N/A" : displayLabel,
      legacyRamUsage: legacy,
      baseDatasetBytes,
      tooltipLines,
    };
  }

  return {
    vendor,
    kind: "unavailable",
    chartValueMiB: null,
    displayLabel: "N/A",
    baseDatasetBytes,
    tooltipLines: [
      "Measured RAM peak unavailable (N/A)",
      "No parseable legacy ram-usage string either",
    ],
  };
}

export function toMemoryBarDatum(resolved: ResolvedMemory): MemoryBarDatum {
  return {
    vendor: resolved.vendor,
    // Chart measured peaks and parseable legacy values; leave true N/A as null.
    memoryMiB:
      resolved.chartValueMiB === null || resolved.chartValueMiB === undefined
        ? null
        : resolved.chartValueMiB,
    kind: resolved.kind,
    source: resolved.source,
    displayLabel: resolved.displayLabel,
    tooltipLines: resolved.tooltipLines,
  };
}

/**
 * Vendors without any chartable value — for per-bar N/A captions when Chart.js
 * skips null datalabels on a mixed available/unavailable set.
 */
export function unavailableMemoryAnnotations(
  items: Array<ResolvedMemory | MemoryBarDatum>
): { vendor: string; label: string }[] {
  return items
    .filter((i) => {
      const miB =
        "chartValueMiB" in i
          ? i.chartValueMiB
          : (i as MemoryBarDatum).memoryMiB;
      return miB === null || miB === undefined;
    })
    .map((i) => ({
      vendor: i.vendor,
      label: i.displayLabel || "N/A",
    }));
}

/**
 * Comparable claimed-RAM set: every entry is measured with positive peak, and all
 * share the exact same canonical source AND sample-interval-ms. Otherwise no
 * marketing efficiency ratio.
 */
export function canCompareMeasuredMemory(items: ResolvedMemory[]): boolean {
  if (!items.length) return false;
  if (!items.every((i) => i.kind === "measured")) return false;
  if (!items.every((i) => isPositiveFinite(i.peakBytes))) return false;
  if (!items.every((i) => isCanonicalMemorySource(i.source))) return false;
  if (!items.every((i) => isPositiveFinite(i.sampleIntervalMs))) return false;

  const sources = new Set(
    items.map((i) => (i.source ?? "").toString().trim()).filter(Boolean)
  );
  if (sources.size !== 1) return false;

  const intervals = new Set(items.map((i) => i.sampleIntervalMs as number));
  return intervals.size === 1;
}

/**
 * FalkorDB-vs-others memory advantage (other_peak / falkor_peak) when the set is
 * fully comparable. Only ratios strictly greater than 1 are returned (Falkor uses
 * less RAM). If Falkor uses equal or more RAM than every peer, returns null —
 * never a fractional "less memory" marketing claim.
 */
export function computeComparableMemoryAdvantageRatios(
  items: ResolvedMemory[]
): MemoryComparisonRatio[] | null {
  if (!canCompareMeasuredMemory(items)) return null;

  const falkor = items.find(
    (i) => isFalkorDbVendor(i.vendor) && isPositiveFinite(i.peakBytes)
  );
  if (!falkor || !isPositiveFinite(falkor.peakBytes)) return null;

  const ratios = items
    .filter((i) => !isFalkorDbVendor(i.vendor) && isPositiveFinite(i.peakBytes))
    .map((i) => ({
      vendor: i.vendor,
      ratio: (i.peakBytes as number) / (falkor.peakBytes as number),
    }))
    .filter((r) => Number.isFinite(r.ratio) && r.ratio > 1);

  return ratios.length ? ratios : null;
}

/** Min/max generic ratio only when the set is fully comparable; else 0 (no claim). */
export function computeComparableMemoryMinMaxRatio(
  items: ResolvedMemory[]
): { maxMiB: number; minMiB: number; ratio: number } {
  if (!canCompareMeasuredMemory(items)) {
    return { maxMiB: 0, minMiB: 0, ratio: 0 };
  }
  const values = items
    .map((i) => i.chartValueMiB)
    .filter((v): v is number => typeof v === "number" && Number.isFinite(v) && v > 0);
  if (!values.length) return { maxMiB: 0, minMiB: 0, ratio: 0 };
  const maxMiB = Math.max(...values);
  const minMiB = Math.min(...values);
  const ratio = minMiB > 0 ? Math.round(maxMiB / minMiB) : 0;
  return { maxMiB, minMiB, ratio };
}

/** Human-readable scope line for the memory chart header. */
export function describeMemoryMeasurementScope(
  items: ResolvedMemory[]
): string {
  const measured = items.filter((i) => i.kind === "measured");
  const legacyCharted = items.filter(
    (i) =>
      i.kind === "legacy-unverified" &&
      i.chartValueMiB !== null &&
      i.chartValueMiB !== undefined
  );

  if (!measured.length) {
    if (legacyCharted.length) {
      return "Bars use legacy ram-usage strings (unverified). Hover a bar for details — not used for RAM efficiency claims.";
    }
    return "No chartable RAM value for the selected runs (need result.memory or a parseable ram-usage string).";
  }

  const sources = Array.from(
    new Set(measured.map((i) => i.source).filter(Boolean))
  ) as string[];
  const sourceText =
    sources.length === 1
      ? sources[0]
      : sources.length > 1
        ? `mixed sources (${sources.join(", ")})`
        : "unknown source";

  const intervals = Array.from(
    new Set(
      measured
        .map((i) => i.sampleIntervalMs)
        .filter((n): n is number => typeof n === "number" && n > 0)
    )
  );
  const intervalText =
    intervals.length === 1
      ? ` every ${intervals[0]} ms`
      : intervals.length > 1
        ? " (mixed sample intervals — not comparable)"
        : "";

  const samples = measured.map((i) => i.samples ?? 0);
  const minSamples = Math.min(...samples);
  const sampleNote =
    minSamples > 0 ? `; ≥${minSamples} sample(s) per run` : "";

  const legacyNote = legacyCharted.length
    ? " Some bars use legacy ram-usage (unverified)."
    : "";

  return `Sampled peak RAM (${sourceText})${intervalText}${sampleNote}. Bars use peak-bytes when measured.${legacyNote}`;
}

export function footprintEntries(
  items: ResolvedMemory[]
): { vendor: string; bytes: number; label: string }[] {
  return items
    .filter((i) => isPositiveFinite(i.baseDatasetBytes))
    .map((i) => ({
      vendor: i.vendor,
      bytes: i.baseDatasetBytes as number,
      label: formatBinaryBytes(i.baseDatasetBytes as number),
    }));
}

export function legacyUnverifiedEntries(
  items: ResolvedMemory[]
): { vendor: string; ramUsage: string }[] {
  return items
    .filter((i) => i.kind === "legacy-unverified" && i.legacyRamUsage)
    .map((i) => ({ vendor: i.vendor, ramUsage: i.legacyRamUsage as string }));
}
