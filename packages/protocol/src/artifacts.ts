import { z } from "zod";

export const CHART_ARTIFACT_MIME_TYPE = "application/vnd.anvil.chart+json" as const;

export const ChartTypeSchema = z.enum(["bar", "line", "area", "pie", "table"]);
export type ChartType = z.infer<typeof ChartTypeSchema>;

export const ChartColumnSchema = z.object({
  key: z.string().min(1),
  label: z.string().optional(),
  type: z.enum(["string", "number", "currency", "percent", "date"]).optional(),
});
export type ChartColumn = z.infer<typeof ChartColumnSchema>;

export const ChartSeriesSchema = z.object({
  key: z.string().min(1),
  label: z.string().optional(),
  color: z.string().optional(),
});
export type ChartSeries = z.infer<typeof ChartSeriesSchema>;

export const ChartRowValueSchema = z.union([
  z.string(),
  z.number().finite(),
  z.boolean(),
  z.null(),
]);
export type ChartRowValue = z.infer<typeof ChartRowValueSchema>;

export const ChartRowSchema = z.record(z.string(), ChartRowValueSchema);
export type ChartRow = z.infer<typeof ChartRowSchema>;

export const ChartArtifactSpecSchema = z
  .object({
    type: ChartTypeSchema.default("bar"),
    title: z.string().trim().min(1).max(160).optional(),
    subtitle: z.string().trim().max(320).optional(),
    xLabel: z.string().trim().max(120).optional(),
    yLabel: z.string().trim().max(120).optional(),
    xKey: z.string().min(1).optional(),
    columns: z.array(z.union([z.string().min(1), ChartColumnSchema])).optional(),
    series: z.array(z.union([z.string().min(1), ChartSeriesSchema])).optional(),
    data: z.array(ChartRowSchema).min(1).optional(),
    rows: z.array(ChartRowSchema).min(1).optional(),
    sortable: z.boolean().optional(),
    showTable: z.boolean().optional(),
    exportCsv: z.boolean().optional(),
  })
  .refine(
    (spec) => (spec.data && spec.data.length > 0) || (spec.rows && spec.rows.length > 0),
    { message: "Chart artifact must contain at least one row in 'data' or 'rows'" },
  );
export type ChartArtifactSpec = z.infer<typeof ChartArtifactSpecSchema>;
