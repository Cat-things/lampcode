import { createContext, useCallback, useContext, useEffect, useRef, useState, type ReactNode } from "react";
import { commands, type Settings_Serialize as Settings, type Theme } from "../ipc/bindings";

type Ctx = {
  settings: Settings;
  update: (patch: Partial<Settings>) => Promise<void>;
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

  useEffect(() => {
    commands.settingsGet().then(setSettings, (e: unknown) => setError(String(e)));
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

  const update = useCallback((patch: Partial<Settings>) => {
    const run = async () => {
      const prev = latest.current;
      if (!prev) return;
      latest.current = { ...prev, ...patch };
      setSettings(latest.current);
      try {
        const next = (await commands.settingsPatch(JSON.stringify(patch))) as Settings;
        // Keep what later queued edits already showed; take everything else from the backend.
        latest.current = next;
        setSettings(next);
      } catch (e) {
        // Roll back only this patch's keys, keeping later changes.
        const rolled = { ...latest.current, ...Object.fromEntries(Object.keys(patch).map((k) => [k, prev[k as keyof Settings]])) } as Settings;
        latest.current = rolled;
        setSettings(rolled);
        setError(String(e));
      }
    };
    const p = queue.current.then(run, run);
    queue.current = p.catch(() => {});
    return p;
  }, []);

  if (error && !settings) {
    return (
      <p role="alert" className="p-8 text-danger">
        Couldn't load settings: {error}
      </p>
    );
  }
  if (!settings) return null;
  return <SettingsContext.Provider value={{ settings, update, reload }}>{children}</SettingsContext.Provider>;
}

export function useSettings(): Ctx {
  const ctx = useContext(SettingsContext);
  if (!ctx) throw new Error("useSettings must be used inside <SettingsProvider>");
  return ctx;
}
