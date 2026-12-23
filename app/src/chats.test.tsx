// Whole-app tests of what spans the sidebar, the chat and the message box.
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { clearMocks } from "@tauri-apps/api/mocks";
import App from "./App";
import { clearDraftsForTest } from "./features/chat/drafts";
import { clearChatsForTest } from "./features/chat/live";
import { mockSettings } from "./test/ipc";
import { provider } from "./test/fixtures";

vi.mock("@xterm/xterm", () => ({ Terminal: class {} }));
vi.mock("@xterm/addon-fit", () => ({ FitAddon: class {} }));
vi.mock("@xterm/xterm/css/xterm.css", () => ({}));

afterEach(() => {
  cleanup();
  clearMocks();
  localStorage.clear();
  clearDraftsForTest();
  clearChatsForTest();
});

const model = { providerId: "groq", modelId: "llama" };
const msg = (id: string, role: string, content: string) => ({
  id, role, content, reasoning: null, toolCalls: [], toolCallId: null, model: null, usage: null, cost: null, error: null, attachments: [], createdAt: 1,
});
type Session = { id: string; projectId: string | null; title: string; updatedAt: number; model: typeof model; mode: string; pinned: boolean; temporary: boolean };
const chat = (id: string, title: string, over: Partial<Session> = {}): Session => ({ id, projectId: null, title, updatedAt: 1, model, mode: "ask", pinned: false, temporary: false, ...over });

function setup({ settings = {}, handle = () => undefined }: { settings?: object; handle?: (cmd: string, args: Record<string, unknown>) => unknown } = {}) {
  let sessions = [chat("s1", "First chat"), chat("s2", "Second chat")];
  const messages: Record<string, unknown[]> = { s1: [msg("m1", "user", "older question"), msg("m2", "assistant", "older answer"), msg("m3", "user", "newer question")] };
  const calls: [string, Record<string, unknown>][] = [];
  mockSettings({ lastModel: model, ...settings }, (cmd, raw) => {
    const args = (raw ?? {}) as Record<string, unknown>;
    calls.push([cmd, args]);
    const own = handle(cmd, args);
    if (own !== undefined) return own;
    const id = args.sessionId as string;
    switch (cmd) {
      case "providers_list":
        return { providers: [provider("groq")], warnings: [], keyFile: "ready" };
      case "projects_list":
        return [{ id: "p1", path: "/code/app", name: "app" }];
      case "sessions_list":
        return sessions;
      case "session_messages":
        return messages[id] ?? [];
      case "session_create": {
        const s = chat("new", "", { projectId: args.projectId as string | null, temporary: args.temporary as boolean });
        sessions = [s, ...sessions];
        return s;
      }
      case "session_rename":
      case "session_pin":
      case "session_keep":
        sessions = sessions.map((s) =>
          s.id !== id ? s : { ...s, ...(cmd === "session_rename" ? { title: args.title as string } : cmd === "session_pin" ? { pinned: args.pinned as boolean } : { temporary: false }) },
        );
        return null;
      case "session_delete":
        sessions = sessions.filter((s) => s.id !== id);
        return null;
      case "session_branch": {
        const s = chat("b1", "First chat (branch)");
        sessions = [s, ...sessions];
        return { session: s, text: args.before ? "newer question" : "", attachments: [] };
      }
      case "chat_send":
      case "context_info":
        return null;
      case "project_paths":
        return ["src/", "src/main.ts", "my notes.md"];
      case "changes_list":
      case "checkpoints_list":
      case "shells_list":
      case "session_todos":
      case "project_files":
        return [];
      default:
        return undefined;
    }
  });
  render(<App />);
  const of = (cmd: string) => calls.filter(([c]) => c === cmd).map(([, a]) => a);
  return { of };
}
const sidebar = () => screen.findByRole("complementary", { name: "Projects and chats" });
const open = async (title: string) => userEvent.click(await within(await sidebar()).findByRole("button", { name: title }));
const box = () => screen.findByRole<HTMLTextAreaElement>("textbox", { name: "Message" });

describe("Chats", () => {
  it("renames and pins from the menu", async () => {
    const { of } = setup();
    const bar = await sidebar();
    await userEvent.click(await within(bar).findByRole("button", { name: "Options for First chat" }));
    await userEvent.click(screen.getByRole("menuitem", { name: "Rename" }));
    const input = screen.getByRole("textbox", { name: "Chat title" });
    expect(document.activeElement).toBe(input);
    await userEvent.clear(input);
    await userEvent.type(input, "Router bug{Enter}");
    expect(await within(bar).findByRole("button", { name: "Router bug" })).toBeTruthy();
    expect(of("session_rename")).toEqual([{ sessionId: "s1", title: "Router bug" }]);

    fireEvent.contextMenu(within(bar).getByRole("button", { name: "Second chat" }));
    await userEvent.click(screen.getByRole("menuitem", { name: "Pin" }));
    const pinned = await within(bar).findByRole("region", { name: "Pinned chats" });
    expect(within(pinned).getByRole("button", { name: "Second chat" })).toBeTruthy();
    expect(within(bar).getAllByRole("button", { name: "Second chat" })).toHaveLength(1);
  });

  it("Escape leaves the title alone", async () => {
    const { of } = setup();
    await userEvent.click(await within(await sidebar()).findByRole("button", { name: "Options for First chat" }));
    await userEvent.click(screen.getByRole("menuitem", { name: "Rename" }));
    await userEvent.type(screen.getByRole("textbox", { name: "Chat title" }), "x{Escape}");
    expect(await within(await sidebar()).findByRole("button", { name: "First chat" })).toBeTruthy();
    expect(of("session_rename")).toEqual([]);
  });

  it("keeps an unsent message per chat, and Up brings back sent ones", async () => {
    setup();
    await open("First chat");
    await screen.findByText("older answer");
    await userEvent.type(await box(), "half a thought");
    await open("Second chat");
    await waitFor(async () => expect((await box()).value).toBe(""));
    await open("First chat");
    await waitFor(async () => expect((await box()).value).toBe("half a thought"));
    // Up inside a text moves the caret as usual.
    await userEvent.type(await box(), "{ArrowUp}");
    expect((await box()).value).toBe("half a thought");
    await userEvent.clear(await box());
    await screen.findByText("older answer");
    await userEvent.type(await box(), "{ArrowUp}");
    expect((await box()).value).toBe("newer question");
    await userEvent.type(await box(), "{ArrowUp}{ArrowUp}");
    expect((await box()).value).toBe("older question");
    await userEvent.type(await box(), "{ArrowDown}{ArrowDown}");
    expect((await box()).value).toBe("");
  });

  it("branches after an answer, and edits a message in a branch", async () => {
    const { of } = setup();
    await open("First chat");
    await userEvent.click(await screen.findByRole("button", { name: "Branch" }));
    expect(await screen.findByRole("heading", { name: "First chat (branch)" })).toBeTruthy();
    expect(of("session_branch")).toEqual([{ sessionId: "s1", messageId: "m2", before: false }]);
    await open("First chat");
    await userEvent.click((await screen.findAllByRole("button", { name: "Edit" }))[1]);
    await waitFor(async () => expect((await box()).value).toBe("newer question"));
    expect(of("chat_send")).toEqual([]);
  });

  it("tries a message again in a branch, once, in the branch", async () => {
    const { of } = setup();
    await open("First chat");
    await userEvent.click((await screen.findAllByRole("button", { name: "Try again" }))[1]);
    await waitFor(() => expect(of("chat_send")).toHaveLength(1));
    expect(of("chat_send")[0]).toMatchObject({ sessionId: "b1", message: { text: "newer question" } });
  });

  it("deletes a temporary chat when another opens, but not for a visit to Settings", async () => {
    const { of } = setup();
    await userEvent.click(await screen.findByRole("button", { name: "Temporary" }));
    expect(screen.getByText(/^Temporary chat:/)).toBeTruthy();
    await userEvent.type(await box(), "psst{Enter}");
    await waitFor(() => expect(of("session_create")[0]).toMatchObject({ temporary: true }));
    await screen.findByRole("button", { name: "Keep this chat" });
    const rail = screen.getByRole("navigation", { name: "Main" });
    await userEvent.click(within(rail).getByRole("button", { name: "Settings" }));
    expect(of("session_delete")).toEqual([]);
    await userEvent.click(within(rail).getByRole("button", { name: /home|chat/i }));
    await screen.findByRole("button", { name: "Keep this chat" });
    await open("First chat");
    await waitFor(() => expect(of("session_delete")).toEqual([{ sessionId: "new" }]));
  });

  it("keeps a temporary chat on request", async () => {
    const { of } = setup();
    await userEvent.click(await screen.findByRole("button", { name: "Temporary" }));
    await userEvent.type(await box(), "psst{Enter}");
    await userEvent.click(await screen.findByRole("button", { name: "Keep this chat" }));
    await waitFor(() => expect(screen.queryByText(/^Temporary chat:/)).toBeNull());
    await open("First chat");
    await screen.findByText("older answer");
    expect(of("session_delete")).toEqual([]);
  });

  it("an approval is still there after a visit to another chat, which stays usable", async () => {
    let emit: (e: object) => void = () => {};
    const { of } = setup({
      handle: (cmd, args) => {
        if (cmd !== "chat_send" || args.sessionId !== "s1") return undefined;
        const ch = args.onEvent as { onmessage: (e: object) => void };
        emit = (e) => act(() => ch.onmessage(e));
        return new Promise(() => {});
      },
    });
    await open("First chat");
    await screen.findByText("older answer");
    await userEvent.type(await box(), "go{Enter}");
    await waitFor(() => expect(of("chat_send")).toHaveLength(1));
    await open("Second chat");
    emit({ type: "userSaved", message: msg("m4", "user", "go") });
    emit({
      type: "approvalRequested",
      request: { id: "a1", callId: "c1", tool: "shell", kind: { kind: "command", command: "npm test", shell: "bash", network: false }, danger: null, always: null, provider: "Groq" },
    });
    expect(await within(await sidebar()).findByText("Approve")).toBeTruthy();
    expect(screen.queryByText("npm test")).toBeNull();
    await userEvent.type(await box(), "other{Enter}");
    await waitFor(() => expect(of("chat_send")).toHaveLength(2));
    expect(of("chat_send")[1]).toMatchObject({ sessionId: "s2" });
    // Another page unmounts the chat altogether.
    await userEvent.click(within(screen.getByRole("navigation", { name: "Main" })).getByRole("button", { name: "Settings" }));
    await userEvent.click(within(screen.getByRole("navigation", { name: "Main" })).getByRole("button", { name: /home|chat/i }));
    await open("First chat");
    expect((await screen.findAllByText(/npm test/)).length).toBeGreaterThan(0);
  });

  it("offers project files for @ and inserts the picked one", async () => {
    setup();
    await userEvent.click(await within(await sidebar()).findByRole("button", { name: /^New chat in app/ }));
    await userEvent.type(await box(), "read @main");
    expect(await screen.findByRole("option", { name: "src/main.ts" })).toBeTruthy();
    await userEvent.keyboard("{Enter}");
    expect((await box()).value).toBe("read @src/main.ts ");
    await userEvent.type(await box(), "@not");
    await screen.findByRole("option", { name: "my notes.md" });
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("listbox")).toBeNull();
  });

  it("finds text in the chat with Ctrl+F", async () => {
    setup();
    await open("First chat");
    await screen.findByText("older answer");
    await userEvent.keyboard("{Control>}f{/Control}");
    await userEvent.type(screen.getByRole("textbox", { name: "Find in this chat" }), "older");
    expect(await screen.findByText("1 of 2")).toBeTruthy();
    await userEvent.keyboard("{Enter}");
    expect(await screen.findByText("2 of 2")).toBeTruthy();
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("search")).toBeNull();
  });

  it("says so when a key was taken out of a message", async () => {
    setup({ handle: (cmd) => (cmd === "session_messages" ? [msg("k1", "user", "why does [REDACTED:groq] fail"), msg("k2", "assistant", "It said [REDACTED:groq].")] : undefined) });
    await open("First chat");
    expect(await screen.findAllByText(/took out something that looks like a key/)).toHaveLength(1);
  });

  it("asks before deleting old chats, and names how many", async () => {
    const { of } = setup({ handle: (cmd) => (cmd === "sessions_expired" ? 3 : cmd === "sessions_purge" ? 3 : undefined) });
    await userEvent.click(within(await screen.findByRole("navigation", { name: "Main" })).getByRole("button", { name: "Settings" }));
    await userEvent.selectOptions(await screen.findByRole("combobox", { name: "Delete old chats" }), "30");
    const sure = await screen.findByRole("button", { name: "Delete 3 chats" });
    expect(of("sessions_purge")).toEqual([]);
    expect(of("settings_patch")).toEqual([]);
    await userEvent.click(sure);
    expect(await screen.findByText("Deleted 3 chats.")).toBeTruthy();
    expect(JSON.parse(of("settings_patch")[0].patch as string)).toEqual({ deleteChatsAfterDays: 30 });
  });

  it("shows usage by day and model", async () => {
    const row = { day: "2026-01-02", providerId: "groq", modelId: "llama", inputTokens: 900, outputTokens: 100, costUsd: 0, replies: 4, unknown: 4 };
    const { of } = setup({ handle: (cmd) => (cmd === "usage_report" ? { days: ["2026-01-01", "2026-01-02"], rows: [row] } : undefined) });
    await userEvent.click(within(await screen.findByRole("navigation", { name: "Main" })).getByRole("button", { name: "Usage" }));
    expect(await screen.findByRole("button", { name: /: 1,000 tokens$/ })).toBeTruthy();
    expect(within(screen.getByRole("table")).getByText("unknown")).toBeTruthy();
    await userEvent.click(screen.getByRole("radio", { name: "7 days" }));
    await waitFor(() => expect(of("usage_report").map((a) => a.days)).toEqual([30, 7]));
  });
});
