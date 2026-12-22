// Collects the license texts of every library that ends up in a release, for
// `resources/THIRD_PARTY_LICENSES.txt` in the packages.
//
//   node scripts/build-licenses.mjs <target triple> <output file>
import { execFileSync } from "node:child_process";
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const [target, output] = process.argv.slice(2);
if (!target || !output) throw new Error("usage: build-licenses.mjs <target triple> <output file>");
const root = dirname(dirname(fileURLToPath(import.meta.url)));
const run = (cmd, args, shell = false) =>
  JSON.parse(execFileSync(cmd, args, { cwd: join(root, "app"), encoding: "utf8", maxBuffer: 1 << 28, shell }));

const libraries = [];

const cargo = run("cargo", [
  "metadata", "--format-version", "1", "--locked",
  "--manifest-path", "src-tauri/Cargo.toml", "--filter-platform", target,
]);
// Only what is linked in: build scripts and tests of a library don't ship.
const nodes = new Map(cargo.resolve.nodes.map((n) => [n.id, n]));
const linked = new Set();
const queue = [cargo.resolve.root];
while (queue.length) {
  const id = queue.pop();
  if (linked.has(id)) continue;
  linked.add(id);
  for (const d of nodes.get(id).deps) if (d.dep_kinds.some((k) => k.kind === null)) queue.push(d.pkg);
}
for (const p of cargo.packages) {
  if (linked.has(p.id) && p.id !== cargo.resolve.root)
    libraries.push({ name: `${p.name} ${p.version}`, license: p.license, url: p.repository, dir: dirname(p.manifest_path) });
}

// pnpm is a .cmd file on Windows, which only starts through a shell.
const npm = run("pnpm", ["licenses", "list", "--prod", "--json"], process.platform === "win32");
for (const p of Object.values(npm).flat())
  p.paths.forEach((dir, i) => libraries.push({ name: `${p.name} ${p.versions[i]}`, license: p.license, url: p.homepage, dir }));

const texts = new Map();
const without = [];
for (const lib of libraries.sort((a, b) => (a.name < b.name ? -1 : 1))) {
  const files = readdirSync(lib.dir, { withFileTypes: true })
    .filter((f) => f.isFile() && /^(licen[sc]e|copying|copyright|notice|unlicense)/i.test(f.name));
  const label = `${lib.name} (${lib.license ?? "see text"})`;
  if (!files.length) without.push(`${label} ${lib.url ?? ""}`.trim());
  for (const f of files) {
    const text = readFileSync(join(lib.dir, f.name), "utf8").replaceAll("\r\n", "\n").trim();
    texts.set(text, [...(texts.get(text) ?? []), label]);
  }
}

const line = "=".repeat(78);
const parts = [`LampCode includes these ${libraries.length} libraries. Their licenses follow.`];
for (const [text, names] of texts) parts.push(`${line}\n${[...new Set(names)].join("\n")}\n${line}\n\n${text}`);
if (without.length)
  parts.push(`${line}\nThese packages name their license but don't include its text\n${line}\n\n${without.join("\n")}`);
writeFileSync(output, `${parts.join("\n\n")}\n`);
console.log(`${libraries.length} libraries, ${texts.size} texts, ${without.length} without a text`);
