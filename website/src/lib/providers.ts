// The provider wall is built from the same providers.json the app ships, so
// the site and the app can never disagree about which providers exist.
import raw from "../../../app/src-tauri/resources/providers.json";

export type Category = "free" | "eu" | "local" | "router";

export interface WallProvider {
  id: string;
  name: string;
  region: string;
  categories: Category[];
  docs: string;
  note: string;
}

const LABELS: Record<Category, string> = {
  free: "Free",
  eu: "EU hosted",
  local: "Local",
  router: "Router",
};
export const categoryLabel = (c: Category) => LABELS[c];

export const providers: WallProvider[] = (raw as any[])
  .map((p) => {
    const tags: string[] = p.tags ?? [];
    const categories = (["free", "eu", "local", "router"] as Category[]).filter((c) =>
      c === "free" ? tags.includes("free") || p.free_tier === "free_models" || p.free_tier === "free_tier" : tags.includes(c),
    );
    return {
      id: p.id,
      name: p.name,
      region: p.region ?? "",
      categories,
      docs: p.docs_url,
      note: p.free_tier_note ?? "",
    };
  })
  .sort((a, b) => a.name.localeCompare(b.name, "en", { sensitivity: "base" }));

export const counts = {
  total: providers.length,
  free: providers.filter((p) => p.categories.includes("free")).length,
  eu: providers.filter((p) => p.categories.includes("eu")).length,
  local: providers.filter((p) => p.categories.includes("local")).length,
  router: providers.filter((p) => p.categories.includes("router")).length,
};
