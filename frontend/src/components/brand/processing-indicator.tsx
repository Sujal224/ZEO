"use client";

import { useEffect, useRef, useState } from "react";
import gsap from "gsap";
import { Pause, Play } from "lucide-react";
import type { ProcessingPhase } from "@/lib/schemas";
import { cn } from "@/lib/cn";
import { useWorkspaceStore } from "@/stores/workspace-store";

const PHASE_ORDER: ProcessingPhase[] = ["perception", "computation", "expression"];

const PHASE_CONFIG: Record<ProcessingPhase, { label: string; src: string }> = {
  perception: {
    label: "Reading sources",
    src: "/assets/z-phase-perception.svg",
  },
  computation: {
    label: "Comparing figures",
    src: "/assets/z-phase-computation.svg",
  },
  expression: {
    label: "Writing response",
    src: "/assets/z-phase-expression.svg",
  },
};

interface ProcessingIndicatorProps {
  /** Lock to a specific phase (e.g. for Foundations / spec sheet). */
  phase?: ProcessingPhase;
  /** Auto-cycle through Perception -> Computation -> Expression (360ms delay, 180ms ease-out). */
  autoCycle?: boolean;
  /** Optional pause/play control for accessibility on long-running loops. */
  showPauseControl?: boolean;
  className?: string;
}

/**
 * Exact Figma `Processing` component (node 2:115 — 400 × 116).
 * Matches prototype interaction data:
 *   AFTER_DELAY 360ms -> CHANGE_TO next phase (SMART_ANIMATE 180ms ease-out)
 */
export function ProcessingIndicator({
  phase: controlledPhase,
  autoCycle = false,
  showPauseControl = false,
  className,
}: ProcessingIndicatorProps) {
  const reducedMotionOverride = useWorkspaceStore((s) => s.reducedMotionOverride);
  const [internalPhase, setInternalPhase] = useState<ProcessingPhase>(
    controlledPhase ?? "perception"
  );
  const [paused, setPaused] = useState(false);
  const [prefersReduced, setPrefersReduced] = useState(false);

  const layerRefs = useRef<Record<ProcessingPhase, HTMLImageElement | null>>({
    perception: null,
    computation: null,
    expression: null,
  });
  const labelRef = useRef<HTMLParagraphElement | null>(null);

  const activePhase = controlledPhase ?? internalPhase;

  useEffect(() => {
    const mq = window.matchMedia("(prefers-reduced-motion: reduce)");
    const update = () => setPrefersReduced(mq.matches);
    update();
    mq.addEventListener("change", update);
    return () => mq.removeEventListener("change", update);
  }, []);

  const isStatic = prefersReduced || reducedMotionOverride || paused;

  useEffect(() => {
    if (!autoCycle || controlledPhase || isStatic) return;
    const id = window.setInterval(() => {
      setInternalPhase((curr) => {
        const idx = PHASE_ORDER.indexOf(curr);
        return PHASE_ORDER[(idx + 1) % PHASE_ORDER.length] ?? "perception";
      });
    }, 540); // 360ms dwell + 180ms ease-out transition per Figma spec
    return () => window.clearInterval(id);
  }, [autoCycle, controlledPhase, isStatic]);

  useEffect(() => {
    const duration = isStatic ? 0 : 0.18;
    for (const p of PHASE_ORDER) {
      const el = layerRefs.current[p];
      if (!el) continue;
      gsap.to(el, {
        opacity: p === activePhase ? 1 : 0,
        duration,
        ease: "power2.out",
        overwrite: "auto",
      });
    }
    if (labelRef.current && !isStatic) {
      gsap.fromTo(
        labelRef.current,
        { opacity: 0.72, y: 2 },
        { opacity: 1, y: 0, duration: 0.18, ease: "power2.out", overwrite: "auto" }
      );
    }
  }, [activePhase, isStatic]);

  const currentLabel = PHASE_CONFIG[activePhase].label;

  return (
    <div
      className={cn(
        "relative flex h-[116px] w-[400px] max-w-full items-center",
        className
      )}
      role="status"
      aria-live="polite"
      aria-label={currentLabel}
      data-testid="processing-indicator"
      data-phase={activePhase}
    >
      <div className="relative ml-[12px] h-[60px] w-[67.5px] shrink-0 overflow-clip">
        {PHASE_ORDER.map((p) => (
          // eslint-disable-next-line @next/next/no-img-element
          <img
            key={p}
            ref={(node) => {
              layerRefs.current[p] = node;
            }}
            src={PHASE_CONFIG[p].src}
            alt=""
            width={68}
            height={60}
            style={{ opacity: p === activePhase ? 1 : 0 }}
            className="pointer-events-none absolute inset-0 block size-full max-w-none"
          />
        ))}
      </div>
      <p
        ref={labelRef}
        className="ml-[33.5px] whitespace-nowrap font-sans text-[19px] font-medium leading-normal tracking-[-0.02em] text-[var(--graphite)]"
      >
        {currentLabel}
      </p>
      {showPauseControl && autoCycle && !controlledPhase && (
        <button
          type="button"
          onClick={() => setPaused((p) => !p)}
          className="ml-auto mr-3 inline-flex size-8 items-center justify-center rounded-md text-[var(--slate)] opacity-35 transition-opacity hover:bg-[var(--porcelain)] hover:text-[var(--graphite)] hover:opacity-100 focus-visible:opacity-100"
          aria-label={paused ? "Resume phase animation" : "Pause phase animation"}
        >
          {paused ? <Play className="size-3.5" /> : <Pause className="size-3.5" />}
        </button>
      )}
    </div>
  );
}
