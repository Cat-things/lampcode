import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { clearMocks } from "@tauri-apps/api/mocks";
import { mockSettings } from "../../test/ipc";
import { Wizard } from "./Wizard";

afterEach(() => {
  cleanup();
  clearMocks();
});

const probe = {
  protocol: "openai_chat",
  baseUrl: "https://api.example.com/v1",
  host: "api.example.com",
  plainHttp: false,
  models: [{ id: "model-a", name: null, context: null, priceIn: null, priceOut: null }, { id: "model-b", name: null, context: null, priceIn: null, priceOut: null }],
};
const added = { id: "server-api-example-com-1a2b3c4d", name: "My LLM", host: "api.example.com", baseUrl: probe.baseUrl, plainHttp: false };

type Calls = { cmd: string; args: Record<string, unknown> }[];

function setup(over: { probe?: () => unknown; chat?: (emit: (d: string) => void) => unknown; save?: () => unknown } = {}) {
  const calls: Calls = [];
  mockSettings({}, (cmd, args) => {
    if (cmd === "wizard_probe") {
      calls.push({ cmd, args });
      return (over.probe ?? (() => probe))();
    }
    if (cmd === "wizard_test_chat") {
      calls.push({ cmd, args });
      const ch = args.onDelta as { onmessage: (d: string) => void };
      return (over.chat ?? ((emit) => (emit("Hello "), emit("there"), "Hello there")))((d) => ch.onmessage(d));
    }
    if (cmd === "wizard_save") {
      calls.push({ cmd, args });
      return (over.save ?? (() => added))();
    }
    return undefined;
  });
  const onSaved = vi.fn();
  const onClose = vi.fn();
  render(<Wizard onSaved={onSaved} onClose={onClose} />);
  return { calls, onSaved, onClose };
}

async function fill(url = "https://api.example.com/v1", key = "tok_secret_123") {
  await userEvent.type(screen.getByLabelText("Base URL"), url);
  await userEvent.type(screen.getByLabelText("API key"), key);
}

describe("custom provider wizard", () => {
  it("auto-detects by default and shows the protocol, the host and the models", async () => {
    const { calls } = setup();
    await fill();
    expect((screen.getByLabelText("Protocol") as HTMLSelectElement).value).toBe("auto");
    await userEvent.click(screen.getByRole("button", { name: "Detect" }));
    const found = await screen.findByRole("region", { name: "Detected" });
    expect(found.textContent).toMatch(/OpenAI-compatible/);
    expect(found.textContent).toMatch(/2 models/);
    expect(found.textContent).toMatch(/api\.example\.com/);
    expect(calls[0].args.input).toEqual({ baseUrl: "https://api.example.com/v1", key: "tok_secret_123", protocol: null });
    expect((screen.getByLabelText("Model") as HTMLInputElement).value).toBe("model-a");
  });

  it("sends the chosen protocol instead of auto-detecting", async () => {
    const { calls } = setup();
    await userEvent.selectOptions(screen.getByLabelText("Protocol"), "anthropic");
    await fill();
    await userEvent.click(screen.getByRole("button", { name: "Detect" }));
    await screen.findByRole("region", { name: "Detected" });
    expect((calls[0].args.input as { protocol: string }).protocol).toBe("anthropic");
  });

  it("cannot save before a successful detection", async () => {
    setup();
    await fill();
    expect((screen.getByRole("button", { name: "Save provider" }) as HTMLButtonElement).disabled).toBe(true);
    expect((screen.getByRole("button", { name: "Detect" }) as HTMLButtonElement).disabled).toBe(false);
  });

  it("shows the error when detection fails and keeps the key out of the page", async () => {
    setup({
      probe: () => {
        throw "Could not talk to api.example.com with either the OpenAI or the Anthropic format.";
      },
    });
    await fill();
    await userEvent.click(screen.getByRole("button", { name: "Detect" }));
    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toMatch(/Could not talk to/);
    expect(document.body.textContent).not.toContain("tok_secret_123");
    expect(screen.queryByRole("region", { name: "Detected" })).toBeNull();
  });

  it("streams the test chat reply into the page", async () => {
    const { calls } = setup();
    await fill();
    await userEvent.click(screen.getByRole("button", { name: "Detect" }));
    await screen.findByRole("region", { name: "Detected" });
    await userEvent.click(screen.getByRole("button", { name: "Test chat" }));
    await vi.waitFor(() => expect(screen.getByLabelText("Test reply").textContent).toBe("Hello there"));
    const chat = calls.find((c) => c.cmd === "wizard_test_chat")!;
    expect(chat.args.input).toEqual({ baseUrl: probe.baseUrl, key: "tok_secret_123", protocol: "openai_chat", model: "model-a" });
  });

  it("shows a test chat failure", async () => {
    setup({
      chat: () => {
        throw "the provider rejected the key";
      },
    });
    await fill();
    await userEvent.click(screen.getByRole("button", { name: "Detect" }));
    await screen.findByRole("region", { name: "Detected" });
    await userEvent.click(screen.getByRole("button", { name: "Test chat" }));
    expect((await screen.findByRole("alert")).textContent).toMatch(/rejected the key/);
  });

  it("saves the detected base URL and protocol with the key and name, then reports the provider", async () => {
    const { calls, onSaved, onClose } = setup();
    await fill();
    await userEvent.click(screen.getByRole("button", { name: "Detect" }));
    await screen.findByRole("region", { name: "Detected" });
    await userEvent.type(screen.getByLabelText("Name (optional)"), "My LLM");
    expect(screen.getByText(/allows LampCode to send your prompts to/).textContent).toMatch(/api\.example\.com/);
    await userEvent.click(screen.getByRole("button", { name: "Save provider" }));
    await vi.waitFor(() => expect(onSaved).toHaveBeenCalledWith(added.id));
    expect(onClose).toHaveBeenCalled();
    const save = calls.find((c) => c.cmd === "wizard_save")!;
    expect(save.args.input).toEqual({ baseUrl: probe.baseUrl, key: "tok_secret_123", protocol: "openai_chat", name: "My LLM" });
  });

  it("an unverified explicit Anthropic server can only be saved after a successful test chat", async () => {
    const { calls, onSaved } = setup({
      probe: () => ({ ...probe, protocol: "anthropic", baseUrl: "https://claude.example.com", host: "claude.example.com", models: [], unverified: true, note: "The server has no usable model list (404)." }),
    });
    await userEvent.selectOptions(screen.getByLabelText("Protocol"), "anthropic");
    await fill("https://claude.example.com");
    await userEvent.click(screen.getByRole("button", { name: "Detect" }));
    expect((await screen.findByRole("status")).textContent).toMatch(/only save it after the test chat works/);
    const save = screen.getByRole("button", { name: "Save provider" }) as HTMLButtonElement;
    expect(save.disabled).toBe(true);
    await userEvent.type(screen.getByLabelText("Model"), "typed-model");
    await userEvent.click(screen.getByRole("button", { name: "Test chat" }));
    await vi.waitFor(() => expect(save.disabled).toBe(false));
    await userEvent.click(save);
    await vi.waitFor(() => expect(onSaved).toHaveBeenCalled());
    expect(calls.find((c) => c.cmd === "wizard_test_chat")!.args.input).toMatchObject({ model: "typed-model", protocol: "anthropic" });
  });

  it("keeps Save disabled for an unverified server when the test chat fails", async () => {
    setup({
      probe: () => ({ ...probe, protocol: "anthropic", models: [], unverified: true, note: "x" }),
      chat: () => {
        throw "the provider rejected the key";
      },
    });
    await fill();
    await userEvent.click(screen.getByRole("button", { name: "Detect" }));
    await screen.findByRole("region", { name: "Detected" });
    await userEvent.type(screen.getByLabelText("Model"), "m");
    await userEvent.click(screen.getByRole("button", { name: "Test chat" }));
    await screen.findByRole("alert");
    expect((screen.getByRole("button", { name: "Save provider" }) as HTMLButtonElement).disabled).toBe(true);
  });

  it("warns about plain http", async () => {
    setup({ probe: () => ({ ...probe, baseUrl: "http://192.168.1.20:8080/v1", host: "192.168.1.20", plainHttp: true }) });
    await fill("http://192.168.1.20:8080");
    await userEvent.click(screen.getByRole("button", { name: "Detect" }));
    expect((await screen.findByRole("alert")).textContent).toMatch(/plain http/i);
  });

  it("drops a stale detection when the URL or key changes", async () => {
    setup();
    await fill();
    await userEvent.click(screen.getByRole("button", { name: "Detect" }));
    await screen.findByRole("region", { name: "Detected" });
    await userEvent.type(screen.getByLabelText("Base URL"), "x");
    expect(screen.queryByRole("region", { name: "Detected" })).toBeNull();
    expect((screen.getByRole("button", { name: "Save provider" }) as HTMLButtonElement).disabled).toBe(true);
  });

  it("keeps the key field masked and says where it is stored", () => {
    setup();
    expect((screen.getByLabelText("API key") as HTMLInputElement).type).toBe("password");
    expect(screen.getByText(/never in a settings file or a pack/i)).toBeTruthy();
  });
});
