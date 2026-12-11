import { HighlightStyle, LanguageDescription, syntaxHighlighting } from "@codemirror/language";
import { languages } from "@codemirror/language-data";
import type { Extension } from "@codemirror/state";
import { EditorView } from "@codemirror/view";
import { tags as t } from "@lezer/highlight";

/** Editor chrome from the app's theme tokens, so it follows light and dark. */
export const lampTheme: Extension = EditorView.theme({
  "&": { backgroundColor: "var(--surface-1)", color: "var(--ink)", height: "100%", fontSize: "13px" },
  ".cm-scroller": { fontFamily: "var(--font-mono, ui-monospace, 'Cascadia Code', monospace)", lineHeight: "1.55" },
  ".cm-content": { caretColor: "var(--beam)" },
  ".cm-cursor, .cm-dropCursor": { borderLeftColor: "var(--beam)" },
  "&.cm-focused": { outline: "none" },
  "&.cm-focused .cm-selectionBackground, .cm-selectionBackground, ::selection": {
    backgroundColor: "color-mix(in srgb, var(--beam) 28%, transparent)",
  },
  ".cm-gutters": { backgroundColor: "var(--surface-1)", color: "var(--ink-faint)", border: "none" },
  ".cm-activeLine": { backgroundColor: "color-mix(in srgb, var(--ink) 4%, transparent)" },
  ".cm-activeLineGutter": { backgroundColor: "transparent", color: "var(--ink-muted)" },
  ".cm-panels": { backgroundColor: "var(--surface-2)", color: "var(--ink)" },
  ".cm-searchMatch": { backgroundColor: "color-mix(in srgb, var(--beam) 22%, transparent)" },
  ".cm-changedLine": { backgroundColor: "color-mix(in srgb, var(--ok) 9%, transparent)" },
  ".cm-deletedChunk": { backgroundColor: "color-mix(in srgb, var(--danger) 10%, transparent)" },
  ".cm-changedText": { background: "color-mix(in srgb, var(--ok) 28%, transparent)" },
  ".cm-deletedText": { background: "color-mix(in srgb, var(--danger) 28%, transparent)" },
});

const highlight = HighlightStyle.define([
  { tag: [t.keyword, t.controlKeyword, t.modifier, t.operatorKeyword], color: "var(--code-keyword)" },
  { tag: [t.string, t.special(t.string), t.regexp], color: "var(--code-string)" },
  { tag: [t.number, t.bool, t.null, t.atom], color: "var(--code-number)" },
  { tag: [t.function(t.variableName), t.function(t.propertyName), t.typeName, t.className, t.heading], color: "var(--code-title)" },
  { tag: [t.comment, t.lineComment, t.blockComment], color: "var(--ink-faint)", fontStyle: "italic" },
  { tag: [t.meta, t.processingInstruction], color: "var(--ink-muted)" },
  { tag: t.strong, fontWeight: "bold" },
  { tag: t.emphasis, fontStyle: "italic" },
  { tag: t.invalid, color: "var(--danger)" },
]);

export const lampHighlight: Extension = syntaxHighlighting(highlight);

/** The language support for a file name, loaded on demand (each language is its own chunk). */
export async function languageFor(path: string): Promise<Extension | null> {
  const name = path.split("/").pop() ?? path;
  const desc = LanguageDescription.matchFilename(languages, name);
  if (!desc) return null;
  try {
    return await desc.load();
  } catch {
    return null;
  }
}
