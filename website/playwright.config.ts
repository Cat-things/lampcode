import { defineConfig, devices } from "@playwright/test";

// Tests run against the production build served by `astro preview`.
// LAMPCODE_SITE_OFFLINE keeps the build from calling the GitHub API in CI runs
// that test the "no release yet" path; set it to 0 to test real download links.
export default defineConfig({
  testDir: "tests",
  workers: 2,
  fullyParallel: true,
  reporter: [["list"]],
  use: { baseURL: "http://localhost:4322/lampcode/", trace: "off" },
  projects: [
    {
      name: "chromium",
      use: {
        ...devices["Desktop Chrome"],
        // Reuse an already-installed Chromium when one is given (local runs);
        // CI installs the matching browser with `playwright install`.
        launchOptions: process.env.PW_CHROMIUM ? { executablePath: process.env.PW_CHROMIUM } : {},
      },
    },
  ],
  webServer: {
    command: "pnpm build && node scripts/astro.mjs preview --port 4322 --ignore-lock",
    url: "http://localhost:4322/lampcode/",
    reuseExistingServer: !process.env.CI,
    timeout: 180_000,
  },
});
