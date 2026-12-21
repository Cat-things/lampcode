import { McpServers } from "./McpServers";

/** Things that give the agent more to work with. */
export function ExtensionsPage() {
  return (
    <div className="mx-auto flex max-w-3xl flex-col gap-8 p-6">
      <h1 className="text-lg font-semibold">Extensions</h1>
      <McpServers />
    </div>
  );
}
