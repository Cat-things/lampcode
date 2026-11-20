import { afterEach, describe, expect, it } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import { ProviderWarning } from "./ProviderWarning";
import { KeyDialog } from "./KeyDialog";
import { provider as makeProvider } from "../../test/fixtures";

afterEach(cleanup);

const TEXT = "GLM Coding Plan may only be used within officially supported tools and products.";

describe("ProviderWarning", () => {
  it("renders the warning text as an alert", () => {
    render(<ProviderWarning text={TEXT} />);
    expect(screen.getByRole("alert").textContent).toContain(TEXT);
  });

  it("renders nothing without a warning", () => {
    const { container } = render(<ProviderWarning text={null} />);
    expect(container.firstChild).toBeNull();
  });

  it("shows in the key dialog when the provider has a warning, and not otherwise", () => {
    const { unmount } = render(<KeyDialog provider={makeProvider("zai-coding-plan", { warning: TEXT })} onClose={() => {}} onSaved={() => {}} />);
    expect(screen.getByRole("alert").textContent).toContain(TEXT);
    unmount();
    render(<KeyDialog provider={makeProvider("zai-coding-plan")} onClose={() => {}} onSaved={() => {}} />);
    expect(screen.queryByRole("alert")).toBeNull();
  });
});
