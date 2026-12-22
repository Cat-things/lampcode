// Looks for an API key in plain text in everything LampCode ships and writes.
//
// Runs a real session with a random key (app/e2e/session.ts), then searches the built frontend, the
// app's data folder and its log for that key. Also checks the frontend for anything shaped like a
// key. Run from the repository root: xvfb-run -a node scripts/scan-secrets.ts
import { randomBytes } from "node:crypto";
import { readdirSync, readFileSync, rmSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { check, runSession } from "../app/e2e/session.ts";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const dist = join(root, "app/dist");

const files = (dir: string) =>
  readdirSync(dir, { recursive: true, withFileTypes: true })
    .filter((f) => f.isFile())
    .map((f) => join(f.parentPath, f.name));

const key = `sk-proj-${randomBytes(30).toString("hex")}`;
const secret = key.slice("sk-proj-".length);
// SQLite and logs keep text as it is; the other forms are how a key usually hides.
const forms = [
  ["plain", Buffer.from(secret)],
  ["UTF-16", Buffer.from(secret, "utf16le")],
  ["base64", Buffer.from(Buffer.from(key).toString("base64").slice(0, -4))],
  ["hex", Buffer.from(Buffer.from(key).toString("hex"))],
] as const;

const session = await runSession(key);
const written = files(session.dir);
check(written.some((f) => f.endsWith("keys.age")), "the key was saved in the encrypted file");
check(written.some((f) => f.endsWith("lampcode.db")) && readFileSync(join(session.dir, "app.log")).length > 0, "there is a database and a log to search");

const hits = [...written, ...files(dist)].flatMap((f) => {
  const data = readFileSync(f);
  return forms.filter(([, bytes]) => data.includes(bytes)).map(([form]) => `${f} (${form})`);
});
check(hits.length === 0, `no key in ${written.length} written files and the frontend${hits.length ? `: ${hits.join(", ")}` : ""}`);

const shaped = /\b(sk-(proj|ant)-[\w-]{24,}|gsk_\w{30,}|AIza[\w-]{35}|gh[pousr]_\w{36}|AKIA[0-9A-Z]{16})|-----BEGIN [A-Z ]*PRIVATE KEY-----\s*[A-Za-z0-9+/]{20}/;
const found = files(dist).filter((f) => shaped.test(readFileSync(f, "latin1")));
check(found.length === 0, `nothing shaped like a key in the frontend${found.length ? `: ${found.join(", ")}` : ""}`);
rmSync(session.dir, { recursive: true });
