// Deployment settings. Fill in `url` (and set `base` to "/" ) once a custom
// domain is configured; until then the site is served from GitHub Pages
// under the repository path.
export const site = {
  url: process.env.SITE_URL ?? "https://cat-things.github.io",
  base: process.env.SITE_BASE ?? "/lampcode",
  // Optional custom domain written to public/CNAME by the deploy workflow.
  customDomain: "",
  repo: "Cat-things/lampcode",
};
