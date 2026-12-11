// Merges every app/src-tauri/resources/providers/*.json preset into the single
// app/src-tauri/resources/providers.json array (sorted by id, 2-space JSON,
// trailing newline) that the app UI and the website read.
//
// Run with plain Node (24+ strips the types): node scripts/build-providers.ts
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const dir = join(root, "app", "src-tauri", "resources", "providers");
const out = join(root, "app", "src-tauri", "resources", "providers.json");

type Preset = { id: string; [key: string]: unknown };

const presets: Preset[] = readdirSync(dir)
  .filter((f) => f.endsWith(".json"))
  .map((f) => {
    const preset = JSON.parse(readFileSync(join(dir, f), "utf8")) as Preset;
    if (f !== `${preset.id}.json`) {
      throw new Error(`${f}: file name must match id "${preset.id}"`);
    }
    return preset;
  })
  .sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));

const ids = new Set<string>();
for (const p of presets) {
  if (ids.has(p.id)) throw new Error(`duplicate provider id ${p.id}`);
  ids.add(p.id);
}

writeFileSync(out, `${JSON.stringify(presets, null, 2)}\n`);
console.log(`wrote ${presets.length} presets to ${out}`);
