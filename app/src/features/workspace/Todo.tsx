import { useState } from "react";
import { commands, type Todo as TodoItem } from "../../ipc/bindings";
import { usePoll } from "./usePoll";

const MARK: Record<TodoItem["status"], { icon: string; label: string; cls: string }> = {
  pending: { icon: "○", label: "pending", cls: "text-ink-faint" },
  in_progress: { icon: "◐", label: "in progress", cls: "text-beam" },
  completed: { icon: "●", label: "done", cls: "text-ok" },
};

/** Todo tab: the agent's own task list (from its `todo_write` tool). */
export function Todo({ sessionId, tick }: { sessionId: string; tick: number }) {
  const [todos, setTodos] = useState<TodoItem[]>([]);
  usePoll(
    async (alive) => {
      const t = await commands.sessionTodos(sessionId);
      if (alive()) setTodos(t);
    },
    0,
    [sessionId, tick],
  );
  if (todos.length === 0)
    return <p className="px-3 py-3 text-sm text-ink-faint">When the agent plans work with several steps, its task list shows up here.</p>;
  const done = todos.filter((t) => t.status === "completed").length;
  return (
    <div className="h-full overflow-y-auto px-3 py-2">
      <p className="text-xs text-ink-faint">
        {done} of {todos.length} done
      </p>
      <div className="mt-1 h-1 overflow-hidden rounded-full bg-surface-3" aria-hidden>
        <div className="h-full bg-ok transition-[width] motion-reduce:transition-none" style={{ width: `${(done / todos.length) * 100}%` }} />
      </div>
      <ul className="mt-2 flex flex-col gap-1" aria-label="Agent's todo list">
        {todos.map((t, i) => {
          const m = MARK[t.status];
          return (
            <li key={i} className="flex gap-2 text-sm">
              <span aria-hidden className={`shrink-0 ${m.cls}`}>
                {m.icon}
              </span>
              <span className={t.status === "completed" ? "text-ink-muted line-through" : t.status === "in_progress" ? "font-medium" : ""}>
                {t.content}
                <span className="sr-only"> ({m.label})</span>
              </span>
            </li>
          );
        })}
      </ul>
    </div>
  );
}
