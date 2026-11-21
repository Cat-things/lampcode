# ScoutCode provider

LampCode ships a ScoutCode preset. This page describes how it works, what LampCode deliberately does not do, and
two questions for ScoutCode's maintainers.

ScoutCode is an independent project by Gentra (MIT licensed). LampCode is not affiliated with it. The logo is
used under that license, see `THIRD_PARTY_NOTICES.md`.

## How the integration works

- **Preset.** `app/src-tauri/resources/providers/scoutcode.json`, protocol `openai_chat`, base URL
  `https://scoutcode.dev/v1`. It uses the generic OpenAI-compatible adapter: `GET /v1/models` and
  `POST /v1/chat/completions` with streaming.
- **Key.** You create your own API key at https://scoutcode.dev/account and paste it into LampCode. It is stored in
  the OS keychain (or LampCode's encrypted fallback) and sent as `Authorization: Bearer <key>`. LampCode can also
  read it from `SCOUTCODE_API_KEY`, the variable ScoutCode's own README documents.
- **Quota headers.** ScoutCode's free models answer with `x-scoutcode-free-tier`, `x-scoutcode-free-left-today`,
  `x-scoutcode-free-limit-today`, `x-scoutcode-free-left-minute`, `x-scoutcode-free-limit-minute` and
  `x-scoutcode-free-resets`. LampCode reads them (rate-limit style `scoutcode`) to fill the headroom bar in the
  model picker, showing whichever window (day or minute) has the smaller share left. A 429 `retry-after` feeds the
  normal cooldown.
- **No polling.** LampCode does not poll `GET /v1/free`. Headers on normal responses are enough, and a poll would
  add traffic to ScoutCode for no gain.
- **Warning.** The preset quotes https://scoutcode.dev/terms: "Some free models may log prompts or use them to
  improve their models" and "ScoutCode may send any request to a different model or provider than the one you
  selected". It is shown before you add a key.

## What LampCode never does

- Never reads `~/.scoutcode/` or any other ScoutCode config, session or key file. A test
  (`no_code_references_scoutcode_config`) fails `cargo test` if the code references that directory.
- Never uses ScoutCode's OAuth client id. That client belongs to ScoutCode's own app.
- Never sends `x-scoutcode-desktop-guest` or any header that claims to be ScoutCode's desktop app, and never sets
  a ScoutCode desktop user agent. A mock-server test asserts this on chat and model-list requests.
- Never bypasses limits: no key pooling, no retry loops past `retry-after`, no rotating identities.

## For Gentra: two questions

Hello Gentra, thanks for ScoutCode and for the MIT license.

1. **Third-party clients and guest mode.** Your terms allow guest use with lower limits but do not mention
   third-party clients. May a third-party client use guest mode? If so, how should it identify itself (for example a
   documented `x-scoutcode-client: <name>` header and its own tier) so it does not pretend to be the desktop app?
   Until you say otherwise LampCode is key-only.
2. **Optional local API (feature request).** A `scout serve` subcommand next to `mcp` that binds 127.0.0.1 with a
   random port and bearer token and exposes OpenAI-compatible `GET /v1/models` and `POST /v1/chat/completions`,
   forwarding with ScoutCode's own saved auth. Auth would stay inside ScoutCode, and the user's own account and limits
   would apply. This is only a suggestion and your call.
