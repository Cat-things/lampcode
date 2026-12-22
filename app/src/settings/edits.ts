import type { SettingsEdit_Deserialize as SettingsEdit, Settings_Serialize as Settings } from "../ipc/bindings";

/**
 * Keys a whole-value patch may not set. Mirrors `NOT_PATCHABLE` in `storage/settings.rs`: agent
 * CLI confirmations are backend-owned, and the per-entry fields change one entry at a time
 * (`settingsEdit`, `remoteOptinSet`) so a stale copy can never drop an entry.
 */
export const NOT_PATCHABLE: readonly (keyof Settings)[] = [
  "agentCliConfirmed",
  "remoteOptin",
  "providerVariant",
  "providerParams",
  "disabledProviders",
  "favoriteModels",
  "chains",
  "spendCaps",
];

/** Apply a patch the way the backend does: only patchable keys change. */
export function applyPatch(s: Settings, patch: Partial<Settings>): Settings {
  const allowed = Object.entries(patch).filter(([k]) => !NOT_PATCHABLE.includes(k as keyof Settings));
  return { ...s, ...Object.fromEntries(allowed) };
}

function setMember(list: string[], item: string, present: boolean): string[] {
  const rest = list.filter((x) => x !== item);
  return present ? (list.includes(item) ? list : [...list, item]) : rest;
}

/** Apply one per-entry edit the way the backend does (`SettingsEdit::apply`). */
export function applyEdit(s: Settings, e: SettingsEdit): Settings {
  switch (e.kind) {
    case "variant": {
      const next = { ...s.providerVariant };
      if (e.variant == null) delete next[e.providerId];
      else next[e.providerId] = e.variant;
      return { ...s, providerVariant: next };
    }
    case "param": {
      const all = { ...s.providerParams };
      const one = { ...all[e.providerId] };
      if (e.value == null) delete one[e.paramId];
      else one[e.paramId] = e.value;
      if (Object.keys(one).length === 0) delete all[e.providerId];
      else all[e.providerId] = one;
      return { ...s, providerParams: all };
    }
    case "disabled":
      return { ...s, disabledProviders: setMember(s.disabledProviders, e.providerId, e.disabled) };
    case "favorite":
      return { ...s, favoriteModels: setMember(s.favoriteModels, e.model, e.favorite) };
    case "spendCap": {
      const next = { ...s.spendCaps };
      const daily = e.cap?.daily ?? null;
      const monthly = e.cap?.monthly ?? null;
      if (daily === null && monthly === null) delete next[e.providerId];
      else next[e.providerId] = { daily, monthly };
      return { ...s, spendCaps: next };
    }
  }
}

/** Set (`host`) or clear (`null`) one provider's consent, as `remote_optin_set` does. */
export function applyRemoteOptin(s: Settings, providerId: string, host: string | null): Settings {
  const next = { ...s.remoteOptin };
  if (host == null) delete next[providerId];
  else next[providerId] = host;
  return { ...s, remoteOptin: next };
}
