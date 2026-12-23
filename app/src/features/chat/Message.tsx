import type { ModelRef, StoredMessage_Serialize as StoredMessage, Usage_Serialize as Usage } from "../../ipc/bindings";
import { formatCost, formatTokens } from "../../lib/format";
import { Markdown } from "./Markdown";
import { AttachedImage } from "./MediaView";

export function TurnFooter({ model, usage, cost }: { model: ModelRef | null; usage: Usage | null; cost?: number | null }) {
  if (!model && !usage) return null;
  return (
    <p className="mt-2 text-xs text-ink-faint">
      {model && <span>{model.modelId}</span>}
      {usage && (
        <>
          {" · "}
          {formatTokens(usage.input)} in / {formatTokens(usage.output)} out
          {usage.cached > 0 && ` (${formatTokens(usage.cached)} cached)`}
        </>
      )}
      {usage && ` · ${formatCost(cost ?? usage.cost)}`}
    </p>
  );
}

function Reasoning({ text, live }: { text: string; live?: boolean }) {
  if (!text) return null;
  return (
    <details className="mb-2 rounded-lg border border-line bg-surface-1 px-3 py-1.5 text-ink-muted" open={live}>
      <summary className="cursor-pointer text-xs select-none">Reasoning</summary>
      <div className="mt-1 text-[13px] whitespace-pre-wrap">{text}</div>
    </details>
  );
}

/** The backend takes keys out of a message before it is saved and sent. */
const REMOVED = /\[REDACTED:[\w-]+\]/;
const hadKey = (m: StoredMessage) => REMOVED.test(m.content) || m.attachments.some((a) => a.kind === "text" && REMOVED.test(a.text));

export type MessageAction = { label: string; title: string; run: () => void };

/** Shown in the gap under a message while it is hovered or focused. */
export function MessageActions({ actions, end }: { actions: MessageAction[]; end: boolean }) {
  return (
    <div className={`-mb-5 flex h-5 gap-3 text-xs opacity-0 transition-opacity group-hover:opacity-100 focus-within:opacity-100 ${end ? "justify-end pr-2" : ""}`}>
      {actions.map((a) => (
        <button key={a.label} type="button" title={a.title} onClick={a.run} className="text-ink-faint hover:text-ink focus-visible:text-ink">
          {a.label}
        </button>
      ))}
    </div>
  );
}

export function Message({ message: m, sessionId }: { message: StoredMessage; sessionId: string | null }) {
  // A step that only called tools: its tool blocks say everything.
  if (m.role === "assistant" && !m.content && !m.reasoning && !m.error && m.toolCalls.length > 0) return null;
  if (m.role === "user") {
    return (
      <article aria-label="You" className="ml-auto max-w-[85%] rounded-2xl bg-surface-3 px-4 py-2.5 whitespace-pre-wrap">
        {m.content}
        {m.attachments.length > 0 && (
          <ul aria-label="Attachments" className={`flex flex-wrap items-end gap-2 ${m.content ? "mt-2" : ""}`}>
            {m.attachments.map((a, i) => (
              <li key={i} className="max-w-full">
                {a.kind === "image" && sessionId ? (
                  <AttachedImage sessionId={sessionId} file={a.file} name={a.name} />
                ) : (
                  <span className="rounded-md border border-line-strong px-2 py-0.5 text-xs text-ink-muted">{a.name}</span>
                )}
              </li>
            ))}
          </ul>
        )}
        {hadKey(m) && (
          <p role="note" className="mt-2 border-t border-line-strong pt-1.5 text-xs text-ink-muted">
            LampCode took out something that looks like a key, so the model can't see it.
          </p>
        )}
      </article>
    );
  }
  return (
    <article aria-label="Assistant" className="max-w-full">
      <Reasoning text={m.reasoning ?? ""} />
      {m.content && <Markdown text={m.content} />}
      {m.error && (
        <p role="alert" className="mt-2 rounded-md border border-danger/40 px-3 py-2 text-danger">
          {m.error}
        </p>
      )}
      <TurnFooter model={m.model} usage={m.usage} cost={m.cost} />
    </article>
  );
}

export function StreamingMessage({ text, reasoning, model, usage }: { text: string; reasoning: string; model: ModelRef; usage: Usage | null }) {
  return (
    <article aria-label="Assistant (writing)" aria-busy="true" className="max-w-full">
      <Reasoning text={reasoning} live />
      {text && <Markdown text={text} />}
      <TurnFooter model={model} usage={usage} />
    </article>
  );
}
