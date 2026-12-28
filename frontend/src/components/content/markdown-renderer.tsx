"use client";

import { useEffect, useState } from "react";
import { Check, Copy } from "lucide-react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import remarkMath from "remark-math";
import rehypeKatex from "rehype-katex";
import type { CitationRef } from "@/lib/schemas";
import { sanitizeHref } from "@/lib/format";

interface CodeBlockProps {
  language: string;
  code: string;
}

function ShikiCodeBlock({ language, code }: CodeBlockProps) {
  const [tokens, setTokens] = useState<Array<Array<{ content: string; color?: string }>> | null>(
    null
  );
  const [copied, setCopied] = useState(false);

  const handleCopy = async () => {
    try {
      await navigator.clipboard.writeText(code);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1600);
    } catch {
      // Clipboard unavailable in restricted context.
    }
  };

  useEffect(() => {
    let active = true;
    import("shiki")
      .then(async ({ codeToTokens }) => {
        const result = await codeToTokens(code, {
          lang: (language || "text") as Parameters<typeof codeToTokens>[1]["lang"],
          theme: "github-dark-default",
        });
        if (active) {
          setTokens(
            result.tokens.map((line) =>
              line.map((tok) => ({ content: tok.content, color: tok.color }))
            )
          );
        }
      })
      .catch(() => {
        // Fallback to plain escaped pre/code below if language grammar isn't available
      });
    return () => {
      active = false;
    };
  }, [code, language]);

  return (
    <div className="my-4 overflow-hidden rounded-[14px] bg-[#231f1a] text-[var(--paper-raised)]">
      <div className="flex items-center justify-between border-b border-white/10 px-4 py-2">
        <span className="font-mono text-[11px] uppercase tracking-[0.04em] text-white/60">
          {language || "code"}
        </span>
        <button
          type="button"
          onClick={() => void handleCopy()}
          aria-label={copied ? "Code copied" : "Copy code"}
          className="inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-[11px] text-white/65 transition-colors hover:bg-white/10 hover:text-white"
        >
          {copied ? <Check className="size-3" /> : <Copy className="size-3" />}
          <span>{copied ? "Copied" : "Copy"}</span>
        </button>
      </div>
      <pre className="overflow-x-auto p-4 font-mono text-[13px] leading-[1.6]">
        <code>
          {tokens
            ? tokens.map((line, i) => (
                <span key={i} className="block">
                  {line.length === 0 ? "\n" : null}
                  {line.map((tok, j) => (
                    <span key={j} style={tok.color ? { color: tok.color } : undefined}>
                      {tok.content}
                    </span>
                  ))}
                </span>
              ))
            : code}
        </code>
      </pre>
    </div>
  );
}

interface MarkdownRendererProps {
  content: string;
  citations: CitationRef[];
  onSelectCitation?: (citation: CitationRef) => void;
}

/**
 * Renders AI Markdown securely:
 * - Raw HTML disabled (no rehype-raw)
 * - Safe URL sanitization on links
 * - Remote embedded images disabled
 * - KaTeX trust features explicitly disabled (trust: false)
 * - Inline [S1] tokens linked to run-scoped citation buttons
 */
export function MarkdownRenderer({
  content,
  citations,
  onSelectCitation,
}: MarkdownRendererProps) {
  const citationMap = new Map(citations.map((c) => [c.ref, c]));

  const renderInlineCitations = (text: string) => {
    const parts = text.split(/(\[S\d+\])/g);
    return parts.map((part, idx) => {
      const match = /^\[(S\d+)\]$/.exec(part);
      if (!match) return part;
      const ref = match[1];
      const citation = ref ? citationMap.get(ref) : undefined;
      if (!citation) {
        return (
          <span
            key={idx}
            className="mx-0.5 inline-flex items-center rounded-full border border-[var(--paper-line)] bg-[var(--paper-raised)] px-2 py-0.5 font-sans text-[11px] text-[var(--paper-muted)]"
            title="Citation unavailable"
          >
            {part}
          </span>
        );
      }
      return (
        <button
          key={idx}
          type="button"
          onClick={() => onSelectCitation?.(citation)}
          className="mx-0.5 inline-flex items-center rounded-full border border-[var(--paper-line)] bg-[var(--paper-raised)] px-2 py-0.5 font-sans text-[11px] font-semibold text-[var(--paper-accent)] transition-colors hover:border-[var(--paper-ink)] hover:bg-[var(--paper-ink)] hover:text-[var(--paper-raised)]"
          title={`${citation.label}${citation.page ? ` · Page ${citation.page}` : ""}`}
        >
          {ref}
        </button>
      );
    });
  };

  return (
    <div className="zeo-prose">
      <ReactMarkdown
        remarkPlugins={[remarkGfm, remarkMath]}
        rehypePlugins={[[rehypeKatex, { trust: false, strict: "ignore" }]]}
        disallowedElements={["img", "script", "iframe", "style", "object", "embed"]}
        components={{
          a({ href, children }) {
            const safe = sanitizeHref(href);
            if (!safe) return <span>{children}</span>;
            return (
              <a href={safe} target="_blank" rel="noopener noreferrer">
                {children}
              </a>
            );
          },
          p({ children }) {
            return (
              <p>
                {Array.isArray(children)
                  ? children.map((child, idx) =>
                      typeof child === "string" ? (
                        <span key={idx}>{renderInlineCitations(child)}</span>
                      ) : (
                        child
                      )
                    )
                  : typeof children === "string"
                    ? renderInlineCitations(children)
                    : children}
              </p>
            );
          },
          code({ className, children }) {
            const match = /language-([\w-]+)/.exec(className ?? "");
            const raw = String(children).replace(/\n$/, "");
            if (match || raw.includes("\n")) {
              return <ShikiCodeBlock language={match?.[1] ?? "text"} code={raw} />;
            }
            return <code>{children}</code>;
          },
        }}
      >
        {content}
      </ReactMarkdown>
    </div>
  );
}
