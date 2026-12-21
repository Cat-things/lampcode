import { useEffect, useMemo, useRef, useState } from "react";
import {
  commands,
  type Chain,
  type ModelEntry_Serialize as ModelEntry,
  type ModelRef,
  type ReadyCli,
  type RateLimitInfo_Serialize as RateLimitInfo,
} from "../../ipc/bindings";
import { formatContext, formatPrice } from "../../lib/format";
import { IconEye, IconStar, IconTool } from "../../lib/icons";
import { useSettings } from "../../settings/SettingsProvider";
import { useAppData } from "../../state/AppData";
import { ProviderRail, isEuHosted, usable } from "../providers/Rail";
import { ChainEditor } from "./ChainEditor";
import { chainRef, isChain } from "./chains";
import { SORTS, filterModels, isTextModel, loadSpeeds, mediaOutputs, modelKey, sortModels, type SortKey } from "./sortModels";

/** Providers whose live list was already requested this app session. */
const fetchedLive = new Set<string>();

export function headroom(info: RateLimitInfo | undefined): number | null {
  if (!info) return null;
  const parts: number[] = [];
  // Nothing left means no headroom, even when the limit itself is not reported.
  if (info.requestsRemaining === 0 || info.tokensRemaining === 0) parts.push(0);
  if (info.requestsLimit && info.requestsRemaining != null) parts.push(info.requestsRemaining / info.requestsLimit);
  if (info.tokensLimit && info.tokensRemaining != null) parts.push(info.tokensRemaining / info.tokensLimit);
  return parts.length ? Math.max(0, Math.min(1, Math.min(...parts))) : null;
}

export function HeadroomBars({ value }: { value: number | null }) {
  const filled = value == null ? 0 : Math.ceil(value * 4);
  const label = value == null ? "Free headroom unknown" : `Rate limit headroom ${Math.round(value * 100)}%`;
  return (
    <span role="img" aria-label={label} title={label} className="inline-flex items-end gap-px">
      {[0, 1, 2, 3].map((i) => (
        <span
          key={i}
          className={
            value == null
              ? "w-[3px] rounded-sm border border-ink-faint/60"
              : i < filled
                ? "w-[3px] rounded-sm bg-ok"
                : "w-[3px] rounded-sm bg-surface-3"
          }
          style={{ height: 5 + i * 3 }}
        />
      ))}
    </span>
  );
}

export function ModelPicker({
  value,
  onChange,
  openSignal = 0,
}: {
  value: ModelRef | null;
  onChange: (m: ModelRef) => void;
  /** Opens the picker when it changes (`/model`). */
  openSignal?: number;
}) {
  const [open, setOpen] = useState(false);
  useEffect(() => {
    if (openSignal) setOpen(true);
  }, [openSignal]);
  const button = useRef<HTMLButtonElement>(null);
  const [editing, setEditing] = useState(false);
  const label = value ? (isChain(value) ? `Chain: ${value.modelId}` : value.modelId) : "Choose a model";
  return (
    <div className="relative">
      <button
        ref={button}
        type="button"
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={() => setOpen((o) => !o)}
        className="flex h-8 max-w-72 items-center gap-2 truncate rounded-md border border-line-strong px-3 text-ink-muted hover:bg-surface-3 hover:text-ink"
      >
        <span className="truncate">{label}</span>
      </button>
      {open && (
        <PickerPanel
          value={value}
          onPick={(m) => {
            onChange(m);
            setOpen(false);
            button.current?.focus();
          }}
          onClose={() => {
            setOpen(false);
            button.current?.focus();
          }}
          onEditChains={() => {
            setOpen(false);
            setEditing(true);
          }}
        />
      )}
      {editing && (
        <ChainEditor
          onClose={() => {
            setEditing(false);
            button.current?.focus();
          }}
        />
      )}
    </div>
  );
}

export function PickerPanel({
  value,
  onPick,
  onClose,
  onEditChains,
}: {
  value: ModelRef | null;
  onPick: (m: ModelRef) => void;
  onClose: () => void;
  onEditChains: () => void;
}) {
  const { providers } = useAppData();
  const { settings, edit } = useSettings();
  const ready = providers.filter(usable);
  const [models, setModels] = useState<ModelEntry[]>([]);
  const [chains, setChains] = useState<Chain[]>([]);
  const [clis, setClis] = useState<ReadyCli[]>([]);
  const [limits, setLimits] = useState<Record<string, RateLimitInfo>>({});
  const [query, setQuery] = useState("");
  const [sort, setSort] = useState<SortKey>("cheapest");
  const [freeOnly, setFreeOnly] = useState(false);
  const [euOnly, setEuOnly] = useState(false);
  const [mediaOnly, setMediaOnly] = useState(false);
  const [filter, setFilter] = useState<string[]>([]);
  const [loadErrors, setLoadErrors] = useState<string[]>([]);
  const panel = useRef<HTMLDivElement>(null);
  const search = useRef<HTMLInputElement>(null);
  const readyIds = ready.map((p) => p.id).join(",");

  useEffect(() => {
    search.current?.focus();
    const onDown = (e: MouseEvent) => {
      if (!panel.current?.contains(e.target as Node)) onClose();
    };
    window.addEventListener("mousedown", onDown);
    return () => window.removeEventListener("mousedown", onDown);
  }, [onClose]);

  useEffect(() => {
    let alive = true;
    commands.agentClisReady().then((c) => alive && setClis(c), () => {});
    return () => {
      alive = false;
    };
  }, []);

  useEffect(() => {
    let alive = true;
    const ids = readyIds ? readyIds.split(",") : [];
    commands.ratelimits().then((r) => alive && setLimits(r as Record<string, RateLimitInfo>), () => {});
    Promise.all(
      ids.map(async (id) => {
        let list = await commands.modelsList(id).catch(() => [] as ModelEntry[]);
        if (!fetchedLive.has(id) && !list.some((m) => m.live)) {
          fetchedLive.add(id);
          try {
            list = await commands.modelsRefresh(id);
          } catch (e) {
            if (alive) setLoadErrors((errs) => [...errs, `${id}: ${String(e)}`]);
          }
        }
        return list;
      }),
    ).then(async (lists) => {
      if (alive) setModels(lists.flat());
      // After the live lists: the built-in chain is made of what the providers serve now.
      const all = await commands.chainsList().catch(() => null);
      if (alive) setChains((all ?? []).filter((c) => c.steps.length > 0));
    });
    return () => {
      alive = false;
    };
  }, [readyIds]);

  const favorites = useMemo(() => new Set(settings.favoriteModels), [settings.favoriteModels]);
  const euIds = useMemo(() => new Set(providers.filter(isEuHosted).map((p) => p.id)), [providers]);
  const shown = useMemo(
    () =>
      sortModels(
        filterModels(euOnly ? models.filter((m) => euIds.has(m.providerId)) : models, {
          query,
          freeOnly,
          providers: filter,
          media: mediaOnly,
        }),
        sort,
        { favorites, speed: loadSpeeds() },
      ),
    [models, query, freeOnly, euOnly, euIds, filter, sort, favorites, mediaOnly],
  );
  const noEuProvider = euOnly && !ready.some(isEuHosted);
  // Azure chat requests name one of the user's deployments, which no API lists: the search text
  // is offered as a deployment name instead.
  const deploymentHosts = ready.filter(
    (p) =>
      p.protocol === "azure" && (filter.length === 0 || filter.includes(p.id)) && (!euOnly || isEuHosted(p)) && !mediaOnly,
  );
  const typed = query.trim();

  function toggleFavorite(key: string) {
    void edit({ kind: "favorite", model: key, favorite: !settings.favoriteModels.includes(key) });
  }

  const listId = "model-list";
  return (
    <div
      ref={panel}
      role="dialog"
      aria-label="Choose a model"
      onKeyDown={(e) => e.key === "Escape" && onClose()}
      className="absolute bottom-10 left-0 z-30 flex h-[28rem] w-[max(20rem,min(46rem,calc(100vw-26rem)))] overflow-hidden rounded-xl border border-line-strong bg-surface-2 shadow-2xl"
    >
      <div className="w-14 shrink-0 overflow-y-auto border-r border-line py-2">
        <ProviderRail
          label="Filter by provider"
          selected={filter}
          euOnly={euOnly}
          onToggle={(id) => setFilter((f) => (f.includes(id) ? f.filter((x) => x !== id) : [...f, id]))}
        />
      </div>
      <div className="flex min-w-0 flex-1 flex-col">
        <div className="flex flex-wrap items-center gap-2 border-b border-line p-2">
          <input
            ref={search}
            type="search"
            aria-label="Search models"
            aria-controls={listId}
            placeholder="Search models"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "ArrowDown") {
                e.preventDefault();
                panel.current?.querySelector<HTMLElement>("[role=option]")?.focus();
              }
            }}
            className="h-8 min-w-0 flex-1 basis-40 rounded-md border border-line-strong bg-night px-2"
          />
          <label className="sr-only" htmlFor="model-sort">
            Sort
          </label>
          <select
            id="model-sort"
            value={sort}
            onChange={(e) => setSort(e.target.value as SortKey)}
            className="h-8 rounded-md border border-line-strong bg-night px-2"
          >
            {SORTS.map((s) => (
              <option key={s.id} value={s.id}>
                {s.label}
              </option>
            ))}
          </select>
          <button
            type="button"
            role="switch"
            aria-checked={freeOnly}
            onClick={() => setFreeOnly((f) => !f)}
            className="h-8 rounded-md border border-line-strong px-2 whitespace-nowrap aria-checked:border-ok aria-checked:text-ok"
          >
            Free only
          </button>
          <button
            type="button"
            role="switch"
            aria-checked={euOnly}
            onClick={() => setEuOnly((f) => !f)}
            className="h-8 rounded-md border border-line-strong px-2 whitespace-nowrap aria-checked:border-ok aria-checked:text-ok"
          >
            EU hosted
          </button>
          <button
            type="button"
            role="switch"
            aria-checked={mediaOnly}
            title="Models that generate images or video. They can not answer a chat."
            onClick={() => setMediaOnly((f) => !f)}
            className="h-8 rounded-md border border-line-strong px-2 whitespace-nowrap aria-checked:border-ok aria-checked:text-ok"
          >
            Image/Video
          </button>
        </div>
        {ready.length > 0 && !mediaOnly && (
          <div role="group" aria-label="Fallback chains" className="flex flex-wrap items-center gap-1.5 border-b border-line px-3 py-2">
            <span className="text-xs text-ink-faint">Chains</span>
            {chains.map((c) => (
              <button
                key={c.name}
                type="button"
                aria-pressed={isChain(value) && value?.modelId === c.name}
                title={c.steps.map((s) => s.modelId).join(" → ")}
                onClick={() => onPick(chainRef(c))}
                className="h-7 rounded-md border border-line-strong px-2 text-xs hover:bg-surface-3 aria-pressed:border-beam aria-pressed:text-beam"
              >
                {c.name}
              </button>
            ))}
            <button type="button" onClick={onEditChains} className="h-7 rounded-md px-2 text-xs text-ink-muted hover:bg-surface-3 hover:text-ink">
              Edit chains
            </button>
          </div>
        )}
        {clis.length > 0 && !mediaOnly && (
          <div role="group" aria-label="Agent CLIs" className="flex flex-wrap items-center gap-1.5 border-b border-line px-3 py-2">
            <span className="text-xs text-ink-faint">Run the chat through</span>
            {clis.map((c) => (
              <button
                key={c.id}
                type="button"
                aria-pressed={value?.providerId === `agent:${c.id}`}
                title={`${c.name} runs in the project folder with its own tools, login and permissions.`}
                onClick={() => onPick({ providerId: `agent:${c.id}`, modelId: c.id })}
                className="h-7 rounded-md border border-line-strong px-2 text-xs hover:bg-surface-3 aria-pressed:border-beam aria-pressed:text-beam"
              >
                {c.name}
              </button>
            ))}
          </div>
        )}
        {mediaOnly && (
          <p className="border-b border-line px-3 py-1.5 text-xs text-ink-faint">
            Image and video models are listed for reference. Only models that write text can answer a chat.
          </p>
        )}
        {ready.length === 0 ? (
          <p className="p-6 text-ink-muted">No provider is set up yet. Add a key on the Providers page, or start Ollama.</p>
        ) : (
          <ul
            id={listId}
            role="listbox"
            aria-label="Models"
            className="min-h-0 flex-1 overflow-y-auto p-1"
            onKeyDown={(e) => {
              const opts = [...(panel.current?.querySelectorAll<HTMLElement>("[role=option]") ?? [])];
              const i = opts.indexOf(document.activeElement as HTMLElement);
              if (e.key === "ArrowDown") {
                e.preventDefault();
                opts[Math.min(i + 1, opts.length - 1)]?.focus();
              } else if (e.key === "ArrowUp") {
                e.preventDefault();
                if (i <= 0) search.current?.focus();
                else opts[i - 1]?.focus();
              }
            }}
          >
            {shown.map((m) => {
              const key = modelKey(m);
              const selected = value?.providerId === m.providerId && value.modelId === m.id;
              const provider = providers.find((p) => p.id === m.providerId);
              const chat = isTextModel(m);
              const pick = () => chat && onPick({ providerId: m.providerId, modelId: m.id });
              return (
                <li
                  key={key}
                  role="option"
                  aria-selected={selected}
                  aria-disabled={!chat || undefined}
                  title={chat ? undefined : "Generates media, not text: it can not answer a chat."}
                  tabIndex={-1}
                  onClick={pick}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      pick();
                    }
                  }}
                  className="group flex cursor-pointer items-center gap-3 rounded-md px-2 py-1.5 hover:bg-surface-3 focus:bg-surface-3 aria-selected:bg-surface-3 aria-disabled:cursor-default aria-disabled:opacity-60"
                >
                  <button
                    type="button"
                    aria-label={favorites.has(key) ? `Unstar ${m.name}` : `Star ${m.name}`}
                    aria-pressed={favorites.has(key)}
                    onClick={(e) => {
                      e.stopPropagation();
                      toggleFavorite(key);
                    }}
                    className="text-ink-faint hover:text-ink aria-pressed:text-beam"
                  >
                    <IconStar size={15} filled={favorites.has(key)} />
                  </button>
                  <span className="min-w-0 flex-1">
                    <span className="block truncate">{m.name}</span>
                    <span className="block truncate text-xs text-ink-faint">
                      {provider?.name ?? m.providerId} · {m.id}
                    </span>
                  </span>
                  {mediaOutputs(m).map((kind) => (
                    <span
                      key={kind}
                      aria-label={kind === "image" ? "Generates images" : "Generates video"}
                      title={kind === "image" ? "Generates images" : "Generates video"}
                      className="rounded bg-surface-3 px-1.5 py-0.5 text-xs font-bold tracking-wide text-ink-muted"
                    >
                      {kind === "image" ? "IMAGE" : "VIDEO"}
                    </span>
                  ))}
                  {m.free ? (
                    <span className="rounded bg-ok/15 px-1.5 py-0.5 text-xs font-bold tracking-wide text-ok">FREE</span>
                  ) : m.pricingKnown ? (
                    <span className="text-xs whitespace-nowrap text-ink-muted" title="USD per 1M tokens, in / out">
                      {formatPrice(m.priceIn)} / {formatPrice(m.priceOut)}
                    </span>
                  ) : (
                    <span className="text-xs whitespace-nowrap text-ink-faint">unknown pricing</span>
                  )}
                  <span className="w-10 text-right text-xs text-ink-faint" title="Context window">
                    {formatContext(m.context)}
                  </span>
                  <span className="flex w-9 justify-end gap-1 text-ink-faint">
                    {m.tools && (
                      <span title="Tool calling" aria-label="Tool calling">
                        <IconTool size={14} />
                      </span>
                    )}
                    {m.vision && (
                      <span title="Image input" aria-label="Image input">
                        <IconEye size={14} />
                      </span>
                    )}
                  </span>
                  <HeadroomBars value={headroom(limits[m.providerId])} />
                </li>
              );
            })}
            {typed &&
              deploymentHosts.map((p) => (
                <li
                  key={`deployment-${p.id}`}
                  role="option"
                  aria-selected={false}
                  tabIndex={-1}
                  onClick={() => onPick({ providerId: p.id, modelId: typed })}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      onPick({ providerId: p.id, modelId: typed });
                    }
                  }}
                  className="flex cursor-pointer items-center gap-3 rounded-md px-2 py-1.5 hover:bg-surface-3 focus:bg-surface-3"
                >
                  {`Use deployment ${typed} on ${p.name}`}
                </li>
              ))}
            {shown.length === 0 && !(typed && deploymentHosts.length > 0) && (
              <li className="p-4 text-ink-muted">
                {noEuProvider ? "No EU hosted provider is set up. Turn off EU hosted to see every model." : "No models match."}
              </li>
            )}
          </ul>
        )}
        {deploymentHosts.length > 0 && !typed && (
          <p className="border-t border-line px-3 py-1.5 text-xs text-ink-faint">
            {deploymentHosts.map((p) => p.name).join(", ")}: type your deployment name in the search box to use it.
          </p>
        )}
        {loadErrors.length > 0 && (
          <p className="border-t border-line px-3 py-1.5 text-xs text-ink-faint">
            Couldn't load live lists for: {loadErrors.join("; ")}
          </p>
        )}
      </div>
    </div>
  );
}
