import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { clearMocks } from "@tauri-apps/api/mocks";
import { mockSettings } from "../../test/ipc";
import { provider } from "../../test/fixtures";
import { ExportAllButton, ImportPackButton, UserPackActions } from "./Packs";


/** The note `packs::parse_import` adds when a pack replaces an existing one. */
const REPLACE_NOTE =
  "This replaces the provider you already have with this id. Its saved key, allowed host and settings will be cleared.";
afterEach(() => {
  cleanup();
  clearMocks();
});

const pack = {
  id: "friend",
  name: "Friend pack",
  baseUrl: "https://api.friend.example.com/v1",
  host: "api.friend.example.com",
  protocol: "openai_chat",
  plainHttp: false,
  keyRequired: true,
  docsUrl: "https://friend.example.com/docs",
  variants: [] as { name: string; baseUrl: string; host: string }[],
  replaces: false,
  notes: [],
};

type Calls = { cmd: string; args: Record<string, unknown> }[];

function setup(handlers: Record<string, (args: Record<string, unknown>) => unknown>) {
  const calls: Calls = [];
  mockSettings({}, (cmd, args) => {
    const h = handlers[cmd];
    if (!h) return undefined;
    calls.push({ cmd, args });
    return h(args);
  });
  return calls;
}

describe("import pack", () => {
  it("shows a preview with name, base URL and host, and writes nothing until confirmed", async () => {
    const calls = setup({ packs_import_pick: () => ({ packs: [pack], rejected: [] }), packs_import_confirm: () => ["friend"] });
    const onChanged = vi.fn();
    render(<ImportPackButton onChanged={onChanged} />);
    await userEvent.click(screen.getByRole("button", { name: "Import pack" }));
    const dialog = await screen.findByRole("dialog", { name: "Import provider pack" });
    expect(dialog.textContent).toContain("Friend pack");
    expect(dialog.textContent).toContain("https://api.friend.example.com/v1");
    expect(dialog.textContent).toContain("api.friend.example.com");
    expect(dialog.textContent).toMatch(/does not give it access|no access|nothing is sent/i);
    expect(calls.map((c) => c.cmd)).toEqual(["packs_import_pick"]);

    await userEvent.click(screen.getByRole("button", { name: "Import" }));
    await vi.waitFor(() => expect(onChanged).toHaveBeenCalledWith(["friend"]));
    expect(calls.at(-1)).toEqual({ cmd: "packs_import_confirm", args: { ids: ["friend"] } });
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("does nothing when the file picker is cancelled", async () => {
    const calls = setup({ packs_import_pick: () => null });
    render(<ImportPackButton onChanged={vi.fn()} />);
    await userEvent.click(screen.getByRole("button", { name: "Import pack" }));
    await vi.waitFor(() => expect(calls.length).toBe(1));
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("cancelling the preview discards the pending import", async () => {
    const calls = setup({ packs_import_pick: () => ({ packs: [pack], rejected: [] }), packs_import_cancel: () => null });
    render(<ImportPackButton onChanged={vi.fn()} />);
    await userEvent.click(screen.getByRole("button", { name: "Import pack" }));
    await screen.findByRole("dialog");
    await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(calls.map((c) => c.cmd)).toEqual(["packs_import_pick", "packs_import_cancel"]);
  });

  it("lists rejected entries and notes, and warns when a pack replaces one or uses plain http", async () => {
    setup({
      packs_import_pick: () => ({
        packs: [{ ...pack, replaces: true, plainHttp: true, notes: ["Ignored its env var setting.", REPLACE_NOTE] }],
        rejected: ['"groq": the id "groq" belongs to a built-in provider, which a pack cannot replace.'],
      }),
    });
    render(<ImportPackButton onChanged={vi.fn()} />);
    await userEvent.click(screen.getByRole("button", { name: "Import pack" }));
    const dialog = await screen.findByRole("dialog");
    expect(dialog.textContent).toMatch(/replaces/i);
    expect(dialog.textContent).toMatch(/plain http/i);
    expect(dialog.textContent).toContain("Ignored its env var setting.");
    expect(dialog.textContent).toContain("belongs to a built-in provider");
  });

  it("says a replace clears the key and settings, and shows variants, docs and key need", async () => {
    setup({
      packs_import_pick: () => ({
        packs: [
          {
            ...pack,
            replaces: true,
            notes: [REPLACE_NOTE],
            variants: [{ name: "EU", baseUrl: "https://eu.friend.example.com/v1", host: "eu.friend.example.com" }],
          },
        ],
        rejected: [],
      }),
    });
    render(<ImportPackButton onChanged={vi.fn()} />);
    await userEvent.click(screen.getByRole("button", { name: "Import pack" }));
    const dialog = await screen.findByRole("dialog");
    expect(dialog.textContent).toMatch(/saved key, allowed host and settings will be cleared/i);
    // The backend's note is the only place the warning comes from: it is shown once.
    expect(dialog.textContent?.split("will be cleared").length).toBe(2);
    expect(dialog.textContent).toContain("eu.friend.example.com");
    expect(dialog.textContent).toContain("https://friend.example.com/docs");
    expect(dialog.textContent).toMatch(/needs a key/);
  });

  it("shows the error from an invalid file", async () => {
    setup({
      packs_import_pick: () => {
        throw "That file is not valid JSON.";
      },
    });
    render(<ImportPackButton onChanged={vi.fn()} />);
    await userEvent.click(screen.getByRole("button", { name: "Import pack" }));
    expect((await screen.findByRole("alert")).textContent).toMatch(/not valid JSON/);
  });
});

describe("export", () => {
  it("exports every custom provider and says where the file went", async () => {
    const calls = setup({ packs_export: () => "C:/Users/me/lampcode-providers.json" });
    render(<ExportAllButton disabled={false} />);
    await userEvent.click(screen.getByRole("button", { name: "Export all" }));
    expect((await screen.findByRole("status")).textContent).toMatch(/lampcode-providers\.json/);
    expect(calls[0]).toEqual({ cmd: "packs_export", args: { providerId: null } });
  });

  it("is disabled when there is nothing to export", () => {
    setup({});
    render(<ExportAllButton disabled />);
    expect((screen.getByRole("button", { name: "Export all" }) as HTMLButtonElement).disabled).toBe(true);
  });

  it("says nothing when the save dialog is cancelled", async () => {
    const calls = setup({ packs_export: () => null });
    render(<ExportAllButton disabled={false} />);
    await userEvent.click(screen.getByRole("button", { name: "Export all" }));
    await vi.waitFor(() => expect(calls.length).toBe(1));
    expect(screen.queryByRole("status")?.textContent ?? "").toBe("");
  });
});

describe("user pack actions", () => {
  it("exports one provider", async () => {
    const calls = setup({ packs_export: () => "/tmp/p.json" });
    render(<UserPackActions provider={provider("friend", { userPack: true })} onRemoved={vi.fn()} />);
    await userEvent.click(screen.getByRole("button", { name: "Export" }));
    await vi.waitFor(() => expect(calls[0]).toEqual({ cmd: "packs_export", args: { providerId: "friend" } }));
  });

  it("asks before removing and then removes the provider", async () => {
    const calls = setup({ pack_remove: () => null });
    const onRemoved = vi.fn();
    render(<UserPackActions provider={provider("friend", { name: "Friend", userPack: true })} onRemoved={onRemoved} />);
    await userEvent.click(screen.getByRole("button", { name: "Remove provider" }));
    expect(calls.length).toBe(0);
    const dialog = screen.getByRole("dialog", { name: "Remove Friend?" });
    expect(dialog.textContent).toMatch(/saved key/i);
    await userEvent.click(screen.getByRole("button", { name: "Remove" }));
    await vi.waitFor(() => expect(onRemoved).toHaveBeenCalled());
    expect(calls[0]).toEqual({ cmd: "pack_remove", args: { providerId: "friend" } });
  });

  it("can back out of removing", async () => {
    const calls = setup({ pack_remove: () => null });
    render(<UserPackActions provider={provider("friend", { userPack: true })} onRemoved={vi.fn()} />);
    await userEvent.click(screen.getByRole("button", { name: "Remove provider" }));
    await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(calls.length).toBe(0);
  });

  it("shows a removal error", async () => {
    setup({
      pack_remove: () => {
        throw "Could not delete the saved key: locked";
      },
    });
    render(<UserPackActions provider={provider("friend", { userPack: true })} onRemoved={vi.fn()} />);
    await userEvent.click(screen.getByRole("button", { name: "Remove provider" }));
    await userEvent.click(screen.getByRole("button", { name: "Remove" }));
    expect((await screen.findByRole("alert")).textContent).toMatch(/locked/);
  });
});
