<p align="center">
  <img src="brand/icon.svg" width="96" height="96" alt="LampCode logo">
</p>

<h1 align="center">LampCode</h1>

<p align="center">A desktop coding agent that talks to the model you pick, and nothing else.</p>

<p align="center">
  <a href="https://github.com/Cat-things/lampcode/actions/workflows/ci.yml"><img src="https://github.com/Cat-things/lampcode/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-8fd3ff" alt="MIT license"></a>
  <img src="https://img.shields.io/badge/platform-Windows%20%7C%20Linux-8fd3ff" alt="Windows and Linux">
</p>

<p align="center">
  <a href="https://cat-things.github.io/lampcode/">Website</a> ·
  <a href="#install">Install</a> ·
  <a href="#build-from-source">Build</a> ·
  <a href="#roadmap">Roadmap</a> ·
  <a href="SECURITY.md">Security</a>
</p>

<p align="center">
  <img src="docs/images/approval.png" width="860" alt="The agent wants to change a file. An approval card shows the diff with buttons to allow or deny it.">
</p>

LampCode runs on your machine and sends your code to one place: the provider you chose. That can be any of 81 presets, a local server like Ollama, or an agent CLI you already use. There is no account to create and no LampCode server in between.

## Install

LampCode is in beta. Get it from [Releases](https://github.com/Cat-things/lampcode/releases); if that page is still empty, [build from source](#build-from-source).

| | File |
|---|---|
| Windows 10 and 11 | `x64-setup.exe`, or the portable zip. SmartScreen warns about them because they aren't code-signed yet. |
| Debian, Ubuntu 22.04+ | `.deb` (the package is called `lamp-code`) |
| Fedora, openSUSE | `.rpm` |
| Arch | `PKGBUILD` |
| Any other Linux | `.AppImage` |

Or on any x86-64 Linux:

```sh
curl -fsSL https://cat-things.github.io/lampcode/install.sh | sh
```

The script downloads the AppImage, checks its SHA-256 against the release checksums and installs it to `~/.local`. [Read it first](website/public/install.sh).

## What it does

Open a project folder, pick a model and ask for something. The agent reads your code, edits files and runs commands in a real terminal, and it shows you the exact diff or command before anything happens.

**Models.** 81 provider presets, each checked against that provider's own docs: frontier labs, open-model hosts, EU clouds, routers, and local servers such as Ollama and LM Studio. Anything OpenAI- or Anthropic-compatible can be added with the custom provider wizard. The model picker shows price, context size and remaining free quota, and filters to free models in one click. If you already use Claude Code, Codex, Gemini CLI, OpenCode, Kilo, Qwen Code, Crush, Devin or Aider, you can chat through them too.

**Fallback chains.** Line up models from different providers. When one is rate limited, down or at the spend cap you set, the same turn carries on with the next. A chain of free models is built in, and `/cost` shows what you spent.

**The agent.** It reads, writes and edits files (multi-edits apply atomically), searches with gitignore-aware glob and grep, and runs PowerShell or bash in a real PTY with timeouts, background processes and cancel. Every file it touches is snapshotted first, outside your `.git`, so `/undo` reverts a turn and the timeline restores to before any earlier one.

**Context.** The agent follows `AGENTS.md`, `CLAUDE.md` and `LAMPCODE.md` in your project, and notes you save with `/remember`. When a chat gets close to the model's limit, older messages are summarised for the model while the transcript stays whole. Drop in files or paste screenshots, queue messages while the agent works, or steer it with Alt+Enter. Point at a file with `@`. Type `/` for commands such as `/review`, or add your own as Markdown files in `.lampcode/commands/`.

**Chats.** Rename, pin, search and export them. Branch a chat after any answer, or edit a message and send it to another model without losing the original. Temporary chats are wiped when you leave them, and old chats can be deleted automatically. The Usage page shows tokens and cost per day and per model, counted on your computer.

**The workspace panel.** Ctrl+J opens a live terminal for the agent's commands, a diff of every change with per-file revert, a file browser with a quick editor, and the agent's todo list. Resize it or pop it out into its own window.

<p align="center">
  <img src="docs/images/changes.png" width="860" alt="The Changes tab next to a chat, with the edited file and a checkpoint to go back to.">
</p>

**Yearly recap.** From December 20 you get a look back at your year: prompts, models, streaks, files changed. It ends with a card you can save or copy. It is built from local history only and can be turned off in Settings.

## Permission modes

Each chat has a mode, picked in the composer.

| Mode | File edits | Commands | |
|---|---|---|---|
| Ask (default) | ask | ask | You approve every change. |
| Accept edits | run | ask | |
| Plan | blocked | blocked | Read-only. The agent investigates and writes a plan. |
| Auto | run | run | Except the danger list. |
| Yolo | run | run | Needs confirmation and shows a red banner. Secret files still ask. |

The danger list always asks first, except in Yolo: `rm -rf`, `del /s`, `format`, `mkfs`, `dd`, `git push --force`, `git reset --hard`, `curl … | sh`, `sudo`, package publishing, and anything outside the project folder. You can edit it in Settings.

An approval can be allowed once, always allowed (scoped to a command prefix or a single file, never for chained commands), denied, or denied with feedback that tells the model what to do instead.

## What leaves your computer

| | Where it goes |
|---|---|
| Your prompts and the code the agent reads | The provider you picked for that chat, or the providers in the chain you picked. Nowhere else. |
| API keys | Nowhere. They live in the OS keychain, or an age-encrypted file when there is no keychain. The UI only sees `sk-…last4`. |
| Secret files (`.env`, SSH keys, cloud credentials, password vaults, browser profiles) | Nowhere, unless you approve that one file for that one provider. This holds in every mode, Yolo included. |
| Vault entries | Only to the command or host you approve. The agent sees names, never values. |
| Usage, analytics, crash reports | Nowhere. There is no telemetry, and every dependency is [audited](PLAN.md#dependency-audit) for phone-home code. |
| Update checks | GitHub Releases, and only if you opt in. Packages are signature-verified. |

Everything goes through one outbound client that can only reach hosts you configured and web pages you let the agent open, and Settings shows the allowlist and every blocked request as it happens. File contents and command output reach the model as untrusted data, and approval cards show the real command, never the model's description of it. You can export or delete everything, keys included, from Settings. The full threat model is in [SECURITY.md](SECURITY.md).

## Roadmap

| | Milestone | |
|:-:|---|---|
| 1 | Skeleton | ✅ |
| 2 | Providers and plain chat | ✅ |
| 3 | Agent core: tools, permission modes, approvals | ✅ |
| 4 | Workspace panel and checkpoints | ✅ |
| 5 | Pooling: rate limits, fallback chains, spend caps | ✅ |
| 6 | Context: project instructions, memory, compaction | ✅ |
| 7 | Extensibility: MCP, skills, sub-agents, the Tool Maker, a secrets vault | ✅ |
| 8 | Installers and releases | ✅ |

Details and decisions for each milestone are in [PLAN.md](PLAN.md).

## Build from source

You need Rust 1.94+, Node.js 24 with pnpm, and on Linux the [Tauri 2 prerequisites](https://v2.tauri.app/start/prerequisites/) (`libwebkit2gtk-4.1-dev`, `libappindicator3-dev` and friends).

```sh
pnpm install
cd app
pnpm tauri dev          # run the app
pnpm tauri build        # build installers
```

```sh
cd app/src-tauri && cargo test     # Rust, including agent runs against a mock model
cd app && pnpm test                # frontend (Vitest)
cd website && pnpm test            # website (Playwright)
cd app && xvfb-run -a pnpm e2e     # the built app, Linux only, see app/e2e/session.ts
```

After changing Tauri commands, regenerate the TypeScript bindings with `pnpm gen:ipc`. After editing a preset in `app/src-tauri/resources/providers/`, run `pnpm build:providers` from the repository root.

The app is Tauri 2: a Rust core (tokio, sqlx on SQLite, keyring and age, portable-pty, ripgrep's search crates) runs the agent loop and streaming, and a React and TypeScript frontend (Vite, Tailwind) consumes a typed event stream generated with tauri-specta.

| Path | Contents |
|---|---|
| `app/src-tauri/` | Rust backend: providers, agent loop, tools, PTY, security, storage |
| `app/src/` | React frontend |
| `app/src-tauri/resources/providers/` | One JSON file per provider preset, the same format as shareable provider packs |
| `website/` | Astro site, built from `website/DESIGN.md` |
| `brand/` | Logo, app icon and social image sources |
| `packaging/` | Arch package |
| `docs/` | Integration notes, design docs and [how to release](docs/releasing.md) |

## FAQ

**Is it free?** LampCode is MIT-licensed and costs nothing. What you pay is up to your provider: plenty of them have free tiers, and local models cost nothing but electricity.

**Why is there no account?** Because there is nothing for an account to do. LampCode has no server, so your settings, history and keys stay on your machine.

**Does it work offline?** Yes, with a local model server such as Ollama, LM Studio or llama.cpp.

**Can I use my Claude or ChatGPT subscription?** Through their own CLIs, yes. If Claude Code or Codex is installed and signed in, LampCode can chat through it. LampCode never reads their tokens; each CLI handles its own login.

## Contributing

Issues and pull requests are welcome. CI runs rustfmt, clippy with warnings as errors, the Rust and frontend tests, and a Tauri build on Windows and Ubuntu, plus an end-to-end run of the built app on Ubuntu. Report security issues as described in [SECURITY.md](SECURITY.md), not in public issues.

## License

MIT, see [LICENSE](LICENSE). Third-party material is listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md). Provider and model names are trademarks of their owners and are used only to identify the services LampCode connects to.
