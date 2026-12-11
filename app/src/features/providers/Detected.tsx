import { useCallback, useEffect, useRef, useState } from "react";
import { commands, type DetectState_Serialize as DetectState } from "../../ipc/bindings";
import { errorText } from "../../lib/format";
import { useAppData } from "../../state/AppData";

const POLL_MS = 300;
const MAX_POLLS = 20;

/**
 * Local model servers found on 127.0.0.1. The scan runs once at startup and again only
 * when the user presses Rescan. A detected server is a hint: picking one just opens its
 * provider page. Nothing is enabled or sent by detection.
 */
export function DetectedSection({ onSelect }: { onSelect: (providerId: string) => void }) {
  const { providers } = useAppData();
  const [state, setState] = useState<DetectState | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const alive = useRef(true);

  // The startup scan may still be running: re-read its state (no new probes) until it ends.
  const settle = useCallback(async (first: () => Promise<DetectState>) => {
    let s = await first();
    for (let i = 0; alive.current && s.scanning && i < MAX_POLLS; i++) {
      setState(s);
      await new Promise((r) => setTimeout(r, POLL_MS));
      s = await commands.detectList();
    }
    if (alive.current) setState(s);
  }, []);

  useEffect(() => {
    alive.current = true;
    settle(() => commands.detectList()).catch((e) => alive.current && setError(errorText(e)));
    return () => {
      alive.current = false;
    };
  }, [settle]);

  async function rescan() {
    setBusy(true);
    setError(null);
    try {
      await settle(() => commands.detectRescan());
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  }

  const name = (id: string) => providers.find((p) => p.id === id)?.name ?? id;
  const scanning = state?.scanning ?? state === null;

  return (
    <section aria-labelledby="detected-title" className="mt-6 max-w-2xl rounded-xl border border-line bg-surface-1 p-5">
      <div className="flex items-center justify-between gap-3">
        <h2 id="detected-title" className="font-semibold">
          Detected locally
        </h2>
        <button
          type="button"
          disabled={busy || scanning}
          onClick={() => void rescan()}
          className="h-8 rounded-md border border-line-strong px-3 hover:bg-surface-3 disabled:opacity-50"
        >
          Rescan
        </button>
      </div>
      <p className="mt-1 text-ink-muted">
        LampCode looks on this machine (127.0.0.1) once at startup, and again when you press Rescan. Nothing is enabled or
        sent until you pick a model.
      </p>
      {scanning && <p className="mt-3 text-ink-faint">Scanning 127.0.0.1...</p>}
      {!scanning && state && state.servers.length === 0 && (
        <p className="mt-3 text-ink-muted">No local model servers found on this machine.</p>
      )}
      {state && state.servers.length > 0 && (
        <ul className="mt-3 space-y-3">
          {state.servers.map((s) => (
            <li key={s.port} className="rounded-md border border-line p-3">
              <span className="font-medium">{s.presetId ? s.label : `Found ${s.label}`}</span>
              {s.authRequired && <p className="mt-1 text-ink-muted">This server needs an API key. Add it on the provider page.</p>}
              <div className="mt-2 flex flex-wrap items-center gap-2">
                {s.presetId ? (
                  <button
                    type="button"
                    onClick={() => onSelect(s.presetId!)}
                    className="h-8 rounded-md bg-beam px-3 font-medium text-beam-ink"
                  >
                    {`Open ${name(s.presetId)}`}
                  </button>
                ) : (
                  <>
                    <span className="text-ink-muted">Which server is it?</span>
                    {s.candidates.map((id) => (
                      <button
                        key={id}
                        type="button"
                        onClick={() => onSelect(id)}
                        className="h-8 rounded-md border border-line-strong px-3 hover:bg-surface-3"
                      >
                        {`It is ${name(id)}`}
                      </button>
                    ))}
                  </>
                )}
              </div>
            </li>
          ))}
        </ul>
      )}
      {error && (
        <p role="alert" className="mt-2 text-danger">
          {error}
        </p>
      )}
    </section>
  );
}
