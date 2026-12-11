// Runs the Astro CLI with its usage telemetry forced off, on every OS.
// Usage: node scripts/astro.mjs <astro args...>
import { spawnSync } from "node:child_process";
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);
const cli = require.resolve("astro/package.json").replace(/package.json$/, "bin/astro.mjs");
const result = spawnSync(process.execPath, [cli, ...process.argv.slice(2)], {
  stdio: "inherit",
  env: { ...process.env, ASTRO_TELEMETRY_DISABLED: "1" },
});
process.exit(result.status ?? 1);
