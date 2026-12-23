import { useEffect, useRef } from "react";

/** A menu at a point of the window. Gives the focus back when it closes. */
export function ContextMenu({ label, x, y, items, onClose }: { label: string; x: number; y: number; items: { label: string; run: () => void }[]; onClose: () => void }) {
  const ref = useRef<HTMLDivElement>(null);
  const close = useRef(onClose);
  close.current = onClose;
  useEffect(() => {
    const before = document.activeElement as HTMLElement | null;
    ref.current?.querySelector<HTMLButtonElement>("button")?.focus();
    const outside = (e: MouseEvent) => {
      if (!ref.current?.contains(e.target as Node)) close.current();
    };
    window.addEventListener("mousedown", outside);
    return () => {
      window.removeEventListener("mousedown", outside);
      // Not when the chosen action already moved it.
      if (document.activeElement === document.body) before?.focus?.();
    };
  }, []);
  return (
    <div
      ref={ref}
      role="menu"
      aria-label={label}
      style={{ left: x, top: Math.min(y, Math.max(0, window.innerHeight - items.length * 34 - 16)) }}
      onKeyDown={(e) => {
        const btns = [...(ref.current?.querySelectorAll<HTMLButtonElement>("button") ?? [])];
        const i = btns.indexOf(document.activeElement as HTMLButtonElement);
        if (e.key === "Escape") onClose();
        if (e.key === "ArrowDown") btns[(i + 1) % btns.length]?.focus();
        if (e.key === "ArrowUp") btns[(i - 1 + btns.length) % btns.length]?.focus();
      }}
      className="fixed z-50 min-w-40 rounded-lg border border-line-strong bg-surface-2 p-1 shadow-xl"
    >
      {items.map((it) => (
        <button key={it.label} role="menuitem" type="button" onClick={it.run} className="block w-full rounded-md px-3 py-1.5 text-left hover:bg-surface-3 focus:bg-surface-3">
          {it.label}
        </button>
      ))}
    </div>
  );
}
