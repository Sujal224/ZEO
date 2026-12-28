import { cn } from "@/lib/cn";

interface ZeoWordmarkProps {
  /** Rendered font-size / visual height in px (Figma: 29 desktop sidebar, 23 mobile). */
  height?: number;
  className?: string;
}

/**
 * Paper wordmark in pure black `#000000` (`Lora SemiBold`) paired with the split Z mark.
 */
export function ZeoWordmark({ height = 29, className }: ZeoWordmarkProps) {
  return (
    <span
      className={cn(
        "font-display inline-flex select-none items-center font-semibold leading-none tracking-[-0.01em] text-black",
        className
      )}
      style={{ fontSize: `${height}px`, height: `${height}px` }}
    >
      ZEO
    </span>
  );
}
