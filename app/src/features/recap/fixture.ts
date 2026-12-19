import type { Recap_Serialize as Recap } from "../../ipc/bindings";

/** A busy year, for tests. */
export const RECAP: Recap = {
  year: 2026,
  chats: 42,
  prompts: 1337,
  activeDays: 120,
  longestStreak: 9,
  busiestDay: "2026-03-02",
  busiestDayPrompts: 61,
  favoriteHour: 23,
  inputTokens: 12_400_000,
  outputTokens: 2_100_000,
  costUsd: 3.5,
  freeTurns: 900,
  paidTurns: 100,
  topModels: [{ providerId: "groq", modelId: "llama-4 <fast> & co", turns: 700 }],
  providersUsed: 4,
  topProject: { name: "secret-client-project", chats: 20 },
  filesChanged: 321,
  commandsRun: 210,
  undos: 7,
};
