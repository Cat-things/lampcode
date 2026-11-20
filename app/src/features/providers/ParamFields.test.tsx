import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { ParamFields } from "./ParamFields";

afterEach(cleanup);

const specs = [{ id: "account_id", label: "Account ID", required: true }];

describe("ParamFields", () => {
  it("shows a labelled field per declared param with the saved value", () => {
    render(<ParamFields specs={specs} values={{ account_id: "abc123" }} onSave={() => {}} />);
    const input = screen.getByLabelText(/Account ID/) as HTMLInputElement;
    expect(input.value).toBe("abc123");
  });

  it("saves the trimmed value when the field loses focus", async () => {
    const onSave = vi.fn();
    render(<ParamFields specs={specs} values={{}} onSave={onSave} />);
    await userEvent.type(screen.getByLabelText(/Account ID/), "  abc123 ");
    expect(onSave).not.toHaveBeenCalled();
    await userEvent.tab();
    expect(onSave).toHaveBeenCalledWith("account_id", "abc123");
  });

  it("renders nothing for a provider without params", () => {
    const { container } = render(<ParamFields specs={[]} values={{}} onSave={() => {}} />);
    expect(container.firstChild).toBeNull();
  });
});
