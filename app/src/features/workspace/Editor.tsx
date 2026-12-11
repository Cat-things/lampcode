import { EditorState } from "@codemirror/state";
import { EditorView, keymap } from "@codemirror/view";
import { basicSetup } from "codemirror";
import { useEffect, useRef, useState } from "react";
import { commands, type FileText } from "../../ipc/bindings";
import { errorText } from "../../lib/format";
import { lampHighlight, lampTheme, languageFor } from "../../lib/codemirror";

/** Editor tab: quick manual edits to a project file. Ctrl+S saves. */
export function Editor({ sessionId, path }: { sessionId: string; path: string | null }) {
  const host = useRef<HTMLDivElement>(null);
  const view = useRef<EditorView | null>(null);
  const [file, setFile] = useState<FileText | null>(null);
  const [dirty, setDirty] = useState(false);
  const [status, setStatus] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const saveRef = useRef<() => void>(() => {});

  useEffect(() => {
    setFile(null);
    setDirty(false);
    setStatus(null);
    setError(null);
    if (!path) return;
    let alive = true;
    commands.projectFileRead(sessionId, path).then(
      (f) => alive && setFile(f),
      (e) => alive && setError(errorText(e)),
    );
    return () => {
      alive = false;
    };
  }, [sessionId, path]);

  async function save() {
    if (!path || !view.current) return;
    setError(null);
    try {
      await commands.projectFileWrite(sessionId, path, view.current.state.doc.toString());
      setDirty(false);
      setStatus("Saved.");
    } catch (e) {
      setError(errorText(e));
    }
  }
  saveRef.current = () => void save();

  useEffect(() => {
    if (!host.current || file?.text == null) return;
    let cancelled = false;
    void languageFor(file.path).then((lang) => {
      if (cancelled || !host.current) return;
      view.current = new EditorView({
        parent: host.current,
        state: EditorState.create({
          doc: file.text ?? "",
          extensions: [
            keymap.of([
              {
                key: "Mod-s",
                preventDefault: true,
                run: () => {
                  saveRef.current();
                  return true;
                },
              },
            ]),
            basicSetup,
            lampTheme,
            lampHighlight,
            ...(lang ? [lang] : []),
            EditorView.updateListener.of((u) => {
              if (u.docChanged) {
                setDirty(true);
                setStatus(null);
              }
            }),
          ],
        }),
      });
    });
    return () => {
      cancelled = true;
      view.current?.destroy();
      view.current = null;
    };
  }, [file]);

  if (!path) return <p className="px-3 py-3 text-sm text-ink-faint">Open a file from the Files tab to edit it here.</p>;
  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex shrink-0 items-center gap-2 border-b border-line px-3 py-1.5">
        <span className="min-w-0 flex-1 truncate font-mono text-[12.5px]">
          {path}
          {dirty && <span className="ml-1 text-beam" aria-label="unsaved changes">●</span>}
        </span>
        {status && (
          <span role="status" className="text-xs text-ok">
            {status}
          </span>
        )}
        {file?.text != null && (
          <button
            type="button"
            disabled={!dirty}
            onClick={() => void save()}
            className="h-7 rounded-md bg-beam px-3 text-xs font-medium text-beam-ink disabled:opacity-40"
          >
            Save
          </button>
        )}
      </div>
      {error && (
        <p role="alert" className="px-3 py-1 text-sm text-danger">
          {error}
        </p>
      )}
      {file?.note && <p className="px-3 py-3 text-sm text-ink-faint">{file.note}</p>}
      <div ref={host} aria-label={`Editing ${path}`} className="min-h-0 flex-1 overflow-hidden" />
    </div>
  );
}
