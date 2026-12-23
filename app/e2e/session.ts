// Drives the built app through WebDriver with a scripted model, on Linux. Used by the smoke test
// (e2e/smoke.ts) and the secret scan (scripts/scan-secrets.ts).
//
// Needs `tauri-driver` (cargo install tauri-driver --locked), WebKitWebDriver and a display
// (xvfb-run). Everything the app writes goes into a temporary folder.
import { spawn, type ChildProcess } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, openSync, readFileSync, writeFileSync } from "node:fs";
import { createServer, type IncomingMessage } from "node:http";
import type { AddressInfo } from "node:net";
import { homedir, tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { fileURLToPath } from "node:url";

const app = join(dirname(fileURLToPath(import.meta.url)), "..");
const ELEMENT = "element-6066-11e4-a52e-4f735466cecf";
const PORT = 4444;
// The encrypted key file is slow on purpose, and slower in a debug build.
const WAIT = 40_000;
const TEMPORARY = "zebra-crossing-at-noon";
const PASSPHRASE = "a passphrase for the test";

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

export function check(ok: unknown, what: string): asserts ok {
  if (!ok) throw new Error(`Failed: ${what}`);
  console.log(`ok: ${what}`);
}

/** Just enough of a WebDriver client. Elements are found by XPath and waited for. */
class Driver {
  private id = "";

  private async call(method: string, path: string, body?: unknown): Promise<any> {
    const res = await fetch(`http://127.0.0.1:${PORT}${path}`, {
      method,
      body: body === undefined ? undefined : JSON.stringify(body),
      signal: AbortSignal.timeout(60_000),
    });
    const { value } = (await res.json()) as { value: any };
    if (!res.ok) throw new Error(`${value?.error}: ${value?.message}`);
    return value;
  }

  async start(binary: string) {
    const caps = { alwaysMatch: { "tauri:options": { application: binary } } };
    this.id = (await this.call("POST", "/session", { capabilities: caps })).sessionId;
  }

  async stop() {
    if (this.id) await this.call("DELETE", `/session/${this.id}`).catch(() => {});
    this.id = "";
  }

  private on(path: string, method = "GET", body?: unknown) {
    return this.call(method, `/session/${this.id}${path}`, body);
  }

  async all(xpath: string): Promise<string[]> {
    const found = await this.on("/elements", "POST", { using: "xpath", value: xpath });
    return found.map((e: Record<string, string>) => e[ELEMENT]);
  }

  /** Wait until the last match can be used, and retry when React replaces it in between. */
  private async use<T>(xpath: string, act: (id: string) => Promise<T>): Promise<T> {
    const end = Date.now() + WAIT;
    let last: unknown = "not found";
    while (Date.now() < end) {
      try {
        const id = (await this.all(xpath)).at(-1);
        if (id) return await act(id);
      } catch (e) {
        last = e;
      }
      await sleep(150);
    }
    throw new Error(`${xpath}: ${last}\nThe page shows:\n${await this.text("//body").catch(() => "?")}`);
  }

  async gone(xpath: string) {
    const end = Date.now() + WAIT;
    while ((await this.all(xpath)).length) {
      if (Date.now() > end) throw new Error(`${xpath} is still there.\nThe page shows:\n${await this.text("//body")}`);
      await sleep(150);
    }
  }
  find = (xpath: string) => this.use(xpath, async (id) => id);
  text = (xpath: string): Promise<string> => this.use(xpath, (id) => this.on(`/element/${id}/text`));
  click = (xpath: string) => this.use(xpath, (id) => this.on(`/element/${id}/click`, "POST", {}));
  type = (xpath: string, text: string) => this.use(xpath, (id) => this.on(`/element/${id}/value`, "POST", { text }));
  screenshot = async (file: string) => writeFileSync(file, Buffer.from(await this.on("/screenshot"), "base64"));
}

const button = (name: string) => `//button[normalize-space()="${name}" or @aria-label="${name}"]`;

async function body(req: IncomingMessage): Promise<string> {
  const parts: Buffer[] = [];
  for await (const p of req) parts.push(p as Buffer);
  return Buffer.concat(parts).toString("utf8");
}

export type Session = {
  /** What the app wrote: HOME with its data folder, and its log. */
  dir: string;
  project: string;
  /** Bodies of the chat requests the model got. */
  requests: string[];
};

/**
 * Add a server with `key`, get the key echoed back in an error, let the agent edit a file after an
 * approval, and undo it.
 */
export async function runSession(key: string, screenshots?: string): Promise<Session> {
  const binary = process.env.LAMPCODE_BIN ?? join(app, "src-tauri/target/debug/lampcode");
  if (!existsSync(binary)) throw new Error(`${binary} is missing. Run: pnpm --filter lampcode tauri build --debug --no-bundle`);

  const dir = mkdtempSync(join(tmpdir(), "lampcode-e2e-"));
  const project = join(dir, "project");
  mkdirSync(project);
  writeFileSync(join(project, "greeting.txt"), "hello world\n");

  const requests: string[] = [];
  const model = createServer(async (req, res) => {
    if (req.headers.authorization !== `Bearer ${key}`) return void res.writeHead(401).end("{}");
    if (req.url?.endsWith("/models")) return void res.end(JSON.stringify({ object: "list", data: [{ id: "mock-model", object: "model" }] }));
    const text = await body(req);
    requests.push(text);
    if (requests.length === 1) {
      // Some providers repeat the key in their errors.
      res.writeHead(401, { "content-type": "application/json" });
      return void res.end(JSON.stringify({ error: { message: `Incorrect API key provided: ${key}` } }));
    }
    const edit = { path: "greeting.txt", old_string: "world", new_string: "lamp" };
    const delta =
      requests.length === 2
        ? { tool_calls: [{ index: 0, id: "call_1", type: "function", function: { name: "edit_file", arguments: JSON.stringify(edit) } }] }
        : { content: "The greeting is changed." };
    res.writeHead(200, { "content-type": "text/event-stream" });
    const chunk = (d: object, finish: string | null) => res.write(`data: ${JSON.stringify({ choices: [{ index: 0, delta: d, finish_reason: finish }] })}\n\n`);
    chunk(delta, null);
    chunk({}, "tool_calls" in delta ? "tool_calls" : "stop");
    res.end("data: [DONE]\n\n");
  });
  await new Promise<void>((done) => model.listen(0, "127.0.0.1", done));
  const address = `http://127.0.0.1:${(model.address() as AddressInfo).port}/v1`;

  const home = join(dir, "home");
  const env: NodeJS.ProcessEnv = {
    PATH: process.env.PATH,
    DISPLAY: process.env.DISPLAY,
    XAUTHORITY: process.env.XAUTHORITY,
    LANG: "C.UTF-8",
    // 2 for sharp screenshots.
    GDK_SCALE: process.env.GDK_SCALE,
    HOME: home,
    XDG_DATA_HOME: join(home, "data"),
    XDG_CONFIG_HOME: join(home, "config"),
    XDG_CACHE_HOME: join(home, "cache"),
    XDG_RUNTIME_DIR: join(dir, "run"),
    // No session bus, so no keychain: keys go into the encrypted file, which the scan can read.
    DBUS_SESSION_BUS_ADDRESS: "disabled:",
    RUST_LOG: "debug",
    WEBKIT_DISABLE_DMABUF_RENDERER: "1",
  };
  for (const d of [home, env.XDG_RUNTIME_DIR!]) mkdirSync(d, { mode: 0o700 });
  const log = openSync(join(dir, "app.log"), "a");
  const installed = join(process.env.CARGO_HOME ?? join(homedir(), ".cargo"), "bin/tauri-driver");
  const driver: ChildProcess = spawn(existsSync(installed) ? installed : "tauri-driver", ["--port", String(PORT)], { env, stdio: ["ignore", log, log] });
  const failed = new Promise<never>((_, no) => driver.once("error", no));
  const d = new Driver();
  const shot = async (name: string) => void (screenshots && (await d.screenshot(join(screenshots, `${name}.png`))));

  async function steps() {
    await sleep(1000);
    await d.start(binary);
    await d.click(button("No, don't check"));
    await d.click(button("Providers"));
    await d.type('//input[@aria-label="Passphrase"]', PASSPHRASE);
    await d.type('//input[@aria-label="Passphrase again"]', PASSPHRASE);
    await d.click(button("Set passphrase"));
    await d.gone('//*[@id="age-title"]');
    await d.click(button("Add a server"));
    await d.type('//input[@id="server-address"]', address);
    await d.type('//input[@id="server-token"]', key);
    await d.click(button("Add server"));
    await d.gone('//*[@id="add-server-title"]');
    console.log("ok: a server is added with a key, on a system without a keychain");
    await d.stop();
    await sleep(1000);

    // Opening a folder needs the system's dialog, which WebDriver can't reach.
    const db = new DatabaseSync(join(env.XDG_DATA_HOME!, "dev.lampstudios.lampcode/lampcode.db"));
    db.prepare("INSERT INTO projects (id, path, name, created_at, opened_at) VALUES ('p1', ?, 'project', 1, 1)").run(project);
    db.close();

    await d.start(binary);
    await d.click(button("Providers"));
    await d.type('//input[@aria-label="Passphrase"]', PASSPHRASE);
    await d.click(button("Unlock"));
    await d.gone('//*[@id="age-title"]');
    await d.click(button("Home"));
    await d.click(button("New chat in project"));
    await d.click('//button[@aria-haspopup="dialog"]');
    await d.type('//input[@aria-label="Search models"]', "mock-model");
    await d.click('//li[@role="option"][contains(., "mock-model")]');
    const box = '//*[@aria-label="Message"]//textarea';
    await d.type(box, "Is this working?");
    await d.click(button("Send"));
    const shown = await d.text('//*[contains(., "Incorrect API key") and not(*)]');
    check(!shown.includes(key) && shown.includes("REDACTED"), "a key in a provider's error is hidden");

    await d.type(box, "Change the greeting.");
    await d.click(button("Send"));
    await d.find('//section[@aria-label="Approval needed"]');
    await shot("approval");
    await d.click(button("Settings"));
    await d.gone('//section[@aria-label="Approval needed"]');
    await d.click(button("Home"));
    await d.click('//aside//button[contains(., "Is this working")]');
    await d.find('//section[@aria-label="Approval needed"]');
    console.log("ok: an approval waits while another page is open");
    check(readFileSync(join(project, "greeting.txt"), "utf8") === "hello world\n", "nothing changes before the approval");
    await d.click(button("Allow once"));
    await d.find('//*[contains(text(),"The greeting is changed.")]');
    check(readFileSync(join(project, "greeting.txt"), "utf8") === "hello lamp\n", "the approved edit is made");
    await shot("done");
    await d.type(box, "/undo");
    await d.click(button("Send"));
    await d.find('//*[contains(text(),"put back 1 file")]');
    check(readFileSync(join(project, "greeting.txt"), "utf8") === "hello world\n", "undo puts the file back");

    const stored = () => {
      const file = join(env.XDG_DATA_HOME!, "dev.lampstudios.lampcode/lampcode.db");
      return [file, `${file}-wal`].some((f) => existsSync(f) && readFileSync(f).includes(TEMPORARY));
    };
    await d.click(button("New chat in project"));
    await d.click(button("Temporary"));
    await d.type(box, TEMPORARY);
    await d.click(button("Send"));
    await d.find(button("Keep this chat"));
    await d.find('//*[contains(text(),"The greeting is changed.")]');
    check(stored(), "an open temporary chat is in the database");
    await d.click(button("New chat in project"));
    await d.gone(button("Keep this chat"));
    // Deleting takes a moment after the page has changed.
    for (let i = 0; i < 40 && stored(); i++) await sleep(150);
    check(!stored(), "nothing of a temporary chat is left in the database after leaving it");
  }

  try {
    await Promise.race([steps(), failed]);
  } catch (e) {
    if (screenshots) await d.screenshot(join(screenshots, "failure.png")).catch(() => {});
    console.error(`The app's log is ${join(dir, "app.log")}`);
    throw e;
  } finally {
    await d.stop();
    driver.kill();
    model.close();
    model.closeAllConnections();
  }
  return { dir, project, requests };
}
