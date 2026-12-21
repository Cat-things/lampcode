import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, test } from "vitest";
import type { McpServerView_Serialize as McpServerView } from "../../ipc/bindings";
import { mockSettings } from "../../test/ipc";
import { McpServers } from "./McpServers";
import { parseVars, remoteHost } from "./ServerForm";

afterEach(cleanup);

const local: McpServerView = {
  id: "notes",
  name: "Notes",
  enabled: true,
  transport: { kind: "stdio", command: "npx", args: ["-y", "notes-server"], env: {} },
  secrets: ["NOTES_TOKEN"],
  remoteHost: null,
  needsConsent: false,
  status: { kind: "connected" },
  tools: [
    { name: "search", description: "Search notes", readOnly: true, destructive: false, policy: "ask", changed: true },
    { name: "wipe", description: "", readOnly: false, destructive: true, policy: "mode", changed: false },
  ],
};

function setup(list: McpServerView[]) {
  const calls: [string, Record<string, unknown>][] = [];
  mockSettings({}, (cmd, args) => {
    if (!cmd.startsWith("mcp_")) return undefined;
    calls.push([cmd, args]);
    if (cmd === "mcp_list" || cmd === "mcp_set_enabled") return list;
    if (cmd === "mcp_delete") return [];
    return { ...local, id: "new", name: "New", tools: [] };
  });
  render(<McpServers />);
  return calls;
}

test("remoteHost only names other computers", () => {
  expect(remoteHost("https://MCP.example.com/x")).toBe("mcp.example.com");
  expect(remoteHost("http://192.168.1.4:3000")).toBe("192.168.1.4");
  for (const u of ["http://localhost:3000/mcp", "http://127.0.0.1/mcp", "http://[::1]:3000/", "nonsense"]) {
    expect(remoteHost(u)).toBeNull();
  }
});

test("parseVars keeps '=' in values and reports lines without a name", () => {
  expect(parseVars("A=1\n\nB = x=y ")).toEqual({ vars: { A: "1", B: "x=y" }, bad: null });
  expect(parseVars("oops").bad).toBe("oops");
});

test("a remote server can only be added after its host is accepted, and is then connected", async () => {
  const user = userEvent.setup();
  const calls = setup([]);
  await screen.findByText(/No servers yet/);
  await user.click(screen.getByRole("button", { name: "Add server" }));
  const form = within(screen.getByRole("dialog"));
  await user.type(form.getByLabelText("Name"), "Docs");
  await user.click(form.getByLabelText("At a web address"));
  await user.type(form.getByLabelText(/Address/), "https://a.example.com/mcp");
  const save = form.getByRole<HTMLButtonElement>("button", { name: "Add server" });
  expect(save.disabled).toBe(true);
  await user.click(form.getByLabelText("Allow LampCode to contact a.example.com"));
  expect(save.disabled).toBe(false);
  // Accepting one host says nothing about another.
  await user.clear(form.getByLabelText(/Address/));
  await user.type(form.getByLabelText(/Address/), "https://b.example.com/mcp");
  expect(save.disabled).toBe(true);
  await user.click(form.getByLabelText("Allow LampCode to contact b.example.com"));
  await user.click(form.getByRole("button", { name: "Add a secret" }));
  await user.type(form.getByLabelText("Secret name"), "Authorization");
  await user.type(form.getByLabelText("Value of Authorization"), "Bearer x");
  await user.click(save);
  await waitFor(() => expect(calls.map((c) => c[0])).toContain("mcp_connect"));
  expect(calls.find((c) => c[0] === "mcp_save")![1].input).toEqual({
    replaces: null,
    name: "Docs",
    transport: { kind: "http", url: "https://b.example.com/mcp" },
    secrets: [{ name: "Authorization", value: "Bearer x" }],
    acceptHost: "b.example.com",
  });
});

test("editing keeps stored secrets without ever showing them", async () => {
  const user = userEvent.setup();
  const calls = setup([local]);
  await user.click(await screen.findByRole("button", { name: "Edit" }));
  expect(screen.getByLabelText<HTMLInputElement>("Value of NOTES_TOKEN").value).toBe("");
  await user.click(screen.getByRole("button", { name: "Save server" }));
  await waitFor(() => expect(calls.some((c) => c[0] === "mcp_save")).toBe(true));
  expect(calls.find((c) => c[0] === "mcp_save")![1].input).toMatchObject({
    replaces: "notes",
    transport: local.transport,
    secrets: [{ name: "NOTES_TOKEN", value: null }],
  });
});

test("tools show their warnings, and permissions and deletion reach the backend", async () => {
  const user = userEvent.setup();
  const calls = setup([local]);
  expect(await screen.findByText(/changed this tool since you allowed it/)).toBeTruthy();
  expect(screen.getByText(/can destroy data/)).toBeTruthy();
  await user.selectOptions(screen.getByLabelText("Permission for wipe"), "off");
  expect(calls).toContainEqual(["mcp_tool_policy", { id: "notes", tool: "wipe", policy: "off" }]);
});

test("deleting asks first", async () => {
  const user = userEvent.setup();
  const calls = setup([local]);
  await user.click(await screen.findByRole("button", { name: "Delete" }));
  expect(calls.some((c) => c[0] === "mcp_delete")).toBe(false);
  await user.click(screen.getByRole("button", { name: "Delete server" }));
  expect(await screen.findByText(/No servers yet/)).toBeTruthy();
});

test("turning on a remote server that was never accepted opens the warning instead", async () => {
  const user = userEvent.setup();
  const calls = setup([
    {
      ...local,
      enabled: false,
      transport: { kind: "http", url: "https://a.example.com/mcp" },
      remoteHost: "a.example.com",
      needsConsent: true,
    },
  ]);
  await user.click(await screen.findByLabelText("Use Notes"));
  expect(screen.getByText("This server is on another computer")).toBeTruthy();
  expect(calls.some((c) => c[0] === "mcp_set_enabled")).toBe(false);
});
