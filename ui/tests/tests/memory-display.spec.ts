import { test, expect } from "@playwright/test";
import {
  canCompareMeasuredMemory,
  computeComparableMemoryAdvantageRatios,
  computeComparableMemoryMinMaxRatio,
  describeMemoryMeasurementScope,
  footprintEntries,
  formatBinaryBytes,
  isCanonicalMemorySource,
  isRamUsageUnavailable,
  legacyUnverifiedEntries,
  parseLegacyRamUsageToMiB,
  parseMeasuredMemory,
  resolveRunMemory,
  toMemoryBarDatum,
  unavailableMemoryAnnotations,
} from "../../app/lib/memoryDisplay";

const valid = (
  overrides: Record<string, unknown> = {}
): Record<string, unknown> => ({
  source: "container-working-set",
  "current-bytes": 100,
  "peak-bytes": 200,
  samples: 5,
  "sample-interval-ms": 2000,
  ...overrides,
});

test.describe("memoryDisplay helper (result.memory contract)", () => {
  test("parseMeasuredMemory accepts complete canonical objects", () => {
    const parsed = parseMeasuredMemory(valid({ source: "process-rss" }));
    expect(parsed).not.toBeNull();
    expect(parsed?.source).toBe("process-rss");
    expect(parsed?.["peak-bytes"]).toBe(200);
    expect(parsed?.["current-bytes"]).toBe(100);
    expect(parsed?.samples).toBe(5);
    expect(parsed?.["sample-interval-ms"]).toBe(2000);
  });

  test("parseMeasuredMemory rejects non-canonical source labels", () => {
    expect(isCanonicalMemorySource("container-working-set")).toBe(true);
    expect(isCanonicalMemorySource("process-rss")).toBe(true);
    expect(isCanonicalMemorySource("jvm-heap")).toBe(false);
    expect(isCanonicalMemorySource("docker")).toBe(false);
    expect(parseMeasuredMemory(valid({ source: "jvm-heap" }))).toBeNull();
    expect(parseMeasuredMemory(valid({ source: "host-rss" }))).toBeNull();
    // Unknown source never charts as measured even if bytes look fine.
    const resolved = resolveRunMemory("neo4j", {
      memory: valid({ source: "jvm-heap" }),
      "ram-usage": "N/A",
    });
    expect(resolved.kind).toBe("unavailable");
    expect(resolved.chartValueMiB).toBeNull();
  });

  test("parseMeasuredMemory requires every field; no defaults", () => {
    expect(parseMeasuredMemory(valid({ "peak-bytes": 0 }))).toBeNull();
    expect(parseMeasuredMemory(valid({ "current-bytes": 0 }))).toBeNull();
    expect(
      parseMeasuredMemory(valid({ "current-bytes": 500, "peak-bytes": 200 }))
    ).toBeNull(); // current > peak
    expect(parseMeasuredMemory(valid({ samples: 0 }))).toBeNull();
    expect(parseMeasuredMemory(valid({ samples: 1.5 }))).toBeNull();
    expect(parseMeasuredMemory(valid({ samples: -2 }))).toBeNull();
    expect(
      parseMeasuredMemory(valid({ "sample-interval-ms": 0 }))
    ).toBeNull();
    expect(
      parseMeasuredMemory(valid({ "sample-interval-ms": -100 }))
    ).toBeNull();
    // Missing fields — do not synthesize interval/samples/current.
    const { samples: _s, ...noSamples } = valid();
    expect(parseMeasuredMemory(noSamples)).toBeNull();
    const { "sample-interval-ms": _i, ...noInterval } = valid();
    expect(parseMeasuredMemory(noInterval)).toBeNull();
    const { "current-bytes": _c, ...noCurrent } = valid();
    expect(parseMeasuredMemory(noCurrent)).toBeNull();
    expect(
      parseMeasuredMemory({
        source: "process-rss",
        "peak-bytes": 100,
      })
    ).toBeNull();
    expect(parseMeasuredMemory(null)).toBeNull();
  });

  test("resolveRunMemory prefers measured peak and never charts base-dataset-bytes", () => {
    const measured = resolveRunMemory("neo4j", {
      memory: valid({
        "current-bytes": 50 * 1024 * 1024,
        "peak-bytes": 80 * 1024 * 1024,
        samples: 10,
      }),
      "ram-usage": "1GB",
      "base-dataset-bytes": 500 * 1024 * 1024,
    });
    expect(measured.kind).toBe("measured");
    expect(measured.peakBytes).toBe(80 * 1024 * 1024);
    expect(measured.chartValueMiB).toBeCloseTo(80, 5);
    expect(measured.baseDatasetBytes).toBe(500 * 1024 * 1024);
    expect(toMemoryBarDatum(measured).memoryMiB).toBeCloseTo(80, 5);

    const legacyOnly = resolveRunMemory("postgres", {
      "ram-usage": "0MB",
      "base-dataset-bytes": 11_362_304,
    });
    expect(legacyOnly.kind).toBe("legacy-unverified");
    // Parseable legacy strings still chart as bars (unverified).
    expect(legacyOnly.chartValueMiB).toBe(0);
    expect(legacyOnly.legacyRamUsage).toBe("0MB");
    expect(toMemoryBarDatum(legacyOnly).memoryMiB).toBe(0);
    expect(legacyOnly.tooltipLines?.some((l) => /unverified/i.test(l))).toBe(
      true
    );

    const legacyMb = resolveRunMemory("falkordb1", { "ram-usage": "465.9MB" });
    expect(legacyMb.kind).toBe("legacy-unverified");
    expect(legacyMb.chartValueMiB).toBeCloseTo(465.9, 5);
    expect(toMemoryBarDatum(legacyMb).memoryMiB).toBeCloseTo(465.9, 5);
    expect(legacyMb.displayLabel).toMatch(/MiB/);

    const na = resolveRunMemory("mongo", { "ram-usage": "N/A" });
    expect(na.kind).toBe("unavailable");
    expect(na.displayLabel).toBe("N/A");
    expect(na.chartValueMiB).toBeNull();
  });

  test("parseLegacyRamUsageToMiB covers common summary formats", () => {
    expect(parseLegacyRamUsageToMiB("465.9MB")).toBeCloseTo(465.9, 5);
    expect(parseLegacyRamUsageToMiB("15MB")).toBe(15);
    expect(parseLegacyRamUsageToMiB("332.5MiB")).toBeCloseTo(332.5, 5);
    expect(parseLegacyRamUsageToMiB("1.37GB")).toBeCloseTo(1.37 * 1024, 5);
    expect(parseLegacyRamUsageToMiB("2.81GiB")).toBeCloseTo(2.81 * 1024, 5);
    expect(parseLegacyRamUsageToMiB("N/A")).toBeNull();
    expect(parseLegacyRamUsageToMiB("")).toBeNull();
    expect(parseLegacyRamUsageToMiB("not-a-size")).toBeNull();
  });

  test("isRamUsageUnavailable treats N/A and blanks as unavailable", () => {
    expect(isRamUsageUnavailable("N/A")).toBe(true);
    expect(isRamUsageUnavailable("n/a")).toBe(true);
    expect(isRamUsageUnavailable("")).toBe(true);
    expect(isRamUsageUnavailable("15MB")).toBe(false);
  });

  test("formatBinaryBytes uses MiB/GiB labels", () => {
    expect(formatBinaryBytes(15 * 1024 * 1024)).toBe("15.0 MiB");
    expect(formatBinaryBytes(1536 * 1024 * 1024)).toMatch(/GiB$/);
  });

  test("comparable ratios require identical source AND sample-interval-ms", () => {
    const same = [
      resolveRunMemory("FalkorDB", {
        memory: valid({
          "current-bytes": 10,
          "peak-bytes": 100,
          samples: 3,
          "sample-interval-ms": 2000,
        }),
      }),
      resolveRunMemory("Neo4j", {
        memory: valid({
          "current-bytes": 20,
          "peak-bytes": 400,
          samples: 3,
          "sample-interval-ms": 2000,
        }),
      }),
    ];
    expect(canCompareMeasuredMemory(same)).toBe(true);
    const ratios = computeComparableMemoryAdvantageRatios(same);
    expect(ratios).not.toBeNull();
    expect(ratios?.[0]?.vendor).toBe("Neo4j");
    expect(ratios?.[0]?.ratio).toBeCloseTo(4, 5);
    expect(computeComparableMemoryMinMaxRatio(same).ratio).toBe(4);

    const mixedSource = [
      resolveRunMemory("FalkorDB", {
        memory: valid({
          source: "container-working-set",
          "current-bytes": 10,
          "peak-bytes": 100,
          samples: 3,
        }),
      }),
      resolveRunMemory("Neo4j", {
        memory: valid({
          source: "process-rss",
          "current-bytes": 20,
          "peak-bytes": 400,
          samples: 3,
        }),
      }),
    ];
    expect(canCompareMeasuredMemory(mixedSource)).toBe(false);
    expect(computeComparableMemoryAdvantageRatios(mixedSource)).toBeNull();

    const mixedInterval = [
      resolveRunMemory("FalkorDB", {
        memory: valid({
          "current-bytes": 10,
          "peak-bytes": 100,
          samples: 3,
          "sample-interval-ms": 2000,
        }),
      }),
      resolveRunMemory("Neo4j", {
        memory: valid({
          "current-bytes": 20,
          "peak-bytes": 400,
          samples: 3,
          "sample-interval-ms": 5000,
        }),
      }),
    ];
    expect(canCompareMeasuredMemory(mixedInterval)).toBe(false);
    expect(computeComparableMemoryAdvantageRatios(mixedInterval)).toBeNull();
    expect(computeComparableMemoryMinMaxRatio(mixedInterval).ratio).toBe(0);
    expect(describeMemoryMeasurementScope(mixedInterval)).toMatch(
      /mixed sample intervals/
    );

    const legacyMix = [
      resolveRunMemory("FalkorDB", { "ram-usage": "100MB" }),
      resolveRunMemory("Neo4j", { "ram-usage": "400MB" }),
    ];
    expect(canCompareMeasuredMemory(legacyMix)).toBe(false);
    expect(computeComparableMemoryAdvantageRatios(legacyMix)).toBeNull();
    expect(computeComparableMemoryMinMaxRatio(legacyMix).ratio).toBe(0);
    expect(legacyUnverifiedEntries(legacyMix)).toHaveLength(2);
    // Bars are still drawn from parseable legacy strings.
    expect(legacyMix.map(toMemoryBarDatum).map((b) => b.memoryMiB)).toEqual([
      100,
      400,
    ]);
    expect(describeMemoryMeasurementScope(legacyMix)).toMatch(/legacy ram-usage/i);
  });

  test("no less-memory marketing claim when Falkor uses equal or more RAM", () => {
    const falkorHigher = [
      resolveRunMemory("FalkorDB", {
        memory: valid({
          "current-bytes": 400,
          "peak-bytes": 400,
          samples: 2,
        }),
      }),
      resolveRunMemory("Neo4j", {
        memory: valid({
          "current-bytes": 100,
          "peak-bytes": 100,
          samples: 2,
        }),
      }),
    ];
    // Comparable set, but Falkor is not leaner — no fractional "less memory" claim.
    expect(canCompareMeasuredMemory(falkorHigher)).toBe(true);
    expect(computeComparableMemoryAdvantageRatios(falkorHigher)).toBeNull();

    const falkorEqual = [
      resolveRunMemory("FalkorDB", {
        memory: valid({
          "current-bytes": 200,
          "peak-bytes": 200,
          samples: 2,
        }),
      }),
      resolveRunMemory("Neo4j", {
        memory: valid({
          "current-bytes": 200,
          "peak-bytes": 200,
          samples: 2,
        }),
      }),
    ];
    expect(computeComparableMemoryAdvantageRatios(falkorEqual)).toBeNull();
  });

  test("unavailableMemoryAnnotations lists only true N/A vendors on partial sets", () => {
    const mixed = [
      resolveRunMemory("FalkorDB", {
        memory: valid({
          "current-bytes": 10,
          "peak-bytes": 100,
          samples: 3,
        }),
      }),
      resolveRunMemory("Neo4j", { "ram-usage": "N/A" }),
      resolveRunMemory("Postgres", {
        "ram-usage": "12MB",
        "base-dataset-bytes": 1024,
      }),
    ];
    const bars = mixed.map(toMemoryBarDatum);
    // Postgres legacy 12MB is chartable — only Neo4j is N/A.
    expect(bars.find((b) => b.vendor === "Postgres")?.memoryMiB).toBe(12);
    const na = unavailableMemoryAnnotations(bars);
    expect(na.map((x) => x.vendor)).toEqual(["Neo4j"]);
    expect(na.every((x) => x.label === "N/A")).toBe(true);
    // Measured row is not annotated as N/A.
    expect(na.find((x) => x.vendor === "FalkorDB")).toBeUndefined();
  });

  test("footprint entries stay separate from RAM chart values", () => {
    const items = [
      resolveRunMemory("postgres", {
        "ram-usage": "N/A",
        "base-dataset-bytes": 2 * 1024 * 1024,
      }),
    ];
    const feet = footprintEntries(items);
    expect(feet).toHaveLength(1);
    expect(feet[0].label).toMatch(/MiB/);
    expect(toMemoryBarDatum(items[0]).memoryMiB).toBeNull();
    expect(describeMemoryMeasurementScope(items)).toMatch(/No chartable RAM/);
  });

  test("scope description labels sampled-peak source", () => {
    const items = [
      resolveRunMemory("FalkorDB", {
        memory: valid({
          source: "process-rss",
          "current-bytes": 10,
          "peak-bytes": 100,
          samples: 4,
          "sample-interval-ms": 2000,
        }),
      }),
    ];
    const scope = describeMemoryMeasurementScope(items);
    expect(scope).toMatch(/process-rss/);
    expect(scope).toMatch(/2000 ms/);
    expect(scope).toMatch(/peak-bytes/);
  });
});
