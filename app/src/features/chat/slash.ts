import type { CustomCommand } from "../../ipc/bindings";

export type SlashCommand = { name: string; description: string; /** Shown after the name; the command takes text. */ args?: string; /** A prompt the user may replace with a command of their own. */ prompt?: string };

const REVIEW_PROMPT = `Review the uncommitted changes in this project. Don't change any files.

Read the diff with git (staged and unstaged) and the new files, then as much of the surrounding code as you need to judge them. Look for:
- Bugs: wrong results, crashes, unhandled errors, edge cases, race conditions.
- Security problems, and secrets that would be committed.
- Things that break the rest of the project, or its conventions.
- Behaviour that changed without a test.

List only what you confirmed in the code, the worst first, each with its file and line, what goes wrong and how to fix it. Leave out style preferences. If there is nothing to report, say so in one line.`;

const COMMIT_PROMPT = `Write a commit message for the changes in this project.

Look at the staged changes with git. If nothing is staged, use all uncommitted changes and say so. Check the last ten commits for the style this project uses, and follow it.

The first line says what the change does, in 72 characters or fewer. Add a short body only when the reason isn't obvious from the first line. If the changes are really several separate ones, suggest how to split them. If something looks like it shouldn't be committed (a secret, a debug leftover, a build output), tell me first.

Show the message in a code block. Don't stage or commit anything: ask me whether you should.`;

export const BUILTIN: SlashCommand[] = [
  { name: "new", description: "Start a new chat" },
  { name: "undo", description: "Put back the files the last turn changed" },
  { name: "compact", description: "Summarise older messages to free up context" },
  { name: "model", description: "Pick another model" },
  { name: "chain", description: "Use a fallback chain", args: "name" },
  { name: "mode", description: "Switch the permission mode", args: "ask, accept, plan or auto" },
  { name: "remember", description: "Save a note to memory", args: "note" },
  { name: "cost", description: "Show what this chat has cost" },
  { name: "init", description: "Explore the project and write AGENTS.md" },
  { name: "review", description: "Review your uncommitted changes", prompt: REVIEW_PROMPT },
  { name: "commit", description: "Write a commit message for your changes", prompt: COMMIT_PROMPT },
  { name: "maketool", description: "Have the agent make a custom tool", args: "what it should do" },
  { name: "tools", description: "List the agent's tools" },
  { name: "export", description: "Save this chat as Markdown" },
  { name: "help", description: "List commands and shortcuts" },
];

/**
 * Built-in names win, so a project can't change what `/undo` does. The ones that only send a
 * prompt give way to a command of the same name.
 */
export function allCommands(custom: CustomCommand[]): SlashCommand[] {
  const builtin = BUILTIN.filter((b) => !b.prompt || !custom.some((c) => c.name === b.name));
  const taken = new Set(builtin.map((c) => c.name));
  return [
    ...builtin,
    ...custom
      .filter((c) => !taken.has(c.name))
      .map((c) => ({
        name: c.name,
        description: c.project ? `${c.description} (project)` : c.description,
        args: c.body.includes("$ARGUMENTS") ? "text" : undefined,
      })),
  ];
}

/** Runs LampCode's own command, not one from a file. */
export const isBuiltin = (list: SlashCommand[], name: string) => list.some((c) => c.name === name && BUILTIN.includes(c));

/** `/name rest`, or null when the text is an ordinary message (a path like `/etc/hosts` is one). */
export function parseSlash(text: string): { name: string; args: string } | null {
  const m = /^\/([a-z][\w-]*)(?:\s+([\s\S]*))?$/i.exec(text.trim());
  return m ? { name: m[1].toLowerCase(), args: (m[2] ?? "").trim() } : null;
}

export function expandCustom(body: string, args: string): string {
  // A function, so `$&` in what the user typed stays as typed.
  if (body.includes("$ARGUMENTS")) return body.replace(/\$ARGUMENTS/g, () => args);
  return args ? `${body}\n\n${args}` : body;
}

export function makeToolPrompt(what: string): string {
  return `Make a custom tool for this: ${what}

Check with list_tools whether one already does it. If not, use create_tool: keep it small, ask for no more access than it needs, and add tests that cover a normal case and a mistake. If something important is unclear, ask me first.`;
}

export const INIT_PROMPT = `Explore this project and write an AGENTS.md in its root for coding agents that will work here later.

First look around: the folder structure, README, package and build files, CI config, test setup, and a few representative source files. Then write AGENTS.md with only what you confirmed there:
- What the project is, in one or two sentences.
- The commands to build, run, test and lint, exactly as they are defined.
- How the code is laid out: the main folders and where things go.
- Conventions a newcomer would get wrong.

Keep it under a page and skip general advice. If AGENTS.md already exists, improve it and keep what is still true.`;
