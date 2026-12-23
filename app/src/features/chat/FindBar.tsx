import { type RefObject, useEffect, useRef, useState } from "react";
import { IconChevron } from "../../lib/icons";
import { findRanges } from "./find";

const ALL = "chat-find";
const CURRENT = "chat-find-current";

function mark(ranges: Range[], current: Range | undefined) {
  // Older web views have no highlight registry: the match is still scrolled to and counted.
  if (typeof CSS === "undefined" || !CSS.highlights || typeof Highlight === "undefined") return;
  CSS.highlights.set(ALL, new Highlight(...ranges.filter((r) => r !== current)));
  CSS.highlights.set(CURRENT, current ? new Highlight(current) : new Highlight());
}

/** Ctrl+F in a chat. `content` changes when the transcript does; `focus` on every Ctrl+F. */
export function FindBar({ root, content, focus, onClose }: { root: RefObject<HTMLElement | null>; content: unknown; focus: number; onClose: () => void }) {
  const [query, setQuery] = useState("");
  const [ranges, setRanges] = useState<Range[]>([]);
  const [at, setAt] = useState(0);
  const input = useRef<HTMLInputElement>(null);

  useEffect(() => input.current?.select(), [focus]);

  useEffect(() => setAt(0), [query]);
  useEffect(() => {
    const t = window.setTimeout(() => setRanges(root.current ? findRanges(root.current, query) : []), 80);
    return () => window.clearTimeout(t);
  }, [root, query, content]);

  const i = ranges.length ? Math.min(at, ranges.length - 1) : -1;
  useEffect(() => {
    const current = ranges[i];
    mark(ranges, current);
    current?.startContainer.parentElement?.scrollIntoView?.({ block: "center" });
  }, [ranges, i]);
  useEffect(() => () => mark([], undefined), []);

  const step = (n: number) => ranges.length && setAt((i + n + ranges.length) % ranges.length);
  const count = !query ? "" : ranges.length ? `${i + 1} of ${ranges.length}` : "No matches";
  const button = "flex h-7 w-7 items-center justify-center rounded text-ink-muted hover:bg-surface-3 hover:text-ink disabled:opacity-40";
  return (
    <div
      role="search"
      aria-label="Find in chat"
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          e.stopPropagation();
          onClose();
        }
      }}
      className="absolute top-13 right-4 z-20 flex items-center gap-1 rounded-lg border border-line-strong bg-surface-2 p-1 shadow-xl"
    >
      <input
        ref={input}
        autoFocus
        aria-label="Find in this chat"
        placeholder="Find in this chat"
        value={query}
        onChange={(e) => setQuery(e.target.value)}
        onKeyDown={(e) => {
          if (e.key !== "Enter") return;
          e.preventDefault();
          step(e.shiftKey ? -1 : 1);
        }}
        className="h-7 w-48 rounded bg-transparent px-2 outline-none placeholder:text-ink-faint"
      />
      <span role="status" className="min-w-18 text-right text-xs text-ink-muted">
        {count}
      </span>
      <button type="button" aria-label="Previous match" title="Previous (Shift+Enter)" disabled={!ranges.length} onClick={() => step(-1)} className={button}>
        <IconChevron size={16} className="-rotate-90" />
      </button>
      <button type="button" aria-label="Next match" title="Next (Enter)" disabled={!ranges.length} onClick={() => step(1)} className={button}>
        <IconChevron size={16} className="rotate-90" />
      </button>
      <button type="button" aria-label="Close" title="Close (Esc)" onClick={onClose} className={button}>
        <span aria-hidden="true">×</span>
      </button>
    </div>
  );
}
