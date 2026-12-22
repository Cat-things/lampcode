import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import type { Settings_Serialize } from "../../ipc/bindings";
import { SettingsProvider } from "../../settings/SettingsProvider";
import { AppDataProvider } from "../../state/AppData";
import { DEFAULT_SETTINGS, mockSettings } from "../../test/ipc";
import { applyRemoteOptin } from "../../settings/edits";
import { provider } from "../../test/fixtures";
import { ProvidersPage } from "./ProvidersPage";

afterEach(() => {
  cleanup();
  clearMocks();
});

function setup(providers: ReturnType<typeof provider>[]) {
  mockSettings({}, (cmd) => {
    if (cmd === "providers_list") return { providers, warnings: [], keyFile: "ready" };
    return undefined;
  });
  render(
    <SettingsProvider>
      <AppDataProvider lastModel={null}>
        <ProvidersPage />
      </AppDataProvider>
    </SettingsProvider>,
  );
}

describe("ProvidersPage EU hosted filter", () => {
  it("shows only EU tagged providers in the rail while the chip is on", async () => {
    setup([
      provider("groq"),
      provider("scaleway", { tags: ["eu"], euHosted: true, region: "EU" }),
      provider("ionos", { tags: ["eu"], euHosted: true, region: "EU" }),
    ]);
    const rail = await screen.findByRole("list", { name: "Providers" });
    await within(rail).findByRole("button", { name: /^Scaleway/ });
    expect(within(rail).getAllByRole("button").length).toBe(3);

    const chip = screen.getByRole("switch", { name: "EU hosted" });
    expect(chip.getAttribute("aria-checked")).toBe("false");
    await userEvent.click(chip);
    expect(chip.getAttribute("aria-checked")).toBe("true");
    expect(within(rail).queryByRole("button", { name: /^Groq/ })).toBeNull();
    expect(within(rail).getAllByRole("button").length).toBe(2);

    await userEvent.click(chip);
    expect(within(rail).getByRole("button", { name: /^Groq/ })).toBeTruthy();
  });

  it("says so when no provider is EU hosted", async () => {
    setup([provider("groq")]);
    await screen.findByRole("list", { name: "Providers" });
    await userEvent.click(screen.getByRole("switch", { name: "EU hosted" }));
    expect(screen.getByText("No EU hosted providers available.")).toBeTruthy();
  });

  it("moves the detail pane off a provider that is not EU hosted when the chip is turned on", async () => {
    setup([provider("groq", { name: "Groq" }), provider("scaleway", { name: "Scaleway", euHosted: true, region: "EU" })]);
    expect((await screen.findByRole("heading", { name: "Groq" })).id).toBe("provider-name");
    await userEvent.click(screen.getByRole("switch", { name: "EU hosted" }));
    expect(await screen.findByRole("heading", { name: "Scaleway" })).toBeTruthy();
    expect(screen.queryByRole("heading", { name: "Groq" })).toBeNull();
  });

  it("shows no detail pane when EU is on and nothing is EU hosted", async () => {
    setup([provider("groq", { name: "Groq" })]);
    await screen.findByRole("heading", { name: "Groq" });
    await userEvent.click(screen.getByRole("switch", { name: "EU hosted" }));
    expect(screen.queryByRole("heading", { name: "Groq" })).toBeNull();
  });
});

describe("ProvidersPage keyless remote consent", () => {
  it("shows an allow toggle for a keyless remote provider and saves the opt-in", async () => {
    const saved = mockSettings({}, (cmd) => {
      if (cmd === "providers_list") {
        return {
          providers: [provider("freehost", { key: "notNeeded", configured: false, keylessRemote: true })],
          warnings: [],
          keyFile: "ready",
        };
      }
      return undefined;
    });
    render(
      <SettingsProvider>
        <AppDataProvider lastModel={null}>
          <ProvidersPage />
        </AppDataProvider>
      </SettingsProvider>,
    );
    const toggle = await screen.findByRole("switch", { name: "Allow requests to this remote host" });
    expect(toggle.getAttribute("aria-checked")).toBe("false");
    await userEvent.click(toggle);
    expect(saved.at(-1)?.remoteOptin).toEqual({ freehost: "api.freehost.example" });
  });

  it("allowing a host keeps consent a backend command stored meanwhile", async () => {
    let stored: Settings_Serialize = { ...DEFAULT_SETTINGS };
    mockIPC((cmd, args) => {
      const a = (args ?? {}) as Record<string, unknown>;
      if (cmd === "settings_get") return stored;
      if (cmd === "remote_optin_set") {
        // Like the backend: one entry changes, applied to what is stored now.
        stored = applyRemoteOptin(stored, a.providerId as string, (a.host as string | null) ?? null);
        return stored;
      }
      if (cmd === "settings_patch") throw "consent must not be sent as a whole map";
      if (cmd === "providers_list") {
        return {
          providers: [provider("freehost", { key: "notNeeded", configured: false, keylessRemote: true })],
          warnings: [],
          keyFile: "ready",
        };
      }
      if (cmd === "detect_list") return { scanning: false, servers: [] };
      if (cmd === "sessions_list" || cmd === "projects_list") return [];
      return null;
    });
    render(
      <SettingsProvider>
        <AppDataProvider lastModel={null}>
          <ProvidersPage />
        </AppDataProvider>
      </SettingsProvider>,
    );
    const toggle = await screen.findByRole("switch", { name: "Allow requests to this remote host" });
    // Add server stores consent for its new host while this window still holds the old copy.
    stored = { ...stored, remoteOptin: { ...stored.remoteOptin, "new-server": "10.0.0.5" } };
    await userEvent.click(toggle);
    await waitFor(() => expect(stored.remoteOptin.freehost).toBe("api.freehost.example"));
    expect(stored.remoteOptin["new-server"]).toBe("10.0.0.5");
  });

  it("shows no allow toggle for an ordinary provider", async () => {
    setup([provider("groq")]);
    await screen.findByRole("list", { name: "Providers" });
    expect(screen.queryByRole("switch", { name: /Allow requests to this remote host/ })).toBeNull();
  });
});

describe("ProvidersPage endpoint variants", () => {
  const variants = [
    { id: "eu", name: "EU endpoint", base_url: "https://eu.example/v1", region: "EU" },
    { id: "cn", name: "Mainland", base_url: "https://cn.example/v1", region: "CN" },
  ];

  it("offers the main endpoint and variants with region labels, and saves the choice", async () => {
    const saved = mockSettings({}, (cmd) => {
      if (cmd === "providers_list") {
        return { providers: [provider("multi", { variants })], warnings: [], keyFile: "ready" };
      }
      return undefined;
    });
    render(
      <SettingsProvider>
        <AppDataProvider lastModel={null}>
          <ProvidersPage />
        </AppDataProvider>
      </SettingsProvider>,
    );
    const select = (await screen.findByLabelText("Endpoint")) as HTMLSelectElement;
    const labels = within(select)
      .getAllByRole("option")
      .map((o) => o.textContent);
    expect(labels).toEqual(["Default (US)", "EU endpoint (EU)", "Mainland (CN)"]);
    await userEvent.selectOptions(select, "eu");
    expect(saved.at(-1)?.providerVariant).toEqual({ multi: "eu" });
  });

  it("shows no endpoint select when the preset has no variants", async () => {
    setup([provider("plain")]);
    await screen.findByRole("list", { name: "Providers" });
    expect(screen.queryByLabelText("Endpoint")).toBeNull();
  });
});

describe("ProvidersPage EU signal follows the selected endpoint", () => {
  it("lists a provider in the EU filter only when its selected endpoint is EU", async () => {
    // The backend computes euHosted from the selected variant; the filter must use it.
    setup([provider("groq"), provider("multi", { region: "EU", euHosted: true }), provider("tagged", { tags: ["eu"], euHosted: false })]);
    const rail = await screen.findByRole("list", { name: "Providers" });
    await within(rail).findByRole("button", { name: /^Multi/ });
    await userEvent.click(screen.getByRole("switch", { name: "EU hosted" }));
    expect(within(rail).getByRole("button", { name: /^Multi/ })).toBeTruthy();
    expect(within(rail).queryByRole("button", { name: /^Tagged/ })).toBeNull();
    expect(within(rail).queryByRole("button", { name: /^Groq/ })).toBeNull();
  });
});

describe("ProvidersPage optional key", () => {
  it("offers an optional key button for a provider that needs no key", async () => {
    setup([provider("localhost", { key: "notNeeded", configured: true })]);
    expect(await screen.findByRole("button", { name: "Add key (optional)" })).toBeTruthy();
  });

  it("offers Replace key once an optional key is saved", async () => {
    setup([provider("localhost", { key: { set: { source: "Keychain", masked: "sk-...1234" } }, configured: true })]);
    expect(await screen.findByRole("button", { name: "Replace key" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Add key (optional)" })).toBeNull();
  });
});

describe("ProvidersPage local servers", () => {
  it("opens the Add server dialog and selects the new provider afterwards", async () => {
    let added = false;
    mockSettings({}, (cmd) => {
      if (cmd === "providers_list") {
        const list = [provider("groq"), ...(added ? [provider("server-10-0-0-5", { name: "Self-hosted 10.0.0.5" })] : [])];
        return { providers: list, warnings: [], keyFile: "ready" };
      }
      if (cmd === "server_add") {
        added = true;
        return { id: "server-10-0-0-5", name: "Self-hosted 10.0.0.5", host: "10.0.0.5", baseUrl: "http://10.0.0.5/v1", plainHttp: true };
      }
      return undefined;
    });
    render(
      <SettingsProvider>
        <AppDataProvider lastModel={null}>
          <ProvidersPage />
        </AppDataProvider>
      </SettingsProvider>,
    );
    await userEvent.click(await screen.findByRole("button", { name: "Add a server" }));
    await userEvent.type(screen.getByLabelText("Server address"), "10.0.0.5");
    await userEvent.click(screen.getByRole("button", { name: "Add server" }));
    expect(await screen.findByRole("heading", { name: "Self-hosted 10.0.0.5" })).toBeTruthy();
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("shows detected servers and opens the picked provider", async () => {
    mockSettings({}, (cmd) => {
      if (cmd === "providers_list") {
        return { providers: [provider("groq"), provider("lmstudio", { name: "LM Studio" })], warnings: [], keyFile: "ready" };
      }
      if (cmd === "detect_list") {
        return {
          scanning: false,
          servers: [{ port: 1234, presetId: "lmstudio", candidates: ["lmstudio"], label: "LM Studio on :1234", authRequired: false }],
        };
      }
      return undefined;
    });
    render(
      <SettingsProvider>
        <AppDataProvider lastModel={null}>
          <ProvidersPage />
        </AppDataProvider>
      </SettingsProvider>,
    );
    expect(await screen.findByRole("heading", { name: "Groq" })).toBeTruthy();
    await userEvent.click(await screen.findByRole("button", { name: "Open LM Studio" }));
    expect(await screen.findByRole("heading", { name: "LM Studio" })).toBeTruthy();
  });
});

describe("ProvidersPage custom providers, packs and health", () => {
  function page(providers: ReturnType<typeof provider>[], extra?: (cmd: string, args: Record<string, unknown>) => unknown) {
    mockSettings({}, (cmd, args) => {
      if (cmd === "providers_list") return { providers, warnings: [], keyFile: "ready" };
      return extra?.(cmd, args);
    });
    render(
      <SettingsProvider>
        <AppDataProvider lastModel={null}>
          <ProvidersPage />
        </AppDataProvider>
      </SettingsProvider>,
    );
  }

  it("opens the custom provider wizard from the page", async () => {
    page([provider("groq")]);
    await userEvent.click(await screen.findByRole("button", { name: "Add custom provider" }));
    expect(screen.getByRole("dialog", { name: "Add a custom provider" })).toBeTruthy();
  });

  it("opens the health check", async () => {
    page([provider("groq")]);
    await userEvent.click(await screen.findByRole("button", { name: "Health check" }));
    expect(screen.getByRole("dialog", { name: "Provider health" })).toBeTruthy();
  });

  it("offers Import, and Export all only when there is a custom provider", async () => {
    page([provider("groq")]);
    expect(await screen.findByRole("button", { name: "Import pack" })).toBeTruthy();
    expect((screen.getByRole("button", { name: "Export all" }) as HTMLButtonElement).disabled).toBe(true);
    cleanup();
    clearMocks();
    page([provider("groq"), provider("mine", { userPack: true })]);
    await screen.findByRole("button", { name: "Import pack" });
    await vi.waitFor(() => expect((screen.getByRole("button", { name: "Export all" }) as HTMLButtonElement).disabled).toBe(false));
  });

  it("offers Export and Remove only for a custom provider, never for a built-in one", async () => {
    page([provider("mine", { userPack: true, name: "Mine" }), provider("groq")]);
    const rail = await screen.findByRole("list", { name: "Providers" });
    await userEvent.click(await within(rail).findByRole("button", { name: /^Mine/ }));
    expect(await screen.findByRole("button", { name: "Remove provider" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Export" })).toBeTruthy();
    await userEvent.click(within(rail).getByRole("button", { name: /^Groq/ }));
    expect(await screen.findByRole("heading", { name: "Groq" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Remove provider" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Export" })).toBeNull();
  });

  it("reloads the provider list after a removal", async () => {
    let removed = false;
    page([provider("mine", { userPack: true, name: "Mine" }), provider("groq")], (cmd) => {
      if (cmd === "pack_remove") {
        removed = true;
        return null;
      }
      return undefined;
    });
    const rail = await screen.findByRole("list", { name: "Providers" });
    await userEvent.click(await within(rail).findByRole("button", { name: /^Mine/ }));
    await userEvent.click(await screen.findByRole("button", { name: "Remove provider" }));
    await userEvent.click(screen.getByRole("button", { name: "Remove" }));
    await vi.waitFor(() => expect(removed).toBe(true));
  });
});

describe("ProvidersPage key file", () => {
  it("lets a system without a keychain choose a passphrase", async () => {
    let keyFile = "new";
    const unlocked: unknown[] = [];
    mockSettings({}, (cmd, args) => {
      if (cmd === "providers_list") return { providers: [provider("groq")], warnings: [], keyFile };
      if (cmd === "age_unlock") {
        unlocked.push(args.passphrase);
        keyFile = "ready";
        return null;
      }
      return undefined;
    });
    render(
      <SettingsProvider>
        <AppDataProvider lastModel={null}>
          <ProvidersPage />
        </AppDataProvider>
      </SettingsProvider>,
    );
    await userEvent.type(await screen.findByLabelText("Passphrase"), "secret");
    await userEvent.type(screen.getByLabelText("Passphrase again"), "secrex");
    await userEvent.click(screen.getByRole("button", { name: "Set passphrase" }));
    expect((await screen.findByRole("alert")).textContent).toContain("different");
    await userEvent.type(screen.getByLabelText("Passphrase again"), "{Backspace}t");
    await userEvent.click(screen.getByRole("button", { name: "Set passphrase" }));
    await waitFor(() => expect(screen.queryByLabelText("Passphrase")).toBeNull());
    expect(unlocked).toEqual(["secret"]);
  });
});
