import { useState } from "react";
import { commands, type ImportPreview, type ProviderView_Serialize as ProviderView } from "../../ipc/bindings";
import { errorText } from "../../lib/format";

const BUTTON = "h-8 rounded-md border border-line-strong px-3 whitespace-nowrap hover:bg-surface-3 disabled:opacity-50";

/** Shared modal shell: same look as the other provider dialogs. */
function Modal({ titleId, onClose, children }: { titleId: string; onClose: () => void; children: React.ReactNode }) {
  return (
    <div className="fixed inset-0 z-40 flex items-center justify-center bg-black/50 p-4" onMouseDown={onClose}>
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        onMouseDown={(e) => e.stopPropagation()}
        onKeyDown={(e) => e.key === "Escape" && onClose()}
        className="max-h-full w-full max-w-lg overflow-y-auto rounded-xl border border-line-strong bg-surface-2 p-5 shadow-2xl"
      >
        {children}
      </div>
    </div>
  );
}

/**
 * Import a provider pack: the file is chosen in the OS dialog and checked by the backend, then
 * shown here for confirmation. Importing grants nothing: no key, no consent and no network access.
 */
export function ImportPackButton({ onChanged }: { onChanged: (ids: string[]) => void }) {
  const [preview, setPreview] = useState<ImportPreview | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function pick() {
    setBusy(true);
    setError(null);
    try {
      setPreview(await commands.packsImportPick());
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  }

  function cancel() {
    setPreview(null);
    void commands.packsImportCancel().catch(() => {});
  }

  async function confirm() {
    if (!preview) return;
    setBusy(true);
    setError(null);
    try {
      const ids = await commands.packsImportConfirm(preview.packs.map((p) => p.id));
      setPreview(null);
      onChanged(ids);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  }

  return (
    <>
      <button type="button" disabled={busy} onClick={pick} className={BUTTON}>
        Import pack
      </button>
      {error && !preview && (
        <p role="alert" className="text-danger">
          {error}
        </p>
      )}
      {preview && (
        <Modal titleId="import-title" onClose={cancel}>
          <h2 id="import-title" className="text-base font-semibold">
            Import provider pack
          </h2>
          <p className="mt-1 text-ink-muted">
            Importing does not give a provider access: nothing is sent to it until you add a key or allow its host.
          </p>
          <ul className="mt-3 flex flex-col gap-2">
            {preview.packs.map((p) => (
              <li key={p.id} className="rounded-md border border-line p-3">
                <p className="font-medium">{p.name}</p>
                <p className="break-all font-mono text-[13px] text-ink-muted">{p.baseUrl}</p>
                <p className="text-ink-faint">
                  Host: <code>{p.host}</code> · {p.keyRequired ? "needs a key" : "no key needed"}
                </p>
                <p className="break-all text-ink-faint">Docs: {p.docsUrl}</p>
                {p.variants.length > 0 && (
                  <div className="mt-1 text-ink-faint">
                    <p>Other endpoints it offers:</p>
                    <ul className="list-disc pl-5">
                      {p.variants.map((v) => (
                        <li key={v.baseUrl}>
                          {v.name}: <code className="break-all">{v.baseUrl}</code> (host <code>{v.host}</code>)
                        </li>
                      ))}
                    </ul>
                  </div>
                )}
                {p.replaces && (
                  <p className="mt-1 text-ink">
                    This replaces the provider you already have with this id. Its saved key, allowed host and settings will be
                    cleared.
                  </p>
                )}
                {p.plainHttp && (
                  <p className="mt-1 text-danger">Plain http: prompts and keys would cross the network unencrypted.</p>
                )}
                {p.notes.map((n) => (
                  <p key={n} className="mt-1 text-ink-muted">
                    {n}
                  </p>
                ))}
              </li>
            ))}
          </ul>
          {preview.rejected.length > 0 && (
            <div className="mt-3 text-ink-muted">
              <p className="font-medium text-ink">Not imported</p>
              <ul className="list-disc pl-5">
                {preview.rejected.map((r) => (
                  <li key={r}>{r}</li>
                ))}
              </ul>
            </div>
          )}
          {error && (
            <p role="alert" className="mt-2 text-danger">
              {error}
            </p>
          )}
          <div className="mt-5 flex justify-end gap-2">
            <button type="button" onClick={cancel} className="h-8 rounded-md px-3 text-ink-muted hover:bg-surface-3">
              Cancel
            </button>
            <button
              type="button"
              disabled={busy}
              onClick={confirm}
              className="h-8 rounded-md bg-beam px-3 font-medium text-beam-ink disabled:opacity-50"
            >
              Import
            </button>
          </div>
        </Modal>
      )}
    </>
  );
}

function useExport(providerId: string | null) {
  const [message, setMessage] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  async function run() {
    setBusy(true);
    setError(null);
    setMessage(null);
    try {
      const path = await commands.packsExport(providerId);
      if (path) setMessage(`Exported to ${path}. The file holds no keys.`);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  }
  const note = (
    <>
      <p role="status" className="text-ink-muted">
        {message}
      </p>
      {error && (
        <p role="alert" className="text-danger">
          {error}
        </p>
      )}
    </>
  );
  return { run, busy, note };
}

/** Export every custom provider to one file. Keys are never included. */
export function ExportAllButton({ disabled }: { disabled: boolean }) {
  const { run, busy, note } = useExport(null);
  return (
    <>
      <button type="button" disabled={disabled || busy} onClick={run} className={BUTTON}>
        Export all
      </button>
      {note}
    </>
  );
}

/** Export and Remove for one custom provider or added server. */
export function UserPackActions({ provider: p, onRemoved }: { provider: ProviderView; onRemoved: () => void }) {
  const exp = useExport(p.id);
  const [confirm, setConfirm] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function remove() {
    setBusy(true);
    setError(null);
    try {
      await commands.packRemove(p.id);
      setConfirm(false);
      onRemoved();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  }

  return (
    <>
      <button type="button" disabled={exp.busy} onClick={exp.run} className={BUTTON}>
        Export
      </button>
      <button type="button" onClick={() => setConfirm(true)} className={`${BUTTON} text-danger`}>
        Remove provider
      </button>
      <div className="basis-full">{exp.note}</div>
      {confirm && (
        <Modal titleId="remove-title" onClose={() => setConfirm(false)}>
          <h2 id="remove-title" className="text-base font-semibold">{`Remove ${p.name}?`}</h2>
          <p className="mt-1 text-ink-muted">
            This deletes the provider, its saved key and its settings, and LampCode stops sending anything to its host. You can
            add it again later.
          </p>
          {error && (
            <p role="alert" className="mt-2 text-danger">
              {error}
            </p>
          )}
          <div className="mt-5 flex justify-end gap-2">
            <button type="button" onClick={() => setConfirm(false)} className="h-8 rounded-md px-3 text-ink-muted hover:bg-surface-3">
              Cancel
            </button>
            <button
              type="button"
              disabled={busy}
              onClick={remove}
              className="h-8 rounded-md bg-danger px-3 font-medium text-white disabled:opacity-50"
            >
              Remove
            </button>
          </div>
        </Modal>
      )}
    </>
  );
}
