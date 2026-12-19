import { afterEach, describe, expect, it } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { clearMocks } from "@tauri-apps/api/mocks";
import { SettingsProvider } from "../../settings/SettingsProvider";
import { AppDataProvider } from "../../state/AppData";
import { SettingsPage } from "./SettingsPage";
import { mockSettings } from "../../test/ipc";

afterEach(() => {
  cleanup();
  clearMocks();
  delete document.documentElement.dataset.theme;
});

const ui = () =>
  render(
    <SettingsProvider>
      <AppDataProvider lastModel={null}>
        <SettingsPage />
      </AppDataProvider>
    </SettingsProvider>,
  );

describe("SettingsPage", () => {
  it("switching theme saves it and applies it to the document", async () => {
    const saved = mockSettings({ theme: "dark", updateCheck: "disabled" });
    ui();
    await userEvent.click(await screen.findByRole("radio", { name: "Light" }));
    expect(saved.at(-1)?.theme).toBe("light");
    expect(document.documentElement.dataset.theme).toBe("light");
  });

  it("the yearly recap can be turned off and back on", async () => {
    const saved = mockSettings({ theme: "dark", updateCheck: "disabled" });
    ui();
    const toggle = await screen.findByRole("switch", { name: /yearly recap/i });
    expect(toggle.getAttribute("aria-checked")).toBe("true");
    await userEvent.click(toggle);
    expect(saved.at(-1)?.recapDisabled).toBe(true);
    await userEvent.click(toggle);
    expect(saved.at(-1)?.recapDisabled).toBe(false);
  });

  it("update checks can be turned on later", async () => {
    const saved = mockSettings({ theme: "dark", updateCheck: "disabled" });
    ui();
    const toggle = await screen.findByRole("switch", { name: /check for updates/i });
    expect(toggle.getAttribute("aria-checked")).toBe("false");
    await userEvent.click(toggle);
    expect(saved.at(-1)?.updateCheck).toBe("enabled");
  });

  it("has the keychain test", async () => {
    mockSettings({ theme: "dark", updateCheck: "disabled" });
    ui();
    expect(await screen.findByRole("button", { name: "Test keychain" })).toBeTruthy();
  });

  it("deletes all sessions only after typing the confirmation word", async () => {
    const calls: string[] = [];
    mockSettings({}, (cmd) => {
      if (["sessions_delete_all", "data_export", "delete_everything"].includes(cmd)) {
        calls.push(cmd);
        return cmd === "data_export" ? "C:/out/lampcode-export.json" : null;
      }
      return undefined;
    });
    ui();
    await userEvent.click(await screen.findByRole("button", { name: "Export all data" }));
    expect(await screen.findByText(/Exported to C:\/out\/lampcode-export.json/)).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Delete all sessions" }));
    const confirm = screen.getByRole("button", { name: "Delete" });
    expect((confirm as HTMLButtonElement).disabled).toBe(true);
    await userEvent.type(screen.getByLabelText(/to confirm/), "delete");
    await userEvent.click(confirm);
    expect(await screen.findByText("All sessions were deleted.")).toBeTruthy();
    expect(calls).toEqual(["data_export", "sessions_delete_all"]);
  });

  it("toggles a built-in danger rule and saves the user's own rules", async () => {
    const saved = mockSettings({}, (cmd) =>
      cmd === "security_defaults"
        ? { danger: [{ id: "git-reset-hard", pattern: "x", reason: "Discards uncommitted work" }], deny: [".env*"] }
        : undefined,
    );
    ui();
    await userEvent.click(await screen.findByRole("checkbox", { name: /Discards uncommitted work/ }));
    expect(saved.at(-1)?.dangerDisabled).toEqual(["git-reset-hard"]);
    await userEvent.type(screen.getByLabelText(/Your own patterns/), "secrets/");
    await userEvent.type(screen.getByLabelText(/Your own rules/), "terraform destroy");
    await userEvent.click(screen.getByRole("button", { name: "Save rules" }));
    expect(saved.at(-1)?.denyPatterns).toEqual(["secrets/"]);
    expect(saved.at(-1)?.dangerExtra).toEqual([{ id: "user:1", pattern: "terraform destroy", reason: "Matches one of your danger rules" }]);
  });
});
