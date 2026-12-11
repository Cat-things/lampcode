import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { clearMocks } from "@tauri-apps/api/mocks";
import { SettingsProvider } from "../../settings/SettingsProvider";
import { AppDataProvider } from "../../state/AppData";
import { mockSettings } from "../../test/ipc";
import { provider } from "../../test/fixtures";
import { Chat } from "./Chat";

vi.mock("@xterm/xterm", () => ({
  Terminal: class {
    loadAddon() {}
    open() {}
    write() {}
    reset() {}
    dispose() {}
  },
}));
vi.mock("@xterm/addon-fit", () => ({ FitAddon: class { fit() {} } }));
vi.mock("@xterm/xterm/css/xterm.css", () => ({}));

afterEach(() => {
  cleanup();
  clearMocks();
  localStorage.clear();
});

const model = { providerId: "groq", modelId: "llama" };

function setup(undo: () => unknown) {
  const sent: string[] = [];
  mockSettings({ lastModel: model }, (cmd) => {
    if (cmd === "providers_list") return { providers: [provider("groq")], warnings: [], ageLocked: false };
    if (cmd === "projects_list") return [{ id: "p1", path: "/code/app", name: "app" }];
    if (cmd === "sessions_list") return [{ id: "s1", projectId: "p1", title: "Fix it", updatedAt: 1, model, mode: "ask" }];
    if (cmd === "session_messages") return [];
    if (cmd === "checkpoint_undo") return undo();
    if (cmd === "chat_send") {
      sent.push("sent");
      return null;
    }
    if (["changes_list", "checkpoints_list", "shells_list", "session_todos"].includes(cmd)) return [];
    return undefined;
  });
  render(
    <SettingsProvider>
      <AppDataProvider lastModel={model}>
        <Chat sessionId="s1" projectId="p1" />
      </AppDataProvider>
    </SettingsProvider>,
  );
  return { sent };
}

describe("Chat workspace", () => {
  it("/undo reverts the last turn's files instead of sending a message", async () => {
    const { sent } = setup(() => ({ restored: ["a.txt", "b.txt"], changedSince: [], checkpoints: 1 }));
    const box = await screen.findByRole("textbox", { name: "Message" });
    await userEvent.type(box, "/undo{Enter}");
    expect(await screen.findByText(/Undid the last turn's changes: put back 2 files \(a\.txt, b\.txt\)/)).toBeTruthy();
    expect(sent).toEqual([]);
  });

  it("/undo explains when there is nothing to undo", async () => {
    setup(() => {
      throw "There are no agent changes to undo in this chat.";
    });
    await userEvent.type(await screen.findByRole("textbox", { name: "Message" }), "/undo{Enter}");
    expect((await screen.findByRole("alert")).textContent).toContain("no agent changes to undo");
  });

  it("Ctrl+J and the header button toggle the workspace, and it stays as left", async () => {
    setup(() => null);
    expect(await screen.findByRole("complementary", { name: "Workspace" })).toBeTruthy();
    await userEvent.keyboard("{Control>}j{/Control}");
    await waitFor(() => expect(screen.queryByRole("complementary", { name: "Workspace" })).toBeNull());
    expect(localStorage.getItem("lampcode.panel.open")).toBe("0");
    await userEvent.click(screen.getByRole("button", { name: "Workspace" }));
    expect(await screen.findByRole("complementary", { name: "Workspace" })).toBeTruthy();
  });

  it("the resize handle works from the keyboard", async () => {
    setup(() => null);
    const handle = await screen.findByRole("separator", { name: "Resize the workspace" });
    expect(handle.getAttribute("aria-valuenow")).toBe("440");
    handle.focus();
    await userEvent.keyboard("{ArrowLeft}");
    expect(handle.getAttribute("aria-valuenow")).toBe("464");
  });
});
