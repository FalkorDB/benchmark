"use client";

import { AppSidebar } from "@/components/ui/app-sidebar";
import { SidebarInset, SidebarProvider, useSidebar } from "@/components/ui/sidebar";
import { FileDown, SlidersHorizontal } from "lucide-react";
import FooterComponent from "./footer";
import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { BenchmarkData, Run } from "../types/benchmark";
import { useToast } from "@/hooks/use-toast";
import HorizontalBarChart from "./HorizontalBarChart";
import VerticalBarChart from "./VerticalBarChart";
import MemoryBarChart from "./MemoryBarChart";
import { exportDashboardToPdf } from "../lib/export-dashboard-pdf";
import { normalizeVendor } from "../lib/vendorColors";
import {
  computeComparableMemoryAdvantageRatios,
  computeComparableMemoryMinMaxRatio,
  describeMemoryMeasurementScope,
  footprintEntries,
  legacyUnverifiedEntries,
  resolveRunMemory,
  toMemoryBarDatum,
  type ResolvedMemory,
} from "../lib/memoryDisplay";
type RunsManifest = Record<string, { filename: string; timestamp: number }[]>;

const filterDataByVendors = (
  data: BenchmarkData,
  allowedVendors: string[] | null
): BenchmarkData => {
  if (!allowedVendors?.length) return data;
  return {
    ...data,
    runs: (data.runs ?? []).filter((r) =>
      allowedVendors.includes(r.vendor?.toLowerCase())
    ),
    unrealstic: (data.unrealstic ?? []).filter((u) =>
      allowedVendors.includes(u.vendor?.toLowerCase())
    ),
  };
};

const hasValidRunResult = (run: unknown): run is Run => {
  if (!run || typeof run !== "object") return false;
  const candidate = run as Partial<Run>;
  return (
    typeof candidate.vendor === "string" &&
    candidate.vendor.length > 0 &&
    Boolean(candidate.result && typeof candidate.result === "object")
  );
};

// Any FalkorDB variant (standard/Rust, or platform-labeled aws-tests entries) that should act
// as the "baseline" engine when building per-engine comparison tag lines.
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

type VendorValue = { vendor: string; value: number };

/**
 * Compare FalkorDB against every other engine present, returning one ratio per engine so tag
 * lines can read "Nx faster than Neo4j, Mx faster than Postgres" instead of an unattributed
 * min/max ratio across an arbitrary set of engines (ambiguous once more than 2 are shown, e.g.
 * on the multi-engine dashboard). `higherIsBetter` controls the ratio direction so it always
 * reads as "FalkorDB is Nx <better>". Returns null when FalkorDB isn't present or there's
 * nothing else to compare against, so callers can fall back to a generic ratio.
 */
const computeFalkordbRatios = (
  items: VendorValue[],
  higherIsBetter: boolean
): { vendor: string; ratio: number }[] | null => {
  const falkor = items.find(
    (i) => isFalkorDbVendor(i.vendor) && Number.isFinite(i.value) && i.value > 0
  );
  if (!falkor) return null;

  const ratios = items
    .filter(
      (i) => !isFalkorDbVendor(i.vendor) && Number.isFinite(i.value) && i.value > 0
    )
    .map((i) => ({
      vendor: i.vendor,
      ratio: higherIsBetter ? falkor.value / i.value : i.value / falkor.value,
    }))
    .filter((r) => Number.isFinite(r.ratio) && r.ratio > 0);

  return ratios.length ? ratios : null;
};

const joinWithAnd = (parts: string[]): string => {
  if (parts.length <= 1) return parts.join("");
  if (parts.length === 2) return `${parts[0]} and ${parts[1]}`;
  return `${parts.slice(0, -1).join(", ")}, and ${parts[parts.length - 1]}`;
};

/** Renders e.g. "3x faster than Neo4j, 5x faster than Postgres, and 2x faster than Mongo". */
const formatFalkordbComparison = (
  ratios: { vendor: string; ratio: number }[],
  suffix: string
): string =>
  joinWithAnd(
    ratios.map(({ vendor, ratio }) => `${Math.round(ratio)}x ${suffix} ${vendor}`)
  );

type DashboardProps = {
  dataUrl?: string;
  initialSelectedOptions?: Partial<Record<string, string[]>>;
  initialData?: BenchmarkData | null;
  initialManifest?: RunsManifest;
  /**
   * If provided, the dashboard will only show these vendors in the UI (and will
   * ignore any other vendors present in the data file).
   */
  comparisonVendors?: string[];
  /**
   * Hides hardware controls/indicators and ignores hardware filtering when true.
   */
  hideHardware?: boolean;
  /**
   * Keeps the dashboard constrained to viewport height when true.
   * Set false for long-form pages that stack additional sections.
   */
  fullHeight?: boolean;
  /**
   * Renders the left filter sidebar when true.
   * Disable for focused pages that need full-width content.
   */
  showSidebar?: boolean;
  /**
   * Renders the "Select Run History" past-run picker when true. Defaults to
   * false since public-facing dashboards should only show the curated
   * default result set, not arbitrary historical runs.
   */
  showRunHistory?: boolean;
};

const DEFAULT_SELECTED_OPTIONS: Record<string, string[]> = {
  "Workload Type": ["concurrent"],
  Vendors: ["falkordb", "neo4j", "memgraph", "postgres", "mongo", "tigergraph"],
  Clients: ["40"],
  Throughput: ["2500"],
  Hardware: ["arm"],
  Queries: ["aggregate_expansion_4_with_filter"],
};

function MobileFiltersBar() {
  const { toggleSidebar } = useSidebar();
  return (
    <button
      type="button"
      onClick={toggleSidebar}
      aria-label="Open filters and options"
      className="md:hidden sticky top-0 z-30 flex w-full items-center gap-2 border-b border-gray-200/60 bg-[#F7F3EF] px-4 py-3 text-left font-space active:bg-gray-200/60"
    >
      <SlidersHorizontal className="size-5 shrink-0" />
      <span className="text-sm font-semibold">Filters &amp; Options</span>
      <span className="ml-auto text-xs font-medium text-gray-500">Tap to open</span>
    </button>
  );
}

export default function DashBoard({
  dataUrl = "/resultData.json",
  initialSelectedOptions,
  initialData = null,
  initialManifest,
  comparisonVendors,
  hideHardware = false,
  fullHeight = true,
  showSidebar = true,
  showRunHistory = false,
}: DashboardProps) {
  const allowedVendors = useMemo(() => {
    const v = (comparisonVendors ?? [])
      .map((x) => x.toLowerCase())
      .filter(Boolean);
    return v.length ? v : null;
  }, [comparisonVendors]);
  const [activeUrl, setActiveUrl] = useState(dataUrl);
  const [data, setData] = useState<BenchmarkData | null>(() =>
    initialData ? filterDataByVendors(initialData, allowedVendors) : null
  );
  const { toast } = useToast();
  const exportRootRef = useRef<HTMLDivElement | null>(null);
  const [isExportingPdf, setIsExportingPdf] = useState(false);
  const [exportProgress, setExportProgress] = useState<string | null>(null);
  const [gridKey, setGridKey] = useState(0);
  const [p99SingleRatio, setP99SingleRatio] = useState<number | null>(null);
  const [filteredResults, setFilteredResults] = useState<Run[]>([]);
  const [latencyStats, setLatencyStats] = useState({
    p50: { minValue: 0, maxValue: 0, ratio: 0 },
    p95: { minValue: 0, maxValue: 0, ratio: 0 },
    p99: { minValue: 0, maxValue: 0, ratio: 0 },
  });
  const [filteredUnrealistic, setFilteredUnrealistic] = useState<
    {
      vendor: string;
      histogram: number[];
      /** Legacy unrealistic memory string (unverified). */
      memory: string;
      ramUsage?: string;
      measuredMemory?: unknown;
      baseDatasetBytes?: number;
    }[]
  >([]);
  const [didInitFromData, setDidInitFromData] = useState(false);
  const [loadedDataUrl, setLoadedDataUrl] = useState<string | null>(() =>
    initialData ? dataUrl : null
  );

  const [manifest, setManifest] = useState<RunsManifest>(initialManifest ?? {});
  const validRuns = useMemo(
    () => (data?.runs ?? []).filter((run) => hasValidRunResult(run)),
    [data]
  );

  useEffect(() => {
    if (Object.keys(manifest).length > 0) return;
    const fetchManifest = async () => {
      try {
        const response = await fetch("/summaries/manifest.json");
        if (response.ok) {
          const json = await response.json();
          setManifest(json);
        }
      } catch (e) {
        console.error("Failed to load past runs manifest", e);
      }
    };
    fetchManifest();
  }, [manifest]);

  useEffect(() => {
    setActiveUrl(dataUrl);
    setData(initialData ? filterDataByVendors(initialData, allowedVendors) : null);
    setLoadedDataUrl(initialData ? dataUrl : null);
    setDidInitFromData(false);
  }, [dataUrl, initialData, allowedVendors]);

  const baseFileName = useMemo(() => {
    if (!dataUrl) return "";
    const parts = dataUrl.split("/");
    return parts[parts.length - 1];
  }, [dataUrl]);

  const pastRuns = useMemo(() => {
    return manifest[baseFileName] || [];
  }, [manifest, baseFileName]);

  const formatRunTimestamp = useCallback((timestamp: number) => {
    if (!Number.isFinite(timestamp)) return "unknown time";
    const date = new Date(timestamp * 1000);
    if (Number.isNaN(date.getTime())) return "unknown time";
    return date.toLocaleString();
  }, []);

  const [selectedOptions, setSelectedOptions] = React.useState<
    Record<string, string[]>
  >(() => {
    const next: Record<string, string[]> = {
      ...DEFAULT_SELECTED_OPTIONS,
      ...(initialSelectedOptions ?? {}),
    } as Record<string, string[]>;

    // If this page compares a specific set of vendors, lock the vendor selection to those.
    if (allowedVendors?.length) {
      next["Vendors"] = allowedVendors;
    }

    return next;
  });


  useEffect(() => {
    if (loadedDataUrl === activeUrl && data) return;
    let cancelled = false;
    const urlForRequest = activeUrl;

    const fetchData = async () => {
      try {
        const response = await fetch(urlForRequest);
        if (!response.ok)
          throw new Error(`HTTP error! status: ${response.status}`);

        const json = (await response.json()) as BenchmarkData;

        if (cancelled) return;

        setData(filterDataByVendors(json, allowedVendors));
        setLoadedDataUrl(urlForRequest);
      } catch (error) {
        if (cancelled) return;
        setLoadedDataUrl(null);
        toast({
          title: "Error fetching data",
          description: error instanceof Error ? error.message : "Unknown error",
          variant: "destructive",
        });
      }
    };

    fetchData();

    return () => {
      cancelled = true;
    };
  }, [activeUrl, allowedVendors, toast, loadedDataUrl, data]);

  const availableQueries = useMemo(() => {
    if (!data) return [];

    const queriesFromUnrealistic = (data.unrealstic ?? [])
      .flatMap((u) => Object.keys(u.histogram_for_type ?? {}))
      .filter(Boolean);

    const queriesFromRuns = validRuns
      .flatMap((r) => Object.keys(r.result?.histogram_for_type ?? {}))
      .filter(Boolean);

    return Array.from(
      new Set([...queriesFromUnrealistic, ...queriesFromRuns])
    ).sort();
  }, [data, validRuns]);

  // On first load of a summary file, auto-pick filters that match the data.
  useEffect(() => {
    if (didInitFromData || loadedDataUrl !== activeUrl || !validRuns.length) return;

    const vendors = allowedVendors?.length
      ? allowedVendors
      : Array.from(
          new Set(
            validRuns
              .map((r) => r.vendor?.toString().toLowerCase())
              .filter(Boolean)
          )
        );
    const clients = Array.from(
      new Set(validRuns.map((r) => String(r.clients)).filter(Boolean))
    );
    const throughputs = Array.from(
      new Set(
        validRuns
          .map((r) => String(r["target-messages-per-second"]))
          .filter(Boolean)
      )
    );
    const hardware = hideHardware
      ? []
      : Array.from(
          new Set(validRuns.map((r) => r.platform?.toLowerCase()).filter(Boolean))
        );

    const queries = availableQueries;

    setSelectedOptions((prev) => {
      const next = { ...prev };

      // Only overwrite if current selection doesn't intersect available values.
      const replaceIfNoMatch = (
        key: string,
        available: string[],
        normalize?: (v: string) => string
      ) => {
        const current = next[key] ?? [];
        const norm = normalize ?? ((v: string) => v);
        const hasMatch = current.some((c) =>
          available.some((a) => norm(a) === norm(c))
        );
        if (!hasMatch && available.length) {
          next[key] = [available[0]];
        }
      };

      // For vendor selection, default to showing *all* vendors present in the file.
      // This is important for aws-tests comparisons (two runs) and prevents auto-picking only the first vendor.
      if (vendors.length) {
        const current = next["Vendors"] ?? [];
        const hasMatch = current.some((c) => vendors.some((a) => a === c));
        if (!hasMatch) next["Vendors"] = vendors;
      }

      replaceIfNoMatch("Queries", queries);

      replaceIfNoMatch("Clients", clients);
      replaceIfNoMatch("Throughput", throughputs);
      
      if (!hideHardware) {
        // For hardware selection, default to showing *all* hardwares present in the file if no match.
        if (hardware.length) {
          const current = next["Hardware"] ?? [];
          const hasMatch = current.some((c) => hardware.some((a) => a === c));
          if (!hasMatch) {
            next["Hardware"] = hardware;
          }
        } else {
          replaceIfNoMatch("Hardware", hardware);
        }
      }

      return next;
    });

    setDidInitFromData(true);
  }, [validRuns, didInitFromData, loadedDataUrl, activeUrl, allowedVendors, availableQueries, hideHardware]);

  const handleSideBarSelection = (groupTitle: string, optionId: string) => {
    setSelectedOptions((prev) => {
      const groupSelections = prev[groupTitle] || [];

      if (groupTitle === "Vendors") {
        // If this page is restricted to a specific vendor set, ignore toggles outside it.
        if (
          allowedVendors?.length &&
          !allowedVendors.includes(optionId.toLowerCase())
        ) {
          return prev;
        }

        const updatedSelections = groupSelections.includes(optionId)
          ? groupSelections.filter((id) => id !== optionId)
          : [...groupSelections, optionId];

        // Never allow an empty vendor selection.
        if (updatedSelections.length === 0) {
          return prev;
        }

        return {
          ...prev,
          [groupTitle]: updatedSelections,
        };
      }

      if (groupTitle === "Hardware") {
        const updatedSelections = groupSelections.includes(optionId)
          ? groupSelections.filter((id) => id !== optionId)
          : [...groupSelections, optionId];

        // Never allow an empty hardware selection.
        if (updatedSelections.length === 0) {
          return prev;
        }

        return {
          ...prev,
          [groupTitle]: updatedSelections,
        };
      }

      return {
        ...prev,
        [groupTitle]: [optionId],
      };
    });
  };

  const handleExportPdf = useCallback(async () => {
    const root = exportRootRef.current;
    if (!root) {
      toast({
        title: "Nothing to export",
        description: "Dashboard charts are not ready yet.",
        variant: "destructive",
      });
      return;
    }
    if (isExportingPdf) return;

    setIsExportingPdf(true);
    setExportProgress("Starting…");
    const previousOptions = selectedOptions;

    try {
      const selectWorkload = async (workload: "concurrent" | "single") => {
        setSelectedOptions((prev) => ({
          ...prev,
          "Workload Type": [workload],
        }));
        // Allow React to re-render charts for the new workload.
        await new Promise((r) => setTimeout(r, 400));
      };
      const selectQuery = async (queryName: string) => {
        setSelectedOptions((prev) => ({
          ...prev,
          Queries: [queryName],
        }));
        await new Promise((r) => setTimeout(r, 350));
      };

      const base =
        activeUrl.replace("/summaries/", "").replace(/\.json$/i, "") ||
        "benchmark-dashboard";

      await exportDashboardToPdf({
        root,
        title: "Graph Database Performance Benchmarks",
        subtitle: `Summary: ${activeUrl}`,
        fileBaseName: `benchmark-${base}`,
        // Export every query histogram (no A–D truncation).
        queryNames: availableQueries,
        maxQueries: availableQueries.length || undefined,
        selectWorkload,
        selectQuery: availableQueries.length ? selectQuery : undefined,
        onProgress: (msg) => setExportProgress(msg),
      });

      toast({
        title: "PDF exported",
        description: availableQueries.length
          ? `Saved multi-page PDF (concurrent overview + 1 memory chart + all ${availableQueries.length} query latency histograms).`
          : "Saved multi-page PDF of the current dashboard charts.",
      });
    } catch (error) {
      console.error("PDF export failed", error);
      toast({
        title: "PDF export failed",
        description:
          error instanceof Error
            ? error.message
            : typeof error === "string"
              ? error
              : "Unknown error — check the browser console for details",
        variant: "destructive",
      });
    } finally {
      // Restore user filter selection after export walk.
      setSelectedOptions(previousOptions);
      setIsExportingPdf(false);
      setExportProgress(null);
    }
  }, [
    activeUrl,
    availableQueries,
    isExportingPdf,
    selectedOptions,
    toast,
  ]);

  // filter unrealistic (single-workload) data
  // Preferred source: data.unrealstic (legacy file format)
  // Fallback source: runs[].result.histogram_for_type (aggregated summaries)
  useEffect(() => {
    if (!data || !selectedOptions.Queries?.length) {
      setFilteredUnrealistic([]);
      return;
    }

    const selectedQuery = selectedOptions.Queries[0];
    const selectedVendors = selectedOptions.Vendors;
    const isVendorMatch = (vendor: string) =>
      selectedVendors?.length
        ? selectedVendors.some(
            (v) => v.toLowerCase() === (vendor ?? "").toString().toLowerCase()
          )
        : true;
    const normalizeHistogram = (histogram: number[] | undefined) => {
      const source = Array.isArray(histogram) ? histogram : [];
      if (source.length === 0) return [];
      if (source.length >= 11) return source;

      const padded = [...source];
      while (padded.length < 11) {
        padded.push(0);
      }
      return padded;
    };

    if (data.unrealstic?.length) {
      setFilteredUnrealistic(
        data.unrealstic
          .filter(({ vendor }) => isVendorMatch(vendor))
          .map(({ vendor, histogram_for_type, memory }) => ({
            vendor,
            histogram: normalizeHistogram(histogram_for_type[selectedQuery]),
            memory,
            ramUsage: memory,
          }))
          .filter((entry) => entry.histogram.length > 0)
      );
      return;
    }

    if (validRuns.length) {
      // Note: aggregated summaries store the histogram on runs[].result.histogram_for_type.
      setFilteredUnrealistic(
        validRuns
          .filter((run: Run) => isVendorMatch(run.vendor))
          .map((run: Run) => ({
            vendor: run.vendor,
            histogram: normalizeHistogram(
              run?.result?.histogram_for_type?.[selectedQuery]
            ),
            memory: run?.result?.["ram-usage"] ?? "",
            ramUsage: run?.result?.["ram-usage"] ?? "",
            measuredMemory: run?.result?.memory,
            baseDatasetBytes: run?.result?.["base-dataset-bytes"],
          }))
          .filter((entry) => entry.histogram.length > 0)
      );
      return;
    }

    setFilteredUnrealistic([]);
  }, [data, validRuns, selectedOptions.Queries, selectedOptions.Vendors]);

  // filter realstic data
  useEffect(() => {
    if (!validRuns.length) {
      setFilteredResults([]);
      return;
    }
    const results = validRuns.filter((run) => {
      const isHardwareMatch = hideHardware
        ? true
        : selectedOptions.Hardware?.length
        ? run.platform &&
          selectedOptions.Hardware.some((hardware) =>
            run.platform.toLowerCase().includes(hardware.toLowerCase())
          )
        : true;

      const isVendorMatch = selectedOptions.Vendors?.length
        ? run.vendor &&
          selectedOptions.Vendors.some(
            (vendor) => vendor.toLowerCase() === run.vendor.toLowerCase()
          )
        : true;

      const isClientMatch = selectedOptions.Clients?.length
        ? run.clients !== undefined &&
          selectedOptions.Clients.includes(String(run.clients))
        : true;

      const isThroughputMatch = selectedOptions.Throughput?.length
        ? run["target-messages-per-second"] !== undefined &&
          selectedOptions.Throughput.includes(
            String(run["target-messages-per-second"])
          )
        : true;

      return (
        isVendorMatch && isClientMatch && isThroughputMatch && isHardwareMatch
      );
    });
    const shouldDeduplicateConcurrentPublicRuns =
      hideHardware &&
      selectedOptions["Workload Type"]?.includes("concurrent");

    if (shouldDeduplicateConcurrentPublicRuns) {
      const byVendor = new Map<string, Run>();
      for (const run of results) {
        const vendorKey = (run.vendor ?? "").toString().toLowerCase();
        if (!vendorKey || byVendor.has(vendorKey)) continue;
        byVendor.set(vendorKey, run);
      }
      setFilteredResults(Array.from(byVendor.values()));
      return;
    }

    setFilteredResults(results);
  }, [validRuns, selectedOptions, hideHardware]);

  const latencyDataForRealistic = useMemo(() => {
    const convertToMilliseconds = (value: string): number => {
      const match = value.match(/([\d.,]+)([a-zA-Z]+)/);
      if (match) {
        const numericValue = parseFloat(match[1].replace(",", "."));
        const unit = match[2].toLowerCase();
        return unit === "s" ? numericValue * 1000 : numericValue;
      }
      return 0;
    };

    type LatencyDatum = {
      vendor: string;
      p50: number;
      p95: number;
      p99: number;
    };

    const data: LatencyDatum[] = filteredResults.map((item) => ({
      vendor: item.vendor,
      p50: convertToMilliseconds(item.result?.latency?.p50 ?? "0ms"),
      p95: convertToMilliseconds(item.result?.latency?.p95 ?? "0ms"),
      p99: convertToMilliseconds(item.result?.latency?.p99 ?? "0ms"),
    }));

    const computeStats = (key: "p50" | "p95" | "p99") => {
      const values = data.map((d) => d[key]);
      if (!values.length) return { minValue: 0, maxValue: 0, ratio: 0 };
      const minValue = Math.round(Math.min(...values));
      const maxValue = Math.round(Math.max(...values));
      const ratio =
        minValue !== 0 ? Math.round((maxValue / minValue) * 100) / 100 : 0;

      return { minValue, maxValue, ratio };
    };

    setLatencyStats({
      p50: computeStats("p50"),
      p95: computeStats("p95"),
      p99: computeStats("p99"),
    });

    return data;
  }, [filteredResults]);

  const getBarColor = useCallback((vendor: string) => {
    const key = (vendor ?? "").toString().trim().toLowerCase();

    // Prefer shared vendor normalization (falkordb-rs / 6.x → purple-blue secondary).
    // For aws-tests, the "vendor" is often the instance type (e.g. r7i.2xlarge / r8g.2xlarge).
    const normalized = normalizeVendor(vendor);
    const cssVar =
      normalized === "falkordb"
        ? "--FalkorDB-color"
        : normalized === "falkordb2"
        ? "--FalkorDB2-color"
        : normalized === "neo4j"
        ? "--Neo4j-color"
        : normalized === "memgraph"
        ? "--Memgraph-color"
        : normalized === "postgres"
        ? "--Postgres-color"
        : normalized === "mongo"
        ? "--Mongo-color"
        : normalized === "tigergraph"
        ? "--TigerGraph-color"
        : key === "intel" || key === "x86" || key.startsWith("r7i")
        ? "--Intel-color"
        : key === "graviton" || key === "arm" || key.startsWith("r8g")
        ? "--Graviton-color"
        : "";

    if (!cssVar) return "#191919";

    return (
      getComputedStyle(document.documentElement)
        .getPropertyValue(cssVar)
        .trim() || "#191919"
    );
  }, []);

  const chartDataForUnrealistic = useMemo(() => {
    if (!filteredUnrealistic.length) {
      setP99SingleRatio(null);
      return { labels: [], datasets: [] };
    }

    const hasTimeoutData = filteredUnrealistic.some(
      ({ histogram }) =>
        histogram.length > 11 &&
        Number.isFinite(histogram[11]) &&
        histogram[11] > 0
    );

    const labels = [
      "P10",
      "P20",
      "P30",
      "P40",
      "P50",
      "P60",
      "P70",
      "P80",
      "P90",
      "P95",
      "P99",
      ...(hasTimeoutData ? ["Timeout %"] : []),
    ];

    const datasets = filteredUnrealistic.map(({ vendor, histogram }) => ({
      label: vendor,
      data: hasTimeoutData ? histogram.slice(0, 12) : histogram.slice(0, 11),
      backgroundColor: getBarColor(vendor),
      hoverBackgroundColor: getBarColor(vendor),
      borderRadius: 8,
      barPercentage: 0.95,
      categoryPercentage: 0.9,
    }));

    if (filteredUnrealistic.length >= 2) {
      const p99Values = filteredUnrealistic
        .map(({ histogram }) => histogram[10])
        .sort((a, b) => b - a);

      if (p99Values.length >= 2 && p99Values[1] !== 0) {
        setP99SingleRatio(p99Values[0] / p99Values[1]);
      } else {
        setP99SingleRatio(null);
      }
    } else {
      setP99SingleRatio(null);
    }

    return { labels, datasets };
  }, [filteredUnrealistic, getBarColor]);

  const chartDataForRealistic = useMemo(() => {
    return {
      labels: ["P50", "P95", "P99"],
      datasets: latencyDataForRealistic.flatMap(
        ({ vendor, p50, p95, p99 }, index) => [
          {
            label: `${vendor} P50`,
            data: [p50, 0, 0],
            backgroundColor: getBarColor(vendor),
            hoverBackgroundColor: getBarColor(vendor),
            stack: `${index}`,
            borderRadius: 8,
          },
          {
            label: `${vendor} P95`,
            data: [0, p95, 0],
            backgroundColor: getBarColor(vendor),
            hoverBackgroundColor: getBarColor(vendor),
            stack: `${index}`,
            borderRadius: 8,
          },
          {
            label: `${vendor} P99`,
            data: [0, 0, p99],
            backgroundColor: getBarColor(vendor),
            hoverBackgroundColor: getBarColor(vendor),
            stack: `${index}`,
            borderRadius: 8,
          },
        ]
      ),
    };
  }, [latencyDataForRealistic, getBarColor]);

  const throughputData = filteredResults
    .map((item) => ({
      vendor: item.vendor,
      actualMessagesPerSecond: Number(
        item.result?.["actual-messages-per-second"] ?? 0
      ),
    }))
    .filter((item) => Number.isFinite(item.actualMessagesPerSecond));

  // Telemetry breakdown per run (single-workload per-query view)
  const telemetryBreakdownPerRun = useMemo(() => {
    const selectedQuery = selectedOptions.Queries?.[0];
    if (!selectedQuery) return [];

    // Use filteredResults so it respects vendor/hardware/throughput filters.
    const runs = filteredResults.length ? filteredResults : validRuns;

    return runs
      .map((r) => {
        const tb = r?.result?.telemetry_for_type?.[selectedQuery];
        if (!tb) return null;
        return {
          vendor: r.vendor,
          platform: r.platform,
          query: selectedQuery,
          waitMs: tb["wait-ms"],
          execMs: tb["exec-ms"],
          reportMs: tb["report-ms"],
        };
      })
      .filter(Boolean) as Array<{
      vendor: string;
      platform?: string;
      query: string;
      waitMs: number;
      execMs: number;
      reportMs: number;
    }>;
  }, [filteredResults, selectedOptions.Queries, validRuns]);

  const throughputValues = throughputData.map(
    (item) => item.actualMessagesPerSecond
  );
  const maxThroughput = throughputValues.length
    ? Math.max(...throughputValues)
    : 0;
  const minThroughput = throughputValues.length
    ? Math.min(...throughputValues)
    : 0;
  const throughputRatio =
    minThroughput !== 0 ? Math.round(maxThroughput / minThroughput) : 0;

  // Dataset & workload summary (nodes, edges, read/write queries)
  const datasetSummary = React.useMemo(() => {
    if (!validRuns.length) return null;

    const baseRun = validRuns[0];
    const nodes = baseRun.edges ?? 0;
    const edges = baseRun.relationships ?? 0;
    const engineVersions = validRuns.reduce<Record<string, string>>((acc, run) => {
      const vendor = run.vendor;
      const version = (run as unknown as { "engine-version"?: string })["engine-version"];
      if (vendor && typeof version === "string" && version.length > 0) {
        acc[vendor] = version;
      }
      return acc;
    }, {});

    const opsByQuery = baseRun.result?.operations?.["by-query"] ?? {};
    const writeQueryNames = new Set([
      "single_vertex_update",
      "single_edge_update",
      "single_vertex_write",
      "single_edge_write",
      "detach_delete_user",
      "foreach_loop_mutation",
      "merge_friend_edge_upsert",
      "merge_user_insert_path",
      "merge_user_upsert_existing",
      "remove_user_property_and_label",
      "write",
    ]);

    let readQueries = 0;
    let writeQueries = 0;

    for (const [name, count] of Object.entries(
      opsByQuery as Record<string, number>
    )) {
      if (writeQueryNames.has(name)) {
        writeQueries += count;
      } else {
        readQueries += count;
      }
    }

    // Fallback: if we don't have per-query breakdown, treat all successful requests as reads.
    if (readQueries === 0 && writeQueries === 0) {
      const total = baseRun.result?.["successful-requests"] ?? 0;
      return {
        nodes,
        edges,
        readQueries: typeof total === "number" ? total : 0,
        writeQueries: 0,
        startedAtEpochSecs: baseRun["started-at-epoch-secs"],
        engineVersions,
      };
    }

    return {
      nodes,
      edges,
      readQueries,
      writeQueries,
      startedAtEpochSecs: baseRun["started-at-epoch-secs"],
      engineVersions,
    };
  }, [validRuns]);

  // Canonical RAM from result.memory.peak-bytes only. Never substitute base-dataset-bytes
  // or legacy ram-usage strings into claimed efficiency bars/ratios.
  const resolvedMemory: ResolvedMemory[] = useMemo(
    () =>
      filteredUnrealistic.map((entry) =>
        resolveRunMemory(entry.vendor, {
          memory: entry.measuredMemory,
          "ram-usage": entry.ramUsage ?? entry.memory,
          "base-dataset-bytes": entry.baseDatasetBytes,
          legacyMemory: entry.memory,
        })
      ),
    [filteredUnrealistic]
  );

  const singleMemory = useMemo(
    () => resolvedMemory.map(toMemoryBarDatum),
    [resolvedMemory]
  );

  const memoryFootprints = useMemo(
    () => footprintEntries(resolvedMemory),
    [resolvedMemory]
  );
  const legacyMemoryNotes = useMemo(
    () => legacyUnverifiedEntries(resolvedMemory),
    [resolvedMemory]
  );
  const memoryScopeDescription = useMemo(
    () => describeMemoryMeasurementScope(resolvedMemory),
    [resolvedMemory]
  );

  const { maxMiB: maxSingleMemory, minMiB: minSingleMemory, ratio: singleMemoryRatio } =
    computeComparableMemoryMinMaxRatio(resolvedMemory);
  const singleMemoryFalkorRatios =
    computeComparableMemoryAdvantageRatios(resolvedMemory);
  // Marketing claim only when comparable sources produce a real multi-vendor advantage.
  const showMemoryRatioClaim = Boolean(
    (singleMemoryFalkorRatios && singleMemoryFalkorRatios.length > 0) ||
      singleMemoryRatio > 1
  );


  const workloadType = selectedOptions["Workload Type"];
  useEffect(() => {
    setGridKey((prevKey) => prevKey + 1);
  }, [workloadType, activeUrl]);

  //saving data to window.allChartData
  /* eslint-disable */
  if (typeof window !== "undefined") {
    (window as any).allChartData = (window as any).allChartData || [];
    const addOrReplaceChartData = (key: string, value: any) => {
      const chartDataArray = (window as any).allChartData;
      const existingIndex = chartDataArray.findIndex(
        (entry: any) => entry.key === key
      );
      if (existingIndex !== -1) {
        chartDataArray.splice(existingIndex, 1);
      }
      chartDataArray.push({ key, value });
    };

    addOrReplaceChartData("throughputData", throughputData);
    // addOrReplaceChartData("memoryData", singleMemory);
    addOrReplaceChartData("latencyData", latencyDataForRealistic);
  }

  const isConcurrent = selectedOptions["Workload Type"]?.includes("concurrent");

  const formatDuration = (ms: number) => {
    if (!Number.isFinite(ms) || ms <= 0) return "0s";
    const totalSeconds = ms / 1000;
    if (totalSeconds < 60) return `${totalSeconds.toFixed(1)}s`;
    const minutes = Math.floor(totalSeconds / 60);
    const seconds = Math.round(totalSeconds % 60);
    return `${minutes}m ${seconds}s`;
  };

  const concurrentRuns = useMemo(() => {
    const byVendor = new Map<string, any>();
    for (const r of filteredResults) {
      const v = (r.vendor ?? "").toString().toLowerCase();
      if (!v) continue;
      if (!byVendor.has(v)) byVendor.set(v, r);
    }
    return Array.from(byVendor.values());
  }, [filteredResults]);

  const hasConcurrentRunDetails = useMemo(() => {
    return concurrentRuns.some((r) => {
      const elapsedMs = Number(r?.result?.["elapsed-ms"] ?? 0);
      const avgLatency = Number(r?.result?.["avg-latency-ms"] ?? 0);
      const stats = r?.result?.["spawn-stats"];
      const ratio = Number(stats?.["max-min-ratio"] ?? 0);
      const cv = Number(stats?.cv ?? 0);

      return elapsedMs > 0 || avgLatency > 0 || ratio > 0 || cv > 0;
    });
  }, [concurrentRuns]);

  // Per-engine ratios vs FalkorDB, so tag lines explicitly name each comparison engine instead
  // of showing an ambiguous generic min/max ratio across an arbitrary set of vendors.
  const p99ConcurrentFalkorRatios = computeFalkordbRatios(
    latencyDataForRealistic.map(({ vendor, p99 }) => ({ vendor, value: p99 })),
    false
  );
  const throughputFalkorRatios = computeFalkordbRatios(
    throughputData.map(({ vendor, actualMessagesPerSecond }) => ({
      vendor,
      value: actualMessagesPerSecond,
    })),
    true
  );
  const p99SingleFalkorRatios = computeFalkordbRatios(
    filteredUnrealistic.map(({ vendor, histogram }) => ({
      vendor,
      value: histogram[10] ?? 0,
    })),
    false
  );
  return (
    <SidebarProvider
      className={
        fullHeight
          ? "max-h-none md:max-h-svh h-auto md:h-screen w-full overflow-visible md:overflow-hidden"
          : "h-auto max-h-none w-full overflow-visible"
      }
    >
      <div className={showSidebar ? "flex h-full w-full min-h-0 min-w-0" : "w-full h-auto max-h-none"}>
        {showSidebar && (
          <AppSidebar
            selectedOptions={selectedOptions}
            handleSideBarSelection={handleSideBarSelection}
            platform={data?.platforms}
            hideHardware={hideHardware}
            allowedVendors={
              validRuns.length
                ? Array.from(
                    new Set(
                      validRuns
                        .map((r) => r.vendor?.toString().toLowerCase())
                        .filter(Boolean)
                    )
                  )
                : undefined
            }
            throughputOptions={
              validRuns.length
                ? Array.from(
                    new Set(
                      validRuns
                        .map((r) => r["target-messages-per-second"])
                        .filter((v) => v !== undefined && v !== null)
                    )
                  ).sort((a, b) => Number(a) - Number(b))
                : undefined
            }
            queryOptions={availableQueries.length ? availableQueries : undefined}
            datasetSummary={datasetSummary}
          />
        )}
        <SidebarInset
          className={
            fullHeight
              ? `flex flex-col flex-grow h-auto md:h-full min-h-0 min-w-0 max-h-none md:max-h-svh overflow-visible md:overflow-y-auto ${showSidebar ? "" : "max-h-none"}`
              : `flex flex-col flex-grow h-auto min-h-0 min-w-0 overflow-visible ${showSidebar ? "" : "max-h-none"}`
          }
        >
          {showSidebar && <MobileFiltersBar />}
          <div
            className="shrink-0 bg-muted/30 border-b border-gray-200/40 p-3 md:p-4 flex flex-wrap items-center justify-between gap-3 font-space"
            data-pdf-ignore="true"
          >
            <div className="flex flex-col min-w-0">
              {showRunHistory && pastRuns.length > 0 ? (
                <>
                  <span className="text-xs text-gray-500 font-medium">Select Run History</span>
                  <h1 className="text-sm font-semibold text-gray-800">Viewing Benchmark Run</h1>
                </>
              ) : (
                <>
                  <span className="text-xs text-gray-500 font-medium">Dashboard</span>
                  <h1 className="text-sm font-semibold text-gray-800 truncate">
                    {baseFileName || "Benchmark summary"}
                  </h1>
                </>
              )}
              {exportProgress && (
                <span className="text-xs text-primary mt-1">{exportProgress}</span>
              )}
            </div>
            <div className="flex flex-wrap items-center gap-3 w-full md:w-auto">
              {showRunHistory && pastRuns.length > 0 && (
                <select
                  value={activeUrl.replace("/summaries/", "")}
                  onChange={(e) => {
                    const val = e.target.value;
                    if (val === baseFileName) {
                      setActiveUrl(dataUrl);
                    } else {
                      setActiveUrl(`/summaries/${val}`);
                    }
                    setData(null);
                    setLoadedDataUrl(null);
                    setDidInitFromData(false);
                  }}
                  className="bg-white border border-gray-200/80 text-gray-800 text-sm rounded-lg px-3 py-2 font-fira shadow-sm focus:outline-none focus:ring-1 focus:ring-primary focus:border-primary cursor-pointer w-full md:w-auto md:min-w-[280px]"
                >
                  <option value={baseFileName}>Default Result Set</option>
                  {pastRuns.map((run) => (
                    <option key={run.filename} value={run.filename}>
                      {`${run.filename} — ${formatRunTimestamp(run.timestamp)}`}
                    </option>
                  ))}
                </select>
              )}
              <button
                type="button"
                onClick={handleExportPdf}
                disabled={isExportingPdf || !data}
                className="inline-flex items-center justify-center gap-2 rounded-lg bg-gradient-to-r from-[#EC806C] via-[#B66EBD] to-[#7568F2] px-3 py-2 text-sm font-medium text-white shadow-sm hover:opacity-90 disabled:opacity-50 disabled:cursor-not-allowed whitespace-nowrap"
                title="Export multi-page PDF: concurrent charts, one shared memory chart, and all query latency histograms"
              >
                <FileDown className="size-4 shrink-0" />
                {isExportingPdf ? "Exporting…" : "Export to PDF"}
              </button>
            </div>
          </div>
          {/* flex-1 + min-h-0 keeps single/concurrent grids filling viewport height (pre-export layout). */}
          <div
            ref={exportRootRef}
            className={
              fullHeight
                ? "flex-1 min-h-0 min-w-0 w-full flex flex-col"
                : "w-full min-w-0 flex flex-col"
            }
          >
          {isConcurrent ? (
            <div key={gridKey} className="flex flex-col w-full min-w-0 flex-1 min-h-0 gap-2 p-1">
              <div
                className="bg-muted/50 rounded-xl p-4 w-full flex flex-1 flex-col items-center justify-between min-h-[420px]"
                data-pdf-section="latency"
                id="latency-chart-concurrent"
              >
                <h2 className="text-2xl font-bold text-center font-space">
                  LATENCY
                </h2>
                <p className="pb-1 text-gray-600 text-center font-fira">
                  (LOWER IS BETTER)
                </p>
                <p className="text-lg font-semibold text-center mb-2 font-fira">
                  Superior Latency at P99:{" "}
                  <span className="text-[#FF66B3] font-bold">
                    {p99ConcurrentFalkorRatios
                      ? formatFalkordbComparison(p99ConcurrentFalkorRatios, "faster than")
                      : latencyStats.p99.ratio
                      ? `${Math.round(latencyStats.p99.ratio)}x faster`
                      : ""}
                  </span>
                </p>
                <div className="w-full flex-grow min-h-0">
                  {latencyStats.p99.ratio > 0 && (
                    <VerticalBarChart
                      chartData={chartDataForRealistic}
                      chartId="concurrent"
                      unit="ms"
                      latencyStats={latencyStats}
                    />
                  )}
                </div>
              </div>

              {hasConcurrentRunDetails && (
                <div
                  className="bg-muted/50 rounded-xl p-4 w-full flex flex-col min-h-[180px]"
                  data-pdf-section="run-details"
                >
                  <h2 className="text-2xl font-bold text-center font-space">
                    RUN DETAILS
                  </h2>
                  <p className="pb-2 text-gray-600 text-center font-fira">
                    Duration, mean latency, and worker fairness
                  </p>
                  <div className="w-full overflow-x-auto">
                    <table className="w-full text-sm font-fira">
                      <thead>
                        <tr className="text-left text-gray-600">
                          <th className="py-1 pr-4">Vendor</th>
                          <th className="py-1 pr-4">Duration</th>
                          <th className="py-1 pr-4">Avg latency</th>
                          <th className="py-1 pr-4">Worker imbalance</th>
                          <th className="py-1 pr-4">Worker CV</th>
                        </tr>
                      </thead>
                      <tbody>
                        {concurrentRuns.map((r) => {
                          const elapsedMs = Number(r?.result?.["elapsed-ms"] ?? 0);
                          const avgLatency = Number(r?.result?.["avg-latency-ms"] ?? 0);
                          const stats = r?.result?.["spawn-stats"];
                          const ratio = Number(stats?.["max-min-ratio"] ?? 0);
                          const cv = Number(stats?.cv ?? 0);

                          return (
                            <tr key={r.vendor} className="border-t border-gray-200/60">
                              <td className="py-2 pr-4 font-semibold">{r.vendor}</td>
                              <td className="py-2 pr-4">{formatDuration(elapsedMs)}</td>
                              <td className="py-2 pr-4">{avgLatency.toFixed(2)} ms</td>
                              <td className="py-2 pr-4">
                                {ratio > 0 ? `${ratio.toFixed(2)}x (max/min)` : "—"}
                              </td>
                              <td className="py-2 pr-4">{cv > 0 ? cv.toFixed(3) : "—"}</td>
                            </tr>
                          );
                        })}
                      </tbody>
                    </table>
                  </div>
                </div>
              )}

              <div
                className="bg-muted/50 rounded-xl p-4 w-full flex flex-1 flex-col items-center justify-between min-h-[420px]"
                id="throughput-chart"
                data-pdf-section="throughput"
              >
                <h2 className="text-2xl font-bold text-center font-space">
                  MAX THROUGHPUT
                </h2>
                <p className="text-gray-600 text-center font-fira">
                  (HIGHER IS BETTER)
                </p>
                <p className="pt-1 text-lg font-semibold text-center font-fira">
                  Execute{" "}
                  <span className="text-[#FF66B3] font-bold">
                    {throughputFalkorRatios
                      ? formatFalkordbComparison(throughputFalkorRatios, "more queries than")
                      : throughputRatio
                      ? `${throughputRatio}x more queries`
                      : ""}
                  </span>{" "}
                  with the same hardware
                </p>
                <div className="w-full flex-grow min-h-0">
                  <HorizontalBarChart
                    data={throughputData}
                    dataKey="actualMessagesPerSecond"
                    chartLabel="Queries Per Second"
                    ratio={throughputRatio}
                    maxValue={maxThroughput}
                    minValue={minThroughput}
                    unit=" qps"
                    getBarColor={getBarColor}
                  />
                </div>
              </div>

              <div className="bg-muted/50 rounded-xl flex items-center justify-center h-auto md:h-[50px]">
                <FooterComponent />
              </div>
            </div>
          ) : (
            <div
              key={gridKey}
              className="grid w-full flex-1 min-h-0 h-full min-w-0 grid-cols-1 md:grid-cols-[7fr_3fr] grid-rows-[auto_auto_auto] md:grid-rows-[2fr_50px] gap-2 p-1"
            >
              <div
                className="bg-muted/50 rounded-xl p-4 min-h-[360px] md:min-h-0 w-full h-full flex flex-col min-w-0 items-center justify-between"
                id="latency-chart"
                data-pdf-section="latency"
              >
                <h2 className="text-2xl font-bold text-center font-space">
                  LATENCY
                </h2>
                <p className="pb-1 text-gray-600 text-center font-fira">
                  (LOWER IS BETTER)
                </p>
                <p className="text-lg font-semibold text-center mb-2 font-fira">
                  Superior Latency at P99:{" "}
                  <span className="text-[#FF66B3] font-bold">
                    {p99SingleFalkorRatios
                      ? formatFalkordbComparison(p99SingleFalkorRatios, "faster than")
                      : p99SingleRatio
                      ? `${Math.round(p99SingleRatio)}x faster`
                      : ""}
                  </span>
                </p>
                <div className="w-full flex-grow flex items-center justify-center min-h-0">
                  <div className="w-full h-full">
                    {chartDataForUnrealistic.datasets.length > 0 && (
                      <VerticalBarChart
                        chartData={chartDataForUnrealistic}
                        chartId="single"
                        unit="ms"
                        latencyStats={latencyStats}
                      />
                    )}
                  </div>
                </div>
              </div>
              <div
                className="bg-muted/50 rounded-xl p-4 min-h-[360px] md:min-h-0 w-full h-full flex flex-col min-w-0 items-center justify-between"
                data-pdf-section="memory"
              >
                <h2 className="text-2xl font-bold text-center font-space">
                  MEMORY USAGE
                </h2>
                <p className="text-gray-600 text-center font-fira">
                  (LOWER IS BETTER — sampled peak RAM)
                </p>
                <p
                  className="text-xs text-gray-600 text-center font-fira px-2 pb-1"
                  data-memory-scope="true"
                >
                  {memoryScopeDescription}
                </p>
                {showMemoryRatioClaim ? (
                  <p className="pt-1 text-lg font-semibold text-center font-fira pb-1">
                    <span className="text-[#FF66B3] font-bold">
                      {singleMemoryFalkorRatios
                        ? formatFalkordbComparison(
                            singleMemoryFalkorRatios,
                            "less memory than"
                          )
                        : singleMemoryRatio
                          ? `${singleMemoryRatio}x less memory`
                          : ""}
                    </span>{" "}
                    {singleMemoryFalkorRatios
                      ? "— better performance, lower overall costs"
                      : "(same measurement source)"}
                  </p>
                ) : (
                  <p className="pt-1 text-sm text-center font-fira pb-1 text-gray-600">
                    No RAM efficiency claim — comparable ratios require a positive
                    measured peak-bytes value with the same source on every selected run.
                  </p>
                )}

                {!hideHardware && telemetryBreakdownPerRun.length > 0 && (
                  <div className="w-full pb-2">
                    <p className="text-xs text-gray-600 text-center font-fira pb-1">
                      Telemetry breakdown for {telemetryBreakdownPerRun[0].query} (wait / exec / report)
                    </p>
                    <div className="w-full overflow-x-auto">
                      <table className="w-full text-xs font-fira">
                        <thead>
                          <tr className="text-left text-gray-600">
                            <th className="py-1 pr-3">Run</th>
                            <th className="py-1 pr-3">HW</th>
                            <th className="py-1 pr-3">wait (ms)</th>
                            <th className="py-1 pr-3">exec (ms)</th>
                            <th className="py-1 pr-3">report (ms)</th>
                          </tr>
                        </thead>
                        <tbody>
                          {telemetryBreakdownPerRun.map((t) => (
                            <tr
                              key={`${t.vendor}-${t.platform ?? ""}`}
                              className="border-t border-gray-200/60"
                            >
                              <td className="py-1 pr-3 font-semibold">{t.vendor}</td>
                              <td className="py-1 pr-3">{t.platform ?? "—"}</td>
                              <td className="py-1 pr-3">{t.waitMs.toFixed(1)}</td>
                              <td className="py-1 pr-3">{t.execMs.toFixed(1)}</td>
                              <td className="py-1 pr-3">{t.reportMs.toFixed(1)}</td>
                            </tr>
                          ))}
                        </tbody>
                      </table>
                    </div>
                  </div>
                )}

                {legacyMemoryNotes.length > 0 && (
                  <div
                    className="w-full text-xs text-amber-800/90 text-center font-fira pb-2"
                    data-memory-legacy="true"
                  >
                    <p className="font-semibold">Legacy / unverified ram-usage (not used in ratios)</p>
                    {legacyMemoryNotes.map(({ vendor, ramUsage }) => (
                      <div key={`legacy-${vendor}`}>
                        {vendor}: {ramUsage}
                      </div>
                    ))}
                  </div>
                )}

                {memoryFootprints.length > 0 && (
                  <div
                    className="w-full text-sm text-gray-600 text-center font-fira pb-2 border-t border-gray-200/60 pt-2"
                    data-memory-footprint="true"
                  >
                    <p className="font-semibold text-xs uppercase tracking-wide text-gray-500 pb-1">
                      Dataset / store footprint (not process RAM)
                    </p>
                    {memoryFootprints.map(({ vendor, label }) => (
                      <div key={`footprint-${vendor}`}>
                        {vendor} base-dataset estimate: {label}
                      </div>
                    ))}
                  </div>
                )}
                <div className="w-full flex-grow flex items-center justify-center min-h-0">
                  <div className="w-full h-full">
                    <MemoryBarChart
                      singleMemory={singleMemory}
                      ratio={singleMemoryRatio}
                      maxValue={maxSingleMemory}
                      minValue={minSingleMemory}
                      unit=" MiB"
                      getBarColor={getBarColor}
                      showRatioBadge={showMemoryRatioClaim}
                    />
                  </div>
                </div>
              </div>
              <div className="col-span-1 md:col-span-2 bg-muted/50 rounded-xl flex items-center justify-center h-auto md:h-[50px]">
                <FooterComponent />
              </div>
            </div>
          )}
          </div>
        </SidebarInset>
      </div>
    </SidebarProvider>
  );
}
