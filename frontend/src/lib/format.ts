export function formatMinorUnits(
  minorUnits: number,
  currency = "INR",
  minorUnitDigits = 2
): string {
  const divisor = 10 ** minorUnitDigits;
  const value = minorUnits / divisor;
  return new Intl.NumberFormat(currency === "INR" ? "en-IN" : "en-US", {
    style: "currency",
    currency,
    minimumFractionDigits: minorUnitDigits,
    maximumFractionDigits: minorUnitDigits,
  }).format(value);
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export function sanitizeHref(raw: string | undefined): string | undefined {
  if (!raw) return undefined;
  const trimmed = raw.trim();
  if (trimmed.startsWith("#") || trimmed.startsWith("/")) return trimmed;
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol === "https:" || parsed.protocol === "http:" || parsed.protocol === "mailto:") {
      return parsed.toString();
    }
    return undefined;
  } catch {
    return undefined;
  }
}

export function formatQuarterLabel(isoQuarterStart: string): string {
  const match = /^(\d{4})-(\d{2})/.exec(isoQuarterStart);
  if (!match) return isoQuarterStart;
  const year = match[1];
  const month = Number(match[2]);
  const q = Math.floor((month - 1) / 3) + 1;
  return `Q${q} ${year}`;
}

export function generateIdempotencyKey(prefix = "zeo"): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return `${prefix}_${crypto.randomUUID()}`;
  }
  return `${prefix}_${Date.now()}_${Math.random().toString(36).slice(2, 10)}`;
}
