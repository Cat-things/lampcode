import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { clearMocks } from "@tauri-apps/api/mocks";
import { mockSettings } from "../../test/ipc";
import { HealthDialog } from "./Health";

afterEach(() => {
  cleanup();
  clearMocks();
});

const base = {
  providerId: "a",
  name: "Alpha",
  status: "ok",
  models: 12,
  listMs: 120,
  chatMs: 340,
  freeModel: "free-m",
  rateLimit: null,
  retryAfterSecs: null,
  detail: "Listed 12 models; free-m answered.",
};

function setup(results: unknown[] | (() => never)) {
  let calls = 0;
  mockSettings({}, (cmd) => {
    if (cmd === "health_check") {
      calls++;
      return typeof results === "function" ? results() : results;
    }
    return undefined;
  });
  render(<HealthDialog onClose={vi.fn()} />);
  return () => calls;
}

describe("health check", () => {
  it("does nothing until the button is pressed, then runs one check", async () => {
    const calls = setup([base]);
    expect(calls()).toBe(0);
    expect(screen.getByText(/never send a paid request/i)).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Check all providers" }));
    await screen.findByRole("table");
    expect(calls()).toBe(1);
  });

  it("shows status, latency and the remaining rate limit per provider", async () => {
    setup([
      { ...base, rateLimit: { requestsLimit: 100, requestsRemaining: 42, tokensLimit: null, tokensRemaining: null, resetSecs: null } },
      { ...base, providerId: "b", name: "Beta", status: "authError", models: null, listMs: 80, chatMs: null, freeModel: null, detail: "the provider rejected the key" },
      { ...base, providerId: "c", name: "Gamma", status: "rateLimited", chatMs: 90, retryAfterSecs: 7, detail: "rate limited, retry in 7s" },
      { ...base, providerId: "d", name: "Delta", status: "skipped", chatMs: null, freeModel: null, detail: "Listed 3 models. No free model, so no chat request was sent (it could cost money)." },
      { ...base, providerId: "e", name: "Epsilon", status: "error", models: null, chatMs: null, freeModel: null, detail: "timed out" },
    ]);
    await userEvent.click(screen.getByRole("button", { name: "Check all providers" }));
    const table = await screen.findByRole("table");
    const row = (name: string) => within(table).getByRole("row", { name: new RegExp(`^${name}`) });
    expect(row("Alpha").textContent).toMatch(/OK/);
    expect(row("Alpha").textContent).toMatch(/340 ms/);
    expect(row("Alpha").textContent).toMatch(/42 of 100 requests left/);
    expect(row("Beta").textContent).toMatch(/Auth error/);
    expect(row("Gamma").textContent).toMatch(/Rate limited/);
    expect(row("Gamma").textContent).toMatch(/retry in 7s/);
    expect(row("Delta").textContent).toMatch(/Skipped/);
    expect(row("Delta").textContent).toMatch(/No free model/);
    expect(row("Epsilon").textContent).toMatch(/Error/);
    expect(row("Epsilon").textContent).toMatch(/timed out/);
  });

  it("says so when no provider is configured", async () => {
    setup([]);
    await userEvent.click(screen.getByRole("button", { name: "Check all providers" }));
    expect(await screen.findByText(/No configured providers to check/i)).toBeTruthy();
  });

  it("shows a failure of the check itself", async () => {
    setup(() => {
      throw "backend down";
    });
    await userEvent.click(screen.getByRole("button", { name: "Check all providers" }));
    expect((await screen.findByRole("alert")).textContent).toMatch(/backend down/);
  });

  it("can be run again", async () => {
    const calls = setup([base]);
    await userEvent.click(screen.getByRole("button", { name: "Check all providers" }));
    await screen.findByRole("table");
    await userEvent.click(screen.getByRole("button", { name: "Check again" }));
    await vi.waitFor(() => expect(calls()).toBe(2));
  });
});
