import { FitAddon } from "@xterm/addon-fit";
import { Terminal as XTerm } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import { useEffect, useRef, useState } from "react";
import { commands, type ShellInfo } from "../../ipc/bindings";
import { errorText } from "../../lib/format";
import { usePoll } from "./usePoll";

function css(name: string, fallback: string): string {
  const v = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  return v || fallback;
}

function statusText(s: ShellInfo): string {
  if (s.running) return "running";
  if (s.killed) return "stopped";
  return `exit ${s.exitCode ?? "?"}`;
}

/** Terminal tab: the agent's own commands in this chat, watched live (read-only). */
export function Terminal({ sessionId, tick }: { sessionId: string; tick: number }) {
  const [shells, setShells] = useState<ShellInfo[]>([]);
  const [picked, setPicked] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const host = useRef<HTMLDivElement>(null);
  const term = useRef<XTerm | null>(null);
  const offset = useRef(0);

  usePoll(
    async (alive) => {
      const list = await commands.shellsList(sessionId);
      if (!alive()) return;
      setShells(list);
      setPicked((p) => (p && list.some((s) => s.id === p) ? p : (list.at(-1)?.id ?? null)));
    },
    1000,
    [sessionId, tick],
  );

  // One xterm for the tab; cleared when another command is picked.
  useEffect(() => {
    if (!host.current) return;
    const t = new XTerm({
      convertEol: true,
      disableStdin: true,
      cursorBlink: false,
      scrollback: 5000,
      fontSize: 12.5,
      fontFamily: css("--font-mono", "ui-monospace, 'Cascadia Code', monospace"),
      theme: {
        background: css("--surface-1", "#131722"),
        foreground: css("--ink", "#e9edf4"),
        cursor: css("--surface-1", "#131722"),
        selectionBackground: "rgba(143, 211, 255, 0.3)",
      },
    });
    const fit = new FitAddon();
    t.loadAddon(fit);
    t.open(host.current);
    term.current = t;
    const refit = () => {
      try {
        fit.fit();
      } catch {
        // Not laid out yet.
      }
    };
    const resize = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(refit);
    resize?.observe(host.current);
    return () => {
      resize?.disconnect();
      t.dispose();
      term.current = null;
    };
  }, []);

  useEffect(() => {
    term.current?.reset();
    offset.current = 0;
  }, [picked]);

  const current = shells.find((s) => s.id === picked);
  usePoll(
    async (alive) => {
      if (!picked) return;
      try {
        const chunk = await commands.shellRead(sessionId, picked, offset.current);
        if (!alive()) return;
        if (chunk.gap && offset.current > 0) term.current?.write("\r\n[older output was dropped]\r\n");
        if (chunk.text) term.current?.write(chunk.text);
        offset.current = chunk.next;
        setError(null);
      } catch (e) {
        if (alive()) setError(errorText(e));
      }
    },
    current?.running ? 300 : 0,
    [sessionId, picked, current?.running],
  );

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex shrink-0 items-center gap-2 border-b border-line px-3 py-2">
        {shells.length === 0 ? (
          <p className="text-sm text-ink-faint">Commands the agent runs in this chat show up here, live.</p>
        ) : (
          <>
            <label htmlFor="term-pick" className="sr-only">
              Command
            </label>
            <select
              id="term-pick"
              value={picked ?? ""}
              onChange={(e) => setPicked(e.target.value)}
              className="h-8 min-w-0 flex-1 truncate rounded-md border border-line-strong bg-surface-2 px-2 font-mono text-[12.5px]"
            >
              {shells.map((s) => (
                <option key={s.id} value={s.id}>
                  {s.id} · {statusText(s)} · {s.command}
                </option>
              ))}
            </select>
            {current?.running && (
              <button
                type="button"
                onClick={() => void commands.shellStop(sessionId, current.id).catch((e) => setError(errorText(e)))}
                className="h-8 shrink-0 rounded-md border border-danger/60 px-3 text-sm text-danger"
              >
                Stop
              </button>
            )}
          </>
        )}
      </div>
      {error && (
        <p role="alert" className="px-3 py-1 text-sm text-danger">
          {error}
        </p>
      )}
      <div ref={host} aria-label="Command output" className="min-h-0 flex-1 bg-surface-1 px-2 py-1" />
    </div>
  );
}
