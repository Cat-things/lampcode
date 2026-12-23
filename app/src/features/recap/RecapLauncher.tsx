import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { commands, type Recap_Serialize as Recap } from "../../ipc/bindings";
import { errorText } from "../../lib/format";
import { useSettings } from "../../settings/SettingsProvider";
import {
  OPEN_RECAP_EVENT,
  blobBytes,
  buildCardSvg,
  cardToPng,
  compactNumber,
  formatHour,
  recapYearFor,
  shouldAutoOpen,
  titleForHour,
  totalTokens,
} from "./recap";

const num = (n: number) => n.toLocaleString("en-US");
const formatSpend = (usd: number | null) => (usd && usd > 0 ? `$${usd.toFixed(2)}` : "$0");

/**
 * Opens the yearly recap on its own once per year (from December 20), and whenever something
 * dispatches `openRecap()`. Reads only the local database; nothing is sent anywhere.
 */
export function RecapLauncher({ now = () => new Date() }: { now?: () => Date }) {
  const { settings, update } = useSettings();
  const [recap, setRecap] = useState<Recap | null>(null);
  const autoTried = useRef(false);

  const load = useCallback(async (year: number) => {
    const r = (await commands.recapGet(year)) as Recap;
    return r.chats > 0 ? r : null;
  }, []);

  useEffect(() => {
    if (autoTried.current) return;
    autoTried.current = true;
    const year = shouldAutoOpen(settings, now());
    if (year === null) return;
    load(year).then(
      (r) => {
        if (!r) return;
        setRecap(r);
        void update({ recapShownYear: year });
      },
      () => {},
    );
  }, [settings, now, load, update]);

  // A layout effect: the listener is there as soon as the page is.
  useLayoutEffect(() => {
    const open = () => {
      if (settings.recapDisabled) return;
      const year = recapYearFor(now()) ?? now().getFullYear();
      load(year).then((r) => r && setRecap(r), () => {});
    };
    window.addEventListener(OPEN_RECAP_EVENT, open);
    return () => window.removeEventListener(OPEN_RECAP_EVENT, open);
  }, [settings.recapDisabled, now, load]);

  if (!recap) return null;
  return <RecapDialog recap={recap} onClose={() => setRecap(null)} />;
}

function Big({ value, label }: { value: string; label: string }) {
  return (
    <div className="rounded-xl border border-line bg-surface-2 p-4">
      <div className="text-3xl font-semibold tracking-tight tabular-nums">{value}</div>
      <div className="text-ink-muted">{label}</div>
    </div>
  );
}

function Slide({ kicker, title, children }: { kicker: string; title: string; children?: ReactNode }) {
  return (
    <div className="recap-slide flex flex-col gap-5">
      <div>
        <p className="text-xs font-medium tracking-[0.2em] text-beam uppercase">{kicker}</p>
        <p className="mt-1 text-2xl font-semibold tracking-tight text-balance">{title}</p>
      </div>
      {children}
    </div>
  );
}

function RecapDialog({ recap: r, onClose }: { recap: Recap; onClose: () => void }) {
  const [step, setStep] = useState(0);
  const [status, setStatus] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const dialogRef = useRef<HTMLDivElement>(null);
  const svg = useMemo(() => buildCardSvg(r), [r]);
  const preview = useMemo(() => `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`, [svg]);

  const slides: ReactNode[] = [
    <Slide key="intro" kicker="Year in review" title={`${num(r.prompts)} prompts later, here's how ${r.year} went.`}>
      <p className="text-ink-muted">
        Built from this computer only. Nothing was sent anywhere, and you can turn the recap off in Settings.
      </p>
    </Slide>,
    <Slide key="volume" kicker="The work" title={`You showed up on ${num(r.activeDays)} days.`}>
      <div className="grid grid-cols-2 gap-3">
        <Big value={num(r.prompts)} label="prompts sent" />
        <Big value={num(r.chats)} label={r.chats === 1 ? "chat" : "chats"} />
        <Big value={num(r.longestStreak)} label="day streak, your longest" />
        <Big value={num(r.busiestDayPrompts)} label={r.busiestDay ? `prompts on ${r.busiestDay}, your busiest day` : "on your busiest day"} />
      </div>
    </Slide>,
    <Slide
      key="models"
      kicker="The models"
      title={r.topModels[0] ? `${r.topModels[0].modelId} was your go-to.` : "You tried a few models."}
    >
      {r.topModels.length > 0 && (
        <ol className="flex flex-col gap-2">
          {r.topModels.map((m, i) => (
            <li key={`${m.providerId}/${m.modelId}`} className="flex items-baseline justify-between gap-3 rounded-lg bg-surface-2 px-4 py-2">
              <span className="min-w-0 truncate">
                <span className="mr-2 text-ink-faint tabular-nums">{i + 1}</span>
                {m.modelId} <span className="text-ink-faint">via {m.providerId}</span>
              </span>
              <span className="shrink-0 text-ink-muted tabular-nums">{num(m.turns)} turns</span>
            </li>
          ))}
        </ol>
      )}
      <div className="grid grid-cols-3 gap-3">
        <Big value={compactNumber(totalTokens(r))} label="tokens" />
        <Big value={num(r.providersUsed)} label={r.providersUsed === 1 ? "provider" : "providers"} />
        <Big value={formatSpend(r.costUsd)} label={`spent, ${num(r.freeTurns)} turns free`} />
      </div>
    </Slide>,
    <Slide key="rhythm" kicker="Your rhythm" title={`${titleForHour(r.favoriteHour)}.`}>
      <p className="text-ink-muted">
        {r.favoriteHour === null ? "No favourite hour yet." : `You sent the most prompts around ${formatHour(r.favoriteHour)}.`}
        {r.busiestDay && ` Your busiest day was ${r.busiestDay}, with ${num(r.busiestDayPrompts)} prompts.`}
      </p>
    </Slide>,
    <Slide key="agent" kicker="The agent" title={`It changed ${num(r.filesChanged)} ${r.filesChanged === 1 ? "file" : "files"} for you.`}>
      <div className="grid grid-cols-2 gap-3">
        <Big value={num(r.commandsRun)} label="commands run" />
        <Big value={num(r.undos)} label={r.undos === 1 ? "turn undone" : "turns undone"} />
      </div>
      {r.topProject && (
        <p className="text-ink-muted">
          Most of it happened in <span className="text-ink">{r.topProject.name}</span> ({num(r.topProject.chats)}{" "}
          {r.topProject.chats === 1 ? "chat" : "chats"}).
        </p>
      )}
    </Slide>,
    <Slide key="share" kicker="Share it" title="Your card, ready to post.">
      <img src={preview} alt={`LampCode ${r.year} recap card`} className="mx-auto max-h-[48vh] rounded-xl border border-line" />
      <p className="text-center text-ink-faint">Project names are left off the card.</p>
      <div className="flex justify-center gap-2">
        <button
          type="button"
          disabled={busy}
          onClick={async () => {
            setBusy(true);
            try {
              const png = await cardToPng(svg);
              const path = await commands.recapSavePng(await blobBytes(png), r.year);
              if (path) setStatus(`Saved to ${path}`);
            } catch (e) {
              setStatus(errorText(e));
            } finally {
              setBusy(false);
            }
          }}
          className="h-9 rounded-md bg-beam px-4 font-medium text-beam-ink hover:opacity-90 disabled:opacity-50"
        >
          Save image
        </button>
        <button
          type="button"
          disabled={busy}
          onClick={async () => {
            setBusy(true);
            try {
              const png = await cardToPng(svg);
              await navigator.clipboard.write([new ClipboardItem({ "image/png": png })]);
              setStatus("Copied. Paste it anywhere.");
            } catch {
              setStatus("Could not copy the image. Save it instead.");
            } finally {
              setBusy(false);
            }
          }}
          className="h-9 rounded-md border border-line-strong px-4 hover:bg-surface-2 disabled:opacity-50"
        >
          Copy image
        </button>
      </div>
      <p role="status" className="min-h-5 text-center text-ink-muted">
        {status}
      </p>
    </Slide>,
  ];
  const last = slides.length - 1;

  useEffect(() => {
    dialogRef.current?.focus();
  }, []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
      else if (e.key === "ArrowRight") setStep((s) => Math.min(s + 1, last));
      else if (e.key === "ArrowLeft") setStep((s) => Math.max(s - 1, 0));
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose, last]);

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-4" onClick={onClose}>
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-labelledby="recap-title"
        tabIndex={-1}
        onClick={(e) => e.stopPropagation()}
        className="recap-beam relative flex max-h-full w-full max-w-xl flex-col gap-6 overflow-y-auto rounded-2xl border border-line-strong bg-surface-1 p-7 shadow-2xl outline-none"
      >
        <div className="flex items-center justify-between">
          <h2 id="recap-title" className="font-semibold">
            Your {r.year} in LampCode
          </h2>
          <button type="button" aria-label="Close" onClick={onClose} className="h-8 w-8 rounded-md text-ink-muted hover:bg-surface-2 hover:text-ink">
            ✕
          </button>
        </div>
        <div className="min-h-64">{slides[step]}</div>
        <div className="flex items-center justify-between">
          <button
            type="button"
            onClick={() => setStep((s) => Math.max(s - 1, 0))}
            disabled={step === 0}
            className="h-9 rounded-md px-3 text-ink-muted hover:bg-surface-2 hover:text-ink disabled:invisible"
          >
            Back
          </button>
          <div aria-hidden className="flex gap-1.5">
            {slides.map((_, i) => (
              <span key={i} className={`h-1.5 rounded-full transition-all ${i === step ? "w-5 bg-beam" : "w-1.5 bg-line-strong"}`} />
            ))}
          </div>
          {step < last ? (
            <button type="button" onClick={() => setStep((s) => s + 1)} className="h-9 rounded-md bg-surface-3 px-4 hover:opacity-90">
              Next
            </button>
          ) : (
            <button type="button" onClick={onClose} className="h-9 rounded-md bg-surface-3 px-4 hover:opacity-90">
              Done
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
