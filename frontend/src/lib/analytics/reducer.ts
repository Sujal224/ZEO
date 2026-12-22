import type { ChatMessage, CitationRef, StreamEvent } from "@/lib/schemas";

export interface AnalyticsStreamEffects {
  runId?: string;
  stageName?: string;
  scrollToBottom?: boolean;
}

/**
 * Pure reducer applying one validated SSE StreamEvent onto an assistant ChatMessage.
 * Keeps `chat/[id]/page.tsx` thin and guarantees all tables, charts, and financial summaries
 * stay cleanly bound to their verified `result_id` and active `run_id`.
 */
export function reduceAssistantStreamEvent(
  message: ChatMessage,
  event: StreamEvent,
  formatWarning: (code: string) => string
): { message: ChatMessage; effects: AnalyticsStreamEffects } {
  switch (event.type) {
    case "run.started":
      return {
        message: { ...message, runId: event.run_id },
        effects: { runId: event.run_id },
      };

    case "stage":
      return {
        message,
        effects: { stageName: event.name },
      };

    case "workbook.resolved":
      return {
        message: {
          ...message,
          workbookResolved: event,
        },
        effects: {},
      };

    case "formula.warning": {
      const existing = message.formulaWarnings ?? [];
      return {
        message: {
          ...message,
          formulaWarnings: [
            ...existing.filter((w) => w.sheet_id !== event.sheet_id),
            event,
          ],
        },
        effects: {},
      };
    }

    case "financial.summary": {
      const existing = message.financialSummaries ?? [];
      return {
        message: {
          ...message,
          financialSummaries: [
            ...existing.filter((s) => s.result_id !== event.result_id),
            event,
          ],
        },
        effects: { scrollToBottom: true },
      };
    }

    case "analytics.composite":
      return {
        message: {
          ...message,
          compositeDashboard: event,
        },
        effects: { scrollToBottom: true },
      };

    case "analysis.plan":
      return {
        message: {
          ...message,
          analysisPlan: event,
        },
        effects: {},
      };

    case "analysis.clarification":
      return {
        message: {
          ...message,
          clarifications: [...(message.clarifications ?? []), event],
        },
        effects: { scrollToBottom: true },
      };

    case "table": {
      if (message.runId && message.runId !== event.run_id) {
        return { message, effects: {} };
      }
      return {
        message: {
          ...message,
          tables: [...message.tables.filter((t) => t.result_id !== event.result_id), event],
        },
        effects: {},
      };
    }

    case "chart": {
      if (message.runId && message.runId !== event.run_id) {
        return { message, effects: {} };
      }
      return {
        message: {
          ...message,
          charts: [...message.charts.filter((c) => c.result_id !== event.result_id), event],
        },
        effects: {},
      };
    }

    case "citation": {
      const cite: CitationRef = {
        ref: event.ref,
        source_id: event.source_id,
        revision: event.revision,
        label: event.label,
        page: event.page,
        locator: event.locator,
        excerpt: event.excerpt,
      };
      return {
        message: {
          ...message,
          citations: [...message.citations.filter((existing) => existing.ref !== cite.ref), cite],
        },
        effects: {},
      };
    }

    case "text.delta":
      return {
        message: { ...message, content: `${message.content}${event.text}` },
        effects: { scrollToBottom: true },
      };

    case "warning":
      return {
        message: {
          ...message,
          warnings: [
            ...message.warnings,
            { code: event.code, message: formatWarning(event.code) },
          ],
        },
        effects: {},
      };

    case "metrics":
      return {
        message: {
          ...message,
          metrics: {
            retrieval_ms: event.retrieval_ms ?? null,
            ttft_ms: event.ttft_ms ?? null,
            output_tokens: event.output_tokens ?? null,
          },
        },
        effects: {},
      };

    case "run.completed":
      return {
        message: {
          ...message,
          id: event.message_id || message.id,
          outcome: event.outcome,
          status: "complete",
        },
        effects: {},
      };

    case "run.failed":
      return {
        message: {
          ...message,
          status: "interrupted",
          warnings: [
            ...message.warnings,
            { code: event.code, message: formatWarning(event.code) },
          ],
        },
        effects: {},
      };

    case "run.cancelled":
      return {
        message: {
          ...message,
          status: "cancelled",
          warnings: [...message.warnings, { code: "CANCELLED", message: "Response stopped." }],
        },
        effects: {},
      };

    case "image":
      return { message, effects: {} };
  }
}

/**
 * Group tables, charts, financial summaries, and sensitivity tables under one verified `result_id`
 * so rendered visual outputs always bind back to a single deterministic execution.
 */
export function groupVerifiedOutputsByResultId(message: ChatMessage) {
  const summaries = message.financialSummaries ?? [];
  const sensitivities = message.sensitivityTables ?? [];
  const resultIds = new Set<string>();
  for (const t of message.tables) resultIds.add(t.result_id);
  for (const c of message.charts) resultIds.add(c.result_id);
  for (const f of summaries) resultIds.add(f.result_id);

  return Array.from(resultIds).map((resultId) => ({
    resultId,
    table: message.tables.find((t) => t.result_id === resultId) ?? null,
    chart: message.charts.find((c) => c.result_id === resultId) ?? null,
    financialSummary: summaries.find((f) => f.result_id === resultId) ?? null,
    sensitivity: sensitivities.find((s) => s.result_id === resultId) ?? null,
  }));
}
