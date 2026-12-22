import type { CostSummary_Serialize as CostSummary } from "../../ipc/bindings";
import { formatTokens } from "../../lib/format";

// The generated types allow null for any float, so every number has a fallback.
const usd = (v: number | null) => (v && v < 0.01 ? "<$0.01" : `$${(v ?? 0).toFixed(2)}`);
const unknown = (n: number | null) => (n ? ` ${n} answer${n === 1 ? "" : "s"} had no known price.` : "");

/** The answer to `/cost`: this chat, then each provider's day and month. */
export function costText(c: CostSummary, name: (providerId: string) => string): string {
  const lines: string[] = [];
  if (c.session) {
    const s = c.session;
    lines.push(`This chat: ${usd(s.costUsd)}, ${formatTokens(s.inputTokens ?? 0)} tokens in, ${formatTokens(s.outputTokens ?? 0)} out.${unknown(s.unknown)}`);
  }
  if (c.providers.length === 0) lines.push("Nothing was spent this month.");
  for (const p of c.providers) lines.push(`${name(p.providerId)}: ${usd(p.todayUsd)} today, ${usd(p.monthUsd)} this month.${unknown(p.unknown)}`);
  return lines.join("\n");
}
