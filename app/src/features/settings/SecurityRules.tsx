import { useEffect, useState } from "react";
import { commands, type DangerRule, type SecurityDefaults } from "../../ipc/bindings";
import { errorText } from "../../lib/format";
import { useSettings } from "../../settings/SettingsProvider";

const lines = (text: string) =>
  text
    .split("\n")
    .map((l) => l.trim())
    .filter(Boolean);

/** Settings > Privacy: the sensitive file deny list and the danger list, both user-editable. */
export function SecurityRules() {
  const { settings, update } = useSettings();
  const [defaults, setDefaults] = useState<SecurityDefaults | null>(null);
  const [deny, setDeny] = useState(settings.denyPatterns.join("\n"));
  const [extra, setExtra] = useState(settings.dangerExtra.map((r) => r.pattern).join("\n"));
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);

  useEffect(() => {
    commands.securityDefaults().then(setDefaults, (e) => setError(errorText(e)));
  }, []);

  async function save(patch: Parameters<typeof update>[0]) {
    setError(null);
    setSaved(false);
    try {
      await update(patch);
      setSaved(true);
    } catch (e) {
      setError(errorText(e));
    }
  }

  function toggle(id: string, on: boolean) {
    const off = new Set(settings.dangerDisabled);
    if (on) off.delete(id);
    else off.add(id);
    void save({ dangerDisabled: [...off] });
  }

  function saveRules() {
    const dangerExtra: DangerRule[] = lines(extra).map((pattern, i) => ({
      id: `user:${i + 1}`,
      pattern,
      reason: "Matches one of your danger rules",
    }));
    void save({ denyPatterns: lines(deny), dangerExtra });
  }

  return (
    <div className="flex flex-col gap-4">
      <div>
        <h3 className="font-medium">Sensitive files</h3>
        <p className="text-ink-muted">
          The agent asks every time before it reads or changes a file that matches these patterns, in every mode. Search
          skips them.
        </p>
        {defaults && <p className="mt-1 font-mono text-[12px] text-ink-faint">{defaults.deny.join("  ")}</p>}
        <label htmlFor="deny-extra" className="mt-2 block text-sm">
          Your own patterns, one per line (<code>secrets/</code> for a folder, <code>*.tfstate</code> for files)
        </label>
        <textarea
          id="deny-extra"
          rows={3}
          value={deny}
          onChange={(e) => setDeny(e.target.value)}
          className="mt-1 w-full rounded-md border border-line-strong bg-surface-2 px-2 py-1.5 font-mono text-[13px]"
        />
      </div>

      <div>
        <h3 className="font-medium">Danger list</h3>
        <p className="text-ink-muted">Commands that always ask first, except in Yolo mode.</p>
        <ul className="mt-2 flex flex-col gap-1">
          {defaults?.danger.map((r) => {
            const on = !settings.dangerDisabled.includes(r.id);
            return (
              <li key={r.id}>
                <label className="flex items-center gap-2">
                  <input type="checkbox" checked={on} onChange={(e) => toggle(r.id, e.target.checked)} />
                  <span>{r.reason}</span>
                  <span className="font-mono text-[12px] text-ink-faint">{r.id}</span>
                </label>
              </li>
            );
          })}
        </ul>
        <label htmlFor="danger-extra" className="mt-2 block text-sm">
          Your own rules: one regular expression per line, matched case-insensitively against the whole command
        </label>
        <textarea
          id="danger-extra"
          rows={3}
          value={extra}
          placeholder={"\\bterraform\\s+destroy\\b"}
          onChange={(e) => setExtra(e.target.value)}
          className="mt-1 w-full rounded-md border border-line-strong bg-surface-2 px-2 py-1.5 font-mono text-[13px]"
        />
      </div>
      <div className="flex items-center gap-3">
        <button type="button" onClick={saveRules} className="h-8 rounded-md bg-beam px-3 font-medium text-beam-ink">
          Save rules
        </button>
        {saved && (
          <span role="status" className="text-ok">
            Saved.
          </span>
        )}
      </div>
      {error && (
        <p role="alert" className="text-danger">
          {error}
        </p>
      )}
    </div>
  );
}
