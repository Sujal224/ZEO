import crypto from "node:crypto";
import { NextRequest, NextResponse } from "next/server";
import {
  isFirebaseAdminConfigured,
  verifyFirebaseIdToken,
} from "@/lib/firebase/admin";

export const dynamic = "force-dynamic";

const backendOrigin = (
  process.env.ZEO_BACKEND_URL ?? "http://127.0.0.1:8080"
).replace(/\/+$/, "");

function getAllowedOwnerSubject(): string | null {
  const allowlist = process.env.ZEO_ALLOWED_OWNER_SUBJECT?.trim();
  return allowlist && allowlist.length > 0 ? allowlist : null;
}

function isAllowedOwner(
  allowlist: string,
  firebaseSubject: string,
  rawUid: string,
): boolean {
  return allowlist === firebaseSubject || allowlist === rawUid;
}

/**
 * Exchanges a verified Firebase ID token for ZEO's HttpOnly server-side session cookie.
 * Never trusts caller-supplied email, display name, or user ID headers.
 */
export async function POST(req: NextRequest) {
  if (!isFirebaseAdminConfigured()) {
    return NextResponse.json(
      {
        error:
          "Sign-in is almost ready. Add your Firebase Admin keys to frontend/.env.local.",
      },
      { status: 503, headers: { "Cache-Control": "no-store" } },
    );
  }

  const allowlist = getAllowedOwnerSubject();
  if (!allowlist) {
    return NextResponse.json(
      { error: "Workspace owner allowlist is not configured." },
      { status: 500, headers: { "Cache-Control": "no-store" } },
    );
  }

  const secret = process.env.ZEO_EDGE_ASSERTION_SECRET?.trim();
  if (!secret) {
    return NextResponse.json(
      { error: "Server sign-in secret is not configured." },
      { status: 503, headers: { "Cache-Control": "no-store" } },
    );
  }

  let idToken = "";
  try {
    const body = (await req.json()) as { idToken?: unknown };
    if (typeof body.idToken === "string") {
      idToken = body.idToken.trim();
    }
  } catch {
    return NextResponse.json(
      { error: "Invalid sign-in request." },
      { status: 400, headers: { "Cache-Control": "no-store" } },
    );
  }

  if (!idToken || idToken.length > 8_192) {
    return NextResponse.json(
      { error: "Missing or invalid sign-in token." },
      { status: 400, headers: { "Cache-Control": "no-store" } },
    );
  }

  let decoded;
  try {
    decoded = await verifyFirebaseIdToken(idToken);
  } catch {
    return NextResponse.json(
      { error: "Your sign-in pass expired or could not be verified." },
      { status: 401, headers: { "Cache-Control": "no-store" } },
    );
  }

  // Always bind identity to the immutable Firebase UID, never email alone.
  const subject = `firebase|${decoded.uid}`;
  if (!isAllowedOwner(allowlist, subject, decoded.uid)) {
    return NextResponse.json(
      { error: "This account is not authorized for this private workspace." },
      { status: 403, headers: { "Cache-Control": "no-store" } },
    );
  }

  const displayName =
    typeof decoded.name === "string" && decoded.name.trim()
      ? decoded.name.trim().slice(0, 128)
      : "Workspace Owner";
  const timestamp = Math.floor(Date.now() / 1000);
  const assertionId = crypto.randomUUID();
  const canonical = `v2:${subject}:${displayName}:${timestamp}:${assertionId}`;
  const signature = crypto
    .createHmac("sha256", secret)
    .update(canonical)
    .digest("hex");

  const cfIp = req.headers.get("cf-connecting-ip")?.trim();
  const estHeaders: Record<string, string> = {
    "Content-Type": "application/json",
    "x-zeo-edge-signature": signature,
  };
  if (cfIp && cfIp.length <= 64) {
    estHeaders["x-forwarded-for"] = cfIp;
  }

  try {
    const est = await fetch(`${backendOrigin}/api/v1/session/establish`, {
      method: "POST",
      headers: estHeaders,
      body: JSON.stringify({
        subject,
        display_name: displayName,
        timestamp,
        assertion_id: assertionId,
      }),
      cache: "no-store",
      signal: AbortSignal.timeout(5_000),
    });

    if (!est.ok) {
      const status = est.status === 403 ? 403 : est.status === 429 ? 429 : 503;
      const error =
        status === 403
          ? "This account is not authorized for this private workspace."
          : status === 429
            ? "Too many sign-in attempts. Please wait a minute and try again."
            : "Could not start your session right now. Please try again.";
      return NextResponse.json(
        { error },
        { status, headers: { "Cache-Control": "no-store" } },
      );
    }

    const established = (await est.json()) as {
      owner_id: string;
      display_name: string;
      expires_at: string;
    };
    const setCookie = est.headers.get("set-cookie");

    const resp = NextResponse.json(
      {
        ok: true,
        owner_id: established.owner_id,
        display_name: established.display_name,
        expires_at: established.expires_at,
      },
      { status: 200, headers: { "Cache-Control": "no-store" } },
    );
    if (setCookie) {
      resp.headers.set("set-cookie", setCookie);
    }
    return resp;
  } catch {
    return NextResponse.json(
      { error: "Workspace server is unreachable right now." },
      { status: 503, headers: { "Cache-Control": "no-store" } },
    );
  }
}
