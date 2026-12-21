import type { ContextInfo_Serialize as ContextInfo } from "../../ipc/bindings";
import { formatContext } from "../../lib/format";

/** The backend compacts at this share. */
const FULL = 0.85;

/** How much of the model's context window the chat takes. */
export function ContextMeter({ info }: { info: ContextInfo | null }) {
  if (!info || info.used === 0) return null;
  const used = formatContext(info.used);
  if (!info.limit) {
    return (
      <span className="text-xs whitespace-nowrap text-ink-faint" title="This model's context limit isn't known, so older messages are only summarised when you use /compact.">
        {used} tokens
      </span>
    );
  }
  const share = Math.min(1, info.used / info.limit);
  const percent = Math.round(share * 100);
  return (
    <span
      role="meter"
      aria-label="Context used"
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={percent}
      aria-valuetext={`${percent}% of ${formatContext(info.limit)} tokens`}
      title={`About ${used} of ${formatContext(info.limit)} tokens. Older messages are summarised at 85%.`}
      className="flex items-center gap-1.5 text-xs whitespace-nowrap text-ink-faint"
    >
      <span aria-hidden="true" className="h-1 w-10 overflow-hidden rounded-full bg-surface-3">
        <span className={`block h-full ${share >= FULL ? "bg-danger" : "bg-beam"}`} style={{ width: `${Math.max(2, percent)}%` }} />
      </span>
      {percent}%
    </span>
  );
}
