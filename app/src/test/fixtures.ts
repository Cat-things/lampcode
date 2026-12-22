import type {
  CustomToolView_Serialize as CustomToolView,
  ModelEntry_Serialize as ModelEntry,
  ProviderView_Serialize as ProviderView,
  ToolSheet_Serialize as ToolSheet,
} from "../ipc/bindings";

export function provider(id: string, over: Partial<ProviderView> = {}): ProviderView {
  return {
    id,
    name: id[0].toUpperCase() + id.slice(1),
    icon: id,
    protocol: "openai_chat",
    baseUrl: `https://api.${id}.example/v1`,
    keyEnv: `${id.toUpperCase()}_API_KEY`,
    signupUrl: null,
    docsUrl: `https://${id}.example/docs`,
    checked: "2026-11-20",
    freeTier: "free_tier",
    freeTierNote: "",
    warning: null,
    region: "US",
    tags: [],
    key: { set: { source: "Keychain", masked: "gsk...ABCD" } },
    configured: true,
    params: [],
    disabled: false,
    keylessRemote: false,
    keylessEnabled: false,
    variants: [],
    host: `api.${id}.example`,
    euHosted: false,
    variant: null,
    userPack: false,
    paramError: null,
    ...over,
  };
}

export function model(providerId: string, id: string, over: Partial<ModelEntry> = {}): ModelEntry {
  return {
    providerId,
    id,
    name: id,
    priceIn: 1,
    priceOut: 2,
    pricingKnown: true,
    free: false,
    context: 128_000,
    tools: true,
    vision: false,
    reasoning: false,
    released: "2026-01-01",
    live: true,
    outputModalities: null,
    ...over,
  };
}

/** A custom tool as the Tools page and the approval cards show it. */
export function sheet(over: Partial<ToolSheet> = {}): ToolSheet {
  return {
    name: "count_todos",
    description: "Count the TODO comments in a folder.",
    version: 1,
    project: true,
    runtime: "python",
    danger: false,
    files: [
      { path: "tool.json", text: '{ "name": "count_todos" }' },
      { path: "main.py", text: "import json, sys\nprint(len(json.load(sys.stdin)))" },
    ],
    changes: [],
    access: ["Can read the project folder, secret files included", "Can't use the network"],
    sandbox: { on: true, note: "Scripts run in a bubblewrap sandbox." },
    env: [],
    ...over,
  };
}

export function customTool(over: Partial<CustomToolView> = {}): CustomToolView {
  return {
    at: { root: "", name: "count_todos" },
    project: null,
    description: "Count the TODO comments in a folder.",
    runtime: "python",
    state: { kind: "approved" },
    enabled: true,
    version: 1,
    calls: 0,
    lastError: null,
    danger: false,
    access: ["Can read the project folder, secret files included", "Can't use the network"],
    missing: [],
    ...over,
  };
}
