"use client";

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ApiError,
  approveAnalyticsFormulas,
  createConversation,
  deleteDocument,
  fetchModels,
  fetchSession,
  getConversation,
  getDocumentSchema,
  listConversations,
  listDeadLetterJobs,
  listDocuments,
  previewAnalyticsPlan,
  reindexDocument,
  retryDeadLetterJob,
  runAnalyticsFinance,
  uploadDocument,
} from "@/lib/api";

const ACTIVE_STAGES = new Set(["queued", "validating", "extracting", "indexing", "verifying"]);

export const zeoKeys = {
  session: ["zeo", "session"] as const,
  models: ["zeo", "models"] as const,
  documents: ["zeo", "documents"] as const,
  schema: (docId: string) => ["zeo", "documents", docId, "schema"] as const,
  dlq: ["zeo", "jobs", "dead-letter"] as const,
  conversations: ["zeo", "conversations"] as const,
  conversation: (id: string) => ["zeo", "conversations", id] as const,
};

/**
 * Checks whether an authenticated live backend session exists.
 * Never retries 401/503/offline errors so preview mode stays instant and quiet.
 */
export function useSessionQuery() {
  const query = useQuery({
    queryKey: zeoKeys.session,
    queryFn: ({ signal }) => fetchSession(signal),
    retry: false,
    staleTime: 60_000,
  });

  const status = query.error instanceof ApiError ? query.error.status : null;
  return {
    ...query,
    isLive: query.isSuccess && query.data !== null && query.data !== undefined,
    isUnauthenticated: query.isSuccess && query.data === null,
    isOffline: status === 0 || status === 502 || status === 503,
  };
}

export function useModelsQuery(enabled: boolean) {
  return useQuery({
    queryKey: zeoKeys.models,
    queryFn: ({ signal }) => fetchModels(signal),
    enabled,
    retry: false,
    staleTime: 30_000,
  });
}

export function useConversationsQuery(enabled: boolean) {
  return useQuery({
    queryKey: zeoKeys.conversations,
    queryFn: ({ signal }) => listConversations(signal),
    enabled,
    retry: 1,
    staleTime: 10_000,
  });
}

export function useConversationDetailQuery(id: string, enabled: boolean) {
  return useQuery({
    queryKey: zeoKeys.conversation(id),
    queryFn: ({ signal }) => getConversation(id, signal),
    enabled: enabled && Boolean(id),
    retry: false,
    staleTime: 5_000,
  });
}

export function useDocumentsQuery(enabled: boolean) {
  return useQuery({
    queryKey: zeoKeys.documents,
    queryFn: ({ signal }) => listDocuments(undefined, signal),
    enabled,
    retry: 1,
    staleTime: 5_000,
    // Auto-poll every 2s strictly while any uploaded document is actively ingesting.
    refetchInterval: (q) => {
      const hasActive = q.state.data?.items.some(
        (doc) => doc.import_state !== null && ACTIVE_STAGES.has(doc.import_state)
      );
      return hasActive ? 2_000 : false;
    },
  });
}

export function useDocumentSchemaQuery(documentId: string | null, enabled: boolean) {
  return useQuery({
    queryKey: zeoKeys.schema(documentId ?? ""),
    queryFn: ({ signal }) => getDocumentSchema(documentId ?? "", signal),
    enabled: enabled && Boolean(documentId),
    retry: false,
    staleTime: 30_000,
  });
}

export function useDeadLetterJobsQuery(enabled: boolean) {
  return useQuery({
    queryKey: zeoKeys.dlq,
    queryFn: ({ signal }) => listDeadLetterJobs(signal),
    enabled,
    retry: false,
    staleTime: 15_000,
  });
}

export function useUploadDocumentMutation() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (file: File) => uploadDocument(file),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: zeoKeys.documents });
      void qc.invalidateQueries({ queryKey: zeoKeys.dlq });
    },
  });
}

export function useDeleteDocumentMutation() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (documentId: string) => deleteDocument(documentId),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: zeoKeys.documents });
      void qc.invalidateQueries({ queryKey: zeoKeys.conversations });
    },
  });
}

export function useReindexDocumentMutation() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (documentId: string) => reindexDocument(documentId),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: zeoKeys.documents });
      void qc.invalidateQueries({ queryKey: zeoKeys.dlq });
    },
  });
}

export function useRetryDeadLetterJobMutation() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (jobId: string) => retryDeadLetterJob(jobId),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: zeoKeys.documents });
      void qc.invalidateQueries({ queryKey: zeoKeys.dlq });
    },
  });
}

export function useCreateConversationMutation() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (title?: string) => createConversation(title),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: zeoKeys.conversations });
    },
  });
}

export function usePreviewAnalyticsPlanMutation() {
  return useMutation({
    mutationFn: previewAnalyticsPlan,
  });
}

export function useApproveAnalyticsFormulasMutation() {
  return useMutation({
    mutationFn: approveAnalyticsFormulas,
  });
}

export function useRunAnalyticsFinanceMutation() {
  return useMutation({
    mutationFn: runAnalyticsFinance,
  });
}
