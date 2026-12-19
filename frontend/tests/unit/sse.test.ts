import { describe, expect, it, vi } from "vitest";
import { consumeSseStream } from "@/lib/sse";
import type { StreamEvent } from "@/lib/schemas";

function streamFromChunks(chunks: Uint8Array[]): ReadableStream<Uint8Array> {
  return new ReadableStream<Uint8Array>({
    start(controller) {
      for (const chunk of chunks) {
        controller.enqueue(chunk);
      }
      controller.close();
    },
  });
}

describe("SSE stream parser", () => {
  it("handles split multi-byte UTF-8, comment heartbeats, duplicates, and gap detection", async () => {
    const encoder = new TextEncoder();
    const raw = [
      ": heartbeat\n\n",
      'id: 1\nevent: run.started\ndata: {"v":1,"run_id":"r1","model":"primary","mode":"documents"}\n\n',
      'id: 1\nevent: run.started\ndata: {"v":1,"run_id":"r1","model":"primary","mode":"documents"}\n\n',
      'id: 3\nevent: text.delta\ndata: {"v":1,"run_id":"r1","text":"Total: ₹2,200.00 [S1]"}\n\n',
      'id: 4\nevent: run.completed\ndata: {"v":1,"run_id":"r1","outcome":"answer","message_id":"m2","source_refs":["S1"]}\n\n',
    ].join("");

    const bytes = encoder.encode(raw);
    // Split mid-UTF-8 on purpose (₹ is 3 bytes in UTF-8)
    const chunks: Uint8Array[] = [];
    for (let i = 0; i < bytes.length; i += 7) {
      chunks.push(bytes.slice(i, i + 7));
    }

    const received: Array<{ event: StreamEvent; id: number }> = [];
    const onGap = vi.fn();
    const onParseError = vi.fn();

    await consumeSseStream(streamFromChunks(chunks), {
      onEvent: (event, id) => received.push({ event, id }),
      onGap,
      onParseError,
    });

    expect(onParseError).not.toHaveBeenCalled();
    expect(onGap).toHaveBeenCalledWith(2, 3);
    expect(received).toHaveLength(3);
    expect(received[0]?.event.type).toBe("run.started");
    expect(received[1]?.event.type).toBe("text.delta");
    if (received[1]?.event.type === "text.delta") {
      expect(received[1].event.text).toBe("Total: ₹2,200.00 [S1]");
    }
    expect(received[2]?.event.type).toBe("run.completed");
  });
});
