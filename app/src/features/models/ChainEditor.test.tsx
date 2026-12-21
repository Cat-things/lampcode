import { afterEach, expect, it, vi } from "vitest";
import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { clearMocks } from "@tauri-apps/api/mocks";
import { SettingsProvider } from "../../settings/SettingsProvider";
import { AppDataProvider } from "../../state/AppData";
import { model, provider } from "../../test/fixtures";
import { mockSettings } from "../../test/ipc";
import { SpendCaps } from "../providers/SpendCaps";
import { ModelPicker } from "./ModelPicker";

afterEach(() => {
  cleanup();
  clearMocks();
});

const lists: Record<string, ReturnType<typeof model>[]> = { groq: [model("groq", "llama")], ollama: [model("ollama", "qwen")] };

function setup() {
  const saved = mockSettings({}, (cmd, args) => {
    if (cmd === "providers_list") return { providers: [provider("groq"), provider("ollama")], warnings: [], ageLocked: false };
    if (cmd === "models_list" || cmd === "models_refresh") return lists[args.providerId as string] ?? [];
    return undefined;
  });
  const onChange = vi.fn();
  const outerSubmit = vi.fn();
  render(
    <SettingsProvider>
      <AppDataProvider lastModel={null}>
        <form onSubmit={outerSubmit}>
          <ModelPicker value={null} onChange={onChange} />
        </form>
        <SpendCaps providerId="groq" docsUrl="https://groq.example" />
      </AppDataProvider>
    </SettingsProvider>,
  );
  return { saved, onChange, outerSubmit };
}

it("builds a chain, orders its steps, saves it and picks it", async () => {
  const { saved, onChange, outerSubmit } = setup();
  await userEvent.click(await screen.findByRole("button", { name: "Choose a model" }));
  await userEvent.click(await screen.findByRole("button", { name: "Edit chains" }));
  await userEvent.click(screen.getByRole("button", { name: "Create a chain" }));
  const save = screen.getByRole("button", { name: "Save chain" }) as HTMLButtonElement;
  expect(save.disabled).toBe(true);
  await userEvent.type(screen.getByLabelText("Name"), "mine");
  await userEvent.click(await screen.findByRole("button", { name: "Add qwen from Ollama" }));
  await userEvent.click(screen.getByRole("button", { name: "Add llama from Groq" }));
  await userEvent.click(screen.getByRole("button", { name: "Move llama up" }));
  const rows = within(screen.getByRole("list", { name: "Steps" })).getAllByRole("listitem");
  expect(rows.map((r) => r.textContent)).toEqual([expect.stringContaining("llama"), expect.stringContaining("qwen")]);
  await userEvent.click(save);
  await screen.findByRole("button", { name: "Edit mine" });
  expect(outerSubmit, "saving a chain must not send the composer's draft").not.toHaveBeenCalled();
  expect(saved.at(-1)?.chains).toEqual([
    { name: "mine", steps: [{ providerId: "groq", modelId: "llama" }, { providerId: "ollama", modelId: "qwen" }] },
  ]);
  await userEvent.click(screen.getByRole("button", { name: "Close" }));
  await userEvent.click(screen.getByRole("button", { name: "Choose a model" }));
  await userEvent.click(await screen.findByRole("button", { name: "mine" }));
  expect(onChange).toHaveBeenCalledWith({ providerId: "chain", modelId: "mine" });
});

it("saves a spend cap and refuses a bad amount", async () => {
  const { saved } = setup();
  const daily = await screen.findByLabelText("Daily cap (USD)");
  await userEvent.type(daily, "2.5");
  await userEvent.tab();
  expect(saved.at(-1)?.spendCaps).toEqual({ groq: { daily: 2.5, monthly: null } });
  await userEvent.type(screen.getByLabelText("Monthly cap (USD)"), "-4");
  await userEvent.tab();
  expect(screen.getByRole("alert").textContent).toContain("above 0");
  expect(saved.length).toBe(1);
});
