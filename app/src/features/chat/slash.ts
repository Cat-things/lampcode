import type { CustomCommand } from "../../ipc/bindings";

export type SlashCommand = { name: string; description: string; /** Shown after the name; the command takes text. */ args?: string };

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
  { name: "maketool", description: "Have the agent make a custom tool", args: "what it should do" },
  { name: "tools", description: "List the agent's tools" },
  { name: "export", description: "Save this chat as Markdown" },
  { name: "help", description: "List commands and shortcuts" },
];

/** Built-in names always win, so a project can't change what `/undo` does. */
export function allCommands(custom: CustomCommand[]): SlashCommand[] {
  const taken = new Set(BUILTIN.map((c) => c.name));
  return [
    ...BUILTIN,
    ...custom
      .filter((c) => !taken.has(c.name))
      .map((c) => ({
        name: c.name,
        description: c.project ? `${c.description} (project)` : c.description,
        args: c.body.includes("$ARGUMENTS") ? "text" : undefined,
      })),
  ];
}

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
