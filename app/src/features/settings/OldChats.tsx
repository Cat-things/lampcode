import { useState } from "react";
import { commands } from "../../ipc/bindings";
import { errorText } from "../../lib/format";
import { useSettings } from "../../settings/SettingsProvider";
import { useAppData } from "../../state/AppData";

const PERIODS = [7, 30, 90, 365];
const chats = (n: number) => `${n} chat${n === 1 ? "" : "s"}`;

/** Settings > Your data: delete chats that haven't been used for a while. */
export function OldChats() {
  const { settings, update } = useSettings();
  const { reloadSessions } = useAppData();
  const [asking, setAsking] = useState<{ days: number; count: number } | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  async function run(job: () => Promise<void>) {
    setNote(null);
    setError(null);
    try {
      await job();
    } catch (e) {
      setError(errorText(e));
    }
  }
  const choose = (days: number | null) =>
    run(async () => {
      setAsking(null);
      // Chats that would go right away need a yes first.
      const count = days === null ? 0 : await commands.sessionsExpired(days);
      if (days !== null && count > 0) setAsking({ days, count });
      else await update({ deleteChatsAfterDays: days });
    });
  const confirm = (days: number) =>
    run(async () => {
      await update({ deleteChatsAfterDays: days });
      const n = await commands.sessionsPurge();
      setAsking(null);
      await reloadSessions();
      setNote(`Deleted ${chats(n)}.`);
    });

  return (
    <div className="mb-5">
      <div className="flex items-center justify-between gap-4">
        <div>
          <label htmlFor="old-chats">Delete old chats</label>
          <p className="text-ink-faint">Counts from a chat's last message. Pinned chats always stay.</p>
        </div>
        <select
          id="old-chats"
          value={asking?.days ?? settings.deleteChatsAfterDays ?? ""}
          onChange={(e) => void choose(e.target.value ? Number(e.target.value) : null)}
          className="h-8 rounded-md border border-line-strong bg-surface-2 px-2"
        >
          <option value="">Never</option>
          {PERIODS.map((d) => (
            <option key={d} value={d}>
              After {d === 365 ? "a year" : `${d} days`}
            </option>
          ))}
        </select>
      </div>
      {asking && (
        <div role="group" aria-label="Confirm deleting old chats" className="mt-3 rounded-lg border border-danger/60 p-3">
          <p>
            {chats(asking.count)} {asking.count === 1 ? "is" : "are"} older than that and will be deleted now. This can't be undone.
          </p>
          <div className="mt-2 flex gap-2">
            <button type="button" onClick={() => void confirm(asking.days)} className="h-8 rounded-md bg-danger px-3 font-medium text-night">
              Delete {chats(asking.count)}
            </button>
            <button type="button" onClick={() => setAsking(null)} className="h-8 rounded-md px-3 text-ink-muted">
              Cancel
            </button>
          </div>
        </div>
      )}
      {note && (
        <p role="status" className="mt-2 text-ok">
          {note}
        </p>
      )}
      {error && (
        <p role="alert" className="mt-2 text-danger">
          {error}
        </p>
      )}
    </div>
  );
}
