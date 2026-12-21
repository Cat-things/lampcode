import { useSyncExternalStore } from "react";
import type { DraftInfo } from "../../ipc/bindings";

export type Queued = { id: number; text: string; attachments: DraftInfo[] };
export type Queue = {
  items: Queued[];
  /** Set when a turn stopped early: nothing goes out until the user says so. */
  held: boolean;
};

// Kept outside the chat view, so messages survive a visit to another page.
const EMPTY: Queue = { items: [], held: false };
const queues = new Map<string, Queue>();
const listeners = new Set<() => void>();
let nextId = 1;

function set(sessionId: string, q: Queue) {
  if (q.items.length) queues.set(sessionId, q);
  else queues.delete(sessionId);
  for (const l of listeners) l();
}

export const getQueue = (sessionId: string | null): Queue => (sessionId ? (queues.get(sessionId) ?? EMPTY) : EMPTY);

export function enqueue(sessionId: string, text: string, attachments: DraftInfo[] = []) {
  const q = getQueue(sessionId);
  set(sessionId, { ...q, items: [...q.items, { id: nextId++, text, attachments }] });
}
/** Put messages back in front and wait for the user. */
export function putBack(sessionId: string, texts: string[]) {
  const back = texts.map((text) => ({ id: nextId++, text, attachments: [] }));
  set(sessionId, { items: [...back, ...getQueue(sessionId).items], held: true });
}
export function hold(sessionId: string, held: boolean) {
  set(sessionId, { ...getQueue(sessionId), held });
}
export function unqueue(sessionId: string, id: number) {
  const q = getQueue(sessionId);
  set(sessionId, { ...q, items: q.items.filter((i) => i.id !== id) });
}
/** The next message to send, removed from the queue. */
export function takeNext(sessionId: string): Queued | null {
  const q = getQueue(sessionId);
  if (q.held || !q.items.length) return null;
  set(sessionId, { ...q, items: q.items.slice(1) });
  return q.items[0];
}

export function useQueue(sessionId: string | null): Queue {
  return useSyncExternalStore(
    (l) => {
      listeners.add(l);
      return () => listeners.delete(l);
    },
    () => getQueue(sessionId),
  );
}

export function clearQueuesForTest() {
  queues.clear();
}
