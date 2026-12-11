import { createContext, useCallback, useContext, useEffect, useRef, useState, type ReactNode } from "react";
import { commands, type SettingsEdit_Deserialize as SettingsEdit, type Settings_Serialize as Settings, type Theme } from "../ipc/bindings";
import { applyEdit, applyPatch, applyRemoteOptin } from "./edits";

type Ctx = {
  settings: Settings;
  /** Whole-value change of patchable keys (theme, provider order, ...). */
  update: (patch: Partial<Settings>) => Promise<void>;
  /** Change one entry of a per-provider or per-model setting. */
  edit: (e: SettingsEdit) => Promise<void>;
  /** Allow (`host`) or block (`null`) one keyless remote provider. */
  setRemoteOptin: (providerId: string, host: string | null) => Promise<void>;
  /** Re-read settings from the backend. Call after a command that writes settings itself. */
  reload: () => Promise<void>;
};

const SettingsContext = createContext<Ctx | null>(null);

function applyTheme(theme: Theme) {
  const root = document.documentElement;
  const resolved =
    theme === "system"
      ? window.matchMedia?.("(prefers-color-scheme: light)").matches
        ? "light"
        : "dark"
      : theme;
  root.dataset.theme = resolved;
}

/** Loads settings once, then renders children. Saves go straight to the backend. */
export function SettingsProvider({ children }: { children: ReactNode }) {
  const [settings, setSettings] = useState<Settings | null>(null);
  const [error, setError] = useState<string | null>(null);

  const [resetNotice, setResetNotice] = useState(false);

  useEffect(() => {
    commands.settingsGet().then(setSettings, (e: unknown) => setError(String(e)));
    // Told once: the backend clears the flag when it is read.
    commands.settingsResetNotice().then(
      (shown) => setResetNotice(shown === true),
      () => {},
    );
  }, []);

  useEffect(() => {
    if (!settings) return;
    applyTheme(settings.theme);
    if (settings.theme !== "system" || !window.matchMedia) return;
    const mq = window.matchMedia("(prefers-color-scheme: light)");
    const onChange = () => applyTheme("system");
    mq.addEventListener("change", onChange);
    return () => mq.removeEventListener("change", onChange);
  }, [settings]);

  // Latest value, so two quick updates don't overwrite each other.
  const latest = useRef<Settings | null>(null);
  latest.current = settings;

  // Saves run one at a time, and each sends only its own patch: the backend applies it to what
  // is stored now, under its settings lock. This window never sends a whole (possibly stale)
  // copy, so values written by backend commands (a new provider's consent, an agent CLI
  // confirmation) can not be overwritten.
  const queue = useRef<Promise<void>>(Promise.resolve());

  const reload = useCallback(async () => {
    try {
      const fresh = (await commands.settingsGet()) as Settings;
      latest.current = fresh;
      setSettings(fresh);
    } catch (e) {
      setError(String(e));
    }
  }, []);

  // Run one save after the ones before it: show `optimistic` at once, then whatever the backend
  // says is now in force. On failure, re-read what is stored.
  const enqueue = useCallback((optimistic: (s: Settings) => Settings, save: () => Promise<Settings>) => {
    const run = async () => {
      const prev = latest.current;
      if (!prev) return;
      latest.current = optimistic(prev);
      setSettings(latest.current);
      try {
        const next = await save();
        latest.current = next;
        setSettings(next);
      } catch (e) {
        setError(String(e));
        try {
          const fresh = (await commands.settingsGet()) as Settings;
          latest.current = fresh;
          setSettings(fresh);
        } catch {
          latest.current = prev;
          setSettings(prev);
        }
      }
    };
    const p = queue.current.then(run, run);
    queue.current = p.catch(() => {});
    return p;
  }, []);

  const update = useCallback(
    (patch: Partial<Settings>) =>
      enqueue(
        (s) => applyPatch(s, patch),
        async () => (await commands.settingsPatch(JSON.stringify(patch))) as Settings,
      ),
    [enqueue],
  );

  const edit = useCallback(
    (e: SettingsEdit) =>
      enqueue(
        (s) => applyEdit(s, e),
        async () => (await commands.settingsEdit(e)) as Settings,
      ),
    [enqueue],
  );

  const setRemoteOptin = useCallback(
    (providerId: string, host: string | null) =>
      enqueue(
        (s) => applyRemoteOptin(s, providerId, host),
        async () => (await commands.remoteOptinSet(providerId, host)) as Settings,
      ),
    [enqueue],
  );

  if (error && !settings) {
    return (
      <p role="alert" className="p-8 text-danger">
        Couldn't load settings: {error}
      </p>
    );
  }
  if (!settings) return null;
  return (
    <SettingsContext.Provider value={{ settings, update, edit, setRemoteOptin, reload }}>
      {resetNotice && (
        <div role="status" className="fixed bottom-4 left-1/2 z-50 flex max-w-lg -translate-x-1/2 items-start gap-3 rounded-md border border-line-strong bg-surface-2 p-3 text-sm shadow-lg">
          <p>
            Your saved settings could not be read, so LampCode started with default settings. A copy of the unreadable
            settings was kept in the LampCode database.
          </p>
          <button type="button" onClick={() => setResetNotice(false)} className="h-7 shrink-0 rounded-md border border-line-strong px-2 hover:bg-surface-3">
            Dismiss
          </button>
        </div>
      )}
      {children}
    </SettingsContext.Provider>
  );
}

export function useSettings(): Ctx {
  const ctx = useContext(SettingsContext);
  if (!ctx) throw new Error("useSettings must be used inside <SettingsProvider>");
  return ctx;
}
