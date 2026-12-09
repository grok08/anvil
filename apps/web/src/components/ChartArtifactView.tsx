import { useMemo, useState } from "react";
import {
  ChartArtifactSpecSchema,
  type ChartColumn,
  type ChartRow,
  type ChartRowValue,
  type ChartSeries,
  type ChartType,
} from "@anvil/protocol";
import { ArrowDown, ArrowUp, ArrowUpDown, Download } from "lucide-react";

const PALETTE = [
  "var(--brand)", // interface blue
  "#38bdf8", // sky
  "#34d399", // emerald
  "#a78bfa", // violet
  "#fb7185", // rose
  "#f97316", // orange
];

export interface NormalizedChartSpec {
  type: ChartType;
  title: string;
  subtitle?: string;
  xLabel?: string;
  yLabel?: string;
  xKey: string;
  columns: Array<{ key: string; label: string; type?: ChartColumn["type"] }>;
  series: Array<{ key: string; label: string; color: string }>;
  rows: ChartRow[];
  sortable: boolean;
  showTable: boolean;
  exportCsv: boolean;
}

export type ChartParseResult =
  | { ok: true; spec: NormalizedChartSpec }
  | { ok: false; error: string; formattedSource: string };

function isNumericValue(value: ChartRowValue | undefined): value is number {
  return typeof value === "number" && Number.isFinite(value);
}

function asNumber(value: ChartRowValue | undefined): number | null {
  if (typeof value === "number" && Number.isFinite(value)) return value;
  if (typeof value === "string" && value.trim() !== "") {
    const cleaned = value.replace(/[$,%]/g, "").trim();
    const parsed = Number(cleaned);
    if (Number.isFinite(parsed)) return parsed;
  }
  return null;
}

export function parseChartArtifact(rawContent: string): ChartParseResult {
  let rawJson: unknown;
  try {
    rawJson = JSON.parse(rawContent);
  } catch (err) {
    return {
      ok: false,
      error: err instanceof Error ? err.message : "Invalid JSON",
      formattedSource: rawContent,
    };
  }

  const parsed = ChartArtifactSpecSchema.safeParse(rawJson);
  if (!parsed.success) {
    return {
      ok: false,
      error: parsed.error.issues.map((i) => `${i.path.join(".")}: ${i.message}`).join("; "),
      formattedSource: JSON.stringify(rawJson, null, 2),
    };
  }

  const spec = parsed.data;
  const rows = spec.data ?? spec.rows ?? [];
  const allRowKeys = Array.from(
    new Set(rows.flatMap((row) => Object.keys(row))),
  );

  const columns: NormalizedChartSpec["columns"] = spec.columns?.length
    ? spec.columns.map((col) =>
        typeof col === "string"
          ? { key: col, label: col }
          : { key: col.key, label: col.label ?? col.key, type: col.type },
      )
    : allRowKeys.map((key) => ({ key, label: key }));

  const xKey =
    spec.xKey ??
    columns.find((col) =>
      rows.some((row) => typeof row[col.key] === "string"),
    )?.key ??
    columns[0]?.key ??
    "label";

  const rawSeries: Array<string | ChartSeries> = spec.series?.length
    ? spec.series
    : columns
        .filter(
          (col) =>
            col.key !== xKey &&
            rows.some((row) => isNumericValue(row[col.key])),
        )
        .map((col) => ({ key: col.key, label: col.label }));

  const series: NormalizedChartSpec["series"] = rawSeries.map((entry, idx) => {
    const color = PALETTE[idx % PALETTE.length]!;
    if (typeof entry === "string") {
      const colMatch = columns.find((c) => c.key === entry);
      return { key: entry, label: colMatch?.label ?? entry, color };
    }
    return {
      key: entry.key,
      label: entry.label ?? entry.key,
      color: entry.color ?? color,
    };
  });

  const resolvedType: ChartType =
    spec.type !== "table" && series.length === 0 ? "table" : spec.type;

  return {
    ok: true,
    spec: {
      type: resolvedType,
      title: spec.title ?? (resolvedType === "table" ? "Data table" : "Chart"),
      subtitle: spec.subtitle,
      xLabel: spec.xLabel,
      yLabel: spec.yLabel,
      xKey,
      columns,
      series,
      rows,
      sortable: spec.sortable ?? true,
      showTable: spec.showTable ?? true,
      exportCsv: spec.exportCsv ?? true,
    },
  };
}

function escapeCsvCell(value: ChartRowValue | undefined): string {
  if (value === null || value === undefined) return "";
  const str = String(value);
  if (/[",\r\n]/.test(str)) {
    return `"${str.replace(/"/g, '""')}"`;
  }
  return str;
}

export function chartSpecToCsv(spec: NormalizedChartSpec): string {
  const header = spec.columns.map((c) => escapeCsvCell(c.label)).join(",");
  const lines = spec.rows.map((row) =>
    spec.columns.map((c) => escapeCsvCell(row[c.key])).join(","),
  );
  return [header, ...lines].join("\n");
}

function formatTick(val: number): string {
  const abs = Math.abs(val);
  if (abs >= 1_000_000) return `${(val / 1_000_000).toFixed(1)}M`;
  if (abs >= 1_000) return `${(val / 1_000).toFixed(1)}k`;
  if (Number.isInteger(val)) return String(val);
  return val.toFixed(1);
}

function formatCell(value: ChartRowValue | undefined, colType?: ChartColumn["type"]): string {
  if (value === null || value === undefined) return "—";
  if (typeof value === "number") {
    if (colType === "currency") {
      return value.toLocaleString(undefined, { style: "currency", currency: "USD" });
    }
    if (colType === "percent") {
      return `${value.toFixed(1)}%`;
    }
    return value.toLocaleString();
  }
  return String(value);
}

export function ChartArtifactView({
  content,
  title,
}: {
  content: string;
  title: string;
}) {
  const parsed = useMemo(() => parseChartArtifact(content), [content]);
  const [chartTypeOverride, setChartTypeOverride] = useState<ChartType | null>(null);
  const [hiddenSeries, setHiddenSeries] = useState<Set<string>>(() => new Set());
  const [hoveredIdx, setHoveredIdx] = useState<number | null>(null);
  const [sortCol, setSortCol] = useState<string | null>(null);
  const [sortDir, setSortDir] = useState<"asc" | "desc">("asc");

  if (!parsed.ok) {
    return (
      <div className="space-y-2 p-4 text-xs">
        <div className="rounded-lg border border-warning/30 bg-warning/10 px-3 py-2 text-warning">
          Invalid chart JSON ({parsed.error}) — showing formatted source.
        </div>
        <pre className="max-h-[380px] overflow-auto rounded-lg border border-border bg-background/80 p-3 font-mono text-xs text-foreground">
          <code>{parsed.formattedSource}</code>
        </pre>
      </div>
    );
  }

  const { spec } = parsed;
  const activeType = chartTypeOverride ?? spec.type;
  const visibleSeries = spec.series.filter((s) => !hiddenSeries.has(s.key));
  const canPlotChart = spec.series.length > 0;

  const sortedRows = useMemo(() => {
    if (!sortCol) return spec.rows;
    const copy = [...spec.rows];
    copy.sort((a, b) => {
      const av = a[sortCol];
      const bv = b[sortCol];
      const an = asNumber(av);
      const bn = asNumber(bv);
      if (an !== null && bn !== null) {
        return sortDir === "asc" ? an - bn : bn - an;
      }
      const as = String(av ?? "");
      const bs = String(bv ?? "");
      return sortDir === "asc" ? as.localeCompare(bs) : bs.localeCompare(as);
    });
    return copy;
  }, [spec.rows, sortCol, sortDir]);

  const toggleSeries = (key: string) => {
    setHiddenSeries((prev) => {
      const next = new Set(prev);
      if (next.has(key)) {
        next.delete(key);
      } else if (next.size < spec.series.length - 1) {
        next.add(key);
      }
      return next;
    });
  };

  const handleSort = (colKey: string) => {
    if (!spec.sortable) return;
    if (sortCol !== colKey) {
      setSortCol(colKey);
      setSortDir("asc");
    } else if (sortDir === "asc") {
      setSortDir("desc");
    } else {
      setSortCol(null);
    }
  };

  const handleDownloadCsv = () => {
    const csv = chartSpecToCsv(spec);
    const url = URL.createObjectURL(new Blob([csv], { type: "text/csv;charset=utf-8" }));
    const anchor = document.createElement("a");
    anchor.href = url;
    anchor.download = `${(spec.title || title).toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "") || "data"}.csv`;
    anchor.click();
    setTimeout(() => URL.revokeObjectURL(url), 0);
  };

  const width = 640;
  const height = 280;
  const margin = { top: 20, right: 20, bottom: spec.xLabel ? 52 : 36, left: 56 };
  const plotW = width - margin.left - margin.right;
  const plotH = height - margin.top - margin.bottom;

  const numericValues = spec.rows.flatMap((row) =>
    visibleSeries.map((s) => asNumber(row[s.key]) ?? 0),
  );
  const rawMin = numericValues.length > 0 ? Math.min(0, ...numericValues) : 0;
  const rawMax = numericValues.length > 0 ? Math.max(0, ...numericValues) : 1;
  const span = rawMax - rawMin || 1;
  const yMax = rawMax + span * 0.08;
  const yMin = rawMin < 0 ? rawMin - span * 0.08 : 0;
  const yRange = yMax - yMin || 1;
  const yToPx = (v: number) => margin.top + plotH - ((v - yMin) / yRange) * plotH;
  const zeroY = yToPx(0);

  const ticks = [0, 0.25, 0.5, 0.75, 1].map((t) => yMin + yRange * t);

  const primarySeries = visibleSeries[0];
  const pieEntries = primarySeries
    ? spec.rows.map((row, idx) => ({
        label: String(row[spec.xKey] ?? idx + 1),
        value: Math.max(0, asNumber(row[primarySeries.key]) ?? 0),
        color: PALETTE[idx % PALETTE.length]!,
      }))
    : [];
  const pieTotal = pieEntries.reduce((sum, entry) => sum + entry.value, 0) || 1;

  return (
    <div className="space-y-4 bg-card p-4 text-foreground">
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div>
          <h3 className="text-sm font-semibold">{spec.title}</h3>
          {spec.subtitle && (
            <p className="text-xs text-muted-foreground">{spec.subtitle}</p>
          )}
        </div>
        <div className="flex flex-wrap items-center gap-1.5 text-xs">
          {canPlotChart && (
            <div className="inline-flex rounded-lg border border-border bg-background p-0.5">
              {(["bar", "line", "area", "pie", "table"] as const).map((t) => (
                <button
                  key={t}
                  type="button"
                  onClick={() => setChartTypeOverride(t)}
                  className={`rounded-md px-2 py-0.5 capitalize transition-colors ${
                    activeType === t
                      ? "bg-accent font-medium text-foreground"
                      : "text-muted-foreground hover:text-foreground"
                  }`}
                >
                  {t}
                </button>
              ))}
            </div>
          )}
          {spec.exportCsv && (
            <button
              type="button"
              onClick={handleDownloadCsv}
              className="inline-flex items-center gap-1 rounded-lg border border-border bg-background px-2 py-1 text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
            >
              <Download className="h-3 w-3" />
              CSV
            </button>
          )}
        </div>
      </div>

      {activeType !== "table" && activeType !== "pie" && spec.series.length > 0 && (
        <div className="flex flex-wrap items-center gap-1.5">
          {spec.series.map((s) => {
            const hidden = hiddenSeries.has(s.key);
            return (
              <button
                key={s.key}
                type="button"
                aria-pressed={!hidden}
                onClick={() => toggleSeries(s.key)}
                className={`inline-flex items-center gap-1.5 rounded-full border px-2.5 py-0.5 text-[11px] transition-opacity ${
                  hidden
                    ? "border-border bg-muted/30 text-muted-foreground opacity-50"
                    : "border-border bg-background text-foreground"
                }`}
              >
                <span
                  className="inline-block h-2 w-2 rounded-full"
                  style={{ backgroundColor: s.color }}
                />
                {s.label}
              </button>
            );
          })}
        </div>
      )}

      {activeType !== "table" && canPlotChart && (
        <div className="relative w-full overflow-x-auto rounded-lg border border-border/70 bg-background/60 p-2">
          {activeType === "pie" ? (
            <div className="flex flex-wrap items-center justify-center gap-6 py-2">
              <svg viewBox="0 0 220 220" className="h-52 w-52 shrink-0" role="img" aria-label={spec.title}>
                {(() => {
                  let angle = -Math.PI / 2;
                  return pieEntries.map((entry, idx) => {
                    const frac = entry.value / pieTotal;
                    const sliceAngle = frac * Math.PI * 2;
                    const startX = 110 + 90 * Math.cos(angle);
                    const startY = 110 + 90 * Math.sin(angle);
                    const endAngle = angle + sliceAngle;
                    const endX = 110 + 90 * Math.cos(endAngle);
                    const endY = 110 + 90 * Math.sin(endAngle);
                    const largeArc = sliceAngle > Math.PI ? 1 : 0;
                    const d =
                      frac >= 0.9999
                        ? "M 110 20 A 90 90 0 1 1 109.99 20 Z"
                        : `M 110 110 L ${startX} ${startY} A 90 90 0 ${largeArc} 1 ${endX} ${endY} Z`;
                    angle = endAngle;
                    return (
                      <path
                        key={entry.label}
                        d={d}
                        fill={entry.color}
                        opacity={hoveredIdx === null || hoveredIdx === idx ? 0.92 : 0.45}
                        onMouseEnter={() => setHoveredIdx(idx)}
                        onMouseLeave={() => setHoveredIdx(null)}
                        className="cursor-pointer transition-opacity"
                      />
                    );
                  });
                })()}
              </svg>
              <div className="space-y-1.5 text-xs">
                {pieEntries.map((entry, idx) => (
                  <div
                    key={entry.label}
                    onMouseEnter={() => setHoveredIdx(idx)}
                    onMouseLeave={() => setHoveredIdx(null)}
                    className={`flex items-center gap-2 rounded px-1.5 py-0.5 ${
                      hoveredIdx === idx ? "bg-accent" : ""
                    }`}
                  >
                    <span
                      className="inline-block h-2.5 w-2.5 rounded-sm"
                      style={{ backgroundColor: entry.color }}
                    />
                    <span className="font-medium">{entry.label}</span>
                    <span className="font-mono text-muted-foreground">
                      {entry.value.toLocaleString()} ({((entry.value / pieTotal) * 100).toFixed(1)}%)
                    </span>
                  </div>
                ))}
              </div>
            </div>
          ) : (
            <svg
              viewBox={`0 0 ${width} ${height}`}
              className="h-auto w-full min-w-[420px]"
              role="img"
              aria-label={spec.title}
            >
              {ticks.map((tick, idx) => {
                const y = yToPx(tick);
                return (
                  <g key={idx}>
                    <line
                      x1={margin.left}
                      y1={y}
                      x2={width - margin.right}
                      y2={y}
                      stroke="currentColor"
                      strokeOpacity={0.12}
                    />
                    <text
                      x={margin.left - 8}
                      y={y + 4}
                      textAnchor="end"
                      className="fill-muted-foreground text-[10px] font-mono"
                    >
                      {formatTick(tick)}
                    </text>
                  </g>
                );
              })}

              {spec.yLabel && (
                <text
                  transform={`translate(14, ${margin.top + plotH / 2}) rotate(-90)`}
                  textAnchor="middle"
                  className="fill-muted-foreground text-[10px]"
                >
                  {spec.yLabel}
                </text>
              )}

              {spec.xLabel && (
                <text
                  x={margin.left + plotW / 2}
                  y={height - 6}
                  textAnchor="middle"
                  className="fill-muted-foreground text-[10px]"
                >
                  {spec.xLabel}
                </text>
              )}

              {activeType === "bar" &&
                spec.rows.map((row, rowIdx) => {
                  const groupW = plotW / spec.rows.length;
                  const innerW = groupW * 0.72;
                  const barW = Math.max(4, innerW / Math.max(1, visibleSeries.length));
                  const groupLeft = margin.left + rowIdx * groupW + (groupW - innerW) / 2;
                  const xCenter = margin.left + rowIdx * groupW + groupW / 2;
                  const label = String(row[spec.xKey] ?? rowIdx + 1);
                  const showTick =
                    spec.rows.length <= 12 ||
                    rowIdx % Math.ceil(spec.rows.length / 10) === 0;

                  return (
                    <g
                      key={rowIdx}
                      onMouseEnter={() => setHoveredIdx(rowIdx)}
                      onMouseLeave={() => setHoveredIdx(null)}
                    >
                      <rect
                        x={margin.left + rowIdx * groupW}
                        y={margin.top}
                        width={groupW}
                        height={plotH}
                        fill="currentColor"
                        fillOpacity={hoveredIdx === rowIdx ? 0.06 : 0}
                      />
                      {visibleSeries.map((s, sIdx) => {
                        const val = asNumber(row[s.key]) ?? 0;
                        const topY = val >= 0 ? yToPx(val) : zeroY;
                        const h = Math.max(1, Math.abs(yToPx(val) - zeroY));
                        return (
                          <rect
                            key={s.key}
                            x={groupLeft + sIdx * barW + 1}
                            y={topY}
                            width={Math.max(2, barW - 2)}
                            height={h}
                            rx={2}
                            fill={s.color}
                            opacity={hoveredIdx === null || hoveredIdx === rowIdx ? 0.92 : 0.55}
                          />
                        );
                      })}
                      {showTick && (
                        <text
                          x={xCenter}
                          y={margin.top + plotH + 16}
                          textAnchor="middle"
                          className="fill-muted-foreground text-[10px]"
                        >
                          {label.length > 12 ? `${label.slice(0, 11)}…` : label}
                        </text>
                      )}
                    </g>
                  );
                })}

              {(activeType === "line" || activeType === "area") && (
                <>
                  {visibleSeries.map((s) => {
                    const pts = spec.rows.map((row, rowIdx) => {
                      const x =
                        spec.rows.length === 1
                          ? margin.left + plotW / 2
                          : margin.left + (rowIdx / (spec.rows.length - 1)) * plotW;
                      const y = yToPx(asNumber(row[s.key]) ?? 0);
                      return { x, y };
                    });
                    const polyPoints = pts.map((p) => `${p.x},${p.y}`).join(" ");
                    const areaPoints =
                      pts.length > 0
                        ? `${pts[0]!.x},${zeroY} ${polyPoints} ${pts.at(-1)!.x},${zeroY}`
                        : "";
                    return (
                      <g key={s.key}>
                        {activeType === "area" && areaPoints && (
                          <polygon
                            points={areaPoints}
                            fill={s.color}
                            fillOpacity={0.18}
                          />
                        )}
                        <polyline
                          fill="none"
                          stroke={s.color}
                          strokeWidth={2}
                          points={polyPoints}
                        />
                        {pts.map((p, idx) => (
                          <circle
                            key={idx}
                            cx={p.x}
                            cy={p.y}
                            r={hoveredIdx === idx ? 4.5 : 3}
                            fill={s.color}
                          />
                        ))}
                      </g>
                    );
                  })}

                  {spec.rows.map((row, rowIdx) => {
                    const x =
                      spec.rows.length === 1
                        ? margin.left + plotW / 2
                        : margin.left + (rowIdx / (spec.rows.length - 1)) * plotW;
                    const hitW = plotW / Math.max(1, spec.rows.length);
                    const label = String(row[spec.xKey] ?? rowIdx + 1);
                    const showTick =
                      spec.rows.length <= 12 ||
                      rowIdx % Math.ceil(spec.rows.length / 10) === 0;
                    return (
                      <g
                        key={rowIdx}
                        onMouseEnter={() => setHoveredIdx(rowIdx)}
                        onMouseLeave={() => setHoveredIdx(null)}
                      >
                        <rect
                          x={x - hitW / 2}
                          y={margin.top}
                          width={hitW}
                          height={plotH}
                          fill="transparent"
                        />
                        {hoveredIdx === rowIdx && (
                          <line
                            x1={x}
                            y1={margin.top}
                            x2={x}
                            y2={margin.top + plotH}
                            stroke="currentColor"
                            strokeOpacity={0.25}
                            strokeDasharray="3 3"
                          />
                        )}
                        {showTick && (
                          <text
                            x={x}
                            y={margin.top + plotH + 16}
                            textAnchor="middle"
                            className="fill-muted-foreground text-[10px]"
                          >
                            {label.length > 12 ? `${label.slice(0, 11)}…` : label}
                          </text>
                        )}
                      </g>
                    );
                  })}
                </>
              )}
            </svg>
          )}

          {hoveredIdx !== null && spec.rows[hoveredIdx] && (
            <div className="mt-2 flex flex-wrap items-center gap-3 rounded-md border border-border bg-card px-2.5 py-1.5 text-xs">
              <span className="font-semibold">
                {String(spec.rows[hoveredIdx]![spec.xKey] ?? hoveredIdx + 1)}
              </span>
              {visibleSeries.map((s) => (
                <span key={s.key} className="inline-flex items-center gap-1 font-mono">
                  <span
                    className="inline-block h-2 w-2 rounded-full"
                    style={{ backgroundColor: s.color }}
                  />
                  {s.label}: {String(spec.rows[hoveredIdx]![s.key] ?? "—")}
                </span>
              ))}
            </div>
          )}
        </div>
      )}

      {(activeType === "table" || spec.showTable) && (
        <div className="overflow-x-auto rounded-lg border border-border/80">
          <table className="w-full border-collapse text-left text-xs">
            <thead className="bg-muted/40 text-muted-foreground">
              <tr>
                {spec.columns.map((col) => {
                  const isSorted = sortCol === col.key;
                  return (
                    <th key={col.key} className="border-b border-border px-3 py-2 font-medium">
                      {spec.sortable ? (
                        <button
                          type="button"
                          onClick={() => handleSort(col.key)}
                          className="inline-flex items-center gap-1 hover:text-foreground"
                        >
                          <span>{col.label}</span>
                          {isSorted ? (
                            sortDir === "asc" ? (
                              <ArrowUp className="h-3 w-3" />
                            ) : (
                              <ArrowDown className="h-3 w-3" />
                            )
                          ) : (
                            <ArrowUpDown className="h-3 w-3 opacity-40" />
                          )}
                        </button>
                      ) : (
                        col.label
                      )}
                    </th>
                  );
                })}
              </tr>
            </thead>
            <tbody>
              {sortedRows.map((row, idx) => (
                <tr key={idx} className="border-b border-border/50 last:border-b-0 hover:bg-muted/20">
                  {spec.columns.map((col) => (
                    <td key={col.key} className="px-3 py-1.5 font-mono text-[11px]">
                      {formatCell(row[col.key], col.type)}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </div>
  );
}
