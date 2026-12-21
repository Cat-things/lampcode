import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, test, vi } from "vitest";
import type { ApprovalReq_Serialize as ApprovalReq } from "../../ipc/bindings";
import { sheet } from "../../test/fixtures";
import { ApprovalCard } from "./ApprovalCard";

afterEach(cleanup);

const base: Omit<ApprovalReq, "kind"> = { id: "a1", callId: "c1", tool: "ask_user", danger: null, always: null, provider: "Mock" };

test("a question takes an option, a written answer, or a skip, and offers no approval", async () => {
  const onAnswer = vi.fn();
  const req: ApprovalReq = { ...base, kind: { kind: "question", question: "Which database?", options: ["SQLite", "Postgres"] } };
  render(<ApprovalCard req={req} onAnswer={onAnswer} />);
  expect(screen.queryByRole("button", { name: "Allow once" })).toBeNull();
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "Send answer" }).disabled).toBe(true);
  await userEvent.click(screen.getByRole("button", { name: "Postgres" }));
  await userEvent.type(screen.getByLabelText("Or write your own answer"), " MariaDB {Enter}");
  await userEvent.click(screen.getByRole("button", { name: "Skip" }));
  expect(onAnswer.mock.calls.map((c) => c[0])).toEqual([{ kind: "reply", text: "Postgres" }, { kind: "reply", text: "MariaDB" }, { kind: "deny" }]);
});

test("a web page shows its full address and can be allowed by host", async () => {
  const onAnswer = vi.fn();
  const url = "https://docs.example/guide?page=2";
  const req: ApprovalReq = {
    ...base,
    tool: "web_fetch",
    kind: { kind: "web", url, host: "docs.example" },
    always: { kind: "web", host: "docs.example" },
  };
  render(<ApprovalCard req={req} onAnswer={onAnswer} />);
  expect(screen.getByText(url)).toBeTruthy();
  await userEvent.click(screen.getByRole("button", { name: "Always allow docs.example in this chat" }));
  expect(onAnswer).toHaveBeenCalledWith({ kind: "alwaysAllow" });
});

test("vault cards name the entry and what it is used for", async () => {
  const onAnswer = vi.fn();
  const command: ApprovalReq = {
    ...base,
    tool: "shell",
    kind: { kind: "vaultCommand", command: "gh pr list", cwd: ".", entries: ["GITHUB_TOKEN"] },
    always: { kind: "vaultCommand", entries: ["GITHUB_TOKEN"], prefix: "gh pr" },
  };
  const { unmount } = render(<ApprovalCard req={command} onAnswer={onAnswer} />);
  expect(screen.getByRole("heading").textContent).toBe("Run this command with GITHUB_TOKEN from your vault?");
  expect(screen.getByText("gh pr list")).toBeTruthy();
  await userEvent.click(screen.getByRole("button", { name: "Allow GITHUB_TOKEN with `gh pr` in this chat" }));
  expect(onAnswer).toHaveBeenCalledWith({ kind: "alwaysAllow" });
  unmount();
  const request: ApprovalReq = {
    ...base,
    tool: "http_request",
    kind: { kind: "vaultRequest", method: "POST", url: "https://api.example/x", host: "api.example", entry: "KEY", header: "X-Key", content: "{}" },
    always: null,
  };
  render(<ApprovalCard req={request} onAnswer={onAnswer} />);
  expect(screen.getByRole("heading").textContent).toBe("Send KEY from your vault to api.example?");
  expect(screen.getByText(/POST https:\/\/api\.example\/x/).textContent).toContain("{}");
});

test("a new tool shows its code, access and test results before it can be added", async () => {
  const onAnswer = vi.fn();
  const files = [{ path: "main.py", text: "print('\u202ehi')" }];
  const env = [{ name: "API_KEY", vault: "KEY", found: true }];
  const results = [{ input: "{}", expect: "hi", ok: true, output: "hi" }];
  const req: ApprovalReq = { ...base, tool: "create_tool", kind: { kind: "toolSave", sheet: sheet({ files, env }), results } };
  render(<ApprovalCard req={req} onAnswer={onAnswer} />);
  expect(screen.getByRole("heading").textContent).toBe("Add the tool count_todos?");
  expect(screen.getByText("Can't use the network")).toBeTruthy();
  expect(screen.getByRole("list", { name: "Variables" }).textContent).toContain("from your vault (KEY)");
  expect(screen.getByRole("list", { name: "Test results" }).textContent).toContain("Passed");
  expect(screen.getByRole("alert").textContent).toContain("main.py contains invisible characters");
  expect(document.activeElement).toBe(document.body);
  await userEvent.click(screen.getByRole("button", { name: "Add tool" }));
  expect(onAnswer).toHaveBeenCalledWith({ kind: "allowOnce" });
});

test("a changed tool shows what changed, and calls and deletions say what they do", () => {
  const changes = [{ path: "main.py", unified: "@@ -1 +1 @@\n-a\n+b\n", added: 1, removed: 1, created: false }];
  const card = (kind: ApprovalReq["kind"], always: ApprovalReq["always"] = null) => {
    cleanup();
    render(<ApprovalCard req={{ ...base, kind, always }} onAnswer={() => {}} />);
    return screen.getByRole("heading").textContent;
  };
  expect(card({ kind: "toolSave", sheet: sheet({ changes, version: 2 }), results: [] })).toBe("Save the new version of count_todos?");
  expect(screen.getByLabelText("Changes to main.py")).toBeTruthy();
  expect(card({ kind: "toolTest", sheet: sheet() })).toBe("Run the tests of the new code for count_todos?");
  expect(screen.getByRole("button", { name: "Run tests" })).toBeTruthy();
  expect(card({ kind: "customTool", tool: "count_todos", arguments: '{"path":"src"}', access: ["Can't use the network"], env: [] }, { kind: "custom", tool: "count_todos", hash: "h" })).toBe("Use your tool count_todos?");
  expect(screen.getByRole("button", { name: "Always allow count_todos in this chat" })).toBeTruthy();
  expect(card({ kind: "toolDelete", name: "count_todos", project: true })).toBe("Delete the tool count_todos?");
  expect(document.activeElement).toBe(screen.getByRole("button", { name: "Deny" }));
});
