import { z } from "zod";
import { consumeSseStream, type SseParseCallbacks } from "./sse";
import {
  CitationRefSchema,
  TablePayloadSchema,
  AnalyticsCompositeEventSchema,
  ChartSpecSchema,
  SheetRelationshipSchema,
  FinancialMetricSchema,
  SensitivityTableSchema,
} from "./schemas";
import type { ModelAlias, OutputType, ZeoMode } from "./schemas";

// Keep CSRF token strictly in memory — never persist tokens in localStorage or sessionStorage.
let activeCsrfToken: string | null = null;

export function setCsrfToken(token: string | null): void {
  activeCsrfToken = token;
}

export function getCsrfToken(): string | null {
  return activeCsrfToken;
}

export function generateIdempotencyKey(prefix = "req"): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return `${prefix}_${crypto.randomUUID()}`;
  }
  return `${prefix}_${Date.now()}_${Math.random().toString(36).slice(2, 10)}`;
}

const BackendErrorEnvelopeSchema = z.object({
  error: z.object({
    code: z.string(),
    message: z.string().optional(),
    retryable: z.boolean().optional(),
    request_id: z.string().optional(),
  }),
});

export class ApiError extends Error {
  readonly status: number;
  readonly code: string;
  readonly retryable: boolean;
  readonly requestId?: string;

  constructor(params: {
    status: number;
    code: string;
    message: string;
    retryable?: boolean;
    requestId?: string;
  }) {
    super(params.message);
    this.name = "ApiError";
    this.status = params.status;
    this.code = params.code;
    this.retryable = params.retryable ?? false;
    this.requestId = params.requestId;
  }
}

export const SessionResponseSchema = z.object({
  owner_id: z.string(),
  display_name: z.string(),
  csrf_token: z.string(),
  features: z.object({
    knowledge_qdrant: z.boolean(),
    engine_ready: z.boolean(),
    document_upload: z.boolean(),
    analytics_execution: z.boolean(),
    image_generation: z.boolean(),
  }),
});
export type SessionResponse = z.infer<typeof SessionResponseSchema>;

export const ModelSlotViewSchema = z.object({
  alias: z.enum(["auto", "primary", "alternate"]),
  label: z.string(),
  status: z.enum(["ready", "unavailable"]),
  capabilities: z.array(z.string()),
  detail: z.string().optional(),
});
export type ModelSlotView = z.infer<typeof ModelSlotViewSchema>;

export const ModelsResponseSchema = z.object({
  models: z.array(ModelSlotViewSchema),
});
export type ModelsResponse = z.infer<typeof ModelsResponseSchema>;

export const ApiDocumentSummarySchema = z.object({
  id: z.string(),
  kind: z.enum(["pdf", "docx", "txt", "csv", "xlsx"]),
  display_name: z.string(),
  active_revision: z.number().int().nullable(),
  visibility: z.string(),
  import_state: z.string().nullable(),
  page_or_row_count: z.number().int().nullable(),
  qdrant_collection: z.string().nullable(),
  vector_count: z.number().int().nullable(),
  error_code: z.string().nullable(),
  updated_at: z.string(),
});
export type ApiDocumentSummary = z.infer<typeof ApiDocumentSummarySchema>;

export const DocumentsListResponseSchema = z.object({
  items: z.array(ApiDocumentSummarySchema),
  next_cursor: z.string().nullable(),
});
export type DocumentsListResponse = z.infer<typeof DocumentsListResponseSchema>;

export const DocumentStatusViewSchema = z.object({
  id: z.string(),
  kind: z.enum(["pdf", "docx", "txt", "csv", "xlsx"]),
  display_name: z.string(),
  visibility: z.string(),
  active_revision: z.number().int().nullable(),
  latest_revision_id: z.string().nullable(),
  latest_revision_number: z.number().int().nullable(),
  stage: z.string().nullable(),
  page_or_row_count: z.number().int().nullable(),
  vector_count: z.number().int().nullable(),
  qdrant_collection: z.string().nullable(),
  error_code: z.string().nullable(),
  updated_at: z.string(),
});
export type DocumentStatusView = z.infer<typeof DocumentStatusViewSchema>;

export const UploadDocumentResponseSchema = z.object({
  document_id: z.string(),
  revision_id: z.string(),
  revision_number: z.number().int(),
  job_id: z.string().optional(),
  stage: z.string(),
  duplicate: z.boolean(),
});
export type UploadDocumentResponse = z.infer<typeof UploadDocumentResponseSchema>;

export const ApiDatasetSchemaViewSchema = z.object({
  dataset_id: z.string(),
  document_id: z.string(),
  revision_id: z.string(),
  sheet_id: z.string(),
  sheet_name: z.string(),
  row_count: z.number().int(),
  schema: z.record(z.string(), z.unknown()),
  warnings: z.array(z.string()).or(z.unknown()),
});
export type ApiDatasetSchemaView = z.infer<typeof ApiDatasetSchemaViewSchema>;

export const DocumentWorkbookMetaSchema = z.object({
  workbook_id: z.string().nullable().optional(),
  snapshot_format: z.string().optional(),
  hidden_sheet_count: z.number().int().nonnegative().default(0),
});
export type DocumentWorkbookMeta = z.infer<typeof DocumentWorkbookMetaSchema>;

export const DocumentSchemaResponseSchema = z.object({
  document_id: z.string(),
  workbook: DocumentWorkbookMetaSchema.nullable().optional(),
  sheets: z.array(ApiDatasetSchemaViewSchema),
  relationships: z.array(SheetRelationshipSchema).optional().default([]),
  warnings: z.array(z.string()).optional().default([]),
});
export type DocumentSchemaResponse = z.infer<typeof DocumentSchemaResponseSchema>;

export const DeadLetterJobViewSchema = z.object({
  job_id: z.string(),
  job_type: z.string(),
  revision_id: z.string().nullable(),
  document_id: z.string().nullable(),
  attempts: z.number().int(),
  max_attempts: z.number().int(),
  error_code: z.string().nullable(),
  updated_at: z.string(),
});
export type DeadLetterJobView = z.infer<typeof DeadLetterJobViewSchema>;

export const DeadLetterJobsResponseSchema = z.object({
  items: z.array(DeadLetterJobViewSchema),
  next_cursor: z.string().nullable(),
});

export const ApiConversationSummarySchema = z.object({
  id: z.string(),
  title: z.string().nullable(),
  message_count: z.number().int(),
  created_at: z.string(),
  updated_at: z.string(),
});
export type ApiConversationSummary = z.infer<typeof ApiConversationSummarySchema>;

export const ConversationsListResponseSchema = z.object({
  items: z.array(ApiConversationSummarySchema),
  next_cursor: z.string().nullable(),
});

export const ApiMessageRecordSchema = z.object({
  id: z.string(),
  sequence_number: z.number().int(),
  role: z.enum(["user", "assistant"]),
  content: z.string(),
  outcome: z.enum(["answer", "clarification", "abstention", "partial"]).nullable(),
  status: z.enum(["provisional", "complete", "interrupted", "cancelled"]),
  run_id: z.string().nullable(),
  hidden_reason: z.string().nullable(),
  citations: z.array(CitationRefSchema).default([]),
  reports: z.array(z.object({
    table: TablePayloadSchema.optional(),
    chart: z.object({ result_id: z.string(), spec: ChartSpecSchema }).nullable().optional(),
    financial_summary: z.record(z.string(), z.unknown()).optional(),
    composite: AnalyticsCompositeEventSchema.nullable().optional(),
    sensitivity: SensitivityTableSchema.nullable().optional(),
  })).default([]),
  created_at: z.string(),
});
export type ApiMessageRecord = z.infer<typeof ApiMessageRecordSchema>;

export const ConversationDetailSchema = z.object({
  id: z.string(),
  title: z.string().nullable(),
  created_at: z.string(),
  updated_at: z.string(),
  messages: z.array(ApiMessageRecordSchema),
  next_cursor: z.string().nullable(),
});
export type ConversationDetail = z.infer<typeof ConversationDetailSchema>;

export const RunViewSchema = z.object({
  id: z.string(),
  conversation_id: z.string(),
  model_alias: z.string(),
  mode: z.string(),
  state: z.string(),
  outcome: z.string().nullable(),
  failure_code: z.string().nullable(),
  committed_answer: z.string().nullable(),
  input_tokens: z.number().int().nullable(),
  output_tokens: z.number().int().nullable(),
  cost_micro_usd: z.number().int().nullable(),
  source_refs: z.array(z.string()),
  created_at: z.string(),
  started_at: z.string().nullable(),
  finished_at: z.string().nullable(),
});
export type RunView = z.infer<typeof RunViewSchema>;

export const RunSourceViewSchema = z.object({
  run_id: z.string(),
  source_ref: z.string(),
  document_id: z.string(),
  revision_id: z.string(),
  chunk_id: z.string().nullable(),
  qdrant_point_id: z.string().nullable(),
  result_id: z.string().nullable(),
  locator: z.unknown(),
  evidence_hash: z.string(),
  available: z.boolean(),
  unavailable_reason: z.string().nullable(),
});
export type RunSourceView = z.infer<typeof RunSourceViewSchema>;

export const IdempotentRunResponseSchema = z.object({
  run_id: z.string(),
  state: z.string(),
  status_url: z.string(),
});
export type IdempotentRunResponse = z.infer<typeof IdempotentRunResponseSchema>;

export const AnalyticsResultSchema = z.object({
  result_id: z.string(),
  dataset_id: z.string(),
  revision: z.number().int(),
  sheet_id: z.string(),
  plan_hash: z.string(),
  compiler_version: z.string(),
  columns: z.array(
    z.object({
      key: z.string(),
      label: z.string(),
      col_type: z.string(),
      currency: z.string().optional(),
      minor_unit_digits: z.number().int().optional(),
    })
  ),
  rows: z.array(z.record(z.string(), z.unknown())),
  rows_matched: z.number().int(),
  truncated: z.boolean(),
  warnings: z.array(z.string()),
});
export type AnalyticsResult = z.infer<typeof AnalyticsResultSchema>;

export interface AnalyticsQueryPlan {
  dataset_id: string;
  revision: number;
  sheet_id: string;
  dimensions: Array<{
    column: string;
    transform?: "identity" | "calendar_quarter" | "calendar_month" | "calendar_year";
  }>;
  measures: Array<{
    column?: string;
    op: "sum" | "avg" | "min" | "max" | "row_count" | "non_null_count" | "distinct_count";
    alias: string;
  }>;
  filters?: Array<{
    column: string;
    op: "eq" | "ne" | "gt" | "gte" | "lt" | "lte" | "is_null" | "is_not_null";
    value?: string | number | boolean;
  }>;
  order?: Array<{
    field: string;
    direction?: "asc" | "desc";
  }>;
  limit?: number;
  allow_cached_formulas?: boolean;
}

export interface ChatDispatchInput {
  conversation_id: string;
  message: string;
  mode: ZeoMode;
  source_ids: string[];
  sheet_ids?: string[];
  model: ModelAlias;
  allow_fallback: boolean;
  output: OutputType[];
}

export const FormulaApprovalResponseSchema = z.object({
  approval_id: z.string(),
  revision_id: z.string(),
  plan_hash: z.string(),
  approved_columns: z.array(z.string()),
});
export type FormulaApprovalResponse = z.infer<typeof FormulaApprovalResponseSchema>;

export const AnalyticsFinanceResponseSchema = z.object({
  summary: z.object({
    result_id: z.string(),
    title: z.string(),
    metrics: z.array(FinancialMetricSchema),
    explanation: z.string(),
    provenance: z.object({
      result_id: z.string(),
      document_id: z.string(),
      revision: z.number().int(),
      sheet_id: z.string(),
      currency: z.string().nullable().optional(),
      time_window: z.string().nullable().optional(),
      rows_matched: z.number().int(),
      identities_verified: z.array(z.string()).default([]),
      warnings: z.array(z.string()).default([]),
      source_locator: z.string(),
    }),
  }),
  sensitivity: SensitivityTableSchema.nullable().optional(),
});
export type AnalyticsFinanceResponse = z.infer<typeof AnalyticsFinanceResponseSchema>;

export function friendlyErrorMessage(code: string, status?: number): string {
  switch (code) {
    case "AUTH_REQUIRED":
    case "UNAUTHORIZED":
      return "Your session needs to be refreshed. Please sign in to continue.";
    case "CSRF_FAILED":
      return "Your session needs a quick refresh. Please reload the page and try again.";
    case "SOURCE_NOT_READY":
      return "This source is still being prepared. Please try again in a moment.";
    case "NOT_FOUND":
      return "That item could not be found.";
    case "PAYLOAD_TOO_LARGE":
    case "FILE_TOO_LARGE":
      return "This file exceeds the 25 MB upload limit.";
    case "UNSUPPORTED_FORMAT":
      return "Unsupported file type. Upload a PDF, DOCX, TXT, CSV, or XLSX file.";
    case "NEEDS_OCR":
      return "This PDF doesn't contain readable text (it may be scanned or image-only), so it can't be searched yet.";
    case "NO_CHUNKS_EXTRACTED":
      return "No searchable text could be extracted from this file.";
    case "MALFORMED_DOCUMENT":
      return "This file couldn't be read. It may be corrupted or password-protected.";
    case "LIMIT_EXCEEDED":
      return "This file exceeds the supported size or page limit.";
    case "BLOB_NOT_FOUND":
      return "The uploaded file is no longer available. Please upload it again.";
    case "EMBEDDER_UNAVAILABLE":
    case "QDRANT_UNAVAILABLE":
      return "File indexing is temporarily unavailable. Please try again in a moment.";
    case "PARSER_PANIC":
      return "This file couldn't be processed. Please try a different copy.";
    case "STALE_REVISION":
      return "This file was updated. Please try again.";
    case "INGESTION_TIMEOUT":
      return "This file is still being prepared. Please check Files in a moment.";
    case "INVALID_CITATION":
      return "This response could not be matched to your sources and was stopped.";
    case "NO_EVIDENCE":
      return "The selected sources do not contain enough information to answer that.";
    case "UNCITED_CLAIM":
      return "Part of this response did not reference a specific source.";
    case "CONTEXT_TRUNCATED":
      return "Some lower-ranked passages were omitted to fit the response limit.";
    case "NETWORK_TIMEOUT":
      return "Slow internet. Check your connection.";
    case "DEADLINE_EXCEEDED":
      return "Slow internet. Check your connection and try again.";
    case "OUTPUT_TRUNCATED":
      return "The response stopped before finishing. Try asking a more specific question.";
    case "RATE_LIMITED":
      return "Too many requests right now. Please wait a moment and try again.";
    case "CALCULATION_FAILED":
      return "The calculation could not be completed. Check the spreadsheet and try again.";
    case "INVALID_REQUEST":
      return "That request could not be processed. Please check your input and try again.";
    case "DEPENDENCY_UNAVAILABLE":
    case "BACKEND_OFFLINE":
      return "The assistant is temporarily unavailable. Please try again in a moment.";
    case "CANCELLED_BY_USER":
    case "CANCELLED":
    case "CLIENT_DISCONNECTED":
      return "Response stopped.";
    default:
      if (status !== undefined && status >= 500) {
        return "The assistant is temporarily unavailable. Please try again in a moment.";
      }
      return "Something went wrong. Please try again.";
  }
}

async function parseErrorResponse(response: Response): Promise<ApiError> {
  try {
    const raw = (await response.json()) as unknown;
    const parsed = BackendErrorEnvelopeSchema.safeParse(raw);
    if (parsed.success) {
      const code = parsed.data.error.code;
      return new ApiError({
        status: response.status,
        code,
        message: friendlyErrorMessage(code, response.status),
        retryable: parsed.data.error.retryable,
        requestId: parsed.data.error.request_id,
      });
    }
  } catch {
    // Response may be empty or non-JSON.
  }
  const code = response.status === 401 ? "UNAUTHORIZED" : "DEPENDENCY_UNAVAILABLE";
  return new ApiError({
    status: response.status,
    code,
    message: friendlyErrorMessage(code, response.status),
    retryable: response.status >= 500,
  });
}

async function apiFetch<T>(
  path: string,
  options: {
    method?: string;
    body?: BodyInit | null;
    headers?: Record<string, string>;
    schema?: z.ZodType<T>;
    csrf?: boolean;
    signal?: AbortSignal;
  } = {}
): Promise<T> {
  const headers: Record<string, string> = { ...(options.headers ?? {}) };
  if (options.csrf && activeCsrfToken) {
    headers["X-CSRF-Token"] = activeCsrfToken;
  }

  let response: Response;
  try {
    response = await fetch(path, {
      method: options.method ?? "GET",
      credentials: "same-origin",
      headers,
      body: options.body,
      signal: options.signal,
    });
  } catch (err) {
    if (err instanceof DOMException && err.name === "AbortError") {
      throw err;
    }
    throw new ApiError({
      status: 0,
      code: "BACKEND_OFFLINE",
      message: "Backend server is unreachable.",
      retryable: true,
    });
  }

  if (!response.ok) {
    throw await parseErrorResponse(response);
  }

  if (!options.schema) {
    return undefined as T;
  }

  const json = (await response.json()) as unknown;
  return options.schema.parse(json);
}

export const SessionProbeSchema = z.discriminatedUnion("live", [
  z.object({
    live: z.literal(true),
    session: SessionResponseSchema,
  }),
  z.object({
    live: z.literal(false),
    reason: z.enum(["offline", "unauthenticated", "unavailable"]),
  }),
]);
export type SessionProbe = z.infer<typeof SessionProbeSchema>;

export async function fetchSession(signal?: AbortSignal): Promise<SessionResponse | null> {
  const probe = await apiFetch("/api/session", {
    schema: SessionProbeSchema,
    signal,
  });
  if (!probe.live) {
    setCsrfToken(null);
    return null;
  }
  setCsrfToken(probe.session.csrf_token);
  return probe.session;
}

export async function logoutSession(): Promise<void> {
  await apiFetch("/api/v1/session/logout", {
    method: "POST",
    csrf: true,
  });
  setCsrfToken(null);
}

export async function fetchModels(signal?: AbortSignal): Promise<ModelsResponse> {
  return apiFetch("/api/v1/models", {
    schema: ModelsResponseSchema,
    signal,
  });
}

export async function listDocuments(
  state?: string,
  signal?: AbortSignal
): Promise<DocumentsListResponse> {
  const qs = state ? `?state=${encodeURIComponent(state)}` : "";
  return apiFetch(`/api/v1/documents${qs}`, {
    schema: DocumentsListResponseSchema,
    signal,
  });
}

export async function uploadDocument(
  file: File,
  idempotencyKey = generateIdempotencyKey("upload")
): Promise<UploadDocumentResponse> {
  const form = new FormData();
  form.append("file", file, file.name);
  return apiFetch("/api/v1/documents", {
    method: "POST",
    body: form,
    csrf: true,
    headers: { "Idempotency-Key": idempotencyKey },
    schema: UploadDocumentResponseSchema,
  });
}

export async function getDocumentSchema(
  documentId: string,
  signal?: AbortSignal
): Promise<DocumentSchemaResponse> {
  return apiFetch(`/api/v1/documents/${encodeURIComponent(documentId)}/schema`, {
    schema: DocumentSchemaResponseSchema,
    signal,
  });
}

export async function getDocumentStatus(
  documentId: string,
  signal?: AbortSignal
): Promise<DocumentStatusView> {
  return apiFetch(`/api/v1/documents/${encodeURIComponent(documentId)}/status`, {
    schema: DocumentStatusViewSchema,
    signal,
  });
}

export type WaitForDocumentsResult =
  | { ok: true }
  | {
      ok: false;
      documentId?: string;
      displayName?: string;
      code: string;
      message: string;
    };

function sleepWithAbort(ms: number, signal?: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) {
      reject(new DOMException("Aborted", "AbortError"));
      return;
    }
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    const onAbort = () => {
      clearTimeout(timer);
      reject(new DOMException("Aborted", "AbortError"));
    };
    signal?.addEventListener("abort", onAbort, { once: true });
  });
}

/**
 * Polls `/api/v1/documents/{id}/status` until every source has an active ready revision,
 * fails fast on `needs_input` / `failed`, and stops immediately if aborted.
 */
export async function waitForDocumentsReady(
  sourceIds: string[],
  options: {
    signal?: AbortSignal;
    timeoutMs?: number;
    pollIntervalMs?: number;
    onStage?: (stage: string, displayName: string) => void;
    statusFetcher?: (id: string, signal?: AbortSignal) => Promise<DocumentStatusView>;
  } = {}
): Promise<WaitForDocumentsResult> {
  const uniqueIds = Array.from(new Set(sourceIds.map((id) => id.trim()).filter(Boolean)));
  if (uniqueIds.length === 0) {
    return { ok: true };
  }

  const timeoutMs = options.timeoutMs ?? 90_000;
  const pollIntervalMs = options.pollIntervalMs ?? 500;
  const fetchStatus = options.statusFetcher ?? getDocumentStatus;
  const deadline = Date.now() + timeoutMs;
  const pending = new Set<string>(uniqueIds);

  while (pending.size > 0) {
    const idsToCheck = Array.from(pending);
    const statuses = await Promise.all(
      idsToCheck.map((docId) => fetchStatus(docId, options.signal))
    );

    for (const status of statuses) {
      const stage = status.stage ?? "";
      if (status.active_revision !== null && (stage === "ready" || stage === "")) {
        pending.delete(status.id);
        continue;
      }
      if (status.active_revision !== null && (stage === "needs_input" || stage === "failed")) {
        // An older healthy revision is still active and queryable.
        pending.delete(status.id);
        continue;
      }
      if (stage === "needs_input" || stage === "failed") {
        const code =
          status.error_code ?? (stage === "needs_input" ? "NEEDS_OCR" : "MALFORMED_DOCUMENT");
        return {
          ok: false,
          documentId: status.id,
          displayName: status.display_name,
          code,
          message: friendlyErrorMessage(code),
        };
      }
      options.onStage?.(stage || "queued", status.display_name);
    }

    if (pending.size === 0) {
      return { ok: true };
    }
    if (Date.now() >= deadline) {
      return {
        ok: false,
        code: "INGESTION_TIMEOUT",
        message: friendlyErrorMessage("INGESTION_TIMEOUT"),
      };
    }
    await sleepWithAbort(pollIntervalMs, options.signal);
  }

  return { ok: true };
}

export async function reindexDocument(
  documentId: string,
  idempotencyKey = generateIdempotencyKey("reindex")
): Promise<void> {
  await apiFetch(`/api/v1/documents/${encodeURIComponent(documentId)}/reindex`, {
    method: "POST",
    csrf: true,
    headers: {
      "Content-Type": "application/json",
      "Idempotency-Key": idempotencyKey,
    },
    body: JSON.stringify({}),
  });
}

export async function deleteDocument(documentId: string): Promise<void> {
  await apiFetch(`/api/v1/documents/${encodeURIComponent(documentId)}`, {
    method: "DELETE",
    csrf: true,
  });
}

export async function listDeadLetterJobs(
  signal?: AbortSignal
): Promise<z.infer<typeof DeadLetterJobsResponseSchema>> {
  return apiFetch("/api/v1/jobs/dead-letter", {
    schema: DeadLetterJobsResponseSchema,
    signal,
  });
}

export async function retryDeadLetterJob(jobId: string): Promise<void> {
  await apiFetch(`/api/v1/jobs/${encodeURIComponent(jobId)}/retry`, {
    method: "POST",
    csrf: true,
  });
}

export async function createConversation(title?: string): Promise<ApiConversationSummary> {
  return apiFetch("/api/v1/conversations", {
    method: "POST",
    csrf: true,
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(title ? { title } : {}),
    schema: ApiConversationSummarySchema,
  });
}

export async function listConversations(
  signal?: AbortSignal
): Promise<z.infer<typeof ConversationsListResponseSchema>> {
  return apiFetch("/api/v1/conversations?limit=50", {
    schema: ConversationsListResponseSchema,
    signal,
  });
}

export async function getConversation(
  conversationId: string,
  signal?: AbortSignal
): Promise<ConversationDetail> {
  return apiFetch(`/api/v1/conversations/${encodeURIComponent(conversationId)}?limit=100`, {
    schema: ConversationDetailSchema,
    signal,
  });
}

export async function getRun(runId: string, signal?: AbortSignal): Promise<RunView> {
  return apiFetch(`/api/v1/runs/${encodeURIComponent(runId)}`, {
    schema: RunViewSchema,
    signal,
  });
}

export async function cancelRun(runId: string): Promise<void> {
  await apiFetch(`/api/v1/runs/${encodeURIComponent(runId)}/cancel`, {
    method: "POST",
    csrf: true,
  });
}

export async function getRunSource(
  runId: string,
  sourceRef: string,
  signal?: AbortSignal
): Promise<RunSourceView> {
  return apiFetch(
    `/api/v1/runs/${encodeURIComponent(runId)}/sources/${encodeURIComponent(sourceRef)}`,
    {
      schema: RunSourceViewSchema,
      signal,
    }
  );
}

export async function runAnalyticsQuery(plan: AnalyticsQueryPlan): Promise<AnalyticsResult> {
  return apiFetch("/api/v1/analytics/query", {
    method: "POST",
    csrf: true,
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(plan),
    schema: AnalyticsResultSchema,
  });
}

export async function previewAnalyticsPlan(payload: {
  dataset_id: string;
  sheet_id: string;
  revision: number;
  message?: string;
  question?: string;
  conversation_id?: string;
  previous_plan_id?: string;
  allow_model_plan?: boolean;
}): Promise<Record<string, unknown>> {
  return apiFetch("/api/v1/analytics/plan", {
    method: "POST",
    csrf: true,
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(payload),
    schema: z.record(z.string(), z.unknown()),
  });
}

export async function approveAnalyticsFormulas(payload: {
  plan: AnalyticsQueryPlan;
  confirm_cached_formulas: boolean;
}): Promise<FormulaApprovalResponse> {
  return apiFetch("/api/v1/analytics/approvals", {
    method: "POST",
    csrf: true,
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(payload),
    schema: FormulaApprovalResponseSchema,
  });
}

export async function runAnalyticsFinance(payload: {
  dataset_id: string;
  sheet_id: string;
  revision: number;
  assumptions?: Record<string, unknown>;
  allow_cached_formulas?: boolean;
  spec: Record<string, unknown>;
}): Promise<AnalyticsFinanceResponse> {
  return apiFetch("/api/v1/analytics/finance", {
    method: "POST",
    csrf: true,
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(payload),
    schema: AnalyticsFinanceResponseSchema,
  });
}

export type LiveChatResult =
  | { kind: "streamed" }
  | { kind: "idempotent"; replay: IdempotentRunResponse };

/**
 * Dispatches POST /api/v1/chat with CSRF + Idempotency-Key and branches cleanly on
 * text/event-stream vs idempotent JSON replay. Throws structured ApiError on non-2xx.
 */
export async function streamLiveChat(
  payload: ChatDispatchInput,
  callbacks: SseParseCallbacks,
  options: { idempotencyKey?: string; signal?: AbortSignal } = {}
): Promise<LiveChatResult> {
  const headers: Record<string, string> = {
    "Content-Type": "application/json",
    "Idempotency-Key": options.idempotencyKey ?? generateIdempotencyKey("chat"),
  };
  if (activeCsrfToken) {
    headers["X-CSRF-Token"] = activeCsrfToken;
  }

  let response: Response;
  try {
    response = await fetch("/api/v1/chat", {
      method: "POST",
      credentials: "same-origin",
      headers,
      body: JSON.stringify(payload),
      signal: options.signal,
    });
  } catch (err) {
    if (err instanceof DOMException && err.name === "AbortError") {
      throw err;
    }
    throw new ApiError({
      status: 0,
      code: "BACKEND_OFFLINE",
      message: "Backend server is unreachable.",
      retryable: true,
    });
  }

  if (!response.ok) {
    throw await parseErrorResponse(response);
  }

  const contentType = response.headers.get("content-type") ?? "";
  if (contentType.includes("application/json")) {
    const json = (await response.json()) as unknown;
    return {
      kind: "idempotent",
      replay: IdempotentRunResponseSchema.parse(json),
    };
  }

  if (!response.body) {
    throw new ApiError({
      status: response.status,
      code: "EMPTY_STREAM",
      message: "Chat response body was empty.",
      retryable: true,
    });
  }

  await consumeSseStream(response.body, callbacks, options.signal);
  return { kind: "streamed" };
}
