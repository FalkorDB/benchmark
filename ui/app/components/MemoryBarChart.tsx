"use client";

import React, { useMemo } from "react";
import { Bar } from "react-chartjs-2";
import { normalizeVendor, vendorGradient } from "../lib/vendorColors";
import { type MemoryBarDatum } from "../lib/memoryDisplay";
import {
  Chart as ChartJS,
  BarElement,
  CategoryScale,
  LinearScale,
  Tooltip,
  Legend,
  Title,
} from "chart.js";
import ChartDataLabels from "chartjs-plugin-datalabels";

ChartJS.register(
  BarElement,
  CategoryScale,
  LinearScale,
  Tooltip,
  Legend,
  Title,
  ChartDataLabels
);

interface MemoryBarChartProps {
  /** Chart rows; null memoryMiB means unavailable (N/A). Legacy values still chart when parseable. */
  singleMemory: MemoryBarDatum[];
  unit: string;
  /** Advantage ratio badge (only when caller verified comparable sources). */
  ratio: number;
  maxValue: number;
  minValue: number;
  getBarColor: (vendor: string) => string;
  /** When false, hide the x{ratio} datalabel marketing badge. */
  showRatioBadge?: boolean;
}

const MemoryBarChart: React.FC<MemoryBarChartProps> = ({
  singleMemory,
  unit,
  ratio,
  maxValue,
  getBarColor,
  showRatioBadge = false,
}) => {
  const chartDataForMemory = useMemo(() => {
    const hasLegacy = singleMemory.some((row) => row.kind === "legacy-unverified");
    const hasMeasured = singleMemory.some((row) => row.kind === "measured");
    const datasetLabel =
      hasMeasured && hasLegacy
        ? "RAM (measured peak or legacy)"
        : hasLegacy
          ? "Legacy ram-usage"
          : "Sampled peak RAM";

    return {
      labels: singleMemory.map(({ vendor }) => vendor),
      datasets: [
        {
          label: datasetLabel,
          // Chart.js skips nulls (gap) instead of inventing a value.
          data: singleMemory.map(({ memoryMiB }) =>
            memoryMiB === null || memoryMiB === undefined ? null : memoryMiB
          ),
          // eslint-disable-next-line
          backgroundColor: (context: any) => {
            const i = context?.dataIndex ?? 0;
            const vendor = (singleMemory[i]?.vendor ?? "").toString();
            if (normalizeVendor(vendor) === "unknown") return getBarColor(vendor);
            const h = context?.chart?.chartArea?.height;
            return vendorGradient(context.chart.ctx, vendor, "vertical", h);
          },
          // eslint-disable-next-line
          hoverBackgroundColor: (context: any) => {
            const i = context?.dataIndex ?? 0;
            const vendor = (singleMemory[i]?.vendor ?? "").toString();
            if (normalizeVendor(vendor) === "unknown") return getBarColor(vendor);
            const h = context?.chart?.chartArea?.height;
            return vendorGradient(context.chart.ctx, vendor, "vertical", h);
          },
          borderRadius: 8,
          barPercentage: 0.9,
          categoryPercentage: 1,
        },
      ],
    };
  }, [singleMemory, getBarColor]);

  const chartMax = useMemo(() => {
    const values = singleMemory
      .map((row) => row.memoryMiB)
      .filter((v): v is number => typeof v === "number" && Number.isFinite(v) && v >= 0);
    if (!values.length) return 0;
    const dataMax = Math.max(...values);
    // Prefer caller max when it is a comparable measured scale; else data max.
    const base = maxValue > 0 ? Math.max(maxValue, dataMax) : dataMax;
    return base > 0 ? base * 1.15 : 1;
  }, [singleMemory, maxValue]);

  const options = {
    responsive: true,
    maintainAspectRatio: false,
    layout: {
      padding: {
        top: 40,
      },
    },
    plugins: {
      legend: { display: false },
      tooltip: {
        displayColors: false,
        callbacks: {
          // eslint-disable-next-line
          title: function (items: any[]) {
            const i = items?.[0]?.dataIndex ?? 0;
            return singleMemory[i]?.vendor ?? "";
          },
          // eslint-disable-next-line
          label: function (context: any) {
            const i = context?.dataIndex ?? 0;
            const row = singleMemory[i];
            if (!row) return "RAM: N/A";
            if (row.tooltipLines?.length) {
              // Chart.js joins multi-line label arrays with newlines in the body.
              return row.tooltipLines;
            }
            if (row.memoryMiB === null || row.memoryMiB === undefined) {
              return "RAM: N/A";
            }
            const kind =
              row.kind === "legacy-unverified"
                ? "Legacy ram-usage"
                : row.kind === "measured"
                  ? "Sampled peak"
                  : "RAM";
            const source = row.source ? ` (${row.source})` : "";
            return `${kind}: ${row.displayLabel || `${context.raw}${unit}`}${source}`;
          },
          // eslint-disable-next-line
          afterBody: function (items: any[]) {
            const i = items?.[0]?.dataIndex ?? 0;
            const row = singleMemory[i];
            if (!row) return [];
            if (row.kind === "legacy-unverified") {
              return ["Tip: re-run with result.memory for sampled peaks."];
            }
            return [];
          },
        },
      },
      datalabels: {
        display: true,
        anchor: "end" as const,
        align: "top" as const,
        font: {
          weight: "bold" as const,
          family: "Fira Code",
          size: 14,
        },
        color: "grey",
        // eslint-disable-next-line
        formatter: (value: number | null, context: any) => {
          const i = context?.dataIndex ?? 0;
          const row = singleMemory[i];
          if (
            !row ||
            value === null ||
            value === undefined ||
            row.memoryMiB === null ||
            row.memoryMiB === undefined
          ) {
            return "N/A";
          }
          if (
            showRatioBadge &&
            ratio > 0 &&
            maxValue > 0 &&
            Math.abs(value - maxValue) < 1e-9
          ) {
            return `x${ratio}`;
          }
          const label = row.displayLabel || `${Number(value).toFixed(1)}${unit}`;
          // Mark legacy bars so they are not mistaken for sampled peaks.
          return row.kind === "legacy-unverified" ? `${label}*` : label;
        },
      },
    },
    scales: {
      x: {
        grid: { display: false },
        ticks: {
          font: {
            size: 14,
            family: "Fira Code",
          },
          color: "#000",
          // eslint-disable-next-line
          callback: (value: any, index: number) => chartDataForMemory.labels[index],
        },
      },
      y: {
        beginAtZero: true,
        suggestedMax: chartMax > 0 ? chartMax : undefined,
        grid: { display: true },
        ticks: {
          font: {
            size: 15,
            family: "Fira Code",
          },
          color: "#333",
          // eslint-disable-next-line
          callback: (value: any) => `${value}${unit}`,
        },
      },
    },
  };

  const allUnavailable = singleMemory.every(
    (row) => row.memoryMiB === null || row.memoryMiB === undefined
  );

  return (
    <div className="w-full h-full relative min-h-0" data-memory-chart="sampled-peak">
      {allUnavailable ? (
        <div
          className="flex h-full min-h-[160px] w-full items-center justify-center px-4 text-center font-fira text-sm text-gray-600"
          data-memory-empty="true"
        >
          RAM N/A
        </div>
      ) : (
        <div className="h-full w-full min-h-0" data-memory-bars="true">
          <Bar data={chartDataForMemory} options={options} />
        </div>
      )}
    </div>
  );
};

export default MemoryBarChart;
