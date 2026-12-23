import { createContext, useCallback, useContext, useEffect, useRef, useState, type ReactNode } from "react";
import {
  commands,
  type KeyFile,
  type ModelRef,
  type Project,
  type ProviderView_Serialize as ProviderView,
  type ProvidersState_Serialize as ProvidersState,
  type SessionSummary_Serialize as SessionSummary,
} from "../ipc/bindings";
import { draftKey, dropDraft } from "../features/chat/drafts";
import { errorText } from "../lib/format";

export type View =
  | { kind: "chat"; sessionId: string | null; projectId: string | null; temporary?: boolean }
  | { kind: "sessions" }
  | { kind: "providers"; providerId?: string }
  | { kind: "extensions" }
  | { kind: "tools" }
  | { kind: "usage" }
  | { kind: "vault" }
  | { kind: "settings" };

type Ctx = {
  providers: ProviderView[];
  providerWarnings: string[];
  keyFile: KeyFile;
  sessions: SessionSummary[];
  projects: Project[];
  error: string | null;
  view: View;
  /** Opening another chat deletes the temporary one. Other pages leave it alone. */
  setView: (v: View) => void;
  reloadProviders: () => Promise<void>;
  reloadSessions: () => Promise<void>;
  newChat: (projectId?: string | null, temporary?: boolean) => void;
  /** Back to the temporary chat if there is one, else a new chat. */
  home: () => void;
  /** Turn the open temporary chat into an ordinary one. */
  keepChat: () => Promise<void>;
  /** Default model for new chats: last used, else nothing. */
  defaultModel: ModelRef | null;
};

const AppDataContext = createContext<Ctx | null>(null);

export function AppDataProvider({ children, lastModel }: { children: ReactNode; lastModel: ModelRef | null }) {
  const [providers, setProviders] = useState<ProvidersState>({ providers: [], warnings: [], keyFile: "ready" });
  const [sessions, setSessions] = useState<SessionSummary[]>([]);
  const [projects, setProjects] = useState<Project[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [view, show] = useState<View>({ kind: "chat", sessionId: null, projectId: null });
  const temp = useRef<Extract<View, { kind: "chat" }> | null>(null);

  const reloadProviders = useCallback(async () => {
    try {
      setProviders(await commands.providersList());
    } catch (e) {
      setError(errorText(e));
    }
  }, []);

  const reloadSessions = useCallback(async () => {
    try {
      const [s, p] = await Promise.all([commands.sessionsList(), commands.projectsList()]);
      setSessions(s);
      setProjects(p);
    } catch (e) {
      setError(errorText(e));
    }
  }, []);

  useEffect(() => {
    void reloadProviders();
    void reloadSessions();
  }, [reloadProviders, reloadSessions]);

  const setView = useCallback(
    (v: View) => {
      if (v.kind === "chat") {
        const old = temp.current;
        const next = v.temporary ? v : null;
        temp.current = next;
        // The chat that was just started gets its id this way: that isn't leaving it.
        if (old && old.sessionId !== v.sessionId) {
          dropDraft(draftKey(old.sessionId, old.projectId, true));
          // If this fails, the chat goes when the app closes.
          if (old.sessionId) commands.sessionDelete(old.sessionId).then(reloadSessions, () => {});
        }
      }
      show(v);
    },
    [reloadSessions],
  );

  const newChat = useCallback(
    (projectId: string | null = null, temporary = false) => setView({ kind: "chat", sessionId: null, projectId, temporary }),
    [setView],
  );
  const home = useCallback(() => setView(temp.current ?? { kind: "chat", sessionId: null, projectId: null }), [setView]);
  const keepChat = useCallback(async () => {
    const t = temp.current;
    if (!t?.sessionId) return;
    await commands.sessionKeep(t.sessionId);
    if (temp.current?.sessionId === t.sessionId) {
      temp.current = null;
      show((v) => (v.kind === "chat" && v.sessionId === t.sessionId ? { ...v, temporary: false } : v));
    }
    await reloadSessions();
  }, [reloadSessions]);

  return (
    <AppDataContext.Provider
      value={{
        providers: providers.providers,
        providerWarnings: providers.warnings,
        keyFile: providers.keyFile,
        sessions,
        projects,
        error,
        view,
        setView,
        reloadProviders,
        reloadSessions,
        newChat,
        home,
        keepChat,
        defaultModel: lastModel,
      }}
    >
      {children}
    </AppDataContext.Provider>
  );
}

export function useAppData(): Ctx {
  const ctx = useContext(AppDataContext);
  if (!ctx) throw new Error("useAppData must be used inside <AppDataProvider>");
  return ctx;
}

/** Providers in the user's rail order: saved order first, then the rest by name. */
export function orderProviders(list: ProviderView[], order: string[]): ProviderView[] {
  const pos = new Map(order.map((id, i) => [id, i]));
  return [...list].sort((a, b) => {
    const pa = pos.get(a.id) ?? Number.MAX_SAFE_INTEGER;
    const pb = pos.get(b.id) ?? Number.MAX_SAFE_INTEGER;
    return pa !== pb ? pa - pb : a.name.localeCompare(b.name);
  });
}
