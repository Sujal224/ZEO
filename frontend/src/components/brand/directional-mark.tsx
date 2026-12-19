import { cn } from "@/lib/cn";

export type DirectionalMarkTone = "vermilion" | "graphite" | "graphite-sm";

interface DirectionalMarkProps {
  /** Exact rendered height in px. Figma ratio is 9:8 (315 × 280). */
  height?: number;
  tone?: DirectionalMarkTone;
  className?: string;
  label?: string;
}

const SRC_MAP: Record<DirectionalMarkTone, string> = {
  vermilion: "/assets/z-split-mark.svg",
  graphite: "/assets/z-split-graphite.svg",
  "graphite-sm": "/assets/z-split-graphite-sm.svg",
};

/**
 * Exact Figma Directional mark component (node 2:15 — Z • split monogram).
 * Always preserves the 315:280 aspect ratio from the downloaded Figma SVGs.
 */
export function DirectionalMark({
  height = 68,
  tone = "vermilion",
  className,
  label = "",
}: DirectionalMarkProps) {
  const width = (height * 315) / 280;

  return (
    <span
      className={cn("relative inline-block shrink-0", className)}
      style={{ width: `${width}px`, height: `${height}px` }}
      aria-hidden={label === "" ? true : undefined}
    >
      {/* eslint-disable-next-line @next/next/no-img-element */}
      <img
        src={SRC_MAP[tone]}
        alt={label}
        width={Math.round(width)}
        height={Math.round(height)}
        className="block size-full max-w-none"
      />
    </span>
  );
}
