import { useState } from "react";
import type { AllowRule, ApprovalAnswer, ApprovalReq_Serialize as ApprovalReq } from "../../ipc/bindings";
import { DiffCard } from "./DiffCard";

function alwaysLabel(rule: AllowRule): string {
  return rule.kind === "command" ? `Always allow \`${rule.prefix}\`` : `Always allow for ${rule.path}`;
}

function Title({ req }: { req: ApprovalReq }) {
  const k = req.kind;
  switch (k.kind) {
    case "command":
      return <>Run this command?</>;
    case "edit":
      return (
        <>
          Change <span className="font-mono">{k.path}</span>?
        </>
      );
    case "read":
      return <>Read {k.paths.length === 1 ? "a file" : "files"} outside the project?</>;
    case "secret":
      return (
        <>
          <span className="font-mono">{k.path}</span> looks like it contains secrets
        </>
      );
  }
}

/** Approval card: the real command or diff, the folder, and the four answers. */
export function ApprovalCard({ req, onAnswer }: { req: ApprovalReq; onAnswer: (a: ApprovalAnswer) => void }) {
  const [feedback, setFeedback] = useState<string | null>(null);
  const k = req.kind;
  const secret = k.kind === "secret";
  const risky = secret || !!req.danger;
  return (
    <section
      role="group"
      aria-label="Approval needed"
      className={`rounded-xl border p-4 ${risky ? "border-danger/60 bg-danger/5" : "border-beam/50 bg-surface-1"}`}
    >
      <h3 className="font-medium">
        <Title req={req} />
      </h3>
      {req.danger && (
        <p className="mt-1 text-sm text-danger">
          <span className="font-semibold">Danger list:</span> {req.danger}
        </p>
      )}
      {k.kind === "command" && (
        <>
          <pre className="mt-2 overflow-auto rounded-md bg-surface-3 px-3 py-2 font-mono text-[13px] whitespace-pre-wrap">{k.command}</pre>
          <p className="mt-1 text-xs text-ink-muted">
            in <span className="font-mono">{k.cwd}</span>
          </p>
        </>
      )}
      {k.kind === "edit" && <div className="mt-2">{k.diff ? <DiffCard diff={k.diff} /> : <p className="text-ink-muted">No preview available.</p>}</div>}
      {k.kind === "read" && (
        <ul className="mt-2 font-mono text-[13px]">
          {k.paths.map((p) => (
            <li key={p}>{p}</li>
          ))}
        </ul>
      )}
      {k.kind === "secret" && (
        <p className="mt-1 text-sm text-ink-muted">
          It matches the sensitive file pattern <code>{k.pattern}</code>.{" "}
          {k.edit
            ? "The agent wants to change it."
            : `If you allow this, its contents will be sent to ${req.provider}.`}
        </p>
      )}
      <p className="mt-1 text-xs text-ink-faint">
        Requested by <span className="font-mono">{req.tool}</span>
      </p>

      {feedback === null ? (
        <div className="mt-3 flex flex-wrap gap-2">
          <button
            type="button"
            autoFocus={!risky}
            onClick={() => onAnswer({ kind: "allowOnce" })}
            className={`h-8 rounded-md px-3 font-medium ${risky ? "border border-danger/60 text-danger" : "bg-beam text-beam-ink"}`}
          >
            Allow once
          </button>
          {req.always && (
            <button
              type="button"
              onClick={() => onAnswer({ kind: "alwaysAllow" })}
              className="h-8 max-w-full truncate rounded-md border border-line-strong px-3"
            >
              {alwaysLabel(req.always)}
            </button>
          )}
          <button
            type="button"
            autoFocus={risky}
            onClick={() => onAnswer({ kind: "deny" })}
            className="h-8 rounded-md border border-line-strong px-3"
          >
            Deny
          </button>
          <button type="button" onClick={() => setFeedback("")} className="h-8 rounded-md px-3 text-ink-muted hover:text-ink">
            Deny with feedback
          </button>
        </div>
      ) : (
        <form
          className="mt-3 flex flex-col gap-2"
          onSubmit={(e) => {
            e.preventDefault();
            onAnswer({ kind: "denyWithFeedback", feedback });
          }}
        >
          <label htmlFor={`fb-${req.id}`} className="text-sm">
            Tell the agent what to do instead
          </label>
          <textarea
            id={`fb-${req.id}`}
            autoFocus
            rows={2}
            value={feedback}
            onChange={(e) => setFeedback(e.target.value)}
            className="rounded-md border border-line-strong bg-surface-2 px-2 py-1.5"
          />
          <div className="flex gap-2">
            <button type="submit" disabled={!feedback.trim()} className="h-8 rounded-md bg-beam px-3 font-medium text-beam-ink disabled:opacity-40">
              Deny and send
            </button>
            <button type="button" onClick={() => setFeedback(null)} className="h-8 rounded-md px-3 text-ink-muted">
              Back
            </button>
          </div>
        </form>
      )}
    </section>
  );
}
