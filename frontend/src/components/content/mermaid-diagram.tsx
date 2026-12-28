"use client";

import { useEffect, useId, useState } from "react";
import { sanitizeSvg } from "@/lib/security/sanitize-svg";

interface MermaidDiagramProps {
  definition: string;
  caption?: string;
}

/**
 * Renders technical Mermaid diagrams in strict security mode.
 */
export function MermaidDiagram({ definition, caption }: MermaidDiagramProps) {
  const rawId = useId().replace(/:/g, "");
  const [svgMarkup, setSvgMarkup] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let active = true;
    import("mermaid")
      .then(async ({ default: mermaid }) => {
        mermaid.initialize({
          startOnLoad: false,
          securityLevel: "strict",
          theme: "base",
          themeVariables: {
            background: "#FAF5EC",
            primaryColor: "#EDE3D3",
            primaryTextColor: "#29251F",
            primaryBorderColor: "#D8CBB9",
            lineColor: "#71685D",
            secondaryColor: "#FAF5EC",
            tertiaryColor: "#EDE3D3",
            fontFamily: "DM Sans, ui-sans-serif, system-ui, sans-serif",
          },
        });
        const { svg } = await mermaid.render(`zeo-m-${rawId}`, definition);
        if (active) {
          setSvgMarkup(sanitizeSvg(svg));
          setError(null);
        }
      })
      .catch((err) => {
        if (active) setError(err instanceof Error ? err.message : "Failed to render diagram");
      });
    return () => {
      active = false;
    };
  }, [definition, rawId]);

  return (
    <figure className="paper-card paper-tex [--paper-tex-opacity:0.13] mt-5 overflow-hidden p-5">
      {caption && <figcaption className="mono-label mb-3 text-[11px] uppercase">{caption}</figcaption>}
      {error ? (
        <pre className="overflow-x-auto font-mono text-[12px] text-[var(--paper-muted)]">{definition}</pre>
      ) : svgMarkup ? (
        <div
          className="overflow-x-auto [&>svg]:mx-auto [&>svg]:max-w-full"
          aria-label={caption ?? "Technical diagram"}
          dangerouslySetInnerHTML={{ __html: svgMarkup }}
        />
      ) : (
        <p className="mono-label py-6 text-center text-[12px]">Rendering diagram…</p>
      )}
    </figure>
  );
}
