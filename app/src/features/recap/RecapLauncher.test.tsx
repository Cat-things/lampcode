import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { clearMocks } from "@tauri-apps/api/mocks";
import { SettingsProvider } from "../../settings/SettingsProvider";
import { mockSettings } from "../../test/ipc";
import type { Settings_Serialize } from "../../ipc/bindings";
import { RecapLauncher } from "./RecapLauncher";
import { RECAP } from "./fixture";
import { openRecap } from "./recap";

vi.mock("./recap", async (orig) => ({
  ...(await orig<typeof import("./recap")>()),
  // jsdom has no 2D canvas; the PNG bytes only need the right signature.
  cardToPng: async () => new Blob([new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])]),
}));

afterEach(() => {
  cleanup();
  clearMocks();
});

const DEC_20 = () => new Date(2026, 11, 20, 9);
const DEC_19 = () => new Date(2026, 11, 19, 9);

function setup(initial: Partial<Settings_Serialize>, recap = RECAP) {
  const calls: { cmd: string; args: Record<string, unknown> }[] = [];
  const saved = mockSettings(initial, (cmd, args) => {
    calls.push({ cmd, args });
    if (cmd === "recap_get") return { ...recap, year: args.year as number };
    if (cmd === "recap_save_png") return "C:/Users/me/lampcode-2026-recap.png";
    return undefined;
  });
  return { calls, saved };
}

const ui = (now: () => Date) =>
  render(
    <SettingsProvider>
      <RecapLauncher now={now} />
      <p>loaded</p>
    </SettingsProvider>,
  );

describe("RecapLauncher", () => {
  it("opens on its own from December 20 and remembers the year", async () => {
    const { saved } = setup({});
    ui(DEC_20);
    expect(await screen.findByRole("dialog", { name: /your 2026/i })).toBeTruthy();
    await waitFor(() => expect(saved.at(-1)?.recapShownYear).toBe(2026));
  });

  it("does not open before December 20, when turned off, or once already shown", async () => {
    for (const [initial, now] of [
      [{}, DEC_19],
      [{ recapDisabled: true }, DEC_20],
      [{ recapShownYear: 2026 }, DEC_20],
    ] as const) {
      const { calls } = setup(initial);
      ui(now);
      await screen.findByText("loaded");
      await new Promise((r) => setTimeout(r, 20));
      expect(screen.queryByRole("dialog")).toBeNull();
      expect(calls.some((c) => c.cmd === "recap_get")).toBe(false);
      cleanup();
      clearMocks();
    }
  });

  it("stays closed and unmarked when the year has no chats", async () => {
    const { saved } = setup({}, { ...RECAP, chats: 0, prompts: 0 });
    ui(DEC_20);
    await screen.findByText("loaded");
    await new Promise((r) => setTimeout(r, 20));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(saved.some((s) => s.recapShownYear === 2026)).toBe(false);
  });

  it("walks through the slides with buttons and arrow keys, then saves the card", async () => {
    const { calls } = setup({ recapShownYear: 2026 });
    ui(DEC_20);
    await screen.findByText("loaded");
    act(() => openRecap());
    const dialog = await screen.findByRole("dialog", { name: /your 2026/i });
    expect(dialog.textContent).toContain("Nothing was sent anywhere");

    await userEvent.click(screen.getByRole("button", { name: "Next" }));
    expect(dialog.textContent).toContain("1,337");
    await userEvent.keyboard("{ArrowRight}{ArrowRight}{ArrowRight}");
    expect(dialog.textContent).toContain("secret-client-project");
    await userEvent.keyboard("{ArrowRight}");

    await userEvent.click(screen.getByRole("button", { name: "Save image" }));
    await screen.findByText(/Saved to/);
    const save = calls.find((c) => c.cmd === "recap_save_png");
    expect(save?.args.year).toBe(2026);
    expect(save?.args.png).toEqual([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
  });

  it("closes with Escape", async () => {
    setup({});
    ui(DEC_20);
    await screen.findByRole("dialog");
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("dialog")).toBeNull();
  });
});
