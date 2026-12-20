"use client";

import { useState } from "react";
import { useQueries } from "@tanstack/react-query";
import { getDocumentStatus } from "@/lib/api";

export interface PendingAttachment {
  id: string;
  name: string;
  file?: File;
}

interface UseActiveSourcesOptions {
  initialSourceIds: string[];
  enabled: boolean;
  uploadFile: (file: File) => Promise<{ document_id: string }>;
}

/**
 * Coordinates active thread source IDs, URL synchronization, TanStack status polling,
 * and workbook-only replacement when attaching a new spreadsheet on follow-ups.
 */
export function useActiveSources({
  initialSourceIds,
  enabled,
  uploadFile,
}: UseActiveSourcesOptions) {
  const [activeSourceIds, setActiveSourceIds] = useState(initialSourceIds);
  const activeFiles = useQueries({
    queries: activeSourceIds.map((sourceId) => ({
      queryKey: ["zeo", "source", sourceId],
      queryFn: ({ signal }: { signal: AbortSignal }) => getDocumentStatus(sourceId, signal),
      enabled,
      retry: false,
      staleTime: 60_000,
    })),
  });

  function updateSources(ids: string[]) {
    setActiveSourceIds(ids);
    // Keep reloads in sync without replaying the original landing-page prompt.
    const url = new URL(window.location.href);
    url.searchParams.delete("q");
    if (ids.length) url.searchParams.set("srcIds", ids.join(","));
    else url.searchParams.delete("srcIds");
    window.history.replaceState(null, "", url);
  }

  async function resolveAttachedSources(pendingAttachments: PendingAttachment[]): Promise<string[]> {
    let uploadedIds = [...activeSourceIds];
    if (pendingAttachments.some((att) => /\.(xlsx|csv)$/i.test(att.name))) {
      // Replace previous workbooks only. Keep selected documents for mixed questions.
      const prior = await Promise.all(
        activeSourceIds.map((sourceId, index) =>
          activeFiles[index]?.data ?? getDocumentStatus(sourceId)
        )
      );
      uploadedIds = prior
        .filter((file) => file.kind !== "xlsx" && file.kind !== "csv")
        .map((file) => file.id);
    }
    for (const att of pendingAttachments) {
      if (att.file) {
        const uploaded = await uploadFile(att.file);
        if (!uploadedIds.includes(uploaded.document_id)) {
          uploadedIds.push(uploaded.document_id);
        }
      } else if (att.id && !att.id.startsWith("att_") && !uploadedIds.includes(att.id)) {
        uploadedIds.push(att.id);
      }
    }
    return uploadedIds;
  }

  return {
    activeSourceIds,
    activeFiles,
    updateSources,
    resolveAttachedSources,
  };
}
