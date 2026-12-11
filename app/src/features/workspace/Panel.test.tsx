import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { clearMocks } from "@tauri-apps/api/mocks";
import { mockSettings } from "../../test/ipc";
import { SettingsProvider } from "../../settings/SettingsProvider";
import { Panel } from "./Panel";

// xterm draws with real layout and canvas measurements jsdom doesn't have.
const written: string[] = [];
vi.mock("@xterm/xterm", () => ({
  Terminal: class {
    loadAddon() {}
    open() {}
    write(t: string) {
      written.push(t);
    }
    reset() {
      written.length = 0;
    }
    dispose() {}
  },
}));
vi.mock("@xterm/addon-fit", () => ({ FitAddon: class { fit() {} } }));
vi.mock("@xterm/xterm/css/xterm.css", () => ({}));

afterEach(() => {
  cleanup();
  clearMocks();
  written.length = 0;
});

const change = {
  path: "src/a.rs",
  before: "fn a() {}\n",
  after: "fn a() { lamp() }\n",
  existedBefore: true,
  existsNow: true,
  binary: false,
};
const checkpoint = { id: "cp1", turnId: "u1", label: "rename things", createdAt: 1, undone: false, files: ["src/a.rs"] };

function setup(extra: (cmd: string, args: Record<string, unknown>) => unknown) {
  const calls: { cmd: string; args: Record<string, unknown> }[] = [];
  mockSettings({}, (cmd, args) => {
    calls.push({ cmd, args });
    return extra(cmd, args);
  });
  render(
    <SettingsProvider>
      <Panel sessionId="s1" tick={0} busy={false} />
    </SettingsProvider>,
  );
  return calls;
}

describe("Panel", () => {
  it("lists changed files with their diff and confirms before reverting one", async () => {
    const calls = setup((cmd) => {
      if (cmd === "changes_list") return [change];
      if (cmd === "checkpoints_list") return [checkpoint];
      if (cmd === "change_revert") return null;
      if (cmd === "shells_list") return [];
      return undefined;
    });
    const files = await screen.findByRole("list", { name: "Changed files" });
    expect(await within(files).findByText("src/a.rs")).toBeTruthy();
    expect(within(files).getByText("modified")).toBeTruthy();
    await waitFor(() => expect(screen.getByLabelText("Changes to src/a.rs").textContent).toContain("lamp()"));

    await userEvent.click(within(files).getByRole("button", { name: "Revert" }));
    expect(calls.some((c) => c.cmd === "change_revert")).toBe(false);
    await userEvent.click(within(files).getByRole("button", { name: "Revert a.rs?" }));
    await waitFor(() => expect(calls.find((c) => c.cmd === "change_revert")?.args).toMatchObject({ sessionId: "s1", path: "src/a.rs" }));
  });

  it("undoes the last turn and reports what was overwritten", async () => {
    setup((cmd) => {
      if (cmd === "changes_list") return [change];
      if (cmd === "checkpoints_list") return [checkpoint];
      if (cmd === "checkpoint_undo") return { restored: ["src/a.rs"], changedSince: ["src/a.rs"], checkpoints: 1 };
      if (cmd === "shells_list") return [];
      return undefined;
    });
    const timeline = await screen.findByRole("region", { name: "Checkpoints" });
    expect(await within(timeline).findByText(/rename things/)).toBeTruthy();
    await userEvent.click(within(timeline).getByRole("button", { name: "Undo last turn" }));
    expect(await within(timeline).findByText(/Put back 1 file\. These had been changed since/)).toBeTruthy();
  });

  it("disables undo and revert while the agent is working", async () => {
    mockSettings({}, (cmd) => {
      if (cmd === "changes_list") return [change];
      if (cmd === "checkpoints_list") return [checkpoint];
      if (cmd === "shells_list") return [];
      return undefined;
    });
    render(
      <SettingsProvider>
        <Panel sessionId="s1" tick={0} busy />
      </SettingsProvider>,
    );
    const undo = await screen.findByRole("button", { name: "Undo last turn" });
    await waitFor(() => expect((undo as HTMLButtonElement).disabled).toBe(true));
    expect(((await screen.findByRole("button", { name: "Revert" })) as HTMLButtonElement).disabled).toBe(true);
  });

  it("opens a file from the tree in the editor", async () => {
    setup((cmd, args) => {
      if (cmd === "changes_list") return [];
      if (cmd === "checkpoints_list") return [];
      if (cmd === "shells_list") return [];
      if (cmd === "project_files")
        return args.dir === ""
          ? [
              { name: "src", path: "src", dir: true },
              { name: "README.md", path: "README.md", dir: false },
            ]
          : [{ name: "main.rs", path: "src/main.rs", dir: false }];
      if (cmd === "project_file_read") return { path: args.path, text: "fn main() {}\n", size: 13, note: null };
      return undefined;
    });
    await userEvent.click(await screen.findByRole("tab", { name: "Files" }));
    const tree = await screen.findByRole("tree", { name: "Project files" });
    await userEvent.click(within(tree).getByRole("button", { name: /src/ }));
    await userEvent.click(await within(tree).findByRole("button", { name: /main\.rs/ }));
    expect(screen.getByRole("tab", { name: "Editor" }).getAttribute("aria-selected")).toBe("true");
    await waitFor(() => expect(screen.getByLabelText("Editing src/main.rs").textContent).toContain("fn main()"));
  });

  it("shows the agent's todo list with progress", async () => {
    setup((cmd) => {
      if (cmd === "shells_list") return [];
      if (cmd === "changes_list" || cmd === "checkpoints_list") return [];
      if (cmd === "session_todos")
        return [
          { content: "read the code", status: "completed" },
          { content: "fix the bug", status: "in_progress" },
          { content: "add a test", status: "pending" },
        ];
      return undefined;
    });
    await userEvent.click(await screen.findByRole("tab", { name: "Todo" }));
    expect(await screen.findByText("1 of 3 done")).toBeTruthy();
    expect(screen.getByText("(in progress)")).toBeTruthy();
  });

  it("streams a running command into the terminal and can stop it", async () => {
    const calls = setup((cmd) => {
      if (cmd === "changes_list" || cmd === "checkpoints_list") return [];
      if (cmd === "shells_list")
        return [{ id: "sh1", command: "cargo test", startedAt: 1, running: true, exitCode: null, killed: false }];
      if (cmd === "shell_read") return { text: "running 3 tests\n", next: 16, gap: false };
      if (cmd === "shell_stop") return null;
      return undefined;
    });
    await userEvent.click(await screen.findByRole("tab", { name: "Terminal" }));
    await waitFor(() => expect(written.join("")).toContain("running 3 tests"));
    await userEvent.click(screen.getByRole("button", { name: "Stop" }));
    await waitFor(() => expect(calls.find((c) => c.cmd === "shell_stop")?.args).toMatchObject({ shellId: "sh1" }));
  });

  it("moves between tabs with the arrow keys", async () => {
    setup((cmd) => (cmd === "changes_list" || cmd === "checkpoints_list" || cmd === "shells_list" ? [] : undefined));
    const changes = await screen.findByRole("tab", { name: "Changes" });
    changes.focus();
    await userEvent.keyboard("{ArrowRight}");
    expect(screen.getByRole("tab", { name: "Files" }).getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement?.textContent).toBe("Files");
  });
});
