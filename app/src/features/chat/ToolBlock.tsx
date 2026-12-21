import type { StoredMessage_Serialize as StoredMessage, ToolCall } from "../../ipc/bindings";
import { DiffCard } from "./DiffCard";
import { MediaView } from "./MediaView";

/** One line saying what the call does, from its arguments. */
export function toolSummary(name: string, rawArgs: string): string {
  let a: Record<string, unknown> = {};
  try {
    a = JSON.parse(rawArgs || "{}") as Record<string, unknown>;
  } catch {
    return rawArgs.slice(0, 80);
  }
  const s = (k: string) => (typeof a[k] === "string" ? (a[k] as string) : "");
  switch (name) {
    case "shell":
      return s("command");
    case "grep":
      return `${s("pattern")}${s("path") ? ` in ${s("path")}` : ""}`;
    case "glob":
      return s("pattern");
    case "list_dir":
      return s("path") || ".";
    case "shell_output":
    case "shell_kill":
      return s("id");
    case "skill":
    case "create_tool":
    case "edit_tool":
    case "test_tool":
    case "delete_tool":
      return s("name");
    case "ask_user":
      return s("question");
    case "task":
      return s("prompt");
    case "web_fetch":
      return s("url");
    case "http_request":
      return `${(s("method") || "GET").toUpperCase()} ${s("url")}`;
    case "web_search":
      return s("query");
    case "generate_image":
    case "generate_video":
      return `${s("model")}: ${s("prompt")}`;
    default:
      if (name.startsWith("mcp__")) return Object.keys(a).length ? JSON.stringify(a).slice(0, 80) : "";
      return s("path");
  }
}

export type LiveTool = { name: string; output: string };

/** A collapsible tool call: what was asked, and what came back (or live output while it runs). */
export function ToolBlock({
  call,
  result,
  live,
  sessionId,
  canSave = false,
}: {
  call: ToolCall;
  result?: StoredMessage;
  live?: LiveTool;
  sessionId?: string | null;
  /** The chat has a project folder, so generated files can be saved into it. */
  canSave?: boolean;
}) {
  const meta = result?.tool;
  const status = result ? (meta?.isError ? "failed" : "done") : live ? "running" : "waiting";
  const summary = toolSummary(call.name, call.arguments);
  const output = result ? result.content : (live?.output ?? "");
  let pretty = call.arguments;
  try {
    pretty = JSON.stringify(JSON.parse(call.arguments || "{}"), null, 2);
  } catch {
    // Show the raw text when the model sent invalid JSON.
  }
  return (
    <div className="flex flex-col gap-2">
      <details className="group rounded-lg border border-line bg-surface-1 text-[13px]" open={status === "running" || undefined}>
        <summary className="flex cursor-pointer items-center gap-2 px-3 py-1.5 select-none">
          <span
            aria-hidden
            className={`h-2 w-2 shrink-0 rounded-full ${
              status === "failed" ? "bg-danger" : status === "done" ? "bg-ok" : "animate-pulse bg-beam motion-reduce:animate-none"
            }`}
          />
          <span className="font-mono font-medium">{call.name}</span>
          <span className="truncate font-mono text-ink-muted">{summary}</span>
          <span className="ml-auto shrink-0 text-xs text-ink-faint">{status}</span>
        </summary>
        <div className="border-t border-line px-3 py-2">
          <p className="text-xs text-ink-faint">Arguments</p>
          <pre className="mt-1 max-h-48 overflow-auto font-mono text-[12px] whitespace-pre-wrap text-ink-muted">{pretty}</pre>
          {output && (
            <>
              <p className="mt-2 text-xs text-ink-faint">{result ? "Result" : "Output so far"}</p>
              <pre
                className={`mt-1 max-h-72 overflow-auto font-mono text-[12px] whitespace-pre-wrap ${meta?.isError ? "text-danger" : ""}`}
              >
                {output}
              </pre>
            </>
          )}
        </div>
      </details>
      {meta?.diff && !meta.isError && <DiffCard diff={meta.diff} maxHeight="16rem" />}
      {sessionId && meta?.media?.map((m) => <MediaView key={m.file} sessionId={sessionId} item={m} canSave={canSave} />)}
    </div>
  );
}
