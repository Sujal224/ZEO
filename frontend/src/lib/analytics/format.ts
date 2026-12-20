export function formatMinorUnits(
  minorUnits: number | string,
  currency = "INR",
  minorUnitDigits = 2
): string {
  const formatter = new Intl.NumberFormat(currency === "INR" ? "en-IN" : "en-US", {
    style: "currency",
    currency,
    minimumFractionDigits: minorUnitDigits,
    maximumFractionDigits: minorUnitDigits,
  });
  const n = BigInt(typeof minorUnits === "number" ? Math.round(minorUnits) : minorUnits);
  const divisor = 10n ** BigInt(minorUnitDigits);
  const remainder = (n < 0n ? -n : n) % divisor;
  const whole = n < 0n && n > -divisor ? -0 : n / divisor;
  return formatter
    .formatToParts(whole)
    .map((part) =>
      part.type === "fraction" ? String(remainder).padStart(minorUnitDigits, "0") : part.value
    )
    .join("");
}

export function formatQuarterLabel(isoQuarterStart: string): string {
  const match = /^(\d{4})-(\d{2})/.exec(isoQuarterStart);
  if (!match) return isoQuarterStart;
  const year = match[1];
  const month = Number(match[2]);
  const q = Math.floor((month - 1) / 3) + 1;
  return `Q${q} ${year}`;
}
