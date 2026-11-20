import { useState } from "react";
import { commands, type HealthResult_Serialize as HealthResult, type HealthStatus, type RateLimitInfo_Serialize as RateLimit } from "../../ipc/bindings";
import { errorText } from "../../lib/format";

const STATUS: Record<HealthStatus, { label: string; tone: string }> = {
  ok: { label: "OK", tone: "text-ok" },
  authError: { label: "Auth error", tone: "text-danger" },
  rateLimited: { label: "Rate limited", tone: "text-danger" },
  error: { label: "Error", tone: "text-danger" },
  skipped: { label: "Skipped", tone: "text-ink-muted" },
};

/** Remaining limits as the response headers gave them, or null when they gave none. */
export function limitText(r: RateLimit | null): string | null {
  if (!r) return null;
  const parts: string[] = [];
  if (r.requestsRemaining != null) {
    parts.push(r.requestsLimit != null ? `${r.requestsRemaining} of ${r.requestsLimit} requests left` : `${r.requestsRemaining} requests left`);
  }
  if (r.tokensRemaining != null) {
    parts.push(r.tokensLimit != null ? `${r.tokensRemaining} of ${r.tokensLimit} tokens left` : `${r.tokensRemaining} tokens left`);
  }
  return parts.length ? parts.join(", ") : null;
}

function latency(r: HealthResult): string {
  const ms = r.chatMs ?? r.listMs;
  return ms == null ? "" : `${ms} ms`;
}

/**
 * One button that pings every configured, enabled provider: list models, plus a 1-token request
 * on a free model when there is one. It never asks a paid model anything and never contacts a
 * provider that is not set up.
 */
export function HealthDialog({ onClose }: { onClose: () => void }) {
  const [results, setResults] = useState<HealthResult[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function run() {
    setBusy(true);
    setError(null);
    try {
      setResults(await commands.healthCheck());
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="fixed inset-0 z-40 flex items-center justify-center bg-black/50 p-4" onMouseDown={onClose}>
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby="health-title"
        onMouseDown={(e) => e.stopPropagation()}
        onKeyDown={(e) => e.key === "Escape" && onClose()}
        className="max-h-full w-full max-w-3xl overflow-y-auto rounded-xl border border-line-strong bg-surface-2 p-5 shadow-2xl"
      >
        <h2 id="health-title" className="text-base font-semibold">
          Provider health
        </h2>
        <p className="mt-1 text-ink-muted">
          Lists the models of every provider you have set up and sends a 1-token message to a free model when it has one. It
          will never send a paid request, and it skips providers without a free model.
        </p>
        <div className="mt-3">
          <button
            type="button"
            disabled={busy}
            onClick={run}
            className="h-8 rounded-md bg-beam px-3 font-medium text-beam-ink disabled:opacity-50"
          >
            {busy ? "Checking..." : results ? "Check again" : "Check all providers"}
          </button>
        </div>
        {error && (
          <p role="alert" className="mt-3 text-danger">
            {error}
          </p>
        )}
        {results && results.length === 0 && <p className="mt-3 text-ink-muted">No configured providers to check.</p>}
        {results && results.length > 0 && (
          <table className="mt-3 w-full border-collapse text-left">
            <thead>
              <tr className="text-ink-faint">
                <th className="py-1 pr-3 font-normal">Provider</th>
                <th className="py-1 pr-3 font-normal">Status</th>
                <th className="py-1 pr-3 font-normal">Latency</th>
                <th className="py-1 font-normal">Details</th>
              </tr>
            </thead>
            <tbody>
              {results.map((r) => {
                const s = STATUS[r.status];
                const left = limitText(r.rateLimit);
                return (
                  <tr key={r.providerId} className="border-t border-line align-top">
                    <td className="py-2 pr-3 font-medium">{r.name}</td>
                    <td className={`py-2 pr-3 ${s.tone}`}>{s.label}</td>
                    <td className="py-2 pr-3 whitespace-nowrap">{latency(r)}</td>
                    <td className="py-2 text-ink-muted">
                      {r.detail}
                      {left && <span className="block text-ink-faint">{left}</span>}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        )}
        <div className="mt-5 flex justify-end">
          <button type="button" onClick={onClose} className="h-8 rounded-md px-3 text-ink-muted hover:bg-surface-3">
            Close
          </button>
        </div>
      </div>
    </div>
  );
}
