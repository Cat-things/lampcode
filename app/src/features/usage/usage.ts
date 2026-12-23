import type { UsageReport, UsageRow } from "../../ipc/bindings";

export type Measure = "tokens" | "cost";
export type ModelTotal = { providerId: string; modelId: string; replies: number; input: number; output: number; cost: number; unknown: number };

const tokens = (r: UsageRow) => (r.inputTokens ?? 0) + (r.outputTokens ?? 0);

/** One value per day of the period, zero included. */
export function perDay(r: UsageReport, measure: Measure): { day: string; value: number; replies: number }[] {
  const by = new Map(r.days.map((day) => [day, { day, value: 0, replies: 0 }]));
  for (const row of r.rows) {
    const d = by.get(row.day);
    if (!d) continue;
    d.value += measure === "tokens" ? tokens(row) : (row.costUsd ?? 0);
    d.replies += row.replies ?? 0;
  }
  return [...by.values()];
}

/** Totals per model, the most expensive first, then the most used. */
export function perModel(rows: UsageRow[]): ModelTotal[] {
  const by = new Map<string, ModelTotal>();
  for (const r of rows) {
    const key = `${r.providerId}/${r.modelId}`;
    const t = by.get(key) ?? { providerId: r.providerId, modelId: r.modelId, replies: 0, input: 0, output: 0, cost: 0, unknown: 0 };
    t.replies += r.replies ?? 0;
    t.input += r.inputTokens ?? 0;
    t.output += r.outputTokens ?? 0;
    t.cost += r.costUsd ?? 0;
    t.unknown += r.unknown ?? 0;
    by.set(key, t);
  }
  return [...by.values()].sort((a, b) => b.cost - a.cost || b.input + b.output - (a.input + a.output));
}

/** A round axis end (1, 2, 2.5 or 5 times a power of ten) at or above `max`. */
export function niceMax(max: number): number {
  if (max <= 0) return 1;
  const p = 10 ** Math.floor(Math.log10(max));
  return ([1, 2, 2.5, 5, 10].find((m) => m * p >= max * (1 - 1e-9)) ?? 10) * p;
}

export function usd(v: number): string {
  if (v === 0) return "$0";
  if (v < 0.01) return `$${v.toPrecision(2)}`;
  return `$${v.toFixed(2)}`;
}
export const count = (n: number) =>
  n < 10_000 ? Math.round(n).toLocaleString("en-US") : new Intl.NumberFormat("en-US", { notation: "compact", maximumFractionDigits: 1 }).format(n);

/** `YYYY-MM-DD` is a local day: parsing it as a date alone would mean UTC. */
export const dayLabel = (day: string) => new Date(`${day}T12:00:00`).toLocaleDateString(undefined, { month: "short", day: "numeric" });
