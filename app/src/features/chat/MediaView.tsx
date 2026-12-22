import { useEffect, useState } from "react";
import { commands, type MediaItem_Serialize as MediaItem } from "../../ipc/bindings";
import { errorText } from "../../lib/format";

/** Bytes of a generated file as a blob URL. The backend reads them from the local store, so
 * nothing is loaded from the web. */
function useBlobUrl(sessionId: string, file: string) {
  const [state, setState] = useState<{ url?: string; error?: string }>({});
  useEffect(() => {
    let url: string | undefined;
    let alive = true;
    commands.mediaRead(sessionId, file).then(
      (blob) => {
        if (!alive) return;
        const bin = atob(blob.data);
        const bytes = new Uint8Array(bin.length);
        for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
        url = URL.createObjectURL(new Blob([bytes], { type: blob.mime }));
        setState({ url });
      },
      (e) => alive && setState({ error: errorText(e) }),
    );
    return () => {
      alive = false;
      if (url) URL.revokeObjectURL(url);
    };
  }, [sessionId, file]);
  return state;
}

function SaveForm({ sessionId, item, onSaved }: { sessionId: string; item: MediaItem; onSaved: (path: string) => void }) {
  const ext = item.file.split(".").pop() ?? "";
  const [path, setPath] = useState(`assets/${item.kind}-${item.file.slice(0, 8)}.${ext}`);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const id = `save-${item.file}`;
  return (
    <form
      className="flex flex-wrap items-center gap-2"
      onSubmit={(e) => {
        e.preventDefault();
        setBusy(true);
        setError(null);
        commands.mediaSave(sessionId, item.file, path).then(
          (saved) => onSaved(saved),
          (err) => {
            setError(errorText(err));
            setBusy(false);
          },
        );
      }}
    >
      <label htmlFor={id} className="text-xs text-ink-muted">
        Save to project as
      </label>
      <input
        id={id}
        value={path}
        onChange={(e) => setPath(e.target.value)}
        className="h-7 min-w-0 flex-1 rounded-md border border-line-strong bg-surface-2 px-2 font-mono text-[12px]"
      />
      <button type="submit" disabled={busy || !path.trim()} className="h-7 rounded-md bg-beam px-2.5 text-xs font-medium text-beam-ink disabled:opacity-40">
        Save
      </button>
      {error && <p className="w-full text-xs text-danger">{error}</p>}
    </form>
  );
}

/** An image the user attached to a message. */
export function AttachedImage({ sessionId, file, name }: { sessionId: string; file: string; name: string }) {
  const { url, error } = useBlobUrl(sessionId, file);
  if (error) return <span className="text-xs text-ink-muted">{name} (no longer available)</span>;
  if (!url) return <span className="block h-24 w-32 animate-pulse rounded-md bg-surface-2 motion-reduce:animate-none" aria-label={`Loading ${name}`} />;
  return <img src={url} alt={name} className="max-h-60 max-w-full rounded-md" />;
}

/** One generated image or video, with "Save to project" when the chat has a project folder. */
export function MediaView({ sessionId, item, canSave }: { sessionId: string; item: MediaItem; canSave: boolean }) {
  const { url, error } = useBlobUrl(sessionId, item.file);
  const [savedTo, setSavedTo] = useState(item.savedTo ?? null);
  const [saving, setSaving] = useState(false);
  const label = `${item.kind === "video" ? "Video" : "Image"} from ${item.modelId}`;
  return (
    <figure className="flex flex-col gap-2 rounded-lg border border-line bg-surface-1 p-2">
      {error ? (
        <p className="px-1 text-sm text-ink-muted">Could not show the file: {error}</p>
      ) : !url ? (
        <div className="aspect-video w-full animate-pulse rounded-md bg-surface-3 motion-reduce:animate-none" aria-label="Loading" />
      ) : item.kind === "video" ? (
        <video src={url} controls preload="metadata" className="max-h-[28rem] w-full rounded-md bg-black" aria-label={label} />
      ) : (
        <img src={url} alt={label} className="max-h-[28rem] w-auto max-w-full self-start rounded-md" />
      )}
      <figcaption className="flex flex-wrap items-center gap-2 px-1 text-xs text-ink-faint">
        <span className="font-mono">{item.modelId}</span>
        <span>via {item.providerId}</span>
        {savedTo ? (
          <span className="ml-auto text-ink-muted">
            Saved to <span className="font-mono">{savedTo}</span>
          </span>
        ) : (
          canSave &&
          !saving && (
            <button type="button" onClick={() => setSaving(true)} className="ml-auto rounded-md border border-line-strong px-2 py-0.5 text-ink hover:bg-surface-2">
              Save to project
            </button>
          )
        )}
      </figcaption>
      {saving && !savedTo && (
        <SaveForm
          sessionId={sessionId}
          item={item}
          onSaved={(p) => {
            setSavedTo(p);
            setSaving(false);
          }}
        />
      )}
    </figure>
  );
}
