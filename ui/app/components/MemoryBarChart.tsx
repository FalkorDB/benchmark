"use client";

import React, { useMemo } from "react";
import { Bar } from "react-chartjs-2";
import { normalizeVendor, vendorGradient } from "../lib/vendorColors";
import {
  unavailableMemoryAnnotations,
  type MemoryBarDatum,
} from "../lib/memoryDisplay";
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
  /** Chart rows; null memoryMiB means unavailable (N/A), never a claimed zero bar. */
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
    return {
      labels: singleMemory.map(({ vendor }) => vendor),
      datasets: [
        {
          label: "Sampled peak RAM",
          // Chart.js skips nulls (gap) instead of drawing a misleading 0 bar.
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
        callbacks: {
          // eslint-disable-next-line
          label: function (context: any) {
            const i = context?.dataIndex ?? 0;
            const row = singleMemory[i];
            if (!row || row.memoryMiB === null || row.memoryMiB === undefined) {
              return "Measured RAM: N/A";
            }
            const source = row.source ? ` (${row.source})` : "";
            return `Sampled peak: ${row.displayLabel || `${context.raw}${unit}`}${source}`;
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
          if (!row || value === null || value === undefined || row.memoryMiB === null) {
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
          return row.displayLabel || `${Number(value).toFixed(1)}${unit}`;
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
  // Chart.js / datalabels skip null points — surface explicit N/A text per vendor
  // whenever the set is only partly unavailable.
  const naVendors = unavailableMemoryAnnotations(singleMemory);

  return (
    <div className="w-full h-full relative" data-memory-chart="sampled-peak">
      {allUnavailable ? (
        <div
          className="flex h-full min-h-[160px] w-full items-center justify-center px-4 text-center font-fira text-sm text-gray-600"
          data-memory-empty="true"
        >
          Measured RAM peak unavailable (N/A). Legacy or footprint figures are listed
          separately and are not claimed as comparable process/container RAM.
        </div>
      ) : (
        <div className="flex h-full w-full flex-col min-h-0">
          <div className="w-full flex-grow min-h-0">
            <Bar data={chartDataForMemory} options={options} />
          </div>
          {naVendors.length > 0 && (
            <div
              className="shrink-0 px-2 pt-1 text-center font-fira text-xs text-gray-600"
              data-memory-na-vendors="true"
            >
              {naVendors.map(({ vendor, label }) => (
                <span key={vendor} className="mx-1 inline-block" data-memory-na-vendor={vendor}>
                  {vendor}: {label || "N/A"}
                </span>
              ))}
            </div>
          )}
        </div>
      )}
    </div>
  );
};

export default MemoryBarChart;
