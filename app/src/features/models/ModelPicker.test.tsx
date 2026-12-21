import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { clearMocks } from "@tauri-apps/api/mocks";
import { SettingsProvider } from "../../settings/SettingsProvider";
import { AppDataProvider } from "../../state/AppData";
import { mockSettings } from "../../test/ipc";
import { model, provider } from "../../test/fixtures";
import { ModelPicker, headroom } from "./ModelPicker";

afterEach(() => {
  cleanup();
  clearMocks();
});

function setup(
  providers = [provider("groq"), provider("openai", { configured: false, key: "missing" })],
  extraModels: Record<string, ReturnType<typeof model>[]> = {},
  clis: { id: string; name: string }[] = [],
) {
  const models = {
    groq: [model("groq", "llama-free", { free: true, priceIn: 0, priceOut: 0 }), model("groq", "big-paid", { priceIn: 5, priceOut: 15 })],
    openai: [model("openai", "gpt-x")],
    ...extraModels,
  } as Record<string, ReturnType<typeof model>[]>;
  const listCalls: string[] = [];
  const saved = mockSettings({}, (cmd, args) => {
    if (cmd === "providers_list") return { providers, warnings: [], ageLocked: false };
    if (cmd === "agent_clis_ready") return clis;
    if (cmd === "models_list") {
      listCalls.push(args.providerId as string);
      return models[args.providerId as string] ?? [];
    }
    if (cmd === "models_refresh") return models[args.providerId as string] ?? [];
    if (cmd === "ratelimits") return { groq: { requestsLimit: 100, requestsRemaining: 50, tokensLimit: null, tokensRemaining: null, resetSecs: null } };
    return undefined;
  });
  const onChange = vi.fn();
  render(
    <SettingsProvider>
      <AppDataProvider lastModel={null}>
        <ModelPicker value={null} onChange={onChange} />
      </AppDataProvider>
    </SettingsProvider>,
  );
  return { onChange, saved, listCalls };
}

describe("ModelPicker", () => {
  it("lists models from configured providers only, with FREE badge and headroom", async () => {
    const { listCalls } = setup();
    await userEvent.click(await screen.findByRole("button", { name: "Choose a model" }));
    const list = await screen.findByRole("listbox", { name: "Models" });
    await within(list).findByText("llama-free");
    expect(within(list).queryByText("gpt-x")).toBeNull();
    expect(listCalls).not.toContain("openai");
    expect(within(list).getByText("FREE")).toBeTruthy();
    expect(within(list).getAllByRole("img", { name: "Rate limit headroom 50%" }).length).toBe(2);
    // Cheapest first by default.
    const names = within(list).getAllByRole("option").map((o) => o.textContent ?? "");
    expect(names[0]).toContain("llama-free");
  });

  it("offers confirmed agent CLIs for the whole chat, and nothing when there are none", async () => {
    const { onChange } = setup(undefined, {}, [{ id: "claude", name: "Claude Code" }]);
    await userEvent.click(await screen.findByRole("button", { name: "Choose a model" }));
    const group = await screen.findByRole("group", { name: "Agent CLIs" });
    await userEvent.click(within(group).getByRole("button", { name: "Claude Code" }));
    expect(onChange).toHaveBeenCalledWith({ providerId: "agent:claude", modelId: "claude" });
    cleanup();
    setup();
    await userEvent.click(await screen.findByRole("button", { name: "Choose a model" }));
    await screen.findByText("llama-free");
    expect(screen.queryByRole("group", { name: "Agent CLIs" })).toBeNull();
  });

  it("free only hides paid models", async () => {
    setup();
    await userEvent.click(await screen.findByRole("button", { name: "Choose a model" }));
    await screen.findByText("big-paid");
    await userEvent.click(screen.getByRole("switch", { name: "Free only" }));
    expect(screen.queryByText("big-paid")).toBeNull();
    expect(screen.getByText("llama-free")).toBeTruthy();
  });

  it("labels image and video models, keeps them out of chat, and shows them under Image/Video", async () => {
    const { onChange } = setup([provider("groq")], {
      groq: [
        model("groq", "chatty", { outputModalities: ["text"] }),
        model("groq", "painter", { outputModalities: ["image"] }),
        model("groq", "director", { outputModalities: ["video"] }),
        model("groq", "mixed", { outputModalities: ["text", "image"] }),
      ],
    });
    await userEvent.click(await screen.findByRole("button", { name: "Choose a model" }));
    const list = await screen.findByRole("listbox", { name: "Models" });
    await within(list).findByText("chatty");
    expect(within(list).queryByText("painter")).toBeNull();
    expect(within(list).queryByText("director")).toBeNull();
    expect(within(list).getByLabelText("Generates images")).toBeTruthy();

    await userEvent.click(screen.getByRole("switch", { name: "Image/Video" }));
    expect(within(list).queryByText("chatty")).toBeNull();
    const painter = within(list).getByText("painter").closest("[role=option]") as HTMLElement;
    expect(painter.getAttribute("aria-disabled")).toBe("true");
    expect(within(painter).getByLabelText("Generates images")).toBeTruthy();
    const director = within(list).getByText("director").closest("[role=option]") as HTMLElement;
    expect(within(director).getByLabelText("Generates video")).toBeTruthy();
    await userEvent.click(painter);
    expect(onChange).not.toHaveBeenCalled();
    // A model that also writes text stays usable for chat.
    await userEvent.click(within(list).getByText("mixed"));
    expect(onChange).toHaveBeenCalledWith({ providerId: "groq", modelId: "mixed" });
  });

  it("says when EU hosted is on but no EU hosted provider is set up", async () => {
    setup([provider("groq")]);
    await userEvent.click(await screen.findByRole("button", { name: "Choose a model" }));
    await screen.findByText("big-paid");
    await userEvent.click(screen.getByRole("switch", { name: "EU hosted" }));
    expect(screen.getByText(/No EU hosted provider is set up/)).toBeTruthy();
  });

  it("asks for an Azure deployment name and lets the user pick what they type", async () => {
    const { onChange } = setup([provider("groq"), provider("azure", { name: "Azure", protocol: "azure" })], { azure: [] });
    await userEvent.click(await screen.findByRole("button", { name: "Choose a model" }));
    await screen.findByText("big-paid");
    expect(screen.getByText(/type your deployment name/i)).toBeTruthy();
    expect(screen.queryByRole("option", { name: /Use deployment/ })).toBeNull();
    await userEvent.type(screen.getByRole("searchbox", { name: "Search models" }), "my-gpt");
    await userEvent.click(screen.getByRole("option", { name: /Use deployment my-gpt on Azure/ }));
    expect(onChange).toHaveBeenCalledWith({ providerId: "azure", modelId: "my-gpt" });
  });

  it("EU hosted hides models from providers that are not tagged eu", async () => {
    setup([provider("groq"), provider("scaleway", { tags: ["eu"], euHosted: true, region: "EU" })], {
      scaleway: [model("scaleway", "eu-model")],
    });
    await userEvent.click(await screen.findByRole("button", { name: "Choose a model" }));
    await screen.findByText("big-paid");
    await screen.findByText("eu-model");
    await userEvent.click(screen.getByRole("switch", { name: "EU hosted" }));
    expect(screen.queryByText("big-paid")).toBeNull();
    expect(screen.getByText("eu-model")).toBeTruthy();
  });

  it("starring a model saves it to favorites", async () => {
    const { saved } = setup();
    await userEvent.click(await screen.findByRole("button", { name: "Choose a model" }));
    await userEvent.click(await screen.findByRole("button", { name: "Star big-paid" }));
    expect(saved.at(-1)?.favoriteModels).toEqual(["groq/big-paid"]);
  });

  it("picking a model calls onChange and closes", async () => {
    const { onChange } = setup();
    await userEvent.click(await screen.findByRole("button", { name: "Choose a model" }));
    await userEvent.click(await screen.findByText("big-paid"));
    expect(onChange).toHaveBeenCalledWith({ providerId: "groq", modelId: "big-paid" });
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("explains what to do when nothing is configured", async () => {
    setup([provider("openai", { configured: false, key: "missing" })]);
    await userEvent.click(await screen.findByRole("button", { name: "Choose a model" }));
    expect(await screen.findByText(/No provider is set up yet/)).toBeTruthy();
  });
});

describe("headroom", () => {
  it("is zero when nothing is left, even without a reported limit", () => {
    expect(headroom({ requestsLimit: null, requestsRemaining: 0, tokensLimit: null, tokensRemaining: null, resetSecs: 60 })).toBe(0);
    expect(headroom({ requestsLimit: 10, requestsRemaining: 5, tokensLimit: null, tokensRemaining: null, resetSecs: null })).toBe(0.5);
    expect(headroom({ requestsLimit: null, requestsRemaining: 3, tokensLimit: null, tokensRemaining: null, resetSecs: null })).toBeNull();
  });
});

