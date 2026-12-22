#!/usr/bin/env node
// An MCP server (stdio) for tools exported from LampCode. Node.js only, no packages.
import { spawn, spawnSync } from "node:child_process";
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";

const TOOLS = join(dirname(fileURLToPath(import.meta.url)), "tools");
const WINDOWS = process.platform === "win32";
const MAX_OUTPUT = 256 * 1024;
const VERSIONS = ["2025-06-18", "2025-03-26", "2024-11-05"];
const RUNTIMES = {
  python: [WINDOWS ? "python" : "python3", "-B", "-X", "utf8"],
  node: [process.execPath],
  bash: ["bash", "--noprofile", "--norc"],
  powershell: [WINDOWS ? "powershell" : "pwsh", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"],
};
// Scripts get these and the variables their manifest names, nothing else.
const KEEP = ["PATH", "HOME", "LANG", "TZ", ...(WINDOWS ? ["SYSTEMROOT", "WINDIR", "PATHEXT", "TEMP", "TMP", "USERPROFILE"] : [])];

const tools = new Map();
for (const name of readdirSync(TOOLS)) {
  const file = join(TOOLS, name, "tool.json");
  if (existsSync(file)) tools.set(name, JSON.parse(readFileSync(file, "utf8")));
}

function environment(tool) {
  const wanted = [...KEEP, ...(tool.permissions?.env ?? [])];
  return Object.fromEntries(Object.entries(process.env).filter(([k]) => wanted.includes(k.toUpperCase()) || k.startsWith("LC_")));
}

// PowerShell reads and writes pipes in the code page of its console, so on Windows `cmd` switches
// that to UTF-8 first. Full paths, because `cmd` looks in the current folder before anywhere else.
function start(tool, script) {
  const [program, ...flags] = RUNTIMES[tool.runtime];
  const options = { env: environment(tool), windowsHide: true };
  const system = join(process.env.SystemRoot ?? "C:\\Windows", "System32");
  if (!WINDOWS || tool.runtime !== "powershell" || `${system}${script}`.includes("%")) return spawn(program, [...flags, script], options);
  const powershell = join(system, "WindowsPowerShell", "v1.0", "powershell.exe");
  const line = `""${join(system, "chcp.com")}" 65001 >nul & "${powershell}" ${flags.join(" ")} "${script}""`;
  return spawn(join(system, "cmd.exe"), ["/d", "/s", "/c", line], { ...options, windowsVerbatimArguments: true });
}

function call(name, args) {
  const tool = tools.get(name);
  const [program] = RUNTIMES[tool.runtime];
  return new Promise((resolve) => {
    const child = start(tool, join(TOOLS, name, tool.entry));
    let out = "";
    let err = "";
    let problem = null;
    const stop = (why) => {
      if (problem) return;
      problem = why;
      // With `cmd` in between, killing the child alone would leave the script running.
      if (WINDOWS && child.pid) {
        const taskkill = join(process.env.SystemRoot ?? "C:\\Windows", "System32", "taskkill.exe");
        const r = spawnSync(taskkill, ["/pid", String(child.pid), "/T", "/F"], { windowsHide: true, encoding: "utf8" });
        if (r.status !== 0) console.error(`${name} may still be running: ${r.error?.message ?? r.stderr}`);
      }
      child.kill("SIGKILL");
    };
    const timer = setTimeout(() => stop(`Stopped after ${tool.timeout_secs ?? 60} seconds.`), (tool.timeout_secs ?? 60) * 1000);
    child.stdout.setEncoding("utf8").on("data", (d) => {
      out += d;
      if (out.length > MAX_OUTPUT) stop("The tool printed too much and was stopped.");
    });
    child.stderr.setEncoding("utf8").on("data", (d) => (err = (err + d).slice(-16384)));
    child.stdin.on("error", () => {});
    child.on("error", (e) => (problem ??= `Could not start ${program}: ${e.message}`));
    child.on("close", (code) => {
      clearTimeout(timer);
      if (code !== 0) problem ??= `The tool failed (exit code ${code}).\n${err}`;
      const text = [out.trimEnd().slice(0, MAX_OUTPUT), problem].filter(Boolean).join("\n");
      resolve({ content: [{ type: "text", text: text || "(no output)" }], isError: problem !== null });
    });
    child.stdin.end(JSON.stringify(args ?? {}));
  });
}

const send = (message) => process.stdout.write(`${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`);

async function handle({ id, method, params }) {
  switch (method) {
    case "initialize":
      return {
        protocolVersion: VERSIONS.includes(params?.protocolVersion) ? params.protocolVersion : VERSIONS[0],
        capabilities: { tools: {} },
        serverInfo: { name: "lampcode-tools", version: "1.0.0" },
      };
    case "ping":
      return {};
    case "tools/list":
      return { tools: [...tools].map(([name, t]) => ({ name, description: t.description, inputSchema: t.input_schema })) };
    case "tools/call":
      if (!tools.has(params?.name)) throw { code: -32602, message: `There is no tool named ${params?.name}.` };
      return call(params.name, params.arguments);
    default:
      if (id === undefined) return undefined;
      throw { code: -32601, message: `${method} is not supported.` };
  }
}

createInterface({ input: process.stdin }).on("line", async (line) => {
  if (!line.trim()) return;
  let message;
  try {
    message = JSON.parse(line);
  } catch {
    return send({ id: null, error: { code: -32700, message: "Not valid JSON." } });
  }
  try {
    const result = await handle(message);
    if (message.id !== undefined) send({ id: message.id, result });
  } catch (e) {
    if (message.id !== undefined) send({ id: message.id, error: { code: e.code ?? -32603, message: e.message ?? String(e) } });
  }
});
