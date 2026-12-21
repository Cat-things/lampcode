import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, test, vi } from "vitest";
import type { CustomToolView_Serialize as CustomToolView, ToolDetail_Serialize as ToolDetail } from "../../ipc/bindings";
import { customTool, sheet } from "../../test/fixtures";
import { mockSettings } from "../../test/ipc";
import { fenced } from "./ToolSheetView";
import { ToolsPage } from "./ToolsPage";

vi.mock("./CodeEditor", () => ({
  default: ({ path, text, onChange }: { path: string; text: string; onChange: (t: string) => void }) => (
    <textarea aria-label={path} defaultValue={text} onChange={(e) => onChange(e.target.value)} />
  ),
}));

afterEach(cleanup);

const APP = { root: "/code/app", name: "app" };

function page(tools: CustomToolView[], detail: Partial<ToolDetail> = {}, extra: (cmd: string, args: Record<string, unknown>) => unknown = () => undefined) {
  const calls: { cmd: string; args: Record<string, unknown> }[] = [];
  mockSettings({}, (cmd, args) => {
    calls.push({ cmd, args });
    const own = extra(cmd, args);
    if (own !== undefined) return own;
    if (cmd === "custom_tools") return { tools, projects: [APP], sandbox: { on: true, note: "Sandboxed." } };
    if (cmd === "custom_tool_detail") return { hash: "h1", sheet: sheet(), versions: [], ...detail };
    if (cmd === "tools_list") return [{ name: "read_file", description: "Read a file. More text.", readOnly: true }];
    return undefined;
  });
  render(<ToolsPage />);
  return (cmd: string) => calls.filter((c) => c.cmd === cmd).map((c) => c.args);
}

test("a project's tool shows its code before it can be approved, and only that version is", async () => {
  const at = { root: APP.root, name: "count_todos" };
  const calls = page([customTool({ at, project: "app", state: { kind: "untrusted" }, version: null, enabled: false })]);
  const group = await screen.findByRole("region", { name: "app" });
  expect(within(group).queryByRole("checkbox")).toBeNull();
  await userEvent.click(within(group).getByRole("button", { name: "Review count_todos" }));
  const approve = await screen.findByRole("button", { name: "Approve this version" });
  expect(document.body.textContent).toContain("print(len(json.load(sys.stdin)))");
  await userEvent.click(approve);
  expect(calls("custom_tool_approve")).toEqual([{ at, hash: "h1" }]);
  expect(await screen.findByText("Approved.")).toBeTruthy();
});

test("an approved tool can be switched off, edited, rolled back and moved", async () => {
  const at = { root: "", name: "count_todos" };
  const versions = [
    { version: 2, approvedAt: 2, current: true },
    { version: 1, approvedAt: 1, current: false },
  ];
  const calls = page([customTool({ at, version: 2 })], { versions });
  await userEvent.click(await screen.findByRole("checkbox", { name: "Let the agent use count_todos" }));
  expect(calls("custom_tool_enable")).toEqual([{ at, on: false }]);

  await userEvent.click(screen.getByRole("button", { name: "Open count_todos" }));
  await userEvent.click(await screen.findByRole("button", { name: "Edit code" }));
  const save = screen.getByRole<HTMLButtonElement>("button", { name: "Save and approve" });
  expect(save.disabled).toBe(true);
  const editor = await screen.findByRole("textbox", { name: "main.py" });
  await userEvent.clear(editor);
  await userEvent.type(editor, "print(1)");
  await userEvent.click(save);
  expect(calls("custom_tool_save")).toEqual([{ at, files: [{ path: "main.py", text: "print(1)" }], hash: "h1" }]);

  await userEvent.click(await screen.findByRole("button", { name: "Go back to version 1" }));
  expect(calls("custom_tool_rollback")).toEqual([{ at, version: 1 }]);
  await userEvent.selectOptions(await screen.findByLabelText("Keep it in"), "app");
  expect(calls("custom_tool_move")).toEqual([{ at, root: APP.root }]);
  expect(await screen.findByRole("heading", { name: "Tools" })).toBeTruthy();
});

test("variables connect to the vault, tests show their results, and deleting asks first", async () => {
  const at = { root: "", name: "count_todos" };
  const env = [
    { name: "A_TOKEN", vault: "OLD", found: true },
    { name: "B_TOKEN", vault: null, found: false },
  ];
  const calls = page([customTool({ at })], { sheet: sheet({ env }) }, (cmd) => {
    if (cmd === "vault_list") return [{ name: "KEY", scope: { commands: [], hosts: [] }, hint: "" }];
    if (cmd === "custom_tool_test") return [{ input: "{}", expect: "3", ok: false, output: "4" }];
    return undefined;
  });
  await userEvent.click(await screen.findByRole("button", { name: "Open count_todos" }));
  await userEvent.selectOptions(await screen.findByLabelText("B_TOKEN"), "KEY");
  expect(calls("custom_tool_env")).toEqual([{ at, env: { A_TOKEN: "OLD", B_TOKEN: "KEY" } }]);
  await userEvent.click(await screen.findByRole("button", { name: "Run tests" }));
  expect((await screen.findByRole("list", { name: "Test results" })).textContent).toContain("Failed");
  await userEvent.click(screen.getByRole("button", { name: "Delete" }));
  expect(calls("custom_tool_delete")).toEqual([]);
  await userEvent.click(screen.getByRole("button", { name: "Delete tool" }));
  expect(calls("custom_tool_delete")).toEqual([{ at }]);
});

test("the MCP export offers approved scripts only, and a refusal is shown", async () => {
  const tool = (name: string, over: Partial<CustomToolView> = {}) => customTool({ at: { root: "", name }, ...over });
  const calls = page([tool("a"), tool("b"), tool("m", { runtime: "macro" }), tool("new", { state: { kind: "untrusted" } })], {}, (cmd) =>
    cmd === "custom_tools_export_mcp" ? Promise.reject("That folder already exists.") : undefined,
  );
  await userEvent.click(await screen.findByRole("button", { name: "Export as MCP server" }));
  const form = screen.getByRole("form", { name: "Export as MCP server" });
  expect(within(form).getAllByRole("checkbox")).toHaveLength(2);
  await userEvent.click(within(form).getByRole("checkbox", { name: "b" }));
  await userEvent.click(within(form).getByRole("button", { name: "Choose a folder" }));
  expect(calls("custom_tools_export_mcp")).toEqual([{ tools: [{ root: "", name: "a" }] }]);
  expect((await within(form).findByRole("alert")).textContent).toBe("That folder already exists.");
});

test("code can't end its own block, and a broken tool only says why", async () => {
  const text = "x\n````\n![a](http://evil.example/)";
  expect(fenced({ path: "main.py", text })).toBe(`\`\`\`\`\`python\n${text}\n\`\`\`\`\``);
  page([customTool({ state: { kind: "broken", problem: "tool.json is not valid." }, version: null })]);
  expect(await screen.findByText("tool.json is not valid.")).toBeTruthy();
  expect(screen.queryByRole("button", { name: /Open|Review/ })).toBeNull();
});
