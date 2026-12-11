import { useState } from "react";
import type { Mode } from "../../ipc/bindings";

export const MODES: { value: Mode; label: string; hint: string }[] = [
  { value: "ask", label: "Ask", hint: "Every edit and command asks first" },
  { value: "acceptEdits", label: "Accept edits", hint: "Edits apply, commands ask" },
  { value: "plan", label: "Plan", hint: "Read-only: the agent writes a plan" },
  { value: "auto", label: "Auto", hint: "Edits and commands run, except the danger list" },
  { value: "yolo", label: "Yolo", hint: "Never asks, except for secret files" },
];

export const YOLO_WARNING =
  "In Yolo mode the agent edits files and runs any command without asking, including the ones on the danger list (deleting folders, force-pushing, publishing). It still asks before reading files that look like they hold secrets, and it can still only reach the hosts on your allowlist. Commands it runs are not limited by that allowlist.";

/** Permission mode picker for the composer. Switching to Yolo needs a confirmation. */
export function ModeSwitch({ mode, onChange }: { mode: Mode; onChange: (m: Mode) => void }) {
  const [confirming, setConfirming] = useState(false);
  const current = MODES.find((m) => m.value === mode) ?? MODES[0];
  return (
    <>
      <label className="sr-only" htmlFor="mode-switch">
        Permission mode
      </label>
      <select
        id="mode-switch"
        value={mode}
        title={current.hint}
        onChange={(e) => {
          const next = e.target.value as Mode;
          if (next === "yolo") setConfirming(true);
          else onChange(next);
        }}
        className={`h-8 rounded-md border bg-surface-2 px-2 text-sm ${mode === "yolo" ? "border-danger text-danger" : "border-line-strong"}`}
      >
        {MODES.map((m) => (
          <option key={m.value} value={m.value}>
            {m.label}
          </option>
        ))}
      </select>
      {confirming && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4" onMouseDown={() => setConfirming(false)}>
          <div
            role="alertdialog"
            aria-modal="true"
            aria-labelledby="yolo-title"
            aria-describedby="yolo-desc"
            onMouseDown={(e) => e.stopPropagation()}
            onKeyDown={(e) => e.key === "Escape" && setConfirming(false)}
            className="w-full max-w-md rounded-xl border border-danger/60 bg-surface-2 p-5 shadow-2xl"
          >
            <h2 id="yolo-title" className="text-base font-semibold text-danger">
              Turn on Yolo mode?
            </h2>
            <p id="yolo-desc" className="mt-2 text-ink-muted">
              {YOLO_WARNING}
            </p>
            <div className="mt-4 flex justify-end gap-2">
              <button type="button" autoFocus onClick={() => setConfirming(false)} className="h-8 rounded-md border border-line-strong px-3">
                Keep current mode
              </button>
              <button
                type="button"
                onClick={() => {
                  setConfirming(false);
                  onChange("yolo");
                }}
                className="h-8 rounded-md bg-danger px-3 font-medium text-night"
              >
                Turn on Yolo
              </button>
            </div>
          </div>
        </div>
      )}
    </>
  );
}
