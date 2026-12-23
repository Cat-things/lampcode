// Dev-only UI preview with a fake backend, for visual checks in a normal
// browser: `pnpm dev`, then open http://localhost:1420/preview/
// Never part of the app build (vite only builds index.html).
import { mockIPC } from "@tauri-apps/api/mocks";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import App from "../src/App";
import "../src/styles.css";
import type { SettingsEdit_Deserialize as SettingsEdit, Settings_Serialize as Settings } from "../src/ipc/bindings";
import { applyEdit, applyPatch, applyRemoteOptin } from "../src/settings/edits";
import { DEFAULT_SETTINGS } from "../src/test/ipc";
import { customTool, model, provider, sheet } from "../src/test/fixtures";

const providers = [
  provider("groq", { name: "Groq" }),
  provider("openrouter", { name: "OpenRouter", freeTier: "free_models", tags: ["free", "router"] }),
  provider("ollama", { name: "Ollama", key: "notNeeded", freeTier: "local", protocol: "ollama" }),
  provider("anthropic", { name: "Anthropic", key: "missing", configured: false, freeTier: "none" }),
  provider("openai", { name: "OpenAI", key: "missing", configured: false, freeTier: "none" }),
];
const models: Record<string, ReturnType<typeof model>[]> = {
  groq: [
    model("groq", "llama-3.3-70b-versatile", { name: "Llama 3.3 70B", free: true, priceIn: 0, priceOut: 0, context: 131072 }),
    model("groq", "qwen3-32b", { name: "Qwen3 32B", free: true, priceIn: 0, priceOut: 0, context: 131072, reasoning: true }),
  ],
  openrouter: [
    model("openrouter", "deepseek/deepseek-v4-flash:free", { name: "DeepSeek V4 Flash (free)", free: true, priceIn: 0, priceOut: 0, context: 163840 }),
    model("openrouter", "anthropic/claude-sonnet-5-5", { name: "Claude Sonnet 5.5", priceIn: 3, priceOut: 15, context: 1_000_000, vision: true }),
    model("openrouter", "google/gemini-3-pro-image", { name: "Gemini 3 Pro Image", priceIn: 2, priceOut: 12, outputModalities: ["text", "image"] }),
    model("openrouter", "some/new-model", { name: "some/new-model", pricingKnown: false, priceIn: null, priceOut: null, context: null, tools: null }),
  ],
  ollama: [model("ollama", "qwen3:8b", { name: "qwen3:8b", free: true, priceIn: 0, priceOut: 0, context: 40960 })],
};
const now = Date.now();
const sessions = [
  { id: "s1", projectId: "p1", title: "Why is the router double-rendering", updatedAt: now - 60_000, model: { providerId: "groq", modelId: "llama-3.3-70b-versatile" } },
  { id: "s2", projectId: "p1", pinned: true, title: "Write tests for the SSE parser", updatedAt: now - 3_600_000, model: null },
  { id: "s3", projectId: null, title: "Rust lifetimes refresher", updatedAt: now - 86_400_000, model: null },
];
const day = (ago: number) => new Date(now - ago * 86_400_000 - new Date().getTimezoneOffset() * 60_000).toISOString().slice(0, 10);
/** A month of made-up use, the same on every load. */
function usage(days: number) {
  const rows = Array.from({ length: days }, (_, i) => i).flatMap((i) =>
    [
      { providerId: "groq", modelId: "llama-3.3-70b-versatile", inputTokens: 9000 * ((i * 7) % 5), outputTokens: 900 * ((i * 7) % 5), costUsd: 0, replies: (i * 7) % 5, unknown: 0 },
      { providerId: "openrouter", modelId: "anthropic/claude-sonnet-5-5", inputTokens: 21_000 * ((i * 3) % 4), outputTokens: 2400 * ((i * 3) % 4), costUsd: 0.1 * ((i * 3) % 4), replies: (i * 3) % 4, unknown: 0 },
      { providerId: "openrouter", modelId: "some/new-model", inputTokens: i === 3 ? 5000 : 0, outputTokens: i === 3 ? 400 : 0, costUsd: 0, replies: i === 3 ? 1 : 0, unknown: i === 3 ? 1 : 0 },
    ].filter((r) => r.replies).map((r) => ({ day: day(i), ...r })),
  );
  return { days: Array.from({ length: days }, (_, i) => day(days - 1 - i)), rows };
}
const messages = [
  { id: "m1", role: "user", content: "Why does my React router render twice in dev? My key is [REDACTED:groq]", reasoning: null, toolCalls: [], toolCallId: null, model: null, usage: null, cost: null, error: null, attachments: [], createdAt: now },
  {
    id: "m2",
    role: "assistant",
    content:
      "That's **StrictMode**. In development React mounts, unmounts and mounts again to surface effects that don't clean up.\n\n```tsx\nuseEffect(() => {\n  const id = setInterval(tick, 1000);\n  return () => clearInterval(id); // cleanup\n}, []);\n```\n\n- It only happens in dev\n- Production renders once",
    reasoning: "User sees double renders in dev. Most likely StrictMode.",
    toolCalls: [],
    toolCallId: null,
    model: { providerId: "groq", modelId: "llama-3.3-70b-versatile" },
    usage: { input: 1840, output: 212, cached: 0, cost: null },
    cost: 0,
    error: null,
    attachments: [],
    createdAt: now,
  },
];
let settings: Settings = { ...DEFAULT_SETTINGS, lastModel: { providerId: "groq", modelId: "llama-3.3-70b-versatile" } };

mockIPC((cmd, args) => {
  const a = (args ?? {}) as Record<string, unknown>;
  switch (cmd) {
    case "settings_get":
      return settings;
    // The same commands the app uses to save settings, applied like the backend applies them.
    case "settings_patch":
      settings = applyPatch(settings, JSON.parse(a.patch as string));
      return settings;
    case "settings_edit":
      settings = applyEdit(settings, a.edit as SettingsEdit);
      return settings;
    case "remote_optin_set":
      settings = applyRemoteOptin(settings, a.providerId as string, (a.host as string | null) ?? null);
      return settings;
    case "providers_list":
      return { providers, warnings: [], keyFile: "ready" };
    case "models_list":
    case "models_refresh":
      return models[a.providerId as string] ?? [];
    case "shells_list":
    case "checkpoints_list":
    case "changes_list":
    case "project_files":
    case "session_todos":
      return [];
    case "tools_list":
      return [
        { name: "read_file", description: "Read a text file. Long files come in parts.", readOnly: true },
        { name: "shell", description: "Run a command in the project folder. It asks first.", readOnly: false },
      ];
    case "custom_tools_waiting":
      return 1;
    case "custom_tools":
      return {
        tools: [
          customTool({ calls: 12, version: 2, lastError: "main.py: KeyError: 'path'" }),
          customTool({ at: { root: "", name: "release_notes" }, runtime: "macro", description: "Collect the commits since the last tag.", access: ["Runs these tools in order: shell, read_file"] }),
          customTool({
            at: { root: "D:/code/shop-frontend", name: "deploy_preview" }, project: "shop-frontend", runtime: "node", version: null, enabled: false, danger: true,
            state: { kind: "untrusted" }, description: "Upload the build to the preview server.", missing: ["DEPLOY_TOKEN"],
            access: ["Can read the project folder, secret files included", "Can use the network. It says it needs deploy.example.com", "Gets these variables: DEPLOY_TOKEN"],
          }),
          customTool({ at: { root: "D:/code/shop-frontend", name: "old_tool" }, project: "shop-frontend", runtime: null, version: null, enabled: false, description: "", access: [], state: { kind: "broken", problem: "tool.json is missing \"runtime\"." } }),
        ],
        projects: [{ root: "D:/code/shop-frontend", name: "shop-frontend" }],
        sandbox: { on: false, note: "There is no sandbox on Windows, so an approved script can do anything your user account can." },
      };
    case "custom_tool_detail": {
      const at = a.at as { root: string; name: string };
      const own = at.root === "";
      return {
        hash: "h",
        sheet: sheet({ name: at.name, project: !own, version: 2, env: own ? [] : [{ name: "DEPLOY_TOKEN", vault: null, found: false }] }),
        versions: own ? [{ version: 2, approvedAt: now - 6e5, current: true }, { version: 1, approvedAt: now - 9e7, current: false }] : [],
      };
    }
    case "custom_tool_test":
      return [{ input: '{"path":"src"}', expect: "3", ok: true, output: "3" }];
    case "context_info":
      return { used: 71_000, limit: 131072, keptFrom: "m2", summary: "Goal: find out why the router renders twice.\nFacts: React 19, StrictMode in main.tsx." };
    case "custom_commands":
      return [{ name: "review", description: "Review the current diff", body: "Review $ARGUMENTS", project: true }];
    case "attach_pick":
      return { added: [{ id: "d1", name: "server.log", image: false, truncated: true }], problems: [".env looks like it holds secrets (it matches `.env*`), so it can't be attached."] };
    case "ratelimits":
      return { groq: { requestsLimit: 1000, requestsRemaining: 640, tokensLimit: null, tokensRemaining: null, resetSecs: 30 } };
    case "chains_list":
      return [
        { name: "free-default", steps: Object.values(models).flat().filter((m) => m.free).slice(0, 4).map((m) => ({ providerId: m.providerId, modelId: m.id })) },
        ...settings.chains,
      ];
    case "mcp_list":
      return [
        {
          id: "notes", name: "Notes", enabled: true, secrets: ["NOTES_TOKEN"], remoteHost: null, needsConsent: false,
          transport: { kind: "stdio", command: "npx", args: ["-y", "@example/notes-server", "/home/you/notes"], env: {} },
          status: { kind: "connected" },
          tools: [
            { name: "search_notes", description: "Search every note by title and text.", readOnly: true, destructive: false, policy: "ask", changed: true },
            { name: "delete_note", description: "Delete a note for good.", readOnly: false, destructive: true, policy: "mode", changed: false },
          ],
        },
        {
          id: "docs", name: "Docs", enabled: true, secrets: [], remoteHost: "mcp.example.com", needsConsent: false,
          transport: { kind: "http", url: "https://mcp.example.com/mcp" },
          status: { kind: "failed", message: "the server refused access (401 Unauthorized). Add its token as a secret header, for example Authorization." },
          tools: [],
        },
      ];
    case "web_search_keys":
      return ["brave"];
    case "vault_list":
      return [
        { name: "GITHUB_TOKEN", scope: { commands: ["gh"], hosts: ["api.github.com"] }, hint: "ghp_…9Q" },
        { name: "NPM_TOKEN", scope: { commands: ["npm publish"], hosts: [] }, hint: "npm_…x2" },
      ];
    case "vault_reveal":
      return "ghp_preview0000000000000000000000009Q";
    case "vault_log":
      return [
        { entry: "GITHUB_TOKEN", action: "command", detail: "gh pr create --fill", chat: "Fix the checkout total", allowed: true, at: Date.now() - 6e5 },
        { entry: "GITHUB_TOKEN", action: "request", detail: "DELETE https://api.github.com/repos/you/shop", chat: "Fix the checkout total", allowed: false, at: Date.now() - 36e5 },
        { entry: "NPM_TOKEN", action: "reveal", detail: "Shown on the Vault page", chat: null, allowed: true, at: Date.now() - 9e7 },
      ];
    case "agent_clis_ready":
      return [{ id: "claude", name: "Claude Code" }];
    case "skills_list":
      return { dir: "C:/Users/you/AppData/Roaming/LampCode/skills", skills: [{ name: "release", description: "Steps for shipping a new version of the shop.", dir: "x", project: false }] };
    case "cost_summary":
      return { session: null, providers: [] };
    case "projects_list":
      return [{ id: "p1", path: "D:/code/shop-frontend", name: "shop-frontend" }];
    case "sessions_list":
      return sessions;
    case "session_messages":
      return a.sessionId === "s1" ? messages : [];
    case "usage_report":
      return usage(a.days as number);
    case "project_paths":
      return ["src/", "src/main.tsx", "src/router.tsx", "src/routes/", "src/routes/cart.tsx", "docs/router notes.md", "package.json"];
    case "sessions_expired":
      return 2;
    case "sessions_purge":
      return 2;
    case "session_create":
      return { id: "new", projectId: a.projectId, title: "", updatedAt: now, model: a.model, mode: "ask", pinned: false, temporary: a.temporary };
    case "sessions_search":
      return [];
    case "catalog_info":
      return "2026-11-20";
    case "network_status":
      return { allowed: [{ host: "api.groq.com", reason: "configured provider" }], blocked: [] };
    case "app_info":
      return { name: "LampCode", version: "0.1.0", dataDir: "C:/Users/you/AppData/Roaming/dev.lampstudios.lampcode" };
    default:
      return null;
  }
});

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
