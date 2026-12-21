import { Channel } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  commands,
  type ApprovalAnswer,
  type ApprovalReq_Serialize as ApprovalReq,
  type CeptionKind,
  type ModelRef,
  type SessionEvent_Deserialize,
  type SessionEvent_Serialize as SessionEvent,
  type StoredMessage_Serialize as StoredMessage,
  type Usage_Serialize as Usage,
} from "../../ipc/bindings";
import { errorText } from "../../lib/format";
import { modelKey, recordSpeed } from "../models/sortModels";

export type Streaming = {
  model: ModelRef;
  text: string;
  reasoning: string;
  usage: Usage | null;
};

/** "Switched to X" notes, shown after the message with id `after` (null: before any). */
export type SwitchNote = { after: string | null; text: string };

export type Ception = { kind: CeptionKind; hops: number };

/** Tools running right now, by call id, with their live output. */
export type LiveTools = Record<string, { name: string; output: string }>;

/** Keep live output bounded: the full result arrives with the tool result. */
const LIVE_CAP = 20_000;

export function useChat(sessionId: string | null) {
  const [messages, setMessages] = useState<StoredMessage[]>([]);
  const [streaming, setStreaming] = useState<Streaming | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [ception, setCeption] = useState<Ception | null>(null);
  const [approvals, setApprovals] = useState<ApprovalReq[]>([]);
  const [live, setLive] = useState<LiveTools>({});
  /** Bumps whenever the agent changed files, its todo list or its commands: the panel refreshes. */
  const [workspaceTick, setWorkspaceTick] = useState(0);
  const [switches, setSwitches] = useState<SwitchNote[]>([]);
  const activeSession = useRef<string | null>(sessionId);
  /** The session the shown messages belong to: `sessionId`, or the one send() just created. */
  const [shownSession, setShownSession] = useState<string | null>(sessionId);
  /** Set while send() creates a session, so loading it doesn't wipe the turn. */
  const creating = useRef<string | null>(null);

  useEffect(() => {
    activeSession.current = sessionId;
    setShownSession(sessionId);
    if (creating.current && creating.current === sessionId) return;
    setStreaming(null);
    setError(null);
    setCeption(null);
    setApprovals([]);
    setLive({});
    setSwitches([]);
    if (!sessionId) {
      setMessages([]);
      return;
    }
    let alive = true;
    commands.sessionMessages(sessionId).then(
      (m) => alive && setMessages(m),
      (e) => alive && setError(errorText(e)),
    );
    return () => {
      alive = false;
    };
  }, [sessionId]);

  const send = useCallback(
    async (text: string, model: ModelRef, ensureSession: () => Promise<string>) => {
      setError(null);
      setCeption(null);
      setBusy(true);
      let sid = activeSession.current;
      try {
        if (!sid) {
          sid = await ensureSession();
          creating.current = sid;
          activeSession.current = sid;
          setShownSession(sid);
        }
        const target = sid;
        let lastId: string | null = null;
        let firstDelta = 0;
        let outputTokens = 0;
        const channel = new Channel<SessionEvent>();
        channel.onmessage = (ev) => {
          if (activeSession.current !== target) return;
          if ("message" in ev && typeof ev.message === "object") lastId = ev.message.id;
          switch (ev.type) {
            case "userSaved":
              setMessages((m) => [...m, ev.message]);
              break;
            case "started":
              setStreaming({ model: ev.model, text: "", reasoning: "", usage: null });
              break;
            case "modelSwitched": {
              const text = `Switched to ${ev.to.modelId} (${ev.reason}).`;
              const after = lastId;
              setSwitches((s) => [...s, { after, text }]);
              break;
            }
            case "textDelta":
              if (!firstDelta) firstDelta = performance.now();
              setStreaming((s) => (s ? { ...s, text: s.text + ev.text } : s));
              break;
            case "reasoningDelta":
              if (!firstDelta) firstDelta = performance.now();
              setStreaming((s) => (s ? { ...s, reasoning: s.reasoning + ev.text } : s));
              break;
            case "usage":
              outputTokens = ev.usage.output;
              setStreaming((s) => (s ? { ...s, usage: ev.usage } : s));
              break;
            case "finished": {
              setStreaming(null);
              setMessages((m) => [...m, ev.message]);
              const secs = firstDelta ? (performance.now() - firstDelta) / 1000 : 0;
              if (outputTokens > 20 && secs > 0.2) recordSpeed(modelKey({ providerId: model.providerId, id: model.modelId }), outputTokens / secs);
              break;
            }
            case "error":
              setStreaming(null);
              if (ev.saved) {
                const saved = ev.saved;
                setMessages((m) => [...m, saved]);
              }
              setError(ev.message);
              break;
            case "providerCeption":
              setStreaming(null);
              setCeption({ kind: ev.kind, hops: ev.hops });
              break;
            case "stepSaved":
              setStreaming(null);
              setMessages((m) => [...m, ev.message]);
              break;
            case "filesChanged":
            case "todos":
              setWorkspaceTick((n) => n + 1);
              break;
            case "toolStarted":
              setWorkspaceTick((n) => n + 1);
              setLive((l) => ({ ...l, [ev.callId]: { name: ev.name, output: "" } }));
              break;
            case "toolOutput":
              setLive((l) => {
                const cur = l[ev.callId];
                if (!cur) return l;
                const output = (cur.output + ev.text).slice(-LIVE_CAP);
                return { ...l, [ev.callId]: { ...cur, output } };
              });
              break;
            case "toolResult": {
              setWorkspaceTick((n) => n + 1);
              const id = ev.message.toolCallId;
              setMessages((m) => [...m, ev.message]);
              if (id)
                setLive((l) => {
                  const { [id]: _done, ...rest } = l;
                  return rest;
                });
              break;
            }
            case "approvalRequested":
              setApprovals((a) => [...a, ev.request]);
              break;
            case "approvalResolved":
              setApprovals((a) => a.filter((r) => r.id !== ev.id));
              break;
            default:
              break;
          }
        };
        // The backend sends the serialized shape; the generated arg type is the deserialize one.
        await commands.chatSend(target, model, text, channel as unknown as Channel<SessionEvent_Deserialize>);
      } catch (e) {
        setStreaming(null);
        setError(errorText(e));
      } finally {
        creating.current = null;
        setBusy(false);
        setApprovals([]);
        setLive({});
      }
      return sid;
    },
    [],
  );

  const cancel = useCallback(() => {
    if (activeSession.current) void commands.chatCancel(activeSession.current);
  }, []);

  const answer = useCallback((id: string, a: ApprovalAnswer) => {
    setApprovals((list) => list.filter((r) => r.id !== id));
    void commands.approvalRespond(id, a);
  }, []);

  return { messages, streaming, busy, error, ception, approvals, live, workspaceTick, switches, send, cancel, answer, shownSession };
}
