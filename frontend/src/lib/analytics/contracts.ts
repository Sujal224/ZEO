import { z } from "zod";

export const ChartKindSchema = z.enum([
  "bar",
  "grouped_bar",
  "stacked_bar",
  "line",
  "area",
  "waterfall",
  "cash_flow",
  "scatter",
  "pie",
]);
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
  subtitle: z.string().optional(),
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

export const SheetRelationshipSchema = z.object({
  left_sheet_id: z.string(),
  right_sheet_id: z.string(),
  left_column: z.string().optional(),
  right_column: z.string().optional(),
  key_pairs: z
    .array(
      z.object({
        left_column: z.string(),
        right_column: z.string(),
      })
    )
    .optional(),
  cardinality: z.string(),
  unmatched_left: z.number().int().nonnegative().optional(),
  unmatched_right: z.number().int().nonnegative().optional(),
  duplication_risk: z.boolean().optional(),
  confidence: z.number().min(0).max(1).optional(),
});
export type SheetRelationship = z.infer<typeof SheetRelationshipSchema>;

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

export const SensitivityAxisSchema = z.object({
  variable: z.string(),
  label: z.string(),
  values: z.array(z.number()),
  formatted_values: z.array(z.string()),
});
export type SensitivityAxis = z.infer<typeof SensitivityAxisSchema>;

export const SensitivityCellSchema = z.object({
  row_index: z.number().int().nonnegative(),
  col_index: z.number().int().nonnegative(),
  value: z.number().nullable(),
  formatted: z.string(),
});
export type SensitivityCell = z.infer<typeof SensitivityCellSchema>;

export const SensitivityTableSchema = z.object({
  result_id: z.string().optional(),
  title: z.string(),
  target: z.string(),
  currency: z.string(),
  minor_unit_digits: z.number().int().min(0).max(6),
  row_axis: SensitivityAxisSchema,
  col_axis: SensitivityAxisSchema.optional(),
  base_value: z.number().nullable(),
  base_formatted: z.string(),
  cells: z.array(SensitivityCellSchema),
});
export type SensitivityTable = z.infer<typeof SensitivityTableSchema>;

export const AnalysisPlanEventSchema = z.object({
  v: z.literal(1),
  type: z.literal("analysis.plan"),
  run_id: z.string(),
  plan_hash: z.string(),
  summary: z.string(),
  sheet_ids: z.array(z.string()).default([]),
  assumptions: z.array(z.string()).default([]),
  requires_confirmation: z.boolean().default(false),
});
export type AnalysisPlanEvent = z.infer<typeof AnalysisPlanEventSchema>;

export const ClarificationOptionSchema = z.object({
  id: z.string(),
  label: z.string(),
  prompt: z.string(),
  sheet_ids: z.array(z.string()).optional(),
});
export type ClarificationOption = z.infer<typeof ClarificationOptionSchema>;

export const AnalysisClarificationEventSchema = z.object({
  v: z.literal(1),
  type: z.literal("analysis.clarification"),
  run_id: z.string(),
  kind: z.enum(["sheet_selection", "relationship", "formula_cache", "assumption"]),
  title: z.string(),
  prompt: z.string(),
  options: z.array(ClarificationOptionSchema).default([]),
  relationships: z.array(SheetRelationshipSchema).default([]),
});
export type AnalysisClarificationEvent = z.infer<typeof AnalysisClarificationEventSchema>;

export const CompositeKpiSchema = z.object({
  id: z.string(),
  label: z.string(),
  formatted: z.string(),
  kind: z.enum(["money", "percent", "ratio", "integer", "decimal", "text", "undefined"]),
  formula_note: z.string(),
  accent: z.boolean().default(false),
});
export type CompositeKpi = z.infer<typeof CompositeKpiSchema>;

export const CompositeRankItemSchema = z.object({
  rank: z.number().int().positive(),
  label: z.string(),
  formatted: z.string(),
  share: z.number().min(0).max(1),
  secondary: z.string().nullable().optional(),
});
export type CompositeRankItem = z.infer<typeof CompositeRankItemSchema>;

export const CompositeSectionSchema = z.object({
  result_id: z.string(),
  title: z.string(),
  visual: z.enum(["auto", "kpi", "ranking", "bar", "line", "table"]),
  table: TablePayloadSchema,
  chart: z
    .object({
      type: z.literal("chart").optional(),
      result_id: z.string(),
      spec: ChartSpecSchema,
    })
    .nullable()
    .optional(),
  rank_items: z.array(CompositeRankItemSchema).default([]),
  primary_label: z.string().nullable().optional(),
  truncated: z.boolean().default(false),
  provenance: z.string().optional(),
});
export type CompositeSection = z.infer<typeof CompositeSectionSchema>;

export const AnalyticsCompositeEventSchema = z.object({
  v: z.literal(1).optional(),
  type: z.literal("analytics.composite"),
  run_id: z.string().optional(),
  result_id: z.string(),
  sheet_name: z.string(),
  sheet_range: z.string(),
  revision: z.number().int().positive(),
  rows_matched: z.number().int().nonnegative(),
  plan_hash: z.string(),
  compiler_version: z.string(),
  kpis: z.array(CompositeKpiSchema).default([]),
  sections: z.array(CompositeSectionSchema).default([]),
  assumptions: z.array(z.string()).default([]),
  omitted: z.array(z.string()).default([]),
});
export type AnalyticsCompositeEvent = z.infer<typeof AnalyticsCompositeEventSchema>;

export const PrecisionStatusSchema = z.enum(["exact", "approximate", "legacy_float"]);
export type PrecisionStatus = z.infer<typeof PrecisionStatusSchema>;

export const CellBindingKeySchema = z.object({
  result_id: z.string(),
  node_id: z.string(),
  row_key: z.string(),
  field_id: z.string(),
});
export type CellBindingKey = z.infer<typeof CellBindingKeySchema>;

export const SourceLocatorSchema = z.object({
  sheet_id: z.string(),
  row_num: z.number().int().positive(),
});
export type SourceLocator = z.infer<typeof SourceLocatorSchema>;

export const BoundCellSchema = z.object({
  key: CellBindingKeySchema,
  exact_value: z.string().nullable().optional(),
  display: z.string(),
  precision: PrecisionStatusSchema,
  null_reason: z.string().nullable().optional(),
  undefined_reason: z.string().nullable().optional(),
  unavailable_reason: z.string().nullable().optional(),
  sources: z.array(SourceLocatorSchema).default([]),
});
export type BoundCell = z.infer<typeof BoundCellSchema>;

export const SelectionMetaSchema = z.object({
  total_rows: z.number().int().nonnegative(),
  displayed_rows: z.number().int().nonnegative(),
  cutoff_tied: z.boolean(),
  tie_detected: z.boolean(),
  denominator_scope: z.string().nullable().optional(),
});
export type SelectionMeta = z.infer<typeof SelectionMetaSchema>;

export const BoundNodeSectionSchema = z.object({
  request_id: z.string(),
  node_id: z.string(),
  view: z.string(),
  field_order: z.array(z.string()),
  selection_meta: SelectionMetaSchema.nullable().optional(),
  cells: z.array(BoundCellSchema),
});
export type BoundNodeSection = z.infer<typeof BoundNodeSectionSchema>;

export const GraphEvidenceResultSchema = z.object({
  result_id: z.string(),
  graph_hash: z.string(),
  engine_version: z.string(),
  dataset_id: z.string(),
  revision: z.number().int().positive(),
  snapshot_digest: z.string(),
  sections: z.array(BoundNodeSectionSchema),
  bindings: z.record(z.string(), BoundCellSchema),
  warnings: z.array(z.string()).default([]),
});
export type GraphEvidenceResult = z.infer<typeof GraphEvidenceResultSchema>;

export const GraphExecutionResponseSchema = z.object({
  kind: z.literal("calculation_graph_v1"),
  evidence: GraphEvidenceResultSchema,
  total_row_visits: z.number().int().nonnegative(),
});
export type GraphExecutionResponse = z.infer<typeof GraphExecutionResponseSchema>;
