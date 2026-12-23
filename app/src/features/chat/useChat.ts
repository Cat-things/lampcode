import { Channel } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  commands,
  type ApprovalAnswer,
  type ContextInfo_Serialize as ContextInfo,
  type DraftInfo,
  type ModelRef,
  type SessionEvent_Deserialize,
  type SessionEvent_Serialize as SessionEvent,
} from "../../ipc/bindings";
import { errorText } from "../../lib/format";
import { modelKey, recordSpeed } from "../models/sortModels";
import { type ChatState, NEW_CHAT, chatState, endTurn, nameChat, openChat, patchChat, useChatState } from "./live";
import { putBack } from "./queue";

export type { Ception, LiveTools, Streaming, SwitchNote } from "./live";

/** Keep live output bounded: the full result arrives with the tool result. */
const LIVE_CAP = 20_000;

export function useChat(sessionId: string | null) {
  /** The chat send() just created, until the page switches to it. */
  const [created, setCreated] = useState<string | null>(null);
  const shownSession = sessionId ?? created;
  const state = useChatState(shownSession ?? NEW_CHAT);
  const activeSession = useRef<string | null>(shownSession);
  activeSession.current = shownSession;

  useEffect(() => {
    if (sessionId) setCreated(null);
    const id = sessionId ?? NEW_CHAT;
    const { load, leave } = openChat(id);
    let alive = true;
    if (load)
      commands.sessionMessages(id).then(
        (m) => {
          if (!alive) return;
          const known = new Set(m.map((x) => x.id));
          // A message sent while this was loading is already in the list.
          patchChat(id, (s) => ({ loaded: true, messages: [...m, ...s.messages.filter((x) => !known.has(x.id))] }));
        },
        (e) => alive && patchChat(id, { error: errorText(e) }),
      );
    return () => {
      alive = false;
      leave();
    };
  }, [sessionId]);

  const send = useCallback(
    /** Resolves when the turn is over; `ok` is false when it failed or was stopped. */
    async (text: string, attachments: DraftInfo[], model: ModelRef, ensureSession: (created: (id: string) => void) => Promise<string>) => {
      let ok = true;
      let sent = false;
      let sid = activeSession.current;
      patchChat(sid ?? NEW_CHAT, { error: null, ception: null, busy: true });
      try {
        if (!sid) {
          sid = await ensureSession((id) => {
            nameChat(id);
            activeSession.current = id;
            setCreated(id);
          });
        }
        const target = sid;
        const patch = (p: Partial<ChatState> | ((s: ChatState) => Partial<ChatState>)) => patchChat(target, p);
        let lastId: string | null = null;
        let firstDelta = 0;
        let outputTokens = 0;
        const channel = new Channel<SessionEvent>();
        channel.onmessage = (ev) => {
          if (ev.type === "userSaved") sent = true;
          if (ev.type === "error" || ev.type === "providerCeption") ok = false;
          if (ev.type === "steerReturned") putBack(target, ev.texts);
          if ("message" in ev && typeof ev.message === "object") lastId = ev.message.id;
          switch (ev.type) {
            case "context":
              patch({ compacting: false, context: ev.info });
              break;
            case "compacting":
              patch({ compacting: true });
              break;
            case "compactFailed": {
              const after = lastId;
              const text = `Older messages could not be summarised: ${ev.message}`;
              patch((s) => ({ compacting: false, switches: [...s.switches, { after, text }] }));
              break;
            }
            case "mcpFailed": {
              const after = lastId;
              const text = `The MCP server ${ev.server} is not available: ${ev.message}`;
              patch((s) => ({ switches: [...s.switches, { after, text }] }));
              break;
            }
            case "userSaved":
              patch((s) => ({ messages: [...s.messages, ev.message] }));
              break;
            case "started":
              patch({ streaming: { model: ev.model, text: "", reasoning: "", usage: null } });
              break;
            case "modelSwitched": {
              const text = `Switched to ${ev.to.modelId} (${ev.reason}).`;
              const after = lastId;
              patch((s) => ({ switches: [...s.switches, { after, text }] }));
              break;
            }
            case "textDelta":
              if (!firstDelta) firstDelta = performance.now();
              patch(({ streaming: s }) => ({ streaming: s && { ...s, text: s.text + ev.text } }));
              break;
            case "reasoningDelta":
              if (!firstDelta) firstDelta = performance.now();
              patch(({ streaming: s }) => ({ streaming: s && { ...s, reasoning: s.reasoning + ev.text } }));
              break;
            case "usage":
              outputTokens = ev.usage.output;
              patch(({ streaming: s }) => ({ streaming: s && { ...s, usage: ev.usage } }));
              break;
            case "finished": {
              patch((s) => ({ streaming: null, messages: [...s.messages, ev.message] }));
              const secs = firstDelta ? (performance.now() - firstDelta) / 1000 : 0;
              if (outputTokens > 20 && secs > 0.2) recordSpeed(modelKey({ providerId: model.providerId, id: model.modelId }), outputTokens / secs);
              break;
            }
            case "error":
              patch((s) => ({ streaming: null, error: ev.message, messages: ev.saved ? [...s.messages, ev.saved] : s.messages }));
              break;
            case "providerCeption":
              patch({ streaming: null, ception: { kind: ev.kind, hops: ev.hops } });
              break;
            case "stepSaved":
              patch((s) => ({ streaming: null, messages: [...s.messages, ev.message] }));
              break;
            case "filesChanged":
            case "todos":
              patch((s) => ({ workspaceTick: s.workspaceTick + 1 }));
              break;
            case "toolStarted":
              patch((s) => ({ workspaceTick: s.workspaceTick + 1 }));
              patch((s) => ({ live: { ...s.live, [ev.callId]: { name: ev.name, output: "" } } }));
              break;
            case "toolOutput":
              patch(({ live: l }) => {
                const cur = l[ev.callId];
                if (!cur) return {};
                const output = (cur.output + ev.text).slice(-LIVE_CAP);
                return { live: { ...l, [ev.callId]: { ...cur, output } } };
              });
              break;
            case "toolResult": {
              patch((s) => ({ workspaceTick: s.workspaceTick + 1 }));
              const id = ev.message.toolCallId;
              patch((s) => ({ messages: [...s.messages, ev.message] }));
              if (id)
                patch((s) => {
                  const { [id]: _done, ...rest } = s.live;
                  return { live: rest };
                });
              break;
            }
            case "approvalRequested":
              patch((s) => ({ approvals: [...s.approvals, ev.request] }));
              break;
            case "approvalResolved":
              patch((s) => ({ approvals: s.approvals.filter((r) => r.id !== ev.id) }));
              break;
            default:
              break;
          }
        };
        // The backend sends the serialized shape; the generated arg type is the deserialize one.
        await commands.chatSend(target, model, { text, attachments: attachments.map((a) => a.id) }, channel as unknown as Channel<SessionEvent_Deserialize>);
      } catch (e) {
        ok = false;
        patchChat(sid ?? NEW_CHAT, { error: errorText(e) });
      } finally {
        endTurn(sid ?? NEW_CHAT);
      }
      return { sid, ok, sent };
    },
    [],
  );

  /** `/compact`. Resolves to false when there was nothing to summarise. */
  const compact = useCallback(async (model: ModelRef) => {
    const sid = activeSession.current;
    if (!sid) return false;
    patchChat(sid, { busy: true });
    try {
      const channel = new Channel<SessionEvent>();
      channel.onmessage = (ev) => {
        if (ev.type === "compacting") patchChat(sid, { compacting: true });
        else if (ev.type === "context") patchChat(sid, { context: ev.info });
      };
      return await commands.chatCompact(sid, model, channel as unknown as Channel<SessionEvent_Deserialize>);
    } finally {
      endTurn(sid);
    }
  }, []);

  /** The chat on screen, including one `send` just created. */
  const current = useCallback(() => activeSession.current, []);

  const cancel = useCallback(() => {
    if (activeSession.current) void commands.chatCancel(activeSession.current);
  }, []);

  const answer = useCallback((id: string, a: ApprovalAnswer) => {
    const sid = activeSession.current;
    if (sid) patchChat(sid, (s) => ({ approvals: s.approvals.filter((r) => r.id !== id) }));
    void commands.approvalRespond(id, a);
  }, []);

  const setContext = useCallback((sid: string, context: ContextInfo) => {
    // Numbers that arrive late must not bring back a chat that was left.
    if (activeSession.current === sid && chatState(sid).loaded) patchChat(sid, { context });
  }, []);

  return { ...state, setContext, send, compact, cancel, answer, shownSession, current };
}
