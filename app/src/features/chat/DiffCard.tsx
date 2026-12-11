import type { FileDiff } from "../../ipc/bindings";

function lineClass(line: string): string {
  if (line.startsWith("+++") || line.startsWith("---")) return "text-ink-faint";
  if (line.startsWith("@@")) return "text-beam";
  if (line.startsWith("+")) return "bg-ok/10 text-ok";
  if (line.startsWith("-")) return "bg-danger/10 text-danger";
  return "text-ink-muted";
}

/** A unified diff, exactly as the backend computed it. */
export function DiffCard({ diff, maxHeight = "24rem" }: { diff: FileDiff; maxHeight?: string }) {
  const lines = diff.unified.replace(/\n$/, "").split("\n");
  return (
    <figure className="overflow-hidden rounded-lg border border-line bg-surface-1">
      <figcaption className="flex items-center justify-between gap-3 border-b border-line px-3 py-1.5 text-xs">
        <span className="truncate font-mono">{diff.path}</span>
        <span className="shrink-0">
          {diff.created && <span className="mr-2 text-ink-muted">new file</span>}
          <span className="text-ok">+{diff.added}</span> <span className="text-danger">-{diff.removed}</span>
        </span>
      </figcaption>
      {lines.length === 0 || diff.unified === "" ? (
        <p className="px-3 py-2 text-xs text-ink-faint">No changes.</p>
      ) : (
        <pre aria-label={`Changes to ${diff.path}`} className="overflow-auto py-1 font-mono text-[12.5px] leading-5" style={{ maxHeight }}>
          {lines.map((l, i) => (
            <div key={i} className={`px-3 whitespace-pre ${lineClass(l)}`}>
              {l || " "}
            </div>
          ))}
        </pre>
      )}
    </figure>
  );
}
