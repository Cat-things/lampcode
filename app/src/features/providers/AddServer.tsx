import { useEffect, useRef, useState } from "react";
import { commands, type Protocol } from "../../ipc/bindings";
import { errorText } from "../../lib/format";

type ServerProtocol = Extract<Protocol, "openai_chat" | "ollama">;

const PRIVATE_V4 = /^(10\.|127\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.|100\.(6[4-9]|[7-9]\d|1[01]\d|12[0-7])\.)/;

/** Host part of what the user typed, lowercase, without scheme, credentials, port or path. */
function hostOf(address: string): { scheme: string | null; host: string } {
  const a = address.trim();
  const m = a.match(/^([a-z][a-z0-9+.-]*):\/\//i);
  const rest = (m ? a.slice(m[0].length) : a).split(/[/?#]/)[0].replace(/^.*@/, "");
  const host = rest.startsWith("[") ? rest.slice(1, rest.indexOf("]") === -1 ? undefined : rest.indexOf("]")) : rest.replace(/:\d+$/, "");
  return { scheme: m ? m[1].toLowerCase() : null, host: host.toLowerCase() };
}

function isThisMachine(host: string) {
  return host === "localhost" || host === "::1" || /^127\./.test(host);
}

/**
 * Will this address go over plain http to another machine? Mirrors the backend: with no scheme
 * typed, private network IPs get http and everything else https.
 */
export function isPlainHttpRemote(address: string): boolean {
  const { scheme, host } = hostOf(address);
  if (!host || isThisMachine(host)) return false;
  if (scheme === "http") return true;
  if (scheme !== null) return false;
  return PRIVATE_V4.test(host) || /^f[cd][0-9a-f]{2}:/.test(host);
}

/**
 * Add a self-hosted server by host or URL. Typing the address is the consent: LampCode may then
 * send requests to exactly that host. The token goes to the OS keychain, never to a settings file.
 */
export function AddServer({ onAdded, onClose }: { onAdded: (providerId: string) => void; onClose: () => void }) {
  const [address, setAddress] = useState("");
  const [protocol, setProtocol] = useState<ServerProtocol>("openai_chat");
  const [token, setToken] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const input = useRef<HTMLInputElement>(null);

  useEffect(() => {
    input.current?.focus();
  }, []);

  async function save(e: React.FormEvent) {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      const added = await commands.serverAdd({ address: address.trim(), protocol, token: token.trim() || null });
      setToken("");
      onAdded(added.id);
      onClose();
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="fixed inset-0 z-40 flex items-center justify-center bg-black/50 p-4" onMouseDown={onClose}>
      <form
        role="dialog"
        aria-modal="true"
        aria-labelledby="add-server-title"
        onSubmit={save}
        onMouseDown={(e) => e.stopPropagation()}
        onKeyDown={(e) => e.key === "Escape" && onClose()}
        className="w-full max-w-md rounded-xl border border-line-strong bg-surface-2 p-5 shadow-2xl"
      >
        <h2 id="add-server-title" className="text-base font-semibold">
          Add a server
        </h2>
        <p className="mt-1 text-ink-muted">
          For a model server on your network or one you host yourself. Adding it allows LampCode to send your prompts to that
          host, and to no other.
        </p>
        <label className="mt-4 block text-ink-muted" htmlFor="server-address">
          Server address
        </label>
        <input
          id="server-address"
          ref={input}
          value={address}
          onChange={(e) => setAddress(e.target.value)}
          placeholder="192.168.1.20:8080 or https://llm.example.com"
          autoComplete="off"
          spellCheck={false}
          className="mt-1 h-9 w-full rounded-md border border-line-strong bg-night px-3 font-mono text-ink"
        />
        {isPlainHttpRemote(address) && (
          <p role="alert" className="mt-2 rounded-md border border-danger/60 bg-danger/10 p-2 text-ink">
            Plain http: your prompts and token cross the network unencrypted. Only use this on a network you trust.
          </p>
        )}
        <label className="mt-3 block text-ink-muted" htmlFor="server-protocol">
          Protocol
        </label>
        <select
          id="server-protocol"
          value={protocol}
          onChange={(e) => setProtocol(e.target.value as ServerProtocol)}
          className="mt-1 h-9 w-full rounded-md border border-line-strong bg-surface-1 px-2"
        >
          <option value="openai_chat">OpenAI-compatible</option>
          <option value="ollama">Ollama</option>
        </select>
        <label className="mt-3 block text-ink-muted" htmlFor="server-token">
          Bearer token (optional)
        </label>
        <input
          id="server-token"
          type="password"
          autoComplete="off"
          spellCheck={false}
          value={token}
          onChange={(e) => setToken(e.target.value)}
          className="mt-1 h-9 w-full rounded-md border border-line-strong bg-night px-3 font-mono text-ink"
        />
        <p className="mt-1 text-ink-faint">Stored in your OS keychain, or an encrypted file without one. Never in a settings file.</p>
        {error && (
          <p role="alert" className="mt-2 text-danger">
            {error}
          </p>
        )}
        <div className="mt-5 flex justify-end gap-2">
          <button type="button" onClick={onClose} className="h-8 rounded-md px-3 text-ink-muted hover:bg-surface-3">
            Cancel
          </button>
          <button
            type="submit"
            disabled={busy || address.trim() === ""}
            className="h-8 rounded-md bg-beam px-3 font-medium text-beam-ink disabled:opacity-50"
          >
            Add server
          </button>
        </div>
      </form>
    </div>
  );
}
