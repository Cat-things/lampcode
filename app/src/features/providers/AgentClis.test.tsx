import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { clearMocks } from "@tauri-apps/api/mocks";
import { SettingsProvider } from "../../settings/SettingsProvider";
import { mockSettings } from "../../test/ipc";
import { AgentClisDialog } from "./AgentClis";

afterEach(() => {
  cleanup();
  clearMocks();
});

const cli = (over: object) => ({
  id: "claude",
  name: "Claude Code",
  path: "/usr/bin/claude",
  version: "2.1.0",
  versionError: null,
  unsupported: null,
  docsUrl: "https://example.com",
  confirmed: false,
  ...over,
});

describe("agent CLIs dialog", () => {
  it("detects on open, asks before the first use and then offers the chat", async () => {
    let confirmed = false;
    const confirms: unknown[] = [];
    const saved = mockSettings({}, (cmd, args) => {
      if (cmd === "agent_cli_detect") {
        return [cli({ confirmed }), cli({ id: "aider", name: "Aider", path: null, version: null })];
      }
      if (cmd === "agent_cli_confirm") {
        confirms.push(args);
        confirmed = true;
        return null;
      }
      return undefined;
    });
    render(
      <SettingsProvider>
        <AgentClisDialog onClose={vi.fn()} />
      </SettingsProvider>,
    );
    expect(await screen.findByText("/usr/bin/claude (2.1.0)")).toBeTruthy();
    expect(screen.getByText("Not found on PATH")).toBeTruthy();
    expect(screen.queryByText("Use in chat")).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: "Confirm" }));
    expect(confirms).toHaveLength(0); // the click only asks
    await userEvent.click(screen.getByRole("button", { name: "Allow" }));
    expect(confirms).toEqual([{ id: "claude", path: "/usr/bin/claude", version: "2.1.0" }]);

    await userEvent.click(await screen.findByRole("button", { name: "Use in chat" }));
    expect(saved.at(-1)?.lastModel).toEqual({ providerId: "agent:claude", modelId: "claude" });
  });

  it("lists a CLI without a one-shot mode as unsupported and offers no confirmation", async () => {
    mockSettings({}, (cmd) =>
      cmd === "agent_cli_detect" ? [cli({ unsupported: "unsupported: no documented non-interactive mode" })] : undefined,
    );
    render(
      <SettingsProvider>
        <AgentClisDialog onClose={vi.fn()} />
      </SettingsProvider>,
    );
    expect(await screen.findByText("unsupported: no documented non-interactive mode")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Confirm" })).toBeNull();
  });
});
