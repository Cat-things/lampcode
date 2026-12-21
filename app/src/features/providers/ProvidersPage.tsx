import { useCallback, useEffect, useState } from "react";
import { commands, type FreeTier, type ProviderView_Serialize as ProviderView } from "../../ipc/bindings";
import { hasStoredKey, keyLabel } from "./keys";
import { errorText } from "../../lib/format";
import { useSettings } from "../../settings/SettingsProvider";
import { orderProviders, useAppData } from "../../state/AppData";
import { AgentClisDialog } from "./AgentClis";
import { AddServer } from "./AddServer";
import { DetectedSection } from "./Detected";
import { HealthDialog } from "./Health";
import { KeyDialog } from "./KeyDialog";
import { ExportAllButton, ImportPackButton, UserPackActions } from "./Packs";
import { ParamFields } from "./ParamFields";
import { ProviderIcon } from "./ProviderIcon";
import { ProviderWarning } from "./ProviderWarning";
import { ProviderRail, isEuHosted } from "./Rail";
import { SpendCaps } from "./SpendCaps";
import { Wizard } from "./Wizard";

const FREE_LABEL: Record<FreeTier, string> = {
  none: "Paid only",
  free_tier: "Free tier",
  free_models: "Free models",
  trial_credits: "Trial credits",
  local: "Local",
  unknown: "Free tier not stated",
};

/**
 * Reload after something that may have written settings in the backend (adding a server, saving
 * a wizard provider, importing or removing packs): settings first, so the next save from this
 * window starts from what the backend stored.
 */
function useReloadProviders() {
  const { reloadProviders } = useAppData();
  const { reload } = useSettings();
  return useCallback(async () => {
    await reload();
    await reloadProviders();
  }, [reload, reloadProviders]);
}

export function ProvidersPage({ initial }: { initial?: string }) {
  const { providers, providerWarnings, keyFile } = useAppData();
  const reloadProviders = useReloadProviders();
  const { settings } = useSettings();
  const ordered = orderProviders(providers, settings.providerOrder);
  const [selected, setSelected] = useState<string | undefined>(initial ?? ordered[0]?.id);
  useEffect(() => {
    if (initial) setSelected(initial);
  }, [initial]);
  const [euOnly, setEuOnly] = useState(false);
  // With EU hosted on, the detail pane only shows an EU hosted provider: a non-EU one that was
  // selected before is replaced by the first EU hosted one (or nothing).
  const visible = euOnly ? ordered.filter(isEuHosted) : ordered;
  const selectedVisible = visible.some((p) => p.id === selected);
  const firstVisible = visible[0]?.id;
  useEffect(() => {
    if ((!selected || (euOnly && !selectedVisible)) && firstVisible !== selected) setSelected(firstVisible);
  }, [selected, selectedVisible, euOnly, firstVisible]);
  const [addOpen, setAddOpen] = useState(false);
  const [wizardOpen, setWizardOpen] = useState(false);
  const [healthOpen, setHealthOpen] = useState(false);
  const [agentsOpen, setAgentsOpen] = useState(false);
  const current = providers.find((p) => p.id === selected && (!euOnly || isEuHosted(p)));

  return (
    <div className="flex h-full min-h-0">
      <div className="w-14 shrink-0 overflow-y-auto border-r border-line py-3">
        <ProviderRail selected={selected ? [selected] : []} onToggle={setSelected} euOnly={euOnly} />
      </div>
      <div className="min-w-0 flex-1 overflow-y-auto p-8">
        <h1 className="text-xl font-semibold">Providers</h1>
        <p className="mt-1 max-w-2xl text-ink-muted">
          LampCode only connects to providers you've set up. Drag icons to reorder, right-click for quick actions.
        </p>
        <div className="mt-3 flex items-center gap-3">
          <button
            type="button"
            role="switch"
            aria-checked={euOnly}
            onClick={() => setEuOnly((v) => !v)}
            className="h-8 rounded-md border border-line-strong px-3 whitespace-nowrap aria-checked:border-ok aria-checked:text-ok"
          >
            EU hosted
          </button>
          {euOnly && !providers.some(isEuHosted) && (
            <span className="text-ink-faint">No EU hosted providers available.</span>
          )}
          <button
            type="button"
            onClick={() => setAddOpen(true)}
            className="h-8 rounded-md border border-line-strong px-3 whitespace-nowrap hover:bg-surface-3"
          >
            Add a server
          </button>
          <button
            type="button"
            onClick={() => setWizardOpen(true)}
            className="h-8 rounded-md border border-line-strong px-3 whitespace-nowrap hover:bg-surface-3"
          >
            Add custom provider
          </button>
        </div>
        <div className="mt-3 flex flex-wrap items-center gap-3">
          <ImportPackButton onChanged={(ids) => void reloadProviders().then(() => ids[0] && setSelected(ids[0]))} />
          <ExportAllButton disabled={!providers.some((p) => p.userPack)} />
          <button
            type="button"
            onClick={() => setHealthOpen(true)}
            className="h-8 rounded-md border border-line-strong px-3 whitespace-nowrap hover:bg-surface-3"
          >
            Health check
          </button>
          <button
            type="button"
            onClick={() => setAgentsOpen(true)}
            className="h-8 rounded-md border border-line-strong px-3 whitespace-nowrap hover:bg-surface-3"
          >
            Agent CLIs
          </button>
        </div>
        {keyFile !== "ready" && <KeyFileForm isNew={keyFile === "new"} />}
        {providerWarnings.length > 0 && (
          <div role="status" className="mt-4 rounded-lg border border-line-strong bg-surface-1 p-3 text-ink-muted">
            <p className="font-medium text-ink">Some provider packs were skipped</p>
            <ul className="mt-1 list-disc pl-5">
              {providerWarnings.map((w) => (
                <li key={w}>{w}</li>
              ))}
            </ul>
          </div>
        )}
        <DetectedSection onSelect={setSelected} />
        {current && <ProviderDetail provider={current} onRemoved={() => setSelected(undefined)} />}
        <CatalogSection />
      </div>
      {wizardOpen && (
        <Wizard
          onClose={() => setWizardOpen(false)}
          onSaved={(id) => {
            void reloadProviders().then(() => setSelected(id));
          }}
        />
      )}
      {healthOpen && <HealthDialog onClose={() => setHealthOpen(false)} />}
      {agentsOpen && <AgentClisDialog onClose={() => setAgentsOpen(false)} />}
      {addOpen && (
        <AddServer
          onClose={() => setAddOpen(false)}
          onAdded={(id) => {
            void reloadProviders().then(() => setSelected(id));
          }}
        />
      )}
    </div>
  );
}

function ProviderDetail({ provider: p, onRemoved }: { provider: ProviderView; onRemoved: () => void }) {
  const reloadProviders = useReloadProviders();
  const { settings, edit, setRemoteOptin } = useSettings();
  const [keyOpen, setKeyOpen] = useState(false);
  const [status, setStatus] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  async function run(label: string, fn: () => Promise<string | void>) {
    setBusy(true);
    setError(null);
    setStatus(`${label}...`);
    try {
      const msg = await fn();
      setStatus(msg ?? null);
      await reloadProviders();
    } catch (e) {
      setStatus(null);
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  }

  const hasSavedKey = hasStoredKey(p.key);
  const disabled = settings.disabledProviders.includes(p.id);

  return (
    <section aria-labelledby="provider-name" className="mt-6 max-w-2xl rounded-xl border border-line bg-surface-1 p-5">
      <div className="flex items-center gap-3">
        <ProviderIcon id={p.id} name={p.name} size={36} dim={!p.configured || p.disabled} />
        <div>
          <h2 id="provider-name" className="text-lg font-semibold">
            {p.name}
          </h2>
          <p className="text-ink-faint">
            {FREE_LABEL[p.freeTier]} · {p.region}
            {p.euHosted && " · EU hosted"}
            {p.userPack && " · from a provider pack"}
          </p>
        </div>
      </div>
      <ProviderWarning text={p.warning} />
      {p.freeTierNote && <p className="mt-3 text-ink-muted">{p.freeTierNote}</p>}
      <dl className="mt-4 grid grid-cols-[9rem_1fr] gap-x-4 gap-y-1.5">
        <dt className="text-ink-faint">Key</dt>
        <dd>{keyLabel(p.key)}</dd>
        {p.keyEnv && (
          <>
            <dt className="text-ink-faint">Env var</dt>
            <dd>
              <code>{p.keyEnv}</code> (overrides a saved key)
            </dd>
          </>
        )}
        <dt className="text-ink-faint">Endpoint</dt>
        <dd className="break-all font-mono text-[13px]">
          {p.variants.find((v) => v.id === p.variant)?.base_url ?? p.baseUrl}
        </dd>
        <dt className="text-ink-faint">Docs</dt>
        <dd className="break-all text-[13px] select-all">{p.docsUrl}</dd>
        <dt className="text-ink-faint">Checked</dt>
        <dd>{p.checked}</dd>
      </dl>
      {p.variants.length > 0 && (
        <div className="mt-4 flex items-center gap-3">
          <label htmlFor="endpoint-variant" className="text-ink-faint">
            Endpoint
          </label>
          <select
            id="endpoint-variant"
            aria-label="Endpoint"
            value={p.variant ?? ""}
            onChange={(e) => {
              const variant = e.target.value === "" ? null : e.target.value;
              void edit({ kind: "variant", providerId: p.id, variant }).then(reloadProviders);
            }}
            className="h-8 rounded-md border border-line-strong bg-surface-1 px-2"
          >
            <option value="">{`Default (${p.region})`}</option>
            {p.variants.map((v) => (
              <option key={v.id} value={v.id}>{`${v.name} (${v.region})`}</option>
            ))}
          </select>
        </div>
      )}
      <ParamFields
        specs={p.params}
        values={settings.providerParams[p.id] ?? {}}
        error={p.paramError}
        onSave={(id, value) => {
          void edit({ kind: "param", providerId: p.id, paramId: id, value }).then(reloadProviders);
        }}
      />
      <div className="mt-5 flex flex-wrap gap-2">
        <button type="button" onClick={() => setKeyOpen(true)} className="h-8 rounded-md bg-beam px-3 font-medium text-beam-ink">
          {p.key === "notNeeded" ? "Add key (optional)" : p.key === "missing" ? "Add key" : "Replace key"}
        </button>
        {hasSavedKey && (
          <button
            type="button"
            disabled={busy}
            onClick={() => run("Removing key", async () => void (await commands.keyDelete(p.id)))}
            className="h-8 rounded-md border border-line-strong px-3 hover:bg-surface-3"
          >
            Remove key
          </button>
        )}
        <button
          type="button"
          disabled={busy || !p.configured || disabled}
          onClick={() =>
            run("Loading models", async () => {
              const m = await commands.modelsRefresh(p.id);
              return `Loaded ${m.length} models from ${p.name}.`;
            })
          }
          className="h-8 rounded-md border border-line-strong px-3 hover:bg-surface-3 disabled:opacity-50"
        >
          Load model list
        </button>
        <button
          type="button"
          role="switch"
          aria-checked={!disabled}
          onClick={() => {
            void edit({ kind: "disabled", providerId: p.id, disabled: !disabled }).then(reloadProviders);
          }}
          className="h-8 rounded-md border border-line-strong px-3 hover:bg-surface-3"
        >
          {disabled ? "Disabled (click to enable)" : "Enabled"}
        </button>
        {p.userPack && (
          <UserPackActions
            provider={p}
            onRemoved={() => {
              onRemoved();
              void reloadProviders();
            }}
          />
        )}
      </div>
      {p.keylessRemote && (
        <div className="mt-4 rounded-md border border-line p-3">
          <p className="text-ink-muted">
            This provider needs no key, so LampCode sends nothing to it until you allow it. Once allowed, your prompts go to the
            host shown under Endpoint.
          </p>
          <button
            type="button"
            role="switch"
            aria-checked={p.keylessEnabled}
            onClick={() => {
              // Consent is stored with the host it was given for. Only this provider's entry
              // changes, so consent another command just stored is kept.
              const host = p.keylessEnabled || !p.host ? null : p.host;
              void setRemoteOptin(p.id, host).then(reloadProviders);
            }}
            className="mt-2 h-8 rounded-md border border-line-strong px-3 hover:bg-surface-3"
          >
            {p.keylessEnabled ? "Remote host allowed (click to block)" : "Allow requests to this remote host"}
          </button>
        </div>
      )}
      {p.freeTier !== "local" && <SpendCaps providerId={p.id} docsUrl={p.signupUrl ?? p.docsUrl} />}
      {p.protocol === "ollama" && <OllamaModels busy={busy} run={run} />}
      <div aria-live="polite" className="mt-3 min-h-5 text-ink-muted">
        {status}
      </div>
      {error && (
        <p role="alert" className="text-danger">
          {error}
        </p>
      )}
      {keyOpen && <KeyDialog provider={p} onClose={() => setKeyOpen(false)} onSaved={() => void reloadProviders()} />}
    </section>
  );
}

function OllamaModels({ busy, run }: { busy: boolean; run: (label: string, fn: () => Promise<string | void>) => Promise<void> }) {
  const [name, setName] = useState("");
  return (
    <form
      className="mt-4 flex items-end gap-2"
      onSubmit={(e) => {
        e.preventDefault();
        void run(`Downloading ${name}`, async () => {
          await commands.ollamaPull(name.trim());
          return `Downloaded ${name}.`;
        });
      }}
    >
      <label className="flex flex-col gap-1">
        <span className="text-ink-faint">Model name</span>
        <input
          value={name}
          onChange={(e) => setName(e.target.value)}
          placeholder="e.g. qwen3:8b"
          className="h-8 w-56 rounded-md border border-line-strong bg-night px-2 font-mono"
        />
      </label>
      <button type="submit" disabled={busy || !name.trim()} className="h-8 rounded-md border border-line-strong px-3 disabled:opacity-50">
        Pull
      </button>
      <button
        type="button"
        disabled={busy || !name.trim()}
        onClick={() =>
          run(`Deleting ${name}`, async () => {
            await commands.ollamaDelete(name.trim());
            return `Deleted ${name}.`;
          })
        }
        className="h-8 rounded-md border border-line-strong px-3 disabled:opacity-50"
      >
        Delete
      </button>
    </form>
  );
}

/** Without a system keychain, keys go into an encrypted file. Asks for its passphrase, or for a new one. */
function KeyFileForm({ isNew }: { isNew: boolean }) {
  const reloadProviders = useReloadProviders();
  const [pass, setPass] = useState("");
  const [again, setAgain] = useState("");
  const [error, setError] = useState<string | null>(null);
  const field = "h-8 min-w-0 flex-1 basis-48 rounded-md border border-line-strong bg-night px-2";
  return (
    <form
      aria-labelledby="age-title"
      className="mt-4 max-w-2xl rounded-xl border border-line-strong bg-surface-1 p-4"
      onSubmit={async (e) => {
        e.preventDefault();
        setError(null);
        if (isNew && pass !== again) return setError("The two passphrases are different.");
        try {
          await commands.ageUnlock(pass);
          setPass("");
          setAgain("");
          await reloadProviders();
        } catch (err) {
          setError(errorText(err));
        }
      }}
    >
      <h2 id="age-title" className="font-semibold">
        {isNew ? "Choose a passphrase for your keys" : "Unlock your keys"}
      </h2>
      <p className="mt-1 text-ink-muted">
        {isNew
          ? "This system has no keychain, so LampCode keeps keys in an encrypted file. You enter the passphrase once each time you start LampCode. It can't be recovered: if you forget it, you have to add your keys again."
          : "No OS keychain is available, so keys are kept in an encrypted file. Enter its passphrase. It stays in memory until you quit."}
      </p>
      <div className="mt-3 flex flex-wrap gap-2">
        <input
          type="password"
          aria-label="Passphrase"
          placeholder={isNew ? "Passphrase" : undefined}
          autoComplete="off"
          value={pass}
          onChange={(e) => setPass(e.target.value)}
          className={field}
        />
        {isNew && (
          <input
            type="password"
            aria-label="Passphrase again"
            placeholder="Passphrase again"
            autoComplete="off"
            value={again}
            onChange={(e) => setAgain(e.target.value)}
            className={field}
          />
        )}
        <button type="submit" disabled={!pass || (isNew && !again)} className="h-8 rounded-md bg-beam px-3 font-medium text-beam-ink disabled:opacity-50">
          {isNew ? "Set passphrase" : "Unlock"}
        </button>
      </div>
      {error && (
        <p role="alert" className="mt-2 text-danger">
          {error}
        </p>
      )}
    </form>
  );
}

function CatalogSection() {
  const [date, setDate] = useState<string>("");
  const [msg, setMsg] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    commands.catalogInfo().then(setDate, () => {});
  }, []);
  return (
    <section aria-labelledby="catalog-title" className="mt-8 max-w-2xl">
      <h2 id="catalog-title" className="font-semibold">
        Model catalog
      </h2>
      <p className="mt-1 text-ink-muted">
        Prices and context sizes come from a bundled models.dev snapshot{date && ` (${date})`}. Refreshing downloads it
        once from models.dev. Nothing else is sent.
      </p>
      <button
        type="button"
        disabled={busy}
        onClick={async () => {
          setBusy(true);
          setMsg(null);
          try {
            const d = await commands.catalogRefresh();
            setDate(d);
            setMsg("Catalog updated.");
          } catch (e) {
            setMsg(`Couldn't refresh: ${errorText(e)}`);
          } finally {
            setBusy(false);
          }
        }}
        className="mt-3 h-8 rounded-md border border-line-strong px-3 hover:bg-surface-3 disabled:opacity-50"
      >
        Refresh from models.dev
      </button>
      <p aria-live="polite" className="mt-2 text-ink-muted">
        {msg}
      </p>
    </section>
  );
}
