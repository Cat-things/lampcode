// Provider logos for the marquee, inlined at build time so the page makes no
// extra requests. Monochrome marks come from Lobe Icons (MIT, see
// THIRD_PARTY_NOTICES.md) and inherit the text color. ScoutCode's logo is the
// one the app bundles, used as-is with attribution. Providers without a mark
// get a monogram instead.
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const require = createRequire(import.meta.url);
const LOBE_DIR = join(dirname(require.resolve("@lobehub/icons-static-svg/package.json")), "icons");
const APP_LOGOS = fileURLToPath(new URL("../../../app/src/assets/providers/", import.meta.url));

// Provider id -> Lobe Icons file name, where the two differ. Only marks that
// belong to the provider itself (or its parent product) are mapped.
const ALIASES: Record<string, string> = {
  ark: "volcengine",
  dashscope: "bailian",
  qianfan: "baiducloud",
  kilo: "kilocode",
  nous: "nousresearch",
  siliconflow: "siliconcloud",
  vertex: "vertexai",
  "cloudflare-ai-gateway": "cloudflare",
  "ollama-cloud": "ollama",
  "zai-coding-plan": "zai",
  "opencode-zen": "opencode",
  "vercel-ai-gateway": "vercel",
};

const APP_BUNDLED = new Set(["scoutcode"]);

function clean(svg: string): string {
  return svg
    .replace(/<!--[\s\S]*?-->/g, "")
    .replace(/<title>[\s\S]*?<\/title>/g, "")
    .replace(/\s(width|height|style)="[^"]*"/g, "")
    .replace("<svg", '<svg aria-hidden="true" focusable="false"')
    .trim();
}

function read(path: string): string | null {
  try {
    return clean(readFileSync(path, "utf8"));
  } catch {
    return null;
  }
}

/** Inline SVG markup for a provider's mark, or null when there is none. */
export function providerLogo(id: string): string | null {
  if (APP_BUNDLED.has(id)) return read(join(APP_LOGOS, `${id}.svg`));
  return read(join(LOBE_DIR, `${ALIASES[id] ?? id}.svg`));
}

/** One or two letters for providers without a mark. */
export function monogram(name: string): string {
  const words = name.replace(/[^\p{L}\p{N} ]/gu, " ").split(/\s+/).filter(Boolean);
  if (words.length >= 2) return (words[0][0] + words[1][0]).toUpperCase();
  return (words[0] ?? "?").slice(0, 2).toUpperCase();
}
