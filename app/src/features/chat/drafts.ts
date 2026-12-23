import { useSyncExternalStore } from "react";
import type { DraftInfo } from "../../ipc/bindings";

// Unsent messages by chat. In memory only: a pasted key must never reach localStorage.
const NO_FILES: DraftInfo[] = [];
const texts = new Map<string, string>();
const files = new Map<string, DraftInfo[]>();
const listeners = new Set<() => void>();
const changed = () => listeners.forEach((l) => l());
const subscribe = (l: () => void) => {
  listeners.add(l);
  return () => listeners.delete(l);
};

/** A chat that doesn't exist yet has one draft per project. */
export function draftKey(sessionId: string | null, projectId: string | null, temporary = false): string {
  return sessionId ?? `${temporary ? "temp" : "new"}:${projectId ?? ""}`;
}

export function setDraftText(key: string, text: string) {
  if (text) texts.set(key, text);
  else texts.delete(key);
  changed();
}
export function setDraftFiles(key: string, next: (f: DraftInfo[]) => DraftInfo[]) {
  const f = next(files.get(key) ?? NO_FILES);
  if (f.length) files.set(key, f);
  else files.delete(key);
  changed();
}
/** The new chat got its id: what was typed meanwhile belongs to it. */
export function moveDraft(from: string, to: string) {
  setDraftText(to, texts.get(from) ?? "");
  setDraftFiles(to, () => files.get(from) ?? NO_FILES);
  dropDraft(from);
}
export function dropDraft(key: string) {
  texts.delete(key);
  files.delete(key);
  changed();
}

export const useDraftText = (key: string) => useSyncExternalStore(subscribe, () => texts.get(key) ?? "");
export const useDraftFiles = (key: string) => useSyncExternalStore(subscribe, () => files.get(key) ?? NO_FILES);

export function clearDraftsForTest() {
  texts.clear();
  files.clear();
}
