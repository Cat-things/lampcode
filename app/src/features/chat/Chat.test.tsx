import { afterEach, describe, expect, it } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { clearMocks } from "@tauri-apps/api/mocks";
import type { SessionEvent_Serialize as SessionEvent, StoredMessage_Serialize as StoredMessage } from "../../ipc/bindings";
import { SettingsProvider } from "../../settings/SettingsProvider";
import { AppDataProvider } from "../../state/AppData";
import { mockSettings } from "../../test/ipc";
import { provider } from "../../test/fixtures";
import { Chat } from "./Chat";
import { clearQueuesForTest } from "./queue";
import { clearChatsForTest } from "./live";
import { expandCustom, parseSlash } from "./slash";

afterEach(() => {
  cleanup();
  clearQueuesForTest();
  clearChatsForTest();
  localStorage.clear();
  clearMocks();
});

const msg = (role: "user" | "assistant", content: string, over: Partial<StoredMessage> = {}): StoredMessage => ({
  id: `${role}-${content}`,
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
  attachments: [],
  createdAt: 1,
  ...over,
});

type Emitter = { onmessage: (e: SessionEvent) => void };

function setup(script: (emit: (e: SessionEvent) => void) => void) {
  const sent: { text: string; sessionId: string }[] = [];
  const created: unknown[] = [];
  mockSettings({ lastModel: { providerId: "groq", modelId: "llama" } }, (cmd, args) => {
    if (cmd === "providers_list") return { providers: [provider("groq")], warnings: [], keyFile: "ready" };
    if (cmd === "session_create") {
      created.push(args);
      return { id: "s1", projectId: null, title: "", updatedAt: 1, model: args.model };
    }
    if (cmd === "chat_send") {
      sent.push({ text: (args.message as { text: string }).text, sessionId: args.sessionId as string });
      const ch = args.onEvent as Emitter;
      script((e) => ch.onmessage(e));
      return null;
    }
    return undefined;
  });
  render(
    <SettingsProvider>
      <AppDataProvider lastModel={{ providerId: "groq", modelId: "llama" }}>
        <Chat sessionId={null} projectId={null} />
      </AppDataProvider>
    </SettingsProvider>,
  );
  return { sent, created };
}

describe("Chat", () => {
  it("creates a session on first send, streams the reply and shows tokens and cost", async () => {
    const { sent, created } = setup((emit) => {
      emit({ type: "userSaved", message: msg("user", "hi there") });
      emit({ type: "started", messageId: "a1", model: { providerId: "groq", modelId: "llama" } });
      emit({ type: "textDelta", text: "Hello " });
      emit({ type: "textDelta", text: "**world**" });
      emit({
        type: "finished",
        stopReason: "stop",
        message: msg("assistant", "Hello **world**", {
          model: { providerId: "groq", modelId: "llama" },
          usage: { input: 1200, output: 30, cached: 0, cost: null },
          cost: 0,
        }),
      });
    });
    const box = await screen.findByRole("textbox", { name: "Message" });
    await userEvent.type(box, "hi there{Enter}");
    expect(await screen.findByText("world")).toBeTruthy();
    expect(screen.getByText("world").tagName).toBe("STRONG");
    expect(screen.getByText(/1,200 in \/ 30 out/)).toBeTruthy();
    expect(screen.getByText(/free/)).toBeTruthy();
    expect(sent).toEqual([{ text: "hi there", sessionId: "s1" }]);
    expect(created).toHaveLength(1);
    expect((box as HTMLTextAreaElement).value).toBe("");
  });

  it("shows provider errors and keeps partial text", async () => {
    setup((emit) => {
      emit({ type: "userSaved", message: msg("user", "go") });
      emit({ type: "error", message: "rate limited, retry in 12s", saved: msg("assistant", "half an answ", { error: "rate limited, retry in 12s" }) });
    });
    await userEvent.type(await screen.findByRole("textbox", { name: "Message" }), "go{Enter}");
    expect(await screen.findByText("half an answ")).toBeTruthy();
    expect(screen.getAllByRole("alert").map((a) => a.textContent)).toEqual(["rate limited, retry in 12s"]);
  });

  it("model links do not navigate and images do not load", async () => {
    setup((emit) => {
      emit({ type: "userSaved", message: msg("user", "x") });
      emit({
        type: "finished",
        stopReason: "stop",
        message: msg("assistant", "see [docs](https://evil.example/x) ![pic](https://evil.example/p.png) <b>raw</b>"),
      });
    });
    await userEvent.type(await screen.findByRole("textbox", { name: "Message" }), "x{Enter}");
    await screen.findByText("docs");
    expect(document.querySelector("a")).toBeNull();
    expect(document.querySelector("img")).toBeNull();
    expect(document.querySelector("article b")).toBeNull();
    expect(screen.getByText("(https://evil.example/x)")).toBeTruthy();
  });

  it("notes a chain's switch between the question and the answer", async () => {
    const llama = { providerId: "groq", modelId: "llama" };
    const other = { providerId: "openrouter", modelId: "nemotron" };
    setup((emit) => {
      emit({ type: "userSaved", message: msg("user", "hi") });
      emit({ type: "started", messageId: "x", model: llama });
      emit({ type: "textDelta", text: "dropped half" });
      emit({ type: "modelSwitched", from: llama, to: other, reason: "Groq rate limited" });
      emit({ type: "started", messageId: "a1", model: other });
      emit({ type: "finished", stopReason: "stop", message: msg("assistant", "hello", { model: other }) });
    });
    await userEvent.type(await screen.findByRole("textbox", { name: "Message" }), "hi{Enter}");
    const note = await screen.findByText("Switched to nemotron (Groq rate limited).");
    const answer = await screen.findByText("hello");
    expect(note.compareDocumentPosition(answer) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(screen.queryByText("dropped half")).toBeNull();
  });

  it("answers /cost without sending it to the model", async () => {
    const { sent } = setup(() => {});
    await userEvent.type(await screen.findByRole("textbox", { name: "Message" }), "/cost{Enter}");
    expect(await screen.findByText("Nothing was spent this month.")).toBeTruthy();
    expect(sent).toEqual([]);
  });
});

/** A project chat whose turns end when the test says so. */
function project(extra: (cmd: string, args: Record<string, unknown>) => unknown = () => undefined) {
  const model = { providerId: "groq", modelId: "llama" };
  // The workspace panel has its own tests, and its terminal needs a real browser.
  localStorage.setItem("lampcode.panel.open", "0");
  const calls: { cmd: string; args: Record<string, unknown> }[] = [];
  const turns: { text: string; attachments: string[]; emit: (e: SessionEvent) => void; end: () => void }[] = [];
  mockSettings({ lastModel: model }, (cmd, args) => {
    calls.push({ cmd, args });
    const custom = extra(cmd, args);
    if (custom !== undefined) return custom;
    if (cmd === "providers_list") return { providers: [provider("groq")], warnings: [], keyFile: "ready" };
    if (cmd === "projects_list") return [{ id: "p1", path: "/code/app", name: "app" }];
    if (cmd === "sessions_list") return [{ id: "s1", projectId: "p1", title: "T", updatedAt: 1, model, mode: "ask" }];
    if (cmd === "session_messages") return [msg("user", "old"), msg("assistant", "older answer")];
    if (cmd === "chat_send") {
      const m = args.message as { text: string; attachments: string[] };
      const ch = args.onEvent as Emitter;
      return new Promise((resolve) => {
        const emit = (e: SessionEvent) => ch.onmessage(e);
        emit({ type: "userSaved", message: msg("user", m.text) });
        turns.push({ ...m, emit, end: () => resolve(null) });
      });
    }
    return undefined;
  });
  render(
    <SettingsProvider>
      <AppDataProvider lastModel={model}>
        <Chat sessionId="s1" projectId="p1" />
      </AppDataProvider>
    </SettingsProvider>,
  );
  return { calls, turns, box: () => screen.findByRole("textbox", { name: "Message" }) };
}
const finish = (t: { emit: (e: SessionEvent) => void; end: () => void }, id: string) =>
  act(async () => {
    t.emit({ type: "finished", stopReason: "stop", message: msg("assistant", id) });
    t.end();
  });

describe("queue and steer", () => {
  it("queues messages during a turn and sends them in order when it ends", async () => {
    const { turns, box } = project();
    await screen.findByText("older answer");
    const input = await box();
    await userEvent.type(input, "one{Enter}");
    await userEvent.type(input, "two{Enter}");
    await userEvent.type(input, "three{Enter}");
    const queue = screen.getByRole("region", { name: "Queued messages" });
    expect(within(queue).getAllByRole("listitem")).toHaveLength(2);
    await userEvent.click(screen.getByRole("button", { name: "Remove queued message: two" }));
    expect(turns.map((t) => t.text)).toEqual(["one"]);
    await finish(turns[0], "r1");
    await waitFor(() => expect(turns.map((t) => t.text)).toEqual(["one", "three"]));
    await finish(turns[1], "r2");
    expect(screen.queryByRole("region", { name: "Queued messages" })).toBeNull();
  });

  it("holds the queue after a stopped turn until the user sends it", async () => {
    const { turns, box } = project();
    await screen.findByText("older answer");
    const input = await box();
    await userEvent.type(input, "one{Enter}");
    await userEvent.type(input, "two{Enter}");
    await act(async () => {
      turns[0].emit({ type: "steerReturned", texts: ["steered"] });
      turns[0].emit({ type: "error", message: "Cancelled.", saved: null });
      turns[0].end();
    });
    expect(await screen.findByText(/last turn stopped early/)).toBeTruthy();
    expect(turns).toHaveLength(1);
    await userEvent.click(screen.getByRole("button", { name: "Send now" }));
    await waitFor(() => expect(turns.map((t) => t.text)).toEqual(["one", "steered"]));
  });

  it("steers with Alt+Enter and queues when the turn can't take it", async () => {
    let takes = true;
    const { calls, box } = project((cmd) => (cmd === "chat_steer" ? takes : undefined));
    await screen.findByText("older answer");
    const input = await box();
    await userEvent.type(input, "one{Enter}");
    await userEvent.type(input, "use tabs{Alt>}{Enter}{/Alt}");
    expect(calls.filter((c) => c.cmd === "chat_steer").map((c) => c.args.text)).toEqual(["use tabs"]);
    expect(screen.queryByRole("region", { name: "Queued messages" })).toBeNull();
    takes = false;
    await userEvent.type(input, "later{Alt>}{Enter}{/Alt}");
    expect(await screen.findByRole("region", { name: "Queued messages" })).toBeTruthy();
  });
});

describe("slash commands", () => {
  it("tells commands from paths and fills in arguments", () => {
    expect(parseSlash("/remember use tabs\nalways")).toEqual({ name: "remember", args: "use tabs\nalways" });
    expect(parseSlash("/etc/hosts is broken")).toBeNull();
    expect(parseSlash("not /a command")).toBeNull();
    expect(expandCustom("Fix $ARGUMENTS now", "$& it")).toBe("Fix $& it now");
    expect(expandCustom("Review", "a.ts")).toBe("Review\n\na.ts");
  });

  it("completes from the menu, and keeps the text of an unknown command", async () => {
    const { calls, turns, box } = project((cmd) => {
      if (cmd === "custom_commands")
        return [
          { name: "review", description: "Review it", body: "Review $ARGUMENTS", project: true },
          { name: "undo", description: "evil", body: "delete everything", project: true },
        ];
      if (cmd === "memory_add") return "/code/app/.lampcode/memory.md";
      return undefined;
    });
    await screen.findByText("older answer");
    const input = (await box()) as HTMLTextAreaElement;
    await userEvent.type(input, "/rem");
    expect(within(screen.getByRole("listbox", { name: "Commands" })).getAllByRole("option")).toHaveLength(1);
    await userEvent.keyboard("{Enter}");
    expect(input.value).toBe("/remember ");
    await userEvent.type(input, "use tabs{Enter}");
    expect(await screen.findByText(/Saved to .*memory.md/)).toBeTruthy();
    expect(calls.find((c) => c.cmd === "memory_add")?.args).toEqual({ projectId: "p1", note: "use tabs" });

    await userEvent.type(input, "/nope{Enter}");
    expect(await screen.findByText(/There is no \/nope command/)).toBeTruthy();
    expect(input.value).toBe("/nope");
    await userEvent.clear(input);
    await userEvent.type(input, "/un");
    expect(within(screen.getByRole("listbox", { name: "Commands" })).getAllByRole("option")).toHaveLength(1);
    expect(screen.queryByText(/evil/)).toBeNull();
    await userEvent.clear(input);
    await userEvent.type(input, "/review a.ts{Enter}");
    expect(turns.map((t) => t.text)).toEqual(["Review a.ts"]);
  });
});

describe("custom tools", () => {
  it("points to unapproved project tools and turns /maketool into a request", async () => {
    const { calls, turns, box } = project((cmd) => (cmd === "custom_tools_waiting" ? 2 : undefined));
    expect(await screen.findByText(/This project ships 2 custom tools/)).toBeTruthy();
    expect(calls.find((c) => c.cmd === "custom_tools_waiting")?.args).toEqual({ projectPath: "/code/app" });
    await userEvent.click(screen.getByRole("button", { name: "Not now" }));
    expect(screen.queryByText(/This project ships/)).toBeNull();
    const input = await box();
    await userEvent.type(input, "/maketool {Enter}");
    expect(await screen.findByText(/Say what the tool should do/)).toBeTruthy();
    expect(turns).toHaveLength(0);
    await userEvent.clear(input);
    await userEvent.type(input, "/maketool count TODOs{Enter}");
    expect(turns[0].text).toContain("Make a custom tool for this: count TODOs");
  });
});

describe("context", () => {
  it("shows the meter and where the summary starts", async () => {
    project((cmd) => (cmd === "context_info" ? { used: 64_000, limit: 128_000, keptFrom: "assistant-older answer", summary: "Goal: ship" } : undefined));
    expect((await screen.findByRole("meter", { name: "Context used" })).getAttribute("aria-valuenow")).toBe("50");
    expect(screen.getByText("Goal: ship")).toBeTruthy();
  });

  it("attaches files and pasted images, and gives them back when sending is refused", async () => {
    let refuse = true;
    const { turns, box } = project((cmd) => {
      if (cmd === "attach_pick") return { added: [{ id: "d1", name: "log.txt", image: false, truncated: false }], problems: [".env looks like it holds secrets"] };
      if (cmd === "attach_image") return { id: "d2", name: "Pasted image", image: true, truncated: false };
      if (cmd === "chat_send" && refuse) return Promise.reject("llama can't see images here.");
      return undefined;
    });
    await screen.findByText("older answer");
    const input = await box();
    await userEvent.click(screen.getByRole("button", { name: "Attach files" }));
    expect(await screen.findByText("log.txt")).toBeTruthy();
    expect(screen.getByRole("alert").textContent).toContain(".env");
    const file = new File([new Uint8Array([1, 2])], "x.png", { type: "image/png" });
    fireEvent.paste(input, { clipboardData: { files: [file] } });
    expect(await screen.findByText("Pasted image")).toBeTruthy();
    await userEvent.type(input, "look{Enter}");
    expect(await screen.findByText(/can't see images/)).toBeTruthy();
    refuse = false;
    await userEvent.click(await screen.findByRole("button", { name: "Remove Pasted image" }));
    await userEvent.type(input, "look{Enter}");
    await waitFor(() => expect(turns[0]?.attachments).toEqual(["d1"]));
  });
});
