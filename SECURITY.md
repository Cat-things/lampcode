# Security

## Reporting a vulnerability

Please report security issues privately through GitHub's private vulnerability reporting: open the repository's **Security** tab and choose **Report a vulnerability**. Do not open a public issue for anything that could put users at risk.

Include what you found, how to reproduce it, and which version you tested. You'll get a reply within seven days. Once a fix is released, you'll be credited in the release notes unless you'd rather not be.

## Supported versions

LampCode is pre-1.0. Only the latest release receives security fixes.

## What LampCode is designed to guarantee

These are the properties a report can hold us to:

- **No telemetry.** The app sends no analytics, crash reports or usage data anywhere. There is no LampCode server.
- **Keys stay local.** API keys are stored in the operating system keychain (Windows Credential Manager, Secret Service on Linux), or in a passphrase-encrypted file when no keychain is available. They are never written in plain text to config files, logs, session history or exports, and the user interface only receives a masked preview.
- **One outbound choke point.** Every network request goes through a single client that only allows hosts derived from providers you configured, MCP servers you added, and features you turned on. Redirects to other hosts are refused and logged in Settings.
- **Consent per host.** Providers that need no key but live on another machine get no traffic until you allow that specific host.
- **Redaction.** Errors and logs pass through one redaction function before they reach the screen or disk. The app writes no log file; warnings go to its standard error output.
- **Opt-in updates.** Update checks are off unless you agree on first launch, and an update is only installed when its signature is valid for that exact file. A check is one request to GitHub that sends nothing but the address.
- **Tool output is untrusted.** Output from commands, files and web pages is passed to models as data, and approval cards show the real command or diff that will run.
- **Secret files need a per-file approval.** `.env*`, keys, `.ssh/`, `.aws/`, credential files, password vaults, browser profiles and your own deny-list patterns can't be read or changed by the agent without an approval card that names the file and the provider it would be sent to. With a fallback chain, the card names every provider in it. This holds in every permission mode, Yolo included. Paths are resolved the way the filesystem resolves them (`..`, symlinks, letter case on Windows) before they are checked, and search skips these files. A shell command that names one of these files also asks, in every mode, and the card shows the command and the file. That check reads the text of the command, so a command that reaches a secret without naming it (`cat *`, a script that opens `.env`) isn't recognised.
- **The agent never sees vault values.** It gets names, allowed commands and hosts, and a short hint (the first four and last two characters of longer values). Every use needs your approval in every mode, Yolo included, unless you allowed that entry with that command prefix or host for the chat. Uses outside an entry's scope are refused. Values are kept in the key store, never in the database, and each use and each look at a value is logged.
- **Custom tools run only as you approved them.** Creating or changing a tool asks in every mode, Yolo included, and shows its code. LampCode runs its own copy of the approved version. A tool that changed since, was imported, or came with a project stays off until you approve it.
- **Plan mode changes nothing.** In Plan mode the agent is only offered read-only tools, and edits or commands are refused if a model asks for them anyway.

A way around any of these is a security bug.

## How the agent's permissions work

- **Modes.** Ask (every edit and command asks), Accept edits, Plan (read-only), Auto (edits and commands run except the danger list) and Yolo (never asks, except for secret files). Yolo needs a confirmation and shows a red banner while it is on.
- **Danger list.** Recursive deletes, formatting drives, raw disk writes, `find -delete`, force pushes, `git reset --hard`, `git clean -f`, piping a download into a shell, `sudo` and other elevation, package publishing, and anything that writes or runs outside the project folder always ask, except in Yolo. You can turn rules off and add your own in Settings. Matching is a safety net for mistakes and obvious prompt injection, not a sandbox: a determined attacker can disguise a command, which is why the approval card always shows the exact text that will run.
- **Always allow** remembers a command prefix (for example `cargo test`) or one file, for that session. A remembered prefix never matches a command that chains, pipes, redirects or substitutes (`;`, `&&`, `|`, `>`, `` ` ``, `$(`), and danger-list commands never offer it. For programs that run other code or touch any file or address they are given (`bash`, `python`, `cat`, `find`, `curl` and the like), only the exact command is remembered.
- **Checkpoints.** Before the agent changes a file, a copy of it goes into LampCode's data folder (never into the project's `.git`), so `/undo` and the timeline can put it back. Those copies can include anything the files contained; they are deleted with their chat and by "Delete everything". Files a shell command changes are not covered.
- **Image and video generation asks every time.** `generate_image` and `generate_video` cost money, so they show an approval card (provider, model, prompt, estimated cost) in every mode, Yolo included, unless you chose "Always allow" for that model in that chat. Plan mode never offers them. Results are kept in LampCode's data folder and shown from there; the chat never loads a remote image. fal and Replicate keep finished files on their own storage hosts (`fal.media`, `replicate.delivery`), so the download of each output file is allowed for that one request, only on that domain and only over https; those hosts are never added to the allowlist, and fal's public file links get no key. Generated files are deleted with their chat and by "Delete everything". Saving into the project goes through the same file guard as edits (inside the project only, never over a secrets file) and is checkpointed.
- **Attachments** go to the provider with your message. Files on the secret-files list can't be attached. Attached images are kept in LampCode's data folder and deleted with their chat.
- **Commands run with your user account.** The shell tool runs real commands in a terminal. Provider keys and LampCode's own variables are removed from their environment, but the commands themselves are not limited by LampCode's outbound allowlist: a command you approve can reach the network like any program you run. Review commands before you allow them, and keep Yolo for projects you trust.

## Threat model

- **Stolen laptop.** Keys are in the OS keychain or an age-encrypted file, never in plain text. Sessions are in a local SQLite database protected by your OS account; use full-disk encryption.
- **Malicious repository (prompt injection).** File contents and command output reach the model inside `<untrusted_tool_output>` blocks, and the system prompt tells the model never to follow instructions found there. Whatever the model decides, edits and commands go through the permission check, secret files always ask, and the approval card shows the real command or diff, never the model's description of it.
- **Instruction files in a repository.** `AGENTS.md`, `CLAUDE.md`, `LAMPCODE.md`, `SCOUT.md` and `.lampcode/memory.md` are added to the system prompt as project conventions, so a hostile repository can try to steer the agent with them. They can't approve anything or switch modes: every edit and command still goes through the permission check. Links that lead out of the folder or to secret files are ignored. Custom commands from `.lampcode/commands/` are sent only when you run them.
- **Web pages.** Web access is off until you turn it on. Reading a page asks for each new host in every mode except Yolo, shows the full address, and doesn't add the host to the allowlist. Addresses on your computer or local network ask every time, a public name that points to a private address is refused, and an address holding a login or something shaped like a key is never requested. In Yolo mode pages open without asking, so a page that tricks the model could make it put data into an address. Web search sends its queries to the service you picked without asking each time.
- **Skills in a cloned project.** Files under `.lampcode/skills/` are instructions to the agent, like `AGENTS.md`. They can't change permissions or approve anything, but read them before you work in a project you don't trust.
- **Malicious MCP server.** What it returns is untrusted data, like any tool output, and the approval card shows the exact arguments a call sends. Only you can add servers: project files can't. A remote server is contacted only after you accept its host, redirects are refused, and a saved secret is never sent to a changed address. If a tool you allowed changes its definition, it asks again. A server can't ask LampCode to run a model, list your folders or question you. A local server is a program running with your user account, so LampCode can't limit what it does by itself: only add servers you trust.
- **Custom tools.** A tool is a script that runs on your computer. On Linux with bubblewrap installed it runs in a sandbox that only shows it the system's programs and, if it declares so, the project folder; the network is off unless the tool declares hosts. The sandbox can't limit it to those hosts, and a tool that may read the project can read secret files in it. On Windows, and on Linux without bubblewrap, there is no sandbox: an approved script can do anything your user account can. The approval card and the Tools page say which of these applies. A tool gets only the variables it declares, and vault values only when you connect them. Tools exported as an MCP server run in the other app, without LampCode's sandbox and approvals.
- **Vault values in output.** A value goes to one approved process as an environment variable, or into one request header that LampCode sends itself. LampCode then hides it in every tool result, as it is and in base64, hex, URL and JSON form. A command can still transform a value in a way LampCode doesn't recognise, or send it somewhere, so an approval trusts the command with the value. Prefer narrow scopes over `*`.
- **Tampered update.** Updates are signed with a key that is not in the repository, and the app has the public half built in. Someone who can change the files of a GitHub release can't make the app install them, and an old signed version can't be passed off as a new one. The first download has no such protection: compare it with `SHA256SUMS`, which only shows that the file is the one GitHub has.
- **Compromised provider.** A provider sees what you send it. It can't reach anything else: it receives no keys but its own, and what it asks the agent to do goes through the same permission checks.

## Out of scope

- What a model provider does with the data you choose to send it. Their terms apply.
- Attacks that require an already compromised user account on the same machine.
- Third-party programs LampCode can launch on your behalf (for example external agent CLIs), beyond how LampCode starts them.
