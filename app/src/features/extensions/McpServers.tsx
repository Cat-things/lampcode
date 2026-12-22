import { useCallback, useEffect, useState } from "react";
import {
  commands,
  type McpPolicy,
  type McpServerView_Serialize as McpServerView,
  type McpStatus,
  type McpToolView,
} from "../../ipc/bindings";
import { errorText } from "../../lib/format";
import { ServerForm } from "./ServerForm";

const POLICIES: { value: McpPolicy; label: string }[] = [
  { value: "mode", label: "Follow the chat's mode" },
  { value: "ask", label: "Always ask" },
  { value: "allow", label: "Allow" },
  { value: "off", label: "Off" },
];

function statusText(s: McpStatus, tools: number): string {
  switch (s.kind) {
    case "idle":
      return "Starts when a chat needs it";
    case "connecting":
      return "Starting...";
    case "connected":
      return `Connected, ${tools} ${tools === 1 ? "tool" : "tools"}`;
    case "failed":
      return "Not working";
  }
}

function ToolRow({ tool, onPolicy }: { tool: McpToolView; onPolicy: (p: McpPolicy) => void }) {
  return (
    <li className="flex flex-wrap items-start gap-x-3 gap-y-1 border-t border-line py-2">
      <div className="min-w-0 flex-1 basis-60">
        <p className="font-mono text-[13px] break-all">{tool.name}</p>
        {tool.description && <p className="line-clamp-2 text-ink-muted">{tool.description}</p>}
        {tool.destructive && <p className="text-danger">The server says this tool can destroy data.</p>}
        {tool.changed && (
          <p className="text-danger">The server changed this tool since you allowed it, so it asks again.</p>
        )}
      </div>
      <select
        aria-label={`Permission for ${tool.name}`}
        value={tool.policy}
        onChange={(e) => onPolicy(e.target.value as McpPolicy)}
        className="h-8 rounded-md border border-line-strong bg-surface-1 px-2"
      >
        {POLICIES.map((p) => (
          <option key={p.value} value={p.value}>
            {p.label}
          </option>
        ))}
      </select>
    </li>
  );
}

function ServerCard({
  server,
  busy,
  onEnabled,
  onConnect,
  onEdit,
  onDelete,
  onPolicy,
}: {
  server: McpServerView;
  busy: boolean;
  onEnabled: (on: boolean) => void;
  onConnect: () => void;
  onEdit: () => void;
  onDelete: () => void;
  onPolicy: (tool: string, p: McpPolicy) => void;
}) {
  const [confirm, setConfirm] = useState(false);
  const t = server.transport;
  const status: McpStatus = busy ? { kind: "connecting" } : server.status;
  const button = "h-8 rounded-md border border-line-strong px-3 disabled:opacity-50";
  return (
    <li className="rounded-xl border border-line bg-surface-1 p-4">
      <div className="flex flex-wrap items-center gap-3">
        <div className="min-w-0 flex-1 basis-60">
          <h3 className="font-medium">{server.name}</h3>
          <p className="truncate font-mono text-[12px] text-ink-faint">
            {t.kind === "http" ? t.url : [t.command, ...t.args].join(" ")}
          </p>
        </div>
        <label className="flex items-center gap-2">
          <input
            type="checkbox"
            aria-label={`Use ${server.name}`}
            checked={server.enabled}
            onChange={(e) => onEnabled(e.target.checked)}
          />
          On
        </label>
      </div>
      {server.enabled && (
        <p role="status" className={`mt-2 ${status.kind === "failed" ? "text-danger" : "text-ink-muted"}`}>
          {statusText(status, server.tools.length)}
        </p>
      )}
      {server.enabled && status.kind === "failed" && (
        <pre className="mt-1 max-h-40 overflow-auto rounded-md bg-surface-3 px-3 py-2 font-mono text-[12px] whitespace-pre-wrap select-text">
          {status.message}
        </pre>
      )}
      {server.remoteHost && (
        <p className="mt-1 text-ink-faint">
          Tool calls are sent to <span className="font-mono">{server.remoteHost}</span>.
        </p>
      )}
      {confirm ? (
        <div role="alertdialog" aria-label={`Delete ${server.name}`} className="mt-3 flex flex-wrap items-center gap-2">
          <span>Delete {server.name} and its saved secrets?</span>
          <button type="button" autoFocus onClick={onDelete} className="h-8 rounded-md border border-danger/60 px-3 text-danger">
            Delete server
          </button>
          <button type="button" onClick={() => setConfirm(false)} className="h-8 rounded-md px-3 text-ink-muted">
            Keep it
          </button>
        </div>
      ) : (
        <div className="mt-3 flex flex-wrap gap-2">
          <button type="button" disabled={!server.enabled || busy} onClick={onConnect} className={button}>
            {status.kind === "connected" || status.kind === "failed" ? "Restart" : "Connect"}
          </button>
          <button type="button" onClick={onEdit} className={button}>
            Edit
          </button>
          <button type="button" onClick={() => setConfirm(true)} className="h-8 rounded-md px-3 text-ink-muted hover:text-ink">
            Delete
          </button>
        </div>
      )}
      {server.tools.length > 0 && (
        <details className="mt-3" open={server.tools.some((x) => x.changed) || undefined}>
          <summary className="cursor-pointer text-ink-muted">Tools and permissions</summary>
          <ul className="mt-2">
            {server.tools.map((x) => (
              <ToolRow key={x.name} tool={x} onPolicy={(p) => onPolicy(x.name, p)} />
            ))}
          </ul>
        </details>
      )}
    </li>
  );
}

/** The user's MCP servers: add, test, turn off, and set what each tool may do without asking. */
export function McpServers() {
  const [servers, setServers] = useState<McpServerView[] | null>(null);
  const [form, setForm] = useState<{ server: McpServerView | null } | null>(null);
  const [connecting, setConnecting] = useState<string[]>([]);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    commands.mcpList().then(setServers, (e) => setError(errorText(e)));
  }, []);

  const put = useCallback((s: McpServerView) => {
    setServers((list) => {
      const l = list ?? [];
      return l.some((x) => x.id === s.id) ? l.map((x) => (x.id === s.id ? s : x)) : [...l, s];
    });
  }, []);

  const run = useCallback(async (job: () => Promise<void>) => {
    setError(null);
    try {
      await job();
    } catch (e) {
      setError(errorText(e));
    }
  }, []);

  const connect = useCallback(
    async (id: string) => {
      setConnecting((c) => [...c, id]);
      await run(async () => put(await commands.mcpConnect(id)));
      setConnecting((c) => c.filter((x) => x !== id));
    },
    [put, run],
  );

  return (
    <section aria-labelledby="mcp-title">
      <div className="flex flex-wrap items-center gap-3">
        <h2 id="mcp-title" className="flex-1 text-base font-semibold">
          MCP servers
        </h2>
        <button
          type="button"
          onClick={() => setForm({ server: null })}
          className="h-8 rounded-md bg-beam px-3 font-medium text-beam-ink"
        >
          Add server
        </button>
      </div>
      <p className="mt-1 max-w-prose text-ink-muted">
        MCP servers give the agent more tools in project chats. What they return is treated as untrusted data, and Plan mode
        never uses them.
      </p>
      {error && (
        <p role="alert" className="mt-2 text-danger">
          {error}
        </p>
      )}
      {servers?.length === 0 && (
        <p className="mt-4 rounded-xl border border-dashed border-line-strong p-4 text-ink-muted">
          No servers yet. Add one with the command or address from its documentation.
        </p>
      )}
      <ul className="mt-4 flex flex-col gap-3">
        {servers?.map((s) => (
          <ServerCard
            key={s.id}
            server={s}
            busy={connecting.includes(s.id)}
            onEnabled={(on) =>
              // Turning on a remote server whose host was never accepted goes through the form's warning.
              on && s.needsConsent
                ? setForm({ server: s })
                : void run(async () => setServers(await commands.mcpSetEnabled(s.id, on, null)))
            }
            onConnect={() => void connect(s.id)}
            onEdit={() => setForm({ server: s })}
            onDelete={() => void run(async () => setServers(await commands.mcpDelete(s.id)))}
            onPolicy={(tool, p) => void run(async () => put(await commands.mcpToolPolicy(s.id, tool, p)))}
          />
        ))}
      </ul>
      {form && (
        <ServerForm
          server={form.server}
          onClose={() => setForm(null)}
          onSaved={(s) => {
            setForm(null);
            put(s);
            if (s.enabled) void connect(s.id);
          }}
        />
      )}
    </section>
  );
}
