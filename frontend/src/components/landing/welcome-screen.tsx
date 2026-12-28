"use client";

import { useEffect, useState, useCallback } from "react";
import { useRouter } from "next/navigation";
import { motion, useReducedMotion } from "motion/react";
import { ArrowRight } from "lucide-react";
import { DirectionalMark } from "@/components/brand/directional-mark";
import { ZeoWordmark } from "@/components/brand/zeo-wordmark";
import { KINETIC_EASE } from "@/lib/motion";
import {
  isFirebaseConfigured,
  signInWithGoogleForIdToken,
  signOutFirebaseClient,
} from "@/lib/firebase/client";

/**
 * Paper welcome screen matching Figma `04 / Welcome` (node 3:91).
 * Uses the cotton-fiber canvas, two-tone split Z mark, pure black Lora ZEO wordmark,
 * and a single Espresso Sign in pill wired to Firebase Google Sign-In.
 */
export function WelcomeScreen() {
  const router = useRouter();
  const prefersReduced = useReducedMotion();
  const [opening, setOpening] = useState(false);
  const [errorMessage, setErrorMessage] = useState<string | null>(null);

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

  return (
    <div className="paper-tex [--paper-tex-opacity:0.88] grid min-h-dvh grid-rows-[1fr_auto] bg-[var(--paper-surface)] text-[var(--paper-ink)]">
      {/* Pure centered composition matching Figma `04 / Welcome` */}
      <main className="grid place-items-center px-6 py-12">
        <section
          aria-labelledby="welcome-heading"
          className="flex w-full max-w-[780px] flex-col items-center text-center"
        >
          <motion.div
            initial={prefersReduced ? false : { opacity: 0, y: 8 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.35, ease: KINETIC_EASE }}
            className="mb-5 sm:mb-6"
          >
            <span className="hidden sm:inline-block">
              <DirectionalMark height={78} tone="paper" />
            </span>
            <span className="sm:hidden">
              <DirectionalMark height={64} tone="paper" />
            </span>
          </motion.div>

          <motion.h1
            id="welcome-heading"
            initial={prefersReduced ? false : { opacity: 0, y: 8 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.35, delay: 0.04, ease: KINETIC_EASE }}
            className="m-0 leading-none"
          >
            <span className="hidden sm:inline-flex">
              <ZeoWordmark height={88} />
            </span>
            <span className="sm:hidden">
              <ZeoWordmark height={62} />
            </span>
          </motion.h1>

          <motion.p
            initial={prefersReduced ? false : { opacity: 0, y: 8 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.35, delay: 0.08, ease: KINETIC_EASE }}
            className="mt-6 max-w-[680px] text-balance font-sans text-[17px] font-normal leading-relaxed text-[var(--paper-muted)] sm:text-[20px]"
          >
            Your private workspace for documents, numbers, and clear answers.
          </motion.p>

          <motion.div
            initial={prefersReduced ? false : { opacity: 0, y: 8 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.35, delay: 0.12, ease: KINETIC_EASE }}
            className="mt-9 flex flex-col items-center"
          >
            <button
              type="button"
              onClick={handleSignIn}
              disabled={opening}
              className="paper-dark-btn group inline-flex h-[50px] min-w-[152px] items-center justify-center gap-2 rounded-full px-7 font-sans text-[15px] font-medium tracking-[-0.01em] transition-all duration-200 ease-[cubic-bezier(0.22,1,0.36,1)] hover:opacity-92 active:scale-[0.98] disabled:opacity-75"
            >
              <span>{opening ? "Signing in…" : "Sign in"}</span>
              <ArrowRight
                className="size-4 opacity-90 transition-transform duration-200 ease-[cubic-bezier(0.22,1,0.36,1)] group-hover:translate-x-0.5 group-hover:opacity-100"
                strokeWidth={1.75}
                aria-hidden="true"
              />
            </button>
            {errorMessage ? (
              <p
                role="alert"
                className="mt-4 max-w-[440px] text-[13px] leading-snug text-[var(--paper-accent)]"
              >
                {errorMessage}
              </p>
            ) : null}
          </motion.div>
        </section>
      </main>

      <footer className="flex items-center justify-center px-6 pb-6 font-sans text-[11px] font-normal text-[var(--paper-muted)] sm:justify-between sm:px-10 sm:pb-8">
        <span>Private workspace</span>
        <span className="hidden items-center gap-1.5 sm:inline-flex">
          <kbd className="font-sans text-[11px] font-medium text-[var(--paper-muted)]">Enter</kbd>
          <span>to sign in</span>
        </span>
      </footer>
    </div>
  );
}

