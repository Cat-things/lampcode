export type Mention = { start: number; query: string };

/** The `@...` the caret is in, if any. `a@b` is not one. */
export function mentionAt(text: string, caret: number): Mention | null {
  const m = /(?:^|\s)@([^\s@"]*)$/.exec(text.slice(0, caret));
  return m ? { start: caret - m[1].length - 1, query: m[1] } : null;
}

const base = (p: string) => p.replace(/\/$/, "").split("/").pop() ?? p;

/** Best matches first: the file name starts with it, contains it, then the rest of the path. */
export function matchPaths(paths: string[], query: string, limit = 12): string[] {
  const q = query.toLowerCase();
  const ranks: string[][] = [[], [], []];
  for (const p of paths) {
    const name = base(p).toLowerCase();
    const rank = name.startsWith(q) ? 0 : name.includes(q) ? 1 : p.toLowerCase().includes(q) ? 2 : -1;
    if (rank >= 0) ranks[rank].push(p);
  }
  // Shorter paths are usually the ones meant. The sort keeps the order of equals.
  return ranks.flatMap((r) => r.sort((a, b) => a.length - b.length)).slice(0, limit);
}

export function insertMention(text: string, m: Mention, path: string): { text: string; caret: number } {
  const token = `${/\s/.test(path) ? `@"${path}"` : `@${path}`} `;
  const end = m.start + 1 + m.query.length;
  const rest = text.slice(end).replace(/^ /, "");
  return { text: text.slice(0, m.start) + token + rest, caret: m.start + token.length };
}
