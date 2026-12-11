import { Fragment, useEffect, useMemo, useRef, useState } from "react";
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

export function Chat({ sessionId, projectId }: { sessionId: string | null; projectId: string | null }) {
  const { sessions, projects, providers, defaultModel, setView, reloadSessions } = useAppData();
  const session = sessions.find((s) => s.id === sessionId);
  const project = projects.find((p) => p.id === (session?.projectId ?? projectId));
  const { messages, streaming, busy, error, ception, approvals, live, send, cancel, answer } = useChat(sessionId);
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
    <div className="flex h-full min-h-0 flex-col">
      <header className="flex h-11 shrink-0 items-center border-b border-line px-5">
        <h1 className="truncate font-medium">{session?.title || (project ? `New chat in ${project.name}` : "New chat")}</h1>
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
                {model ? `Chatting with ${model.modelId}.` : "Pick a model below to start. Free ones are marked FREE."}
              </p>
            </div>
          )}
          {messages
            .filter((m) => m.role !== "tool")
            .map((m) => (
              <Fragment key={m.id}>
                <Message message={m} />
                {m.toolCalls.map((c) => (
                  <ToolBlock key={c.id} call={c} result={results.get(c.id)} live={live[c.id]} />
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
  );
}
