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
- **Redaction.** Errors and logs pass through one redaction function before they reach the screen or disk.
- **Opt-in updates.** Update checks are off unless you agree on first launch, and update packages are signature-verified.
- **Tool output is untrusted.** Output from commands, files and web pages is passed to models as data, and approval cards show the real command or diff that will run.

A way around any of these is a security bug.

## Out of scope

- What a model provider does with the data you choose to send it. Their terms apply.
- Attacks that require an already compromised user account on the same machine.
- Third-party programs LampCode can launch on your behalf (for example external agent CLIs), beyond how LampCode starts them.
