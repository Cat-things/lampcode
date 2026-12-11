# LampCode

A desktop AI coding agent for Windows and Linux that sends your code to the one model provider you pick, and nowhere else. Free models, local models, 80+ providers, no account, no telemetry.

> **Status: pre-release.** Provider support, the model picker and streaming chat work today (Milestones 1 to 2.5). The agent tools, permission modes, checkpoints and the Tool Maker are in development. See [PLAN.md](PLAN.md).

## Why

- **No account, no LampCode server.** Nothing to sign up for, and no analytics or crash reports leave your machine.
- **Your keys stay yours.** API keys live in your OS keychain (or a passphrase-encrypted file when there's no keychain). The interface only ever sees the last four characters.
- **Every provider.** 81 built-in presets (frontier labs, fast open-model hosts, EU clouds, routers, and local servers like Ollama and LM Studio), each checked against the provider's own docs. Anything OpenAI- or Anthropic-compatible can be added with the custom provider wizard.
- **Free first.** The model picker shows price, context size and remaining free quota, with a filter for free models.
- **One outbound choke point.** Every request goes through a single client that only reaches hosts you configured. Remote hosts that need no key get no traffic until you allow them.

## Install

No release has been published yet. Once one is, download it from [Releases](https://github.com/Cat-things/lampcode/releases), or on Linux:

```sh
curl -fsSL https://cat-things.github.io/lampcode/install.sh | sh
```

The script downloads the AppImage, verifies its SHA-256 against the release checksums and installs it to `~/.local`. [Read it first](website/public/install.sh).

## Build from source

Requirements:

- Rust 1.94 or newer
- Node.js 24 and pnpm
- On Linux: `libwebkit2gtk-4.1-dev`, `libappindicator3-dev` and the other [Tauri 2 prerequisites](https://v2.tauri.app/start/prerequisites/)

```sh
pnpm install
cd app
pnpm tauri dev          # run the app
pnpm tauri build        # build installers
```

Tests:

```sh
cd app/src-tauri && cargo test                          # Rust
cd app && pnpm test                                     # frontend (Vitest)
cd website && pnpm test                                 # website (Playwright)
```

After changing Tauri commands, regenerate the TypeScript bindings with `pnpm gen:ipc`. After editing a preset in `app/src-tauri/resources/providers/`, run `pnpm build:providers` from the repository root.

## Repository layout

| Path | What's there |
|---|---|
| `app/src-tauri/` | Rust backend: providers, adapters, security (keys, redaction, network allowlist), storage |
| `app/src/` | React frontend |
| `app/src-tauri/resources/providers/` | One JSON file per provider preset (the same format as shareable provider packs) |
| `website/` | Static Astro site, built from `website/DESIGN.md` |
| `docs/` | Integration notes |
| `PLAN.md` | Milestones, decisions, unverified providers and the dependency audit |

## Security

See [SECURITY.md](SECURITY.md) for how to report a vulnerability and the guarantees the app is designed to keep.

## License

MIT, see [LICENSE](LICENSE). Third-party material is listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md). Provider and model names are trademarks of their owners and are used only to identify the services LampCode connects to.
