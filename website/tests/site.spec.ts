import { test, expect, type Page } from "@playwright/test";

const PAGES = ["", "privacy", "security", "this-page-does-not-exist"];

/** Collects console errors and any request that leaves our own origin. */
function watch(page: Page) {
  const errors: string[] = [];
  const foreign: string[] = [];
  page.on("console", (m) => { if (m.type() === "error") errors.push(m.text()); });
  page.on("pageerror", (e) => errors.push(e.message));
  page.on("request", (r) => {
    const u = new URL(r.url());
    if (u.protocol === "data:" || u.protocol === "blob:") return;
    if (u.hostname !== "localhost") foreign.push(r.url());
  });
  return { errors, foreign };
}

async function scrollThrough(page: Page) {
  await page.evaluate(async () => {
    for (let y = 0; y < document.body.scrollHeight; y += 500) {
      window.scrollTo(0, y);
      await new Promise((r) => setTimeout(r, 40));
    }
  });
}

for (const path of PAGES) {
  test(`/${path} loads with no console errors and no third-party requests`, async ({ page }) => {
    const w = watch(page);
    await page.goto(path);
    await scrollThrough(page);
    await page.waitForLoadState("networkidle");
    // The 404 page logs the 404 response itself; nothing else may error.
    const errs = w.errors.filter((e) => !(path.startsWith("this-page") && /404/.test(e)));
    expect(errs).toEqual([]);
    expect(w.foreign).toEqual([]);
  });
}

test("every internal link resolves", async ({ page, request }) => {
  const seen = new Set<string>();
  for (const path of ["", "privacy", "security"]) {
    await page.goto(path);
    const hrefs = await page.$$eval("a[href]", (as) => as.map((a) => (a as HTMLAnchorElement).href));
    for (const h of hrefs) {
      const u = new URL(h);
      if (u.hostname !== "localhost") continue;
      u.hash = "";
      seen.add(u.href);
    }
  }
  for (const href of seen) {
    const res = await request.get(href);
    expect(res.status(), href).toBeLessThan(400);
  }
});

test("download buttons point at release assets or the releases page", async ({ page }) => {
  await page.goto("");
  const hrefs = await page.$$eval(".cta-row a, .dl-grid a, .hero-actions a", (as) => as.map((a) => (a as HTMLAnchorElement).href));
  expect(hrefs.length).toBeGreaterThan(0);
  for (const h of hrefs) {
    expect(h).toMatch(/^https:\/\/github\.com\/Cat-things\/lampcode(\/releases(\/download\/.+)?|#readme)?$|^https:\/\/aur\.archlinux\.org\//);
  }
});

test("permission mode tabs work by keyboard alone", async ({ page }) => {
  await page.goto("");
  const first = page.getByRole("tab", { name: "Ask" });
  await first.focus();
  await page.keyboard.press("ArrowRight");
  await expect(page.getByRole("tab", { name: "Accept edits" })).toHaveAttribute("aria-selected", "true");
  await expect(page.getByRole("tabpanel", { name: "Accept edits" })).toBeVisible();
  await page.keyboard.press("End");
  await expect(page.getByRole("tab", { name: "Yolo" })).toBeFocused();
  await expect(page.getByRole("tabpanel", { name: "Yolo" })).toBeVisible();
  await expect(page.getByRole("tabpanel", { name: "Ask" })).toBeHidden();
});

test("'what leaves your computer' switches work by keyboard alone", async ({ page }) => {
  await page.goto("");
  const search = page.getByRole("switch", { name: "Web search" });
  await search.focus();
  await page.keyboard.press("Enter");
  await expect(search).toHaveAttribute("aria-checked", "true");
  await expect(page.locator('[data-item="search"]')).toBeVisible();
  await page.keyboard.press("Space");
  await expect(search).toHaveAttribute("aria-checked", "false");
  await expect(page.locator('[data-item="search"]')).toBeHidden();

  const local = page.getByRole("radio", { name: "Model on this computer" });
  await page.getByRole("radio", { name: "Cloud provider" }).focus();
  await page.keyboard.press("ArrowRight");
  await expect(local).toHaveAttribute("aria-checked", "true");
  await expect(page.locator('[data-item="local"]')).toBeVisible();
  await expect(page.locator('[data-item="main"]')).toBeHidden();
});

test("provider filters narrow the wall", async ({ page }) => {
  await page.goto("");
  const all = await page.locator("[data-wall] .tile").count();
  await page.getByRole("button", { name: /^Local/ }).click();
  const local = await page.locator("[data-wall] .tile:visible").count();
  expect(local).toBeGreaterThan(0);
  expect(local).toBeLessThan(all);
});

test.describe("reduced motion", () => {
  test.use({ reducedMotion: "reduce" });

  test("shows static fallbacks", async ({ page }) => {
    await page.goto("");
    // Marquee is a static grid, not an animated track.
    const anim = await page.locator(".marquee .track").first().evaluate((el) => getComputedStyle(el).animationName);
    expect(anim).toBe("none");
    // Revealed content is visible without scrolling.
    const opacity = await page.locator("#features .section-head > *").first().evaluate((el) => getComputedStyle(el).opacity);
    expect(opacity).toBe("1");
    // The Tool Maker demo shows its final frame.
    await expect(page.locator("[data-demo]")).toHaveAttribute("data-step", "3");
    // Stats show final numbers immediately.
    const n = await page.locator("[data-count]").first();
    await expect(n).toHaveText(await n.getAttribute("data-count") as string);
  });
});

test("provider-ception easter egg plays after five logo clicks", async ({ page }) => {
  await page.goto("");
  const logo = page.getByRole("link", { name: "LampCode home" });
  for (let i = 0; i < 5; i++) await logo.click();
  await expect(page.getByRole("dialog", { name: "Provider-ception detected" })).toBeVisible();
  await expect(page.locator("[data-toast]")).toHaveText("🏆 Turtles all the way down");
});
