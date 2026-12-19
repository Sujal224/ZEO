import { z } from "zod";
import { consumeSseStream, type SseParseCallbacks } from "./sse";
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

export const DocumentSchemaResponseSchema = z.object({
  document_id: z.string(),
  sheets: z.array(ApiDatasetSchemaViewSchema),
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
  model: ModelAlias;
  allow_fallback: boolean;
  output: OutputType[];
}

async function parseErrorResponse(response: Response): Promise<ApiError> {
  const fallback = `Request failed (HTTP ${response.status})`;
  try {
    const raw = (await response.json()) as unknown;
    const parsed = BackendErrorEnvelopeSchema.safeParse(raw);
    if (parsed.success) {
      return new ApiError({
        status: response.status,
        code: parsed.data.error.code,
        message: parsed.data.error.message ?? parsed.data.error.code,
        retryable: parsed.data.error.retryable,
        requestId: parsed.data.error.request_id,
      });
    }
  } catch {
    // Response may be empty or non-JSON (e.g. proxy 502 when backend is stopped).
  }
  return new ApiError({
    status: response.status,
    code: response.status === 401 ? "UNAUTHORIZED" : "DEPENDENCY_UNAVAILABLE",
    message: fallback,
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

export async function reindexDocument(documentId: string): Promise<void> {
  await apiFetch(`/api/v1/documents/${encodeURIComponent(documentId)}/reindex`, {
    method: "POST",
    csrf: true,
    headers: { "Content-Type": "application/json" },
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
