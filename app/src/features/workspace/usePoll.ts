import { useEffect, useRef } from "react";

/**
 * Run `load` now, whenever `deps` change, and every `everyMs` while mounted (0: no timer).
 * Calls that resolve after unmount or after a newer call are ignored by the caller's `alive`.
 */
export function usePoll(load: (alive: () => boolean) => Promise<void> | void, everyMs: number, deps: unknown[]) {
  const ref = useRef(load);
  ref.current = load;
  useEffect(() => {
    let live = true;
    const alive = () => live;
    void ref.current(alive);
    const timer = everyMs > 0 ? window.setInterval(() => void ref.current(alive), everyMs) : undefined;
    return () => {
      live = false;
      if (timer !== undefined) window.clearInterval(timer);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [everyMs, ...deps]);
}
