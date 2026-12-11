import { afterEach, describe, expect, it } from "vitest";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { commands, type Settings_Serialize } from "../ipc/bindings";
import { DEFAULT_SETTINGS } from "../test/ipc";
import { applyPatch } from "./edits";
import { SettingsProvider, useSettings } from "./SettingsProvider";

afterEach(() => {
  cleanup();
  clearMocks();
});

function Probe() {
  const { settings, update, reload } = useSettings();
  return (
    <div>
      <p data-testid="theme">{settings.theme}</p>
      <p data-testid="optin">{Object.keys(settings.remoteOptin ?? {}).join(",")}</p>
      <button onClick={() => void update({ theme: "light" })}>light</button>
      <button
        onClick={async () => {
          await commands.serverAdd({ address: "10.0.0.5:8080", protocol: "openai_chat", token: null } as never);
          await reload();
        }}
      >
        add server
      </button>
      <button onClick={() => void commands.serverAdd({ address: "x", protocol: "openai_chat", token: null } as never)}>
        add server without reload
      </button>
    </div>
  );
}

/** A backend that owns the stored settings, like the real one. */
function backend(notice = false) {
  let stored: Settings_Serialize = { ...DEFAULT_SETTINGS };
  mockIPC((cmd, args) => {
    const a = (args ?? {}) as Record<string, unknown>;
    if (cmd === "settings_get") return stored;
    if (cmd === "settings_patch") {
      // Like the backend: the patch is applied to what is stored now.
      stored = applyPatch(stored, JSON.parse(a.patch as string));
      return stored;
    }
    if (cmd === "settings_reset_notice") return notice;
    if (cmd === "server_add") {
      stored = { ...stored, remoteOptin: { ...stored.remoteOptin, "new-server": "10.0.0.5" } };
      return { id: "new-server" };
    }
    return null;
  });
  return () => stored;
}

describe("settings saves", () => {
  it("a later theme change does not drop what a backend command wrote", async () => {
    const stored = backend();
    render(
      <SettingsProvider>
        <Probe />
      </SettingsProvider>,
    );
    await screen.findByTestId("theme");
    // The backend writes settings (consent for the new server) while this window holds an older copy.
    await userEvent.click(screen.getByRole("button", { name: "add server without reload" }));
    await waitFor(() => expect(stored().remoteOptin["new-server"]).toBe("10.0.0.5"));

    await userEvent.click(screen.getByRole("button", { name: "light" }));
    await waitFor(() => expect(stored().theme).toBe("light"));
    expect(stored().remoteOptin["new-server"]).toBe("10.0.0.5");
    await waitFor(() => expect(screen.getByTestId("optin").textContent).toBe("new-server"));
  });

  it("reload shows what the backend stored", async () => {
    backend();
    render(
      <SettingsProvider>
        <Probe />
      </SettingsProvider>,
    );
    await screen.findByTestId("theme");
    await userEvent.click(screen.getByRole("button", { name: "add server" }));
    await waitFor(() => expect(screen.getByTestId("optin").textContent).toBe("new-server"));
  });

  it("a patch can not replace per-entry or backend-owned maps", async () => {
    const stored = backend();
    function Patcher() {
      const { update } = useSettings();
      return (
        <button onClick={() => void update({ theme: "light", remoteOptin: {}, disabledProviders: ["x"] })}>patch</button>
      );
    }
    render(
      <SettingsProvider>
        <Patcher />
      </SettingsProvider>,
    );
    await userEvent.click(await screen.findByRole("button", { name: "patch" }));
    await waitFor(() => expect(stored().theme).toBe("light"));
    expect(stored().disabledProviders).toEqual([]);
  });

  it("says once that unreadable settings were reset", async () => {
    backend(true);
    render(
      <SettingsProvider>
        <Probe />
      </SettingsProvider>,
    );
    const status = await screen.findByRole("status");
    expect(status.textContent).toMatch(/could not be read/);
    await userEvent.click(screen.getByRole("button", { name: "Dismiss" }));
    expect(screen.queryByRole("status")).toBeNull();
  });
});
