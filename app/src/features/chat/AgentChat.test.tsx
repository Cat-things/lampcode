import { afterEach, describe, expect, it } from "vitest";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { clearMocks } from "@tauri-apps/api/mocks";
import type {
  ApprovalReq_Serialize as ApprovalReq,
  SessionEvent_Serialize as SessionEvent,
  StoredMessage_Serialize as StoredMessage,
} from "../../ipc/bindings";
import { SettingsProvider } from "../../settings/SettingsProvider";
import { AppDataProvider } from "../../state/AppData";
import { mockSettings } from "../../test/ipc";
import { provider } from "../../test/fixtures";
import { Chat } from "./Chat";
import { toolSummary } from "./ToolBlock";

afterEach(() => {
  cleanup();
  clearMocks();
});

const model = { providerId: "groq", modelId: "llama" };

const msg = (role: StoredMessage["role"], content: string, over: Partial<StoredMessage> = {}): StoredMessage => ({
  id: `${role}-${content}-${Math.random()}`,
  role,
  content,
  reasoning: null,
  toolCalls: [],
  toolCallId: null,
  model: null,
  usage: null,
  cost: null,
  error: null,
  tool: null,
  createdAt: 1,
  ...over,
});

const diff = {
  path: "a.txt",
  unified: "--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-hello world\n+hello lamp\n",
  added: 1,
  removed: 1,
  created: false,
};

const editCall = { id: "call_1", name: "edit_file", arguments: JSON.stringify({ path: "a.txt", old_string: "world", new_string: "lamp" }) };

function editApproval(over: Partial<ApprovalReq> = {}): ApprovalReq {
  return {
    id: "ap1",
    callId: "call_1",
    tool: "edit_file",
    kind: { kind: "edit", path: "a.txt", diff },
    danger: null,
    always: { kind: "file", path: "a.txt" },
    provider: "Groq",
    ...over,
  };
}

type Emitter = { onmessage: (e: SessionEvent) => void };

/** A chat in a project. `turn` gets an emitter; `onAnswer` runs when the user answers a card. */
function setup(turn: (emit: (e: SessionEvent) => void) => void, onAnswer: (answer: unknown, emit: (e: SessionEvent) => void, done: () => void) => void) {
  const answers: unknown[] = [];
  const modes: unknown[] = [];
  let emit: (e: SessionEvent) => void = () => {};
  let done: () => void = () => {};
  mockSettings({ lastModel: model }, (cmd, args) => {
    if (cmd === "providers_list") return { providers: [provider("groq")], warnings: [], ageLocked: false };
    if (cmd === "projects_list") return [{ id: "p1", path: "/code/app", name: "app" }];
    if (cmd === "sessions_list") return [];
    if (cmd === "session_create") return { id: "s1", projectId: "p1", title: "", updatedAt: 1, model: args.model, mode: "ask" };
    if (cmd === "session_set_mode") {
      modes.push(args.mode);
      return null;
    }
    if (cmd === "approval_respond") {
      answers.push(args.answer);
      onAnswer(args.answer, emit, done);
      return true;
    }
    if (cmd === "chat_send") {
      const ch = args.onEvent as Emitter;
      emit = (e) => ch.onmessage(e);
      return new Promise((resolve) => {
        done = () => resolve(null);
        turn(emit);
      });
    }
    return undefined;
  });
  render(
    <SettingsProvider>
      <AppDataProvider lastModel={model}>
        <Chat sessionId={null} projectId="p1" />
      </AppDataProvider>
    </SettingsProvider>,
  );
  return { answers, modes };
}

function startEdit(emit: (e: SessionEvent) => void) {
  emit({ type: "userSaved", message: msg("user", "rename world") });
  emit({ type: "started", messageId: "a1", model });
  emit({ type: "stepSaved", message: msg("assistant", "", { toolCalls: [editCall], model }) });
  emit({ type: "approvalRequested", request: editApproval() });
}

async function send(text: string) {
  const box = await screen.findByRole("textbox", { name: "Message" });
  await userEvent.type(box, `${text}{Enter}`);
}

describe("Agent chat", () => {
  it("shows the real diff on the approval card, then the tool result and the reply", async () => {
    const { answers } = setup(startEdit, (_a, emit, done) => {
      emit({ type: "approvalResolved", id: "ap1" });
      emit({ type: "toolStarted", callId: "call_1", name: "edit_file" });
      emit({
        type: "toolResult",
        message: msg("tool", "Edited a.txt (+1 -1).", { toolCallId: "call_1", tool: { name: "edit_file", isError: false, diff } }),
      });
      emit({ type: "started", messageId: "a2", model });
      emit({ type: "finished", stopReason: "stop", message: msg("assistant", "Renamed it.", { model }) });
      done();
    });
    await send("rename world");
    const card = await screen.findByRole("group", { name: "Approval needed" });
    expect(within(card).getByRole("heading", { name: "Change a.txt?" })).toBeTruthy();
    expect(within(card).getByText("-hello world")).toBeTruthy();
    expect(within(card).getByText("+hello lamp")).toBeTruthy();
    expect(within(card).getByRole("button", { name: "Always allow for a.txt" })).toBeTruthy();
    await userEvent.click(within(card).getByRole("button", { name: "Allow once" }));
    expect(answers).toEqual([{ kind: "allowOnce" }]);
    expect(await screen.findByText("Renamed it.")).toBeTruthy();
    expect(screen.queryByRole("group", { name: "Approval needed" })).toBeNull();
    expect(screen.getByText("edit_file")).toBeTruthy();
    expect(screen.getByText("done")).toBeTruthy();
  });

  it("sends feedback when the user denies with feedback", async () => {
    const { answers } = setup(startEdit, (_a, emit, done) => {
      emit({ type: "approvalResolved", id: "ap1" });
      emit({ type: "finished", stopReason: "stop", message: msg("assistant", "Ok.", { model }) });
      done();
    });
    await send("rename world");
    const card = await screen.findByRole("group", { name: "Approval needed" });
    await userEvent.click(within(card).getByRole("button", { name: "Deny with feedback" }));
    await userEvent.type(within(card).getByLabelText("Tell the agent what to do instead"), "use b.txt");
    await userEvent.click(within(card).getByRole("button", { name: "Deny and send" }));
    expect(answers).toEqual([{ kind: "denyWithFeedback", feedback: "use b.txt" }]);
  });

  it("names the provider on a secret-file card, offers no always-allow, and focuses Deny", async () => {
    setup(
      (emit) => {
        emit({ type: "userSaved", message: msg("user", "read env") });
        emit({
          type: "approvalRequested",
          request: editApproval({
            tool: "read_file",
            kind: { kind: "secret", path: ".env", pattern: ".env*", edit: false },
            always: null,
          }),
        });
      },
      (_a, _e, done) => done(),
    );
    await send("read env");
    const card = await screen.findByRole("group", { name: "Approval needed" });
    expect(within(card).getByText(/will be sent to Groq/)).toBeTruthy();
    expect(within(card).queryByRole("button", { name: /Always allow/ })).toBeNull();
    await waitFor(() => expect(document.activeElement?.textContent).toBe("Deny"));
  });

  it("asks before Yolo, shows the red banner once on, and keeps the mode for the new session", async () => {
    const { modes } = setup(
      (emit) => emit({ type: "finished", stopReason: "stop", message: msg("assistant", "hi", { model }) }),
      () => {},
    );
    const select = await screen.findByLabelText("Permission mode");
    await userEvent.selectOptions(select, "yolo");
    const dialog = await screen.findByRole("alertdialog", { name: "Turn on Yolo mode?" });
    await userEvent.click(within(dialog).getByRole("button", { name: "Keep current mode" }));
    expect(screen.queryByText(/Yolo mode is on/)).toBeNull();
    expect((select as HTMLSelectElement).value).toBe("ask");

    await userEvent.selectOptions(select, "yolo");
    await userEvent.click(await screen.findByRole("button", { name: "Turn on Yolo" }));
    expect(await screen.findByText(/Yolo mode is on/)).toBeTruthy();
    await send("go");
    await waitFor(() => expect(modes).toEqual(["yolo"]));
  });
});

describe("toolSummary", () => {
  it("picks the useful argument per tool", () => {
    expect(toolSummary("shell", '{"command":"cargo test"}')).toBe("cargo test");
    expect(toolSummary("grep", '{"pattern":"fn main","path":"src"}')).toBe("fn main in src");
    expect(toolSummary("read_file", '{"path":"a.rs"}')).toBe("a.rs");
    expect(toolSummary("read_file", "{not json")).toBe("{not json");
  });
});
