<img src="brand/icon.svg" width="64" height="64" alt="">

# LampCode

[![CI](https://github.com/Cat-things/lampcode/actions/workflows/ci.yml/badge.svg)](https://github.com/Cat-things/lampcode/actions/workflows/ci.yml)

LampCode is a desktop coding agent for Windows and Linux. You bring the model: one of 81 provider presets, a local server like Ollama, or an agent CLI you already have installed. Your prompts go to that provider and nowhere else. There is no account, no telemetry and no LampCode server.

[Website](https://cat-things.github.io/lampcode/) · [Security](SECURITY.md) · [Roadmap](PLAN.md)

![LampCode](website/public/og.png)

> [!NOTE]
> Pre-release. Milestones 1 to 4 are done: providers, the model picker, streaming chat, the agent with file and shell tools, permission modes, checkpoints and the workspace panel. Provider pooling, context management and the Tool Maker come next. There is no installer yet, so [build from source](#build-from-source).

## Features

Open a project folder, pick a model and ask for something. The agent reads your code, edits files and runs commands in a real terminal. You see the exact diff or command before it happens.

- **Providers.** 81 presets, each checked against the provider's own docs: frontier labs, open-model hosts, EU clouds, routers and local servers such as Ollama and LM Studio. Anything OpenAI- or Anthropic-compatible can be added with the custom provider wizard.
- **Free models.** The model picker shows price, context size and remaining free quota, and can filter to free models only.
- **Tools.** Read, write and edit files (with atomic multi-edits), gitignore-aware glob and grep, and PowerShell or bash in a real PTY with timeouts, background processes and cancel.
- **Checkpoints.** Files are snapshotted before the agent changes them, outside your `.git`. `/undo` reverts a turn, and the timeline restores to before any earlier one.
- **Workspace panel.** A live terminal for the agent's commands, a diff of every change with per-file revert, a file browser with a quick editor, and the agent's todo list. Ctrl+J toggles it; it can be resized or popped out.
- **Agent CLIs.** Chat through Claude Code, Codex, Gemini CLI, OpenCode, Kilo, Qwen Code, Crush, Devin or Aider if you have them installed. Strix runs headless security scans of the project.
- **Yearly recap.** From December 20, a summary of your year (prompts, models, streaks, files changed) with a card you can save or copy. It is built from local history only and can be turned off in Settings.

## Permission modes

Each chat has a mode, set from the composer.

| Mode | File edits | Commands | Notes |
|---|---|---|---|
| Ask (default) | ask | ask | You approve every change. |
| Accept edits | run | ask | |
| Plan | blocked | blocked | Read-only. The agent investigates and writes a plan. |
| Auto | run | run | Except the danger list. |
| Yolo | run | run | Needs confirmation and shows a red banner. Secret files still ask. |

The danger list always asks first, except in Yolo: `rm -rf`, `del /s`, `format`, `mkfs`, `dd`, `git push --force`, `git reset --hard`, `curl … | sh`, `sudo`, package publishing, and anything outside the project folder. You can edit it in Settings.

An approval can be allowed once, always allowed (scoped to a command prefix or a single file, never for chained commands), denied, or denied with feedback that tells the model what to do instead.

## Privacy

- **Account:** none.
- **Telemetry, analytics, crash reports:** none. Every dependency is checked for phone-home code; see the [dependency audit](PLAN.md#dependency-audit).
- **API keys:** stored in the OS keychain, or in an age-encrypted file when there is no keychain. The UI only sees a masked `sk-…last4`.
- **Network:** a single outbound client that can only reach hosts you configured. Keyless remote hosts are blocked until you allow them. Settings shows the allowlist and every blocked request.
- **Secret files:** `.env`, SSH keys, cloud credentials, password vaults and browser profiles need a per-file approval that names the provider they would go to, in every mode including Yolo.
- **Prompt injection:** file contents and command output reach the model as untrusted data. Approvals show the real command, not the model's description of it.
- **Updates:** off unless you opt in. Packages are signature-verified.
- **Your data:** export everything, delete all sessions, or delete everything including keys, from Settings.

The threat model and what counts as a security bug are in [SECURITY.md](SECURITY.md).

## Install

Nothing has been released yet. Once a release is out, download it from [Releases](https://github.com/Cat-things/lampcode/releases), or on Linux run:

```sh
curl -fsSL https://cat-things.github.io/lampcode/install.sh | sh
```

The script downloads the AppImage, verifies its SHA-256 against the release checksums and installs it to `~/.local`. You can [read it](website/public/install.sh) before running it.

## Build from source

Requirements: Rust 1.94+, Node.js 24 with pnpm, and on Linux the [Tauri 2 prerequisites](https://v2.tauri.app/start/prerequisites/) (`libwebkit2gtk-4.1-dev`, `libappindicator3-dev` and others).

```sh
pnpm install
cd app
pnpm tauri dev          # run the app
pnpm tauri build        # build installers
```

Tests:

```sh
cd app/src-tauri && cargo test     # Rust, including agent runs against a mock model
cd app && pnpm test                # frontend (Vitest)
cd website && pnpm test            # website (Playwright)
```

After changing Tauri commands, regenerate the TypeScript bindings with `pnpm gen:ipc`. After editing a preset in `app/src-tauri/resources/providers/`, run `pnpm build:providers` from the repository root.

## Architecture

Tauri 2 with a Rust core (tokio, sqlx on SQLite, keyring and age, portable-pty, ripgrep's search crates) and a React and TypeScript frontend (Vite, Tailwind). Rust runs the agent loop and streaming; the UI consumes a typed event stream generated with tauri-specta.

| Path | Contents |
|---|---|
| `app/src-tauri/` | Rust backend: providers and adapters, agent loop, tools, PTY, security (keys, redaction, allowlist, file guard, danger list), storage |
| `app/src/` | React frontend |
| `app/src-tauri/resources/providers/` | One JSON file per provider preset, in the same format as shareable provider packs |
| `website/` | Astro site, built from `website/DESIGN.md` |
| `brand/` | Logo, app icon and social image sources |
| `docs/` | Integration notes and design docs |
| `PLAN.md` | Milestones, decisions and the dependency audit |

## Contributing

Issues and pull requests are welcome. CI runs rustfmt, clippy with warnings as errors, the Rust and frontend tests, and a Tauri build on Windows and Ubuntu. Report security issues as described in [SECURITY.md](SECURITY.md), not in public issues.

## License

MIT, see [LICENSE](LICENSE). Third-party material is listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md). Provider and model names are trademarks of their owners and are used only to identify the services LampCode connects to.
