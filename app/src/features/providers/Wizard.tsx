import { Channel } from "@tauri-apps/api/core";
import { useEffect, useRef, useState } from "react";
import { commands, type Protocol, type WizardProbe_Serialize as WizardProbe } from "../../ipc/bindings";
import { errorText } from "../../lib/format";

type Choice = "auto" | "openai_chat" | "anthropic";

const PROTOCOL_LABEL: Partial<Record<Protocol, string>> = {
  openai_chat: "OpenAI-compatible",
  anthropic: "Anthropic",
};

/**
 * Add a custom provider: paste a base URL and a key, let LampCode detect the protocol (or choose
 * it), see the models, try a one-line chat, then save. Detecting and testing send the key to the
 * typed host for that call only; nothing is saved, and no host is allowed, until "Save provider".
 */
export function Wizard({ onSaved, onClose }: { onSaved: (providerId: string) => void; onClose: () => void }) {
  const [baseUrl, setBaseUrl] = useState("");
  const [key, setKey] = useState("");
  const [choice, setChoice] = useState<Choice>("auto");
  const [probe, setProbe] = useState<WizardProbe | null>(null);
  const [model, setModel] = useState("");
  const [name, setName] = useState("");
  const [reply, setReply] = useState<string | null>(null);
  // An unverified server (explicit Anthropic, no model list) can only be saved after a test chat worked.
  const [chatOk, setChatOk] = useState(false);
  const [busy, setBusy] = useState<"detect" | "chat" | "save" | null>(null);
  const [error, setError] = useState<string | null>(null);
  const input = useRef<HTMLInputElement>(null);

  useEffect(() => {
    input.current?.focus();
  }, []);

  // Anything typed after a detection makes its result stale.
  function edit<T>(set: (v: T) => void) {
    return (v: T) => {
      set(v);
      setProbe(null);
      setChatOk(false);
      setReply(null);
      setError(null);
    };
  }

  const cleanKey = key.trim() || null;

  async function detect(e: React.FormEvent) {
    e.preventDefault();
    setBusy("detect");
    setError(null);
    setReply(null);
    setChatOk(false);
    try {
      const found = await commands.wizardProbe({
        baseUrl: baseUrl.trim(),
        key: cleanKey,
        protocol: choice === "auto" ? null : choice,
      });
      setProbe(found);
      setModel((m) => m || found.models[0]?.id || "");
    } catch (err) {
      setProbe(null);
      setError(errorText(err));
    } finally {
      setBusy(null);
    }
  }

  async function testChat() {
    if (!probe) return;
    setBusy("chat");
    setError(null);
    setReply("");
    try {
      const channel = new Channel<string>();
      channel.onmessage = (delta) => setReply((r) => (r ?? "") + delta);
      const full = await commands.wizardTestChat(
        { baseUrl: probe.baseUrl, key: cleanKey, protocol: probe.protocol, model: model.trim() },
        channel,
      );
      setReply(full);
      setChatOk(true);
    } catch (err) {
      setReply(null);
      setChatOk(false);
      setError(errorText(err));
    } finally {
      setBusy(null);
    }
  }

  async function save() {
    if (!probe) return;
    setBusy("save");
    setError(null);
    try {
      const added = await commands.wizardSave({
        baseUrl: probe.baseUrl,
        key: cleanKey,
        protocol: probe.protocol,
        name: name.trim() || null,
      });
      setKey("");
      onSaved(added.id);
      onClose();
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(null);
    }
  }

  return (
    <div className="fixed inset-0 z-40 flex items-center justify-center bg-black/50 p-4" onMouseDown={onClose}>
      <form
        role="dialog"
        aria-modal="true"
        aria-labelledby="wizard-title"
        onSubmit={detect}
        onMouseDown={(e) => e.stopPropagation()}
        onKeyDown={(e) => e.key === "Escape" && onClose()}
        className="max-h-full w-full max-w-lg overflow-y-auto rounded-xl border border-line-strong bg-surface-2 p-5 shadow-2xl"
      >
        <h2 id="wizard-title" className="text-base font-semibold">
          Add a custom provider
        </h2>
        <p className="mt-1 text-ink-muted">
          Paste the base URL and key of any OpenAI-compatible or Anthropic-compatible provider. Detecting sends your key to that
          host, and only that host, to list its models. Nothing is saved until you press Save.
        </p>
        <label className="mt-4 block text-ink-muted" htmlFor="wizard-url">
          Base URL
        </label>
        <input
          id="wizard-url"
          ref={input}
          value={baseUrl}
          onChange={(e) => edit(setBaseUrl)(e.target.value)}
          placeholder="https://api.example.com/v1"
          autoComplete="off"
          spellCheck={false}
          className="mt-1 h-9 w-full rounded-md border border-line-strong bg-night px-3 font-mono text-ink"
        />
        <label className="mt-3 block text-ink-muted" htmlFor="wizard-key">
          API key
        </label>
        <input
          id="wizard-key"
          type="password"
          autoComplete="off"
          spellCheck={false}
          value={key}
          onChange={(e) => edit(setKey)(e.target.value)}
          className="mt-1 h-9 w-full rounded-md border border-line-strong bg-night px-3 font-mono text-ink"
        />
        <p className="mt-1 text-ink-faint">Saved in your OS keychain, or an encrypted file without one. Never in a settings file or a pack.</p>
        <label className="mt-3 block text-ink-muted" htmlFor="wizard-protocol">
          Protocol
        </label>
        <select
          id="wizard-protocol"
          value={choice}
          onChange={(e) => edit(setChoice)(e.target.value as Choice)}
          className="mt-1 h-9 w-full rounded-md border border-line-strong bg-surface-1 px-2"
        >
          <option value="auto">Auto-detect</option>
          <option value="openai_chat">OpenAI-compatible</option>
          <option value="anthropic">Anthropic</option>
        </select>
        <div className="mt-3">
          <button
            type="submit"
            disabled={busy !== null || baseUrl.trim() === ""}
            className="h-8 rounded-md border border-line-strong px-3 hover:bg-surface-3 disabled:opacity-50"
          >
            {busy === "detect" ? "Detecting..." : "Detect"}
          </button>
        </div>

        {probe && (
          <section aria-label="Detected" className="mt-4 rounded-md border border-line p-3">
            <p>
              Found an <strong>{PROTOCOL_LABEL[probe.protocol] ?? probe.protocol}</strong> API at{" "}
              <code className="break-all">{probe.baseUrl}</code> with {probe.models.length} model
              {probe.models.length === 1 ? "" : "s"}.
            </p>
            {probe.unverified && (
              <p role="status" className="mt-2 rounded-md border border-line-strong p-2 text-ink-muted">
                {probe.note ?? "This server could not be checked."} You can only save it after the test chat works.
              </p>
            )}
            {probe.plainHttp && (
              <p role="alert" className="mt-2 rounded-md border border-danger/60 bg-danger/10 p-2 text-ink">
                Plain http: your prompts and key cross the network unencrypted. Only use this on a network you trust.
              </p>
            )}
            <label className="mt-3 block text-ink-muted" htmlFor="wizard-model">
              Model
            </label>
            <input
              id="wizard-model"
              list="wizard-models"
              value={model}
              onChange={(e) => setModel(e.target.value)}
              placeholder={probe.models.length ? "Pick a model" : "Type a model id"}
              autoComplete="off"
              spellCheck={false}
              className="mt-1 h-9 w-full rounded-md border border-line-strong bg-night px-3 font-mono text-ink"
            />
            <datalist id="wizard-models">
              {probe.models.slice(0, 200).map((m) => (
                <option key={m.id} value={m.id} />
              ))}
            </datalist>
            <div className="mt-2 flex items-center gap-2">
              <button
                type="button"
                disabled={busy !== null || model.trim() === ""}
                onClick={testChat}
                className="h-8 rounded-md border border-line-strong px-3 hover:bg-surface-3 disabled:opacity-50"
              >
                {busy === "chat" ? "Testing..." : "Test chat"}
              </button>
              <span className="text-ink-faint">Sends one short message (at most a few dozen tokens).</span>
            </div>
            <div aria-live="polite" aria-label="Test reply" className="mt-2 min-h-5 whitespace-pre-wrap text-ink">
              {reply}
            </div>
            <label className="mt-3 block text-ink-muted" htmlFor="wizard-name">
              Name (optional)
            </label>
            <input
              id="wizard-name"
              value={name}
              onChange={(e) => setName(e.target.value)}
              maxLength={60}
              autoComplete="off"
              className="mt-1 h-9 w-full rounded-md border border-line-strong bg-night px-3 text-ink"
            />
            <p className="mt-2 text-ink-faint">
              Saving allows LampCode to send your prompts to <code>{probe.host}</code>, and to no other host.
            </p>
          </section>
        )}
        {error && (
          <p role="alert" className="mt-3 text-danger">
            {error}
          </p>
        )}
        <div className="mt-5 flex justify-end gap-2">
          <button type="button" onClick={onClose} className="h-8 rounded-md px-3 text-ink-muted hover:bg-surface-3">
            Cancel
          </button>
          <button
            type="button"
            disabled={busy !== null || !probe || (probe.unverified && !chatOk)}
            onClick={save}
            className="h-8 rounded-md bg-beam px-3 font-medium text-beam-ink disabled:opacity-50"
          >
            Save provider
          </button>
        </div>
      </form>
    </div>
  );
}
