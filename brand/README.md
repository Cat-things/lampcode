# Brand assets

- `mark.svg`: the LampCode mark (a lamp shade lighting a `>_` prompt), for dark backgrounds. The website's `Logo.astro` draws the same paths with `currentColor` and `var(--beam)`, so it follows the theme.
- `icon.svg`: the app icon tile. `website/public/favicon.svg` is a copy.
- `og.html`: the source of `website/public/og.png` (1200x630).

Regenerating the raster files:

1. Render `icon.svg` to a 1024x1024 PNG (any SVG renderer, or a headless browser screenshot).
2. `pnpm --filter lampcode tauri icon path/to/icon-1024.png` writes every size into `app/src-tauri/icons/`.
3. Screenshot `og.html` at 1200x630 into `website/public/og.png`.

Colours: night `#0d1017`, ink `#e9edf4`, beam `#8fd3ff` (light theme: ink `#0d1017`, beam `#0a6fa3`).
