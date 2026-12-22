import { type ReactNode, useEffect, useMemo, useRef, useState } from "react";
import type { DraftInfo, ModelRef } from "../../ipc/bindings";
import { IconPlus, IconSend, IconStop } from "../../lib/icons";
import { ModelPicker } from "../models/ModelPicker";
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
}: {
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
  const [text, setText] = useState("");
  const [active, setActive] = useState(0);
  const [dismissed, setDismissed] = useState(false);
  const area = useRef<HTMLTextAreaElement>(null);

  useEffect(() => {
    const el = area.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${Math.min(el.scrollHeight, 240)}px`;
  }, [text]);

  useEffect(() => {
    area.current?.focus();
  }, []);

  const typed = /^\/([\w-]*)$/.exec(text)?.[1]?.toLowerCase();
  const matches = useMemo(
    () => (typed === undefined || dismissed ? [] : commands.filter((c) => c.name.startsWith(typed))),
    [typed, dismissed, commands],
  );
  const open = matches.length > 0;
  const current = matches[Math.min(active, matches.length - 1)];

  function change(t: string) {
    setText(t);
    setActive(0);
    setDismissed(false);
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
          aria-label="Commands"
          className="absolute inset-x-0 bottom-full z-20 mb-2 max-h-72 overflow-y-auto rounded-xl border border-line-strong bg-surface-2 p-1 shadow-2xl"
        >
          {matches.map((c) => (
            <li
              key={c.name}
              id={`slash-${c.name}`}
              role="option"
              aria-selected={c === current}
              ref={(el) => {
                if (c === current) el?.scrollIntoView?.({ block: "nearest" });
              }}
              // Keep the focus in the text box.
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => choose(c)}
              className="flex cursor-pointer items-baseline gap-3 rounded-md px-3 py-1.5 hover:bg-surface-3 aria-selected:bg-surface-3"
            >
              <span className="shrink-0 font-mono text-[13px]">
                /{c.name}
                {c.args && <span className="text-ink-faint"> {c.args}</span>}
              </span>
              <span className="truncate text-sm text-ink-muted">{c.description}</span>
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
        aria-activedescendant={open ? `slash-${current.name}` : undefined}
        placeholder={
          busy
            ? "Enter to queue, Alt+Enter to steer the agent now."
            : model
              ? "Ask anything, or type / for commands."
              : "Pick a model first."
        }
        onChange={(e) => change(e.target.value)}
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
            setActive((a) => (a + step + matches.length) % matches.length);
          } else if (open && (e.key === "Tab" || (e.key === "Enter" && !e.shiftKey))) {
            e.preventDefault();
            choose(current);
          } else if (open && e.key === "Escape") {
            e.preventDefault();
            setDismissed(true);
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
