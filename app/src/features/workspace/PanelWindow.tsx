import { SettingsProvider } from "../../settings/SettingsProvider";
import { Panel } from "./Panel";
import { usePoll } from "./usePoll";
import { useState } from "react";

/**
 * The workspace in its own window. It has no event stream from the chat, so it refreshes on a
 * timer; checkpoint actions still refuse to run while the agent is working (checked in Rust).
 */
export function PanelWindow({ sessionId }: { sessionId: string }) {
  const [tick, setTick] = useState(0);
  usePoll(() => setTick((n) => n + 1), 2000, []);
  return (
    <SettingsProvider>
      <div className="h-full bg-night text-ink">
        <Panel sessionId={sessionId} tick={tick} busy={false} standalone />
      </div>
    </SettingsProvider>
  );
}
