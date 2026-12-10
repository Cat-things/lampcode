// Latest GitHub release, resolved once at BUILD time. Visitors' browsers never
// call the GitHub API; the built pages contain plain links to release assets.
import { site } from "../../site.config.mjs";

export interface Asset { name: string; url: string; size: number }
export interface Release {
  tag: string;
  version: string;
  url: string;
  published: string;
  windows?: Asset;
  appimage?: Asset;
  deb?: Asset;
  rpm?: Asset;
  checksums?: Asset;
}

export const repoUrl = `https://github.com/${site.repo}`;
export const releasesUrl = `${repoUrl}/releases`;
// The AUR package is published from packaging/arch/PKGBUILD in Milestone 8.
export const aurUrl = process.env.AUR_URL ?? "";

let cached: Promise<Release | null> | undefined;

export function latestRelease(): Promise<Release | null> {
  cached ??= fetchLatest();
  return cached;
}

async function fetchLatest(): Promise<Release | null> {
  if (process.env.LAMPCODE_SITE_OFFLINE === "1") return null;
  const headers: Record<string, string> = {
    accept: "application/vnd.github+json",
    "user-agent": "lampcode-website-build",
  };
  if (process.env.GITHUB_TOKEN) headers.authorization = `Bearer ${process.env.GITHUB_TOKEN}`;
  try {
    const res = await fetch(`https://api.github.com/repos/${site.repo}/releases/latest`, {
      headers,
      signal: AbortSignal.timeout(10_000),
    });
    if (res.status === 404) return null; // no release published yet
    if (!res.ok) throw new Error(`GitHub API ${res.status}`);
    const r = await res.json();
    const assets: Asset[] = (r.assets ?? []).map((a: any) => ({
      name: a.name,
      url: a.browser_download_url,
      size: a.size,
    }));
    const find = (re: RegExp) => assets.find((a) => re.test(a.name));
    return {
      tag: r.tag_name,
      version: String(r.tag_name).replace(/^v/, ""),
      url: r.html_url,
      published: r.published_at,
      windows: find(/setup\.exe$|\.msi$/i) ?? find(/\.exe$/i),
      appimage: find(/\.AppImage$/i),
      deb: find(/\.deb$/i),
      rpm: find(/\.rpm$/i),
      checksums: find(/(sha256sums|checksums)(\.txt)?$/i),
    };
  } catch (err) {
    // A failed lookup must not break the build: the page falls back to
    // linking the releases page.
    console.warn(`[release] could not read the latest release: ${(err as Error).message}`);
    return null;
  }
}

export function formatSize(bytes: number): string {
  return `${(bytes / 1_048_576).toFixed(0)} MB`;
}
