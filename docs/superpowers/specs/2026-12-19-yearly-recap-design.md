# Yearly recap

## Intent

A once-a-year look back at how someone used LampCode, made to be screenshotted and posted.
It is optional, built only from the local database, shown only locally, and needs no account.

## Goals

- Opens on its own the first time the app starts on or after December 20 (local time), once per year.
- A short run of slides, ending on a share card the user can save as a PNG or copy to the clipboard.
- A Settings switch turns it off (no auto-open, no menu entry) and back on.

## Non-goals

- No upload, sync, account or server of any kind. Nothing new is tracked: the recap only reads
  tables the app already writes (`sessions`, `messages`, `spend`, `projects`, `checkpoints`,
  `checkpoint_files`).
- No cloud accounts. Those arrive with the cloud feature, later.

## Anti-goals

- A share card that leaks private work. The card never shows project names, paths, file names or
  message text. Project names may appear on the in-app slides only.
- A recap that nags. It auto-opens once per year and closes with Escape or a click outside.

## Approaches

1. **Backend aggregate + React slides + PNG via canvas** (chosen). One Rust command runs a
   handful of SQL aggregates for a year and returns a typed struct. The UI renders slides and a
   fixed-size share card as an SVG, rasterised on a canvas to PNG. Saving goes through a backend
   command that opens the save dialog (the app has no fs plugin). No new dependencies.
2. **Compute in the webview from `session_messages`.** Loads every message of the year into the
   webview. Slow on large histories and duplicates storage logic. Rejected.
3. **Screenshot library (html-to-image or similar).** Adds a dependency that needs the
   dependency audit and is brittle with fonts in WebView2. Rejected.

## Design

- **Window.** The recap for year Y is available from December 20 of Y until January 31 of Y+1.
  It auto-opens once per year (`recapShownYear`) when `recapEnabled` is on and the year has at
  least one chat. Settings has the switch and an "Open your Y recap" button during the window.
- **Stats** (`recap_get(year)`, local time): chats started, prompts sent, active days, longest
  daily streak, busiest day, favourite hour, tokens in and out, money spent and turns that cost
  nothing, top models (up to 3), providers used, top project, files the agent changed, commands
  run, undos.
- **Slides:** intro, volume, models, rhythm (hour, streak, busiest day), agent work, share card.
  Arrow keys or buttons move between them.
- **Share card:** 1080 x 1350 (4:5), dark, LampCode mark, year, five headline numbers, top model
  and a title derived from the favourite hour (night owl, early bird and so on).

## Left to the builder

Copy, exact layout and colours within the existing theme tokens.
