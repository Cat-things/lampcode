<p align="center">
  <img src="brand/icon.svg" width="96" height="96" alt="LampCode">
</p>

<h1 align="center">LampCode</h1>

<p align="center">
  <b>A desktop AI coding agent that talks to the provider you pick, and nobody else.</b><br>
  Free models, local models, 81 providers. No account. No telemetry. No LampCode server.
</p>

<p align="center">
  <a href="https://github.com/Cat-things/lampcode/actions/workflows/ci.yml"><img src="https://github.com/Cat-things/lampcode/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://cat-things.github.io/lampcode/">Website</a> ·
  <a href="SECURITY.md">Security</a> ·
  <a href="PLAN.md">Roadmap</a>
</p>

<p align="center">
  <img src="website/public/og.png" width="760" alt="Free models. No account. Nobody listening.">
</p>

> [!NOTE]
> **Pre-release.** Providers, the model picker, streaming chat, the agent (file and shell tools), permission modes, approval cards, checkpoints with `/undo` and the workspace panel all work today (milestones 1 to 4). Provider pooling, context management and the Tool Maker are next. No installer has been published yet, so [build from source](#build-from-source) for now.

## What it does

You open a project folder, pick a model, and ask for something. The agent reads your code, edits files and runs commands in a real terminal, and **shows you the exact diff or command before anything happens**.

- 🔌 **Any provider.** 81 presets checked against each provider's own docs: frontier labs, fast open-model hosts, EU clouds, routers, and local servers like Ollama and LM Studio. Anything OpenAI- or Anthropic-compatible plugs in through the custom provider wizard.
- 💸 **Free first.** The model picker shows price, context size and remaining free quota, with a one-click filter for free models.
- 🛠️ **A real agent.** Read, write and edit files (atomic multi-edits), gitignore-aware glob and grep, and PowerShell or bash in a real PTY with timeouts, background processes and cancel.
- ⏪ **Checkpoints and `/undo`.** Every file the agent touches is snapshotted first, outside your `.git`. Undo a turn, or restore to before any earlier one from the timeline.
- 🗂️ **Workspace panel.** Watch the agent's commands live in a real terminal, review every change as a diff with per-file revert, browse files, make quick edits, and follow the agent's todo list. Toggle with Ctrl+J, resize it, or pop it out.
- 🤖 **Bring your agent CLIs.** Already have Claude Code, Codex, Gemini CLI, OpenCode, Kilo, Qwen Code, Crush or Aider installed? Chat through them. Strix runs headless security scans of your project.

## Permission modes

Pick one per chat from the composer:

| Mode | File edits | Commands | Notes |
|---|---|---|---|
| **Ask** (default) | ask | ask | You approve every change. |
| **Accept edits** | run | ask | |
| **Plan** | blocked | blocked | Read-only. The agent investigates and writes a plan. |
| **Auto** | run | run | Except the danger list. |
| **Yolo** | run | run | Needs confirmation and shows a red banner. Secret files still ask. |

The **danger list** always asks first (except in Yolo): `rm -rf`, `del /s`, `format`, `mkfs`, `dd`, `git push --force`, `git reset --hard`, `curl … | sh`, `sudo`, package publishing, and anything outside the project folder. You can edit it in Settings.

Approval cards give you **Allow once**, **Always allow** (scoped to a command prefix or a single file, and never for chained commands), **Deny**, or **Deny with feedback** to tell the model what to do instead.

## Privacy, for real

| | |
|---|---|
| **Account** | None. There is nothing to sign up for. |
| **Telemetry, analytics, crash reports** | None. Every dependency is audited for phone-home code ([PLAN.md](PLAN.md#dependency-audit)). |
| **API keys** | Stored in the OS keychain, or in an age-encrypted file when there's no keychain. The interface only ever sees `sk-…last4`. |
| **Network** | One outbound client that only reaches hosts you configured. Keyless remote hosts get nothing until you allow them. Settings shows the allowlist and everything that was blocked, live. |
| **Secret files** | `.env`, SSH keys, cloud credentials, password vaults and browser profiles need a per-file approval that names the provider they'd go to. That holds in every mode, Yolo included. |
| **Prompt injection** | File contents and command output reach the model as untrusted data. Approval cards show the real command, never the model's description of it. |
| **Updates** | Off unless you opt in. Packages are signature-verified. |
| **Your data** | Export everything, delete all sessions, or delete everything including keys, from Settings. |

The full threat model and what counts as a security bug are in [SECURITY.md](SECURITY.md).

## Install

No release has been published yet. Once one is, grab it from [Releases](https://github.com/Cat-things/lampcode/releases), or on Linux:

```sh
curl -fsSL https://cat-things.github.io/lampcode/install.sh | sh
```

The script downloads the AppImage, checks its SHA-256 against the release checksums and installs it to `~/.local`. [Read it first](website/public/install.sh).

## Build from source

You need Rust 1.94+, Node.js 24 with pnpm, and on Linux the [Tauri 2 prerequisites](https://v2.tauri.app/start/prerequisites/) (`libwebkit2gtk-4.1-dev`, `libappindicator3-dev` and friends).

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

## Under the hood

**Tauri 2** with a **Rust** core (tokio, SQLite via sqlx, keyring + age, portable-pty, ripgrep's search crates) and a **React + TypeScript** frontend (Vite, Tailwind). Rust owns the agent loop and streaming; the UI subscribes to a typed event stream generated with tauri-specta.

| Path | What's there |
|---|---|
| `app/src-tauri/` | Rust backend: providers and adapters, the agent loop, tools, PTY, security (keys, redaction, allowlist, file guard, danger list), storage |
| `app/src/` | React frontend |
| `app/src-tauri/resources/providers/` | One JSON file per provider preset, the same format as shareable provider packs |
| `website/` | The Astro site, built from `website/DESIGN.md` |
| `brand/` | Logo, app icon and social image sources |
| `docs/` | Integration notes |
| `PLAN.md` | Milestones, decisions and the dependency audit |

## Contributing

Issues and pull requests are welcome. CI runs rustfmt, clippy with warnings as errors, the Rust and frontend test suites, and a Tauri build on Windows and Ubuntu. Please keep it green. Security issues go through [SECURITY.md](SECURITY.md), not public issues.

## License

MIT, see [LICENSE](LICENSE). Third-party material is listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md). Provider and model names are trademarks of their owners and are used only to identify the services LampCode connects to.

<p align="center"><sub>Built so your code goes where you send it, and nowhere else.</sub></p>
