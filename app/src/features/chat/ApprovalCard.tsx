import { useState } from "react";
import type { AllowRule, ApprovalAnswer, ApprovalReq_Serialize as ApprovalReq } from "../../ipc/bindings";
import { DiffCard } from "./DiffCard";
import { QuestionCard } from "./QuestionCard";
import { Access, EnvList, TestList, ToolSheetView } from "../tools/ToolSheetView";

function alwaysLabel(rule: AllowRule): string {
  switch (rule.kind) {
    case "command":
      return `Always allow \`${rule.prefix}\``;
    case "file":
      return `Always allow for ${rule.path}`;
    case "generate":
      return `Always allow ${rule.model} in this chat`;
    case "mcp":
      return `Always allow ${rule.tool} in this chat`;
    case "web":
      return `Always allow ${rule.host} in this chat`;
    case "custom":
      return `Always allow ${rule.tool} in this chat`;
    case "vaultCommand":
      return `Allow ${rule.entries.join(", ")} with \`${rule.prefix}\` in this chat`;
    case "vaultRequest":
      return `Allow ${rule.entry} with ${rule.method} on ${rule.host} in this chat`;
  }
}

/** A dollar amount: cents for larger sums, more digits for fractions of a cent. */
export function usd(n: number): string {
  if (n >= 0.1) return `$${n.toFixed(2)}`;
  return `$${Number(n.toFixed(4))}`;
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
    case "generate":
      return (
        <>
          Generate {k.media === "video" ? "a video" : k.count > 1 ? `${k.count} images` : "an image"} with {k.provider}?
        </>
      );
    case "mcp":
      return (
        <>
          Use <span className="font-mono">{k.tool}</span> from {k.server}?
        </>
      );
    case "web":
      return (
        <>
          Open a page on <span className="font-mono">{k.host}</span>?
        </>
      );
    case "customTool":
      return (
        <>
          Use your tool <span className="font-mono">{k.tool}</span>?
        </>
      );
    case "toolTest":
      return (
        <>
          Run the tests of the new code for <span className="font-mono">{k.sheet.name}</span>?
        </>
      );
    case "toolSave":
      return (
        <>
          {k.sheet.changes.length ? "Save the new version of" : "Add the tool"} <span className="font-mono">{k.sheet.name}</span>?
        </>
      );
    case "toolDelete":
      return (
        <>
          Delete the tool <span className="font-mono">{k.name}</span>?
        </>
      );
    case "vaultCommand":
      return (
        <>
          Run this command with <span className="font-mono">{k.entries.join(", ")}</span> from your vault?
        </>
      );
    case "vaultRequest":
      return (
        <>
          Send <span className="font-mono">{k.entry}</span> from your vault to <span className="font-mono">{k.host}</span>?
        </>
      );
    case "question":
      return <>{k.question}</>;
  }
}

function allowLabel(k: ApprovalReq["kind"]): string {
  switch (k.kind) {
    case "toolTest":
      return "Run tests";
    case "toolSave":
      return k.sheet.changes.length ? "Save version" : "Add tool";
    case "toolDelete":
      return "Delete tool";
    default:
      return "Allow once";
  }
}

function costText(k: Extract<ApprovalReq["kind"], { kind: "generate" }>): string {
  if (k.estimate != null) return `about ${usd(k.estimate)} at the listed price`;
  if (k.media === "video" && !k.duration) return "unknown: no length was given, so it can't be estimated";
  return `unknown: ${k.provider} lists no price for this model`;
}

/** Approval card: the real command or diff, the folder, and the four answers. */
export function ApprovalCard({ req, onAnswer }: { req: ApprovalReq; onAnswer: (a: ApprovalAnswer) => void }) {
  if (req.kind.kind === "question") {
    return <QuestionCard id={req.id} question={req.kind.question} options={req.kind.options} onAnswer={onAnswer} />;
  }
  return <PermissionCard req={req} onAnswer={onAnswer} />;
}

function PermissionCard({ req, onAnswer }: { req: ApprovalReq; onAnswer: (a: ApprovalAnswer) => void }) {
  const [feedback, setFeedback] = useState<string | null>(null);
  const k = req.kind;
  const secret = k.kind === "secret";
  const risky = secret || !!req.danger || k.kind === "toolDelete";
  // These need reading first, so no button is one Enter away.
  const review = k.kind === "toolTest" || k.kind === "toolSave";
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
          {k.kind !== "mcp" && k.kind !== "web" && <span className="font-semibold">Danger list: </span>}
          {req.danger}
        </p>
      )}
      {(k.kind === "command" || k.kind === "vaultCommand") && (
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
      {k.kind === "generate" && (
        <dl className="mt-2 grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-sm">
          <dt className="text-ink-muted">Model</dt>
          <dd className="font-mono text-[13px]">{k.model}</dd>
          <dt className="text-ink-muted">Prompt</dt>
          <dd>
            <pre className="max-h-40 overflow-auto rounded-md bg-surface-3 px-2 py-1 font-sans text-[13px] whitespace-pre-wrap">{k.prompt}</pre>
          </dd>
          {k.media === "video" && (
            <>
              <dt className="text-ink-muted">Length</dt>
              <dd>{k.duration ? `${k.duration} seconds` : "model default"}</dd>
            </>
          )}
          <dt className="text-ink-muted">Cost</dt>
          <dd className={k.estimate == null ? "text-ink-muted italic" : "font-medium"}>{costText(k)}</dd>
          {k.saveAs && (
            <>
              <dt className="text-ink-muted">Save to</dt>
              <dd className="font-mono text-[13px]">{k.saveAs}</dd>
            </>
          )}
        </dl>
      )}
      {k.kind === "mcp" && (
        <>
          <pre className="mt-2 max-h-60 overflow-auto rounded-md bg-surface-3 px-3 py-2 font-mono text-[13px] whitespace-pre-wrap">{k.arguments}</pre>
          <p className="mt-1 text-xs text-ink-muted">
            {k.host ? (
              <>
                This is sent to <span className="font-mono">{k.host}</span>.
              </>
            ) : (
              "The server runs on this computer."
            )}
          </p>
        </>
      )}
      {k.kind === "customTool" && (
        <div className="mt-2 flex flex-col gap-2">
          <pre className="max-h-60 overflow-auto rounded-md bg-surface-3 px-3 py-2 font-mono text-[13px] whitespace-pre-wrap">{k.arguments}</pre>
          <Access lines={k.access} />
          {k.env.length > 0 && <EnvList env={k.env} />}
        </div>
      )}
      {k.kind === "toolTest" && (
        <div className="mt-2 flex flex-col gap-3">
          <p className="text-sm text-ink-muted">This runs the code below for the first time. You decide about keeping it afterwards.</p>
          <ToolSheetView sheet={k.sheet} />
        </div>
      )}
      {k.kind === "toolSave" && (
        <div className="mt-2 flex flex-col gap-3">
          {k.results.length > 0 ? <TestList results={k.results} /> : <p className="text-sm text-danger">It has no test results.</p>}
          <ToolSheetView sheet={k.sheet} />
        </div>
      )}
      {k.kind === "toolDelete" && (
        <p className="mt-1 text-sm text-ink-muted">
          Its files {k.project ? "in this project " : ""}and earlier versions are removed. This can't be undone.
        </p>
      )}
      {k.kind === "web" && (
        <pre className="mt-2 max-h-40 overflow-auto rounded-md bg-surface-3 px-3 py-2 font-mono text-[13px] break-all whitespace-pre-wrap">
          {k.url}
        </pre>
      )}
      {k.kind === "vaultCommand" && (
        <p className="mt-1 text-sm text-ink-muted">
          The command gets the {k.entries.length === 1 ? "value" : "values"} as {k.entries.length === 1 ? "an environment variable" : "environment variables"}{" "}
          and could pass {k.entries.length === 1 ? "it" : "them"} on. The agent only sees the masked output.
        </p>
      )}
      {k.kind === "vaultRequest" && (
        <>
          <pre className="mt-2 max-h-60 overflow-auto rounded-md bg-surface-3 px-3 py-2 font-mono text-[13px] break-all whitespace-pre-wrap">
            {k.method} {k.url}
            {k.content && `\n\n${k.content}`}
          </pre>
          <p className="mt-1 text-sm text-ink-muted">
            LampCode puts the value in the <span className="font-mono">{k.header}</span> header. The agent never sees it.
          </p>
        </>
      )}
      <p className="mt-1 text-xs text-ink-faint">
        Requested by <span className="font-mono">{req.tool}</span>
      </p>

      {feedback === null ? (
        <div className="mt-3 flex flex-wrap gap-2">
          <button
            type="button"
            autoFocus={!risky && !review}
            onClick={() => onAnswer({ kind: "allowOnce" })}
            className={`h-8 rounded-md px-3 font-medium ${risky ? "border border-danger/60 text-danger" : "bg-beam text-beam-ink"}`}
          >
            {allowLabel(k)}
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
            autoFocus={risky && !review}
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
