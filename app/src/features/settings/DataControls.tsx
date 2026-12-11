import { useState } from "react";
import { commands } from "../../ipc/bindings";
import { errorText } from "../../lib/format";
import { useAppData } from "../../state/AppData";

type Pending = "sessions" | "everything" | null;

const CONFIRM_WORD = "delete";

/** Settings > Privacy: export, delete all sessions, delete everything (keys included). */
export function DataControls() {
  const { reloadSessions } = useAppData();
  const [pending, setPending] = useState<Pending>(null);
  const [typed, setTyped] = useState("");
  const [note, setNote] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  async function run(job: () => Promise<string | null>) {
    setBusy(true);
    setError(null);
    setNote(null);
    try {
      setNote(await job());
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
      setPending(null);
      setTyped("");
    }
  }

  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap gap-2">
        <button
          type="button"
          disabled={busy}
          onClick={() => void run(async () => {
            const path = await commands.dataExport();
            return path ? `Exported to ${path}. API keys are never included.` : null;
          })}
          className="h-8 rounded-md border border-line-strong px-3 disabled:opacity-50"
        >
          Export all data
        </button>
        <button type="button" disabled={busy} onClick={() => setPending("sessions")} className="h-8 rounded-md border border-danger/60 px-3 text-danger disabled:opacity-50">
          Delete all sessions
        </button>
        <button type="button" disabled={busy} onClick={() => setPending("everything")} className="h-8 rounded-md bg-danger px-3 font-medium text-night disabled:opacity-50">
          Delete everything (keys included)
        </button>
      </div>
      <p className="text-ink-faint">You can also delete a single chat from its menu in the sidebar.</p>

      {pending && (
        <div role="group" aria-label="Confirm deletion" className="rounded-lg border border-danger/60 p-3">
          <p>
            {pending === "sessions"
              ? "Delete every chat and its messages? Projects and settings stay. Running agents and their commands are stopped."
              : "Delete every chat, project and setting, and remove every saved API key from the keychain and the encrypted key file? LampCode starts fresh. Keys set through environment variables are not touched."}
          </p>
          <label className="mt-2 block text-sm" htmlFor="confirm-delete">
            Type <code>{CONFIRM_WORD}</code> to confirm
          </label>
          <input
            id="confirm-delete"
            autoFocus
            value={typed}
            onChange={(e) => setTyped(e.target.value)}
            className="mt-1 h-8 w-48 rounded-md border border-line-strong bg-surface-2 px-2"
          />
          <div className="mt-2 flex gap-2">
            <button
              type="button"
              disabled={typed.trim().toLowerCase() !== CONFIRM_WORD || busy}
              onClick={() =>
                void run(async () => {
                  if (pending === "sessions") {
                    await commands.sessionsDeleteAll();
                    await reloadSessions();
                    return "All sessions were deleted.";
                  }
                  await commands.deleteEverything();
                  window.location.reload();
                  return null;
                })
              }
              className="h-8 rounded-md bg-danger px-3 font-medium text-night disabled:opacity-40"
            >
              Delete
            </button>
            <button type="button" onClick={() => setPending(null)} className="h-8 rounded-md px-3 text-ink-muted">
              Cancel
            </button>
          </div>
        </div>
      )}
      {note && <p role="status" className="text-ok">{note}</p>}
      {error && (
        <p role="alert" className="text-danger">
          {error}
        </p>
      )}
    </div>
  );
}
