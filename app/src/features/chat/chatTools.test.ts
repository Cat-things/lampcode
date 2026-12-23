import { afterEach, describe, expect, it } from "vitest";
import { clearDraftsForTest, draftKey, moveDraft, setDraftText } from "./drafts";
import { findRanges } from "./find";
import { insertMention, matchPaths, mentionAt } from "./mentions";
import { allCommands, isBuiltin } from "./slash";
import { niceMax, perDay, perModel, usd } from "../usage/usage";

afterEach(() => {
  document.body.innerHTML = "";
  clearDraftsForTest();
});

describe("mentions", () => {
  it("finds the @ the caret is in, and not an email address", () => {
    expect(mentionAt("look at @src/a", 14)).toEqual({ start: 8, query: "src/a" });
    expect(mentionAt("@", 1)).toEqual({ start: 0, query: "" });
    expect(mentionAt("me@example", 10)).toBeNull();
    expect(mentionAt("@done and more", 14)).toBeNull();
  });
  it("puts name matches before path matches, short ones first", () => {
    const paths = ["src/app/", "src/app/main.ts", "lib/my-app.ts", "docs/app/deep/app.md", "readme.md"];
    expect(matchPaths(paths, "APP")).toEqual(["src/app/", "docs/app/deep/app.md", "lib/my-app.ts", "src/app/main.ts"]);
    expect(matchPaths(paths, "zzz")).toEqual([]);
  });
  it("quotes a path with a space and leaves the rest of the text", () => {
    expect(insertMention("see @my now", { start: 4, query: "my" }, "my file.txt")).toEqual({ text: 'see @"my file.txt" now', caret: 19 });
    expect(insertMention("@a", { start: 0, query: "a" }, "a.ts")).toEqual({ text: "@a.ts ", caret: 6 });
  });
});

describe("find in chat", () => {
  const find = (html: string, q: string) => {
    document.body.innerHTML = html;
    return findRanges(document.body, q).map((r) => r.toString());
  };
  it("matches across highlighted code but not across paragraphs", () => {
    expect(find("<pre><span>use</span><span>Effect</span></pre>", "useeffect")).toEqual(["useEffect"]);
    expect(find("<p>end</p><p>start</p>", "dst")).toEqual([]);
    expect(find("<p>one <b>two</b> three</p>", "two three")).toEqual(["two three"]);
  });
  it("finds every match, skips closed sections, and keeps its place after unusual letters", () => {
    expect(find("<p>a A a</p>", "a")).toEqual(["a", "A", "a"]);
    expect(find("<details><summary>key</summary><p>key</p></details>", "key")).toHaveLength(1);
    expect(find("<p>İİ key</p>", "key")).toEqual(["key"]);
    expect(find("<p>x</p>", "")).toEqual([]);
  });
});

describe("prompt commands", () => {
  const own = (name: string) => ({ name, description: "mine", body: "x", project: true });
  it("give way to the user's command, the others don't", () => {
    const list = allCommands([own("review"), own("undo")]);
    expect(list.filter((c) => c.name === "review").map((c) => c.description)).toEqual(["mine (project)"]);
    expect(isBuiltin(list, "review")).toBe(false);
    expect(list.filter((c) => c.name === "undo")).toHaveLength(1);
    expect(isBuiltin(list, "undo")).toBe(true);
    expect(isBuiltin(allCommands([]), "commit")).toBe(true);
  });
});

describe("drafts", () => {
  it("never reach storage", () => {
    setDraftText(draftKey(null, "p1"), "sk-secret");
    moveDraft(draftKey(null, "p1"), "s1");
    expect(JSON.stringify({ ...localStorage })).not.toContain("sk-secret");
  });
});

describe("usage numbers", () => {
  const row = { day: "2026-01-02", providerId: "a", modelId: "m", inputTokens: 100, outputTokens: 50, costUsd: 0.5, replies: 2, unknown: 0 };
  const report = { days: ["2026-01-01", "2026-01-02"], rows: [row, { ...row, providerId: "b", costUsd: 2, unknown: 1 }] };
  it("adds up by day and by model", () => {
    expect(perDay(report, "tokens").map((d) => d.value)).toEqual([0, 300]);
    expect(perDay(report, "cost").map((d) => d.value)).toEqual([0, 2.5]);
    expect(perModel([...report.rows, row]).map((m) => [m.providerId, m.cost, m.replies])).toEqual([["b", 2, 2], ["a", 1, 4]]);
  });
  it("rounds the axis up and never shows a small cost as zero", () => {
    expect([0, 3, 0.012, 1000, 2100].map(niceMax)).toEqual([1, 5, 0.02, 1000, 2500]);
    expect([0, 0.0004, 1.5].map(usd)).toEqual(["$0", "$0.00040", "$1.50"]);
  });
});
