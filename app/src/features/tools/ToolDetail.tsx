import { Suspense, lazy, useCallback, useEffect, useState } from "react";
import {
  commands,
  type CustomToolView_Serialize as CustomToolView,
  type ProjectRoot,
  type TestResult,
  type ToolDetail_Serialize as Detail,
} from "../../ipc/bindings";
import { errorText } from "../../lib/format";
import { TestList, ToolSheetView } from "./ToolSheetView";
import { button, primary, quiet } from "./styles";

const CodeEditor = lazy(() => import("./CodeEditor"));

/** One tool: review and approve it, edit it, connect its variables, and manage its versions. */
export function ToolDetail({
  tool,
  projects,
  onBack,
  onChanged,
}: {
  tool: CustomToolView;
  projects: ProjectRoot[];
  onBack: () => void;
  /** Reload the list. The tool may have moved or be gone, then `gone` is true. */
  onChanged: (gone?: boolean) => Promise<void>;
}) {
  const { root, name } = tool.at;
  const [detail, setDetail] = useState<Detail | null>(null);
  const [entries, setEntries] = useState<string[]>([]);
  // The user's edits by file. Null while reading.
  const [edits, setEdits] = useState<Record<string, string> | null>(null);
  const [file, setFile] = useState("");
  const [results, setResults] = useState<TestResult[] | null>(null);
  const [confirm, setConfirm] = useState(false);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => setDetail(await commands.customToolDetail({ root, name })), [root, name]);
  useEffect(() => {
    load().catch((e) => setError(errorText(e)));
    commands.vaultList().then(
      (v) => setEntries(v.map((e) => e.name)),
      () => {},
    );
  }, [load]);

  /** Run one action, then show the tool as it is now. */
  async function act(run: () => Promise<unknown>, done?: string, gone = false) {
    setBusy(true);
    setError(null);
    setNote(null);
    try {
      await run();
      if (!gone) await load();
      await onChanged(gone);
      if (done) setNote(done);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  }

  const waiting = tool.state.kind === "untrusted" || tool.state.kind === "modified";
  const sheet = detail?.sheet;
  const env = sheet?.env ?? [];
  const dirty = !!edits && Object.keys(edits).length > 0;

  return (
    <div className="mx-auto flex max-w-3xl flex-col gap-6 p-6">
      <div className="flex flex-wrap items-center gap-3">
        <button type="button" onClick={onBack} className={button}>
          Back to tools
        </button>
        <h1 className="min-w-0 flex-1 truncate font-mono text-lg font-semibold">{name}</h1>
      </div>
      {error && (
        <p role="alert" className="text-danger">
          {error}
        </p>
      )}
      {note && (
        <p role="status" className="text-ink-muted">
          {note}
        </p>
      )}
      {detail && sheet && (
        <>
          <section aria-label="Tool" className="flex flex-col gap-3">
            {waiting && (
              <p className="rounded-md border border-beam/50 px-3 py-2">
                {tool.state.kind === "modified"
                  ? "The files changed since you approved this tool. The agent can't use it until you approve the changes."
                  : "You haven't approved this tool, so the agent can't use it. Read the code before you do."}
              </p>
            )}
            <ToolSheetView sheet={sheet} code={!edits} />
            {edits && (
              <>
                <div className="flex flex-wrap gap-2" role="group" aria-label="Files">
                  {sheet.files.map((f) => (
                    <button key={f.path} type="button" aria-pressed={file === f.path} onClick={() => setFile(f.path)} className={`${button} font-mono aria-pressed:border-beam`}>
                      {f.path}
                      {f.path in edits && " (edited)"}
                    </button>
                  ))}
                </div>
                <Suspense fallback={<div className="h-96 rounded-lg border border-line bg-surface-1" />}>
                  <CodeEditor
                    key={file}
                    path={file}
                    text={edits[file] ?? sheet.files.find((f) => f.path === file)?.text ?? ""}
                    onChange={(text) => setEdits((e) => ({ ...e, [file]: text }))}
                  />
                </Suspense>
              </>
            )}
            <div className="flex flex-wrap gap-2">
              {edits ? (
                <>
                  <button
                    type="button"
                    disabled={busy || !dirty}
                    className={primary}
                    onClick={() =>
                      void act(async () => {
                        const files = Object.entries(edits).map(([path, text]) => ({ path, text }));
                        await commands.customToolSave(tool.at, files, detail.hash);
                        setEdits(null);
                        setResults(null);
                      }, "Saved as a new approved version.")
                    }
                  >
                    Save and approve
                  </button>
                  <button type="button" onClick={() => setEdits(null)} className={quiet}>
                    Discard edits
                  </button>
                </>
              ) : (
                <>
                  {waiting && (
                    <button type="button" disabled={busy} className={primary} onClick={() => void act(() => commands.customToolApprove(tool.at, detail.hash), "Approved.")}>
                      Approve this version
                    </button>
                  )}
                  <button
                    type="button"
                    disabled={busy}
                    className={button}
                    onClick={() => {
                      setFile(sheet.files.find((f) => f.path !== "tool.json")?.path ?? sheet.files[0].path);
                      setEdits({});
                    }}
                  >
                    Edit code
                  </button>
                  {sheet.runtime !== "macro" && (
                    <button type="button" disabled={busy} className={button} onClick={() => void act(async () => setResults(await commands.customToolTest(tool.at)))}>
                      {busy ? "Working..." : "Run tests"}
                    </button>
                  )}
                </>
              )}
            </div>
            {results && <TestList results={results} />}
          </section>

          {env.length > 0 && (
            <section aria-labelledby="tool-env" className="flex flex-col gap-2">
              <h2 id="tool-env" className="text-base font-semibold">
                Variables
              </h2>
              {tool.version === null && <p className="text-ink-muted">You can connect these to your vault after approving the tool.</p>}
              {tool.version !== null &&
                env.map((v) => (
                  <div key={v.name} className="flex flex-wrap items-center gap-3">
                    <label htmlFor={`env-${v.name}`} className="min-w-40 font-mono text-[13px]">
                      {v.name}
                    </label>
                    <select
                      id={`env-${v.name}`}
                      value={v.vault ?? ""}
                      disabled={busy}
                      className="h-8 rounded-md border border-line-strong bg-surface-2 px-2"
                      onChange={(e) => {
                        const pairs = env.map((x) => [x.name, x.name === v.name ? e.target.value : (x.vault ?? "")]);
                        void act(() => commands.customToolEnv(tool.at, Object.fromEntries(pairs.filter(([, entry]) => entry))));
                      }}
                    >
                      <option value="">LampCode's environment</option>
                      {[...new Set([...entries, ...(v.vault ? [v.vault] : [])])].map((n) => (
                        <option key={n} value={n}>
                          Vault: {n}
                        </option>
                      ))}
                    </select>
                  </div>
                ))}
            </section>
          )}

          {detail.versions.length > 0 && (
            <section aria-labelledby="tool-versions" className="flex flex-col gap-2">
              <h2 id="tool-versions" className="text-base font-semibold">
                Versions
              </h2>
              <ul className="flex flex-col">
                {detail.versions.map((v) => (
                  <li key={v.version} className="flex min-h-10 flex-wrap items-center gap-3 border-t border-line py-1">
                    <span>Version {v.version}</span>
                    <time className="text-xs text-ink-faint" dateTime={new Date(v.approvedAt ?? 0).toISOString()}>
                      {new Date(v.approvedAt ?? 0).toLocaleString()}
                    </time>
                    {v.current ? (
                      <span className="ml-auto text-ink-muted">Current</span>
                    ) : (
                      <button
                        type="button"
                        disabled={busy || !!edits}
                        className={`${button} ml-auto`}
                        onClick={() => void act(() => commands.customToolRollback(tool.at, v.version), `Went back to version ${v.version}.`)}
                      >
                        Go back to version {v.version}
                      </button>
                    )}
                  </li>
                ))}
              </ul>
            </section>
          )}

          <section aria-labelledby="tool-manage" className="flex flex-col gap-3">
            <h2 id="tool-manage" className="text-base font-semibold">
              Manage
            </h2>
            <div className="flex flex-wrap items-center gap-3">
              <label htmlFor="tool-root">Keep it in</label>
              <select
                id="tool-root"
                value={root}
                disabled={busy || !!edits}
                className="h-8 max-w-full rounded-md border border-line-strong bg-surface-2 px-2"
                onChange={(e) => {
                  const to = e.target.value;
                  void act(() => commands.customToolMove(tool.at, to), undefined, true);
                }}
              >
                <option value="">Your tools (all projects)</option>
                {projects.map((p) => (
                  <option key={p.root} value={p.root}>
                    {p.name}
                  </option>
                ))}
              </select>
              <button
                type="button"
                disabled={busy}
                className={button}
                onClick={() =>
                  void commands.customToolExport(tool.at).then(
                    (saved) => saved && setNote("Exported."),
                    (e) => setError(errorText(e)),
                  )
                }
              >
                Export as zip
              </button>
              {!confirm && (
                <button type="button" onClick={() => setConfirm(true)} className={quiet}>
                  Delete
                </button>
              )}
            </div>
            {confirm && <ConfirmDelete name={name} onDelete={() => void act(() => commands.customToolDelete(tool.at), undefined, true)} onKeep={() => setConfirm(false)} />}
          </section>
        </>
      )}
    </div>
  );
}

export function ConfirmDelete({ name, onDelete, onKeep }: { name: string; onDelete: () => void; onKeep: () => void }) {
  return (
    <div role="alertdialog" aria-label={`Delete ${name}`} className="flex flex-wrap items-center gap-2">
      <span>Delete {name}, its files and its earlier versions? This can't be undone.</span>
      <button type="button" onClick={onDelete} className="h-8 rounded-md border border-danger/60 px-3 text-danger">
        Delete tool
      </button>
      <button type="button" autoFocus onClick={onKeep} className={quiet}>
        Keep it
      </button>
    </div>
  );
}
