import { useState } from "react";

type Spec = { id: string; label: string; required: boolean };

/**
 * Text fields for the non-secret settings a provider's URL needs (account id,
 * region, ...). A value is saved when its field loses focus.
 */
export function ParamFields({
  specs,
  values,
  error = null,
  onSave,
}: {
  specs: Spec[];
  values: Record<string, string>;
  /** Why the saved values do not make a usable endpoint, from the backend. */
  error?: string | null;
  onSave: (id: string, value: string) => void;
}) {
  if (specs.length === 0) return null;
  return (
    <div className="mt-4 flex flex-col gap-3">
      {specs.map((s) => (
        <ParamField key={s.id} spec={s} saved={values[s.id] ?? ""} onSave={onSave} />
      ))}
      {error && (
        <p role="alert" className="text-danger">
          {error}
        </p>
      )}
    </div>
  );
}

function ParamField({ spec, saved, onSave }: { spec: Spec; saved: string; onSave: (id: string, value: string) => void }) {
  const [draft, setDraft] = useState<string | null>(null);
  return (
    <label className="flex max-w-sm flex-col gap-1">
      <span className="text-ink-faint">
        {spec.label}
        {spec.required && " (required)"}
      </span>
      <input
        value={draft ?? saved}
        onChange={(e) => setDraft(e.target.value)}
        onBlur={() => {
          if (draft === null) return;
          const next = draft.trim();
          setDraft(null);
          if (next !== saved) onSave(spec.id, next);
        }}
        spellCheck={false}
        autoComplete="off"
        className="h-8 rounded-md border border-line-strong bg-night px-2 font-mono"
      />
    </label>
  );
}
