import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { clearMocks } from "@tauri-apps/api/mocks";
import { SettingsProvider } from "../../settings/SettingsProvider";
import { AppDataProvider } from "../../state/AppData";
import { mockSettings } from "../../test/ipc";
import { provider } from "../../test/fixtures";
import { DetectedSection } from "./Detected";

afterEach(() => {
  cleanup();
  clearMocks();
  vi.useRealTimers();
});

type Server = {
  port: number;
  presetId: string | null;
  candidates: string[];
  label: string;
  authRequired: boolean;
};

const lmstudio: Server = {
  port: 1234,
  presetId: "lmstudio",
  candidates: ["lmstudio"],
  label: "LM Studio on :1234",
  authRequired: false,
};
const shared: Server = {
  port: 8080,
  presetId: null,
  candidates: ["localai", "llamafile"],
  label: "a local OpenAI-compatible server on :8080",
  authRequired: false,
};

function setup(handlers: { list: () => unknown; rescan?: () => unknown }, onSelect = vi.fn()) {
  const calls: string[] = [];
  mockSettings({}, (cmd) => {
    if (cmd === "providers_list") {
      return {
        providers: [provider("lmstudio", { name: "LM Studio" }), provider("localai", { name: "LocalAI" }), provider("llamafile", { name: "llamafile" })],
        warnings: [],
        ageLocked: false,
      };
    }
    if (cmd === "detect_list") {
      calls.push(cmd);
      return handlers.list();
    }
    if (cmd === "detect_rescan") {
      calls.push(cmd);
      return handlers.rescan?.();
    }
    return undefined;
  });
  render(
    <SettingsProvider>
      <AppDataProvider lastModel={null}>
        <DetectedSection onSelect={onSelect} />
      </AppDataProvider>
    </SettingsProvider>,
  );
  return { calls, onSelect };
}

describe("DetectedSection", () => {
  it("lists an attributed server and opens its provider on click", async () => {
    const { onSelect } = setup({ list: () => ({ scanning: false, servers: [lmstudio] }) });
    expect(await screen.findByRole("heading", { name: "Detected locally" })).toBeTruthy();
    expect(await screen.findByText("LM Studio on :1234")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Open LM Studio" }));
    expect(onSelect).toHaveBeenCalledWith("lmstudio");
  });

  it("reports an unattributed port with its candidates and lets the user pick", async () => {
    const { onSelect } = setup({ list: () => ({ scanning: false, servers: [shared] }) });
    expect(await screen.findByText(/Found a local OpenAI-compatible server on :8080/)).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "It is LocalAI" }));
    expect(onSelect).toHaveBeenCalledWith("localai");
    expect(screen.getByRole("button", { name: "It is llamafile" })).toBeTruthy();
  });

  it("says nothing is enabled automatically", async () => {
    setup({ list: () => ({ scanning: false, servers: [lmstudio] }) });
    expect(await screen.findByText(/nothing is enabled or sent until you pick a model/i)).toBeTruthy();
  });

  it("notes when a server wants a key", async () => {
    setup({ list: () => ({ scanning: false, servers: [{ ...lmstudio, authRequired: true }] }) });
    expect(await screen.findByText(/needs an API key/i)).toBeTruthy();
  });

  it("shows an empty state when nothing answered", async () => {
    setup({ list: () => ({ scanning: false, servers: [] }) });
    expect(await screen.findByText("No local model servers found on this machine.")).toBeTruthy();
  });

  it("rescans only when asked and shows the new result", async () => {
    const { calls } = setup({
      list: () => ({ scanning: false, servers: [] }),
      rescan: () => ({ scanning: false, servers: [lmstudio] }),
    });
    await screen.findByText("No local model servers found on this machine.");
    expect(calls).toEqual(["detect_list"]);
    await userEvent.click(screen.getByRole("button", { name: "Rescan" }));
    expect(await screen.findByText("LM Studio on :1234")).toBeTruthy();
    expect(calls.filter((c) => c === "detect_rescan").length).toBe(1);
  });

  it("waits for the startup scan to finish without probing again", async () => {
    let n = 0;
    const { calls } = setup({
      list: () => (++n < 3 ? { scanning: true, servers: [] } : { scanning: false, servers: [lmstudio] }),
    });
    expect(await screen.findByText(/Scanning/)).toBeTruthy();
    await waitFor(() => expect(screen.getByText("LM Studio on :1234")).toBeTruthy(), { timeout: 3000 });
    expect(calls.every((c) => c === "detect_list")).toBe(true);
  });
});
