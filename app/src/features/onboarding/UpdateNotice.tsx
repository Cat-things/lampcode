import { useEffect, useState } from "react";
import { commands, type UpdateInfo } from "../../ipc/bindings";
import { errorText } from "../../lib/format";
import { useSettings } from "../../settings/SettingsProvider";

const button = "h-8 rounded-md border border-line-strong px-3 disabled:opacity-50";

/** What the user can do about a new version. */
export function UpdateActions({ info }: { info: UpdateInfo }) {
  const [busy, setBusy] = useState(false);
  const [copied, setCopied] = useState(false);
  const [error, setError] = useState<string | null>(null);

  if (!info.canInstall) {
    return (
      <span className="flex flex-wrap items-center gap-2">
        <span className="break-all select-text">{info.url}</span>
        <button type="button" className={button} onClick={() => void navigator.clipboard.writeText(info.url).then(() => setCopied(true), () => {})}>
          {copied ? "Copied" : "Copy link"}
        </button>
      </span>
    );
  }
  return (
    <span className="flex flex-wrap items-center gap-2">
      <button
        type="button"
        disabled={busy}
        className={button}
        onClick={() => {
          setBusy(true);
          setError(null);
          // On success the app restarts, so there is nothing to show.
          commands.updateInstall().catch((e) => {
            setError(errorText(e));
            setBusy(false);
          });
        }}
      >
        {busy ? "Downloading..." : "Install and restart"}
      </button>
      {error && (
        <span role="alert" className="text-danger">
          {error}
        </span>
      )}
    </span>
  );
}

/** Looks for a new version once per start, only when the user turned that on. */
export function UpdateNotice() {
  const { settings } = useSettings();
  const on = settings.updateCheck === "enabled";
  const [info, setInfo] = useState<UpdateInfo | null>(null);

  useEffect(() => {
    if (!on) return setInfo(null);
    let alive = true;
    // Being offline is no reason to bother anyone; Settings shows errors.
    commands.updateCheck().then(
      (i) => alive && setInfo(i),
      () => {},
    );
    return () => {
      alive = false;
    };
  }, [on]);

  if (!info) return null;
  return (
    <div role="status" className="flex shrink-0 flex-wrap items-center gap-3 border-b border-line bg-surface-1 px-5 py-1.5 text-sm">
      <span className="flex-1 basis-48">LampCode {info.version} is available.</span>
      <UpdateActions info={info} />
      <button type="button" onClick={() => setInfo(null)} className="h-8 rounded-md px-2 text-ink-muted hover:text-ink">
        Later
      </button>
    </div>
  );
}

/** The button in Settings, which also says when there is nothing new or the check failed. */
export function CheckNow() {
  const [state, setState] = useState<{ info?: UpdateInfo; text?: string; error?: string; busy?: boolean }>({});
  return (
    <div className="mt-3 flex flex-wrap items-center gap-3">
      <button
        type="button"
        disabled={state.busy}
        className={button}
        onClick={() => {
          setState({ busy: true });
          commands.updateCheck().then(
            (info) => setState(info ? { info } : { text: "This is the latest version." }),
            (e) => setState({ error: errorText(e) }),
          );
        }}
      >
        {state.busy ? "Checking..." : "Check now"}
      </button>
      {state.text && <span role="status">{state.text}</span>}
      {state.error && (
        <span role="alert" className="text-danger">
          {state.error}
        </span>
      )}
      {state.info && (
        <>
          <span role="status">LampCode {state.info.version} is available.</span>
          <UpdateActions info={state.info} />
        </>
      )}
    </div>
  );
}
