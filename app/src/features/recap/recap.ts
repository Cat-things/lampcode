import type { Recap_Serialize as Recap, Settings_Serialize as Settings } from "../../ipc/bindings";

/** The recap for year Y is available from December 20 of Y until January 31 of Y+1. */
export function recapYearFor(now: Date): number | null {
  const m = now.getMonth();
  if (m === 11 && now.getDate() >= 20) return now.getFullYear();
  if (m === 0) return now.getFullYear() - 1;
  return null;
}

/** The year whose recap should open on its own now, if any. Once per year, never when off. */
export function shouldAutoOpen(settings: Settings, now: Date): number | null {
  if (settings.recapDisabled) return null;
  const year = recapYearFor(now);
  if (year === null || settings.recapShownYear === year) return null;
  return year;
}

export function titleForHour(hour: number | null): string {
  if (hour === null) return "Builder";
  if (hour >= 22 || hour < 5) return "Night owl";
  if (hour < 9) return "Early bird";
  if (hour < 12) return "Morning shipper";
  if (hour < 18) return "Afternoon builder";
  return "Evening hacker";
}

export function formatHour(hour: number): string {
  const h = hour % 12 === 0 ? 12 : hour % 12;
  return `${h} ${hour < 12 ? "AM" : "PM"}`;
}

/** Specta types Rust floats as `number | null`. */
export const totalTokens = (r: Recap) => (r.inputTokens ?? 0) + (r.outputTokens ?? 0);

export function compactNumber(n: number): string {
  const units: [number, string][] = [
    [1e9, "B"],
    [1e6, "M"],
    [1e3, "k"],
  ];
  for (const [size, unit] of units) {
    if (n >= size) return `${+(n / size).toFixed(1)}${unit}`;
  }
  return String(Math.round(n));
}

const escapeXml = (s: string) =>
  s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");

const truncate = (s: string, max: number) => (s.length > max ? `${s.slice(0, max - 1)}…` : s);

export const CARD_WIDTH = 1080;
export const CARD_HEIGHT = 1350;

const FONT = `ui-sans-serif, 'Segoe UI Variable Display', 'Segoe UI', 'Noto Sans', sans-serif`;

/**
 * The share card as a standalone SVG. It is posted publicly, so it never includes project
 * names, paths or message text: only counts and the top model id.
 */
export function buildCardSvg(r: Recap): string {
  const stats: [string, string][] = [
    [compactNumber(r.prompts), "prompts sent"],
    [compactNumber(totalTokens(r)), "tokens"],
    [compactNumber(r.filesChanged), "files changed"],
    [String(r.longestStreak), "day streak"],
  ];
  const model = r.topModels[0];
  const hourLine = r.favoriteHour === null ? "Prompts at every hour" : `Most prompts at ${formatHour(r.favoriteHour)}`;

  const tiles = stats
    .map(([value, label], i) => {
      const x = 80 + (i % 2) * 470;
      const y = 700 + Math.floor(i / 2) * 230;
      return `<g transform="translate(${x} ${y})">
  <rect width="450" height="200" rx="28" fill="#1a1f2c" stroke="rgba(233,237,244,0.08)" stroke-width="2"/>
  <text x="40" y="112" font-size="92" font-weight="700" fill="#e9edf4" letter-spacing="-2">${escapeXml(value)}</text>
  <text x="40" y="160" font-size="30" fill="#a0a9b8">${escapeXml(label)}</text>
</g>`;
    })
    .join("\n");

  const modelBlock = model
    ? `<text x="80" y="1210" font-size="28" fill="#8a94a6" letter-spacing="3">MOST USED MODEL</text>
<text x="80" y="1258" font-size="40" font-weight="600" fill="#e9edf4">${escapeXml(truncate(model.modelId, 40))}</text>`
    : "";

  return `<svg xmlns="http://www.w3.org/2000/svg" width="${CARD_WIDTH}" height="${CARD_HEIGHT}" viewBox="0 0 ${CARD_WIDTH} ${CARD_HEIGHT}" font-family="${FONT}">
<defs>
  <linearGradient id="cone" x1="0" y1="0" x2="0" y2="1">
    <stop offset="0" stop-color="#8fd3ff" stop-opacity="0.30"/>
    <stop offset="1" stop-color="#8fd3ff" stop-opacity="0"/>
  </linearGradient>
  <radialGradient id="glow" cx="0.5" cy="0" r="0.75">
    <stop offset="0" stop-color="#8fd3ff" stop-opacity="0.14"/>
    <stop offset="1" stop-color="#8fd3ff" stop-opacity="0"/>
  </radialGradient>
</defs>
<rect width="${CARD_WIDTH}" height="${CARD_HEIGHT}" fill="#0d1017"/>
<rect width="${CARD_WIDTH}" height="${CARD_HEIGHT}" fill="url(#glow)"/>
<path d="M502 123 H578 L1000 1080 H80 Z" fill="url(#cone)"/>
<g transform="translate(468 40) scale(4.5)">
  <path d="M11.6 4h8.8a1.6 1.6 0 0 1 1.5 1l4.4 9.6a1 1 0 0 1-.9 1.4H6.6a1 1 0 0 1-.9-1.4L10.1 5a1.6 1.6 0 0 1 1.5-1Z" fill="#e9edf4"/>
  <rect x="7.5" y="16.6" width="17" height="1.8" rx=".9" fill="#8fd3ff"/>
</g>
<text x="540" y="290" text-anchor="middle" font-size="30" fill="#8fd3ff" letter-spacing="8">MY YEAR IN LAMPCODE</text>
<text x="540" y="470" text-anchor="middle" font-size="200" font-weight="700" fill="#e9edf4" letter-spacing="-6">${r.year}</text>
<text x="540" y="570" text-anchor="middle" font-size="64" font-weight="600" fill="#8fd3ff">${escapeXml(titleForHour(r.favoriteHour))}</text>
<text x="540" y="625" text-anchor="middle" font-size="30" fill="#a0a9b8">${escapeXml(hourLine)}</text>
${tiles}
${modelBlock}
<text x="1000" y="1210" text-anchor="end" font-size="26" fill="#8a94a6">Made on my computer. Nothing left it.</text>
</svg>`;
}

/** Rasterise the card to a PNG blob (2D canvas, no dependencies). */
export async function cardToPng(svg: string): Promise<Blob> {
  const url = URL.createObjectURL(new Blob([svg], { type: "image/svg+xml" }));
  try {
    const img = new Image();
    img.decoding = "async";
    await new Promise<void>((resolve, reject) => {
      img.onload = () => resolve();
      img.onerror = () => reject(new Error("The card could not be drawn."));
      img.src = url;
    });
    const canvas = document.createElement("canvas");
    canvas.width = CARD_WIDTH;
    canvas.height = CARD_HEIGHT;
    const ctx = canvas.getContext("2d");
    if (!ctx) throw new Error("The card could not be drawn.");
    ctx.drawImage(img, 0, 0, CARD_WIDTH, CARD_HEIGHT);
    return await new Promise<Blob>((resolve, reject) =>
      canvas.toBlob((b) => (b ? resolve(b) : reject(new Error("The card could not be drawn."))), "image/png"),
    );
  } finally {
    URL.revokeObjectURL(url);
  }
}

export async function blobBytes(blob: Blob): Promise<number[]> {
  return Array.from(new Uint8Array(await blob.arrayBuffer()));
}

/** Opening the recap from elsewhere (Settings, the command palette). */
export const OPEN_RECAP_EVENT = "lampcode:open-recap";
export const openRecap = () => window.dispatchEvent(new Event(OPEN_RECAP_EVENT));
