# Changelog

The section of a version is also the text of its GitHub release.

## Unreleased

**New**

- Rename and pin chats from the menu in the sidebar (or right-click a chat).
- Branch a chat after any answer. Edit a message or send it again, also to another model, in a branch. The original chat stays as it is, and so do the project's files.
- Temporary chats: never in the search, and deleted when you open another chat or close the app.
- Delete old chats automatically, after 7, 30, 90 or 365 days. Off by default, and pinned chats always stay.
- Ctrl+F finds text in the open chat.
- Type `@` in a project chat to point at a file or folder.
- An unsent message stays with its chat until you close the app. Up in an empty message box brings back what you sent.
- `/review` reviews your uncommitted changes, `/commit` writes a commit message for them. A command of your own with the same name replaces them.
- The taskbar entry flashes when a reply is done or needs your approval while you're in another window.
- A Usage page with tokens and cost per day and per model, from the records this computer keeps anyway.
- A message says so when LampCode took something out of it that looks like a key.

**Fixed**

- An approval card disappeared when you opened another chat or page while the agent worked, and the agent kept waiting for it. It is still there now when you come back, and the sidebar shows which chats are working or need you.
- A running reply in one chat made the other chats look busy.
- The undo history kept the first words of your message with a pasted key in them. Everything else already had the key removed. Names saved by an earlier version stay until their chat is deleted.

## 0.1.0

The first public version, and a beta: expect rough edges, and please [report them](https://github.com/Cat-things/lampcode/issues).

**What's in it**

- 81 provider presets, local model servers, custom providers, and the agent CLIs you already have.
- An agent that reads, edits and runs commands, and shows the exact diff or command before it does.
- Five permission modes, a guard on secret files that holds in all of them, and undo for every edit.
- Fallback chains across providers, spend caps, project instructions, memory and compaction.
- MCP servers, skills, sub-agents, tools the agent writes itself, and a vault for secrets.
- No account and no telemetry. Update checks are off until you turn them on.

**Which file do I need?**

- Windows 10 and 11: `x64-setup.exe`, or the portable zip. Windows SmartScreen warns about them because they aren't code-signed yet.
- Debian and Ubuntu 22.04 or newer: `.deb`. Fedora and openSUSE: `.rpm`. Arch: `PKGBUILD`. Any other Linux: `.AppImage`.
- `SHA256SUMS` has the checksum of every file.

**Known limits**

- x86-64 only, and no macOS build.
- The installer and the AppImage can update themselves. Other packages only tell you about a new version.
- On Windows, tools the agent writes run without a sandbox. On Linux they need bubblewrap for one.
