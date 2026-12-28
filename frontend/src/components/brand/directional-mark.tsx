import { cn } from "@/lib/cn";

export type DirectionalMarkTone =
  | "paper"
  | "terracotta"
  | "vermilion"
  | "graphite"
  | "graphite-sm";

interface DirectionalMarkProps {
  /** Exact rendered height in px. Preserves ZEO's 315:280 monogram aspect ratio. */
  height?: number;
  tone?: DirectionalMarkTone;
  className?: string;
  label?: string;
}

/**
 * Single source of truth for ZEO's 3-segment split-Z monogram.
 * Default `paper` tone uses two-tone split Z:
 * upper/lower bars `#83827E` (silver), diagonal `#000000` (black).
 */
export function DirectionalMark({
  height = 46,
  tone = "paper",
  className,
  label = "",
}: DirectionalMarkProps) {
  const width = (height * 315) / 280;
  const isTwoTone = tone === "paper";
  const barFill = isTwoTone
    ? "#83827E"
    : tone === "terracotta" || tone === "vermilion"
      ? "#C24E32"
      : "#29251F";
  const diagFill = isTwoTone ? "#000000" : barFill;

  return (
    <span
      className={cn("relative inline-block shrink-0", className)}
      style={{ width: `${width}px`, height: `${height}px` }}
      aria-hidden={label === "" ? true : undefined}
    >
      <svg
        viewBox="0 0 315 280"
        width={Math.round(width)}
        height={height}
        fill="none"
        role={label ? "img" : undefined}
        aria-label={label || undefined}
        className="block size-full"
      >
        <path
          d="M32 65L43 17C45.6667 7 52.6667 2 64 2H293C307 2 312.333 8.66667 309 22L299 65H32Z"
          fill={barFill}
        />
        <path d="M285 77L112 203H30L203 77H285Z" fill={diagFill} />
        <path
          d="M16 215H283L272 263C269.333 273 262.333 278 251 278H22C8 278 2.66667 271.333 6 258L16 215Z"
          fill={barFill}
        />
      </svg>
    </span>
  );
}

/**
 * Exact Figma `Incognito · hat and glasses` privacy mark (node 36:10, 17×13px).
 * Kept here alongside DirectionalMark as one cohesive brand-icon module.
 */
export function IncognitoMark({ className }: { className?: string }) {
  return (
    <svg
      width="17"
      height="13"
      viewBox="0 0 17 13"
      fill="none"
      aria-hidden="true"
      className={cn("shrink-0", className)}
    >
      <path
        d="M1.44287 5.75714H15.5572M4.18216 5.75714L5.29644 1.99643C5.46359 1.43929 5.89073 1.20714 6.44787 1.37429L8.50001 2.04286L10.5522 1.37429C11.1093 1.20714 11.5364 1.43929 11.7036 1.99643L12.8179 5.75714M7.52501 9.79643C7.75716 9.165 9.24287 9.165 9.47501 9.79643M7.52501 9.88929C7.52501 10.1393 7.47097 10.3868 7.36598 10.6178C7.26098 10.8487 7.10708 11.0586 6.91308 11.2353C6.71907 11.4121 6.48875 11.5523 6.23526 11.648C5.98178 11.7436 5.7101 11.7929 5.43573 11.7929C5.16136 11.7929 4.88968 11.7436 4.63619 11.648C4.38271 11.5523 4.15239 11.4121 3.95838 11.2353C3.76437 11.0586 3.61048 10.8487 3.50548 10.6178C3.40048 10.3868 3.34644 10.1393 3.34644 9.88929C3.34644 9.63931 3.40048 9.39177 3.50548 9.16082C3.61048 8.92987 3.76437 8.72002 3.95838 8.54326C4.15239 8.3665 4.38271 8.22628 4.63619 8.13062C4.88968 8.03495 5.16136 7.98572 5.43573 7.98572C5.7101 7.98572 5.98178 8.03495 6.23526 8.13062C6.48875 8.22628 6.71907 8.3665 6.91308 8.54326C7.10708 8.72002 7.26098 8.92987 7.36598 9.16082C7.47097 9.39177 7.52501 9.63931 7.52501 9.88929ZM13.6536 9.88929C13.6536 10.3941 13.4335 10.8783 13.0416 11.2353C12.6498 11.5923 12.1184 11.7929 11.5643 11.7929C11.0102 11.7929 10.4788 11.5923 10.087 11.2353C9.69513 10.8783 9.47501 10.3941 9.47501 9.88929C9.47501 9.38443 9.69513 8.90025 10.087 8.54326C10.4788 8.18627 11.0102 7.98572 11.5643 7.98572C12.1184 7.98572 12.6498 8.18627 13.0416 8.54326C13.4335 8.90025 13.6536 9.38443 13.6536 9.88929Z"
        stroke="currentColor"
        strokeWidth="1.25"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}
