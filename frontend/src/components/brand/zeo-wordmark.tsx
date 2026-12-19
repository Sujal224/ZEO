import { cn } from "@/lib/cn";

interface ZeoWordmarkProps {
  /** Exact rendered height in px. Aspect ratio matches Figma 648:330. */
  height?: number;
  className?: string;
}

/**
 * Exact Figma Wordmark component (node 2:13) using downloaded custom outline SVGs.
 * Preserves the exact percentage insets from `zeo • custom outlines` (node 4:67).
 */
export function ZeoWordmark({ height = 42, className }: ZeoWordmarkProps) {
  const width = (height * 648) / 330;

  return (
    <span
      className={cn("relative inline-block shrink-0 select-none", className)}
      style={{ width: `${width}px`, height: `${height}px` }}
      role="img"
      aria-label="zeo"
    >
      <span
        className="pointer-events-none absolute"
        style={{
          height: "110.7273%",
          width: "174%",
          left: "-38.4259%",
          top: "-5.4545%",
        }}
      >
        <span
          className="absolute"
          style={{ inset: "21.43% 62.35% 21.43% 22.38%" }}
        >
          {/* eslint-disable-next-line @next/next/no-img-element */}
          <img
            src="/assets/wordmark-z.svg"
            alt=""
            width={172}
            height={209}
            className="block size-full max-w-none"
          />
        </span>
        <span
          className="absolute"
          style={{ inset: "21.43% 42.28% 21.43% 39.2%" }}
        >
          {/* eslint-disable-next-line @next/next/no-img-element */}
          <img
            src="/assets/wordmark-e.svg"
            alt=""
            width={209}
            height={209}
            className="block size-full max-w-none"
          />
        </span>
        <span
          className="absolute"
          style={{ inset: "26.9% 24% 26.9% 61.03%" }}
        >
          <span className="absolute" style={{ inset: "-11.86%" }}>
            {/* eslint-disable-next-line @next/next/no-img-element */}
            <img
              src="/assets/wordmark-o.svg"
              alt=""
              width={209}
              height={209}
              className="block size-full max-w-none"
            />
          </span>
        </span>
      </span>
    </span>
  );
}
