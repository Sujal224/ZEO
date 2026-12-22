import { z } from "zod";
import {
  AnalysisClarificationEventSchema,
  AnalysisPlanEventSchema,
  AnalyticsCompositeEventSchema,
  ChartSpecSchema,
  FinancialSummaryEventSchema,
  FormulaWarningEventSchema,
  SensitivityTableSchema,
  TablePayloadSchema,
  WorkbookResolvedEventSchema,
} from "./analytics/contracts";
export {
  AnalysisClarificationEventSchema,
  AnalysisPlanEventSchema,
  AnalyticsCompositeEventSchema,
  ChartKindSchema,
  ChartSpecSchema,
  ClarificationOptionSchema,
  CompositeKpiSchema,
  CompositeRankItemSchema,
  CompositeSectionSchema,
  FinancialMetricSchema,
  FinancialMetricValueSchema,
  FinancialSummaryEventSchema,
  FormulaWarningEventSchema,
  SensitivityAxisSchema,
  SensitivityCellSchema,
  SensitivityTableSchema,
  SheetRelationshipSchema,
  TableCellSchema,
  TableColumnSchema,
  TablePayloadSchema,
  WorkbookResolvedEventSchema,
  WorkbookSheetSummarySchema,
} from "./analytics/contracts";
export type {
  AnalysisClarificationEvent,
  AnalysisPlanEvent,
  AnalyticsCompositeEvent,
  ChartKind,
  ChartSpec,
  ClarificationOption,
  CompositeKpi,
  CompositeRankItem,
  CompositeSection,
  FinancialMetric,
  FinancialMetricValue,
  FinancialSummaryEvent,
  FormulaWarningEvent,
  SensitivityAxis,
  SensitivityCell,
  SensitivityTable,
  SheetRelationship,
  TableCell,
  TableColumn,
  TablePayload,
  WorkbookResolvedEvent,
  WorkbookSheetSummary,
} from "./analytics/contracts";

export const ModeSchema = z.enum([
  "auto",
  "chat",
  "documents",
  "analytics",
  "mixed",
  "image",
]);
export type ZeoMode = z.infer<typeof ModeSchema>;

export const ModelAliasSchema = z.enum(["auto", "primary", "alternate"]);
export type ModelAlias = z.infer<typeof ModelAliasSchema>;

export const OutputTypeSchema = z.enum([
  "text",
  "citations",
  "table",
  "chart",
  "image",
]);
export type OutputType = z.infer<typeof OutputTypeSchema>;

export const ImportStageSchema = z.enum([
  "queued",
  "validating",
  "extracting",
  "indexing",
  "verifying",
  "ready",
  "needs_input",
  "failed",
]);
export type ImportStage = z.infer<typeof ImportStageSchema>;

export const ProcessingPhaseSchema = z.enum([
  "perception",
  "computation",
  "expression",
]);
export type ProcessingPhase = z.infer<typeof ProcessingPhaseSchema>;

export const DocumentKindSchema = z.enum(["pdf", "docx", "txt", "csv", "xlsx"]);
export type DocumentKind = z.infer<typeof DocumentKindSchema>;

export const DocumentRecordSchema = z.object({
  id: z.string(),
  displayName: z.string(),
  kind: DocumentKindSchema,
  revision: z.number().int().positive(),
  stage: ImportStageSchema,
  sizeBytes: z.number().int().nonnegative(),
  pagesOrRows: z.string(),
  warnings: z.array(z.string()).default([]),
  updatedAt: z.string(),
});
export type DocumentRecord = z.infer<typeof DocumentRecordSchema>;

export const ColumnSchemaInfoSchema = z.object({
  id: z.string(),
  originalName: z.string(),
  type: z.enum(["date", "integer_minor_units", "string", "decimal", "boolean"]),
  unit: z.string().nullable(),
  nullable: z.boolean(),
  nullCount: z.number().int().nonnegative(),
  notes: z.string().nullable(),
});

export const DatasetSchemaPreviewSchema = z.object({
  datasetId: z.string(),
  documentId: z.string(),
  sheetId: z.string(),
  sheetName: z.string(),
  range: z.string(),
  rowCount: z.number().int().nonnegative(),
  currency: z.string().nullable(),
  minorUnitDigits: z.number().int().nonnegative().nullable(),
  hasFormulas: z.boolean(),
  columns: z.array(ColumnSchemaInfoSchema),
  warnings: z.array(z.string()),
});
export type DatasetSchemaPreview = z.infer<typeof DatasetSchemaPreviewSchema>;

export const CitationRefSchema = z.object({
  ref: z.string(),
  source_id: z.string(),
  revision: z.number().int().positive(),
  label: z.string(),
  page: z.number().int().positive().optional(),
  locator: z.string().optional(),
  excerpt: z.string().optional(),
  unavailable: z.boolean().optional(),
});
export type CitationRef = z.infer<typeof CitationRefSchema>;

export const RunMetricsSchema = z.object({
  retrieval_ms: z.number().nonnegative().nullable().optional(),
  ttft_ms: z.number().nonnegative().nullable().optional(),
  output_tokens: z.number().int().nonnegative().nullable().optional(),
});
export type RunMetrics = z.infer<typeof RunMetricsSchema>;

export const RunStartedEventSchema = z.object({
  v: z.literal(1),
  type: z.literal("run.started"),
  run_id: z.string(),
  model: z.string(),
  mode: ModeSchema,
});

export const StageEventSchema = z.object({
  v: z.literal(1),
  type: z.literal("stage"),
  run_id: z.string(),
  name: z.string(),
});

export const CitationEventSchema = z.object({
  v: z.literal(1),
  type: z.literal("citation"),
  run_id: z.string(),
  ref: z.string(),
  source_id: z.string(),
  revision: z.number().int().positive(),
  page: z.number().int().positive().optional(),
  label: z.string(),
  locator: z.string().optional(),
  excerpt: z.string().optional(),
});

export const TextDeltaEventSchema = z.object({
  v: z.literal(1),
  type: z.literal("text.delta"),
  run_id: z.string(),
  text: z.string(),
});

export const TableEventSchema = TablePayloadSchema.extend({
  v: z.literal(1),
  type: z.literal("table"),
  run_id: z.string(),
});

export const ChartEventSchema = z.object({
  v: z.literal(1),
  type: z.literal("chart"),
  run_id: z.string(),
  result_id: z.string(),
  spec: ChartSpecSchema,
});

export const ImageEventSchema = z.object({
  v: z.literal(1),
  type: z.literal("image"),
  run_id: z.string(),
  asset_id: z.string(),
  alt: z.string(),
  mime: z.string(),
});

export const WarningEventSchema = z.object({
  v: z.literal(1),
  type: z.literal("warning"),
  run_id: z.string(),
  code: z.string(),
  message: z.string(),
});

export const MetricsEventSchema = z.object({
  v: z.literal(1),
  type: z.literal("metrics"),
  run_id: z.string(),
  retrieval_ms: z.number().nullable().optional(),
  ttft_ms: z.number().nullable().optional(),
  output_tokens: z.number().nullable().optional(),
});

export const RunCompletedEventSchema = z.object({
  v: z.literal(1),
  type: z.literal("run.completed"),
  run_id: z.string(),
  outcome: z.enum(["answer", "clarification", "abstention", "partial"]),
  message_id: z.string(),
  source_refs: z.array(z.string()),
});

export const RunFailedEventSchema = z.object({
  v: z.literal(1),
  type: z.literal("run.failed"),
  run_id: z.string(),
  code: z.string(),
  retryable: z.boolean(),
});

export const RunCancelledEventSchema = z.object({
  v: z.literal(1),
  type: z.literal("run.cancelled"),
  run_id: z.string(),
  reason: z.string(),
});

export const StreamEventSchema = z.discriminatedUnion("type", [
  RunStartedEventSchema,
  StageEventSchema,
  WorkbookResolvedEventSchema,
  FormulaWarningEventSchema,
  FinancialSummaryEventSchema,
  AnalyticsCompositeEventSchema,
  AnalysisPlanEventSchema,
  AnalysisClarificationEventSchema,
  CitationEventSchema,
  TextDeltaEventSchema,
  TableEventSchema,
  ChartEventSchema,
  ImageEventSchema,
  WarningEventSchema,
  MetricsEventSchema,
  RunCompletedEventSchema,
  RunFailedEventSchema,
  RunCancelledEventSchema,
]);
export type StreamEvent = z.infer<typeof StreamEventSchema>;

export const ChatMessageSchema = z.object({
  id: z.string(),
  role: z.enum(["user", "assistant"]),
  content: z.string(),
  outcome: z.enum(["answer", "clarification", "abstention", "partial"]).optional(),
  status: z.enum(["provisional", "complete", "interrupted", "cancelled"]).default("complete"),
  runId: z.string().optional(),
  citations: z.array(CitationRefSchema).default([]),
  tables: z.array(TablePayloadSchema).default([]),
  charts: z.array(z.object({ result_id: z.string(), spec: ChartSpecSchema })).default([]),
  workbookResolved: WorkbookResolvedEventSchema.optional(),
  formulaWarnings: z.array(FormulaWarningEventSchema).optional(),
  financialSummaries: z.array(FinancialSummaryEventSchema).optional(),
  compositeDashboard: AnalyticsCompositeEventSchema.optional(),
  sensitivityTables: z.array(SensitivityTableSchema).optional(),
  analysisPlan: AnalysisPlanEventSchema.optional(),
  clarifications: z.array(AnalysisClarificationEventSchema).optional(),
  warnings: z.array(z.object({ code: z.string(), message: z.string() })).default([]),
  metrics: RunMetricsSchema.optional(),
  mermaid: z.string().optional(),
  createdAt: z.string(),
});
export type ChatMessage = z.infer<typeof ChatMessageSchema>;

export const ConversationSummarySchema = z.object({
  id: z.string(),
  index: z.string(),
  title: z.string(),
  sourceLabel: z.string(),
  lastOpened: z.string(),
  mode: ModeSchema,
});
export type ConversationSummary = z.infer<typeof ConversationSummarySchema>;
