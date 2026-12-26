const FORBIDDEN_ELEMENTS = new Set([
  "script",
  "iframe",
  "object",
  "embed",
  "link",
  "meta",
  "base",
  "foreignobject",
]);

function isUnsafeUri(value: string): boolean {
  const normalized = value.replace(/[\u0000-\u0020]+/g, "").toLowerCase();
  return (
    normalized.startsWith("javascript:") ||
    normalized.startsWith("vbscript:") ||
    normalized.startsWith("data:text/html") ||
    normalized.startsWith("//")
  );
}

/**
 * Sanitizes generated SVG markup in the browser before rendering.
 * Strips executable elements, inline event handlers, and unsafe link URIs
 * while keeping normal diagram geometry and styling intact.
 */
export function sanitizeSvg(rawSvg: string): string {
  if (typeof window === "undefined" || typeof DOMParser === "undefined") {
    return "";
  }

  const doc = new DOMParser().parseFromString(rawSvg, "image/svg+xml");
  const root = doc.documentElement;
  if (!root || root.tagName.toLowerCase() !== "svg") {
    return "";
  }

  const walker = doc.createTreeWalker(root, NodeFilter.SHOW_ELEMENT);
  const toRemove: Element[] = [];

  let current: Node | null = walker.currentNode;
  while (current) {
    if (current instanceof Element) {
      const tag = current.tagName.toLowerCase();
      if (FORBIDDEN_ELEMENTS.has(tag)) {
        toRemove.push(current);
      } else {
        for (const attr of Array.from(current.attributes)) {
          const name = attr.name.toLowerCase();
          if (name.startsWith("on")) {
            current.removeAttribute(attr.name);
          } else if (
            (name === "href" || name === "xlink:href" || name === "src") &&
            isUnsafeUri(attr.value)
          ) {
            current.removeAttribute(attr.name);
          }
        }
      }
    }
    current = walker.nextNode();
  }

  for (const el of toRemove) {
    el.remove();
  }

  return new XMLSerializer().serializeToString(root);
}
