import { describe, expect, it } from "vitest";
import { DEFAULT_SETTINGS } from "../../test/ipc";
import { RECAP } from "./fixture";
import { buildCardSvg, compactNumber, shouldAutoOpen, titleForHour, recapYearFor } from "./recap";

const d = (y: number, m: number, day: number) => new Date(y, m - 1, day, 12);

describe("recap window", () => {
  it("opens from December 20 and stays until the end of January", () => {
    expect(recapYearFor(d(2026, 12, 19))).toBeNull();
    expect(recapYearFor(d(2026, 12, 20))).toBe(2026);
    expect(recapYearFor(d(2026, 12, 31))).toBe(2026);
    expect(recapYearFor(d(2027, 1, 31))).toBe(2026);
    expect(recapYearFor(d(2027, 2, 1))).toBeNull();
    expect(recapYearFor(d(2026, 7, 4))).toBeNull();
  });

  it("auto-opens once per year, and never when turned off", () => {
    const on = { ...DEFAULT_SETTINGS, recapDisabled: false, recapShownYear: null };
    expect(shouldAutoOpen(on, d(2026, 12, 20))).toBe(2026);
    expect(shouldAutoOpen(on, d(2026, 12, 19))).toBeNull();
    expect(shouldAutoOpen({ ...on, recapShownYear: 2026 }, d(2026, 12, 21))).toBeNull();
    expect(shouldAutoOpen({ ...on, recapShownYear: 2025 }, d(2026, 12, 21))).toBe(2026);
    expect(shouldAutoOpen({ ...on, recapDisabled: true }, d(2026, 12, 20))).toBeNull();
  });
});

describe("share card", () => {
  it("names the hour", () => {
    expect(titleForHour(23)).toBe("Night owl");
    expect(titleForHour(2)).toBe("Night owl");
    expect(titleForHour(6)).toBe("Early bird");
    expect(titleForHour(14)).toBe("Afternoon builder");
    expect(titleForHour(null)).toBe("Builder");
  });

  it("formats big numbers compactly", () => {
    expect(compactNumber(999)).toBe("999");
    expect(compactNumber(1337)).toBe("1.3k");
    expect(compactNumber(12_400_000)).toBe("12.4M");
    expect(compactNumber(2_000_000_000)).toBe("2B");
  });

  it("is a 1080 x 1350 SVG with the year and headline numbers", () => {
    const svg = buildCardSvg(RECAP);
    expect(svg.startsWith("<svg")).toBe(true);
    expect(svg).toContain('width="1080"');
    expect(svg).toContain('height="1350"');
    expect(svg).toContain("2026");
    expect(svg).toContain("1.3k");
    expect(svg).toContain("Night owl");
  });

  it("never shows project names and escapes model ids", () => {
    const svg = buildCardSvg(RECAP);
    expect(svg).not.toContain("secret-client-project");
    expect(svg).toContain("llama-4 &lt;fast&gt; &amp; co");
    expect(svg).not.toContain("<fast>");
  });
});
