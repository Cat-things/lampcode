import { useEffect, useState } from "react";
import { commands, type UsageReport } from "../../ipc/bindings";
import { errorText } from "../../lib/format";
import { useAppData } from "../../state/AppData";
import { type Measure, count, dayLabel, niceMax, perDay, perModel, usd } from "./usage";

const PERIODS = [7, 30, 90];
const MEASURES: { value: Measure; label: string }[] = [
  { value: "tokens", label: "Tokens" },
  { value: "cost", label: "Cost" },
];

function Choice<T extends string | number>({ label, value, options, onChange }: { label: string; value: T; options: { value: T; label: string }[]; onChange: (v: T) => void }) {
  return (
    <div role="radiogroup" aria-label={label} className="inline-flex rounded-lg border border-line p-1">
      {options.map((o) => (
        <button
          key={o.value}
          type="button"
          role="radio"
          aria-checked={o.value === value}
          onClick={() => onChange(o.value)}
          className="h-7 rounded-md px-3 text-sm text-ink-muted aria-checked:bg-surface-3 aria-checked:text-ink"
        >
          {o.label}
        </button>
      ))}
    </div>
  );
}

const Tile = ({ label, value }: { label: string; value: string }) => (
  <div className="min-w-32">
    <dt className="text-sm text-ink-muted">{label}</dt>
    <dd className="text-2xl font-semibold">{value}</dd>
  </div>
);

function DayChart({ report, measure }: { report: UsageReport; measure: Measure }) {
  const [at, setAt] = useState<number | null>(null);
  const days = perDay(report, measure);
  const top = niceMax(Math.max(...days.map((d) => d.value)));
  const show = measure === "cost" ? usd : count;
  const active = at === null ? null : days[at];
  const every = Math.ceil(days.length / 7);
  return (
    <figure className="mt-6">
      <figcaption className="font-medium">{measure === "cost" ? "Cost per day (USD)" : "Tokens per day"}</figcaption>
      <div className="mt-3 flex">
        <div aria-hidden="true" className="relative h-44 w-14 shrink-0 text-right text-xs text-ink-faint tabular-nums">
          {[1, 0.5, 0].map((f) => (
            <span key={f} className="absolute right-2 -translate-y-1/2" style={{ top: `${(1 - f) * 100}%` }}>
              {show(top * f)}
            </span>
          ))}
        </div>
        <div className="relative min-w-0 flex-1" onMouseLeave={() => setAt(null)}>
          <div className="relative flex h-44 border-b border-line-strong">
            <span aria-hidden="true" className="absolute inset-x-0 top-0 border-t border-line" />
            <span aria-hidden="true" className="absolute inset-x-0 top-1/2 border-t border-line" />
            {days.map((d, i) => (
              <button
                key={d.day}
                type="button"
                aria-label={`${dayLabel(d.day)}: ${show(d.value)}${measure === "tokens" ? " tokens" : ""}`}
                // One stop for the whole chart; the arrow keys walk the days.
                tabIndex={i === (at ?? days.length - 1) ? 0 : -1}
                onMouseEnter={() => setAt(i)}
                onFocus={() => setAt(i)}
                onBlur={() => setAt(null)}
                onKeyDown={(e) => {
                  const to = e.key === "ArrowLeft" ? e.currentTarget.previousElementSibling : e.key === "ArrowRight" ? e.currentTarget.nextElementSibling : null;
                  if (to instanceof HTMLButtonElement) to.focus();
                }}
                className="group/bar relative flex h-full min-w-0 flex-1 items-end justify-center px-px outline-none"
              >
                <span
                  className="block w-full max-w-6 rounded-t bg-beam opacity-85 group-hover/bar:opacity-100 group-focus-visible/bar:opacity-100 group-focus-visible/bar:outline-2 group-focus-visible/bar:outline-ink"
                  style={{ height: `${(d.value / top) * 100}%`, minHeight: d.value > 0 ? 2 : 0 }}
                />
              </button>
            ))}
          </div>
          <div aria-hidden="true" className="flex text-xs text-ink-faint">
            {days.map((d, i) => (
              <span key={d.day} className="relative h-5 min-w-0 flex-1">
                {(days.length - 1 - i) % every === 0 && <span className="absolute top-1 left-1/2 -translate-x-1/2 whitespace-nowrap">{dayLabel(d.day)}</span>}
              </span>
            ))}
          </div>
          {active && at !== null && (
            <div
              aria-hidden="true"
              className="pointer-events-none absolute -top-3 z-10 rounded-md border border-line-strong bg-surface-2 px-2.5 py-1.5 text-xs whitespace-nowrap shadow-xl"
              style={at < days.length / 2 ? { left: `${((at + 1) / days.length) * 100}%` } : { right: `${(1 - at / days.length) * 100}%` }}
            >
              <p className="text-sm font-semibold">{show(active.value)}</p>
              <p className="text-ink-muted">
                {dayLabel(active.day)}, {active.replies} {active.replies === 1 ? "reply" : "replies"}
              </p>
            </div>
          )}
        </div>
      </div>
    </figure>
  );
}

/** What the models used, from the records this computer keeps anyway. */
export function UsagePage() {
  const { providers } = useAppData();
  const [days, setDays] = useState(30);
  const [measure, setMeasure] = useState<Measure>("tokens");
  const [report, setReport] = useState<UsageReport | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    commands.usageReport(days).then(
      (r) => {
        if (!alive) return;
        setReport(r);
        setError(null);
      },
      (e) => alive && setError(errorText(e)),
    );
    return () => {
      alive = false;
    };
  }, [days]);

  const models = perModel(report?.rows ?? []);
  const sum = (f: (m: (typeof models)[number]) => number) => models.reduce((n, m) => n + f(m), 0);
  const unknown = sum((m) => m.unknown);
  const name = (id: string) => providers.find((p) => p.id === id)?.name ?? id;
  return (
    <div className="mx-auto max-w-4xl p-8">
      <h1 className="text-xl font-semibold">Usage</h1>
      <p className="mt-1 text-ink-muted">Counted on this computer. Providers may bill slightly differently.</p>
      <div className="mt-5 flex flex-wrap gap-3">
        <Choice label="Period" value={days} options={PERIODS.map((d) => ({ value: d, label: `${d} days` }))} onChange={setDays} />
        <Choice label="Show" value={measure} options={MEASURES} onChange={setMeasure} />
      </div>
      {error && (
        <p role="alert" className="mt-4 text-danger">
          {error}
        </p>
      )}
      {report && models.length === 0 && <p className="mt-8 text-ink-muted">No model was used in this period. Send a message and it shows up here.</p>}
      {report && models.length > 0 && (
        <>
          <dl className="mt-6 flex flex-wrap gap-x-10 gap-y-4">
            <Tile label="Cost" value={usd(sum((m) => m.cost))} />
            <Tile label="Tokens in" value={count(sum((m) => m.input))} />
            <Tile label="Tokens out" value={count(sum((m) => m.output))} />
            <Tile label="Replies" value={count(sum((m) => m.replies))} />
          </dl>
          {unknown > 0 && (
            <p className="mt-2 text-sm text-ink-muted">
              {unknown} {unknown === 1 ? "reply has" : "replies have"} no known price, so the cost leaves {unknown === 1 ? "it" : "them"} out.
            </p>
          )}
          <DayChart report={report} measure={measure} />
          <div className="mt-8 overflow-x-auto">
            <table className="w-full text-left">
              <caption className="mb-2 text-left font-medium">By model</caption>
              <thead className="text-sm text-ink-muted">
                <tr className="border-b border-line-strong">
                  <th className="py-1.5 pr-4 font-normal">Model</th>
                  {["Replies", "Tokens in", "Tokens out", "Cost"].map((h) => (
                    <th key={h} className="py-1.5 pl-4 text-right font-normal whitespace-nowrap">
                      {h}
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody className="tabular-nums">
                {models.map((m) => (
                  <tr key={`${m.providerId}/${m.modelId}`} className="border-b border-line">
                    <td className="py-1.5 pr-4">
                      <span className="break-all">{m.modelId}</span> <span className="text-sm text-ink-faint">{name(m.providerId)}</span>
                    </td>
                    <td className="py-1.5 pl-4 text-right">{count(m.replies)}</td>
                    <td className="py-1.5 pl-4 text-right">{count(m.input)}</td>
                    <td className="py-1.5 pl-4 text-right">{count(m.output)}</td>
                    <td className="py-1.5 pl-4 text-right">{m.unknown === m.replies ? "unknown" : usd(m.cost)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </>
      )}
    </div>
  );
}
