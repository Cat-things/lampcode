import { useState } from "react";
import type { ApprovalAnswer } from "../../ipc/bindings";

/** The agent asks the user something: pick an option, write an answer, or skip. */
export function QuestionCard({
  id,
  question,
  options,
  onAnswer,
}: {
  id: string;
  question: string;
  options: string[];
  onAnswer: (a: ApprovalAnswer) => void;
}) {
  const [text, setText] = useState("");
  return (
    <section role="group" aria-label="Question from the agent" className="rounded-xl border border-beam/50 bg-surface-1 p-4">
      <h3 className="font-medium whitespace-pre-wrap">{question}</h3>
      {options.length > 0 && (
        <div className="mt-3 flex flex-wrap gap-2">
          {options.map((o, i) => (
            <button
              key={`${i}-${o}`}
              type="button"
              autoFocus={i === 0}
              onClick={() => onAnswer({ kind: "reply", text: o })}
              className="min-h-8 rounded-md border border-line-strong px-3 py-1 text-left hover:bg-surface-3"
            >
              {o}
            </button>
          ))}
        </div>
      )}
      <form
        className="mt-3 flex flex-col gap-1"
        onSubmit={(e) => {
          e.preventDefault();
          if (text.trim()) onAnswer({ kind: "reply", text: text.trim() });
        }}
      >
        <label htmlFor={`q-${id}`} className="text-sm text-ink-muted">
          {options.length > 0 ? "Or write your own answer" : "Your answer"}
        </label>
        <div className="flex flex-wrap gap-2">
          <input
            id={`q-${id}`}
            autoFocus={options.length === 0}
            value={text}
            onChange={(e) => setText(e.target.value)}
            className="h-8 min-w-0 flex-1 basis-60 rounded-md border border-line-strong bg-surface-2 px-2"
          />
          <button type="submit" disabled={!text.trim()} className="h-8 rounded-md bg-beam px-3 font-medium text-beam-ink disabled:opacity-40">
            Send answer
          </button>
          <button type="button" onClick={() => onAnswer({ kind: "deny" })} className="h-8 rounded-md px-3 text-ink-muted hover:text-ink">
            Skip
          </button>
        </div>
      </form>
    </section>
  );
}
