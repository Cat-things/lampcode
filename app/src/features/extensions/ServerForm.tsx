import { useEffect, useRef, useState } from "react";
import { commands, type McpServerView_Serialize as McpServerView, type McpTransport } from "../../ipc/bindings";
import { errorText } from "../../lib/format";

type Kind = McpTransport["kind"];
/** `stored` marks a secret the key store already has; an empty value then keeps it. */
type SecretRow = { key: number; name: string; value: string; stored: boolean };

/** Host of a server on another computer, else null. The backend decides; this shows the warning. */
export function remoteHost(url: string): string | null {
  let u: URL;
  try {
    u = new URL(url.trim());
  } catch {
    return null;
  }
  const h = u.hostname.toLowerCase();
  if (!h || h === "localhost" || h === "[::1]" || /^127\./.test(h)) return null;
  return h;
}

/** `NAME=value` lines to a map. Lines without a name are reported. */
export function parseVars(text: string): { vars: { [k in string]: string }; bad: string | null } {
  const vars: { [k in string]: string } = {};
  for (const line of text.split("\n")) {
    if (!line.trim()) continue;
    const at = line.indexOf("=");
    if (at < 1) return { vars, bad: line.trim() };
    vars[line.slice(0, at).trim()] = line.slice(at + 1).trim();
  }
  return { vars, bad: null };
}

const field = "mt-1 w-full rounded-md border border-line-strong bg-night px-3 font-mono text-ink";

/** Add or edit an MCP server. */
export function ServerForm({
  server,
  onSaved,
  onClose,
}: {
  server: McpServerView | null;
  onSaved: (s: McpServerView) => void;
  onClose: () => void;
}) {
  const t = server?.transport;
  const [name, setName] = useState(server?.name ?? "");
  const [kind, setKind] = useState<Kind>(t?.kind ?? "stdio");
  const [command, setCommand] = useState(t?.kind === "stdio" ? t.command : "");
  const [args, setArgs] = useState(t?.kind === "stdio" ? t.args.join("\n") : "");
  const [vars, setVars] = useState(
    t?.kind === "stdio"
      ? Object.entries(t.env)
          .map(([k, v]) => `${k}=${v}`)
          .join("\n")
      : "",
  );
  const [url, setUrl] = useState(t?.kind === "http" ? t.url : "");
  const [secrets, setSecrets] = useState<SecretRow[]>(
    (server?.secrets ?? []).map((n, i) => ({ key: i, name: n, value: "", stored: true })),
  );
  const nextKey = useRef(secrets.length);
  const [accepted, setAccepted] = useState<string | null>(server && !server.needsConsent ? server.remoteHost : null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const first = useRef<HTMLInputElement>(null);

  useEffect(() => {
    first.current?.focus();
  }, []);

  const host = kind === "http" ? remoteHost(url) : null;
  const plain = host !== null && /^http:/i.test(url.trim());
  const setSecret = (key: number, patch: Partial<SecretRow>) =>
    setSecrets((s) => s.map((r) => (r.key === key ? { ...r, ...patch } : r)));

  async function save(e: React.FormEvent) {
    e.preventDefault();
    const parsed = parseVars(vars);
    if (kind === "stdio" && parsed.bad) {
      setError(`Write variables as NAME=value. This line has no name: ${parsed.bad}`);
      return;
    }
    const transport: McpTransport =
      kind === "stdio"
        ? {
            kind: "stdio",
            command: command.trim(),
            args: args
              .split("\n")
              .map((a) => a.trim())
              .filter(Boolean),
            env: parsed.vars,
          }
        : { kind: "http", url: url.trim() };
    setBusy(true);
    setError(null);
    try {
      const saved = await commands.mcpSave({
        replaces: server?.id ?? null,
        name,
        transport,
        secrets: secrets
          .filter((s) => s.name.trim())
          .map((s) => ({ name: s.name.trim(), value: s.stored && !s.value ? null : s.value })),
        acceptHost: host !== null && accepted === host ? host : null,
      });
      onSaved(saved);
    } catch (err) {
      setError(errorText(err));
      setBusy(false);
    }
  }

  return (
    <div className="fixed inset-0 z-40 flex items-center justify-center bg-black/50 p-4" onMouseDown={onClose}>
      <form
        role="dialog"
        aria-modal="true"
        aria-labelledby="mcp-form-title"
        onSubmit={save}
        onMouseDown={(e) => e.stopPropagation()}
        onKeyDown={(e) => e.key === "Escape" && onClose()}
        className="max-h-full w-full max-w-lg overflow-y-auto rounded-xl border border-line-strong bg-surface-2 p-5 shadow-2xl"
      >
        <h2 id="mcp-form-title" className="text-base font-semibold">
          {server ? `Edit ${server.name}` : "Add an MCP server"}
        </h2>
        <label className="mt-4 block text-ink-muted" htmlFor="mcp-name">
          Name
        </label>
        <input
          id="mcp-name"
          ref={first}
          value={name}
          onChange={(e) => setName(e.target.value)}
          autoComplete="off"
          className="mt-1 h-9 w-full rounded-md border border-line-strong bg-night px-3 text-ink"
        />
        <fieldset className="mt-3">
          <legend className="text-ink-muted">Where it runs</legend>
          <div className="mt-1 flex flex-wrap gap-4">
            <label className="flex items-center gap-2">
              <input type="radio" name="mcp-kind" checked={kind === "stdio"} onChange={() => setKind("stdio")} />A program on
              this computer
            </label>
            <label className="flex items-center gap-2">
              <input type="radio" name="mcp-kind" checked={kind === "http"} onChange={() => setKind("http")} />
              At a web address
            </label>
          </div>
        </fieldset>

        {kind === "stdio" ? (
          <>
            <label className="mt-3 block text-ink-muted" htmlFor="mcp-command">
              Command
            </label>
            <input
              id="mcp-command"
              value={command}
              onChange={(e) => setCommand(e.target.value)}
              placeholder="npx"
              autoComplete="off"
              spellCheck={false}
              className={`${field} h-9`}
            />
            <label className="mt-3 block text-ink-muted" htmlFor="mcp-args">
              Arguments, one per line
            </label>
            <textarea
              id="mcp-args"
              rows={3}
              value={args}
              onChange={(e) => setArgs(e.target.value)}
              placeholder={"-y\n@modelcontextprotocol/server-filesystem\n/home/you/notes"}
              spellCheck={false}
              className={`${field} py-1.5 text-[13px]`}
            />
            <label className="mt-3 block text-ink-muted" htmlFor="mcp-vars">
              Environment variables, one NAME=value per line (optional)
            </label>
            <textarea
              id="mcp-vars"
              rows={2}
              value={vars}
              onChange={(e) => setVars(e.target.value)}
              spellCheck={false}
              className={`${field} py-1.5 text-[13px]`}
            />
            <p className="mt-1 text-ink-faint">
              The program runs with your user account, like any program you start yourself. Only add servers you trust.
            </p>
          </>
        ) : (
          <>
            <label className="mt-3 block text-ink-muted" htmlFor="mcp-url">
              Address (Streamable HTTP)
            </label>
            <input
              id="mcp-url"
              value={url}
              onChange={(e) => setUrl(e.target.value)}
              placeholder="https://example.com/mcp"
              autoComplete="off"
              spellCheck={false}
              className={`${field} h-9`}
            />
            {host && (
              <div role="alert" className="mt-2 rounded-lg border border-danger/60 bg-danger/10 p-3">
                <p className="font-medium">This server is on another computer</p>
                <p className="mt-1 text-ink-muted">
                  When the agent uses its tools, LampCode sends what the agent writes in the call to{" "}
                  <span className="font-mono text-ink">{host}</span>. That can include code and text from your project.
                  {plain && " The address uses plain http, so others on the network can read it."}
                </p>
                <label className="mt-2 flex items-center gap-2">
                  <input
                    type="checkbox"
                    checked={accepted === host}
                    onChange={(e) => setAccepted(e.target.checked ? host : null)}
                  />
                  Allow LampCode to contact {host}
                </label>
              </div>
            )}
          </>
        )}

        <fieldset className="mt-3">
          <legend className="text-ink-muted">{kind === "stdio" ? "Secret variables" : "Secret headers"}</legend>
          {secrets.map((s) => (
            <div key={s.key} className="mt-1 flex gap-2">
              <input
                aria-label="Secret name"
                value={s.name}
                onChange={(e) => setSecret(s.key, { name: e.target.value, stored: false })}
                placeholder={kind === "stdio" ? "GITHUB_TOKEN" : "Authorization"}
                autoComplete="off"
                spellCheck={false}
                className={`${field} mt-0! h-9 min-w-0 flex-1`}
              />
              <input
                aria-label={`Value of ${s.name || "the secret"}`}
                type="password"
                value={s.value}
                onChange={(e) => setSecret(s.key, { value: e.target.value })}
                placeholder={s.stored ? "Saved. Type to replace." : kind === "stdio" ? "" : "Bearer ..."}
                autoComplete="off"
                className={`${field} mt-0! h-9 min-w-0 flex-1`}
              />
              <button
                type="button"
                aria-label={`Remove ${s.name || "this secret"}`}
                onClick={() => setSecrets((x) => x.filter((r) => r.key !== s.key))}
                className="h-9 rounded-md px-2 text-ink-muted hover:bg-surface-3 hover:text-ink"
              >
                Remove
              </button>
            </div>
          ))}
          <button
            type="button"
            onClick={() => setSecrets((s) => [...s, { key: nextKey.current++, name: "", value: "", stored: false }])}
            className="mt-1 h-8 rounded-md border border-line-strong px-3"
          >
            Add a secret
          </button>
          <p className="mt-1 text-ink-faint">Stored in your OS keychain, or an encrypted file without one. Never in a settings file.</p>
        </fieldset>

        {error && (
          <p role="alert" className="mt-3 text-danger">
            {error}
          </p>
        )}
        <div className="mt-5 flex justify-end gap-2">
          <button type="button" onClick={onClose} className="h-8 rounded-md px-3 text-ink-muted hover:bg-surface-3">
            Cancel
          </button>
          <button
            type="submit"
            disabled={busy || !name.trim() || (host !== null && accepted !== host)}
            className="h-8 rounded-md bg-beam px-3 font-medium text-beam-ink disabled:opacity-50"
          >
            {server ? "Save server" : "Add server"}
          </button>
        </div>
      </form>
    </div>
  );
}
