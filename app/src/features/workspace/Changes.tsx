import { unifiedMergeView } from "@codemirror/merge";
import { EditorState } from "@codemirror/state";
import { EditorView, lineNumbers } from "@codemirror/view";
import { useEffect, useRef, useState } from "react";
import { commands, type CheckpointInfo, type FileChange, type RestoreReport } from "../../ipc/bindings";
import { errorText } from "../../lib/format";
import { lampHighlight, lampTheme, languageFor } from "../../lib/codemirror";
import { usePoll } from "./usePoll";

function badge(c: FileChange): { text: string; cls: string } {
  if (!c.existedBefore) return { text: "new", cls: "text-ok" };
  if (!c.existsNow) return { text: "deleted", cls: "text-danger" };
  return { text: "modified", cls: "text-beam" };
}

/** The file as the agent left it, with what it replaced shown inline. */
function DiffView({ change }: { change: FileChange }) {
  const host = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!host.current) return;
    let view: EditorView | null = null;
    let cancelled = false;
    void languageFor(change.path).then((lang) => {
      if (cancelled || !host.current) return;
      view = new EditorView({
        parent: host.current,
        state: EditorState.create({
          doc: change.after ?? "",
          extensions: [
            lineNumbers(),
            EditorState.readOnly.of(true),
            EditorView.editable.of(false),
            unifiedMergeView({ original: change.before ?? "", mergeControls: false, gutter: true }),
            lampTheme,
            lampHighlight,
            ...(lang ? [lang] : []),
          ],
        }),
      });
    });
    return () => {
      cancelled = true;
      view?.destroy();
    };
  }, [change.path, change.before, change.after]);
  return <div ref={host} aria-label={`Changes to ${change.path}`} className="min-h-0 flex-1 overflow-auto" />;
}

function reportText(r: RestoreReport): string {
  const n = r.restored.length;
  let s = `Put back ${n} file${n === 1 ? "" : "s"}.`;
  if (r.changedSince.length) s += ` These had been changed since the agent wrote them, and were overwritten: ${r.changedSince.join(", ")}.`;
  return s;
}

/** Changes tab: files the agent changed in this chat, per-file revert, and the checkpoint timeline. */
export function Changes({ sessionId, tick, busy }: { sessionId: string; tick: number; busy: boolean }) {
  const [changes, setChanges] = useState<FileChange[] | null>(null);
  const [checkpoints, setCheckpoints] = useState<CheckpointInfo[]>([]);
  const [picked, setPicked] = useState<string | null>(null);
  const [confirm, setConfirm] = useState<string | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [reload, setReload] = useState(0);

  usePoll(
    async (alive) => {
      try {
        const [c, cps] = await Promise.all([commands.changesList(sessionId), commands.checkpointsList(sessionId)]);
        if (!alive()) return;
        setChanges(c);
        setCheckpoints(cps);
        setPicked((p) => (p && c.some((x) => x.path === p) ? p : (c[0]?.path ?? null)));
      } catch (e) {
        if (alive()) setError(errorText(e));
      }
    },
    4000,
    [sessionId, tick, reload],
  );

  async function act(job: () => Promise<string | null>) {
    setError(null);
    setNote(null);
    try {
      setNote(await job());
    } catch (e) {
      setError(errorText(e));
    } finally {
      setConfirm(null);
      setReload((n) => n + 1);
    }
  }

  const current = changes?.find((c) => c.path === picked);
  const active = checkpoints.filter((c) => !c.undone);
  const disabledWhy = busy ? "Wait for the agent to finish first" : undefined;

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="max-h-[45%] shrink-0 overflow-y-auto border-b border-line">
        {changes && changes.length === 0 && (
          <p className="px-3 py-3 text-sm text-ink-faint">The agent hasn't changed any files in this chat yet.</p>
        )}
        <ul aria-label="Changed files">
          {changes?.map((c) => {
            const b = badge(c);
            return (
              <li key={c.path} className="flex items-center gap-2 px-3 py-1 aria-selected:bg-surface-3" aria-selected={c.path === picked}>
                <button type="button" onClick={() => setPicked(c.path)} className="min-w-0 flex-1 truncate text-left font-mono text-[12.5px]">
                  {c.path}
                </button>
                <span className={`shrink-0 text-xs ${b.cls}`}>{b.text}</span>
                {confirm === `file:${c.path}` ? (
                  <span className="flex shrink-0 gap-1">
                    <button
                      type="button"
                      onClick={() =>
                        void act(async () => {
                          await commands.changeRevert(sessionId, c.path);
                          return `Reverted ${c.path}.`;
                        })
                      }
                      className="rounded px-2 text-xs font-medium text-danger"
                    >
                      Revert {c.path.split("/").pop()}?
                    </button>
                    <button type="button" onClick={() => setConfirm(null)} className="rounded px-1 text-xs text-ink-muted">
                      No
                    </button>
                  </span>
                ) : (
                  <button
                    type="button"
                    disabled={busy}
                    title={disabledWhy}
                    onClick={() => setConfirm(`file:${c.path}`)}
                    className="shrink-0 rounded px-2 text-xs text-ink-muted hover:text-ink disabled:opacity-40"
                  >
                    Revert
                  </button>
                )}
              </li>
            );
          })}
        </ul>
      </div>

      <div className="flex min-h-0 flex-1 flex-col">
        {current &&
          (current.binary ? (
            <p className="px-3 py-3 text-sm text-ink-faint">{current.path} is a binary file; no diff to show.</p>
          ) : (
            <DiffView change={current} />
          ))}
      </div>

      <section aria-label="Checkpoints" className="max-h-[35%] shrink-0 overflow-y-auto border-t border-line px-3 py-2">
        <div className="flex items-center justify-between gap-2">
          <h3 className="text-sm font-medium">Checkpoints</h3>
          <button
            type="button"
            disabled={busy || active.length === 0}
            title={disabledWhy}
            onClick={() =>
              void act(async () => reportText(await commands.checkpointUndo(sessionId)))
            }
            className="h-7 rounded-md border border-line-strong px-2 text-xs disabled:opacity-40"
          >
            Undo last turn
          </button>
        </div>
        {checkpoints.length === 0 ? (
          <p className="mt-1 text-xs text-ink-faint">A checkpoint is saved before the agent's first change in each turn.</p>
        ) : (
          <ol className="mt-1 flex flex-col-reverse">
            {checkpoints.map((c) => (
              <li key={c.id} className={`flex items-center gap-2 py-1 text-xs ${c.undone ? "text-ink-faint line-through" : ""}`}>
                <span className="shrink-0 tabular-nums text-ink-faint">{new Date(c.createdAt ?? 0).toLocaleTimeString()}</span>
                <span className="min-w-0 flex-1 truncate" title={c.files.join("\n")}>
                  {c.label || "(no message)"} · {c.files.length} file{c.files.length === 1 ? "" : "s"}
                </span>
                {!c.undone &&
                  (confirm === `cp:${c.id}` ? (
                    <button
                      type="button"
                      onClick={() => void act(async () => reportText(await commands.checkpointRestore(sessionId, c.id)))}
                      className="shrink-0 font-medium text-danger"
                    >
                      Confirm restore
                    </button>
                  ) : (
                    <button
                      type="button"
                      disabled={busy}
                      title={disabledWhy ?? "Put every file back the way it was before this turn, undoing it and every later turn"}
                      onClick={() => setConfirm(`cp:${c.id}`)}
                      className="shrink-0 text-ink-muted hover:text-ink disabled:opacity-40"
                    >
                      Restore to before
                    </button>
                  ))}
              </li>
            ))}
          </ol>
        )}
        {note && (
          <p role="status" className="mt-1 text-xs text-ok">
            {note}
          </p>
        )}
        {error && (
          <p role="alert" className="mt-1 text-xs text-danger">
            {error}
          </p>
        )}
      </section>
    </div>
  );
}
