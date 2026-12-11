# Originality check (spec 8.1)

## How the site was made

The spec points at `reference/scoutcode-home.html` as a structural reference. That file was never added to this repository: `reference/` is gitignored and the folder does not exist on the build machine (checked 2026-12-10). The site was therefore written without opening the reference at any point. Its section list comes only from the spec's own description of what a good landing page covers (8.1, "What the reference does well") and from LampCode's angle (8.2).

All copy, markup, CSS, SVG drawings (logo, icons, the beam diagram) and class names were written from scratch for LampCode. The design system is pinned in `website/DESIGN.md` ("the beam" concept: ink-blue night, cool lamplight accent).

## Checks run

- **Palette:** a grep of `src/` and `public/` for `#f5a524`, nearby amber/orange hexes and the words "amber"/"orange" returns nothing. The only accent is `--beam` (`#8FD3FF` dark, `#0A6FA3` light).
- **Fonts:** Mona Sans and Monaspace Neon (SIL OFL), self-hosted and unmodified, licenses in `public/fonts/`.
- **Logo:** an original lamp-and-cone mark drawn for this site (`src/components/Logo.astro`). No vendor logos are bundled; providers appear as text only, with a trademark disclaimer in the footer.
- **Screenshots:** captured from LampCode's own UI (`app/preview/`), not mockups.

## Section by section

The "closest ScoutCode section" column uses the spec's description of the reference, since the reference itself was not available.

| Our section | Our title | Kind of section the spec describes | Notes |
|---|---|---|---|
| Hero | "Free models. No account. Nobody listening." | hero with hook, download button, version/OS line, screenshot | Own hook; meta line is separate chips; lit by the beam cone |
| Provider marquee | (no title) | vendor marquee | Two rows of plain provider names from `providers.json` |
| What leaves your computer | "What leaves your computer" | none (our signature section, spec 8.2) | Original interactive SVG plus a live text ledger |
| Feature bento | "An agent that does the work and asks first" | grid of feature cards | Mini UI previews instead of icons; Tool Maker demo |
| Permission modes | "You decide how much it can do alone" | permission-mode tabs | Table of allowed actions per mode from spec 3.3 |
| Context bar | "Long chats don't fall off a cliff" | context compaction bar | Range-driven bar with a live status line |
| Stats | (no title) | stats row (size, startup, RAM) | Uses only provable counts from `providers.json`, no performance claims |
| Provider wall | "81 providers, one switch away" | none (spec 8.2) | Filterable, generated at build time |
| Comparison | "How it's different" | none (spec 8.2) | Categories only, no named competitors |
| FAQ | "Questions people actually ask" | honest FAQ | Answers checked against what the app does today |
| Install | "Turn it on" | install section with one-liner | Checksum-verifying `install.sh` with a read-first link |
| Footer | (no title) | footer columns plus trademark disclaimer | Own column names: Product, Project, Trust |

Features that are specified but not built yet (Tool Maker, chains, checkpoints, permission modes, compaction) carry an "In development" chip, so the site doesn't claim more than the app does.

## Still to do

If the reference file is ever added locally, re-run this check against it: compare section titles, taglines and layout proportions, and record the result here.
