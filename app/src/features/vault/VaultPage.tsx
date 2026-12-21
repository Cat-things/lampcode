import { useCallback, useEffect, useState } from "react";
import { commands, type VaultAction, type VaultEntry, type VaultUse } from "../../ipc/bindings";
import { errorText } from "../../lib/format";

const button = "h-8 rounded-md border border-line-strong px-3 disabled:opacity-50";
const primary = "h-8 rounded-md bg-beam px-3 font-medium text-beam-ink disabled:opacity-40";
const field = "h-8 w-full rounded-md border border-line-strong bg-surface-2 px-2 font-mono";

const ACTIONS: Record<VaultAction, string> = {
  command: "Command",
  request: "Request",
  tool: "Custom tool",
  reveal: "Shown to you",
};

const list = (text: string) =>
  text
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);

/** Add an entry, or change one. The value is never loaded back into the form. */
function EntryForm({ entry, onDone, onCancel }: { entry: VaultEntry | null; onDone: (v: VaultEntry[]) => void; onCancel: () => void }) {
  const [name, setName] = useState(entry?.name ?? "");
  const [value, setValue] = useState("");
  const [cmds, setCmds] = useState(entry?.scope.commands.join(", ") ?? "");
  const [hosts, setHosts] = useState(entry?.scope.hosts.join(", ") ?? "");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  async function save() {
    setBusy(true);
    setError(null);
    try {
      const next = await commands.vaultSave(name, value || null, { commands: list(cmds), hosts: list(hosts) }, !entry);
      setValue("");
      onDone(next);
    } catch (e) {
      setError(errorText(e));
      setBusy(false);
    }
  }

  return (
    <form
      aria-label={entry ? `Edit ${entry.name}` : "Add an entry"}
      className="flex flex-col gap-3 rounded-xl border border-line-strong bg-surface-1 p-4"
      onSubmit={(e) => {
        e.preventDefault();
        void save();
      }}
    >
      {!entry && (
        <div className="flex flex-col gap-1">
          <label htmlFor="vault-name">Name</label>
          <input
            id="vault-name"
            autoFocus
            autoComplete="off"
            spellCheck={false}
            value={name}
            placeholder="GITHUB_TOKEN"
            onChange={(e) => setName(e.target.value.toUpperCase().replace(/[\s-]/g, "_"))}
            className={field}
          />
          <p className="text-ink-faint">Commands get the value in an environment variable with this name.</p>
        </div>
      )}
      <div className="flex flex-col gap-1">
        <label htmlFor="vault-value">{entry ? "New value" : "Value"}</label>
        <input
          id="vault-value"
          type="password"
          autoFocus={!!entry}
          autoComplete="off"
          spellCheck={false}
          value={value}
          onChange={(e) => setValue(e.target.value)}
          className={field}
        />
        {entry && <p className="text-ink-faint">Leave this empty to keep the saved value.</p>}
      </div>
      <div className="flex flex-col gap-1">
        <label htmlFor="vault-commands">Commands that may use it</label>
        <input
          id="vault-commands"
          autoComplete="off"
          spellCheck={false}
          value={cmds}
          placeholder="gh, npm publish"
          onChange={(e) => setCmds(e.target.value)}
          className={field}
        />
        <p className="text-ink-faint">
          Beginnings of commands, with commas between them. <code>*</code> means any command.
        </p>
      </div>
      <div className="flex flex-col gap-1">
        <label htmlFor="vault-hosts">Hosts it may be sent to</label>
        <input
          id="vault-hosts"
          autoComplete="off"
          spellCheck={false}
          value={hosts}
          placeholder="api.github.com"
          onChange={(e) => setHosts(e.target.value)}
          className={field}
        />
        <p className="text-ink-faint">For web requests where LampCode adds the value itself.</p>
      </div>
      {error && (
        <p role="alert" className="text-danger">
          {error}
        </p>
      )}
      <div className="flex gap-2">
        <button type="submit" disabled={busy || !name || (!entry && !value)} className={primary}>
          {entry ? "Save changes" : "Add to vault"}
        </button>
        <button type="button" onClick={onCancel} className="h-8 rounded-md px-3 text-ink-muted hover:text-ink">
          Cancel
        </button>
      </div>
    </form>
  );
}

function EntryCard({
  entry,
  onEdit,
  onDelete,
  onRevealed,
  onError,
}: {
  entry: VaultEntry;
  onEdit: () => void;
  onDelete: () => void;
  onRevealed: () => void;
  onError: (e: unknown) => void;
}) {
  const [value, setValue] = useState<string | null>(null);
  const [confirm, setConfirm] = useState(false);
  const { commands: cmds, hosts } = entry.scope;
  return (
    <li className="rounded-xl border border-line bg-surface-1 p-4">
      <div className="flex flex-wrap items-baseline gap-x-3">
        <h3 className="font-mono font-medium break-all">{entry.name}</h3>
        <span className="font-mono text-ink-faint">{entry.hint}</span>
      </div>
      <dl className="mt-2 grid grid-cols-[auto_1fr] gap-x-3 gap-y-1">
        {cmds.length > 0 && (
          <>
            <dt className="text-ink-muted">Commands</dt>
            <dd className="font-mono text-[13px] break-all">{cmds.includes("*") ? "any command" : cmds.join(", ")}</dd>
          </>
        )}
        {hosts.length > 0 && (
          <>
            <dt className="text-ink-muted">Hosts</dt>
            <dd className="font-mono text-[13px] break-all">{hosts.join(", ")}</dd>
          </>
        )}
      </dl>
      {value !== null && (
        <pre
          aria-label={`Value of ${entry.name}`}
          className="mt-2 max-h-40 overflow-auto rounded-md bg-surface-3 px-3 py-2 font-mono text-[13px] break-all whitespace-pre-wrap select-text"
        >
          {value}
        </pre>
      )}
      {confirm ? (
        <div role="alertdialog" aria-label={`Delete ${entry.name}`} className="mt-3 flex flex-wrap items-center gap-2">
          <span>Delete {entry.name} and its value? This can't be undone.</span>
          <button type="button" onClick={onDelete} className="h-8 rounded-md border border-danger/60 px-3 text-danger">
            Delete entry
          </button>
          <button type="button" autoFocus onClick={() => setConfirm(false)} className="h-8 rounded-md px-3 text-ink-muted">
            Keep it
          </button>
        </div>
      ) : (
        <div className="mt-3 flex flex-wrap gap-2">
          <button
            type="button"
            className={button}
            onClick={() => {
              if (value !== null) return setValue(null);
              commands.vaultReveal(entry.name).then((v) => {
                setValue(v);
                onRevealed();
              }, onError);
            }}
          >
            {value === null ? "Show value" : "Hide value"}
          </button>
          <button type="button" onClick={onEdit} className={button}>
            Edit
          </button>
          <button type="button" onClick={() => setConfirm(true)} className="h-8 rounded-md px-3 text-ink-muted hover:text-ink">
            Delete
          </button>
        </div>
      )}
    </li>
  );
}

/** Secrets the agent can use, with an approval each time, but never read. */
export function VaultPage() {
  const [entries, setEntries] = useState<VaultEntry[] | null>(null);
  const [log, setLog] = useState<VaultUse[]>([]);
  // The name being edited, "" for a new entry.
  const [editing, setEditing] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const fail = useCallback((e: unknown) => setError(errorText(e)), []);
  const loadLog = useCallback(() => commands.vaultLog().then(setLog, fail), [fail]);
  useEffect(() => {
    commands.vaultList().then(setEntries, fail);
    void loadLog();
  }, [fail, loadLog]);

  function done(next: VaultEntry[]) {
    setEntries(next);
    setEditing(null);
    setError(null);
  }

  return (
    <div className="mx-auto flex max-w-3xl flex-col gap-8 p-6">
      <section className="flex flex-col gap-3" aria-labelledby="vault-title">
        <div className="flex flex-wrap items-start gap-3">
          <div className="min-w-0 flex-1 basis-80">
            <h1 id="vault-title" className="text-lg font-semibold">
              Vault
            </h1>
            <p className="text-ink-muted">
              Keys and passwords the agent can use without seeing them. It knows their names and asks you before each use, in every mode.
            </p>
          </div>
          {editing !== "" && (
            <button type="button" onClick={() => setEditing("")} className={primary}>
              Add an entry
            </button>
          )}
        </div>
        {error && (
          <p role="alert" className="text-danger">
            {error}
          </p>
        )}
        {editing === "" && <EntryForm entry={null} onDone={done} onCancel={() => setEditing(null)} />}
        {entries?.length === 0 && editing !== "" && (
          <p className="rounded-xl border border-dashed border-line-strong p-4 text-ink-muted">
            Nothing here yet. Add a token when a command such as <code>gh</code> or <code>npm publish</code> needs one.
          </p>
        )}
        {entries && entries.length > 0 && (
          <ul className="flex flex-col gap-3" aria-label="Vault entries">
            {entries.map((e) =>
              editing === e.name ? (
                <li key={e.name}>
                  <h3 className="mb-2 font-mono font-medium">{e.name}</h3>
                  <EntryForm entry={e} onDone={done} onCancel={() => setEditing(null)} />
                </li>
              ) : (
                <EntryCard
                  key={e.name}
                  entry={e}
                  onEdit={() => setEditing(e.name)}
                  onDelete={() => void commands.vaultDelete(e.name).then(done, fail)}
                  onRevealed={() => void loadLog()}
                  onError={fail}
                />
              ),
            )}
          </ul>
        )}
        <p className="text-ink-faint">
          Values are kept in your system's key store. LampCode hides them in output, also when they are encoded in common ways. A command that gets
          a value can still send it elsewhere, so read what you approve.
        </p>
      </section>
      <section aria-labelledby="vault-log" className="flex flex-col gap-2">
        <h2 id="vault-log" className="text-base font-semibold">
          Usage
        </h2>
        {log.length === 0 ? (
          <p className="text-ink-muted">Every use, refusal and look at a value is listed here.</p>
        ) : (
          <ul className="flex flex-col">
            {log.map((u, i) => (
              <li key={i} className="flex flex-col gap-0.5 border-t border-line py-2">
                <div className="flex flex-wrap items-baseline gap-x-3">
                  <span className="font-mono text-[13px]">{u.entry}</span>
                  <span className={u.allowed ? "text-ink-muted" : "text-danger"}>
                    {ACTIONS[u.action]}
                    {u.allowed ? "" : ", refused"}
                  </span>
                  <time dateTime={new Date(u.at ?? 0).toISOString()} className="ml-auto text-xs text-ink-faint">
                    {new Date(u.at ?? 0).toLocaleString()}
                  </time>
                </div>
                {u.action !== "reveal" && <p className="truncate font-mono text-[12px] text-ink-muted">{u.detail}</p>}
                {u.chat && <p className="truncate text-xs text-ink-faint">{u.chat}</p>}
              </li>
            ))}
          </ul>
        )}
      </section>
    </div>
  );
}
