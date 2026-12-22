import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, test } from "vitest";
import type { VaultEntry, VaultUse } from "../../ipc/bindings";
import { mockSettings } from "../../test/ipc";
import { VaultPage } from "./VaultPage";

afterEach(cleanup);

const GH: VaultEntry = { name: "GITHUB_TOKEN", scope: { commands: ["gh"], hosts: ["api.github.com"] }, hint: "ghp_…9Q" };

function setup(initial: VaultEntry[], fail?: string) {
  let entries = initial;
  const log: VaultUse[] = [];
  const calls: [string, Record<string, unknown>][] = [];
  mockSettings({}, (cmd, args) => {
    if (cmd === "vault_list") return entries;
    if (cmd === "vault_log") return [...log];
    if (cmd.startsWith("vault_")) calls.push([cmd, args]);
    if (cmd === "vault_save") {
      if (fail) throw fail;
      entries = [{ name: args.name as string, scope: args.scope as VaultEntry["scope"], hint: "••••" }];
      return entries;
    }
    if (cmd === "vault_delete") {
      entries = [];
      return entries;
    }
    if (cmd === "vault_reveal") {
      log.push({ entry: "GITHUB_TOKEN", action: "reveal", detail: "", chat: null, allowed: true, at: 1 });
      return "the-real-value";
    }
    return undefined;
  });
  render(<VaultPage />);
  return calls;
}

test("an entry is added with its scope, and the value does not stay on screen", async () => {
  const calls = setup([]);
  await screen.findByText(/Nothing here yet/);
  await userEvent.click(screen.getByRole("button", { name: "Add an entry" }));
  const add = screen.getByRole<HTMLButtonElement>("button", { name: "Add to vault" });
  expect(add.disabled).toBe(true);
  await userEvent.type(screen.getByLabelText("Name"), "npm-token");
  const value = screen.getByLabelText<HTMLInputElement>("Value");
  expect(value.type).toBe("password");
  await userEvent.type(value, "secret-value-1");
  await userEvent.type(screen.getByLabelText("Commands that may use it"), "npm publish, npm view,");
  await userEvent.click(add);
  await screen.findByText("NPM_TOKEN");
  expect(calls).toEqual([
    ["vault_save", { name: "NPM_TOKEN", value: "secret-value-1", scope: { commands: ["npm publish", "npm view"], hosts: [] }, adding: true }],
  ]);
  expect(screen.queryByDisplayValue("secret-value-1")).toBeNull();
});

test("editing keeps the value unless a new one is typed, and errors are shown", async () => {
  const calls = setup([GH], "x is not a host name.");
  await userEvent.click(await screen.findByRole("button", { name: "Edit" }));
  expect(screen.getByLabelText<HTMLInputElement>("New value").value).toBe("");
  await userEvent.click(screen.getByRole("button", { name: "Save changes" }));
  expect((await screen.findByRole("alert")).textContent).toBe("x is not a host name.");
  expect(calls[0][1]).toMatchObject({ value: null, adding: false, scope: GH.scope });
});

test("a value is shown on request, listed in the log, and hidden again", async () => {
  setup([GH]);
  await userEvent.click(await screen.findByRole("button", { name: "Show value" }));
  await screen.findByText("the-real-value");
  await screen.findByText("Shown to you");
  await userEvent.click(screen.getByRole("button", { name: "Hide value" }));
  expect(screen.queryByText("the-real-value")).toBeNull();
});

test("deleting asks first", async () => {
  const calls = setup([GH]);
  await userEvent.click(await screen.findByRole("button", { name: "Delete" }));
  expect(calls).toEqual([]);
  await userEvent.click(screen.getByRole("button", { name: "Delete entry" }));
  await waitFor(() => expect(calls).toEqual([["vault_delete", { name: "GITHUB_TOKEN" }]]));
  await screen.findByText(/Nothing here yet/);
});
