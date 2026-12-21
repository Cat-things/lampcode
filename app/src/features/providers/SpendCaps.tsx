import { useEffect, useState } from "react";
import { commands, type ProviderSpend } from "../../ipc/bindings";
import { useSettings } from "../../settings/SettingsProvider";

const usd = (v: number) => `$${v.toFixed(2)}`;

/** What a provider cost so far, and the local caps after which it is skipped. */
export function SpendCaps({ providerId, docsUrl }: { providerId: string; docsUrl: string }) {
  const { settings, edit } = useSettings();
  const [spend, setSpend] = useState<ProviderSpend | null>(null);
  const cap = settings.spendCaps[providerId];

  useEffect(() => {
    let alive = true;
    setSpend(null);
    commands.costSummary(null).then(
      (s) => alive && setSpend(s?.providers.find((p) => p.providerId === providerId) ?? null),
      () => {},
    );
    return () => {
      alive = false;
    };
  }, [providerId]);

  const save = (k: "daily" | "monthly", v: number | null) =>
    void edit({ kind: "spendCap", providerId, cap: { daily: cap?.daily ?? null, monthly: cap?.monthly ?? null, [k]: v } });

  return (
    <section aria-labelledby="spend-title" className="mt-5 border-t border-line pt-4">
      <h3 id="spend-title" className="font-medium">
        Spend
      </h3>
      <p className="mt-1 text-ink-muted">
        {usd(spend?.todayUsd ?? 0)} today, {usd(spend?.monthUsd ?? 0)} this month, counted on this computer.
        {!!spend?.unknown && ` ${spend.unknown} answer${spend.unknown === 1 ? "" : "s"} had no known price and are not included.`}
      </p>
      <div className="mt-3 flex flex-wrap gap-4">
        <CapField key={`d-${providerId}`} label="Daily cap (USD)" value={cap?.daily ?? null} onSave={(v) => save("daily", v)} />
        <CapField key={`m-${providerId}`} label="Monthly cap (USD)" value={cap?.monthly ?? null} onSave={(v) => save("monthly", v)} />
      </div>
      <p className="mt-2 text-xs text-ink-faint">
        At a cap, LampCode stops using this provider and chains move on. Prices are estimates and other apps using the same
        key are not counted, so set a spending limit in your account with the provider too:{" "}
        <span className="break-all select-all">{docsUrl}</span>
      </p>
    </section>
  );
}

function CapField({ label, value, onSave }: { label: string; value: number | null; onSave: (v: number | null) => void }) {
  const [draft, setDraft] = useState<string | null>(null);
  const [bad, setBad] = useState(false);
  return (
    <label className="flex flex-col gap-1">
      <span className="text-ink-faint">{label}</span>
      <input
        inputMode="decimal"
        value={draft ?? (value === null ? "" : String(value))}
        placeholder="No cap"
        aria-invalid={bad || undefined}
        onChange={(e) => {
          setDraft(e.target.value);
          setBad(false);
        }}
        onBlur={() => {
          if (draft === null) return;
          const text = draft.trim();
          const n = text === "" ? null : Number(text);
          if (n !== null && !(Number.isFinite(n) && n > 0)) {
            setBad(true);
            return;
          }
          setDraft(null);
          if (n !== value) onSave(n);
        }}
        className="h-8 w-32 rounded-md border border-line-strong bg-night px-2 font-mono aria-invalid:border-danger"
      />
      {bad && (
        <span role="alert" className="text-xs text-danger">
          Enter an amount above 0, or leave it empty.
        </span>
      )}
    </label>
  );
}
