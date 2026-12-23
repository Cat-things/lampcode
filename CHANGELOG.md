# Changelog

The section of a version is also the text of its GitHub release.

## 0.1.0

The first public version, and a beta: expect rough edges, and please [report them](https://github.com/Cat-things/lampcode/issues).

**What's in it**

- 81 provider presets, local model servers, custom providers, and the agent CLIs you already have.
- An agent that reads, edits and runs commands, and shows the exact diff or command before it does.
- Five permission modes, a guard on secret files that holds in all of them, and undo for every edit.
- Fallback chains across providers, spend caps, project instructions, memory and compaction.
- MCP servers, skills, sub-agents, tools the agent writes itself, and a vault for secrets.
- Chats you can rename, pin, search and branch. Edit a message or send it to another model without losing the original.
- Temporary chats that are deleted when you leave them, and automatic deletion of old chats if you turn it on.
- `@` to point at project files, Ctrl+F in a chat, and `/review` and `/commit` for your changes.
- A Usage page with tokens and cost per day and per model, counted on your computer.
- No account and no telemetry. Update checks are off until you turn them on.

**Which file do I need?**

- Windows 10 and 11: `x64-setup.exe`, or the portable zip. Windows SmartScreen warns about them because they aren't code-signed yet.
- Debian and Ubuntu 22.04 or newer: `.deb`. Fedora and openSUSE: `.rpm`. Arch: `PKGBUILD`. Any other Linux: `.AppImage`.
- `SHA256SUMS` has the checksum of every file.

**Known limits**

- x86-64 only, and no macOS build.
- The installer and the AppImage can update themselves. Other packages only tell you about a new version.
- On Windows, tools the agent writes run without a sandbox. On Linux they need bubblewrap for one.
