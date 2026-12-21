import { Fragment, Suspense, lazy, useEffect, useMemo, useRef, useState } from "react";
import { commands, type Mode, type ModelRef } from "../../ipc/bindings";
import { useAppData } from "../../state/AppData";
import { ApprovalCard } from "./ApprovalCard";
import { Composer } from "./Composer";
import { ModeSwitch } from "./ModeSwitch";
import { Message, StreamingMessage } from "./Message";
import { ProviderCeptionCard } from "./ProviderCeptionCard";
import { ThinkingLine } from "./ThinkingLine";
import { ToolBlock } from "./ToolBlock";
import { useChat } from "./useChat";
import { costText } from "./costText";
import { errorText } from "../../lib/format";
import { isChain } from "../models/chains";

// CodeMirror and xterm load with the panel, not with the app.
const Panel = lazy(() => import("../workspace/Panel").then((m) => ({ default: m.Panel })));

const PANEL_OPEN = "lampcode.panel.open";
const PANEL_WIDTH = "lampcode.panel.width";
const MIN_W = 320;
const MAX_W = 900;

function stored(key: string, fallback: string): string {
  try {
    return localStorage.getItem(key) ?? fallback;
  } catch {
    return fallback;
  }
}
function store(key: string, value: string) {
  try {
    localStorage.setItem(key, value);
  } catch {
    // Private mode or storage full: the panel just won't remember.
  }
}

export function Chat({ sessionId, projectId }: { sessionId: string | null; projectId: string | null }) {
  const { sessions, projects, providers, defaultModel, setView, reloadSessions } = useAppData();
  const session = sessions.find((s) => s.id === sessionId);
  const project = projects.find((p) => p.id === (session?.projectId ?? projectId));
  const { messages, streaming, busy, error, ception, approvals, live, workspaceTick, switches, send, cancel, answer, shownSession } = useChat(sessionId);
  const [panelOpen, setPanelOpen] = useState(() => stored(PANEL_OPEN, "1") === "1");
  const [panelW, setPanelW] = useState(() => Math.min(MAX_W, Math.max(MIN_W, Number(stored(PANEL_WIDTH, "440")) || 440)));
  const [notice, setNotice] = useState<{ text: string; error: boolean } | null>(null);
  const showPanel = !!project && panelOpen;

  function togglePanel(open = !panelOpen) {
    setPanelOpen(open);
    store(PANEL_OPEN, open ? "1" : "0");
  }
  function resize(w: number) {
    const next = Math.min(MAX_W, Math.max(MIN_W, Math.round(w)));
    setPanelW(next);
    store(PANEL_WIDTH, String(next));
  }
  function startDrag(e: React.PointerEvent) {
    e.preventDefault();
    const startX = e.clientX;
    const startW = panelW;
    const move = (ev: PointerEvent) => resize(startW + (startX - ev.clientX));
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  }

  useEffect(() => {
    if (!project) return;
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && !e.shiftKey && e.key.toLowerCase() === "j") {
        e.preventDefault();
        setPanelOpen((o) => {
          store(PANEL_OPEN, o ? "0" : "1");
          return !o;
        });
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [project]);

  useEffect(() => setNotice(null), [sessionId]);
  const [model, setModel] = useState<ModelRef | null>(session?.model ?? defaultModel);
  const [mode, setMode] = useState<Mode>(session?.mode ?? "ask");

  useEffect(() => {
    setMode(session?.mode ?? "ask");
  }, [session?.id, session?.mode]);

  async function onMode(m: Mode) {
    setMode(m);
    if (session) {
      await commands.sessionSetMode(session.id, m);
      await reloadSessions();
    }
  }

  const results = useMemo(() => new Map(messages.filter((m) => m.role === "tool" && m.toolCallId).map((m) => [m.toolCallId as string, m])), [messages]);
  const bottom = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (session?.model) setModel(session.model);
  }, [session?.model]);

  useEffect(() => {
    bottom.current?.scrollIntoView?.({ block: "end" });
  }, [messages.length, streaming?.text, approvals.length]);

  const modelProvider = providers.find((p) => p.id === model?.providerId);
  const modelUnavailable = model && modelProvider && (!modelProvider.configured || modelProvider.disabled);

  async function onSend(text: string) {
    if (text.trim() === "/undo") {
      if (!session || !project) {
        setNotice({ text: "/undo reverts the agent's file changes in a project chat. There's nothing to undo here.", error: true });
        return;
      }
      try {
        const r = await commands.checkpointUndo(session.id);
        const n = r.restored.length;
        let t = `Undid the last turn's changes: put back ${n} file${n === 1 ? "" : "s"} (${r.restored.join(", ")}).`;
        if (r.changedSince.length) t += ` Overwrote later edits to ${r.changedSince.join(", ")}.`;
        setNotice({ text: t, error: false });
      } catch (e) {
        setNotice({ text: errorText(e), error: true });
      }
      return;
    }
    if (text.trim() === "/cost") {
      try {
        const cost = await commands.costSummary(session?.id ?? null);
        setNotice({ text: costText(cost, (id) => providers.find((p) => p.id === id)?.name ?? id), error: false });
      } catch (e) {
        setNotice({ text: errorText(e), error: true });
      }
      return;
    }
    setNotice(null);
    if (!model) return;
    await send(text, model, async () => {
      const s = await commands.sessionCreate(projectId, model);
      if (mode !== "ask") await commands.sessionSetMode(s.id, mode);
      setView({ kind: "chat", sessionId: s.id, projectId });
      return s.id;
    });
    await reloadSessions();
  }

  const empty = messages.length === 0 && !streaming && !busy;
  return (
    <div className="flex h-full min-h-0">
    <div className="flex min-w-0 flex-1 flex-col">
      <header className="flex h-11 shrink-0 items-center gap-2 border-b border-line px-5">
        <h1 className="min-w-0 flex-1 truncate font-medium">{session?.title || (project ? `New chat in ${project.name}` : "New chat")}</h1>
        {project && (
          <button
            type="button"
            aria-pressed={panelOpen}
            title="Workspace (Ctrl+J)"
            onClick={() => togglePanel()}
            className="h-8 shrink-0 rounded-md px-2 text-sm text-ink-muted hover:bg-surface-2 hover:text-ink aria-pressed:text-ink"
          >
            Workspace
          </button>
        )}
      </header>
      {project && mode === "yolo" && (
        <p role="status" className="shrink-0 bg-danger px-5 py-1.5 text-sm font-medium text-night">
          Yolo mode is on: edits and commands run without asking. Secret files still ask.
        </p>
      )}
      <div className="min-h-0 flex-1 overflow-y-auto">
        <div className="mx-auto flex max-w-3xl flex-col gap-5 px-5 py-6">
          {empty && (
            <div className="mt-[18vh] text-center">
              <p className="text-2xl font-semibold">What are we building?</p>
              <p className="mt-2 text-ink-muted">
                {model ? `Chatting with ${isChain(model) ? `the chain ${model.modelId}` : model.modelId}.` : "Pick a model below to start. Free ones are marked FREE."}
              </p>
            </div>
          )}
          {messages.map((m) => (
              <Fragment key={m.id}>
                {m.role !== "tool" && <Message message={m} />}
                {m.toolCalls.map((c) => (
                  <ToolBlock key={c.id} call={c} result={results.get(c.id)} live={live[c.id]} sessionId={shownSession} canSave={!!project} />
                ))}
                {switches
                  .filter((s) => s.after === m.id)
                  .map((s, i) => (
                    <p key={i} role="status" className="text-xs text-ink-faint">
                      {s.text}
                    </p>
                  ))}
              </Fragment>
            ))}
          {approvals.map((r) => (
            <ApprovalCard key={r.id} req={r} onAnswer={(a) => answer(r.id, a)} />
          ))}
          {busy && approvals.length === 0 && Object.keys(live).length === 0 && !streaming?.text && !streaming?.reasoning && (
            <ThinkingLine subject={project?.name ?? "your question"} />
          )}
          {streaming && (streaming.text || streaming.reasoning) && (
            <StreamingMessage text={streaming.text} reasoning={streaming.reasoning} model={streaming.model} usage={streaming.usage} />
          )}
          {ception && <ProviderCeptionCard kind={ception.kind} hops={ception.hops} />}
          {notice && (
            <p
              role={notice.error ? "alert" : "status"}
              className={`rounded-md border px-3 py-2 whitespace-pre-line ${notice.error ? "border-danger/40 text-danger" : "border-line-strong text-ink-muted"}`}
            >
              {notice.text}
            </p>
          )}
          {error && !messages.some((m) => m.error === error) && (
            <p role="alert" className="rounded-md border border-danger/40 px-3 py-2 text-danger">
              {error}
            </p>
          )}
          <div ref={bottom} />
        </div>
      </div>
      <div className="mx-auto w-full max-w-3xl shrink-0 px-5 pb-5">
        {modelUnavailable && (
          <p className="mb-2 text-ink-muted">
            {modelProvider?.name} isn't set up right now. Pick another model or fix it on the Providers page.
          </p>
        )}
        <Composer
          model={model}
          onModel={setModel}
          busy={busy}
          onSend={onSend}
          onCancel={cancel}
          extra={project && !model?.providerId.startsWith("agent:") ? <ModeSwitch mode={mode} onChange={(m) => void onMode(m)} /> : null}
        />
      </div>
    </div>
    {showPanel && (
      <>
        <div
          role="separator"
          aria-orientation="vertical"
          aria-label="Resize the workspace"
          aria-valuemin={MIN_W}
          aria-valuemax={MAX_W}
          aria-valuenow={panelW}
          tabIndex={0}
          onPointerDown={startDrag}
          onKeyDown={(e) => {
            if (e.key === "ArrowLeft") resize(panelW + 24);
            else if (e.key === "ArrowRight") resize(panelW - 24);
          }}
          className="w-1 shrink-0 cursor-col-resize bg-line hover:bg-beam/60 focus-visible:bg-beam"
        />
        <div className="min-h-0 shrink-0" style={{ width: panelW }}>
          <Suspense fallback={<div className="h-full bg-surface-1" />}>
            <Panel sessionId={session?.id ?? null} tick={workspaceTick} busy={busy} onClose={() => togglePanel(false)} />
          </Suspense>
        </div>
      </>
    )}
    </div>
  );
}
