import crypto from "node:crypto";
import { NextRequest, NextResponse } from "next/server";

export const dynamic = "force-dynamic";

const backendOrigin = (process.env.ZEO_BACKEND_URL ?? "http://127.0.0.1:8080").replace(/\/+$/, "");

function isLoopbackHost(host: string): boolean {
  const clean = host.split(":")[0]?.toLowerCase() ?? "";
  return clean === "127.0.0.1" || clean === "localhost" || clean === "::1" || clean === "[::1]";
}

/**
 * Quiet same-origin session probe returning HTTP 200 with honest `{ live, reason, session }`
 * state so browser pages never trigger noisy 401/500/503 console errors when offline.
 *
 * In non-production loopback dev with `ZEO_EDGE_ASSERTION_SECRET` configured server-side,
 * signs a legitimate HMAC-SHA256 edge assertion to `POST /api/v1/session/establish` so local
 * browser testing gets a real server-issued `HttpOnly` session cookie without any auth bypass.
 */
export async function GET(req: NextRequest) {
  const cookie = req.headers.get("cookie");
  try {
    const upstream = await fetch(`${backendOrigin}/api/v1/session`, {
      method: "GET",
      headers: cookie ? { cookie } : {},
      cache: "no-store",
      signal: AbortSignal.timeout(2_000),
    });

    if (upstream.ok) {
      const session = (await upstream.json()) as unknown;
      return NextResponse.json(
        { live: true, session },
        { status: 200, headers: { "Cache-Control": "no-store" } }
      );
    }

    const secret = process.env.ZEO_EDGE_ASSERTION_SECRET?.trim();
    const devInsecure = process.env.ZEO_DEV_INSECURE?.trim() === "1";
    const host = req.headers.get("host") ?? "";
    if (
      upstream.status === 401 &&
      process.env.NODE_ENV !== "production" &&
      secret &&
      devInsecure &&
      isLoopbackHost(host)
    ) {
      const subject = "local|developer";
      const displayName = "Local Workspace";
      const timestamp = Math.floor(Date.now() / 1000);
      const assertionId = crypto.randomUUID();
      const canonical = `v2:${subject}:${displayName}:${timestamp}:${assertionId}`;
      const signature = crypto.createHmac("sha256", secret).update(canonical).digest("hex");

      const est = await fetch(`${backendOrigin}/api/v1/session/establish`, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          "x-zeo-edge-signature": signature,
        },
        body: JSON.stringify({
          subject,
          display_name: displayName,
          timestamp,
          assertion_id: assertionId,
        }),
        cache: "no-store",
        signal: AbortSignal.timeout(2_000),
      });

      if (est.ok) {
        const established = (await est.json()) as {
          owner_id: string;
          display_name: string;
          csrf_token: string;
        };
        const setCookie = est.headers.get("set-cookie");
        const verify = await fetch(`${backendOrigin}/api/v1/session`, {
          method: "GET",
          headers: setCookie ? { cookie: setCookie.split(";")[0] ?? "" } : {},
          cache: "no-store",
          signal: AbortSignal.timeout(2_000),
        });
        const sessionPayload = verify.ok
          ? ((await verify.json()) as unknown)
          : {
              owner_id: established.owner_id,
              display_name: established.display_name,
              csrf_token: established.csrf_token,
              features: {
                knowledge_qdrant: false,
                engine_ready: true,
                document_upload: false,
                analytics_execution: false,
                image_generation: false,
              },
            };

        const resp = NextResponse.json(
          { live: true, session: sessionPayload },
          { status: 200, headers: { "Cache-Control": "no-store" } }
        );
        if (setCookie) {
          resp.headers.set("set-cookie", setCookie);
        }
        return resp;
      }
    }

    const reason = upstream.status === 401 ? "unauthenticated" : "unavailable";
    return NextResponse.json(
      { live: false, reason },
      { status: 200, headers: { "Cache-Control": "no-store" } }
    );
  } catch {
    return NextResponse.json(
      { live: false, reason: "offline" },
      { status: 200, headers: { "Cache-Control": "no-store" } }
    );
  }
}
