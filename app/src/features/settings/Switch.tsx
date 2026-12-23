export function Switch({ id, label, hint, on, onChange }: { id: string; label: string; hint: string; on: boolean; onChange: (on: boolean) => void }) {
  return (
    <div className="flex items-center justify-between gap-4">
      <div>
        <p id={id}>{label}</p>
        <p className="text-ink-faint">{hint}</p>
      </div>
      <button
        type="button"
        role="switch"
        aria-checked={on}
        aria-labelledby={id}
        onClick={() => onChange(!on)}
        className="relative h-6 w-11 shrink-0 rounded-full border border-line-strong bg-surface-3 transition-colors aria-checked:bg-beam"
      >
        <span aria-hidden className={`absolute top-0.5 h-4 w-4 rounded-full bg-ink transition-transform ${on ? "translate-x-5 bg-beam-ink" : "translate-x-0.5"}`} />
      </button>
    </div>
  );
}
