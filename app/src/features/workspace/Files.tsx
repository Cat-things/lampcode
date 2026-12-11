import { useState } from "react";
import { commands, type FileEntry } from "../../ipc/bindings";
import { errorText } from "../../lib/format";
import { usePoll } from "./usePoll";

function Folder({
  sessionId,
  dir,
  depth,
  tick,
  onOpen,
  openPath,
}: {
  sessionId: string;
  dir: string;
  depth: number;
  tick: number;
  onOpen: (path: string) => void;
  openPath: string | null;
}) {
  const [entries, setEntries] = useState<FileEntry[] | null>(null);
  const [open, setOpen] = useState<Record<string, boolean>>({});
  const [error, setError] = useState<string | null>(null);

  usePoll(
    async (alive) => {
      try {
        const list = await commands.projectFiles(sessionId, dir);
        if (alive()) setEntries(list);
      } catch (e) {
        if (alive()) setError(errorText(e));
      }
    },
    0,
    [sessionId, dir, tick],
  );

  if (error)
    return (
      <p role="alert" className="text-xs text-danger" style={{ paddingLeft: depth * 12 + 12 }}>
        {error}
      </p>
    );
  if (!entries) return null;
  if (entries.length === 0 && depth === 0) return <p className="px-3 py-2 text-sm text-ink-faint">This folder is empty.</p>;
  return (
    <ul role={depth === 0 ? "tree" : "group"} aria-label={depth === 0 ? "Project files" : undefined}>
      {entries.map((e) => (
        <li key={e.path} role="treeitem" aria-expanded={e.dir ? !!open[e.path] : undefined} aria-selected={e.path === openPath}>
          <button
            type="button"
            onClick={() => (e.dir ? setOpen((o) => ({ ...o, [e.path]: !o[e.path] })) : onOpen(e.path))}
            className="flex w-full items-center gap-1.5 truncate py-0.5 pr-2 text-left font-mono text-[12.5px] hover:bg-surface-2 aria-selected:bg-surface-3"
            style={{ paddingLeft: depth * 12 + 10 }}
            aria-selected={e.path === openPath}
          >
            <span aria-hidden className="w-3 shrink-0 text-ink-faint">
              {e.dir ? (open[e.path] ? "▾" : "▸") : ""}
            </span>
            <span className={`truncate ${e.dir ? "text-ink" : "text-ink-muted"}`}>{e.name}</span>
          </button>
          {e.dir && open[e.path] && (
            <Folder sessionId={sessionId} dir={e.path} depth={depth + 1} tick={tick} onOpen={onOpen} openPath={openPath} />
          )}
        </li>
      ))}
    </ul>
  );
}

/** Files tab: the project folder, `.gitignore` respected. Opening a file switches to the Editor. */
export function Files(props: { sessionId: string; tick: number; onOpen: (path: string) => void; openPath: string | null }) {
  return (
    <div className="h-full overflow-y-auto py-1">
      <Folder {...props} dir="" depth={0} />
    </div>
  );
}
