import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { commands, type Chain, type ModelEntry_Serialize as ModelEntry, type ModelRef } from "../../ipc/bindings";
import { errorText } from "../../lib/format";
import { useSettings } from "../../settings/SettingsProvider";
import { useAppData } from "../../state/AppData";
import { usable } from "../providers/Rail";
import { isTextModel, modelKey } from "./sortModels";

const refKey = (m: ModelRef) => `${m.providerId}/${m.modelId}`;
const SHOWN = 50;

/** Create, edit and delete fallback chains. The backend validates every save. */
export function ChainEditor({ onClose }: { onClose: () => void }) {
  const { settings, reload } = useSettings();
  /** `replaces` is the saved name of the chain being edited, null for a new one. */
  const [draft, setDraft] = useState<{ chain: Chain; replaces: string | null } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const dialog = useRef<HTMLDivElement>(null);

  useEffect(() => {
    dialog.current?.focus();
  }, []);

  async function run(fn: () => Promise<unknown>) {
    setBusy(true);
    setError(null);
    try {
      await fn();
      await reload();
      setDraft(null);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  }

  // Opened from the composer, which is a form: render outside it, since forms can't nest.
  return createPortal(
    <div className="fixed inset-0 z-40 flex items-center justify-center bg-black/50 p-4" onMouseDown={onClose}>
      <div
        ref={dialog}
        role="dialog"
        aria-modal="true"
        aria-labelledby="chains-title"
        tabIndex={-1}
        onMouseDown={(e) => e.stopPropagation()}
        onKeyDown={(e) => {
          if (e.key !== "Escape") return;
          e.stopPropagation();
          if (draft) setDraft(null);
          else onClose();
        }}
        className="flex max-h-[85vh] w-full max-w-xl flex-col overflow-y-auto rounded-xl border border-line-strong bg-surface-2 p-5 shadow-2xl outline-none"
      >
        <h2 id="chains-title" className="text-base font-semibold">
          {draft ? (draft.replaces ? `Edit ${draft.replaces}` : "New chain") : "Fallback chains"}
        </h2>
        <p className="mt-1 text-ink-muted">
          When a model is rate limited, failing or at its spend cap, the same turn carries on with the next one. Your
          conversation can go to every provider in the chain.
        </p>
        {draft ? (
          <ChainForm
            key={draft.replaces ?? ""}
            initial={draft.chain}
            busy={busy}
            onCancel={() => setDraft(null)}
            onSave={(chain) => void run(() => commands.chainSave(chain, draft.replaces))}
          />
        ) : (
          <>
            {settings.chains.length === 0 ? (
              <p className="mt-4 text-ink-faint">You have no chains of your own yet.</p>
            ) : (
              <ul className="mt-4 flex flex-col gap-2">
                {settings.chains.map((c) => (
                  <li key={c.name} className="flex items-center gap-2 rounded-md border border-line p-3">
                    <span className="min-w-0 flex-1">
                      <span className="block font-medium">{c.name}</span>
                      <span className="block truncate text-xs text-ink-faint">{c.steps.map((s) => s.modelId).join(" → ")}</span>
                    </span>
                    <button
                      type="button"
                      aria-label={`Edit ${c.name}`}
                      onClick={() => setDraft({ chain: c, replaces: c.name })}
                      className="h-8 rounded-md border border-line-strong px-3 hover:bg-surface-3"
                    >
                      Edit
                    </button>
                    <button
                      type="button"
                      aria-label={`Delete ${c.name}`}
                      disabled={busy}
                      onClick={() => void run(() => commands.chainDelete(c.name))}
                      className="h-8 rounded-md border border-line-strong px-3 hover:text-danger"
                    >
                      Delete
                    </button>
                  </li>
                ))}
              </ul>
            )}
            <div className="mt-5 flex justify-end gap-2">
              <button type="button" onClick={onClose} className="h-8 rounded-md px-3 text-ink-muted hover:bg-surface-3">
                Close
              </button>
              <button
                type="button"
                onClick={() => setDraft({ chain: { name: "", steps: [] }, replaces: null })}
                className="h-8 rounded-md bg-beam px-3 font-medium text-beam-ink"
              >
                Create a chain
              </button>
            </div>
          </>
        )}
        {error && (
          <p role="alert" className="mt-3 text-danger">
            {error}
          </p>
        )}
      </div>
    </div>,
    document.body,
  );
}

function ChainForm({
  initial,
  busy,
  onSave,
  onCancel,
}: {
  initial: Chain;
  busy: boolean;
  onSave: (c: Chain) => void;
  onCancel: () => void;
}) {
  const { providers } = useAppData();
  const [name, setName] = useState(initial.name);
  const [steps, setSteps] = useState<ModelRef[]>(initial.steps);
  const [query, setQuery] = useState("");
  const [models, setModels] = useState<ModelEntry[]>([]);
  const ids = providers
    .filter(usable)
    .map((p) => p.id)
    .join(",");
  const providerName = (id: string) => providers.find((p) => p.id === id)?.name ?? id;

  useEffect(() => {
    let alive = true;
    const load = (id: string) => commands.modelsList(id).catch(() => [] as ModelEntry[]);
    void Promise.all(ids ? ids.split(",").map(load) : []).then((l) => alive && setModels(l.flat().filter(isTextModel)));
    return () => {
      alive = false;
    };
  }, [ids]);

  const taken = new Set(steps.map(refKey));
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const matches = models.filter(
    (m) => !taken.has(modelKey(m)) && words.every((w) => `${providerName(m.providerId)} ${modelKey(m)} ${m.name}`.toLowerCase().includes(w)),
  );

  function move(i: number, by: number) {
    const next = [...steps];
    const [s] = next.splice(i, 1);
    next.splice(i + by, 0, s);
    setSteps(next);
  }
  const small = "h-7 rounded-md border border-line-strong px-2 hover:bg-surface-3 disabled:opacity-40";

  return (
    <form
      onSubmit={(e) => {
        e.preventDefault();
        // React events bubble through portals: without this the composer would send its draft.
        e.stopPropagation();
        onSave({ name: name.trim(), steps });
      }}
    >
      <label htmlFor="chain-name" className="mt-4 block text-ink-muted">
        Name
      </label>
      <input
        id="chain-name"
        value={name}
        onChange={(e) => setName(e.target.value)}
        placeholder="free-coding"
        autoComplete="off"
        spellCheck={false}
        className="mt-1 h-9 w-full rounded-md border border-line-strong bg-night px-3 font-mono text-ink"
      />
      <h3 className="mt-4 text-ink-muted">Models, tried in this order</h3>
      {steps.length === 0 ? (
        <p className="mt-1 text-ink-faint">Add at least one model below.</p>
      ) : (
        <ol aria-label="Steps" className="mt-1 flex flex-col gap-1">
          {steps.map((s, i) => (
            <li key={refKey(s)} className="flex items-center gap-2 rounded-md border border-line px-2 py-1.5">
              <span className="w-5 text-right text-ink-faint">{i + 1}</span>
              <span className="min-w-0 flex-1 truncate">
                {s.modelId} <span className="text-xs text-ink-faint">{providerName(s.providerId)}</span>
              </span>
              <button type="button" className={small} disabled={i === 0} aria-label={`Move ${s.modelId} up`} onClick={() => move(i, -1)}>
                ↑
              </button>
              <button type="button" className={small} disabled={i === steps.length - 1} aria-label={`Move ${s.modelId} down`} onClick={() => move(i, 1)}>
                ↓
              </button>
              <button type="button" className={small} aria-label={`Remove ${s.modelId}`} onClick={() => setSteps(steps.filter((_, j) => j !== i))}>
                Remove
              </button>
            </li>
          ))}
        </ol>
      )}
      <label htmlFor="chain-search" className="mt-4 block text-ink-muted">
        Add a model
      </label>
      <input
        id="chain-search"
        type="search"
        value={query}
        onChange={(e) => setQuery(e.target.value)}
        onKeyDown={(e) => e.key === "Enter" && e.preventDefault()}
        className="mt-1 h-9 w-full rounded-md border border-line-strong bg-night px-3 text-ink"
      />
      <ul aria-label="Models to add" className="mt-1 h-48 overflow-y-auto rounded-md border border-line p-1">
        {matches.slice(0, SHOWN).map((m) => (
          <li key={modelKey(m)}>
            <button
              type="button"
              aria-label={`Add ${m.name} from ${providerName(m.providerId)}`}
              onClick={() => setSteps([...steps, { providerId: m.providerId, modelId: m.id }])}
              className="flex w-full items-center gap-2 rounded-md px-2 py-1 text-left hover:bg-surface-3"
            >
              <span className="min-w-0 flex-1 truncate">
                {m.name} <span className="text-xs text-ink-faint">{providerName(m.providerId)}</span>
              </span>
              {m.free && <span className="text-xs font-bold text-ok">FREE</span>}
            </button>
          </li>
        ))}
        {matches.length === 0 && <li className="p-2 text-ink-faint">No models match.</li>}
        {matches.length > SHOWN && <li className="p-2 text-xs text-ink-faint">{matches.length - SHOWN} more. Search to narrow the list.</li>}
      </ul>
      <div className="mt-5 flex justify-end gap-2">
        <button type="button" onClick={onCancel} className="h-8 rounded-md px-3 text-ink-muted hover:bg-surface-3">
          Cancel
        </button>
        <button
          type="submit"
          disabled={busy || steps.length === 0 || name.trim() === ""}
          className="h-8 rounded-md bg-beam px-3 font-medium text-beam-ink disabled:opacity-50"
        >
          Save chain
        </button>
      </div>
    </form>
  );
}
