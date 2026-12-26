import { NextRequest, NextResponse } from "next/server";

export const dynamic = "force-dynamic";

const backendOrigin = (process.env.ZEO_BACKEND_URL ?? "http://127.0.0.1:8080").replace(/\/+$/, "");

const FORWARDED_REQUEST_HEADERS = [
  "cookie",
  "content-type",
  "origin",
  "x-csrf-token",
  "idempotency-key",
  "x-request-id",
  "accept",
  "last-event-id",
] as const;

const FORWARDED_RESPONSE_HEADERS = [
  "content-type",
  "cache-control",
  "x-request-id",
  "x-accel-buffering",
  "set-cookie",
] as const;

async function proxyRequest(
  req: NextRequest,
  context: { params: Promise<{ path: string[] }> }
): Promise<Response> {
  const { path } = await context.params;
  if (
    path.length === 0 ||
    path.some((seg) => !seg || seg === "." || seg === ".." || /[\\/\0]/.test(seg))
  ) {
    return NextResponse.json(
      { error: { code: "INVALID_REQUEST", message: "Invalid API path.", retryable: false } },
      { status: 400, headers: { "Cache-Control": "no-store" } }
    );
  }
  const normalized = path.map((seg) => seg.toLowerCase());
  if (normalized[0] === "session" && normalized[1] === "establish") {
    return NextResponse.json(
      { error: { code: "NOT_FOUND", retryable: false } },
      { status: 404, headers: { "Cache-Control": "no-store" } }
    );
  }
  const safePath = path.map((seg) => encodeURIComponent(seg)).join("/");
  const search = req.nextUrl.search;
  const targetUrl = `${backendOrigin}/api/v1/${safePath}${search}`;

  const headers = new Headers();
  for (const name of FORWARDED_REQUEST_HEADERS) {
    const val = req.headers.get(name);
    if (val) headers.set(name, val);
  }

  const hasBody = req.method !== "GET" && req.method !== "HEAD";
  const bodyInit: BodyInit | undefined = hasBody ? req.body ?? undefined : undefined;

  try {
    const init: RequestInit & { duplex?: "half" } = {
      method: req.method,
      headers,
      body: bodyInit,
      cache: "no-store",
      redirect: "manual",
      signal: req.signal,
    };
    if (hasBody && bodyInit) {
      init.duplex = "half";
    }

    const upstream = await fetch(targetUrl, init);
    const respHeaders = new Headers();
    for (const name of FORWARDED_RESPONSE_HEADERS) {
      const val = upstream.headers.get(name);
      if (val) respHeaders.set(name, val);
    }

    const ct = upstream.headers.get("content-type") ?? "";
    if (ct.includes("text/event-stream")) {
      respHeaders.set("cache-control", "no-store");
      respHeaders.set("x-accel-buffering", "no");
    }

    return new Response(upstream.body, {
      status: upstream.status,
      headers: respHeaders,
    });
  } catch {
    return NextResponse.json(
      {
        error: {
          code: "DEPENDENCY_UNAVAILABLE",
          message: "ZEO backend server is unreachable.",
          retryable: true,
        },
      },
      { status: 503, headers: { "Cache-Control": "no-store" } }
    );
  }
}

export const GET = proxyRequest;
export const POST = proxyRequest;
export const PUT = proxyRequest;
export const DELETE = proxyRequest;
