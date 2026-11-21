import { useEffect, useState } from "react";
import type { CeptionKind } from "../../ipc/bindings";
import { useSettings } from "../../settings/SettingsProvider";

/** Exact copy from the spec. Do not reword. */
export const CEPTION_TITLE = "Provider-ception detected.";
export const CEPTION_BODY =
  "LampCode asked ScoutCode who asked OpenCode who asked LampCode. Nobody is doing the work. Aborting before the GPUs unionize.";
export const TURTLES_TOAST = "🏆 Turtles all the way down";
export const TURTLES_ID = "turtles";
/** How long the achievement toast stays up. */
export const TURTLES_TOAST_MS = 6000;

const NODES = ["LampCode", "ScoutCode", "OpenCode", "LampCode"];

export function usePrefersReducedMotion(): boolean {
  const query = "(prefers-reduced-motion: reduce)";
  const [reduced, setReduced] = useState(() => (typeof window !== "undefined" ? !!window.matchMedia?.(query).matches : false));
  useEffect(() => {
    const mq = window.matchMedia?.(query);
    if (!mq) return;
    const onChange = () => setReduced(mq.matches);
    onChange();
    mq.addEventListener?.("change", onChange);
    return () => mq.removeEventListener?.("change", onChange);
  }, []);
  return reduced;
}

/** The chain drawn as a loop. A dot circles it, unless the user asked for reduced motion. */
export function LoopDiagram({ animated }: { animated: boolean }) {
  const xs = [50, 150, 250, 350];
  return (
    <svg
      role="img"
      aria-label={`Request chain: ${NODES.join(" to ")}`}
      data-testid="loop-diagram"
      data-animated={animated ? "true" : "false"}
      viewBox="0 0 400 90"
      className="mx-auto h-24 w-full max-w-md"
    >
      <path d="M50 30 H350" stroke="var(--line-strong)" strokeWidth="2" fill="none" />
      <path d="M350 30 V70 H50 V30" stroke="var(--danger)" strokeWidth="2" strokeDasharray="4 4" fill="none" />
      {xs.map((x, i) => (
        <g key={i}>
          <circle cx={x} cy={30} r={9} fill="var(--surface-3)" stroke="var(--line-strong)" />
          <text x={x} y={16} textAnchor="middle" fontSize="10" fill="var(--ink-muted)">
            {NODES[i]}
          </text>
        </g>
      ))}
      <circle className={animated ? "ception-dot" : undefined} cx={animated ? 50 : 350} cy={30} r={5} fill="var(--beam)" />
    </svg>
  );
}

/** Dramatic error card for the recursion guard, plus the one-time hidden achievement toast. */
export function ProviderCeptionCard({ kind, hops }: { kind: CeptionKind; hops: number }) {
  const reduced = usePrefersReducedMotion();
  const { settings, update } = useSettings();
  const [toast, setToast] = useState(false);
  const seen = settings.achievements.includes(TURTLES_ID);

  useEffect(() => {
    if (seen) return;
    setToast(true);
    void update({ achievements: [...settings.achievements, TURTLES_ID] });
    // Shown once: `seen` flips after the save, which must not re-trigger this.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    if (!toast) return;
    const t = window.setTimeout(() => setToast(false), TURTLES_TOAST_MS);
    return () => window.clearTimeout(t);
  }, [toast]);

  return (
    <>
      <section role="alert" className="rounded-lg border border-danger/50 bg-surface-2 px-5 py-4">
        <h2 className="text-base font-semibold text-danger">{CEPTION_TITLE}</h2>
        <p className="mt-1">{CEPTION_BODY}</p>
        <LoopDiagram animated={!reduced} />
        <p className="text-ink-muted">
          {kind === "loop" ? "The request had already passed through this LampCode." : "That is more than 3 agent backends deep."} (hop{" "}
          {hops})
        </p>
      </section>
      {toast && (
        <div role="status" className="fixed bottom-6 right-6 z-50 rounded-lg border border-line-strong bg-surface-3 px-4 py-3 shadow-xl">
          {TURTLES_TOAST}
        </div>
      )}
    </>
  );
}
