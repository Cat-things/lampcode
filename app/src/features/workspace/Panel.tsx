import { useState, type KeyboardEvent } from "react";
import { commands } from "../../ipc/bindings";
import { Changes } from "./Changes";
import { Editor } from "./Editor";
import { Files } from "./Files";
import { Terminal } from "./Terminal";
import { Todo } from "./Todo";

export const TABS = ["terminal", "changes", "files", "editor", "todo"] as const;
export type Tab = (typeof TABS)[number];
const LABEL: Record<Tab, string> = { terminal: "Terminal", changes: "Changes", files: "Files", editor: "Editor", todo: "Todo" };

/**
 * The right workspace panel (spec 4): the agent's terminal, its changes and checkpoints, the
 * project's files, a quick editor, and the agent's todo list. Docked next to the chat, or on
 * its own in a pop-out window (`standalone`).
 */
export function Panel({
  sessionId,
  tick,
  busy,
  standalone = false,
  onClose,
}: {
  sessionId: string | null;
  tick: number;
  busy: boolean;
  standalone?: boolean;
  onClose?: () => void;
}) {
  const [tab, setTab] = useState<Tab>("changes");
  const [openPath, setOpenPath] = useState<string | null>(null);

  function onTabKey(e: KeyboardEvent) {
    const i = TABS.indexOf(tab);
    const next = e.key === "ArrowRight" ? (i + 1) % TABS.length : e.key === "ArrowLeft" ? (i - 1 + TABS.length) % TABS.length : -1;
    if (next < 0) return;
    e.preventDefault();
    setTab(TABS[next]);
    document.getElementById(`ws-tab-${TABS[next]}`)?.focus();
  }

  return (
    <aside aria-label="Workspace" className="flex h-full min-h-0 flex-col bg-surface-1">
      <div className="flex h-11 shrink-0 items-center border-b border-line pl-1">
        <div role="tablist" aria-label="Workspace tabs" className="flex min-w-0 flex-1 overflow-x-auto" onKeyDown={onTabKey}>
          {TABS.map((t) => (
            <button
              key={t}
              id={`ws-tab-${t}`}
              type="button"
              role="tab"
              aria-selected={tab === t}
              aria-controls="ws-tabpanel"
              tabIndex={tab === t ? 0 : -1}
              onClick={() => setTab(t)}
              className="h-11 shrink-0 border-b-2 border-transparent px-3 text-sm text-ink-muted hover:text-ink aria-selected:border-beam aria-selected:text-ink"
            >
              {LABEL[t]}
            </button>
          ))}
        </div>
        {!standalone && sessionId && (
          <button
            type="button"
            title="Open in its own window"
            aria-label="Pop out the workspace"
            onClick={() => void commands.panelPopOut(sessionId)}
            className="h-8 w-8 shrink-0 rounded-md text-ink-muted hover:bg-surface-2 hover:text-ink"
          >
            ↗
          </button>
        )}
        {onClose && (
          <button
            type="button"
            title="Close (Ctrl+J)"
            aria-label="Close the workspace"
            onClick={onClose}
            className="mr-1 h-8 w-8 shrink-0 rounded-md text-ink-muted hover:bg-surface-2 hover:text-ink"
          >
            ×
          </button>
        )}
      </div>
      <div id="ws-tabpanel" role="tabpanel" aria-labelledby={`ws-tab-${tab}`} className="min-h-0 flex-1">
        {!sessionId ? (
          <p className="px-3 py-3 text-sm text-ink-faint">Send a message to start. The agent's terminal, changes and files show up here.</p>
        ) : (
          <>
            {/* The terminal stays mounted so switching tabs keeps its scrollback. */}
            <div className={tab === "terminal" ? "h-full" : "hidden"}>
              <Terminal sessionId={sessionId} tick={tick} />
            </div>
            {tab === "changes" && <Changes sessionId={sessionId} tick={tick} busy={busy} />}
            {tab === "files" && (
              <Files
                sessionId={sessionId}
                tick={tick}
                openPath={openPath}
                onOpen={(p) => {
                  setOpenPath(p);
                  setTab("editor");
                }}
              />
            )}
            {tab === "editor" && <Editor sessionId={sessionId} path={openPath} />}
            {tab === "todo" && <Todo sessionId={sessionId} tick={tick} />}
          </>
        )}
      </div>
    </aside>
  );
}
