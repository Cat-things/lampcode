import { useSyncExternalStore } from "react";
import type {
  ApprovalReq_Serialize as ApprovalReq,
  CeptionKind,
  ContextInfo_Serialize as ContextInfo,
  ModelRef,
  StoredMessage_Serialize as StoredMessage,
  Usage_Serialize as Usage,
} from "../../ipc/bindings";

export type Streaming = { model: ModelRef; text: string; reasoning: string; usage: Usage | null };
/** Notes such as "Switched to X", shown after the message with id `after` (null: before any). */
export type SwitchNote = { after: string | null; text: string };
export type Ception = { kind: CeptionKind; hops: number };
/** Tools running right now, by call id, with their live output. */
export type LiveTools = Record<string, { name: string; output: string }>;

export type ChatState = {
  /** False until the messages are read from the database. */
  loaded: boolean;
  messages: StoredMessage[];
  streaming: Streaming | null;
  busy: boolean;
  error: string | null;
  ception: Ception | null;
  approvals: ApprovalReq[];
  live: LiveTools;
  /** Bumps whenever the agent changed files, its todo list or its commands: the panel refreshes. */
  workspaceTick: number;
  switches: SwitchNote[];
  context: ContextInfo | null;
  compacting: boolean;
};

const BLANK: ChatState = {
  loaded: false,
  messages: [],
  streaming: null,
  busy: false,
  error: null,
  ception: null,
  approvals: [],
  live: {},
  workspaceTick: 0,
  switches: [],
  context: null,
  compacting: false,
};
/** A chat without an id has nothing to load. */
const NEW: ChatState = { ...BLANK, loaded: true };
export const NEW_CHAT = "";

/** Chats that are sending, from the first message to the end of the queue, also between two turns. */
export const delivering = new Set<string>();

// One state per chat, kept outside the chat view: a turn goes on while the user looks at another
// chat or page, and its approval card has to be there when they come back.
const states = new Map<string, ChatState>();
const listeners = new Set<() => void>();
let onScreen: string | null = null;

const changed = () => listeners.forEach((l) => l());
const subscribe = (l: () => void) => {
  listeners.add(l);
  return () => listeners.delete(l);
};

export const chatState = (id: string) => states.get(id) ?? (id === NEW_CHAT ? NEW : BLANK);
export function patchChat(id: string, p: Partial<ChatState> | ((s: ChatState) => Partial<ChatState>)) {
  const s = chatState(id);
  states.set(id, { ...s, ...(typeof p === "function" ? p(s) : p) });
  changed();
}
/** The new chat got its id. */
export function nameChat(id: string) {
  states.set(id, { ...chatState(NEW_CHAT), loaded: true });
  states.delete(NEW_CHAT);
  if (onScreen === NEW_CHAT) onScreen = id;
  changed();
}
/** Forget a chat nobody looks at: the database has all of it. A running one stays. */
function release(id: string) {
  if (id !== onScreen && !chatState(id).busy && states.delete(id)) changed();
}
export function endTurn(id: string) {
  patchChat(id, { busy: false, compacting: false, streaming: null, approvals: [], live: {} });
  release(id);
}
/** Returns whether its messages have to be read, and what to call when it leaves the screen. */
export function openChat(id: string): { load: boolean; leave: () => void } {
  onScreen = id;
  const running = chatState(id).busy;
  if (!running) {
    states.delete(id);
    changed();
  }
  return {
    load: !running && id !== NEW_CHAT,
    leave: () => {
      if (onScreen === id) onScreen = null;
      release(id);
    },
  };
}

export const useChatState = (id: string) => useSyncExternalStore(subscribe, () => chatState(id));

/** "running" or "approval" for a chat with a turn, else null. */
export const useActivity = (id: string) =>
  useSyncExternalStore(subscribe, () => {
    const s = states.get(id);
    return !s?.busy ? null : s.approvals.length ? "approval" : "running";
  });

export function clearChatsForTest() {
  states.clear();
  delivering.clear();
  onScreen = null;
}
