import { EditorState } from "@codemirror/state";
import { EditorView } from "@codemirror/view";
import { basicSetup } from "codemirror";
import { useEffect, useRef } from "react";
import { lampHighlight, lampTheme, languageFor } from "../../lib/codemirror";

/** One file of a tool. `text` is only read when the editor opens; use a `key` to load another. */
export default function CodeEditor({ path, text, onChange }: { path: string; text: string; onChange: (text: string) => void }) {
  const host = useRef<HTMLDivElement>(null);
  const start = useRef(text);
  const change = useRef(onChange);
  change.current = onChange;

  useEffect(() => {
    let view: EditorView | null = null;
    let cancelled = false;
    void languageFor(path).then((lang) => {
      if (cancelled || !host.current) return;
      view = new EditorView({
        parent: host.current,
        state: EditorState.create({
          doc: start.current,
          extensions: [
            basicSetup,
            lampTheme,
            lampHighlight,
            EditorView.contentAttributes.of({ "aria-label": path }),
            ...(lang ? [lang] : []),
            EditorView.updateListener.of((u) => {
              if (u.docChanged) change.current(u.state.doc.toString());
            }),
          ],
        }),
      });
    });
    return () => {
      cancelled = true;
      view?.destroy();
    };
  }, [path]);

  return <div ref={host} className="h-96 overflow-hidden rounded-lg border border-line" />;
}
