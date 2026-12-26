import {
  cert,
  getApps,
  initializeApp,
  type App,
  type ServiceAccount,
} from "firebase-admin/app";
import { getAuth, type DecodedIdToken } from "firebase-admin/auth";

function parseServiceAccount(): ServiceAccount | null {
  const rawJson = process.env.FIREBASE_SERVICE_ACCOUNT_JSON?.trim();
  if (rawJson) {
    try {
      const parsed = JSON.parse(rawJson) as {
        project_id?: string;
        client_email?: string;
        private_key?: string;
      };
      if (parsed.project_id && parsed.client_email && parsed.private_key) {
        return {
          projectId: parsed.project_id,
          clientEmail: parsed.client_email,
          privateKey: parsed.private_key.replace(/\\n/g, "\n"),
        };
      }
    } catch {
      return null;
    }
  }

  const projectId =
    process.env.FIREBASE_PROJECT_ID?.trim() ??
    process.env.NEXT_PUBLIC_FIREBASE_PROJECT_ID?.trim() ??
    "";
  const clientEmail = process.env.FIREBASE_CLIENT_EMAIL?.trim() ?? "";
  const privateKey = process.env.FIREBASE_PRIVATE_KEY?.trim() ?? "";

  if (projectId && clientEmail && privateKey) {
    return {
      projectId,
      clientEmail,
      privateKey: privateKey.replace(/\\n/g, "\n"),
    };
  }

  return null;
}

/** True when Firebase Admin server credentials are present. */
export function isFirebaseAdminConfigured(): boolean {
  return parseServiceAccount() !== null;
}

function getFirebaseAdminApp(): App {
  if (getApps().length > 0) {
    const existing = getApps()[0];
    if (existing) return existing;
  }

  const account = parseServiceAccount();
  if (!account) {
    throw new Error(
      "Firebase Admin credentials are not configured on the server.",
    );
  }

  return initializeApp({
    credential: cert(account),
    projectId: account.projectId,
  });
}

/**
 * Cryptographically verify a Firebase ID token server-side and check revocation.
 * Throws if the token is malformed, expired, revoked, or issued for another project.
 */
export async function verifyFirebaseIdToken(
  idToken: string,
): Promise<DecodedIdToken> {
  const auth = getAuth(getFirebaseAdminApp());
  return auth.verifyIdToken(idToken, true);
}
