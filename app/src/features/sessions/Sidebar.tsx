import { useEffect, useState } from "react";
import { commands, type SearchHit, type SessionSummary_Serialize as SessionSummary } from "../../ipc/bindings";
import { errorText } from "../../lib/format";
import { ContextMenu } from "../../lib/ContextMenu";
import { IconFolder, IconMore, IconPlus, IconSearch } from "../../lib/icons";
import { useAppData } from "../../state/AppData";
import { dropDraft } from "../chat/drafts";
import { useActivity } from "../chat/live";

export function useSessionSearch(query: string) {
  const [hits, setHits] = useState<SearchHit[] | null>(null);
  useEffect(() => {
    if (!query.trim()) {
      setHits(null);
      return;
    }
    let alive = true;
    const t = window.setTimeout(() => {
      commands.sessionsSearch(query).then(
        (h) => alive && setHits(h),
        () => alive && setHits([]),
      );
    }, 150);
    return () => {
      alive = false;
      window.clearTimeout(t);
    };
  }, [query]);
  return hits;
}

/** Projects with their sessions nested underneath, plus loose chats. */
/** Shows which chats have a turn running, and which wait for the user. */
function Activity({ id }: { id: string }) {
  const state = useActivity(id);
  if (!state) return null;
  const waiting = state === "approval";
  return (
    <span className={`ml-1 shrink-0 text-xs ${waiting ? "font-medium text-beam" : "text-ink-faint"}`} title={waiting ? "The agent needs your approval" : "The agent is working"}>
      {waiting ? "Approve" : "Working"}
    </span>
  );
}

export function Sidebar() {
  const { projects, sessions: all, view, setView, newChat, reloadSessions } = useAppData();
  const [query, setQuery] = useState("");
  const [menu, setMenu] = useState<{ session: SessionSummary; x: number; y: number } | null>(null);
  const [renaming, setRenaming] = useState<string | null>(null);
  const sessions = all.filter((s) => !s.temporary);
  const [error, setError] = useState<string | null>(null);
  const hits = useSessionSearch(query);
  const current = view.kind === "chat" ? view.sessionId : null;

  async function openFolder() {
    setError(null);
    try {
      const p = await commands.projectPick();
      if (p) {
        await reloadSessions();
        newChat(p.id);
      }
    } catch (e) {
      setError(errorText(e));
    }
  }

  /** Close the menu, do it, and show the result. */
  async function act(job: () => Promise<unknown>) {
    setMenu(null);
    setError(null);
    try {
      await job();
      await reloadSessions();
    } catch (e) {
      setError(errorText(e));
    }
  }
  async function remove(s: SessionSummary) {
    await commands.sessionDelete(s.id);
    dropDraft(s.id);
    if (current === s.id) newChat(s.projectId);
  }
  function rename(s: SessionSummary, title: string) {
    // Enter also blurs the box: only the first of the two counts.
    if (renaming !== s.id) return;
    setRenaming(null);
    const t = title.trim();
    if (t && t !== s.title) void act(() => commands.sessionRename(s.id, t));
  }

  const pinned = sessions.filter((s) => s.pinned);
  const unpinned = sessions.filter((s) => !s.pinned);
  const loose = unpinned.filter((s) => !s.projectId || !projects.some((p) => p.id === s.projectId));

  const item = (s: SessionSummary) => renaming === s.id ? (
    <li key={s.id}>
      <input
        autoFocus
        aria-label="Chat title"
        defaultValue={s.title}
        maxLength={200}
        onFocus={(e) => e.currentTarget.select()}
        onBlur={(e) => rename(s, e.currentTarget.value)}
        onKeyDown={(e) => {
          if (e.nativeEvent.isComposing) return;
          if (e.key === "Enter") rename(s, e.currentTarget.value);
          else if (e.key === "Escape") setRenaming(null);
        }}
        className="h-7 w-full rounded-md border border-beam/60 bg-night px-2 outline-none"
      />
    </li>
  ) : (
    <li
      key={s.id}
      className="group flex items-center"
      onContextMenu={(e) => {
        e.preventDefault();
        setMenu({ session: s, x: e.clientX, y: e.clientY });
      }}
    >
      <button
        type="button"
        aria-current={current === s.id ? "page" : undefined}
        onClick={() => setView({ kind: "chat", sessionId: s.id, projectId: s.projectId })}
        className="min-w-0 flex-1 truncate rounded-md px-2 py-1 text-left text-ink-muted hover:bg-surface-2 hover:text-ink aria-[current=page]:bg-surface-3 aria-[current=page]:text-ink"
      >
        {s.title || "Untitled chat"}
      </button>
      <Activity id={s.id} />
      <button
        type="button"
        aria-label={`Options for ${s.title || "Untitled chat"}`}
        aria-haspopup="menu"
        onClick={(e) => {
          const r = e.currentTarget.getBoundingClientRect();
          setMenu({ session: s, x: r.left, y: r.bottom + 4 });
        }}
        className="ml-0.5 rounded p-1 text-ink-faint opacity-0 group-hover:opacity-100 hover:text-ink focus-visible:opacity-100"
      >
        <IconMore size={14} />
      </button>
    </li>
  );

  return (
    <aside aria-label="Projects and chats" className="flex w-64 shrink-0 flex-col border-r border-line bg-surface-1">
      <div className="flex gap-1.5 p-2">
        <button
          type="button"
          onClick={() => newChat(view.kind === "chat" ? view.projectId : null)}
          className="flex h-8 flex-1 items-center gap-2 rounded-md bg-surface-3 px-2.5 hover:text-ink"
        >
          <IconPlus size={16} /> New chat
        </button>
        <button
          type="button"
          onClick={openFolder}
          aria-label="Open project folder"
          title="Open project folder"
          className="flex h-8 w-8 items-center justify-center rounded-md border border-line-strong text-ink-muted hover:text-ink"
        >
          <IconFolder size={16} />
        </button>
      </div>
      <div className="relative px-2">
        <IconSearch size={14} className="pointer-events-none absolute top-2.5 left-4 text-ink-faint" />
        <input
          id="sidebar-search"
          type="search"
          aria-label="Search chats"
          placeholder="Search chats"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          className="h-8 w-full rounded-md border border-line bg-night pr-2 pl-7"
        />
      </div>
      {error && (
        <p role="alert" className="px-3 pt-2 text-xs text-danger">
          {error}
        </p>
      )}
      <nav aria-label="Chats" className="min-h-0 flex-1 overflow-y-auto p-2">
        {hits ? (
          <ul aria-label="Search results" className="flex flex-col gap-0.5">
            {hits.length === 0 && <li className="px-2 py-1 text-ink-faint">No matches.</li>}
            {hits.map((h) => (
              <li key={h.sessionId}>
                <button
                  type="button"
                  onClick={() => {
                    const s = sessions.find((x) => x.id === h.sessionId);
                    setView({ kind: "chat", sessionId: h.sessionId, projectId: s?.projectId ?? null });
                  }}
                  className="w-full rounded-md px-2 py-1 text-left hover:bg-surface-2"
                >
                  <span className="block truncate">{h.title || "Untitled chat"}</span>
                  <span className="block truncate text-xs text-ink-faint">{h.snippet}</span>
                </button>
              </li>
            ))}
          </ul>
        ) : (
          <>
            {pinned.length > 0 && (
              <section aria-label="Pinned chats" className="mb-3">
                <p className="px-2 py-1 text-xs text-ink-faint">Pinned</p>
                <ul className="flex flex-col gap-0.5">{pinned.map(item)}</ul>
              </section>
            )}
            {projects.map((p) => (
              <section key={p.id} aria-label={`Project ${p.name}`} className="mb-3">
                <div className="group flex items-center gap-1.5 px-2 py-1">
                  <IconFolder size={14} className="text-ink-faint" />
                  <span className="min-w-0 flex-1 truncate font-medium" title={p.path}>
                    {p.name}
                  </span>
                  <button
                    type="button"
                    aria-label={`New chat in ${p.name}`}
                    onClick={() => newChat(p.id)}
                    className="rounded p-0.5 text-ink-faint opacity-0 group-hover:opacity-100 hover:text-ink focus-visible:opacity-100"
                  >
                    <IconPlus size={14} />
                  </button>
                </div>
                <ul className="ml-3 flex flex-col gap-0.5 border-l border-line pl-1.5">
                  {unpinned.filter((s) => s.projectId === p.id).map(item)}
                </ul>
              </section>
            ))}
            {loose.length > 0 && (
              <section aria-label="Chats without a project">
                {projects.length > 0 && <p className="px-2 py-1 text-xs text-ink-faint">Other chats</p>}
                <ul className="flex flex-col gap-0.5">{loose.map(item)}</ul>
              </section>
            )}
            {sessions.length === 0 && projects.length === 0 && (
              <p className="px-2 py-1 text-ink-faint">No chats yet. Open a project folder or just start typing.</p>
            )}
          </>
        )}
      </nav>
      {menu && (
        <ContextMenu
          label={`${menu.session.title || "Untitled chat"} options`}
          x={menu.x}
          y={menu.y}
          onClose={() => setMenu(null)}
          items={[
            {
              label: "Rename",
              run: () => {
                setRenaming(menu.session.id);
                setMenu(null);
              },
            },
            {
              label: menu.session.pinned ? "Unpin" : "Pin",
              run: () => void act(() => commands.sessionPin(menu.session.id, !menu.session.pinned)),
            },
            { label: "Delete", run: () => void act(() => remove(menu.session)) },
          ]}
        />
      )}
    </aside>
  );
}
