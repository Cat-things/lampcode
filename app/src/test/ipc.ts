import { mockIPC } from "@tauri-apps/api/mocks";
import type { SettingsEdit_Deserialize as SettingsEdit, Settings_Serialize } from "../ipc/bindings";
import { applyEdit, applyPatch, applyRemoteOptin } from "../settings/edits";

export const DEFAULT_SETTINGS: Settings_Serialize = {
  theme: "dark",
  updateCheck: "disabled",
  providerOrder: [],
  disabledProviders: [],
  remoteOptin: {},
  providerVariant: {},
  favoriteModels: [],
  lastModel: null,
  providerParams: {},
  agentCliConfirmed: {},
  achievements: [],
  denyPatterns: [],
  dangerDisabled: [],
  dangerExtra: [],
  recapDisabled: false,
  recapShownYear: null,
  chains: [],
  spendCaps: {},
  mcpServers: [],
  webFetch: false,
  webSearch: null,
  deleteChatsAfterDays: null,
  attentionDisabled: false,
};

type Handler = (cmd: string, args: Record<string, unknown>) => unknown;

/**
 * In-memory fake of the backend. Settings commands are built in; `extra`
 * handles anything else (return `undefined` to fall through to defaults).
 * Returns the list of saved settings values.
 */
export function mockSettings(initial: Partial<Settings_Serialize>, extra?: Handler) {
  let current: Settings_Serialize = { ...DEFAULT_SETTINGS, ...initial };
  const saved: Settings_Serialize[] = [];
  mockIPC((cmd, args) => {
    const a = (args ?? {}) as Record<string, unknown>;
    const custom = extra?.(cmd, a);
    if (custom !== undefined) return custom;
    if (cmd === "settings_get") return current;
    if (cmd === "settings_patch") {
      current = applyPatch(current, JSON.parse((a as { patch: string }).patch));
      saved.push(current);
      return current;
    }
    if (cmd === "settings_edit") {
      current = applyEdit(current, a.edit as SettingsEdit);
      saved.push(current);
      return current;
    }
    if (cmd === "remote_optin_set") {
      current = applyRemoteOptin(current, a.providerId as string, (a.host as string | null) ?? null);
      saved.push(current);
      return current;
    }
    if (cmd === "settings_reset_notice") return false;
    if (cmd === "app_info") return { name: "LampCode", version: "0.1.0", dataDir: "/tmp/lc" };
    if (cmd === "keychain_self_test") return { ok: true, message: "ok" };
    if (cmd === "providers_list") return { providers: [], warnings: [], keyFile: "ready" };
    if (cmd === "sessions_list" || cmd === "projects_list" || cmd === "sessions_search") return [];
    if (cmd === "detect_list" || cmd === "detect_rescan") return { scanning: false, servers: [] };
    if (cmd === "ratelimits") return {};
    if (cmd === "chains_list") return [{ name: "free-default", steps: [] }, ...current.chains];
    if (cmd === "chain_save") {
      const chain = a.chain as Settings_Serialize["chains"][number];
      const rest = current.chains.filter((c) => c.name !== a.replaces);
      current = { ...current, chains: [...rest, chain] };
      saved.push(current);
      return current;
    }
    if (cmd === "chain_delete") {
      current = { ...current, chains: current.chains.filter((c) => c.name !== a.name) };
      saved.push(current);
      return current;
    }
    if (cmd === "cost_summary") return { session: null, providers: [] };
    if (cmd === "project_paths") return [];
    if (cmd === "sessions_expired" || cmd === "sessions_purge") return 0;
    if (cmd === "usage_report") return { days: [], rows: [] };
    if (cmd === "context_info") return { used: 0, limit: null, keptFrom: null, summary: null };
    if (cmd === "custom_commands" || cmd === "tools_list") return [];
    if (cmd === "mcp_list" || cmd === "vault_list" || cmd === "vault_log" || cmd === "web_search_keys" || cmd === "agent_clis_ready") return [];
    if (cmd === "custom_tools") return { tools: [], projects: [], sandbox: { on: true, note: "Scripts run in a sandbox." } };
    if (cmd === "update_check") return null;
    if (cmd === "custom_tools_waiting") return 0;
    if (cmd === "skills_list") return { dir: "/home/u/.lampcode/skills", skills: [] };
    if (cmd === "chat_steer") return false;
    if (cmd === "models_list") return [];
    if (cmd === "catalog_info") return "2026-11-20";
    return null;
  });
  return saved;
}
