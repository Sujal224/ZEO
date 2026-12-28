"use client";

import Link from "next/link";
import { useRouter } from "next/navigation";
import { ProcessingIndicator } from "@/components/brand/processing-indicator";
import { KineticComposer } from "@/components/composer/kinetic-composer";

/**
 * Exact match to Figma frame `03 / Processing demo` (node 2:254, 1440 × 900).
 * Auto-cycles Perception -> Computation -> Expression (360ms dwell, 180ms ease-out).
 * Clicking Stop or ← Back to workspace returns to /editorial (matching Figma prototype wire).
 */
export default function ProcessingDemoPage() {
  const router = useRouter();

  return (
    <div className="paper-tex [--paper-tex-opacity:0.49] flex min-h-dvh w-full flex-col justify-between bg-[var(--paper-surface)] px-6 py-[41px] lg:px-[50px]">
      <header className="flex items-center justify-between">
        <Link
          href="/editorial"
          className="whitespace-pre font-sans text-[16px] font-medium leading-normal text-[var(--graphite)] transition-opacity hover:opacity-65"
        >
          {"←   Back to workspace"}
        </Link>
        <p className="mono-label lg:pr-[80px]">Q2 Report.pdf</p>
      </header>

      <main className="flex flex-1 flex-col items-center justify-center py-12">
        <ProcessingIndicator autoCycle showPauseControl />
      </main>

      <footer className="flex justify-center pb-[19px]">
        <KineticComposer
          forcedState="processing"
          readOnly
          onStop={() => router.push("/editorial")}
        />
      </footer>
    </div>
  );
}
