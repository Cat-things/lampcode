import { useCallback, useEffect, useState } from "react";
import { commands, type SearchEngine } from "../../ipc/bindings";
import { errorText } from "../../lib/format";
import { useSettings } from "../../settings/SettingsProvider";

const KEYED = {
  brave: { name: "Brave Search", host: "api.search.brave.com", signup: "https://api-dashboard.search.brave.com" },
  tavily: { name: "Tavily", host: "api.tavily.com", signup: "https://app.tavily.com" },
} as const;
type Keyed = keyof typeof KEYED;

/** Web pages and web search for the agent. Both are off until turned on here. */
export function WebAccess() {
  const { settings, update } = useSettings();
  const [keys, setKeys] = useState<string[]>([]);
  const [error, setError] = useState<string | null>(null);
  const engine = settings.webSearch;
  // SearXNG needs its address before it can be saved, so the choice is kept here until then.
  const [choice, setChoice] = useState<SearchEngine["kind"] | "off">(engine?.kind ?? "off");
  const [url, setUrl] = useState(engine?.kind === "searxng" ? engine.url : "");
  const [key, setKey] = useState("");

  const loadKeys = useCallback(
    () =>
      commands.webSearchKeys().then(setKeys, (e) => {
        setError(errorText(e));
      }),
    [],
  );
  useEffect(() => {
    void loadKeys();
  }, [loadKeys]);

  async function attempt(work: () => Promise<unknown>) {
    setError(null);
    try {
      await work();
    } catch (e) {
      setError(errorText(e));
    }
  }

  function choose(next: SearchEngine["kind"] | "off") {
    setChoice(next);
    setKey("");
    if (next === "off") void attempt(() => update({ webSearch: null }));
    else if (next !== "searxng") void attempt(() => update({ webSearch: { kind: next } }));
  }

  const keyed: Keyed | null = choice === "brave" || choice === "tavily" ? choice : null;
  const hasKey = keyed !== null && keys.includes(keyed);
  const field = "h-8 min-w-0 flex-1 basis-60 rounded-md border border-line-strong bg-surface-2 px-2";
  const primary = "h-8 rounded-md bg-beam px-3 font-medium text-beam-ink disabled:opacity-40";
  return (
    <section aria-labelledby="web-title" className="flex flex-col gap-3">
      <div>
        <h2 id="web-title" className="text-base font-semibold">
          Web access
        </h2>
        <p className="text-ink-muted">Both are off until you turn them on.</p>
      </div>
      <div className="flex flex-col gap-4 rounded-xl border border-line bg-surface-1 p-4">
        <label className="flex items-start gap-2">
          <input
            type="checkbox"
            className="mt-1"
            checked={settings.webFetch}
            onChange={(e) => {
              const on = e.target.checked;
              void attempt(() => update({ webFetch: on }));
            }}
          />
          <span>
            Let the agent read web pages
            <span className="block text-ink-muted">It asks before opening each new site, in every mode except Yolo.</span>
          </span>
        </label>
        <div className="flex flex-col gap-2">
          <label htmlFor="web-search">Web search</label>
          <select
            id="web-search"
            value={choice}
            onChange={(e) => choose(e.target.value as SearchEngine["kind"] | "off")}
            className="h-8 w-fit rounded-md border border-line-strong bg-surface-1 px-2"
          >
            <option value="off">Off</option>
            <option value="brave">Brave Search (needs a key)</option>
            <option value="tavily">Tavily (needs a key)</option>
            <option value="searxng">Your own SearXNG server</option>
          </select>
          {keyed && (
            <>
              <p className="text-ink-muted">
                The agent sends its search queries to <span className="font-mono">{KEYED[keyed].host}</span> without asking each time.
              </p>
              {hasKey ? (
                <p className="flex flex-wrap items-center gap-2">
                  <span role="status">Key saved.</span>
                  <button
                    type="button"
                    onClick={() =>
                      void attempt(async () => {
                        await commands.webSearchKeySet(keyed, null);
                        await loadKeys();
                      })
                    }
                    className="h-8 rounded-md px-3 text-ink-muted hover:text-ink"
                  >
                    Remove key
                  </button>
                </p>
              ) : (
                <form
                  className="flex flex-col gap-1"
                  onSubmit={(e) => {
                    e.preventDefault();
                    void attempt(async () => {
                      await commands.webSearchKeySet(keyed, key);
                      setKey("");
                      await loadKeys();
                    });
                  }}
                >
                  <label htmlFor="web-key">{KEYED[keyed].name} API key</label>
                  <div className="flex flex-wrap gap-2">
                    <input
                      id="web-key"
                      type="password"
                      autoComplete="off"
                      spellCheck={false}
                      value={key}
                      onChange={(e) => setKey(e.target.value)}
                      className={`${field} font-mono`}
                    />
                    <button type="submit" disabled={!key.trim()} className={primary}>
                      Save key
                    </button>
                  </div>
                  <p className="text-ink-faint">
                    Search stays off until a key is saved. Get one at <span className="select-all">{KEYED[keyed].signup}</span>
                  </p>
                </form>
              )}
            </>
          )}
          {choice === "searxng" && (
            <form
              className="flex flex-col gap-1"
              onSubmit={(e) => {
                e.preventDefault();
                void attempt(() => update({ webSearch: { kind: "searxng", url: url.trim() } }));
              }}
            >
              <label htmlFor="web-url">Address of the server</label>
              <div className="flex flex-wrap gap-2">
                <input
                  id="web-url"
                  value={url}
                  placeholder="https://search.example.org"
                  spellCheck={false}
                  onChange={(e) => setUrl(e.target.value)}
                  className={`${field} font-mono`}
                />
                <button
                  type="submit"
                  disabled={!url.trim() || (engine?.kind === "searxng" && engine.url === url.trim())}
                  className={primary}
                >
                  Save address
                </button>
              </div>
              <p className="text-ink-faint">
                JSON has to be listed under <code>search.formats</code> in the server's settings. Queries are sent without asking each time.
              </p>
            </form>
          )}
        </div>
        {error && (
          <p role="alert" className="text-danger">
            {error}
          </p>
        )}
      </div>
    </section>
  );
}
