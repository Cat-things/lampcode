import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, test, vi } from "vitest";
import { ErrorBoundary } from "./ErrorBoundary";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

test("an error stays in its part of the window and can be retried", async () => {
  vi.spyOn(console, "error").mockImplementation(() => {});
  let broken = true;
  const Part = () => {
    if (broken) throw new Error("no terminal");
    return <p>terminal</p>;
  };
  render(
    <>
      <p>chat</p>
      <ErrorBoundary what="The workspace">
        <Part />
      </ErrorBoundary>
    </>,
  );
  expect(screen.getByText("chat")).toBeTruthy();
  expect(screen.getByRole("alert").textContent).toContain("no terminal");
  broken = false;
  await userEvent.click(screen.getByRole("button", { name: "Try again" }));
  expect(screen.getByText("terminal")).toBeTruthy();
});
