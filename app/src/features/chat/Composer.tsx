import { type ReactNode, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { DraftInfo, ModelRef } from "../../ipc/bindings";
import { IconPlus, IconSend, IconStop } from "../../lib/icons";
import { ModelPicker } from "../models/ModelPicker";
import { setDraftText, useDraftText } from "./drafts";
import { insertMention, matchPaths, mentionAt } from "./mentions";
import type { SlashCommand } from "./slash";

export function Composer({
  model,
  onModel,
  busy,
  onSend,
  onSteer,
  onCancel,
  extra,
  meter,
  commands,
  attachments,
  onAttach,
  onPasteImage,
  onRemoveAttachment,
  pickModel,
  draftKey,
  history,
  listPaths,
}: {
  /** Which chat's unsent text this is. */
  draftKey: string;
  /** What the user sent in this chat, newest first: Up brings it back. */
  history: string[];
  /** The project's files for `@`; none in a chat without a project. */
  listPaths?: () => Promise<string[]>;
  extra?: ReactNode;
  meter?: ReactNode;
  model: ModelRef | null;
  onModel: (m: ModelRef) => void;
  busy: boolean;
  /** Return false to keep the text in the box. */
  onSend: (text: string) => boolean;
  /** Alt+Enter while the agent works. */
  onSteer: (text: string) => void;
  onCancel: () => void;
  commands: SlashCommand[];
  attachments: DraftInfo[];
  onAttach: () => void;
  onPasteImage: (file: File) => void;
  onRemoveAttachment: (id: string) => void;
  /** Opens the model picker when it changes. */
  pickModel: number;
}) {
  const text = useDraftText(draftKey);
  const [active, setActive] = useState(0);
  const [dismissed, setDismissed] = useState(false);
  const [caret, setCaret] = useState(0);
  const [paths, setPaths] = useState<string[]>([]);
  /** Where the `@` is whose list was closed with Esc. */
  const [closedAt, setClosedAt] = useState<number | null>(null);
  /** Which history entry is in the box, -1 for the user's own text. */
  const [recalled, setRecalled] = useState(-1);
  const moveCaret = useRef<number | null>(null);
  const area = useRef<HTMLTextAreaElement>(null);

  useEffect(() => {
    const el = area.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${Math.min(el.scrollHeight, 240)}px`;
  }, [text]);

  // A new chat gets its id while its first turn runs: an approval may have the focus by then.
  const running = useRef(busy);
  running.current = busy;
  useEffect(() => {
    if (!running.current) area.current?.focus();
    setActive(0);
    setDismissed(false);
    setClosedAt(null);
    setRecalled(-1);
  }, [draftKey]);

  useLayoutEffect(() => {
    if (moveCaret.current === null) return;
    area.current?.setSelectionRange(moveCaret.current, moveCaret.current);
    setCaret(moveCaret.current);
    moveCaret.current = null;
  }, [text]);

  const typed = /^\/([\w-]*)$/.exec(text)?.[1]?.toLowerCase();
  const matches = useMemo(
    () => (typed === undefined || dismissed ? [] : commands.filter((c) => c.name.startsWith(typed))),
    [typed, dismissed, commands],
  );
  const mention = listPaths ? mentionAt(text, Math.min(caret, text.length)) : null;
  const mentioning = !!mention;
  useEffect(() => {
    if (!mentioning || !listPaths) {
      setClosedAt(null);
      return;
    }
    let alive = true;
    listPaths().then(
      (p) => alive && setPaths(p ?? []),
      () => {},
    );
    return () => {
      alive = false;
    };
  }, [mentioning, listPaths]);
  const query = mention && mention.start !== closedAt ? mention.query : null;
  const files = useMemo(() => (query === null ? [] : matchPaths(paths, query)), [query, paths]);

  const options = matches.length
    ? matches.map((c) => ({ id: `slash-${c.name}`, name: `/${c.name}`, args: c.args, hint: c.description, run: () => choose(c) }))
    : files.map((p) => ({ id: `mention-${p}`, name: p, args: undefined, hint: "", run: () => pick(p) }));
  const open = options.length > 0;
  const current = options[Math.min(active, options.length - 1)];

  function change(t: string) {
    setDraftText(draftKey, t);
    setActive(0);
    setDismissed(false);
    setRecalled(-1);
  }
  function pick(path: string) {
    if (!mention) return;
    const next = insertMention(text, mention, path);
    moveCaret.current = next.caret;
    change(next.text);
    area.current?.focus();
  }
  function recall(i: number) {
    const t = i < 0 ? "" : history[i];
    moveCaret.current = t.length;
    change(t);
    setRecalled(i);
  }

  const hasContent = text.trim().length > 0 || attachments.length > 0;
  const canSend = hasContent && (!!model || text.trim().startsWith("/"));
  function submit(value = text) {
    if (!canSend) return;
    if (onSend(value)) change("");
  }
  function choose(c: SlashCommand) {
    if (c.args) {
      change(`/${c.name} `);
      area.current?.focus();
    } else submit(`/${c.name}`);
  }

  return (
    <form
      aria-label="Message"
      onSubmit={(e) => {
        e.preventDefault();
        submit();
      }}
      className="relative rounded-2xl border border-line-strong bg-surface-1 p-2 focus-within:border-beam/60"
    >
      {open && (
        <ul
          id="slash-list"
          role="listbox"
          aria-label={matches.length ? "Commands" : "Project files"}
          className="absolute inset-x-0 bottom-full z-20 mb-2 max-h-72 overflow-y-auto rounded-xl border border-line-strong bg-surface-2 p-1 shadow-2xl"
        >
          {options.map((c) => (
            <li
              key={c.id}
              id={c.id}
              role="option"
              aria-selected={c === current}
              ref={(el) => {
                if (c === current) el?.scrollIntoView?.({ block: "nearest" });
              }}
              // Keep the focus in the text box.
              onMouseDown={(e) => e.preventDefault()}
              onClick={c.run}
              className="flex cursor-pointer items-baseline gap-3 rounded-md px-3 py-1.5 hover:bg-surface-3 aria-selected:bg-surface-3"
            >
              <span className={`font-mono text-[13px] ${c.hint ? "shrink-0" : "truncate"}`}>
                {c.name}
                {c.args && <span className="text-ink-faint"> {c.args}</span>}
              </span>
              {c.hint && <span className="truncate text-sm text-ink-muted">{c.hint}</span>}
            </li>
          ))}
        </ul>
      )}
      {attachments.length > 0 && (
        <ul aria-label="Attachments" className="flex flex-wrap gap-1.5 px-1 pb-1.5">
          {attachments.map((a) => (
            <li key={a.id} className="flex max-w-64 items-center gap-1 rounded-md border border-line-strong bg-surface-2 py-0.5 pr-1 pl-2 text-xs">
              <span className="truncate">{a.name}</span>
              {a.truncated && <span className="shrink-0 text-ink-faint">start only</span>}
              <button
                type="button"
                aria-label={`Remove ${a.name}`}
                onClick={() => onRemoveAttachment(a.id)}
                className="flex h-5 w-5 shrink-0 items-center justify-center rounded text-ink-muted hover:bg-surface-3 hover:text-ink"
              >
                <span aria-hidden="true">×</span>
              </button>
            </li>
          ))}
        </ul>
      )}
      <label htmlFor="composer" className="sr-only">
        Message
      </label>
      <textarea
        id="composer"
        ref={area}
        rows={1}
        value={text}
        aria-controls={open ? "slash-list" : undefined}
        aria-activedescendant={open ? current.id : undefined}
        placeholder={
          busy
            ? "Enter to queue, Alt+Enter to steer the agent now."
            : model
              ? listPaths
                ? "Ask anything. Type / for commands, @ for files."
                : "Ask anything, or type / for commands."
              : "Pick a model first."
        }
        onChange={(e) => {
          setCaret(e.target.selectionStart);
          change(e.target.value);
        }}
        onSelect={(e) => setCaret(e.currentTarget.selectionStart)}
        onPaste={(e) => {
          const images = [...(e.clipboardData?.files ?? [])].filter((f) => f.type.startsWith("image/"));
          if (!images.length) return;
          e.preventDefault();
          images.forEach(onPasteImage);
        }}
        onKeyDown={(e) => {
          if (e.nativeEvent.isComposing) return;
          if (open && (e.key === "ArrowDown" || e.key === "ArrowUp")) {
            e.preventDefault();
            const step = e.key === "ArrowDown" ? 1 : -1;
            setActive((a) => (Math.min(a, options.length - 1) + step + options.length) % options.length);
          } else if (open && (e.key === "Tab" || (e.key === "Enter" && !e.shiftKey))) {
            e.preventDefault();
            current.run();
          } else if (open && e.key === "Escape") {
            e.preventDefault();
            if (matches.length) setDismissed(true);
            else setClosedAt(mention?.start ?? null);
          } else if (e.key === "ArrowUp" && !e.shiftKey && !e.altKey && (text === "" || recalled >= 0) && recalled + 1 < history.length && !text.slice(0, e.currentTarget.selectionStart).includes("\n")) {
            e.preventDefault();
            recall(recalled + 1);
          } else if (e.key === "ArrowDown" && !e.shiftKey && !e.altKey && recalled >= 0 && !text.slice(e.currentTarget.selectionEnd).includes("\n")) {
            e.preventDefault();
            recall(recalled - 1);
          } else if (e.key === "Enter" && e.altKey && busy) {
            e.preventDefault();
            if (!text.trim()) return;
            onSteer(text);
            change("");
          } else if (e.key === "Enter" && !e.shiftKey) {
            e.preventDefault();
            submit();
          } else if (e.key === "Escape" && busy) {
            e.preventDefault();
            onCancel();
          }
        }}
        className="block max-h-60 w-full resize-none bg-transparent px-2 py-1.5 outline-none placeholder:text-ink-faint"
      />
      <div className="mt-1 flex items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          <button
            type="button"
            onClick={onAttach}
            aria-label="Attach files"
            title="Attach files (you can also drop or paste them)"
            className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg text-ink-muted hover:bg-surface-3 hover:text-ink"
          >
            <IconPlus />
          </button>
          <ModelPicker value={model} onChange={onModel} openSignal={pickModel} />
          {extra}
        </div>
        <div className="flex shrink-0 items-center gap-2">
          {meter}
          {busy && (
            <button
              type="button"
              onClick={onCancel}
              aria-label="Stop (Esc)"
              title="Stop (Esc)"
              className="flex h-8 w-8 items-center justify-center rounded-lg bg-surface-3 hover:text-danger"
            >
              <IconStop />
            </button>
          )}
          {(!busy || hasContent) && (
            <button
              type="submit"
              disabled={!canSend}
              aria-label={busy ? "Queue" : "Send"}
              title={busy ? "Queue: sent when this turn ends" : "Send"}
              className="flex h-8 w-8 items-center justify-center rounded-lg bg-beam text-beam-ink disabled:opacity-40"
            >
              <IconSend />
            </button>
          )}
        </div>
      </div>
    </form>
  );
}
