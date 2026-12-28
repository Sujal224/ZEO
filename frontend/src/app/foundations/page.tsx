import Link from "next/link";
import { DirectionalMark } from "@/components/brand/directional-mark";
import { ZeoWordmark } from "@/components/brand/zeo-wordmark";
import { KineticComposer } from "@/components/composer/kinetic-composer";
import { ProcessingIndicator } from "@/components/brand/processing-indicator";

const SWATCHES = [
  { name: "Linen", hex: "#EDE3D3", bg: "bg-[var(--paper-bg)]", border: false },
  { name: "Paper", hex: "#F7F0E5", bg: "bg-[var(--paper-surface)]", border: true },
  { name: "Raised", hex: "#FAF5EC", bg: "bg-[var(--paper-raised)]", border: true },
  { name: "Espresso", hex: "#29251F", bg: "bg-[var(--paper-ink)]", border: false },
  { name: "Terracotta", hex: "#C24E32", bg: "bg-[var(--paper-accent)]", border: false },
];

/**
 * Exact visual specification boards matching Figma frames:
 * - 00 / KINETIC (node 2:9)
 * - 01 / Foundations (node 2:25)
 * - 02 / Composer + motion (node 2:64)
 */
export default function FoundationsPage() {
  return (
    <div className="min-h-dvh w-full bg-[var(--titanium)]">
      {/* Compact back link */}
      <div className="mx-auto flex max-w-[1440px] items-center justify-between px-6 py-4 lg:px-[64px]">
        <Link
          href="/"
          className="font-sans text-[14px] font-medium text-[var(--graphite)] transition-opacity hover:opacity-65"
        >
          ← Back to Focus workspace
        </Link>
        <nav className="flex items-center gap-5 font-mono text-[12px] text-[var(--slate)]">
          <Link href="/editorial" className="hover:text-[var(--graphite)]">
            B / Editorial
          </Link>
          <Link href="/index" className="hover:text-[var(--graphite)]">
            C / Index
          </Link>
          <Link href="/processing" className="hover:text-[var(--graphite)]">
            03 / Processing
          </Link>
        </nav>
      </div>

      {/* Board 00 / KINETIC */}
      <section className="mx-auto max-w-[1440px] bg-[var(--titanium)] px-6 py-12 lg:min-h-[760px] lg:px-[64px] lg:py-[52px]">
        <div className="flex items-center justify-between">
          <p className="mono-label whitespace-pre">{"ZEO   /   INTELLIGENCE SYSTEMS"}</p>
          <p className="mono-label whitespace-pre">{"DESIGN DIRECTION      01"}</p>
        </div>
        <div className="mt-[31px] h-px w-full bg-[var(--alloy)]" />

        <div className="mt-[76px] flex flex-col items-start justify-between gap-12 lg:flex-row lg:items-center">
          <div>
            <span className="hidden lg:inline-block">
              <ZeoWordmark height={220} />
            </span>
            <span className="lg:hidden">
              <ZeoWordmark height={110} />
            </span>
            <p className="mt-7 font-sans text-[clamp(1.75rem,3vw,44px)] font-normal leading-normal tracking-[-0.04em] text-[var(--graphite)]">
              Intelligence in motion.
            </p>
          </div>
          <span className="hidden lg:inline-block">
            <DirectionalMark height={240} tone="paper" />
          </span>
          <span className="lg:hidden">
            <DirectionalMark height={120} tone="paper" />
          </span>
        </div>

        <div className="mt-[112px] h-px w-full bg-[var(--alloy)]" />
        <div className="mt-[64px] flex flex-wrap items-center justify-between gap-4">
          <p className="mono-label whitespace-pre">
            {"ARCHITECTURE    /    ACCURACY    /    INTELLIGENCE"}
          </p>
          <p className="mono-label whitespace-pre">{"KINETIC     01—03"}</p>
        </div>
      </section>

      {/* Board 01 / Foundations */}
      <section className="mx-auto max-w-[1440px] bg-[var(--porcelain)] px-6 py-14 lg:px-[64px] lg:py-[50px]">
        <p className="mono-label whitespace-pre">{"01    /    VISUAL FOUNDATIONS"}</p>
        <div className="mt-[29px] h-px w-full bg-[var(--alloy)]" />

        <div className="mt-8 grid grid-cols-1 items-end gap-12 lg:grid-cols-2">
          <div>
            <p className="font-display text-[clamp(4rem,8vw,108px)] font-medium leading-none tracking-[-0.02em] text-[var(--paper-ink)]">
              Lora
            </p>
            <p className="font-display mt-7 text-[clamp(1.5rem,2.4vw,32px)] font-medium leading-normal tracking-[-0.015em] text-[var(--paper-ink)]">
              Good Afternoon, Sujal.
            </p>
            <p className="mt-4 font-sans text-[18px] text-[var(--paper-ink)]">
              DM Sans — Read the report and compare quarterly results.
            </p>
            <p className="mono-label mt-9 whitespace-pre">
              {"DM SANS + GEIST MONO     0123456789     31.4%     25 MiB"}
            </p>
          </div>

          <div className="flex flex-col lg:items-start">
            <div className="flex flex-wrap items-end gap-10">
              <DirectionalMark height={178} tone="paper" />
              <DirectionalMark height={72} tone="graphite" />
              <DirectionalMark height={24} tone="terracotta" />
            </div>
            <p className="mono-label mt-14 whitespace-pre">
              {"SPLIT Z    /    #83827E + #000000    /    24 PX MIN"}
            </p>
          </div>
        </div>

        <div className="mt-[86px] h-px w-full bg-[var(--alloy)]" />

        <div className="mt-[58px] grid grid-cols-2 gap-2 sm:grid-cols-3 lg:grid-cols-5">
          {SWATCHES.map((s) => (
            <div key={s.name}>
              <div
                className={`h-[175px] w-full ${s.bg} ${
                  s.border ? "border border-[var(--alloy)]/50" : ""
                }`}
              />
              <p className="mt-[21px] font-sans text-[18px] font-medium text-[var(--graphite)]">
                {s.name}
              </p>
              <p className="mono-label mt-[15px]">{s.hex}</p>
            </div>
          ))}
        </div>
      </section>

      {/* Board 02 / Composer + motion */}
      <section className="mx-auto max-w-[1440px] bg-[var(--titanium)] px-6 py-14 lg:px-[64px] lg:py-[50px]">
        <p className="mono-label whitespace-pre">{"02    /    COMPOSER"}</p>
        <div className="mt-[29px] h-px w-full bg-[var(--alloy)]" />

        <div className="mt-[50px] grid grid-cols-1 gap-14 lg:grid-cols-[minmax(0,768px)_1fr] lg:items-start">
          <div className="grid gap-[37px]">
            <KineticComposer forcedState="idle" readOnly />
            <KineticComposer
              forcedState="attached"
              forcedValue="Compare revenue across both quarters."
              forcedAttachment="Q2 Report.pdf"
              readOnly
            />
            <KineticComposer forcedState="processing" readOnly />
            <p className="mono-label pt-4 whitespace-pre">
              {"01    /    IDLE             02    /    ATTACHED             03    /    PROCESSING"}
            </p>
          </div>

          <div className="lg:pl-[60px]">
            <p className="mono-label whitespace-pre">{"PROCESSING    /    360 MS"}</p>
            <div className="mt-[50px] grid gap-[27px]">
              <ProcessingIndicator phase="perception" />
              <ProcessingIndicator phase="computation" />
              <ProcessingIndicator phase="expression" />
            </div>
            <p className="mono-label mt-[86px] whitespace-pre">
              {"REDUCED MOTION    /    STATIC MARK"}
            </p>
          </div>
        </div>
      </section>
    </div>
  );
}
