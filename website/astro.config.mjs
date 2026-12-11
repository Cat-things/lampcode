import { defineConfig } from "astro/config";
import sitemap from "@astrojs/sitemap";
import { site } from "./site.config.mjs";

// Static output only. No adapters, no server, no client-side data fetching.
export default defineConfig({
  site: site.url,
  base: site.base,
  output: "static",
  trailingSlash: "ignore",
  integrations: [sitemap()],
  build: { inlineStylesheets: "always" },
  devToolbar: { enabled: false },
});
