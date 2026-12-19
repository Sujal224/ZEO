import { StreamEventSchema, type StreamEvent } from "./schemas";

export interface SseParseCallbacks {
  onEvent: (event: StreamEvent, sequenceId: number) => void;
  onGap?: (expectedId: number, receivedId: number) => void;
  onParseError?: (raw: string, error: unknown) => void;
}

/**
 * Parses a streaming SSE byte source with incremental UTF-8 decoding,
 * monotonic sequence deduplication, gap detection, and heartbeat skipping.
 * Matches Agent.md Section 6 contract.
 */
export async function consumeSseStream(
  body: ReadableStream<Uint8Array>,
  callbacks: SseParseCallbacks,
  signal?: AbortSignal
): Promise<void> {
  const reader = body.getReader();
  const decoder = new TextDecoder("utf-8", { fatal: false });
  let buffer = "";
  let lastSequenceId = 0;

  const processBlock = (rawBlock: string) => {
    const trimmed = rawBlock.replace(/\r/g, "");
    if (!trimmed) return;

    const lines = trimmed.split("\n");
    let eventName = "";
    let idValue: number | null = null;
    const dataLines: string[] = [];

    for (const line of lines) {
      if (line.startsWith(":")) {
        // Comment heartbeat (sent every 15s); ignore.
        continue;
      }
      const colonIdx = line.indexOf(":");
      const field = colonIdx === -1 ? line : line.slice(0, colonIdx);
      const rawValue = colonIdx === -1 ? "" : line.slice(colonIdx + 1);
      const value = rawValue.startsWith(" ") ? rawValue.slice(1) : rawValue;

      if (field === "event") {
        eventName = value;
      } else if (field === "id") {
        const parsed = Number.parseInt(value, 10);
        if (Number.isInteger(parsed) && parsed > 0) {
          idValue = parsed;
        }
      } else if (field === "data") {
        dataLines.push(value);
      }
    }

    if (dataLines.length === 0) return;

    if (idValue !== null) {
      if (idValue <= lastSequenceId) {
        // Duplicate or out-of-order sequence number: ignore per Section 6.
        return;
      }
      if (lastSequenceId > 0 && idValue > lastSequenceId + 1) {
        callbacks.onGap?.(lastSequenceId + 1, idValue);
      }
      lastSequenceId = idValue;
    }

    const jsonText = dataLines.join("\n");
    try {
      const parsedJson = JSON.parse(jsonText) as Record<string, unknown>;
      const withType =
        eventName && typeof parsedJson.type !== "string"
          ? { ...parsedJson, type: eventName }
          : parsedJson;
      const result = StreamEventSchema.safeParse(withType);
      if (result.success) {
        callbacks.onEvent(result.data, idValue ?? lastSequenceId);
      } else {
        callbacks.onParseError?.(jsonText, result.error);
      }
    } catch (err) {
      callbacks.onParseError?.(jsonText, err);
    }
  };

  try {
    while (true) {
      if (signal?.aborted) break;
      const { value, done } = await reader.read();
      if (done) break;
      buffer += decoder.decode(value, { stream: true });

      const normalized = buffer.replace(/\r\n/g, "\n");
      const parts = normalized.split("\n\n");
      buffer = parts.pop() ?? "";
      for (const part of parts) {
        processBlock(part);
      }
    }
    buffer += decoder.decode();
    if (buffer.trim()) {
      processBlock(buffer);
    }
  } finally {
    reader.releaseLock();
  }
}

export interface ChatDispatchResult {
  kind: "stream" | "idempotent_json";
  response: Response;
  jsonPayload?: Record<string, unknown>;
}

/**
 * Dispatches POST /api/v1/chat branching on Content-Type:
 * - text/event-stream for a new run
 * - application/json for an idempotent duplicate returning existing run status
 */
export async function dispatchChatRequest(
  payload: Record<string, unknown>,
  idempotencyKey: string,
  csrfToken: string,
  signal?: AbortSignal
): Promise<ChatDispatchResult> {
  const response = await fetch("/api/v1/chat", {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      "Idempotency-Key": idempotencyKey,
      "X-CSRF-Token": csrfToken,
    },
    body: JSON.stringify(payload),
    signal,
  });

  const contentType = response.headers.get("content-type") ?? "";
  if (contentType.includes("application/json")) {
    const jsonPayload = (await response.json()) as Record<string, unknown>;
    return { kind: "idempotent_json", response, jsonPayload };
  }
  return { kind: "stream", response };
}
