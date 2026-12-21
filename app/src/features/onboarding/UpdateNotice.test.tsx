import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, test } from "vitest";
import { SettingsProvider } from "../../settings/SettingsProvider";
import { mockSettings } from "../../test/ipc";
import { CheckNow, UpdateNotice } from "./UpdateNotice";

afterEach(cleanup);

const URL = "https://github.com/Cat-things/lampcode/releases/tag/v0.2.0";

function setup(updateCheck: "enabled" | "disabled" | "notAsked", extra: (cmd: string) => unknown) {
  const calls: string[] = [];
  mockSettings({ updateCheck }, (cmd) => {
    calls.push(cmd);
    return extra(cmd);
  });
  return calls;
}

test("nothing is checked until the user turns it on", async () => {
  for (const state of ["disabled", "notAsked"] as const) {
    const calls = setup(state, () => undefined);
    render(<SettingsProvider><UpdateNotice /><p>ready</p></SettingsProvider>);
    await screen.findByText("ready");
    expect(calls).not.toContain("update_check");
    cleanup();
  }
});

test("a new version can be installed, and a failure is shown", async () => {
  const calls = setup("enabled", (cmd) => {
    if (cmd === "update_check") return { version: "0.2.0", url: URL, canInstall: true };
    if (cmd === "update_install") return Promise.reject("The signature is not valid.");
    return undefined;
  });
  render(<SettingsProvider><UpdateNotice /></SettingsProvider>);
  expect(await screen.findByText("LampCode 0.2.0 is available.")).toBeTruthy();
  await userEvent.click(screen.getByRole("button", { name: "Install and restart" }));
  expect((await screen.findByRole("alert")).textContent).toBe("The signature is not valid.");
  expect(calls.filter((c) => c === "update_install")).toHaveLength(1);
  await userEvent.click(screen.getByRole("button", { name: "Later" }));
  expect(screen.queryByText(/is available/)).toBeNull();
});

test("a packaged copy gets the link, and Settings says when there is nothing new", async () => {
  let info: unknown = { version: "0.2.0", url: URL, canInstall: false };
  setup("enabled", (cmd) => (cmd === "update_check" ? info : undefined));
  render(<CheckNow />);
  await userEvent.click(screen.getByRole("button", { name: "Check now" }));
  expect(await screen.findByText(URL)).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Install and restart" })).toBeNull();
  info = null;
  await userEvent.click(screen.getByRole("button", { name: "Check now" }));
  expect(await screen.findByText("This is the latest version.")).toBeTruthy();
});
