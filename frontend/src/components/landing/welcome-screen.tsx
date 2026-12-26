"use client";

import { useEffect, useState, useCallback, useSyncExternalStore } from "react";
import { useRouter } from "next/navigation";
import { motion, useReducedMotion } from "motion/react";
import { ArrowRight } from "lucide-react";
import { KINETIC_EASE } from "@/lib/motion";
import {
  isFirebaseConfigured,
  signInWithGoogleForIdToken,
  signOutFirebaseClient,
} from "@/lib/firebase/client";

type Finish = "light" | "dark";

const STORAGE_KEY = "zeo-welcome-finish";

const FINISH_EVENT = "zeo-welcome-finish-change";

function getClientFinish(): Finish {
  try {
    const saved = window.localStorage.getItem(STORAGE_KEY);
    if (saved === "light" || saved === "dark") {
      return saved;
    }
  } catch {
    // Ignore storage access errors.
  }
  return window.matchMedia("(prefers-color-scheme: dark)").matches
    ? "dark"
    : "light";
}

function getServerFinish(): Finish {
  return "light";
}

function subscribeFinish(callback: () => void): () => void {
  const media = window.matchMedia("(prefers-color-scheme: dark)");
  window.addEventListener("storage", callback);
  window.addEventListener(FINISH_EVENT, callback);
  media.addEventListener("change", callback);
  return () => {
    window.removeEventListener("storage", callback);
    window.removeEventListener(FINISH_EVENT, callback);
    media.removeEventListener("change", callback);
  };
}

/**
 * Clean, minimal welcome screen for ZEO.
 * Uses pure matte surfaces (Titanium / Obsidian), zero background grids or glows,
 * and a single Sign in action that currently enters the local workspace (`/`).
 * Phase 01 will swap this destination to the authenticated login flow.
 */
export function WelcomeScreen() {
  const router = useRouter();
  const prefersReduced = useReducedMotion();
  const finish = useSyncExternalStore(
    subscribeFinish,
    getClientFinish,
    getServerFinish,
  );
  const [opening, setOpening] = useState(false);
  const [errorMessage, setErrorMessage] = useState<string | null>(null);

  const toggleFinish = () => {
    const next: Finish = finish === "light" ? "dark" : "light";
    try {
      window.localStorage.setItem(STORAGE_KEY, next);
    } catch {
      // Ignore storage access errors.
    }
    window.dispatchEvent(new Event(FINISH_EVENT));
  };

  const handleSignIn = useCallback(async () => {
    if (opening) return;
    setErrorMessage(null);

    if (!isFirebaseConfigured()) {
      setErrorMessage(
        "Firebase isn't connected yet. Add your keys to frontend/.env.local to sign in.",
      );
      return;
    }

    setOpening(true);
    try {
      const idToken = await signInWithGoogleForIdToken();
      const resp = await fetch("/api/auth/firebase", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ idToken }),
        cache: "no-store",
      });

      if (!resp.ok) {
        await signOutFirebaseClient();
        const data = (await resp.json().catch(() => ({}))) as { error?: string };
        setErrorMessage(
          data.error ?? "Couldn't complete sign-in. Please try again.",
        );
        setOpening(false);
        return;
      }

      router.push("/");
    } catch (err) {
      const code =
        typeof err === "object" && err !== null && "code" in err
          ? String((err as { code: unknown }).code)
          : "";
      if (
        code === "auth/popup-closed-by-user" ||
        code === "auth/cancelled-popup-request"
      ) {
        setErrorMessage(null);
      } else if (code === "auth/network-request-failed") {
        setErrorMessage(
          "Couldn't reach Google Sign-In. Check your internet connection and try again.",
        );
      } else if (code === "auth/unauthorized-domain") {
        setErrorMessage(
          "This address isn't allowed in Firebase yet. Add localhost / 127.0.0.1 under Authentication → Settings → Authorized domains.",
        );
      } else if (code === "auth/operation-not-allowed") {
        setErrorMessage(
          "Google Sign-In isn't turned on in Firebase yet. Enable it under Authentication → Sign-in method.",
        );
      } else if (code === "auth/popup-blocked") {
        setErrorMessage(
          "Your browser blocked the sign-in window. Allow pop-ups for this page and try again.",
        );
      } else if (
        code === "auth/invalid-api-key" ||
        code === "auth/configuration-not-found"
      ) {
        setErrorMessage(
          "Check your Firebase settings in frontend/.env.local and make sure Authentication is turned on.",
        );
      } else {
        setErrorMessage(
          code
            ? `Couldn't sign in (${code.replace("auth/", "")}). Please try again.`
            : "Couldn't sign in right now. Please try again.",
        );
      }
      setOpening(false);
    }
  }, [opening, router]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey) {
        return;
      }
      const target = event.target as HTMLElement | null;
      const isInteractive =
        target &&
        (target.tagName === "BUTTON" ||
          target.tagName === "A" ||
          target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.isContentEditable);

      if (event.key === "Enter" && !isInteractive) {
        event.preventDefault();
        handleSignIn();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [handleSignIn]);

  const isDark = finish === "dark";

  return (
    <div
      className={[
        "relative grid min-h-dvh grid-rows-[auto_1fr_auto] transition-colors duration-300 ease-[cubic-bezier(0.22,1,0.36,1)]",
        isDark ? "bg-[#0d0e0f] text-[#f5f5f2]" : "bg-[#e9e9e6] text-[#1c2224]",
      ].join(" ")}
    >
      {/* Minimal top chrome: only the quiet surface finish toggle */}
      <header className="flex items-center justify-end px-6 pt-6 sm:px-10 sm:pt-8">
        <button
          type="button"
          onClick={toggleFinish}
          aria-pressed={isDark}
          aria-label="Switch between light and dark finish"
          className={[
            "inline-flex h-8 items-center gap-2 rounded-full border px-3 font-mono text-[11px] font-medium uppercase tracking-[0.06em] transition-colors duration-200",
            isDark
              ? "border-white/12 text-[#a1a6a5] hover:border-white/24 hover:text-[#f5f5f2]"
              : "border-[#1c2224]/12 text-[#565d5c] hover:border-[#1c2224]/25 hover:text-[#1c2224]",
          ].join(" ")}
        >
          <span
            aria-hidden="true"
            className={[
              "size-1.5 rounded-full transition-colors duration-200",
              isDark ? "bg-[#f5f5f2]" : "bg-[#1c2224]",
            ].join(" ")}
          />
          <span>{isDark ? "Obsidian" : "Titanium"}</span>
        </button>
      </header>

      {/* Pure centered composition — zero background noise, grids, or glows */}
      <main className="grid place-items-center px-6 py-12">
        <section
          aria-labelledby="welcome-heading"
          className="flex w-full max-w-[780px] flex-col items-center text-center"
        >
          {/* Split Z mark (exact ZEO geometry, pure flat vermilion) */}
          <motion.div
            initial={prefersReduced ? false : { opacity: 0, y: 10 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.55, ease: KINETIC_EASE }}
            className="mb-6 w-[74px] sm:mb-7 sm:w-[88px]"
            aria-hidden="true"
          >
            <svg viewBox="0 0 315 280" fill="none" className="block h-auto w-full">
              <path
                d="M32 65L43 17C45.6667 7 52.6667 2 64 2H293C307 2 312.333 8.66667 309 22L299 65H32Z"
                fill="#FF572E"
              />
              <path
                d="M285 77L112 203H30L203 77H285Z"
                fill="#FF572E"
              />
              <path
                d="M16 215H283L272 263C269.333 273 262.333 278 251 278H22C8 278 2.66667 271.333 6 258L16 215Z"
                fill="#FF572E"
              />
            </svg>
          </motion.div>

          {/* Wordmark */}
          <motion.h1
            id="welcome-heading"
            initial={prefersReduced ? false : { opacity: 0, y: 10 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.55, delay: 0.06, ease: KINETIC_EASE }}
            className="m-0 leading-none"
          >
            <span className="sr-only">ZEO</span>
            <span
              aria-hidden="true"
              className="inline-flex items-center justify-center gap-1.5 sm:gap-2"
            >
              <svg
                viewBox="0 0 172.26 208.8"
                fill="none"
                className="block h-[48px] w-auto sm:h-[68px]"
              >
                <path
                  d="M10.44 0H172.26V34.8L64.38 168.78H172.26L161.82 208.8H6.96V174L114.84 40.02H0L10.44 0Z"
                  fill="currentColor"
                />
              </svg>
              <svg
                viewBox="0 0 208.8 208.8"
                fill="none"
                className="block h-[48px] w-auto sm:h-[68px]"
              >
                <path
                  d="M208.8 125.28H43.5C52.2 151.38 74.82 168.78 104.4 168.78C127.02 168.78 146.16 158.34 160.08 140.94L191.4 167.04C172.26 193.14 140.94 208.8 104.4 208.8C46.98 208.8 0 161.82 0 104.4C0 46.98 46.98 0 104.4 0C161.82 0 208.8 46.98 208.8 104.4V125.28ZM43.5 83.52H165.3C156.6 57.42 133.98 40.02 104.4 40.02C74.82 40.02 52.2 57.42 43.5 83.52Z"
                  fillRule="evenodd"
                  clipRule="evenodd"
                  fill="currentColor"
                />
              </svg>
              <svg
                viewBox="0 0 208.8 208.8"
                fill="none"
                className="ml-0.5 block h-[46px] w-auto sm:h-[65px]"
              >
                <path
                  d="M188.79 104.4C188.79 151.007 151.007 188.79 104.4 188.79C57.7927 188.79 20.01 151.007 20.01 104.4C20.01 57.7927 57.7927 20.01 104.4 20.01C151.007 20.01 188.79 57.7927 188.79 104.4Z"
                  strokeWidth="40.02"
                  stroke="currentColor"
                />
              </svg>
            </span>
          </motion.h1>

          {/* One-line tagline */}
          <motion.p
            initial={prefersReduced ? false : { opacity: 0, y: 10 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.55, delay: 0.12, ease: KINETIC_EASE }}
            className={[
              "mt-6 max-w-[700px] text-balance text-[16px] leading-relaxed tracking-[-0.015em] sm:text-[18px]",
              isDark ? "text-[#a1a6a5]" : "text-[#515857]",
            ].join(" ")}
          >
            Your private workspace for documents, numbers, and clear answers.
          </motion.p>

          {/* Single crisp Sign in button */}
          <motion.div
            initial={prefersReduced ? false : { opacity: 0, y: 10 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.55, delay: 0.18, ease: KINETIC_EASE }}
            className="mt-10 flex flex-col items-center"
          >
            <button
              type="button"
              onClick={handleSignIn}
              disabled={opening}
              className={[
                "group inline-flex h-[50px] min-w-[168px] items-center justify-center gap-2.5 rounded-full px-7 text-[15px] font-medium tracking-[-0.01em] transition-all duration-200 ease-[cubic-bezier(0.22,1,0.36,1)] active:scale-[0.98] disabled:opacity-75",
                isDark
                  ? "bg-[#f5f5f2] text-[#0d0e0f] hover:bg-white"
                  : "bg-[#1c2224] text-[#f6f6f2] hover:bg-[#111516]",
              ].join(" ")}
            >
              <span>{opening ? "Signing in…" : "Sign in"}</span>
              <ArrowRight
                className="size-4 opacity-80 transition-transform duration-200 ease-[cubic-bezier(0.22,1,0.36,1)] group-hover:translate-x-0.5 group-hover:opacity-100"
                strokeWidth={1.75}
                aria-hidden="true"
              />
            </button>
            {errorMessage ? (
              <p
                role="alert"
                className={[
                  "mt-4 max-w-[440px] text-[13px] leading-snug",
                  isDark ? "text-[#ff8a6b]" : "text-[#c63b19]",
                ].join(" ")}
              >
                {errorMessage}
              </p>
            ) : null}
          </motion.div>
        </section>
      </main>

      {/* Quiet bottom line */}
      <footer
        className={[
          "flex items-center justify-center px-6 pb-6 font-mono text-[11px] tracking-[0.04em] sm:justify-between sm:px-10 sm:pb-8",
          isDark ? "text-[#6f7574]" : "text-[#68706e]",
        ].join(" ")}
      >
        <span>Private workspace</span>
        <span className="hidden items-center gap-2 sm:inline-flex">
          <kbd
            className={[
              "inline-grid h-5 place-items-center rounded-[5px] border px-1.5 font-mono text-[10px] leading-none",
              isDark
                ? "border-white/12 text-[#a1a6a5]"
                : "border-[#1c2224]/14 text-[#565d5c]",
            ].join(" ")}
          >
            Enter
          </kbd>
          <span>to sign in</span>
        </span>
      </footer>
    </div>
  );
}
