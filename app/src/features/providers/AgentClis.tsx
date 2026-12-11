import { useCallback, useState } from "react";
import { commands, type AgentCliInfo } from "../../ipc/bindings";
import { errorText } from "../../lib/format";
import { useSettings } from "../../settings/SettingsProvider";

/** Shown when asking to run a CLI. Exported so the wording is tested. */
export const CONFIRM_COPY =
  "This program can edit files, run commands and make git commits in your project folder, under its own settings and hooks. LampCode does not sandbox or limit what it does.";
export const AIDER_NOTE = "LampCode starts aider with --no-auto-commits so it does not commit on its own.";
export const STRIX_NOTE =
  "Strix runs a quick headless security scan of the project folder, with your message as the scan instruction. It needs Docker running and its own model settings (STRIX_LLM and LLM_API_KEY). Only scan code and apps you are allowed to test.";
export const SHIM_NOTE =
  "This is a script launcher (.cmd or .bat). The confirmation covers the launcher file only, not the script it starts.";
export const DETECT_COPY = "Detect runs every program it finds on your PATH once with --version. Nothing runs until you press it.";

/**
 * External agent CLIs found on PATH. Pressing Detect runs each found program with `--version`;
 * nothing runs at startup or when this dialog opens. Each program needs a one-time confirmation
 * that is tied to its path, version and file contents.
 */
export function AgentClisDialog({ onClose }: { onClose: () => void }) {
  const { update } = useSettings();
  const [clis, setClis] = useState<AgentCliInfo[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [asking, setAsking] = useState<string | null>(null);
  const [used, setUsed] = useState<string | null>(null);
  const [allow, setAllow] = useState<Record<string, boolean>>({});

  const detect = useCallback(async () => {
    setBusy(true);
    setError(null);
    try {
      setClis(await commands.agentCliDetect());
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  }, []);

  async function confirm(c: AgentCliInfo) {
    if (!c.path || !c.version) return;
    try {
      const envAllow = c.authEnv.filter((v) => allow[`${c.id}:${v}`]);
      await commands.agentCliConfirm(c.id, c.path, c.version, envAllow);
      setAsking(null);
      await detect();
    } catch (e) {
      setError(errorText(e));
    }
  }

  async function forget(c: AgentCliInfo) {
    if (!c.path) return;
    try {
      await commands.agentCliRevoke(c.path);
      await detect();
    } catch (e) {
      setError(errorText(e));
    }
  }

  async function useInChat(c: AgentCliInfo) {
    await update({ lastModel: { providerId: `agent:${c.id}`, modelId: c.id } });
    setUsed(c.id);
  }

  return (
    <div className="fixed inset-0 z-40 flex items-center justify-center bg-black/50 p-4" onMouseDown={onClose}>
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby="agentcli-title"
        onMouseDown={(e) => e.stopPropagation()}
        onKeyDown={(e) => e.key === "Escape" && onClose()}
        className="max-h-full w-full max-w-3xl overflow-y-auto rounded-xl border border-line-strong bg-surface-2 p-5 shadow-2xl"
      >
        <h2 id="agentcli-title" className="text-base font-semibold">
          Agent CLIs
        </h2>
        <p className="mt-1 text-ink-muted">
          Coding agents already installed on this computer can answer your chats. LampCode runs them as a subprocess in their
          one-shot mode. They sign in on their own: LampCode never reads their tokens and never passes them your provider keys.
        </p>
        <p className="mt-1 text-ink-muted">{DETECT_COPY}</p>
        <div className="mt-3">
          <button
            type="button"
            disabled={busy}
            onClick={() => void detect()}
            className="h-8 rounded-md bg-beam px-3 font-medium text-beam-ink disabled:opacity-50"
          >
            {busy ? "Detecting..." : clis ? "Detect again" : "Detect"}
          </button>
        </div>
        {error && (
          <p role="alert" className="mt-3 text-danger">
            {error}
          </p>
        )}
        <ul className="mt-3 divide-y divide-line">
          {(clis ?? []).map((c) => (
            <li key={c.id} className="py-3">
              <div className="flex items-start justify-between gap-3">
                <div className="min-w-0">
                  <p className="font-medium">{c.name}</p>
                  {c.path ? (
                    <p className="truncate text-ink-muted" title={c.path}>
                      {c.path} {c.version ? `(${c.version})` : c.versionError ? `(${c.versionError})` : ""}
                    </p>
                  ) : (
                    <p className="text-ink-faint">Not found on PATH</p>
                  )}
                  {c.unsupported && <p className="text-ink-faint">{c.unsupported}</p>}
                </div>
                <div className="flex shrink-0 gap-2">
                  {c.path && c.version && !c.unsupported && !c.confirmed && (
                    <button
                      type="button"
                      onClick={() => setAsking(c.id)}
                      className="h-8 rounded-md border border-line-strong px-3 hover:bg-surface-3"
                    >
                      Confirm
                    </button>
                  )}
                  {c.confirmed && (
                    <button
                      type="button"
                      onClick={() => void forget(c)}
                      className="h-8 rounded-md px-3 text-ink-muted hover:bg-surface-3"
                    >
                      Forget
                    </button>
                  )}
                  {c.confirmed && (
                    <button
                      type="button"
                      onClick={() => void useInChat(c)}
                      className="h-8 rounded-md border border-line-strong px-3 hover:bg-surface-3"
                    >
                      {used === c.id ? "Selected" : "Use in chat"}
                    </button>
                  )}
                </div>
              </div>
              {asking === c.id && c.path && c.version && (
                <div role="group" aria-label={`Confirm ${c.name}`} className="mt-2 rounded-md border border-line-strong p-3">
                  <p>
                    Allow LampCode to run <span className="font-medium">{c.path}</span> ({c.version}) with your messages as its
                    prompt? {CONFIRM_COPY} You will be asked again if its path, version or file contents change.
                  </p>
                  {c.id === "aider" && <p className="mt-1 text-ink-muted">{AIDER_NOTE}</p>}
                  {c.id === "strix" && <p className="mt-1 text-ink-muted">{STRIX_NOTE}</p>}
                  {/\.(cmd|bat)$/i.test(c.path) && <p className="mt-1 text-ink-muted">{SHIM_NOTE}</p>}
                  {c.authEnv.length > 0 && (
                    <fieldset className="mt-2">
                      <legend className="text-ink-muted">
                        By default LampCode hides its own provider keys from this program. Optionally pass it its own variable:
                      </legend>
                      {c.authEnv.map((v) => (
                        <label key={v} className="mt-1 flex items-center gap-2">
                          <input
                            type="checkbox"
                            checked={!!allow[`${c.id}:${v}`]}
                            onChange={(e) => setAllow((a) => ({ ...a, [`${c.id}:${v}`]: e.target.checked }))}
                          />
                          Pass {v} from my environment
                        </label>
                      ))}
                    </fieldset>
                  )}
                  <div className="mt-2 flex gap-2">
                    <button
                      type="button"
                      onClick={() => void confirm(c)}
                      className="h-8 rounded-md bg-beam px-3 font-medium text-beam-ink"
                    >
                      Allow
                    </button>
                    <button
                      type="button"
                      onClick={() => setAsking(null)}
                      className="h-8 rounded-md px-3 text-ink-muted hover:bg-surface-3"
                    >
                      Cancel
                    </button>
                  </div>
                </div>
              )}
            </li>
          ))}
        </ul>
        <div className="mt-5 flex justify-end">
          <button type="button" onClick={onClose} className="h-8 rounded-md px-3 text-ink-muted hover:bg-surface-3">
            Close
          </button>
        </div>
      </div>
    </div>
  );
}
