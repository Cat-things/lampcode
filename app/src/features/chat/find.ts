const BLOCKS = "p,li,pre,h1,h2,h3,h4,h5,h6,td,th,summary,div,article,blockquote,button";

/** Every place `query` appears in the visible text of `root`, ignoring case. */
export function findRanges(root: Node, query: string): Range[] {
  const q = query.toLowerCase();
  if (!q) return [];
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT, (n) => {
    const at = n.parentElement;
    const closed = at?.closest("details:not([open])");
    if (!at || at.closest(".sr-only") || (closed && !at.closest("summary"))) return NodeFilter.FILTER_REJECT;
    return NodeFilter.FILTER_ACCEPT;
  });
  // Highlighted code splits words over many nodes, so the text is joined first. A line break
  // between blocks keeps the end of one and the start of the next from matching together.
  const nodes: { node: Text; start: number }[] = [];
  let text = "";
  let block: Element | null | undefined;
  for (let n = walker.nextNode(); n; n = walker.nextNode()) {
    const node = n as Text;
    const own = node.parentElement?.closest(BLOCKS);
    if (nodes.length && own !== block) text += "\n";
    block = own;
    nodes.push({ node, start: text.length });
    // One character for one: some letters get longer in lower case, which would shift the rest.
    text += [...node.data].map((c) => (c.toLowerCase().length === c.length ? c.toLowerCase() : c)).join("");
  }
  const out: Range[] = [];
  let i = 0;
  const place = (at: number) => {
    while (i + 1 < nodes.length && nodes[i + 1].start <= at) i++;
    return nodes[i];
  };
  for (let at = text.indexOf(q); at >= 0; at = text.indexOf(q, at + q.length)) {
    const range = document.createRange();
    const from = place(at);
    range.setStart(from.node, at - from.start);
    const to = place(at + q.length - 1);
    range.setEnd(to.node, at + q.length - to.start);
    out.push(range);
  }
  return out;
}
