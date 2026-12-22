import { type Queue, hold, unqueue } from "./queue";

/** Messages waiting for the running turn to end. */
export function QueueList({ sessionId, queue, busy, onSendNow }: { sessionId: string; queue: Queue; busy: boolean; onSendNow: () => void }) {
  if (!queue.items.length) return null;
  const waiting = queue.held && !busy;
  return (
    <section aria-label="Queued messages" className="mb-2 rounded-lg border border-line bg-surface-1 px-3 py-2 text-sm">
      <div className="flex items-center justify-between gap-2 text-xs text-ink-faint">
        <span>{waiting ? "Not sent: the last turn stopped early." : "Sent when this turn ends"}</span>
        {waiting && (
          <button
            type="button"
            onClick={() => {
              hold(sessionId, false);
              onSendNow();
            }}
            className="rounded-md border border-line-strong px-2 py-0.5 text-ink hover:bg-surface-2"
          >
            Send now
          </button>
        )}
      </div>
      <ul>
        {queue.items.map((q) => (
          <li key={q.id} className="flex items-center gap-2 pt-1">
            <span className="min-w-0 flex-1 truncate">{q.text || q.attachments.map((a) => a.name).join(", ")}</span>
            <button
              type="button"
              aria-label={`Remove queued message: ${q.text.slice(0, 40)}`}
              onClick={() => unqueue(sessionId, q.id)}
              className="shrink-0 rounded-md px-2 py-0.5 text-xs text-ink-muted hover:bg-surface-2 hover:text-ink"
            >
              Remove
            </button>
          </li>
        ))}
      </ul>
    </section>
  );
}
