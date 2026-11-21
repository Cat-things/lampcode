import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { clearMocks } from "@tauri-apps/api/mocks";
import { SettingsProvider } from "../../settings/SettingsProvider";
import { mockSettings } from "../../test/ipc";
import { AIDER_NOTE, AgentClisDialog, CONFIRM_COPY, DETECT_COPY, SHIM_NOTE } from "./AgentClis";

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
  authEnv: ["ANTHROPIC_API_KEY"],
  envAllow: [],
  ...over,
});

function open(extra: (cmd: string, args: Record<string, unknown>) => unknown) {
  const detects: number[] = [];
  const saved = mockSettings({}, (cmd, args) => {
    if (cmd === "agent_cli_detect") {
      detects.push(1);
    }
    return extra(cmd, args);
  });
  render(
    <SettingsProvider>
      <AgentClisDialog onClose={vi.fn()} />
    </SettingsProvider>,
  );
  return { saved, detects };
}

describe("agent CLIs dialog", () => {
  it("runs nothing until Detect is pressed, then asks before the first use and offers the chat", async () => {
    let confirmed = false;
    const confirms: unknown[] = [];
    const { saved, detects } = open((cmd, args) => {
      if (cmd === "agent_cli_detect") {
        return [cli({ confirmed }), cli({ id: "aider", name: "Aider", path: null, version: null, authEnv: [] })];
      }
      if (cmd === "agent_cli_confirm") {
        confirms.push(args);
        confirmed = true;
        return null;
      }
      return undefined;
    });
    expect(await screen.findByText(DETECT_COPY)).toBeTruthy();
    expect(detects).toHaveLength(0); // opening the dialog detects nothing

    await userEvent.click(await screen.findByRole("button", { name: "Detect" }));
    expect(await screen.findByText("/usr/bin/claude (2.1.0)")).toBeTruthy();
    expect(screen.getByText("Not found on PATH")).toBeTruthy();
    expect(screen.queryByText("Use in chat")).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: "Confirm" }));
    expect(confirms).toHaveLength(0); // the click only asks
    await userEvent.click(screen.getByRole("button", { name: "Allow" }));
    expect(confirms).toEqual([{ id: "claude", path: "/usr/bin/claude", version: "2.1.0", envAllow: [] }]);

    await userEvent.click(await screen.findByRole("button", { name: "Use in chat" }));
    expect(saved.at(-1)?.lastModel).toEqual({ providerId: "agent:claude", modelId: "claude" });
  });

  it("states plainly what the program can do, and mentions aider and script launchers where they apply", async () => {
    open((cmd) =>
      cmd === "agent_cli_detect"
        ? [cli({}), cli({ id: "aider", name: "Aider", path: "C:\\npm\\aider.cmd", authEnv: [] })]
        : undefined,
    );
    await userEvent.click(await screen.findByRole("button", { name: "Detect" }));
    await screen.findByText("/usr/bin/claude (2.1.0)");
    const confirmButtons = screen.getAllByRole("button", { name: "Confirm" });
    await userEvent.click(confirmButtons[0]);
    expect(CONFIRM_COPY).toMatch(/edit files/);
    expect(CONFIRM_COPY).toMatch(/run commands/);
    expect(CONFIRM_COPY).toMatch(/git commits/);
    expect(CONFIRM_COPY).toMatch(/settings and hooks/);
    expect(screen.getByRole("group", { name: "Confirm Claude Code" }).textContent).toContain(CONFIRM_COPY);
    expect(screen.queryByText(AIDER_NOTE)).toBeNull();

    await userEvent.click(confirmButtons[1]);
    expect(screen.getByText(AIDER_NOTE)).toBeTruthy();
    expect(screen.getByText(SHIM_NOTE)).toBeTruthy();
  });

  it("sends only the auth variables the user ticked", async () => {
    const confirms: Record<string, unknown>[] = [];
    open((cmd, args) => {
      if (cmd === "agent_cli_detect") return [cli({})];
      if (cmd === "agent_cli_confirm") {
        confirms.push(args);
        return null;
      }
      return undefined;
    });
    await userEvent.click(await screen.findByRole("button", { name: "Detect" }));
    await userEvent.click(await screen.findByRole("button", { name: "Confirm" }));
    await userEvent.click(screen.getByLabelText("Pass ANTHROPIC_API_KEY from my environment"));
    await userEvent.click(screen.getByRole("button", { name: "Allow" }));
    expect(confirms[0].envAllow).toEqual(["ANTHROPIC_API_KEY"]);
  });

  it("Forget revokes the confirmation of a confirmed CLI", async () => {
    const revokes: unknown[] = [];
    let confirmed = true;
    open((cmd, args) => {
      if (cmd === "agent_cli_detect") return [cli({ confirmed })];
      if (cmd === "agent_cli_revoke") {
        revokes.push(args);
        confirmed = false;
        return null;
      }
      return undefined;
    });
    await userEvent.click(await screen.findByRole("button", { name: "Detect" }));
    await userEvent.click(await screen.findByRole("button", { name: "Forget" }));
    expect(revokes).toEqual([{ path: "/usr/bin/claude" }]);
    // The list refreshes and the CLI must be confirmed again.
    expect(await screen.findByRole("button", { name: "Confirm" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Forget" })).toBeNull();
  });

  it("lists a CLI without a one-shot mode as unsupported and offers no confirmation", async () => {
    open((cmd) =>
      cmd === "agent_cli_detect" ? [cli({ unsupported: "unsupported: no documented non-interactive mode" })] : undefined,
    );
    await userEvent.click(await screen.findByRole("button", { name: "Detect" }));
    expect(await screen.findByText("unsupported: no documented non-interactive mode")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Confirm" })).toBeNull();
  });
});
