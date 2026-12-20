import { z } from "zod";

export const ChartKindSchema = z.enum(["bar", "line", "scatter", "pie"]);
export type ChartKind = z.infer<typeof ChartKindSchema>;

export const ChartSpecSchema = z.object({
  kind: ChartKindSchema,
  x: z.string(),
  categories: z.array(z.string()).optional(),
  y: z.array(z.string()).min(1),
  currency: z.string().optional(),
  minor_unit_digits: z.number().int().min(0).max(6).optional(),
  missing: z.enum(["gap", "zero"]).default("gap"),
  title: z.string(),
});
export type ChartSpec = z.infer<typeof ChartSpecSchema>;

export const TableCellSchema = z.union([z.string(), z.number(), z.boolean(), z.null()]);
export type TableCell = z.infer<typeof TableCellSchema>;

export const TableColumnSchema = z.object({
  key: z.string(),
  label: z.string(),
  type: z.enum(["text", "date", "currency_minor_units", "integer", "decimal"]).default("text"),
  currency: z.string().optional(),
  minorUnitDigits: z.number().int().min(0).max(6).optional(),
});
export type TableColumn = z.infer<typeof TableColumnSchema>;

export const TablePayloadSchema = z.object({
  result_id: z.string(),
  columns: z.array(TableColumnSchema),
  rows: z.array(z.record(z.string(), TableCellSchema)),
  truncated: z.boolean(),
  provenance: z.string().optional(),
  rowsMatched: z.number().int().nonnegative().optional(),
  amountsCounted: z.number().int().nonnegative().optional(),
  totalMinorUnits: z.union([z.number().int(), z.string().regex(/^-?\d+$/)]).optional(),
});
export type TablePayload = z.infer<typeof TablePayloadSchema>;

export const WorkbookSheetSummarySchema = z.object({
  sheet_id: z.string(),
  sheet_name: z.string(),
  sheet_index: z.number().int().nonnegative(),
  row_count: z.number().int().nonnegative(),
});
export type WorkbookSheetSummary = z.infer<typeof WorkbookSheetSummarySchema>;

export const WorkbookResolvedEventSchema = z.object({
  v: z.literal(1),
  type: z.literal("workbook.resolved"),
  run_id: z.string(),
  document_id: z.string(),
  revision: z.number().int().positive(),
  workbook_id: z.string().nullable(),
  snapshot_format: z.string(),
  selected_sheet_ids: z.array(z.string()),
  hidden_sheet_count: z.number().int().nonnegative(),
  sheets: z.array(WorkbookSheetSummarySchema),
  warnings: z.array(z.string()).default([]),
});
export type WorkbookResolvedEvent = z.infer<typeof WorkbookResolvedEventSchema>;

export const FormulaWarningEventSchema = z.object({
  v: z.literal(1),
  type: z.literal("formula.warning"),
  run_id: z.string(),
  document_id: z.string(),
  revision: z.number().int().positive(),
  sheet_id: z.string(),
  formula_cell_count: z.number().int().nonnegative(),
  discrepancy_count: z.number().int().nonnegative(),
  requires_consent: z.boolean(),
  blocked: z.boolean(),
  warnings: z.array(z.string()).default([]),
});
export type FormulaWarningEvent = z.infer<typeof FormulaWarningEventSchema>;

export const FinancialMetricValueSchema = z.discriminatedUnion("kind", [
  z.object({
    kind: z.literal("money"),
    minor_units: z.union([z.number().int(), z.string().regex(/^-?\d+$/)]),
    currency: z.string(),
    minor_unit_digits: z.number().int().min(0).max(6),
    formatted: z.string(),
  }),
  z.object({
    kind: z.literal("percentage"),
    ratio: z.number(),
    formatted: z.string(),
  }),
  z.object({
    kind: z.literal("ratio"),
    value: z.number(),
    formatted: z.string(),
  }),
  z.object({
    kind: z.literal("quantity"),
    value: z.number(),
    unit: z.string(),
    formatted: z.string(),
  }),
  z.object({
    kind: z.literal("undefined"),
    reason: z.string(),
  }),
]);
export type FinancialMetricValue = z.infer<typeof FinancialMetricValueSchema>;

export const FinancialMetricSchema = z.object({
  kind: z.string(),
  label: z.string(),
  value: FinancialMetricValueSchema,
  formula_note: z.string(),
  period: z.string().optional(),
  favorable: z.boolean().optional(),
  verified: z.boolean(),
});
export type FinancialMetric = z.infer<typeof FinancialMetricSchema>;

export const FinancialSummaryEventSchema = z.object({
  v: z.literal(1),
  type: z.literal("financial.summary"),
  run_id: z.string(),
  result_id: z.string(),
  document_id: z.string(),
  revision: z.number().int().positive(),
  sheet_id: z.string(),
  title: z.string(),
  metrics: z.array(FinancialMetricSchema),
  explanation: z.string(),
  identities_verified: z.array(z.string()).default([]),
  warnings: z.array(z.string()).default([]),
});
export type FinancialSummaryEvent = z.infer<typeof FinancialSummaryEventSchema>;
