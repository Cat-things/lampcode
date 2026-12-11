import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { clearMocks } from "@tauri-apps/api/mocks";
import { mockSettings } from "../../test/ipc";
import { AddServer } from "./AddServer";

afterEach(() => {
  cleanup();
  clearMocks();
});

const added = { id: "server-192-168-1-20-8080", name: "Self-hosted 192.168.1.20:8080", host: "192.168.1.20", baseUrl: "http://192.168.1.20:8080/v1", plainHttp: true };

function setup(reply: () => unknown = () => added) {
  const sent: Record<string, unknown>[] = [];
  mockSettings({}, (cmd, args) => {
    if (cmd === "server_add") {
      sent.push(args.input as Record<string, unknown>);
      return reply();
    }
    return undefined;
  });
  const onAdded = vi.fn();
  const onClose = vi.fn();
  render(<AddServer onAdded={onAdded} onClose={onClose} />);
  return { sent, onAdded, onClose };
}

describe("AddServer dialog", () => {
  it("sends the address, protocol and token, then reports the new provider", async () => {
    const { sent, onAdded, onClose } = setup();
    await userEvent.type(screen.getByLabelText("Server address"), "192.168.1.20:8080");
    await userEvent.type(screen.getByLabelText("Bearer token (optional)"), "tok_123");
    await userEvent.click(screen.getByRole("button", { name: "Add server" }));
    await vi.waitFor(() => expect(onAdded).toHaveBeenCalledWith(added.id));
    expect(sent).toEqual([{ address: "192.168.1.20:8080", protocol: "openai_chat", token: "tok_123" }]);
    expect(onClose).toHaveBeenCalled();
  });

  it("defaults to OpenAI-compatible, offers Ollama, and sends no token when left blank", async () => {
    const { sent } = setup();
    const select = screen.getByLabelText("Protocol") as HTMLSelectElement;
    expect(Array.from(select.options).map((o) => o.textContent)).toEqual(["OpenAI-compatible", "Ollama"]);
    await userEvent.selectOptions(select, "ollama");
    await userEvent.type(screen.getByLabelText("Server address"), "10.0.0.5:11434");
    await userEvent.click(screen.getByRole("button", { name: "Add server" }));
    await vi.waitFor(() => expect(sent.length).toBe(1));
    expect(sent[0]).toEqual({ address: "10.0.0.5:11434", protocol: "ollama", token: null });
  });

  it("keeps the token field masked", () => {
    setup();
    expect((screen.getByLabelText("Bearer token (optional)") as HTMLInputElement).type).toBe("password");
  });

  it("warns about plain http to another machine and not about https or this machine", async () => {
    setup();
    const address = screen.getByLabelText("Server address");
    await userEvent.type(address, "http://192.168.1.20:8080");
    expect(screen.getByRole("alert").textContent).toMatch(/plain http/i);
    await userEvent.clear(address);
    await userEvent.type(address, "https://llm.example.com");
    expect(screen.queryByText(/plain http/i)).toBeNull();
    await userEvent.clear(address);
    await userEvent.type(address, "http://localhost:1234");
    expect(screen.queryByText(/plain http/i)).toBeNull();
  });

  it("also warns when the scheme is left out and the host is a LAN address", async () => {
    setup();
    await userEvent.type(screen.getByLabelText("Server address"), "192.168.1.20:8080");
    expect(screen.getByText(/plain http/i)).toBeTruthy();
  });

  it("says that adding a host allows requests to it", () => {
    setup();
    expect(screen.getByText(/allows LampCode to send your prompts to that host/i)).toBeTruthy();
  });

  it("cannot submit an empty address", () => {
    setup();
    expect((screen.getByRole("button", { name: "Add server" }) as HTMLButtonElement).disabled).toBe(true);
  });

  it("shows the backend error and stays open", async () => {
    const { onAdded, onClose } = setup(() => {
      throw "Plain http is only allowed for this machine or a private network IP address";
    });
    await userEvent.type(screen.getByLabelText("Server address"), "http://example.com");
    await userEvent.click(screen.getByRole("button", { name: "Add server" }));
    expect((await screen.findAllByRole("alert")).some((a) => /Plain http is only allowed/.test(a.textContent ?? ""))).toBe(true);
    expect(onAdded).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
  });
});
