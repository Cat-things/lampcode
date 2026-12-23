import { Fragment, Suspense, lazy, useEffect, useMemo, useRef, useState } from "react";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { commands, type AttachResult, type CustomCommand, type DraftInfo, type Mode, type ModelRef, type StoredMessage_Serialize as StoredMessage } from "../../ipc/bindings";
import { useAppData } from "../../state/AppData";
import { ApprovalCard } from "./ApprovalCard";
import { Composer } from "./Composer";
import { ContextMeter } from "./ContextMeter";
import { MODES, ModeSwitch } from "./ModeSwitch";
import { FindBar } from "./FindBar";
import { Message, MessageActions, StreamingMessage, type MessageAction } from "./Message";
import { ProviderCeptionCard } from "./ProviderCeptionCard";
import { ThinkingLine } from "./ThinkingLine";
import { QueueList } from "./QueueList";
import { ToolBlock } from "./ToolBlock";
import { draftKey, moveDraft, setDraftFiles, setDraftText, useDraftFiles } from "./drafts";
import { enqueue, hold, takeNext, useQueue } from "./queue";
import { INIT_PROMPT, allCommands, expandCustom, isBuiltin, makeToolPrompt, parseSlash } from "./slash";
import { NEW_CHAT, delivering } from "./live";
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

export function Chat({ sessionId, projectId, temporary = false }: { sessionId: string | null; projectId: string | null; temporary?: boolean }) {
  const { sessions, projects, providers, defaultModel, setView, newChat, reloadSessions, keepChat } = useAppData();
  const session = sessions.find((s) => s.id === sessionId);
  const project = projects.find((p) => p.id === (session?.projectId ?? projectId));
  const chat = useChat(sessionId);
  const { messages, streaming, busy, error, ception, approvals, live, workspaceTick, switches, context, compacting, cancel, answer, shownSession } = chat;
  const queue = useQueue(shownSession);
  const key = draftKey(shownSession, projectId, temporary);
  const drafts = useDraftFiles(key);
  // For callbacks that finish later: files go to the chat on screen then.
  const keyNow = useRef(key);
  keyNow.current = key;
  const setDrafts = (next: (d: DraftInfo[]) => DraftInfo[]) => setDraftFiles(keyNow.current, next);
  const [find, setFind] = useState(0);
  const transcript = useRef<HTMLDivElement>(null);
  /** A message to send as soon as its branch is on screen. */
  const resend = useRef<{ sid: string | null; text: string; files: DraftInfo[]; using: ModelRef } | null>(null);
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

  useEffect(() => {
    setNotice(null);
    setFind(0);
  }, [sessionId]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      // The editor has its own search.
      if (e.defaultPrevented || !(e.ctrlKey || e.metaKey) || e.shiftKey || e.altKey || e.key.toLowerCase() !== "f") return;
      e.preventDefault();
      setFind((n) => n + 1);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);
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

  const finding = find > 0;
  useEffect(() => {
    if (!finding) bottom.current?.scrollIntoView?.({ block: "end" });
    // Closing the search must not jump away from what it found.
  }, [messages.length, streaming?.text, approvals.length, notice]);

  const { loaded, setContext } = chat;
  const sid = session?.id;
  useEffect(() => {
    // During a turn the numbers come with its events.
    if (!sid || !model || busy || !loaded) return;
    let alive = true;
    commands.contextInfo(sid, model).then(
      (c) => alive && setContext(sid, c),
      () => {},
    );
    return () => {
      alive = false;
    };
  }, [sid, model, busy, loaded, setContext]);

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

  /** Send a message, then whatever was queued meanwhile. */
  async function deliver(text: string, attachments: DraftInfo[], using: ModelRef) {
    let at = chat.current() ?? NEW_CHAT;
    const moved = (id: string) => {
      delivering.delete(at);
      delivering.add((at = id));
    };
    moved(at);
    try {
      await deliverAll(text, attachments, using, moved);
    } finally {
      delivering.delete(at);
    }
  }

  function sendQueued(sid: string) {
    const next = takeNext(sid);
    if (next && model) void deliver(next.text, next.attachments, model);
  }

  async function deliverAll(text: string, attachments: DraftInfo[], using: ModelRef, moved: (id: string) => void) {
    let next: { text: string; attachments: DraftInfo[] } | null = { text, attachments };
    while (next) {
      const message: { text: string; attachments: DraftInfo[] } = next;
      const { sid, ok, sent } = await chat.send(message.text, message.attachments, using, async (created) => {
        const s = await commands.sessionCreate(projectId, using, temporary);
        moved(s.id);
        moveDraft(draftKey(null, projectId, temporary), s.id);
        created(s.id);
        if (mode !== "ask") await commands.sessionSetMode(s.id, mode);
        setView({ kind: "chat", sessionId: s.id, projectId, temporary });
        return s.id;
      });
      await reloadSessions();
      // Refused before it was saved: the attachments are still there to send again.
      if (!sent && !ok) setDraftFiles(draftKey(sid, projectId, temporary), (d) => [...message.attachments, ...d]);
      if (!sid) return;
      if (!ok) hold(sid, true);
      // The user moved to another chat: its queue waits there.
      next = ok && chat.current() === sid ? takeNext(sid) : null;
      if (ok && !next) hold(sid, true);
    }
  }

  /** Branch the chat here. With `before`, the message itself is edited or sent again there. */
  async function branch(m: StoredMessage, before?: "edit" | "resend") {
    if (!shownSession || (before === "resend" && !model)) return;
    try {
      const b = await commands.sessionBranch(shownSession, m.id, !!before);
      const sid = b.session?.id ?? null;
      const to = project?.id ?? null;
      if (before === "edit") {
        const k = draftKey(sid, to);
        setDraftText(k, b.text);
        setDraftFiles(k, () => b.attachments);
      } else if (before && model) resend.current = { sid, text: b.text, files: b.attachments, using: model };
      await reloadSessions();
      setView({ kind: "chat", sessionId: sid, projectId: to });
    } catch (e) {
      failed(e);
    }
  }
  useEffect(() => {
    const r = resend.current;
    if (!r || !loaded || sessionId !== r.sid) return;
    resend.current = null;
    void deliver(r.text, r.files, r.using);
    // Only when the branch has loaded.
  }, [loaded, sessionId]);

  function actionsFor(m: StoredMessage): MessageAction[] {
    if (!m.content) return [];
    const copy = {
      label: "Copy",
      title: "Copy the message",
      run: () => void navigator.clipboard.writeText(m.content).catch(() => setNotice({ text: "The message could not be copied.", error: true })),
    };
    if (busy || temporary) return [copy];
    const files = project ? " The project's files stay as they are now." : "";
    if (m.role !== "user") return [copy, { label: "Branch", title: `Continue from here in a new chat.${files}`, run: () => void branch(m) }];
    return [
      copy,
      { label: "Edit", title: `Change it and send it in a new branch.${files}`, run: () => void branch(m, "edit") },
      { label: "Try again", title: `Send it again in a new branch, to the model picked below.${files}`, run: () => void branch(m, "resend") },
    ];
  }

  function sendMessage(text: string) {
    if (!model) return false;
    const sid = chat.current();
    // The chat is being created: the text stays in the box for a moment longer.
    if (!sid && delivering.has(NEW_CHAT)) return false;
    const files = drafts;
    setDrafts(() => []);
    setNotice(null);
    if (sid && (busy || delivering.has(sid))) enqueue(sid, text, files);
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
    const own = isBuiltin(slash, cmd.name) ? undefined : custom.find((c) => c.name === cmd.name);
    if (!slash.some((c) => c.name === cmd.name)) {
      setNotice({ text: `There is no /${cmd.name} command. Type /help for the list.`, error: true });
      return false;
    }
    if (own) return sendMessage(expandCustom(own.body, cmd.args));
    const prompt = slash.find((c) => c.name === cmd.name)?.prompt;
    if (prompt) {
      if (!project) {
        setNotice({ text: `/${cmd.name} works on a project's changes. Open one first.`, error: true });
        return true;
      }
      return sendMessage(expandCustom(prompt, cmd.args));
    }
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

  const empty = loaded && messages.length === 0 && !streaming && !busy;
  const asked = useMemo(() => messages.filter((m) => m.role === "user" && m.content).map((m) => m.content).reverse(), [messages]);
  const listPaths = useMemo(() => (project ? () => commands.projectPaths(project.id) : undefined), [project?.id]);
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
        {empty && !shownSession && (
          <button
            type="button"
            aria-pressed={temporary}
            title="A temporary chat is deleted when you leave it"
            onClick={() => setView({ kind: "chat", sessionId: null, projectId, temporary: !temporary })}
            className="h-8 shrink-0 rounded-md px-2 text-sm text-ink-muted hover:bg-surface-2 hover:text-ink aria-pressed:bg-surface-3 aria-pressed:text-ink"
          >
            Temporary
          </button>
        )}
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
      {temporary && (
        <div role="status" className="flex shrink-0 flex-wrap items-center gap-3 border-b border-line bg-surface-1 px-5 py-1.5 text-sm">
          <span className="min-w-0 flex-1 basis-64">
            Temporary chat: it is deleted when you open another chat or close LampCode.
            {project && " Changes to the project's files stay."}
          </span>
          {shownSession && (
            <button type="button" onClick={() => void keepChat().catch(failed)} className="h-8 rounded-md border border-line-strong px-3">
              Keep this chat
            </button>
          )}
        </div>
      )}
      {finding && <FindBar root={transcript} content={messages} focus={find} onClose={() => setFind(0)} />}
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
        <div ref={transcript} className="mx-auto flex max-w-3xl flex-col gap-5 px-5 py-6">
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
                {m.role !== "tool" && (m.content || m.reasoning || m.error || m.attachments.length > 0 || m.toolCalls.length === 0) && (
                  <div className="group flex flex-col">
                    <Message message={m} sessionId={shownSession} />
                    <MessageActions actions={actionsFor(m)} end={m.role === "user"} />
                  </div>
                )}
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
          draftKey={key}
          history={asked}
          listPaths={listPaths}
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
