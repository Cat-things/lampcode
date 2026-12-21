import type { EnvSource_Serialize as EnvSource, Runtime, TestResult, ToolFile, ToolSheet_Serialize as ToolSheet } from "../../ipc/bindings";
import { DiffCard } from "../chat/DiffCard";
import { Markdown } from "../chat/Markdown";

export const RUNTIMES: Record<Runtime, string> = {
  python: "Python",
  node: "Node.js",
  bash: "Bash",
  powershell: "PowerShell",
  macro: "Macro",
};

const LANGUAGES: Record<string, string> = { json: "json", py: "python", js: "javascript", mjs: "javascript", sh: "bash", ps1: "powershell", md: "markdown" };

/** Characters that are invisible or reorder a line, so code can read differently than it runs. */
const HIDDEN = /[\u00ad\u061c\u200b-\u200f\u202a-\u202e\u2060-\u2069\ufeff]/;

/** A fenced block that the file's own backticks can't close. */
export function fenced(file: ToolFile): string {
  const longest = Math.max(2, ...(file.text.match(/`+/g) ?? []).map((r) => r.length));
  const fence = "`".repeat(longest + 1);
  const lang = LANGUAGES[file.path.split(".").pop() ?? ""] ?? "";
  return `${fence}${lang}\n${file.text}\n${fence}`;
}

export function Access({ lines, danger }: { lines: string[]; danger?: boolean }) {
  return (
    <ul className="list-disc pl-5 text-sm" aria-label="What it may do">
      {danger && <li className="text-danger">It is marked as dangerous, so it asks every time it runs.</li>}
      {lines.map((l) => (
        <li key={l}>{l}</li>
      ))}
    </ul>
  );
}

export function EnvList({ env }: { env: EnvSource[] }) {
  return (
    <ul className="text-sm" aria-label="Variables">
      {env.map((e) => (
        <li key={e.name} className={e.found ? undefined : "text-danger"}>
          <span className="font-mono text-[13px]">{e.name}</span>{" "}
          {!e.found ? "has no value yet" : e.vault ? <>from your vault ({e.vault})</> : "from LampCode's environment"}
        </li>
      ))}
    </ul>
  );
}

export function TestList({ results }: { results: TestResult[] }) {
  return (
    <ul className="flex flex-col gap-2 text-sm" aria-label="Test results">
      {results.map((r, i) => (
        <li key={i} className="rounded-md border border-line px-3 py-2">
          <p>
            <span className={r.ok ? "text-ok" : "text-danger"}>{r.ok ? "Passed" : "Failed"}</span>{" "}
            <span className="font-mono text-[13px] break-all">{r.input}</span>
          </p>
          <p className="text-ink-muted">
            Expected <span className="font-mono text-[13px] break-all">{r.expect}</span>
          </p>
          <pre className="mt-1 max-h-32 overflow-auto font-mono text-[12px] whitespace-pre-wrap text-ink-muted">{r.output || "(no output)"}</pre>
        </li>
      ))}
    </ul>
  );
}

/** Everything the user needs to judge a tool: access, changes and the whole code. */
export function ToolSheetView({ sheet, code = true }: { sheet: ToolSheet; code?: boolean }) {
  const changed = sheet.changes.length > 0;
  const hidden = sheet.files.filter((f) => HIDDEN.test(f.text)).map((f) => f.path);
  return (
    <div className="flex flex-col gap-3">
      <p className="text-sm">{sheet.description}</p>
      <p className="text-xs text-ink-muted">
        {RUNTIMES[sheet.runtime]}, version {sheet.version}, {sheet.project ? "kept in this project" : "for all your projects"}
      </p>
      <Access lines={sheet.access} danger={sheet.danger} />
      {sheet.runtime !== "macro" && <p className={`text-sm ${sheet.sandbox.on ? "text-ink-muted" : "text-danger"}`}>{sheet.sandbox.note}</p>}
      {sheet.env.length > 0 && <EnvList env={sheet.env} />}
      {hidden.length > 0 && (
        <p role="alert" className="text-sm text-danger">
          {hidden.join(", ")} contains invisible characters, so the code may not do what it appears to do.
        </p>
      )}
      {changed && sheet.changes.map((d) => <DiffCard key={d.path} diff={d} />)}
      {code &&
        sheet.files.map((f) => (
          <details key={f.path} open={!changed}>
            <summary className="cursor-pointer font-mono text-[13px]">{f.path}</summary>
            <div className="max-h-96 overflow-auto">
              <Markdown text={fenced(f)} />
            </div>
          </details>
        ))}
    </div>
  );
}
