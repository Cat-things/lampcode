import { Fragment, Suspense, lazy, useEffect, useMemo, useRef, useState } from "react";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { commands, type AttachResult, type CustomCommand, type DraftInfo, type Mode, type ModelRef } from "../../ipc/bindings";
import { useAppData } from "../../state/AppData";
import { ApprovalCard } from "./ApprovalCard";
import { Composer } from "./Composer";
import { ContextMeter } from "./ContextMeter";
import { MODES, ModeSwitch } from "./ModeSwitch";
import { Message, StreamingMessage } from "./Message";
import { ProviderCeptionCard } from "./ProviderCeptionCard";
import { ThinkingLine } from "./ThinkingLine";
import { QueueList } from "./QueueList";
import { ToolBlock } from "./ToolBlock";
import { enqueue, hold, takeNext, useQueue } from "./queue";
import { INIT_PROMPT, allCommands, expandCustom, makeToolPrompt, parseSlash } from "./slash";
import { useChat } from "./useChat";
import { costText } from "./costText";
import { ErrorBoundary } from "../../lib/ErrorBoundary";
import { errorText } from "../../lib/format";
import { chainRef, isChain } from "../models/chains";
import { SHORTCUTS } from "../palette/CommandPalette";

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
  const { sessions, projects, providers, defaultModel, setView, newChat, reloadSessions } = useAppData();
  const session = sessions.find((s) => s.id === sessionId);
  const project = projects.find((p) => p.id === (session?.projectId ?? projectId));
  const chat = useChat(sessionId);
  const { messages, streaming, busy, error, ception, approvals, live, workspaceTick, switches, context, compacting, cancel, answer, shownSession } = chat;
  const queue = useQueue(shownSession);
  const [drafts, setDrafts] = useState<DraftInfo[]>([]);
  const [dropping, setDropping] = useState(false);
  const [custom, setCustom] = useState<CustomCommand[]>([]);
  const [pickModel, setPickModel] = useState(0);
  const slash = useMemo(() => allCommands(custom), [custom]);
  const [panelOpen, setPanelOpen] = useState(() => stored(PANEL_OPEN, "1") === "1");
  const [panelW, setPanelW] = useState(() => Math.min(MAX_W, Math.max(MIN_W, Number(stored(PANEL_WIDTH, "440")) || 440)));
  const [notice, setNotice] = useState<{ text: string; error: boolean } | null>(null);
  const showPanel = !!project && panelOpen;

  // Tools that came with the project, or changed since the user approved them.
  const [waiting, setWaiting] = useState(0);
  const projectPath = project?.path;
  useEffect(() => {
    setWaiting(0);
    if (!projectPath) return;
    let alive = true;
    commands.customToolsWaiting(projectPath).then(
      (n) => alive && setWaiting(n),
      () => {},
    );
    return () => {
      alive = false;
    };
  }, [projectPath]);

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
  }, [messages.length, streaming?.text, approvals.length, notice]);

  const { setContext } = chat;
  const sid = session?.id;
  useEffect(() => {
    // During a turn the numbers come with its events.
    if (!sid || !model || busy) return;
    let alive = true;
    commands.contextInfo(sid, model).then(
      (c) => alive && setContext(c),
      () => {},
    );
    return () => {
      alive = false;
    };
  }, [sid, model, busy, setContext]);

  useEffect(() => {
    let alive = true;
    commands.customCommands(project?.id ?? null).then(
      (c) => alive && setCustom(c ?? []),
      () => {},
    );
    return () => {
      alive = false;
    };
    // A turn may have written a new command.
  }, [project?.id, busy]);

  function attached(r: AttachResult) {
    setDrafts((d) => [...d, ...r.added]);
    if (r.problems.length) setNotice({ text: r.problems.join("\n"), error: true });
  }
  const failed = (e: unknown) => setNotice({ text: errorText(e), error: true });

  useEffect(() => {
    let stop: (() => void) | undefined;
    let alive = true;
    // Outside the app window (tests, the preview page) there is no webview to listen to.
    void (async () => {
      const un = await getCurrentWebview().onDragDropEvent(({ payload }) => {
        setDropping(payload.type === "enter" || payload.type === "over");
        if (payload.type === "drop") commands.attachDropped().then(attached, failed);
      });
      if (alive) stop = un;
      else un();
    })().catch(() => {});
    return () => {
      alive = false;
      stop?.();
    };
  }, []);

  const modelProvider = providers.find((p) => p.id === model?.providerId);
  const modelUnavailable = model && modelProvider && (!modelProvider.configured || modelProvider.disabled);

  /** Set from the first message to the end of the queue, also between two turns. */
  const delivering = useRef(false);

  /** Send a message, then whatever was queued meanwhile. */
  async function deliver(text: string, attachments: DraftInfo[], using: ModelRef) {
    delivering.current = true;
    try {
      await deliverAll(text, attachments, using);
    } finally {
      delivering.current = false;
    }
  }

  function sendQueued(sid: string) {
    const next = takeNext(sid);
    if (next && model) void deliver(next.text, next.attachments, model);
  }

  async function deliverAll(text: string, attachments: DraftInfo[], using: ModelRef) {
    let next: { text: string; attachments: DraftInfo[] } | null = { text, attachments };
    while (next) {
      const message: { text: string; attachments: DraftInfo[] } = next;
      const { sid, ok, sent } = await chat.send(message.text, message.attachments, using, async () => {
        const s = await commands.sessionCreate(projectId, using);
        if (mode !== "ask") await commands.sessionSetMode(s.id, mode);
        setView({ kind: "chat", sessionId: s.id, projectId });
        return s.id;
      });
      await reloadSessions();
      // Refused before it was saved: the attachments are still there to send again.
      if (!sent && !ok) setDrafts((d) => [...message.attachments, ...d]);
      if (!sid) return;
      if (!ok) hold(sid, true);
      // The user moved to another chat: its queue waits there.
      next = ok && chat.current() === sid ? takeNext(sid) : null;
      if (ok && !next) hold(sid, true);
    }
  }

  function sendMessage(text: string) {
    if (!model) return false;
    const files = drafts;
    setDrafts([]);
    setNotice(null);
    const sid = chat.current();
    if ((busy || delivering.current) && sid) enqueue(sid, text, files);
    else void deliver(text, files, model);
    return true;
  }

  async function onSteer(text: string) {
    const sid = chat.current();
    // Attachments and plain chats can't be steered; the message waits for its turn instead.
    if (sid && !drafts.length && (await commands.chatSteer(sid, text).catch(() => false))) return;
    sendMessage(text);
  }

  function onSend(text: string): boolean {
    const cmd = parseSlash(text);
    if (!cmd) return sendMessage(text);
    const own = slash.some((c) => c.name === cmd.name) ? custom.find((c) => c.name === cmd.name) : undefined;
    if (!slash.some((c) => c.name === cmd.name)) {
      setNotice({ text: `There is no /${cmd.name} command. Type /help for the list.`, error: true });
      return false;
    }
    if (own) return sendMessage(expandCustom(own.body, cmd.args));
    if (cmd.name === "init") {
      if (!project) {
        setNotice({ text: "/init writes AGENTS.md into a project folder. Open one first.", error: true });
        return true;
      }
      return sendMessage(INIT_PROMPT);
    }
    if (cmd.name === "maketool") {
      if (!project || !cmd.args) {
        setNotice({ text: project ? "Say what the tool should do, like /maketool count the TODO comments." : "/maketool works in a project chat. Open a project first.", error: true });
        return false;
      }
      return sendMessage(makeToolPrompt(cmd.args));
    }
    runCommand(cmd.name, cmd.args).then(
      (n) => setNotice(typeof n === "string" ? { text: n, error: false } : n),
      failed,
    );
    return true;
  }

  /** What to show the user, if anything. */
  async function runCommand(name: string, args: string): Promise<string | { text: string; error: true } | null> {
    const fail = (text: string) => ({ text, error: true as const });
    switch (name) {
      case "new":
        newChat(project?.id ?? null);
        return null;
      case "undo": {
        if (!session || !project) return fail("/undo reverts the agent's file changes in a project chat. There's nothing to undo here.");
        const r = await commands.checkpointUndo(session.id);
        const n = r.restored.length;
        let t = `Undid the last turn's changes: put back ${n} file${n === 1 ? "" : "s"} (${r.restored.join(", ")}).`;
        if (r.changedSince.length) t += ` Overwrote later edits to ${r.changedSince.join(", ")}.`;
        return t;
      }
      case "cost": {
        const cost = await commands.costSummary(session?.id ?? null);
        return costText(cost, (id) => providers.find((p) => p.id === id)?.name ?? id);
      }
      case "compact":
        if (busy) return fail("Wait for the reply to finish (or stop it) first.");
        if (!session || !model) return fail("There is nothing to summarise yet.");
        try {
          return (await chat.compact(model))
            ? "Older messages are summarised. The full chat stays here."
            : "This chat is still short, so there is nothing to summarise.";
        } finally {
          sendQueued(session.id);
        }
      case "model":
        setPickModel((n) => n + 1);
        return null;
      case "chain": {
        const chains = (await commands.chainsList()).filter((c) => c.steps.length > 0);
        const names = chains.map((c) => c.name).join(", ");
        if (!args) return chains.length ? `Chains: ${names}. Use one with /chain and its name.` : "You have no chains yet. Make one in the model picker.";
        const found = chains.find((c) => c.name.toLowerCase() === args.toLowerCase());
        if (!found) return fail(`There is no chain called ${args}.${names ? ` You have: ${names}.` : ""}`);
        setModel(chainRef(found));
        return `Using the chain ${found.name}.`;
      }
      case "mode": {
        if (!project) return fail("Permission modes apply to project chats.");
        const wanted = args.toLowerCase().replace(/[\s-]+/g, "");
        if (wanted === "yolo") return fail("Turn on Yolo in the mode list below: it asks you to confirm first.");
        const found = wanted ? MODES.find((m) => m.value.toLowerCase().startsWith(wanted)) : undefined;
        if (!found) return fail(`The mode is ${MODES.find((m) => m.value === mode)?.label}. Use /mode with ask, accept, plan or auto.`);
        await onMode(found.value);
        return `Mode: ${found.label}. ${found.hint}.`;
      }
      case "remember": {
        const path = await commands.memoryAdd(project?.id ?? null, args);
        return `Saved to ${path}. It applies from your next message.`;
      }
      case "tools": {
        const [tools, custom] = await Promise.all([commands.toolsList(), commands.customTools()]);
        const own = custom.tools.filter((t) => t.state.kind === "approved" && t.enabled && (!t.at.root || t.project === project?.name));
        const first = (d: string) => d.split(/(?<=\.)\s/)[0];
        const lines = (l: { name: string; description: string }[]) => l.map((t) => `${t.name}: ${first(t.description)}`).join("\n");
        const made = own.length ? `\n\nCustom tools:\n${lines(own.map((t) => ({ name: t.at.name, description: t.description })))}` : "";
        return `The agent can use these in project chats:\n${lines(tools)}${made}\n\nManage custom tools on the Tools page.`;
      }
      case "export": {
        if (!session) return fail("This chat is empty.");
        const path = await commands.sessionExport(session.id);
        return path ? `Saved to ${path}.` : null;
      }
      default:
        return [
          ...slash.map((c) => `/${c.name}${c.args ? ` ${c.args}` : ""}: ${c.description}`),
          "",
          ...SHORTCUTS.map((k) => `${k.keys}: ${k.what}`),
        ].join("\n");
    }
  }

  const empty = messages.length === 0 && !streaming && !busy;
  return (
    <div className="flex h-full min-h-0">
    <div className="relative flex min-w-0 flex-1 flex-col">
      {dropping && (
        <div aria-hidden="true" className="pointer-events-none absolute inset-2 z-30 flex items-center justify-center rounded-xl border-2 border-dashed border-beam bg-surface-1/90">
          Drop to attach
        </div>
      )}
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
      {waiting > 0 && (
        <div role="status" className="flex shrink-0 flex-wrap items-center gap-3 border-b border-line bg-surface-1 px-5 py-1.5 text-sm">
          <span className="min-w-0 flex-1 basis-64">
            This project ships {waiting} custom {waiting === 1 ? "tool" : "tools"} you haven't approved. The agent can't use{" "}
            {waiting === 1 ? "it" : "them"} until you do.
          </span>
          <button type="button" onClick={() => setView({ kind: "tools" })} className="h-8 rounded-md border border-line-strong px-3">
            Review {waiting === 1 ? "it" : "them"}
          </button>
          <button type="button" onClick={() => setWaiting(0)} className="h-8 rounded-md px-2 text-ink-muted hover:text-ink">
            Not now
          </button>
        </div>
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
                {context?.keptFrom === m.id && (
                  <details className="border-t border-line pt-2 text-xs text-ink-faint">
                    <summary className="cursor-pointer select-none">The model sees a summary of everything above</summary>
                    <p className="mt-1 text-[13px] whitespace-pre-wrap text-ink-muted">{context.summary}</p>
                  </details>
                )}
                {m.role !== "tool" && <Message message={m} sessionId={shownSession} />}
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
          {compacting && (
            <p role="status" className="text-ink-muted">
              Summarising older messages...
            </p>
          )}
          {busy && !compacting && approvals.length === 0 && Object.keys(live).length === 0 && !streaming?.text && !streaming?.reasoning && (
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
        {shownSession && (
          <QueueList
            sessionId={shownSession}
            queue={queue}
            busy={busy}
            onSendNow={() => sendQueued(shownSession)}
          />
        )}
        <Composer
          meter={<ContextMeter info={context} />}
          commands={slash}
          attachments={drafts}
          onAttach={() => commands.attachPick().then(attached, failed)}
          onPasteImage={async (f) => {
            try {
              const d = await commands.attachImage([...new Uint8Array(await f.arrayBuffer())]);
              setDrafts((l) => [...l, d]);
            } catch (e) {
              failed(e);
            }
          }}
          onRemoveAttachment={(id) => {
            setDrafts((l) => l.filter((d) => d.id !== id));
            void commands.attachRemove(id);
          }}
          pickModel={pickModel}
          onSteer={(t) => void onSteer(t)}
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
          <ErrorBoundary what="The workspace">
          <Suspense fallback={<div className="h-full bg-surface-1" />}>
            <Panel sessionId={session?.id ?? null} tick={workspaceTick} busy={busy} onClose={() => togglePanel(false)} />
          </Suspense>
          </ErrorBoundary>
        </div>
      </>
    )}
    </div>
  );
}
