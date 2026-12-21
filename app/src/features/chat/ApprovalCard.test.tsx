import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, test, vi } from "vitest";
import type { ApprovalReq_Serialize as ApprovalReq } from "../../ipc/bindings";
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
