import { NextRequest, NextResponse } from "next/server";

export const dynamic = "force-dynamic";

const backendOrigin = (process.env.ZEO_BACKEND_URL ?? "http://127.0.0.1:8080").replace(/\/+$/, "");

/**
 * Quiet same-origin session probe returning HTTP 200 with honest `{ live, reason, session }`
 * state so browser pages never trigger noisy 401/500/503 console errors when previewing offline.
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
