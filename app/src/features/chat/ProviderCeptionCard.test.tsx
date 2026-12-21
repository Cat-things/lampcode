import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import { clearMocks } from "@tauri-apps/api/mocks";
import { SettingsProvider } from "../../settings/SettingsProvider";
import { mockSettings } from "../../test/ipc";
import { CEPTION_BODY, CEPTION_TITLE, ProviderCeptionCard, TURTLES_TOAST, TURTLES_TOAST_MS } from "./ProviderCeptionCard";

function matchMedia(reduced: boolean) {
  vi.stubGlobal("matchMedia", (q: string) => ({
    matches: q.includes("reduce") ? reduced : false,
    media: q,
    addEventListener: () => {},
    removeEventListener: () => {},
  }));
}

beforeEach(() => matchMedia(false));
afterEach(() => {
  cleanup();
  clearMocks();
  vi.unstubAllGlobals();
});

const card = (
  <SettingsProvider>
    <ProviderCeptionCard kind="loop" hops={2} />
  </SettingsProvider>
);

describe("ProviderCeptionCard", () => {
  it("uses the exact copy", async () => {
    mockSettings({ achievements: ["turtles"] });
    render(card);
    expect(await screen.findByText(CEPTION_TITLE)).toBeTruthy();
    expect(CEPTION_TITLE + " " + CEPTION_BODY).toBe(
      "Provider-ception detected. LampCode asked ScoutCode who asked OpenCode who asked LampCode. Nobody is doing the work. Aborting before the GPUs unionize.",
    );
    expect(screen.getByText(CEPTION_BODY)).toBeTruthy();
  });

  it("animates the loop diagram by default and is static under reduced motion", async () => {
    mockSettings({ achievements: ["turtles"] });
    render(card);
    expect((await screen.findByTestId("loop-diagram")).getAttribute("data-animated")).toBe("true");
    cleanup();
    matchMedia(true);
    render(card);
    const svg = await screen.findByTestId("loop-diagram");
    expect(svg.getAttribute("data-animated")).toBe("false");
    expect(svg.querySelector(".ception-dot")).toBeNull();
  });

  it("shows the Turtles toast once and persists that it was shown", async () => {
    const saved = mockSettings({ achievements: [] });
    const first = render(card);
    expect(await screen.findByText(TURTLES_TOAST)).toBeTruthy();
    await waitFor(() => expect(saved.at(-1)?.achievements).toEqual(["turtles"]));
    first.unmount();
    // The next time it triggers, settings already say it was shown.
    render(card);
    await screen.findByText(CEPTION_TITLE);
    expect(screen.queryByText(TURTLES_TOAST)).toBeNull();
  });

  it("dismisses the Turtles toast by itself after a few seconds", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      mockSettings({ achievements: [] });
      render(card);
      expect(await screen.findByText(TURTLES_TOAST)).toBeTruthy();
      // The toast can be on the page just before its effect sets the timer, so let that run first.
      await act(() => vi.advanceTimersByTimeAsync(10));
      await act(() => vi.advanceTimersByTimeAsync(TURTLES_TOAST_MS));
      expect(screen.queryByText(TURTLES_TOAST)).toBeNull();
      expect(screen.getByText(CEPTION_TITLE)).toBeTruthy();
    } finally {
      vi.useRealTimers();
    }
  });
});
