import { useCallback, useEffect, useState } from "react";
import {
  commands,
  type CustomToolView_Serialize as CustomToolView,
  type CustomToolsView_Serialize as CustomToolsView,
  type ToolInfo,
  type ToolRef,
} from "../../ipc/bindings";
import { errorText } from "../../lib/format";
import { ConfirmDelete, ToolDetail } from "./ToolDetail";
import { RUNTIMES } from "./ToolSheetView";
import { button, primary, quiet } from "./styles";

const id = (at: ToolRef) => JSON.stringify([at.root, at.name]);

function ToolCard({ tool, onOpen, onChanged, onError }: { tool: CustomToolView; onOpen: () => void; onChanged: () => void; onError: (e: unknown) => void }) {
  const [confirm, setConfirm] = useState(false);
  const { state } = tool;
  const waiting = state.kind === "untrusted" || state.kind === "modified";
  return (
    <li className="rounded-xl border border-line bg-surface-1 p-4">
      <div className="flex flex-wrap items-baseline gap-x-3">
        <h3 className="font-mono font-medium break-all">{tool.at.name}</h3>
        <span className="text-xs text-ink-faint">
          {tool.runtime && RUNTIMES[tool.runtime]}
          {tool.version !== null && `, version ${tool.version}`}
        </span>
        {waiting && <span className="text-xs text-beam">{state.kind === "modified" ? "Changed, needs a review" : "Needs a review"}</span>}
        {state.kind === "approved" && (
          <label className="ml-auto flex items-center gap-2">
            <input
              type="checkbox"
              checked={tool.enabled}
              aria-label={`Let the agent use ${tool.at.name}`}
              onChange={(e) => void commands.customToolEnable(tool.at, e.target.checked).then(onChanged, onError)}
            />
            On
          </label>
        )}
      </div>
      {tool.description && <p className="mt-1">{tool.description}</p>}
      {state.kind === "broken" ? (
        <p className="mt-1 text-danger">{state.problem}</p>
      ) : (
        <ul className="mt-1 list-disc pl-5 text-ink-muted">
          {tool.danger && <li className="text-danger">Marked as dangerous: asks every time</li>}
          {tool.access.map((a) => (
            <li key={a}>{a}</li>
          ))}
        </ul>
      )}
      {tool.missing.length > 0 && <p className="mt-1 text-danger">No value for {tool.missing.join(", ")}.</p>}
      {tool.calls > 0 && (
        <p className="mt-1 text-xs text-ink-faint">
          Used {tool.calls} {tool.calls === 1 ? "time" : "times"}
        </p>
      )}
      {tool.lastError && <p className="mt-1 line-clamp-3 font-mono text-[12px] whitespace-pre-wrap text-danger">Last error: {tool.lastError}</p>}
      <div className="mt-3">
        {state.kind !== "broken" ? (
          <button type="button" onClick={onOpen} className={waiting ? primary : button} aria-label={`${waiting ? "Review" : "Open"} ${tool.at.name}`}>
            {waiting ? "Review" : "Open"}
          </button>
        ) : confirm ? (
          <ConfirmDelete name={tool.at.name} onDelete={() => void commands.customToolDelete(tool.at).then(onChanged, onError)} onKeep={() => setConfirm(false)} />
        ) : (
          <button type="button" onClick={() => setConfirm(true)} className={quiet} aria-label={`Delete ${tool.at.name}`}>
            Delete
          </button>
        )}
      </div>
    </li>
  );
}

/** Pick tools and write them as an MCP server other apps can start. */
function McpExport({ tools, onClose }: { tools: CustomToolView[]; onClose: () => void }) {
  const [off, setOff] = useState<Set<string>>(new Set());
  const [result, setResult] = useState<{ text: string; error: boolean } | null>(null);
  const picked = tools.filter((t) => !off.has(id(t.at)));
  return (
    <form
      aria-label="Export as MCP server"
      className="flex flex-col gap-3 rounded-xl border border-line-strong bg-surface-1 p-4"
      onSubmit={(e) => {
        e.preventDefault();
        commands.customToolsExportMcp(picked.map((t) => t.at)).then(
          (path) => path && setResult({ text: `Saved to ${path}. Its README says how to add it to another app.`, error: false }),
          (err) => setResult({ text: errorText(err), error: true }),
        );
      }}
    >
      <p>
        This writes a small Node.js server with copies of these tools. Another app that starts it runs them without LampCode's sandbox and approvals.
      </p>
      <fieldset className="flex flex-col gap-1">
        <legend className="mb-1 font-medium">Tools</legend>
        {tools.map((t) => (
          <label key={id(t.at)} className="flex items-center gap-2">
            <input
              type="checkbox"
              checked={!off.has(id(t.at))}
              onChange={() =>
                setOff((s) => {
                  const next = new Set(s);
                  if (!next.delete(id(t.at))) next.add(id(t.at));
                  return next;
                })
              }
            />
            <span className="font-mono">{t.at.name}</span>
            {t.project && <span className="text-ink-faint">{t.project}</span>}
          </label>
        ))}
      </fieldset>
      {result && (
        <p role={result.error ? "alert" : "status"} className={`break-all ${result.error ? "text-danger" : "text-ink-muted"}`}>
          {result.text}
        </p>
      )}
      <div className="flex gap-2">
        <button type="submit" disabled={picked.length === 0} className={primary}>
          Choose a folder
        </button>
        <button type="button" onClick={onClose} className={quiet}>
          Close
        </button>
      </div>
    </form>
  );
}

/** Tools the user or the agent made, and the built-in ones. */
export function ToolsPage() {
  const [view, setView] = useState<CustomToolsView | null>(null);
  const [builtin, setBuiltin] = useState<ToolInfo[]>([]);
  const [open, setOpen] = useState<string | null>(null);
  const [target, setTarget] = useState("");
  const [exporting, setExporting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const fail = useCallback((e: unknown) => setError(errorText(e)), []);
  const load = useCallback(async () => {
    setView(await commands.customTools());
    setError(null);
  }, []);
  useEffect(() => {
    load().catch(fail);
    commands.toolsList().then(setBuiltin, fail);
  }, [load, fail]);

  const tools = view?.tools ?? [];
  const shown = tools.find((t) => id(t.at) === open);
  if (view && shown) {
    return (
      <ToolDetail
        key={id(shown.at)}
        tool={shown}
        projects={view.projects}
        onBack={() => setOpen(null)}
        onChanged={async (gone) => {
          if (gone) setOpen(null);
          await load();
        }}
      />
    );
  }

  const exportable = tools.filter((t) => t.state.kind === "approved" && t.runtime !== "macro");
  const groups = [
    { root: "", title: "Your tools" },
    ...(view?.projects ?? []).map((p) => ({ root: p.root, title: p.name })),
  ].map((g) => ({ ...g, tools: tools.filter((t) => t.at.root === g.root) }));

  return (
    <div className="mx-auto flex max-w-3xl flex-col gap-8 p-6">
      <section className="flex flex-col gap-3" aria-labelledby="tools-title">
        <h1 id="tools-title" className="text-lg font-semibold">
          Tools
        </h1>
        <p className="text-ink-muted">
          Small programs the agent can use, made by you or by the agent. To make one, type <code>/maketool</code> and what it should do in a project
          chat. A tool only runs after you approve its code, and again after every change.
        </p>
        {view && <p className={view.sandbox.on ? "text-ink-faint" : "text-danger"}>{view.sandbox.note}</p>}
        {error && (
          <p role="alert" className="text-danger">
            {error}
          </p>
        )}
        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            className={button}
            onClick={() =>
              void commands.customToolImport(target).then(async (at) => {
                if (!at) return;
                await load();
                setOpen(id(at));
              }).catch(fail)
            }
          >
            Import a zip
          </button>
          {view && view.projects.length > 0 && (
            <>
              <label htmlFor="tools-target" className="text-ink-muted">
                into
              </label>
              <select
                id="tools-target"
                value={target}
                onChange={(e) => setTarget(e.target.value)}
                className="h-8 max-w-60 rounded-md border border-line-strong bg-surface-2 px-2"
              >
                <option value="">Your tools</option>
                {view.projects.map((p) => (
                  <option key={p.root} value={p.root}>
                    {p.name}
                  </option>
                ))}
              </select>
            </>
          )}
          {exportable.length > 0 && !exporting && (
            <button type="button" className={button} onClick={() => setExporting(true)}>
              Export as MCP server
            </button>
          )}
        </div>
        {exporting && <McpExport tools={exportable} onClose={() => setExporting(false)} />}
        {view && tools.length === 0 && (
          <p className="rounded-xl border border-dashed border-line-strong p-4 text-ink-muted">
            No custom tools yet. Try <code>/maketool count the TODO comments in a folder</code> in a project chat.
          </p>
        )}
      </section>
      {groups
        .filter((g) => g.tools.length > 0)
        .map((g) => (
          <section key={g.root} aria-label={g.title} className="flex flex-col gap-3">
            <h2 className="text-base font-semibold">{g.title}</h2>
            <ul className="flex flex-col gap-3">
              {g.tools.map((t) => (
                <ToolCard key={id(t.at)} tool={t} onOpen={() => setOpen(id(t.at))} onChanged={() => void load().catch(fail)} onError={fail} />
              ))}
            </ul>
          </section>
        ))}
      {builtin.length > 0 && (
        <details>
          <summary className="cursor-pointer text-base font-semibold">Built-in tools ({builtin.length})</summary>
          <ul className="mt-2 flex flex-col">
            {builtin.map((t) => (
              <li key={t.name} className="border-t border-line py-2">
                <span className="font-mono text-[13px]">{t.name}</span>
                {t.readOnly && <span className="ml-2 text-xs text-ink-faint">only reads</span>}
                <p className="text-ink-muted">{t.description.split(/(?<=\.)\s/)[0]}</p>
              </li>
            ))}
          </ul>
        </details>
      )}
    </div>
  );
}
