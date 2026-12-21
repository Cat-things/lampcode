import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, test } from "vitest";
import { SettingsProvider } from "../../settings/SettingsProvider";
import { mockSettings } from "../../test/ipc";
import { Skills } from "./Skills";
import { WebAccess } from "./WebAccess";

afterEach(cleanup);

function setup(initial: Parameters<typeof mockSettings>[0] = {}) {
  const calls: [string, Record<string, unknown>][] = [];
  let keys: string[] = [];
  const saved = mockSettings(initial, (cmd, args) => {
    if (cmd === "web_search_keys") return keys;
    if (cmd === "web_search_key_set") {
      calls.push([cmd, args]);
      keys = args.key ? [args.service as string] : [];
      return null;
    }
    return undefined;
  });
  render(
    <SettingsProvider>
      <WebAccess />
    </SettingsProvider>,
  );
  return { saved, calls };
}

test("reading pages is off until it is turned on", async () => {
  const { saved } = setup();
  const box = await screen.findByRole<HTMLInputElement>("checkbox", { name: /read web pages/ });
  expect(box.checked).toBe(false);
  await userEvent.click(box);
  await waitFor(() => expect(saved.at(-1)?.webFetch).toBe(true));
});

test("a search service names its host, takes a key once, and can be turned off", async () => {
  const { saved, calls } = setup();
  const select = await screen.findByRole<HTMLSelectElement>("combobox", { name: "Web search" });
  await userEvent.selectOptions(select, "brave");
  await waitFor(() => expect(saved.at(-1)?.webSearch).toEqual({ kind: "brave" }));
  expect(screen.getByText("api.search.brave.com")).toBeTruthy();
  await userEvent.type(screen.getByLabelText("Brave Search API key"), "k-1");
  await userEvent.click(screen.getByRole("button", { name: "Save key" }));
  await screen.findByText("Key saved.");
  expect(calls[0][1]).toEqual({ service: "brave", key: "k-1" });
  expect(screen.queryByDisplayValue("k-1")).toBeNull();
  await userEvent.click(screen.getByRole("button", { name: "Remove key" }));
  await screen.findByLabelText("Brave Search API key");
  await userEvent.selectOptions(select, "off");
  await waitFor(() => expect(saved.at(-1)?.webSearch).toBeNull());
});

test("SearXNG is only saved with an address", async () => {
  const { saved } = setup();
  await userEvent.selectOptions(await screen.findByRole("combobox", { name: "Web search" }), "searxng");
  expect(saved.length).toBe(0);
  await userEvent.type(screen.getByLabelText("Address of the server"), "http://localhost:8080 ");
  await userEvent.click(screen.getByRole("button", { name: "Save address" }));
  await waitFor(() => expect(saved.at(-1)?.webSearch).toEqual({ kind: "searxng", url: "http://localhost:8080" }));
});

test("skills are listed, with the folder to put more in", async () => {
  mockSettings({}, (cmd) =>
    cmd === "skills_list"
      ? { dir: "/home/u/.lampcode/skills", skills: [{ name: "deploy", description: "How to ship", dir: "/x/deploy", project: false }] }
      : undefined,
  );
  render(<Skills />);
  await screen.findByText("deploy");
  expect(screen.getByText("How to ship")).toBeTruthy();
  expect(screen.getByText("/home/u/.lampcode/skills")).toBeTruthy();
});
